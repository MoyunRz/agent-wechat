/**
 * Automatic group replies (W4 stage 1): the group gate core plus its own ledger.
 * `decideGroupArrival` answers, purely from the data it is given, whether one
 * fresh incoming group message may be answered automatically. The ledger keeps the
 * group send stamps and the C6 watermark under this module's own key, so a group
 * arrival never spends (or reads) the direct pipeline's thread or customer
 * buckets. Stage 1 does not send, generate or schedule: an eligible arrival is
 * only observed at `__groupAutoPendingForTests`, which stage 3 replaces.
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
import { clearHumanMessage, lastHumanAt, recordHumanMessage } from './support-human-at'
import { resolveGroupMentionHit } from './support-group-mention'
import { appendPauseSkip } from './support-records'
import type { FrequencyLayer, SupportFrequencyLimits } from './support-risk'
import { checkFrequency, countWithinWindow, hitHumanKeyword, isHumanPauseActive } from './support-risk'
import type { SupportRulesDocument } from './support-rules'
import { getSupportRulesSnapshot, hasEnabledAutoSwitch, mentionAllAckKey } from './support-rules'
import {
  SENT_BUCKET_LIMIT,
  SENT_DOCUMENT_LIMIT,
  SENT_LEDGER_RETENTION_MS,
  sentLedgerStorageKey,
} from './support-sent-ledger'
import { registerSupportGroupAuto, type SupportGroupHumanSendInput, type SupportGroupIncomingInput } from './store/engine'
import type { Message } from './types'

/** Recent window re-read to get the authoritative stored message for this arrival. */
export const GROUP_MESSAGE_LIST_LIMIT = 20
/** `mentions.state` value that proves the daemon read the mention list. */
export const MENTIONS_STATE_KNOWN = 'known'
/** The only message kind answered here: 1 = plain text. */
export const MESSAGE_TYPE_TEXT = 1
/** Shape version of this module's own ledger document. */
export const GROUP_LEDGER_VERSION = 1
/** Shape version of this module's own runtime document. */
export const GROUP_RUNTIME_VERSION = 1

const MINUTE_MS = 60 * 1000
const LEDGER_PREFIX = 'support-group-sends:v1:'
const RUNTIME_PREFIX = 'wx-support-group-auto-'
/** PRD defaults for C6 dedup and the PRD C7 pause, used when stored data is missing or unrecognised. */
const DEFAULT_DEDUP_MINUTES = 10
const DEFAULT_PAUSE_MINUTES = 5

/** Key of one account's group ledger; kept apart from `sentLedgerStorageKey`. */
export function groupLedgerStorageKey(accountId: string): string {
  const key = `${LEDGER_PREFIX}${accountId}`
  return key === sentLedgerStorageKey(accountId) ? `${key}-` : key
}

/** Key of one account's runtime state; the only reader/writer is this module. */
export function groupAutoRuntimeStorageKey(accountId: string): string {
  return `${RUNTIME_PREFIX}${accountId}`
}

/** Last question this group was answered, so C6 can recognise a repeat. */
export type GroupDedupEntry = { text: string, at: number }

/** This module's ledger: the two group scopes plus the C6 watermark. */
export type GroupSendLedger = {
  /** Group send times per `@chatroom` id (C8 feed). */
  groups: Record<string, number[]>
  /** Every group send on this account, oldest first (C9 feed). */
  accountGroups: number[]
  /** Newest answered question per group (C6 feed). */
  dedup: Record<string, GroupDedupEntry>
}

const emptyLedger = (): GroupSendLedger => ({ groups: {}, accountGroups: [], dedup: {} })

const isRecord = (value: unknown): value is Record<string, unknown> => (
  typeof value === 'object' && value !== null && !Array.isArray(value)
)

const finiteStamp = (value: unknown, fallback: number): number => (
  typeof value === 'number' && Number.isFinite(value) ? Math.floor(value) : fallback
)

const append = (list: number[], at: number): number[] => [...list, at].sort((left, right) => left - right)

/** Finite stamps only, ascending: the trim and the head-drop caps rely on order. */
function stampList(value: unknown): number[] {
  const items = Array.isArray(value) ? value : []
  return items.filter((item): item is number => typeof item === 'number' && Number.isFinite(item)).map(Math.floor).sort((left, right) => left - right)
}

/** One bucket map from unknown bytes; blank keys and emptied lists are dropped. */
function buckets(value: unknown, read: (entry: unknown) => number[]): Record<string, number[]> {
  const out: Record<string, number[]> = {}
  if (!isRecord(value))
    return out
  for (const [key, entry] of Object.entries(value)) {
    const list = key ? read(entry) : []
    if (list.length)
      out[key] = list
  }
  return out
}

