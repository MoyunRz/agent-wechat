// PRD 6.4 section B — automatic acceptance of inbound friend requests.
//
// One live instance for one account, driven by a 20-second interval plus the
// rules subscription. The engine owns the lifecycle position: it imports this
// module and registers `ensureFriendAuto`/`stopFriendAuto` on its friend-accept
// seam, so importing this module on its own changes nothing. The pipeline of
// every scan is fixed (contract §3, review F9): read the rules, check the gates,
// take or compare the baseline, apply the B3/B4 keywords, preflight, check the
// B6/B7 ceilings against the daemon's own hard limits, keep the daemon's 60-second
// spacing, accept, poll the operation to a terminal state, then write the ledger,
// the audit record and the optional B5 welcome.
//
// A daemon failure ends the round (contract C8.5, PRD v1.7): see `halted` below.
// Anything the daemon refuses or leaves unresolved stops automatic accepts for
// this enabled instance and hands the account over to a human; the interval alone
// never clears that state, only a genuine re-arm does.
//
// Two identities are deliberately kept apart. The daemon's routes
// (`preflight`, `accept`) always take the applicant `username`; the list item's
// `id` is a stored type-37 message id and is used only as the in-session
// "already handled" key and inside audit dedupe keys. Nothing here ever sends
// an `id` to a route.
//
// The module never throws: every seam entry point, every API read and every
// audit write is wrapped, because a failure may not take the engine's stream
// bookkeeping or the interval callback down with it.

import type { FriendRequestItem } from './api'
import { wechatApi } from './api'
import type { ListResponse, Operation, Thread } from './types'
import { appendActionRecord } from './support-records'
import { countWithinWindow } from './support-risk'
import { loadSentLedger, recordFriendAccept } from './support-sent-ledger'
import {
  loadSupportRules,
  subscribeSupportRules,
  type SupportRulesDocument,
} from './support-rules'

/** How often a running instance re-reads the friend-request list. */
export const FRIEND_AUTO_POLL_INTERVAL_MS = 20_000

/** B6 counts accepted accepts over this rolling window. */
const HOUR_WINDOW_MS = 60 * 60 * 1000
/** B7 counts them over a day, which is also the ledger's retention. */
const DAY_WINDOW_MS = 24 * HOUR_WINDOW_MS

// The daemon's own hard limits on accepting inbound contact requests, from
// `packages/native-client-rust/crates/wechat-core/src/verify_user.rs:14-22`. An app
// rule may only tighten these, never loosen them: a submission the daemon would
// refuse buys a failure record and trips its account-wide breaker, so the stricter
// value wins everywhere in this module.
/** One accept submission per minute at most (`MIN_INTERVAL_SECS`, line 17). */
export const DAEMON_ACCEPT_INTERVAL_MS = 60_000
/** Twenty accept submissions per day at most (`DAILY_LIMIT`, line 14). */
export const DAEMON_DAILY_ACCEPT_LIMIT = 20
/** The same one-per-minute pacing read as an hourly ceiling: 60 submissions. */
const DAEMON_HOURLY_ACCEPT_LIMIT = Math.floor(HOUR_WINDOW_MS / DAEMON_ACCEPT_INTERVAL_MS)
/** PRD 6.4 spacing between two accept submissions. */
const PRD_ACCEPT_SPACING_MS = 5_000
/**
 * Effective spacing: the larger of the PRD 5-second rule and the daemon's
 * 60-second interval. Submitting sooner than the daemon only buys a refusal, so
 * the app waits the full minute.
 */
export const ACCEPT_THROTTLE_MS = Math.max(PRD_ACCEPT_SPACING_MS, DAEMON_ACCEPT_INTERVAL_MS)
/** `acceptFriendRequest` answers 202; the operation is polled to a terminal state. */
const OPERATION_POLL_ATTEMPTS = 20
const OPERATION_POLL_INTERVAL_MS = 1_500
/** The direct thread a B5 welcome needs; the daemon caps this listing at 200. */
const THREAD_LOOKUP_LIMIT = 100
/** Dispatched when a ceiling has just been hit, or a daemon failure ends the round. */
const HALTED_EVENT = 'wx-support-friend-auto-halted'
/** Halt reason for anything the daemon refused to answer: an error, not a state. */
const DAEMON_HALT_REASON = 'daemon'
/** B3/B4 keyword lists accept ASCII and full-width commas. */
const KEYWORD_SEPARATORS = /[,，]/
/** Terminal states of an accept operation; anything else is still running. */
const OPERATION_TERMINAL = new Set(['accepted', 'failed', 'needs_review', 'cancelled'])

