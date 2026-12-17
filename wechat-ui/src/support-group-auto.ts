/**
 * Automatic group replies (W4 stage 1): the group gate core plus the group view of
 * the shared send ledger. `decideGroupArrival` answers, purely from the data it is
 * given, whether one fresh incoming group message may be answered automatically.
 * Group send stamps live in the one shared ledger (`support-sent-ledger.ts`): a
 * group send is recorded with `recordSend` and C8/C9 are read back with
 * `sentScopes`, so a group arrival never spends (or reads) the direct pipeline's
 * thread or customer buckets, and no second frequency account is kept here. What
 * this module owns under its own key is its runtime state: the PRD A4 keyword holds,
 * the C6 question watermarks and pending local-send identities. Stage 1 does not send, generate or schedule: an
 * eligible arrival is only observed at `__groupAutoPendingForTests`, which stage 3
 * replaces.
 *
 * The PRD C7 pause is not decided here. This module reads the settled authority:
 * `lastHumanAt` (who last spoke, and when) and `isHumanPauseActive` (how long a
 * pause lasts, including `'manual'`). The only pause state this module owns is the
 * PRD A4 keyword hold under `wx-support-group-auto-${accountId}`, because a keyword
 * hold is this module's pending operational fact, not canonical conversation state.
 *
 * Every "no" is fail-closed: an unreadable document, a failed message read, an
 * unknown mention state, an unknown range or a spent ceiling all mean "do not
 * answer", and damaged limits fall back to the tighter value, never to unlimited.
 *
 * A human send inside a group is the one case where this module writes the shared
 * anchor: the seam's `noteHumanSend` records it through `recordHumanMessage`,
 * because a group thread never reaches the workbench state the direct support path
 * guards on (contract C11.2-4). No second copy is kept here — every arrival still
 * reads the pause back through `lastHumanAt`, and hard rule C3.2 stands because only
 * a person's send reaches that entry point.
 */

import { wechatApi } from './api'
import { memberMentionLabel } from './members'
import { clearHumanMessage, lastHumanAt, recordHumanMessage } from './support-human-at'
import { resolveGroupMentionHit } from './support-group-mention'
import { appendActionRecord, appendPauseSkip } from './support-records'
import type { FrequencyLayer } from './support-risk'
import {
  allowsAutoSendByWorkHours,
  checkAutoReplyOutput,
  checkFrequency,
  countWithinWindow,
  groupFrequencyLimits,
  hitHumanKeyword,
  isHumanPauseActive,
  isQuietHours,
} from './support-risk'
import type { SupportRulesDocument } from './support-rules'
import { getSupportRulesSnapshot, hasEnabledAutoSwitch, mentionAllAckKey } from './support-rules'
import { buildDraftMessages, effectivePrompt, getSupportSnapshot } from './support'
import { supportAiConfigured, supportAiGate } from './support-ai-config'
import type { SupportAiGate } from './support-ai-config'
import {
  SENT_BUCKET_LIMIT,
  SENT_LEDGER_RETENTION_MS,
  recordSend,
  sentScopes,
} from './support-sent-ledger'
import { registerSupportGroupAuto, type SupportGroupHumanSendInput, type SupportGroupIncomingInput } from './store/engine'
import type { GroupMember, Message, SendIntent, TextMentions } from './types'

/** Recent window re-read to get the authoritative stored message for this arrival. */
export const GROUP_MESSAGE_LIST_LIMIT = 20
/** `mentions.state` value that proves the daemon read the mention list. */
export const MENTIONS_STATE_KNOWN = 'known'
/** The only message kind answered here: 1 = plain text. */
export const MESSAGE_TYPE_TEXT = 1
/** Shape version of this module's own runtime document. */
export const GROUP_RUNTIME_VERSION = 1

const MINUTE_MS = 60 * 1000
const RUNTIME_PREFIX = 'wx-support-group-auto-'
/** PRD defaults for C6 dedup and the PRD C7 pause, used when stored data is missing or unrecognised. */
const DEFAULT_DEDUP_MINUTES = 10
const DEFAULT_PAUSE_MINUTES = 5
const OWN_SEND_RETENTION_MS = 24 * 60 * MINUTE_MS
const OWN_SEND_LIMIT = 200
const AI_FIRST_TOKEN_TIMEOUT_MS = 20_000
const AI_TOTAL_TIMEOUT_MS = 120_000
const SEND_POLL_ATTEMPTS = 40
const SEND_TERMINAL_STATES = new Set(['accepted', 'failed', 'needs_review', 'cancelled'])
const ATTEMPTED_GROUP_SEND_KEYS = new Set<string>()

/** Key of one account's runtime state; the only reader/writer is this module. */
export function groupAutoRuntimeStorageKey(accountId: string): string {
  return `${RUNTIME_PREFIX}${accountId}`
}

/** Last question this group was answered, so C6 can recognise a repeat. */
export type GroupDedupEntry = { text: string, at: number }

/** One local send whose daemon identity must not be mistaken for a person's message. */
export type GroupOwnSend = {
  groupId: string
  intentId: string
  clientId: string
  localMessageId?: string
  at: number
}

type SendUpdate = Partial<Pick<SendIntent, 'id' | 'accountId' | 'clientId' | 'localMessageId'>> & {
  intentId?: string
  groupId?: string
}

const isRecord = (value: unknown): value is Record<string, unknown> => (
  typeof value === 'object' && value !== null && !Array.isArray(value)
)

const finiteStamp = (value: unknown, fallback: number): number => (
  typeof value === 'number' && Number.isFinite(value) ? Math.floor(value) : fallback
)

/** Read one stored question watermark; anything malformed drops the entry. */
function readDedup(entry: unknown): GroupDedupEntry | null {
  if (!isRecord(entry) || typeof entry.text !== 'string' || !entry.text)
    return null
  return typeof entry.at === 'number' && Number.isFinite(entry.at) ? { text: entry.text, at: Math.floor(entry.at) } : null
}

/** Absent or blocked storage reads as "no ledger"; nothing here may throw. */
function store(): Storage | null {
  if (typeof window === 'undefined')
    return null
  try {
    return window.localStorage
  }
  catch {
    return null
  }
}