/** Read one stored question watermark; anything malformed drops the entry. */
function readDedup(entry: unknown): GroupDedupEntry | null {
  if (!isRecord(entry) || typeof entry.text !== 'string' || !entry.text)
    return null
  return typeof entry.at === 'number' && Number.isFinite(entry.at) ? { text: entry.text, at: Math.floor(entry.at) } : null
}

/** Unknown version or shape reads empty; direct buckets are absent by construction. */
function normalizeLedger(raw: unknown): GroupSendLedger {
  if (!isRecord(raw) || raw.version !== GROUP_LEDGER_VERSION)
    return emptyLedger()
  const dedup: Record<string, GroupDedupEntry> = {}
  if (isRecord(raw.dedup)) {
    for (const [key, entry] of Object.entries(raw.dedup)) {
      const question = key ? readDedup(entry) : null
      if (question)
        dedup[key] = question
    }
  }
  return { groups: buckets(raw.groups, stampList), accountGroups: stampList(raw.accountGroups), dedup }
}

/**
 * Keep the ledger inside its agreed bounds in one pass: drop stamps and
 * watermarks older than the shared 24-hour retention, cap every bucket at 500,
 * then evict globally oldest stamps until the whole document fits 5000. The
 * newest entries always survive, so the live windows stay intact.
 */