type FriendAutoInstance = {
  accountId: string
  /** Cleared first by `stopFriendAuto`; every await point re-checks it. */
  live: boolean
  timer: number | null
  unsubscribeRules: () => void
  /**
   * Applicant usernames already pending when the gates first opened. `null`
   * means no baseline has been taken yet, which blocks every acceptance.
   */
  baseline: Set<string> | null
  /** Stored request ids this instance has already handed to the daemon. */
  attempted: Set<string>
  inFlight: boolean
  lastAcceptAt: number | null
  /**
   * C8.5: a daemon failure has ended automatic accepts for this enabled round.
   * Every scan returns without touching the daemon until a re-arm (see
   * `onRulesChanged`) or a new instance clears it.
   */
  halted: boolean
  /** Why the round stopped: `'daemon'` for an error, otherwise the state. */
  haltReason: string | null
  /** Whether the gates were open at the last rules write, for the re-arm edge. */
  armed: boolean
  /** Unfinished waits, so a teardown can release a polling scan at once. */
  waiters: Set<(proceed: boolean) => void>
}

/** One audit record's subject: an applicant, or the account itself. */
type RecordTarget = {
  objectId: string | null
  objectName: string
}

/** The single live instance; `null` before the first start and after a stop. */
let instance: FriendAutoInstance | null = null

// ---- gates and keyword plumbing ---------------------------------------------

/**
 * Every condition section B needs before a request may be accepted: the account
 * master switch, both B switches and the two risk confirmations the rules
 * drawer recorded for them. A missing acknowledgement is not an agreement, so
 * an absent key keeps the feature closed.
 */
export function friendAutoEnabled(document: SupportRulesDocument): boolean {
  if (!document || document.masterEnabled !== true)
    return false
  const rules = document.rules
  if (!rules || rules.B1 !== true || rules.B2 !== true)
    return false
  const acknowledged = document.acknowledged ?? {}
  return acknowledged.friend === true && acknowledged['source-scope'] === true
}

/**
 * B1's first half: open the daemon's per-account contact-request gate.
 *
 * The gate is stored server-side and starts closed for every account
 * (`packages/native-client-rust/crates/wechat-core/src/verify_user.rs:12`, `96-107`),
 * and the route table serves one route for it — `POST
 * /v1/accounts/{a}/contacts/verify-user/gate`
 * (`packages/native-client-rust/crates/wechat-api/src/http_route_table.rs:408-421`)
 * — with no GET alongside it. So this call is the only way to arm acceptance, and
 * the only read signal is a preflight that reports `blocking: ['gate_closed']`.
 *
 * B1 is therefore a composite action: the rules drawer calls this first and stores
 * `B1 = true` only when it returns `true`; on `false` it leaves the switch off and
 * shows "未能开启好友验证通道". Never throws — a daemon that cannot be reached simply
 * reports `false` and the drawer stays closed.
 */
export async function openFriendAcceptGate(accountId: string): Promise<boolean> {
  try {
    if (!accountId)
      return false
    await wechatApi.setContactRequestGate(accountId, true)
    return true
  }
  catch {
    return false
  }
}

/** Keyword list split on either comma, case-folded, blanks and repeats dropped. */
function keywordList(value: unknown): string[] {
  if (typeof value !== 'string')
    return []
  const out: string[] = []
  for (const part of value.split(KEYWORD_SEPARATORS)) {
    const keyword = part.trim().toLowerCase()
    if (keyword && !out.includes(keyword))
      out.push(keyword)
  }
  return out
}

/**
 * The text a B3/B4 keyword is matched against. The fields are joined with a
 * space rather than glued together, so the end of one field and the start of
 * the next cannot spell a keyword by accident.
 */
function requestText(item: FriendRequestItem): string {
  return [item.greeting, item.nickname, item.alias, item.username]
    .map(value => (typeof value === 'string' ? value : ''))
    .join(' ')
    .toLowerCase()
}

function hitKeyword(text: string, keywords: string[]): string | null {
  for (const keyword of keywords) {
    if (keyword && text.includes(keyword))
      return keyword
  }
  return null
}