/** Why a group arrival was not answered. A code, never user-facing text. */
export type GroupRejectReason =
  | 'master_off'
  | 'group_master_off'
  | 'group_unselected'
  | 'group_mode_off'
  | 'not_text'
  | 'not_incoming'
  | 'mentions_unknown'
  | 'no_mention'
  | 'needs_ack'
  | 'human_pause'
  | 'human_hold'
  | 'duplicate_question'
  | 'limited_group'
  | 'limited_account'
  | 'quiet_hours'
  | 'outside_work_hours'
  | 'ai_not_configured'
  | 'generation_failed'
  | 'empty'
  | 'too_long'
  | 'has_link'
  | 'has_contact'
  | 'sender_unknown'
  | 'sender_unresolved'
  | 'duplicate_intent'
  | 'send_failed'
  | 'needs_review'

export type GroupArrivalDecision =
  | { allow: false, reason: GroupRejectReason }
  | { allow: true, reason: 'eligible' }

/**
 * How long a group stays silent after a person speaks in it, in the one domain
 * `isHumanPauseActive` accepts. An unusable stored number tightens to the default
 * 5 minutes and never widens the pause, exactly as the single-chat path does.
 */
type GroupPauseChoice = 'off' | 5 | 15 | 30 | 'manual'

/**
 * PRD C7 as the pause authority wants it: `'off'` when the row is disabled,
 * otherwise the stored duration or `'manual'`.
 */
function groupPauseValue(doc: SupportRulesDocument): GroupPauseChoice {
  const pause = doc.rules.C7
  if (!pause || pause.enabled === false)
    return 'off'
  return pause.pause === 'manual' || pause.pause === 5 || pause.pause === 15 || pause.pause === 30
    ? pause.pause
    : DEFAULT_PAUSE_MINUTES
}

export type GroupArrivalInput = {
  doc: SupportRulesDocument
  /** Account whose human anchor and keyword hold decide the C7 pause. */
  accountId: string
  /** The group as a scope key: its `@chatroom` id. */
  groupId: string
  /** Authoritative stored message; `null` means the read produced no evidence. */
  message: Message | null
  /** Decision clock, epoch ms. The decision never reads the wall clock itself. */
  now: number
  /** Group send stamps from the shared ledger plus this module's C6 watermarks. */
  scopes: GroupArrivalScopes
  /** Seam hint only; a stored message with an unknown state still blocks. */
  mentionsKnown?: boolean
  /** Operator confirmation for the account-wide @everyone scope (C3). */
  ackAccount?: boolean
  /** Operator confirmation for this group's @everyone override. */
  ackGroup?: boolean
}

/** Why one group is held out of the automatic answer, as a stable code. */
export type GroupHoldReason = 'keyword'

/**
 * Everything a decision needs about what was already sent or answered in groups: the
 * two C8/C9 feeds read from the shared ledger and this module's C6 watermarks.
 * `decideGroupArrival` stays a pure function over this, so a test can drive any
 * ceiling without a second account of record.
 */
export type GroupArrivalScopes = {
  /** This group's send stamps (C8 feed). */
  groupSentAt: number[]
  /** Every group send on this account (C9 feed). */
  accountGroupSentAt: number[]
  /** Newest answered question per group (C6 feed). */
  dedup: Record<string, GroupDedupEntry>
}

/**
 * This module's own runtime state, stored under `wx-support-group-auto-${accountId}`.
 *
 * Runtime only: the groups whose A4 keyword hit must be held until a person
 * resumes, plus which keyword caused it. It never holds user configuration (that is
 * `support-rules.ts`) and never holds a human utterance timestamp (that is
 * `support-human-at.ts`, whose document and version this module must not widen).
 * It also holds the C6 watermark and recent local-send identities used to recognise
 * daemon echoes without treating them as human messages.
 * Send stamps are *not* here — they live in the shared ledger, so this document keeps
 * no frequency counts of its own.
 * There is no failure counter: an automatic group send has no result yet in stage 1,
 * and inventing one would be a second settled-state model.
 */
export type GroupAutoRuntimeDocument = {
  version: 1
  /** Held group id -> the keyword that held it. */
  holds: Record<string, GroupHoldReason>
  /** Held group id -> which `rules.A4` keyword hit, for the audit trail. */
  keywords: Record<string, string>
  /** Group id -> the last question answered there (C6 feed). */
  dedup: Record<string, GroupDedupEntry>
  /** Recently sent local messages, retained until the human-anchor window has passed. */
  ownSends: GroupOwnSend[]
}

const emptyRuntime = (): GroupAutoRuntimeDocument => ({
  version: GROUP_RUNTIME_VERSION,
  holds: {},
  keywords: {},
  dedup: {},
  ownSends: [],
})

function readOwnSend(entry: unknown): GroupOwnSend | null {
  if (
    !isRecord(entry)
    || typeof entry.groupId !== 'string'
    || typeof entry.intentId !== 'string'
    || !entry.intentId.trim()
    || typeof entry.clientId !== 'string'
    || !entry.clientId.trim()
    || typeof entry.at !== 'number'
    || !Number.isFinite(entry.at)
  )
    return null
  const localMessageId = typeof entry.localMessageId === 'string' && entry.localMessageId.trim()
    ? entry.localMessageId
    : undefined
  return {
    groupId: entry.groupId,
    intentId: entry.intentId,
    clientId: entry.clientId,
    ...(localMessageId ? { localMessageId } : {}),
    at: Math.floor(entry.at),
  }
}

/**
 * Unknown version or shape reads empty; blank keys and unknown causes are dropped.
 * The C6 watermarks are pruned to the same 24-hour retention the shared ledger uses
 * for send stamps, capped at `SENT_BUCKET_LIMIT` groups newest-first, so a document
 * that is rewritten on every keyword hold can never grow without bound. Without a
 * clock the age prune is skipped and only the count cap applies: the gate-facing reads
 * always pass their decision clock, and `recordGroupQuestion` writes a pruned document,
 * so this never lets the watermark list drift upward.
 */
