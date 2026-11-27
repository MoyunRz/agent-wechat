/**
 * Automatic group replies (W4 stage 1): the group gate core plus its own ledger.
 * `decideGroupArrival` answers, purely from the data it is given, whether one
 * fresh incoming group message may be answered automatically. The ledger keeps the
 * group send stamps and the C6 watermark under this module's own key, so a group
 * arrival never spends (or reads) the direct pipeline's thread or customer
 * buckets. Stage 1 does not send, generate or schedule: an eligible arrival is
 * only observed at `__groupAutoPendingForTests`, which stage 3 replaces.
 *
 * Every "no" is fail-closed: an unreadable document, a failed message read, an
 * unknown mention state, an unknown range or a spent ceiling all mean "do not
 * answer", and damaged limits fall back to the tighter value, never to unlimited.
 */

import { wechatApi } from './api'
import { resolveGroupMentionHit } from './support-group-mention'
import { appendPauseSkip } from './support-records'
import type { FrequencyLayer, SupportFrequencyLimits } from './support-risk'
import { checkFrequency, countWithinWindow } from './support-risk'
import type { SupportRulesDocument } from './support-rules'
import { getSupportRulesSnapshot, hasEnabledAutoSwitch, mentionAllAckKey } from './support-rules'
import {
  SENT_BUCKET_LIMIT,
  SENT_DOCUMENT_LIMIT,
  SENT_LEDGER_RETENTION_MS,
  sentLedgerStorageKey,
} from './support-sent-ledger'
import { registerSupportGroupAuto, type SupportGroupIncomingInput } from './store/engine'
import type { Message } from './types'

/** Recent window re-read for the authoritative message and the PRD C7 pause check. */
export const GROUP_MESSAGE_LIST_LIMIT = 20
/** `mentions.state` value that proves the daemon read the mention list. */
export const MENTIONS_STATE_KNOWN = 'known'
/** The only message kind answered here: 1 = plain text. */
export const MESSAGE_TYPE_TEXT = 1
/** Shape version of this module's own ledger document. */
export const GROUP_LEDGER_VERSION = 1

const MINUTE_MS = 60 * 1000
const LEDGER_PREFIX = 'support-group-sends:v1:'
/** PRD defaults for C6 dedup and the PRD C7 pause, used when stored data is missing or unrecognised. */
const DEFAULT_DEDUP_MINUTES = 10
const DEFAULT_PAUSE_MINUTES = 5

/** Key of one account's group ledger; kept apart from `sentLedgerStorageKey`. */
export function groupLedgerStorageKey(accountId: string): string {
  const key = `${LEDGER_PREFIX}${accountId}`
  return key === sentLedgerStorageKey(accountId) ? `${key}-` : key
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
  | 'duplicate_question'
  | 'limited_group'
  | 'limited_account'

export type GroupArrivalDecision =
  | { allow: false, reason: GroupRejectReason }
  | { allow: true, reason: 'eligible' }

export type GroupArrivalInput = {
  doc: SupportRulesDocument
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
  /** Recent messages of the same group, read by the PRD C7 pause check. */
  recent?: readonly Message[]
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

/** Timestamp of a stored message, or `null` when it cannot be read. */
function messageTime(message: Message | null): number | null {
  const raw = typeof message?.createdAt === 'string' ? Date.parse(message.createdAt) : Number.NaN
  return Number.isFinite(raw) ? raw : null
}

/**
 * Newest human utterance after the trigger, or `null` when there is none. An
 * outgoing stamp that is in this ledger is our own automatic send. An outgoing
 * message with no readable timestamp blocks as `now`: nothing proves it was ours,
 * and answering over an unexplained send is the unsafe side.
 */
function newestHumanOutgoingAt(input: {
  recent: readonly Message[]
  triggerAt: number
  now: number
  ledger: GroupSendLedger
  groupId: string
}): number | null {
  const automatic = new Set([...(input.ledger.groups[input.groupId] ?? []), ...input.ledger.accountGroups])
  let newest: number | null = null
  for (const message of input.recent) {
    if (message?.direction !== 'outgoing')
      continue
    const at = messageTime(message)
    if (at === null)
      return input.now
    if (automatic.has(at) || at <= input.triggerAt)
      continue
    if (newest === null || at > newest)
      newest = at
  }
  return newest
}

/** Only the two group layers can block here; an unexpected one stays group-blocked. */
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

  const pause = doc.rules.C7
  if (pause?.enabled !== false) {
    const humanAt = newestHumanOutgoingAt({
      recent: input.recent ?? [],
      triggerAt: messageTime(message) ?? Number.NEGATIVE_INFINITY,
      now,
      ledger,
      groupId,
    })
    const windowMs = finiteStamp(pause?.pause, DEFAULT_PAUSE_MINUTES) * MINUTE_MS
    if (humanAt !== null && countWithinWindow([humanAt], now, windowMs) > 0)
      return { allow: false, reason: 'human_pause' }
  }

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
      groupId: threadId,
      message,
      now: input.at,
      recent,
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

/** Install the group seam; registering replaces any previous seam. */
export function installGroupAuto(deps: GroupAutoDeps = {}): void {
  registerSupportGroupAuto({ noteIncoming: input => { void evaluateIncoming(input, deps) } })
}

installGroupAuto()