function applicantTarget(item: FriendRequestItem): RecordTarget {
  const name = item.nickname?.trim() || item.alias?.trim() || item.username
  // The applicant username is the identity a direct thread and the contact view
  // both key on; the stored message id is deliberately not used here.
  return { objectId: item.username || null, objectName: name || '' }
}

/** A ceiling or a spacing halt belongs to the account, not to one applicant. */
const ACCOUNT_TARGET: RecordTarget = { objectId: null, objectName: '' }

/**
 * One canonical `friend_request` record. `appendActionRecord` owns the
 * deduplication, so a repeated outcome for the same request is written once;
 * the return value says whether this call actually produced the record, which
 * is what decides whether the B8 `stop` event fires again.
 */
function recordAction(active: FriendAutoInstance, target: RecordTarget, input: {
  action: string
  result: 'success' | 'skipped' | 'failed'
  reason: string
  dedupeKey: string
}): boolean {
  try {
    // The caller has already checked the gates, and the store only records for
    // an enabled account, so this is always true here.
    return appendActionRecord({
      accountId: active.accountId,
      masterEnabled: true,
      record: {
        at: Date.now(),
        type: 'friend_request',
        objectId: target.objectId,
        objectName: target.objectName,
        action: input.action,
        result: input.result,
        reason: input.reason,
        dedupeKey: input.dedupeKey,
      },
    }) !== null
  }
  catch {
    // Audit trouble never changes a decision that has already been made.
    return false
  }
}

function dispatchHalted(active: FriendAutoInstance, reason: string): void {
  if (typeof window === 'undefined' || typeof CustomEvent !== 'function')
    return
  try {
    window.dispatchEvent(new CustomEvent(HALTED_EVENT, {
      detail: { accountId: active.accountId, reason },
    }))
  }
  catch {
    // A listener that throws may not stop the scan.
  }
}

/**
 * C8.5: ends automatic accepts for this enabled round after the daemon has
 * failed or left an acceptance unresolved, and announces it once so the operator
 * can take over. The caller writes the audit record first, so the record and the
 * event describe the same fault.
 *
 * Nothing here retries. A submission that was refused, errored or never settled
 * may already have been taken by the daemon, and re-sending it is exactly what the
 * daemon's own one-hour failure breaker
 * (`packages/native-client-rust/crates/wechat-core/src/verify_user.rs:22`) exists
 * to punish; standing down is both the safer and the quieter answer. The flag
 * stays set until the feature is re-armed (see `onRulesChanged`) or a fresh
 * instance starts.
 */
function haltAfterFailure(active: FriendAutoInstance, reason: string): void {
  if (active.halted)
    return
  active.halted = true
  active.haltReason = reason
  dispatchHalted(active, reason)
}

/**
 * A timer the instance can let go of. `false` means `stopFriendAuto()` released
 * it, so the caller abandons its wait instead of waking after teardown and
 * issuing one more request. With no `window` there is nothing to wait on and the
 * answer is `false` straight away.
 */
function wait(active: FriendAutoInstance, ms: number): Promise<boolean> {
  if (typeof window === 'undefined')
    return Promise.resolve(false)
  return new Promise((resolve) => {
    let settled = false
    const finish = (proceed: boolean): void => {
      if (settled)
        return
      settled = true
      window.clearTimeout(handle)
      active.waiters.delete(finish)
      resolve(proceed)
    }
    const handle = window.setTimeout(() => finish(true), ms)
    active.waiters.add(finish)
  })
}

// ---- the scan ---------------------------------------------------------------

function isLive(active: FriendAutoInstance): boolean {
  return instance === active && active.live
}

/** Pending requests, or `null` when the read failed and nothing may be decided. */
async function readRequests(active: FriendAutoInstance): Promise<FriendRequestItem[] | null> {
  try {
    const page = await wechatApi.listFriendRequests(active.accountId)
    return Array.isArray(page?.items) ? page.items : []
  }
  catch {
    // A failed read is not evidence about any request. One record per day keeps
    // the retry visible without pushing real records out of the audit ring.
    recordAction(active, ACCOUNT_TARGET, {
      action: 'friend_list_failed',
      result: 'failed',
      reason: 'request_failed',
      dedupeKey: `friend-list-failed:${Math.floor(Date.now() / DAY_WINDOW_MS) * DAY_WINDOW_MS}`,
    })
    return null
  }
}