function normalizeRuntime(raw: unknown, now: number | null): GroupAutoRuntimeDocument {
  if (!isRecord(raw) || raw.version !== GROUP_RUNTIME_VERSION)
    return emptyRuntime()
  const holds: Record<string, GroupHoldReason> = {}
  const keywords: Record<string, string> = {}
  if (isRecord(raw.holds)) {
    for (const [groupId, cause] of Object.entries(raw.holds)) {
      if (!groupId || cause !== 'keyword')
        continue
      holds[groupId] = cause
      const keyword = isRecord(raw.keywords) ? raw.keywords[groupId] : undefined
      if (typeof keyword === 'string' && keyword)
        keywords[groupId] = keyword
    }
  }
  const entries: Array<[string, GroupDedupEntry]> = []
  if (isRecord(raw.dedup)) {
    for (const [groupId, entry] of Object.entries(raw.dedup)) {
      const question = groupId ? readDedup(entry) : null
      if (question && (now === null || now - question.at < SENT_LEDGER_RETENTION_MS))
        entries.push([groupId, question])
    }
  }
  const dedup: Record<string, GroupDedupEntry> = {}
  for (const [groupId, entry] of entries.sort((left, right) => right[1].at - left[1].at).slice(0, SENT_BUCKET_LIMIT))
    dedup[groupId] = entry
  const ownSends: GroupOwnSend[] = []
  if (Array.isArray(raw.ownSends)) {
    for (const entry of raw.ownSends) {
      const ownSend = readOwnSend(entry)
      if (!ownSend)
        continue
      // A pending row has no message id to recognise later, so age alone must not lose it.
      if (now !== null && ownSend.localMessageId && now - ownSend.at > OWN_SEND_RETENTION_MS)
        continue
      ownSends.push(ownSend)
    }
  }
  ownSends.sort((left, right) => right.at - left.at)
  return { version: GROUP_RUNTIME_VERSION, holds, keywords, dedup, ownSends: ownSends.slice(0, OWN_SEND_LIMIT) }
}

/**
 * Absent, blocked or damaged bytes read as "no runtime state", never a throw.
 * `now` is the caller's decision clock; omitting it keeps every watermark that parses.
 */
function readRuntime(accountId: string, now?: number): GroupAutoRuntimeDocument {
  try {
    const raw = accountId ? store()?.getItem(groupAutoRuntimeStorageKey(accountId)) ?? null : null
    return raw ? normalizeRuntime(JSON.parse(raw) as unknown, Number.isFinite(now) ? Math.floor(now as number) : null) : emptyRuntime()
  }
  catch {
    return emptyRuntime()
  }
}

/** Write one account's runtime document; a blocked store only loses the hold. */
function writeRuntime(accountId: string, document: GroupAutoRuntimeDocument): void {
  if (!accountId)
    return
  try {
    store()?.setItem(groupAutoRuntimeStorageKey(accountId), JSON.stringify(document))
  }
  catch {
    // A blocked or full store holds nothing, so the group stays answerable by the
    // ordinary C7 pause; the send pipeline still blocks a keyword reply on its own.
  }
}

/** Read one account's runtime document. Never throws. */
export function loadGroupAutoRuntime(accountId: string): GroupAutoRuntimeDocument {
  return readRuntime(accountId)
}

/** Remember a local send before it starts, so its later event cannot become a human anchor. */
export function recordOwnSendPending(input: { accountId: string, groupId: string, intentId: string, clientId: string }): void {
  try {
    if (!isRecord(input))
      return
    const { accountId, groupId, intentId, clientId } = input
    if (
      typeof accountId !== 'string'
      || !accountId.trim()
      || typeof groupId !== 'string'
      || typeof intentId !== 'string'
      || !intentId.trim()
      || typeof clientId !== 'string'
      || !clientId.trim()
    )
      return
    const now = finiteStamp(Date.now(), 0)
    const document = readRuntime(accountId, now)
    document.ownSends = document.ownSends
      .filter(entry => entry.intentId !== intentId && entry.clientId !== clientId)
      .concat({ groupId, intentId, clientId, at: now })
      .sort((left, right) => right.at - left.at)
      .slice(0, OWN_SEND_LIMIT)
    writeRuntime(accountId, document)
  }
  catch {
    // This runs beside sending: bookkeeping failure must not escape.
  }
}

function runtimeAccountsForUpdate(accountId: string | undefined): string[] {
  if (accountId !== undefined)
    return accountId.trim() ? [accountId] : []
  const storage = store()
  if (!storage)
    return []
  const accounts: string[] = []
  for (let index = 0; index < storage.length; index += 1) {
    const key = storage.key(index)
    if (key?.startsWith(RUNTIME_PREFIX))
      accounts.push(key.slice(RUNTIME_PREFIX.length))
  }
  return accounts
}

/** Backfill the message id carried by a daemon update; an unmatched update creates nothing. */
export function noteSendUpdate(intent: SendUpdate): void {
  try {
    if (!isRecord(intent))
      return
    const intentId = typeof intent.intentId === 'string'
      ? intent.intentId
      : typeof intent.id === 'string' ? intent.id : ''
    const clientId = typeof intent.clientId === 'string' ? intent.clientId : ''
    const localMessageId = typeof intent.localMessageId === 'string' ? intent.localMessageId : ''
    if ((!intentId.trim() && !clientId.trim()) || !localMessageId.trim())
      return
    if (intent.accountId !== undefined && typeof intent.accountId !== 'string')
      return
    const now = finiteStamp(Date.now(), 0)
    for (const accountId of runtimeAccountsForUpdate(intent.accountId)) {
      const document = readRuntime(accountId, now)
      let matches = intentId.trim() ? document.ownSends.filter(entry => entry.intentId === intentId) : []
      if (matches.length === 0 && clientId.trim())
        matches = document.ownSends.filter(entry => entry.clientId === clientId)
      if (matches.length === 0)
        continue
      for (const match of matches)
        match.localMessageId = localMessageId
      writeRuntime(accountId, document)
      return
    }
  }
  catch {
    // A missing update only leaves the send pending; it must never break the stream.
  }
}