function pruneLedger(ledger: GroupSendLedger, now: number): GroupSendLedger {
  const fresh = (list: number[]): number[] => list.filter(at => now - at < SENT_LEDGER_RETENTION_MS).slice(-SENT_BUCKET_LIMIT)
  const groups: Record<string, number[]> = {}
  for (const [key, list] of Object.entries(ledger.groups)) {
    const stamps = fresh(list)
    if (stamps.length)
      groups[key] = stamps
  }
  const dedup: Record<string, GroupDedupEntry> = {}
  for (const [key, entry] of Object.entries(ledger.dedup)) {
    if (now - entry.at < SENT_LEDGER_RETENTION_MS)
      dedup[key] = entry
  }
  const next: GroupSendLedger = { groups, accountGroups: fresh(ledger.accountGroups), dedup }
  const lists = [next.accountGroups, ...Object.values(next.groups)]
  // Lists are ascending, so the non-empty list with the oldest head is next to go.
  while (lists.reduce((sum, list) => sum + list.length, 0) > SENT_DOCUMENT_LIMIT) {
    const oldest = lists.filter(list => list.length).sort((left, right) => left[0] - right[0])[0]
    if (!oldest)
      break
    oldest.shift()
  }
  for (const [key, list] of Object.entries(next.groups)) {
    if (!list.length)
      delete next.groups[key]
  }
  return next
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

/** Fire-and-forget: a full or blocked store loses the entry, never the caller. */
function writeLedger(accountId: string, ledger: GroupSendLedger): void {
  if (!accountId)
    return
  try {
    store()?.setItem(groupLedgerStorageKey(accountId), JSON.stringify({ version: GROUP_LEDGER_VERSION, ...ledger }))
  }
  catch {
    // The gates then count zero for this entry; daemon send pacing stays the backstop.
  }
}

/** Read one account's ledger: absent, blocked or damaged bytes all read empty, never a throw. */
function readLedger(accountId: string, now: number): GroupSendLedger {
  try {
    const raw = accountId ? store()?.getItem(groupLedgerStorageKey(accountId)) ?? null : null
    return raw ? pruneLedger(normalizeLedger(JSON.parse(raw) as unknown), now) : emptyLedger()
  }
  catch {
    return emptyLedger()
  }
}

/** Read the account's group ledger, pruned to retention and capacity. Never throws. */
export function loadGroupLedger(accountId: string, now = Date.now()): GroupSendLedger {
  return readLedger(accountId, finiteStamp(now, Date.now()))
}

/** Read-modify-write; a blank account writes nothing and every write is pruned before store. */
function mutateLedger(accountId: string, now: number, mutate: (ledger: GroupSendLedger, at: number) => void): void {
  const at = finiteStamp(now, Date.now())
  if (!accountId)
    return
  const ledger = readLedger(accountId, at)
  mutate(ledger, at)
  writeLedger(accountId, pruneLedger(ledger, at))
}

/** Record one accepted automatic group send: only the two group scopes are written. */
export function recordGroupSend(input: { accountId: string, groupId: string, at?: number }, now = Date.now()): void {
  const { accountId, groupId } = input
  if (!groupId)
    return
  mutateLedger(accountId, now, (ledger, at) => {
    const stamp = finiteStamp(input.at, at)
    ledger.groups[groupId] = append(ledger.groups[groupId] ?? [], stamp)
    ledger.accountGroups = append(ledger.accountGroups, stamp)
  })
}

/** Store the question a group was last answered: the only writer of `dedup`. */
export function recordGroupQuestion(input: { accountId: string, groupId: string, text: string, at?: number }, now = Date.now()): void {
  const { accountId, groupId } = input
  const text = normalizeQuestionText(input.text)
  if (!groupId || !text)
    return
  mutateLedger(accountId, now, (ledger, at) => {
    ledger.dedup[groupId] = { text, at: finiteStamp(input.at, at) }
  })
}

/** The two arrays `checkFrequency` reads for a group; missing keys read empty. */
export function groupSentScopes(accountId: string, groupId: string, now = Date.now()): {
  groupSentAt: number[]
  accountGroupSentAt: number[]
} {
  const ledger = loadGroupLedger(accountId, now)
  return { groupSentAt: [...(ledger.groups[groupId] ?? [])], accountGroupSentAt: [...ledger.accountGroups] }
}

/** Forget an account's group ledger. Used by the teardown path and by tests. */
export function clearGroupLedger(accountId: string): void {
  if (!accountId)
    return
  try {
    store()?.removeItem(groupLedgerStorageKey(accountId))
  }
  catch {
    // Nothing left to clear.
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
  ledger: GroupSendLedger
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
 * This module's own runtime state, stored under `wx-support-group-auto-${accountId}`.
 *
 * Runtime only: the groups whose A4 keyword hit must be held until a person
 * resumes, plus which keyword caused it. It never holds user configuration (that is
 * `support-rules.ts`) and never holds a human utterance timestamp (that is
 * `support-human-at.ts`, whose document and version this module must not widen).
 * There is no failure counter: an automatic group send has no result yet in stage 1,
 * and inventing one would be a second settled-state model.
 */
export type GroupAutoRuntimeDocument = {
  version: 1
  /** Held group id -> the keyword that held it. */
  holds: Record<string, GroupHoldReason>
  /** Held group id -> which `rules.A4` keyword hit, for the audit trail. */
  keywords: Record<string, string>
}

const emptyRuntime = (): GroupAutoRuntimeDocument => ({ version: GROUP_RUNTIME_VERSION, holds: {}, keywords: {} })

/** Unknown version or shape reads empty; blank keys and unknown causes are dropped. */
function normalizeRuntime(raw: unknown): GroupAutoRuntimeDocument {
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
  return { version: GROUP_RUNTIME_VERSION, holds, keywords }
}

/** Absent, blocked or damaged bytes read as "no runtime state", never a throw. */
function readRuntime(accountId: string): GroupAutoRuntimeDocument {
  try {
    const raw = accountId ? store()?.getItem(groupAutoRuntimeStorageKey(accountId)) ?? null : null
    return raw ? normalizeRuntime(JSON.parse(raw) as unknown) : emptyRuntime()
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

/** Group ceilings only: a direct thread or customer budget is never charged here. */
function groupLimits(doc: SupportRulesDocument): SupportFrequencyLimits {
  const ceiling = (value: number): number => (Number.isFinite(value) && value >= 0 ? value : 0)
  return { perThreadHour: null, perCustomerDay: null, perGroupHour: ceiling(doc.rules.C8), accountGroupHour: ceiling(doc.rules.C9) }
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
  const { doc, groupId, message, now, ledger } = input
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
    const entry = ledger.dedup[groupId]
    const windowMs = finiteStamp(dedup?.window, DEFAULT_DEDUP_MINUTES) * MINUTE_MS
    if (entry && entry.text === question && countWithinWindow([entry.at], now, windowMs) > 0)
      return { allow: false, reason: 'duplicate_question' }
  }

  const check = checkFrequency({
    now,
    limits: groupLimits(doc),
    threadSentAt: [],
    customerSentAt: [],
    groupSentAt: ledger.groups[groupId] ?? [],
    accountGroupSentAt: ledger.accountGroups,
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
      ledger: loadGroupLedger(accountId, input.at),
      ackAccount: doc.acknowledged[mentionAllAckKey()] === true,
      ackGroup: doc.acknowledged[mentionAllAckKey(threadId)] === true,
    })
    if (decision.allow)
      __groupAutoPendingForTests.push({ accountId, groupId: threadId, messageId, at: input.at, reason: decision.reason })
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
  })
}

installGroupAuto()