/**
 * The ceiling a B6/B7 rule actually allows, or `null` when it blocks everything.
 *
 * A rule may only tighten the daemon's hard limits, so the effective value is the
 * smaller of the two: at most 60 accepts an hour (one per
 * `DAEMON_ACCEPT_INTERVAL_MS`) and at most `DAEMON_DAILY_ACCEPT_LIMIT` a day. A
 * legacy document that still carries 50 for B7 therefore spends its budget at 20,
 * where the daemon would refuse the rest anyway.
 *
 * An unusable ceiling — a zero, a negative or a malformed number — returns `null`,
 * which blocks. B6 and B7 are risk controls, so a broken value must never read as
 * "unlimited".
 */
export function effectiveAcceptLimit(reason: 'B6' | 'B7', limit: unknown): number | null {
  if (typeof limit !== 'number' || !Number.isFinite(limit) || limit <= 0)
    return null
  return Math.min(limit, reason === 'B6' ? DAEMON_HOURLY_ACCEPT_LIMIT : DAEMON_DAILY_ACCEPT_LIMIT)
}

/**
 * True when the B6 or B7 ceiling already blocks another accept, after writing
 * the record and, for B8 `stop`, the halt event. The ceiling compared against is
 * the effective one, so the daemon's hard limit caps a looser rule.
 */
function ceilingReached(active: FriendAutoInstance, document: SupportRulesDocument, reason: 'B6' | 'B7', count: number, now: number): boolean {
  const ceiling = effectiveAcceptLimit(reason, reason === 'B6' ? document.rules.B6 : document.rules.B7)
  if (ceiling !== null && count < ceiling)
    return false
  const windowMs = reason === 'B6' ? HOUR_WINDOW_MS : DAY_WINDOW_MS
  const recordOnly = document.rules.B8 === 'record_only'
  // One record per ceiling per window: the key carries the reason and the start
  // of the window the count was taken over, so a scan that keeps hitting the
  // same ceiling is quiet. The event follows the record, which means one
  // announcement per halt rather than one per poll.
  const written = recordAction(active, ACCOUNT_TARGET, {
    action: recordOnly ? 'friend_limit_record_only' : 'friend_limit_stop',
    result: 'skipped',
    reason: reason === 'B6' ? 'hourly_friend_limit' : 'daily_friend_limit',
    dedupeKey: `friend-limit:${reason}:${Math.floor((now - windowMs) / windowMs) * windowMs}`,
  })
  if (written && !recordOnly)
    dispatchHalted(active, reason)
  return true
}

/**
 * Polls the accept operation to a terminal state. `null` means it never
 * settled: the daemon may still have accepted the request, so the outcome is
 * unknown and is reported as `needs_review`, which writes no ledger entry.
 */
async function settleOperation(active: FriendAutoInstance, operation: Operation | null): Promise<string | null> {
  const state = typeof operation?.state === 'string' ? operation.state : ''
  if (OPERATION_TERMINAL.has(state))
    return state
  const id = typeof operation?.id === 'string' ? operation.id : ''
  if (!id)
    return null
  for (let attempt = 0; attempt < OPERATION_POLL_ATTEMPTS; attempt += 1) {
    if (!await wait(active, OPERATION_POLL_INTERVAL_MS) || !isLive(active))
      return null
    let next: string | undefined
    try {
      next = (await wechatApi.getOperation(active.accountId, id))?.state
    }
    catch {
      // An unreadable poll costs one attempt; a daemon that stays unreachable
      // ends in needs_review rather than in an endless wait.
      continue
    }
    if (typeof next === 'string' && OPERATION_TERMINAL.has(next))
      return next
  }
  return null
}

/**
 * B5: the greeting sent after a request has actually been accepted. Best effort
 * only — the accept is already recorded and a failure here never takes it back.
 */