/** Whether this committed message is a local send already registered for the thread. */
export function isOwnSend(input: { accountId: string, threadId: string, messageId: string }): boolean {
  try {
    if (!isRecord(input))
      return false
    const { accountId, threadId, messageId } = input
    if (
      typeof accountId !== 'string'
      || !accountId.trim()
      || typeof threadId !== 'string'
      || !threadId.trim()
      || typeof messageId !== 'string'
      || !messageId.trim()
    )
      return false
    return readRuntime(accountId, finiteStamp(Date.now(), 0)).ownSends.some(entry => (
      entry.localMessageId === messageId && (!entry.groupId || entry.groupId === threadId)
    ))
  }
  catch {
    return false
  }
}

/**
 * Record one accepted automatic group send in the shared ledger.
 *
 * This is the module's only send-accounting exit, and it writes exactly one
 * `recordSend` entry. `customerWxid` is deliberately omitted: a group id is not a
 * customer wxid, so passing it would spend the A11 per-customer bucket on a chatroom,
 * and passing the asker's wxid would burn that person's 24-hour single-chat budget on
 * one group reply. The group path is explicitly exempt from A10/A11, so the only
 * scopes a group send touches are the group bucket, the account-wide group bucket and
 * the ledger's capacity-only account bucket. A blank account or group id writes
 * nothing, which is also `recordSend`'s own fail-closed behaviour.
 */
export function recordGroupSend(input: { accountId: string, groupId: string, at?: number }, now = Date.now()): void {
  const { accountId, groupId } = input
  if (!accountId || !groupId)
    return
  // Both clocks are sanitized: a non-finite trim clock would empty the shared
  // ledger on read and lose every other bucket with it.
  const clock = finiteStamp(now, Date.now())
  recordSend({ accountId, threadId: groupId, groupId, at: finiteStamp(input.at, clock) }, clock)
}

/**
 * Store the question a group was last answered, in this module's runtime document.
 * The watermark is pending gate state, not a send count, so it stays out of the
 * shared ledger. A blank group id or an empty normalized question writes nothing.
 */
export function recordGroupQuestion(input: { accountId: string, groupId: string, text: string, at?: number }, now = Date.now()): void {
  const { accountId, groupId } = input
  const text = normalizeQuestionText(input.text)
  if (!accountId || !groupId || !text)
    return
  const at = finiteStamp(now, Date.now())
  const document = readRuntime(accountId, at)
  document.dedup[groupId] = { text, at: finiteStamp(input.at, at) }
  writeRuntime(accountId, document)
}

function rememberGroupSendAttempt(intentId: string): boolean {
  if (!intentId || ATTEMPTED_GROUP_SEND_KEYS.has(intentId))
    return false
  ATTEMPTED_GROUP_SEND_KEYS.add(intentId)
  return true
}

/**
 * The two arrays `checkFrequency` reads for a group, taken from the shared ledger.
 * `accountGroupSentAt` is the ledger's account-wide `accountSentAt`: a mapping owned
 * by this module, never a second set of counters.
 */
export function groupSentScopes(accountId: string, groupId: string, now = Date.now()): {
  groupSentAt: number[]
  accountGroupSentAt: number[]
} {
  const scopes = sentScopes(accountId, { threadId: groupId, groupId }, now)
  return { groupSentAt: scopes.groupSentAt, accountGroupSentAt: scopes.accountSentAt }
}

/**
 * Forget this module's own group runtime document: the keyword holds, their causes,
 * the C6 question watermarks and local-send identities.
 *
 * It deliberately does *not* clear the shared send ledger. That document also holds
 * the direct pipeline's thread and customer buckets, so clearing it from the group
 * side would wipe single-chat frequency state the group module does not own; only the
 * account teardown path may clear an account-wide ledger (via `clearSentLedger`).
 */
export function clearGroupLedger(accountId: string): void {
  if (!accountId)
    return
  try {
    store()?.removeItem(groupAutoRuntimeStorageKey(accountId))
  }
  catch {
    // Nothing left to clear.
  }
}

/**
 * Whether a keyword hit is still holding this group out of the automatic answer.
 * A keyword hold ignores `rules.C7.pause`: it ends only when a person resumes the
 * group, so the drawer must ask this instead of reimplementing the rule.
 */
export function isGroupHumanHoldActive(accountId: string, groupId: string): boolean {
  if (!accountId || !groupId)
    return false
  return readRuntime(accountId).holds[groupId] !== undefined
}

/**
 * The keyword that holds this group, or `null` when nothing does. The cause is
 * reported for the audit trail only; a hold with no readable cause still holds.
 */
export function groupHumanHoldKeyword(accountId: string, groupId: string): string | null {
  if (!accountId || !groupId || !isGroupHumanHoldActive(accountId, groupId))
    return null
  return readRuntime(accountId).keywords[groupId] ?? null
}

/** Put one group on a keyword hold and remember which configured keyword hit. */
function setGroupHumanHold(accountId: string, groupId: string, keyword: string): void {
  if (!accountId || !groupId)
    return
  const document = readRuntime(accountId)
  if (document.holds[groupId] === 'keyword' && document.keywords[groupId] === keyword)
    return
  document.holds[groupId] = 'keyword'
  if (keyword)
    document.keywords[groupId] = keyword
  writeRuntime(accountId, document)
}

/**
 * Resume automatic group answers by hand: drop the keyword hold and the human
 * anchor together. Either one alone keeps the group silent — a manual C7 pause is
 * active for as long as an anchor exists — so the operator's "resume" clears both.
 * This is the only release path, and only a person may call it.
 */
export function clearGroupHumanHold(accountId: string, groupId: string): boolean {
  if (!accountId || !groupId)
    return false
  const document = readRuntime(accountId)
  const held = document.holds[groupId] !== undefined
  if (held) {
    delete document.holds[groupId]
    delete document.keywords[groupId]
    writeRuntime(accountId, document)
  }
  clearHumanMessage(accountId, groupId)
  return held
}

/**
 * Why this group is not answering right now, in the same order the gate applies
 * it: a keyword hold first, then the PRD C7 pause over the human anchor. Only the
 * two authorities are used here, so the drawer's six states cannot drift from what
 * `decideGroupArrival` does.
 */
