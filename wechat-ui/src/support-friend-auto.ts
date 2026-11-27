// PRD 6.4 section B — automatic acceptance of inbound friend requests.
//
// One live instance for one account, driven by a 20-second interval plus the
// rules subscription. The pipeline of every scan is fixed (contract §3, review
// F9): read the rules, check the gates, take or compare the baseline, apply the
// B3/B4 keywords, preflight, check the B6/B7 ceilings, keep the five-second
// spacing, accept, poll the operation to a terminal state, then write the
// ledger, the audit record and the optional B5 welcome.
//
// This step covers the lifecycle, the gates and the baseline; the decision
// pipeline for requests that arrive after the baseline is the next step.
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
import { appendActionRecord } from './support-records'
import {
  loadSupportRules,
  subscribeSupportRules,
  type SupportRulesDocument,
} from './support-rules'
import { registerSupportFriendAuto } from './store/engine'

/** How often a running instance re-reads the friend-request list. */
export const FRIEND_AUTO_POLL_INTERVAL_MS = 20_000

/** A day, which is also the ledger's retention and the B7 window. */
const DAY_WINDOW_MS = 24 * 60 * 60 * 1000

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
  inFlight: boolean
}

/** One audit record's subject: an applicant, or the account itself. */
type RecordTarget = {
  objectId: string | null
  objectName: string
}

/** A ceiling or a spacing halt belongs to the account, not to one applicant. */
const ACCOUNT_TARGET: RecordTarget = { objectId: null, objectName: '' }

/** The single live instance; `null` before the first start and after a stop. */
let instance: FriendAutoInstance | null = null

// ---- gates ------------------------------------------------------------------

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
 * One canonical `friend_request` record. `appendActionRecord` owns the
 * deduplication, so a repeated outcome for the same request is written once;
 * the return value says whether this call actually produced the record.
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

async function scan(active: FriendAutoInstance): Promise<void> {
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
  if (active.baseline === null) {
    // First pass after the gates opened: remember who was already waiting and
    // accept none of them. A failed read leaves the baseline unset, so nothing
    // is accepted meanwhile and the next poll retries the read.
    active.baseline = new Set(items.map(item => item.username).filter(Boolean))
    return
  }
  // Requests that appear after this baseline are candidates; the decision
  // pipeline that handles them is the next step of this slice.
}

/** One scan at a time; a rule change that lands mid-scan is simply folded in. */
async function runScan(active: FriendAutoInstance): Promise<void> {
  if (!isLive(active) || active.inFlight)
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

// ---- lifecycle --------------------------------------------------------------

/**
 * Starts the automation for one account and is a no-op while that account is
 * already covered. Another account takes over: the old instance is torn down
 * first, then this one starts and reads the current request list as its
 * baseline. Never throws — the seam contract keeps the engine's start path out
 * of the failure business.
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
      inFlight: false,
    }
    // Published before any side effect, so a subscription or timer that fails
    // still leaves one instance for a later `stopFriendAuto()` to release.
    instance = active
    // A rule change is scanned immediately: the operator who turns B1 on should
    // not have to wait for the next tick, and the same scan path keeps the
    // in-flight and gate rules intact.
    active.unsubscribeRules = subscribeSupportRules(accountId, () => { void runScan(active) })
    if (typeof window !== 'undefined')
      active.timer = window.setInterval(() => { void runScan(active) }, FRIEND_AUTO_POLL_INTERVAL_MS)
    void runScan(active)
  }
  catch {
    // Nothing on the seam's start path is allowed to reach the engine.
  }
}

/**
 * Tears the instance down: interval, rules subscription and the in-flight mark
 * all go, so nothing is requested afterwards. Safe when nothing was ever
 * started, and it never throws.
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
    active.baseline = null
    active.inFlight = false
  }
  catch {
    // The seam's teardown path never throws either.
  }
}

// The engine owns the account lifecycle position; this module supplies the
// implementation for it. Loaded on its own it changes nothing until a host
// imports it for the side effect.
registerSupportFriendAuto({ ensure: ensureFriendAuto, stop: stopFriendAuto })