async function sendWelcome(active: FriendAutoInstance, item: FriendRequestItem, document: SupportRulesDocument): Promise<void> {
  const template = document.rules.B5
  const text = typeof template?.text === 'string' ? template.text : ''
  if (template?.enabled !== true || !text.trim())
    return
  const target = applicantTarget(item)
  const dedupeKey = `friend-welcome:${item.id}`
  let threads: ListResponse<Thread> | undefined
  try {
    threads = await wechatApi.listThreads(active.accountId, THREAD_LOOKUP_LIMIT)
  }
  catch {
    recordAction(active, target, {
      action: 'friend_welcome_failed',
      result: 'failed',
      reason: 'thread_lookup_failed',
      dedupeKey,
    })
    return
  }
  if (!isLive(active))
    return
  // The applicant is a contact by now, so their direct thread is the one whose
  // peer — or whose own id, which is the same wxid — is the applicant username.
  const thread = (threads?.items ?? []).find(candidate =>
    candidate?.kind === 'direct' && (candidate.peerId === item.username || candidate.id === item.username),
  )
  if (!thread) {
    recordAction(active, target, {
      action: 'friend_welcome_skipped',
      result: 'skipped',
      reason: 'no_direct_thread',
      dedupeKey: `friend-welcome-skip:${item.id}`,
    })
    return
  }
  try {
    const intent = await wechatApi.sendText(active.accountId, thread.id, text, {
      idempotencyKey: dedupeKey,
    })
    if (!isLive(active))
      return
    const state = typeof intent?.state === 'string' ? intent.state : 'unknown'
    recordAction(active, target, {
      action: 'friend_welcome',
      result: state === 'accepted' ? 'success' : 'failed',
      reason: state,
      dedupeKey,
    })
  }
  catch {
    recordAction(active, target, {
      action: 'friend_welcome',
      result: 'failed',
      reason: 'send_failed',
      dedupeKey,
    })
  }
}

/** Runs the whole pipeline for one candidate that arrived after the baseline. */
async function handleCandidate(active: FriendAutoInstance, item: FriendRequestItem, document: SupportRulesDocument): Promise<void> {
  const target = applicantTarget(item)
  const text = requestText(item)

  // B4: a blocklist hit is permanent for this request — no preflight, no
  // accept, now or on any later poll.
  if (hitKeyword(text, keywordList(document.rules.B4)) !== null) {
    active.attempted.add(item.id)
    recordAction(active, target, {
      action: 'friend_skip_blocklist',
      result: 'skipped',
      reason: 'blocklist_keyword',
      dedupeKey: `friend-skip-blocklist:${item.id}`,
    })
    return
  }

  // B3: an empty list passes everything, a filled one has to be hit. This is
  // not remembered as attempted, because clearing B3 is a rule change and the
  // request should then be looked at again; the dedupe key keeps the repeat
  // record from filling the audit ring.
  const passing = keywordList(document.rules.B3)
  if (passing.length > 0 && hitKeyword(text, passing) === null) {
    recordAction(active, target, {
      action: 'friend_skip_keyword',
      result: 'skipped',
      reason: 'no_pass_keyword',
      dedupeKey: `friend-skip-keyword:${item.id}`,
    })
    return
  }

  // Preflight: the daemon's own read of the stored request. `ready` alone is
  // never enough — any blocking reason stops the accept.
  let ready = false
  let blocking: string[] = []
  try {
    const preflight = await wechatApi.preflightFriendRequest(active.accountId, item.username)
    ready = preflight?.ready === true
    blocking = Array.isArray(preflight?.blocking) ? preflight.blocking : []
  }
  catch {
    // C8.5: a preflight the daemon could not answer is a daemon error, not an
    // answer about this request. The request itself stays un-`attempted`, but the
    // round ends here: an unreadable account is not something to re-ask every
    // twenty seconds, so the remaining candidates are left for a human.
    recordAction(active, target, {
      action: 'friend_preflight_failed',
      result: 'failed',
      reason: 'request_failed',
      dedupeKey: `friend-preflight-failed:${item.id}`,
    })
    haltAfterFailure(active, DAEMON_HALT_REASON)
    return
  }
  if (!isLive(active))
    return
  if (!ready || blocking.length > 0) {
    // `gate_closed` is the daemon's own "not yet", so it stays retryable and
    // writes nothing. `already_handled`, `already_friends`, `not_pending` and
    // `missing_scene` are settled facts about this request and end it here, and
    // so does any other refusal: re-asking every twenty seconds about a request
    // the daemon says it cannot take would buy nothing.
    if (!blocking.includes('gate_closed')) {
      active.attempted.add(item.id)
      recordAction(active, target, {
        action: 'friend_skip_preflight',
        result: 'skipped',
        reason: blocking[0] || 'not_ready',
        dedupeKey: `friend-skip-preflight:${item.id}`,
      })
    }
    return
  }

  // B6/B7 spend the accept ledger, which is the frequency feed for this
  // feature; the 200-entry display ring is never a limit source (C2.8, C8.14).
  const now = Date.now()
  const accepts = loadSentLedger(active.accountId, now).friendAccepts ?? []
  if (ceilingReached(active, document, 'B6', countWithinWindow(accepts, now, HOUR_WINDOW_MS), now))
    return
  if (ceilingReached(active, document, 'B7', countWithinWindow(accepts, now, DAY_WINDOW_MS), now))
    return

  // One daemon accept interval (`ACCEPT_THROTTLE_MS`, the larger of the PRD
  // spacing and the daemon's 60 seconds) between two submissions. The request is
  // left un-attempted and the scan simply ends: nothing sleeps here, the interval
  // owns the pacing and a later poll picks the candidate up.
  if (active.lastAcceptAt !== null && now - active.lastAcceptAt < ACCEPT_THROTTLE_MS)
    return

  // The gate is re-read right before the submission, so a toggle made while
  // this scan was running is not walked past.
  const latest = loadSupportRules(active.accountId)
  if (!friendAutoEnabled(latest)) {
    active.baseline = null
    return
  }

  // From the next line on the daemon may have accepted the request, so the id
  // is remembered before the call: a thrown response, a lost reply or a poll
  // that never settles must never turn into a second accept for one person.
  active.attempted.add(item.id)
  active.lastAcceptAt = Date.now()
  const dedupeKey = `friend-accept:${item.id}`
  let operation: Operation | null = null
  try {
    operation = await wechatApi.acceptFriendRequest(active.accountId, item.username)
  }
  catch {
    // The reply never arrived, so the daemon may or may not have taken the
    // request. It stays in `attempted` — it is never re-sent — and C8.5 ends the
    // round: a human decides what to do with the rest of the queue.
    recordAction(active, target, {
      action: 'friend_accept',
      result: 'failed',
      reason: 'request_failed',
      dedupeKey,
    })
    haltAfterFailure(active, DAEMON_HALT_REASON)
    return
  }
  if (!isLive(active))
    return
  const state = await settleOperation(active, operation)
  if (!isLive(active))
    return

  if (state === 'accepted') {
    // Only a terminal `accepted` spends the B6/B7 budget, and this is the one
    // place `recordFriendAccept` is called (C8.14).
    try {
      recordFriendAccept(active.accountId, Date.now())
    }
    catch {
      // A ledger the automation cannot write means the next scan counts zero
      // and may accept once more; the daemon's own daily ceiling still holds.
    }
    recordAction(active, target, {
      action: 'friend_accept',
      result: 'success',
      reason: 'accepted',
      dedupeKey,
    })
    await sendWelcome(active, item, latest)
    return
  }

  // `failed`, `needs_review`, `cancelled` and a poll that never settled all write
  // the audit and stop the round (C8.5). `needs_review` is kept as `failed` rather
  // than `paused` because the record store only ever writes `paused` through the
  // pause-skip path, so a paused result here would be dropped.
  recordAction(active, target, {
    action: 'friend_accept',
    result: 'failed',
    reason: state ?? 'needs_review',
    dedupeKey,
  })
  haltAfterFailure(active, state ?? 'needs_review')
}