export function groupPauseState(input: { accountId: string, groupId: string, now?: number }): 'live' | 'human-pause' | 'human-hold' {
  const { accountId, groupId } = input
  if (!accountId || !groupId)
    return 'live'
  if (isGroupHumanHoldActive(accountId, groupId))
    return 'human-hold'
  const now = finiteStamp(input.now, Date.now())
  if (isHumanPauseActive({
    now,
    lastHumanAt: lastHumanAt(accountId, groupId),
    pause: groupPauseValue(getSupportRulesSnapshot(accountId)),
  }))
    return 'human-pause'
  return 'live'
}

/** Trim, collapse inner whitespace, lowercase: one comparable question form. */
export function normalizeQuestionText(text: unknown): string {
  return typeof text === 'string' ? text.trim().replace(/\s+/gu, ' ').toLowerCase() : ''
}

/** The C2 row for one group; `undefined` covers "not configured". */
function groupRowFor(doc: SupportRulesDocument, groupId: string) {
  return groupId && Array.isArray(doc.rules.C2) ? doc.rules.C2.find(row => row?.id === groupId) : undefined
}

/**
 * Only the two group layers can block here; an unexpected one stays group-blocked.
 */
function layerReason(layer: FrequencyLayer): GroupRejectReason {
  return layer === 'account' ? 'limited_account' : 'limited_group'
}

/**
 * Table-testable gate for one fresh incoming group message, in fixed order:
 * the switch predicate, then what the message is, then the contract C7 range and
 * acknowledgement decision, then the protective pauses, then the PRD C8/C9
 * ceilings.
 *
 * Contract C12.1-1 leaves exactly one switch predicate here:
 * `masterEnabled && row !== undefined && row.selected === true && (rules.C1 ?
 * row.mode !== 'off' : row.mode === 'on')`. `everEnabled` and
 * `hasEnabledAutoSwitch` are audit fields only — they feed the paused-arrival
 * trail in `recordPausedArrival`, they never gate an answer, and that is what
 * lets a user who enables one group without C1 be heard at all.
 *
 * With C1 off, only a group whose row is explicitly `on` is answered. What that
 * waives is the switch authorisation, not the risk controls: for an `on` row the
 * PRD C7 pause after a human speaks in the group and the PRD C8/C9 ceilings are
 * still enforced here, `mentions.state` and the contract C7 range/ack rules are
 * still enforced here, and the PRD A4 transfer keywords and PRD A8/A9 windows
 * stay enforced by the send pipeline this gate feeds into.
 */
export function decideGroupArrival(input: GroupArrivalInput): GroupArrivalDecision {
  const { doc, groupId, message, now, scopes } = input
  if (!isRecord(doc) || !isRecord(doc.rules) || !Number.isFinite(now))
    return { allow: false, reason: 'master_off' }
  if (!doc.masterEnabled)
    return { allow: false, reason: 'master_off' }

  const row = groupRowFor(doc, groupId)
  if (!row || row.selected !== true)
    return { allow: false, reason: 'group_unselected' }
  // The single C12.1-1 predicate; the two reason codes only say which half refused.
  if (doc.rules.C1 ? row.mode === 'off' : row.mode !== 'on')
    return { allow: false, reason: doc.rules.C1 ? 'group_mode_off' : 'group_master_off' }
  if (!message || message.type !== MESSAGE_TYPE_TEXT)
    return { allow: false, reason: 'not_text' }
  if (message.direction !== 'incoming')
    return { allow: false, reason: 'not_incoming' }
  if (input.mentionsKnown === false || message.mentions?.state !== MENTIONS_STATE_KNOWN)
    return { allow: false, reason: 'mentions_unknown' }

  const mention = resolveGroupMentionHit({
    range: row.range,
    accountScope: doc.rules.C3,
    self: message.mentions.self === true,
    all: message.mentions.all === true,
    ack: { account: input.ackAccount === true, group: input.ackGroup === true },
  })
  if (!mention.hit)
    return { allow: false, reason: mention.reason === 'needs_ack' ? 'needs_ack' : 'no_mention' }

  // C7-c: a keyword hit holds the group until a person resumes it, so it is checked
  // before the timed pause and ignores `rules.C7.pause` entirely.
  const keyword = hitHumanKeyword(message.body ?? '', doc.rules.A4 ?? [])
  if (keyword !== null)
    setGroupHumanHold(input.accountId, groupId, keyword)
  if (isGroupHumanHoldActive(input.accountId, groupId))
    return { allow: false, reason: 'human_hold' }
  // C7-a/b: the pause itself belongs to the shared authorities, never a copy here.
  if (isHumanPauseActive({
    now,
    lastHumanAt: lastHumanAt(input.accountId, groupId),
    pause: groupPauseValue(doc),
  }))
    return { allow: false, reason: 'human_pause' }

  const dedup = doc.rules.C6
  const question = normalizeQuestionText(message.body)
  if (dedup?.enabled !== false && question) {
    const entry = scopes.dedup[groupId]
    const windowMs = finiteStamp(dedup?.window, DEFAULT_DEDUP_MINUTES) * MINUTE_MS
    if (entry && entry.text === question && countWithinWindow([entry.at], now, windowMs) > 0)
      return { allow: false, reason: 'duplicate_question' }
  }

  const check = checkFrequency({
    now,
    limits: groupFrequencyLimits(doc),
    threadSentAt: [],
    customerSentAt: [],
    groupSentAt: scopes.groupSentAt,
    accountGroupSentAt: scopes.accountGroupSentAt,
  })
  if (!check.allowed)
    return { allow: false, reason: layerReason(check.layer) }

  return { allow: true, reason: 'eligible' }
}

/** An eligible arrival, newest last. Stage 3 turns these into scheduled sends. */
export type GroupAutoPendingEntry = {
  accountId: string
  groupId: string
  messageId: string
  at: number
  reason: 'eligible'
}

/** Minimal observability point for the accepted-but-unsent arrivals of stage 1. */
export const __groupAutoPendingForTests: GroupAutoPendingEntry[] = []

/** Injectable message read so a test can drive the seam without a daemon. */
export type GroupAutoDeps = {
  readMessages?: (accountId: string, threadId: string, limit: number) => Promise<readonly Message[]>
  listGroupMembers?: (accountId: string, groupId: string, limit: number) => Promise<readonly GroupMember[]>
  aiChat?: (accountId: string, body: Record<string, unknown>, signal?: AbortSignal) => Promise<Response>
  sendText?: (
    accountId: string,
    groupId: string,
    text: string,
    options: { idempotencyKey: string, mentions?: TextMentions },
  ) => Promise<SendIntent>
  getSend?: (accountId: string, sendId: string) => Promise<SendIntent>
}

type GroupSendActionInput = {
  accountId: string
  threadId: string
  threadName: string
  messageId: string
  result: 'success' | 'skipped' | 'failed'
  reason: string
}

function recordGroupAction(input: GroupSendActionInput): void {
  try {
    if (!input.accountId || !input.threadId || !input.messageId || !input.reason)
      return
    appendActionRecord({
      accountId: input.accountId,
      masterEnabled: true,
      record: {
        type: 'group_reply',
        objectId: input.threadId,
        objectName: input.threadName || input.threadId,
        action: input.result === 'success' ? 'auto_send' : 'auto_reply',
        result: input.result,
        reason: input.reason,
        ...(input.result === 'success'
          ? { dedupeKey: `group-reply:${input.messageId}` }
          : { dedupeKey: `${input.reason}:${input.messageId}` }),
      },
    })
  }
  catch {
    // Audit failure must not turn a failed send into a successful one.
  }
}

function groupStableIdempotencyKey(accountId: string, groupId: string, messageId: string): string {
  const raw = `group-reply:${accountId}:${groupId}:${messageId}`
  if (/^[\x21-\x7e]+$/.test(raw) && new TextEncoder().encode(raw).length <= 200)
    return raw
  let hash = 0x811c9dc5
  for (const character of raw) {
    hash ^= character.codePointAt(0) ?? 0
    hash = Math.imul(hash, 0x01000193) >>> 0
  }
  return `group-reply:${hash.toString(16).padStart(8, '0')}`
}

function extractGroupDelta(chunk: Record<string, unknown>): string {
  const choices = chunk.choices as Array<Record<string, unknown>> | undefined
  const delta = choices?.[0]?.delta as Record<string, unknown> | undefined
  return typeof delta?.content === 'string' ? delta.content : ''
}

function extractGroupMessageContent(payload: Record<string, unknown>): string {
  const choices = payload.choices as Array<Record<string, unknown>> | undefined
  const message = choices?.[0]?.message as Record<string, unknown> | undefined
  return typeof message?.content === 'string' ? message.content : ''
}

async function consumeGroupCompletion(response: Response, firstToken: () => void): Promise<string> {
  const contentType = response.headers.get('content-type') ?? ''
  if (!contentType.includes('text/event-stream'))
    return extractGroupMessageContent(await response.json() as Record<string, unknown>)
  const reader = response.body?.getReader()
  if (!reader)
    throw new Error('AI response stream is unavailable')
  const decoder = new TextDecoder()
  let buffer = ''
  let text = ''
  for (;;) {
    const { done, value } = await reader.read()
    if (done)
      break
    buffer += decoder.decode(value, { stream: true })
    let index = buffer.indexOf('\n')
    while (index >= 0) {
      const line = buffer.slice(0, index).trim()
      buffer = buffer.slice(index + 1)
      index = buffer.indexOf('\n')
      if (!line.startsWith('data:'))
        continue
      const data = line.slice(5).trim()
      if (data === '[DONE]')
        return text
      try {
        const delta = extractGroupDelta(JSON.parse(data) as Record<string, unknown>)
        if (delta) {
          firstToken()
          text += delta
        }
      }
      catch {
        // Ignore comments, keep-alives and non-JSON data lines.
      }
    }
  }
  return text
}

async function generateGroupReply(input: {
  accountId: string
  doc: SupportRulesDocument
  groupId: string
  messages: readonly Message[]
  gate: SupportAiGate
  deps: GroupAutoDeps
}): Promise<string> {
  const { accountId, doc, groupId, messages, gate, deps } = input
  const row = groupRowFor(doc, groupId)
  const groupPrompt = row?.prompt?.trim() ?? ''
  const systemPrompt = groupPrompt || effectivePrompt(getSupportSnapshot(accountId), '')
  const requestMessages = buildDraftMessages({ messages, systemPrompt })
  const controller = new AbortController()
  let firstTokenSeen = false
  let firstTokenTimer: ReturnType<typeof setTimeout> | null = null
  const totalTimer = setTimeout(() => controller.abort(), AI_TOTAL_TIMEOUT_MS)
  try {
    firstTokenTimer = setTimeout(() => {
      if (!firstTokenSeen)
        controller.abort()
    }, AI_FIRST_TOKEN_TIMEOUT_MS)
    const response = await (deps.aiChat ?? wechatApi.aiChatCompletions)(accountId, {
      model: gate.model,
      stream: true,
      messages: requestMessages,
      ...(gate.reasoning ? { reasoning_effort: gate.reasoning } : {}),
    }, controller.signal)
    return await consumeGroupCompletion(response, () => {
      firstTokenSeen = true
      if (firstTokenTimer !== null) {
        clearTimeout(firstTokenTimer)
        firstTokenTimer = null
      }
    })
  }
  finally {
    clearTimeout(totalTimer)
    if (firstTokenTimer !== null)
      clearTimeout(firstTokenTimer)
  }
}

function groupSendSleep(ms: number): Promise<void> {
  return new Promise(resolve => setTimeout(resolve, ms))
}

async function pollGroupSend(input: {
  accountId: string
  sendId: string
  deps: GroupAutoDeps
}): Promise<SendIntent | null> {
  const { accountId, sendId, deps } = input
  let latest: SendIntent | null = null
  for (let attempt = 0; attempt < SEND_POLL_ATTEMPTS; attempt += 1) {
    if (attempt > 0)
      await groupSendSleep(attempt < 5 ? 150 : 700)
    try {
      latest = await (deps.getSend ?? wechatApi.getSend)(accountId, sendId)
    }
    catch {
      continue
    }
    if (SEND_TERMINAL_STATES.has(latest.state))
      return latest
  }
  return latest
}