async function scan(active: FriendAutoInstance): Promise<void> {
  if (active.halted) {
    // C8.5: a halted round does not read the list, preflight or accept anything.
    // The interval firing is not evidence that the daemon got better, so nothing
    // here clears the flag; only a re-armed rules change or a new instance does.
    return
  }
  const document = loadSupportRules(active.accountId)
  if (!friendAutoEnabled(document)) {
    // Gates closed: the list is not even read, and the baseline is dropped so a
    // later reopening takes a fresh one instead of treating requests that
    // arrived during the pause as already seen.
    active.baseline = null
    return
  }
  const items = await readRequests(active)
  if (!isLive(active) || items === null)
    return
  const baseline = active.baseline
  if (baseline === null) {
    // First pass after the gates opened: remember who was already waiting and
    // accept none of them. A failed read leaves the baseline unset, so nothing
    // is accepted meanwhile and the next poll retries the read.
    active.baseline = new Set(items.map(item => item.username).filter(Boolean))
    return
  }
  for (const item of items) {
    if (!isLive(active))
      return
    // One failure ends the whole round, so the candidates behind it are not
    // preflighted or submitted either.
    if (active.halted)
      return
    if (!item?.id || !item.username)
      continue
    if (baseline.has(item.username) || active.attempted.has(item.id))
      continue
    await handleCandidate(active, item, document)
  }
}