function reconcileGroupOwnSend(input: {
  accountId: string
  groupId: string
  intentId: string
  placeholderIntentId: string
  clientId: string | null
}): void {
  try {
    const accountId = input.accountId
    const intentId = input.intentId.trim()
    const placeholderIntentId = input.placeholderIntentId.trim()
    const requestedClientId = input.clientId?.trim() ?? ''
    if (!accountId || (!intentId && !placeholderIntentId))
      return
    const now = finiteStamp(Date.now(), 0)
    const document = readRuntime(accountId, now)
    const existing = document.ownSends.find(entry => (
      entry.intentId === placeholderIntentId
      || (intentId !== '' && entry.intentId === intentId)
      || (requestedClientId !== '' && entry.clientId === requestedClientId)
    ))
    if (!existing)
      return
    const finalIntentId = intentId || existing.intentId
    const finalClientId = requestedClientId || existing.clientId
    const isDuplicate = (entry: typeof existing): boolean => (
      entry.intentId === placeholderIntentId
      || (intentId !== '' && entry.intentId === intentId)
      || (requestedClientId !== '' && entry.clientId === requestedClientId)
      || entry.intentId === finalIntentId
    )
    if (
      existing.intentId === finalIntentId
      && existing.clientId === finalClientId
      && !document.ownSends.some(entry => entry !== existing && isDuplicate(entry))
    )
      return
    const rewritten = {
      ...existing,
      intentId: finalIntentId,
      clientId: finalClientId,
    }
    document.ownSends = document.ownSends
      .filter(entry => entry !== existing && !isDuplicate(entry))
      .concat(rewritten)
      .sort((left, right) => right.at - left.at)
      .slice(0, OWN_SEND_LIMIT)
    writeRuntime(accountId, document)
  }
  catch {
    // Sending already started: bookkeeping failure must not escape.
  }
}

/** Ruling-1 trail for a group arrival that reached the paused master switch. */
function recordPausedArrival(doc: SupportRulesDocument, input: SupportGroupIncomingInput): void {
  appendPauseSkip({
    accountId: input.accountId,
    at: input.at,
    type: 'group_reply',
    threadId: input.threadId,
    threadName: input.threadName || input.threadId,
    messageId: input.messageId,
    gate: { masterEnabled: false, everEnabled: doc.everEnabled, savedAutoSwitchEnabled: hasEnabledAutoSwitch(doc.rules) },
  })
}

/**
 * One arrival through the gate chain. The engine's cached `messageType`/`text` are
 * never acted on: the recent window is re-read and the stored message is the only
 * authority for kind, direction and mention state. No evidence means no answer.
 */
async function evaluateIncoming(input: SupportGroupIncomingInput, deps: GroupAutoDeps): Promise<void> {
  const { accountId, threadId, messageId } = input
  if (!accountId || !threadId || !messageId)
    return
  try {
    const doc = getSupportRulesSnapshot(accountId)
    if (!doc.masterEnabled) {
      recordPausedArrival(doc, input)
      return
    }
    let recent: readonly Message[] = []
    try {
      const read = deps.readMessages ?? (async (): Promise<readonly Message[]> => (await wechatApi.listMessages(accountId, threadId, GROUP_MESSAGE_LIST_LIMIT)).items)
      const items = await read(accountId, threadId, GROUP_MESSAGE_LIST_LIMIT)
      recent = Array.isArray(items) ? items : []
    }
    catch {
      recent = []
    }
    const message = recent.find(item => item?.id === messageId) ?? null
    const decision = decideGroupArrival({
      doc,
      accountId,
      groupId: threadId,
      message,
      now: input.at,
      scopes: { ...groupSentScopes(accountId, threadId, input.at), dedup: readRuntime(accountId, input.at).dedup },
      ackAccount: doc.acknowledged[mentionAllAckKey()] === true,
      ackGroup: doc.acknowledged[mentionAllAckKey(threadId)] === true,
    })
    if (decision.allow)
      __groupAutoPendingForTests.push({ accountId, groupId: threadId, messageId, at: input.at, reason: decision.reason })
    if (!decision.allow)
      return
    if (!message)
      return
    const intentKey = groupStableIdempotencyKey(accountId, threadId, messageId)
    if (!rememberGroupSendAttempt(intentKey)) {
      recordGroupAction({
        accountId,
        threadId,
        threadName: input.threadName || threadId,
        messageId,
        result: 'skipped',
        reason: 'duplicate_intent',
      })
      return
    }
    try {
      const generateDoc = getSupportRulesSnapshot(accountId)
      const generationClock = Date.now()
      if (isQuietHours(generationClock, generateDoc.rules.A9)) {
        recordGroupAction({ accountId, threadId, threadName: input.threadName || threadId, messageId, result: 'skipped', reason: 'quiet_hours' })
        return
      }
      if (!allowsAutoSendByWorkHours(generationClock, generateDoc.rules.A8)) {
        recordGroupAction({ accountId, threadId, threadName: input.threadName || threadId, messageId, result: 'skipped', reason: 'outside_work_hours' })
        return
      }
      if (!supportAiConfigured(accountId)) {
        recordGroupAction({ accountId, threadId, threadName: input.threadName || threadId, messageId, result: 'skipped', reason: 'ai_not_configured' })
        return
      }
      const gate = supportAiGate(accountId)
      if (!gate.model) {
        recordGroupAction({ accountId, threadId, threadName: input.threadName || threadId, messageId, result: 'skipped', reason: 'ai_not_configured' })
        return
      }
      let recentForAi: readonly Message[] = []
      try {
        const read = deps.readMessages ?? (async (): Promise<readonly Message[]> => (await wechatApi.listMessages(accountId, threadId, 50)).items)
        recentForAi = await read(accountId, threadId, 50)
      }
      catch {
        recentForAi = []
      }
      let reply = ''
      try {
        reply = await generateGroupReply({
          accountId,
          doc: generateDoc,
          groupId: threadId,
          messages: recentForAi,
          gate,
          deps,
        })
      }
      catch {
        recordGroupAction({ accountId, threadId, threadName: input.threadName || threadId, messageId, result: 'failed', reason: 'generation_failed' })
        return
      }
      const outputCheck = checkAutoReplyOutput(reply, generateDoc.rules.A7)
      if (!outputCheck.ok) {
        recordGroupAction({ accountId, threadId, threadName: input.threadName || threadId, messageId, result: 'failed', reason: outputCheck.reason })
        return
      }
      let finalText = outputCheck.text
      let mentions: TextMentions | undefined
      if (generateDoc.rules.C4 !== false) {
        const senderId = message.senderId?.trim() ?? ''
        if (!senderId) {
          recordGroupAction({ accountId, threadId, threadName: input.threadName || threadId, messageId, result: 'skipped', reason: 'sender_unknown' })
          return
        }
        let members: readonly GroupMember[] = []
        try {
          members = await (deps.listGroupMembers ?? (async (): Promise<readonly GroupMember[]> => (await wechatApi.listGroupMembers(accountId, threadId, 50)).items))(accountId, threadId, 50)
        }
        catch {
          members = []
        }
        const member = members.find(item => item?.id === senderId) ?? null
        const label = member ? memberMentionLabel(member) : ''
        if (!label) {
          recordGroupAction({ accountId, threadId, threadName: input.threadName || threadId, messageId, result: 'skipped', reason: 'sender_unresolved' })
          return
        }
        const prefix = `@${label}\u2005`
        finalText = prefix + outputCheck.text
        mentions = {
          userIds: [senderId],
          positions: [{ start: 0, end: prefix.length, index: 0 }],
        }
      }
      const recheckClock = Date.now()
      const recheckDoc = getSupportRulesSnapshot(accountId)
      let recheckMessage: Message | null = null
      try {
        const recheckRead = deps.readMessages ?? (async (): Promise<readonly Message[]> => (await wechatApi.listMessages(accountId, threadId, 50)).items)
        const recheckItems = await recheckRead(accountId, threadId, 50)
        recheckMessage = (Array.isArray(recheckItems) ? recheckItems : []).find(item => item?.id === messageId) ?? null
      }
      catch {
        recheckMessage = null
      }
      const redecision = decideGroupArrival({
        doc: recheckDoc,
        accountId,
        groupId: threadId,
        message: recheckMessage,
        now: recheckClock,
        scopes: {
          ...groupSentScopes(accountId, threadId, recheckClock),
          dedup: readRuntime(accountId, recheckClock).dedup,
        },
        ackAccount: recheckDoc.acknowledged[mentionAllAckKey()] === true,
        ackGroup: recheckDoc.acknowledged[mentionAllAckKey(threadId)] === true,
      })
      if (!redecision.allow) {
        recordGroupAction({ accountId, threadId, threadName: input.threadName || threadId, messageId, result: 'skipped', reason: redecision.reason })
        return
      }
      recordOwnSendPending({ accountId, groupId: threadId, intentId: intentKey, clientId: intentKey })
      let intent: SendIntent
      try {
        intent = await (deps.sendText ?? wechatApi.sendText)(accountId, threadId, finalText, {
          idempotencyKey: intentKey,
          ...(mentions ? { mentions } : {}),
        })
        reconcileGroupOwnSend({
          accountId,
          groupId: threadId,
          intentId: intent.id,
          placeholderIntentId: intentKey,
          clientId: intent.clientId,
        })
        if (!SEND_TERMINAL_STATES.has(intent.state))
          intent = (await pollGroupSend({ accountId, sendId: intent.id, deps })) ?? intent
      }
      catch {
        recordGroupAction({ accountId, threadId, threadName: input.threadName || threadId, messageId, result: 'failed', reason: 'needs_review' })
        return
      }
      if (intent.state === 'accepted') {
        recordGroupSend({ accountId, groupId: threadId, at: Date.now() })
        recordGroupQuestion({ accountId, groupId: threadId, text: message.body ?? '' })
        recordGroupAction({ accountId, threadId, threadName: input.threadName || threadId, messageId, result: 'success', reason: 'sent' })
        return
      }
      if (intent.state === 'failed' || intent.state === 'cancelled') {
        recordGroupAction({ accountId, threadId, threadName: input.threadName || threadId, messageId, result: 'failed', reason: 'send_failed' })
        return
      }
      recordGroupAction({ accountId, threadId, threadName: input.threadName || threadId, messageId, result: 'failed', reason: 'needs_review' })
    }
    catch {
      recordGroupAction({ accountId, threadId, threadName: input.threadName || threadId, messageId, result: 'failed', reason: 'generation_failed' })
    }
  }
  catch {
    // The seam runs inside the engine's event handler: nothing may escape from here.
  }
}

/**
 * Record that a person spoke in one group, so the PRD C7 pause goes live there.
 *
 * This is the only anchor write in this module and the only production writer of a
 * group human anchor: the direct path requires a workbench state a group can never
 * hold (contract C11.2-4), so without it a colleague speaking in a group would never
 * silence the AI. The engine already filters out `origin === 'local_send'`, so an
 * automatic reply never reaches here and hard rule C3.2 (only a human writes the
 * anchor) still holds. A blank account and a blank, space- or tab-only group id are
 * rejected, and nothing at all is stored for them. Ids are written exactly as the
 * engine passes them, so the gate always reads the anchor back under the same key it
 * uses for the thread. The anchor document itself stays in `support-human-at.ts`; no
 * copy is kept here.
 */
function noteGroupHumanSend(input: SupportGroupHumanSendInput): void {
  try {
    const accountId = typeof input?.accountId === 'string' ? input.accountId : ''
    const threadId = typeof input?.threadId === 'string' ? input.threadId : ''
    if (!accountId.trim() || !threadId.trim())
      return
    recordHumanMessage({ accountId, threadId, at: input.at })
  }
  catch {
    // The seam runs inside the engine's event handler: nothing may escape from here.
  }
}

/** Install the group seam; registering replaces any previous seam. */
export function installGroupAuto(deps: GroupAutoDeps = {}): void {
  registerSupportGroupAuto({
    noteIncoming: input => { void evaluateIncoming(input, deps) },
    noteHumanSend: noteGroupHumanSend,
    isOwnSend,
    noteSendUpdate,
  })
}

installGroupAuto()