/** One scan at a time; a rule change that lands mid-scan is simply folded in. */
async function runScan(active: FriendAutoInstance): Promise<void> {
  if (!isLive(active) || active.inFlight || active.halted)
    return
  active.inFlight = true
  try {
    await scan(active)
  }
  catch {
    // The pipeline is expected to swallow its own failures; this is the last
    // wall, so an unexpected throw still cannot reach the timer or the engine.
  }
  finally {
    active.inFlight = false
  }
}

/**
 * Rules-write entry point, and the only thing that re-arms a halted instance.
 *
 * A write that leaves the feature enabled is not a re-arm: the operator changed
 * some other section, and the daemon fault that stopped this round says nothing
 * about anyone else. What clears the halt is the disabled-to-enabled edge itself
 * — the master switch, B1, B2 or an acknowledgement going back on — because that
 * is the operator re-arming section B after reading what went wrong. `attempted`
 * deliberately survives: a request whose outcome is unknown must never become a
 * second accept, and the fresh baseline keeps requests that were already waiting
 * out of the new round too.
 */
function onRulesChanged(active: FriendAutoInstance): void {
  if (!isLive(active))
    return
  let enabled = false
  try {
    enabled = friendAutoEnabled(loadSupportRules(active.accountId))
  }
  catch {
    enabled = false
  }
  const wasArmed = active.armed
  active.armed = enabled
  if (active.halted && !wasArmed && enabled) {
    active.halted = false
    active.haltReason = null
    active.baseline = null
  }
  void runScan(active)
}

// ---- lifecycle --------------------------------------------------------------

/**
 * Starts the automation for one account and is a no-op while that account is
 * already covered. Another account takes over: the old instance is torn down
 * first, then this one starts and reads the current request list as its
 * baseline. A fresh instance is also how a halted round is re-armed from the
 * outside, so it always starts unhalted. Never throws — the seam contract keeps
 * the engine's start path out of the failure business.
 */
export function ensureFriendAuto(accountId: string): void {
  try {
    if (!accountId)
      return
    if (instance?.accountId === accountId)
      return
    stopFriendAuto()
    const active: FriendAutoInstance = {
      accountId,
      live: true,
      timer: null,
      unsubscribeRules: () => {},
      baseline: null,
      attempted: new Set(),
      inFlight: false,
      lastAcceptAt: null,
      halted: false,
      haltReason: null,
      armed: friendAutoEnabled(loadSupportRules(accountId)),
      waiters: new Set(),
    }
    // Published before any side effect, so a subscription or timer that fails
    // still leaves one instance for a later `stopFriendAuto()` to release.
    instance = active
    // A rule change is scanned immediately: the operator who turns B1 on should
    // not have to wait for the next tick, and the same scan path keeps the
    // in-flight and gate rules intact. It is also the only re-arm path, so it
    // goes through `onRulesChanged` rather than straight to the scan.
    active.unsubscribeRules = subscribeSupportRules(accountId, () => { onRulesChanged(active) })
    if (typeof window !== 'undefined')
      active.timer = window.setInterval(() => { void runScan(active) }, FRIEND_AUTO_POLL_INTERVAL_MS)
    void runScan(active)
  }
  catch {
    // Nothing on the seam's start path is allowed to reach the engine.
  }
}

/**
 * Tears the instance down: interval, rules subscription, unfinished waits and
 * the in-flight mark all go, so nothing is requested afterwards. Safe when
 * nothing was ever started, and it never throws.
 */
export function stopFriendAuto(): void {
  try {
    const active = instance
    instance = null
    if (!active)
      return
    active.live = false
    if (active.timer !== null && typeof window !== 'undefined')
      window.clearInterval(active.timer)
    active.timer = null
    active.unsubscribeRules()
    active.unsubscribeRules = () => {}
    // A scan asleep in the operation poll is released with `false`, which makes
    // it abandon its wait instead of sending one more request after teardown.
    for (const finish of [...active.waiters])
      finish(false)
    active.waiters.clear()
    active.baseline = null
    active.attempted.clear()
    active.inFlight = false
    active.lastAcceptAt = null
    // Hygiene only: the instance is no longer the live one, and the next
    // `ensureFriendAuto` starts from an unhalted round anyway.
    active.halted = false
    active.haltReason = null
    active.armed = false
  }
  catch {
    // The seam's teardown path never throws either.
  }
}
