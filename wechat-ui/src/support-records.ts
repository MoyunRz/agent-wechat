/**
 * Automatic-action records: the local audit log for every automatic support
 * action (PRD 6.7, technical contract section 3 ruling 1).
 *
 * The store is independent of the automatic-rules document on purpose. It never
 * reads rules or account state and never decides whether an action should have
 * happened: the caller passes every decision (the master switch, the "ever
 * enabled" flag, the saved sub-switch flag, the outcome) as an explicit input,
 * so this module stays a pure storage and guard layer with no React, i18n or
 * rules-module dependency.
 *
 * Stored document, key `wx-support-records-${accountId}`:
 *
 * ```json
 * { "version": 1, "records": [/* newest first, at most 200 *\/] }
 * ```
 *
 * Records hold canonical values only: `type`, `result`, `action` and `reason`
 * are stable codes (`'auto_send'`, `'master_paused'`, ...) that the UI
 * translates. Localized labels must never be persisted here.
 */

/** Hard ring cap: the newest 200 records survive; older entries are dropped. */
export const AUTO_RECORD_LIMIT = 200

export const AUTO_RECORD_TYPES = ['auto_reply', 'friend_request', 'group_reply', 'lead_analysis'] as const
export const AUTO_RECORD_RESULTS = ['success', 'skipped', 'failed', 'paused'] as const

export type AutoRecordType = typeof AUTO_RECORD_TYPES[number]
export type AutoRecordResult = typeof AUTO_RECORD_RESULTS[number]

export type AutoRecord = {
  id: string
  at: number
  type: AutoRecordType
  /** Thread, contact-request or lead id the action was about; null when unknown. */
  objectId: string | null
  /** Display name captured at the time of the action; stored as given. */
  objectName: string
  /** Stable action code, for example `auto_send` or `pause_skip`. */
  action: string
  result: AutoRecordResult
  /** Stable reason code, for example `master_paused`. Empty when not applied. */
  reason: string
  /** Idempotency key: two records with the same key never coexist. */
  dedupeKey?: string
}

/**
 * Ruling 1: a message arriving during the paused state is recorded as a
 * pause-skip only when the account has ever enabled and saved one of the six
 * automatic sub-switches (A1/B1/C1/D8/A3/B5).
 *
 * - `everEnabled` is the sticky flag from the **saved** rules document, so an
 *   unsaved enable does not count (boundary c).
 * - `everEnabled` stays true after every sub-switch is turned off and saved, so
 *   a paused message is still recorded (boundary d). Turning the sub-switch on
 *   and saving it sets `savedAutoSwitchEnabled` (boundary e's counterpart).
 * - Changing a limit only (A10 and friends) sets neither flag (boundary e).
 * - "Restoring defaults" clears `everEnabled`; the caller owns that.
 */
export type PauseSkipGate = {
  masterEnabled: boolean
  everEnabled: boolean
  savedAutoSwitchEnabled: boolean
}

/** Input for one incoming item skipped because the master switch is off. */
export type PauseSkipInput = {
  accountId: string
  at: number
  type: AutoRecordType
  threadId: string
  threadName: string
  messageId: string
  gate: PauseSkipGate
}

export type ActionRecordInput = {
  accountId: string
  masterEnabled: boolean
  record: Omit<AutoRecord, 'id' | 'at'> & { at?: number }
}

/** Fixed action and reason codes for the paused state. */
export const PAUSE_SKIP_ACTION = 'pause_skip'
export const MASTER_PAUSED_REASON = 'master_paused'
export const PAUSE_SKIP_DEDUPE_PREFIX = 'pause-skip:'

const STORAGE_PREFIX = 'wx-support-records-'
/** Dispatched on `window` after every write so other modules can re-read. */
export const AUTO_RECORDS_EVENT = 'wx-support-records-changed'

let writeCounter = 0

const listeners = new Map<string, Set<() => void>>()
const snapshotCache = new Map<string, { raw: string, records: readonly AutoRecord[] }>()

/** Storage key for one account; exported so tests and tools can inspect it. */
export function autoRecordsStorageKey(accountId: string): string {
  return `${STORAGE_PREFIX}${accountId}`
}

/** Dedupe key that ties a pause-skip record to one incoming message. */
export function pauseSkipDedupeKey(messageId: string): string {
  return `${PAUSE_SKIP_DEDUPE_PREFIX}${messageId}`
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function isType(value: unknown): value is AutoRecordType {
  return typeof value === 'string' && (AUTO_RECORD_TYPES as readonly string[]).includes(value)
}

function isResult(value: unknown): value is AutoRecordResult {
  return typeof value === 'string' && (AUTO_RECORD_RESULTS as readonly string[]).includes(value)
}

function text(value: unknown): string {
  return typeof value === 'string' ? value : ''
}

function stamp(value: unknown): number {
  return typeof value === 'number' && Number.isFinite(value) ? Math.floor(value) : 0
}

function normalizeAutoRecord(value: unknown): AutoRecord | null {
  if (!isRecord(value))
    return null
  if (!isType(value.type) || !isResult(value.result))
    return null
  const record: AutoRecord = {
    id: text(value.id),
    at: stamp(value.at),
    type: value.type,
    objectId: typeof value.objectId === 'string' && value.objectId ? value.objectId : null,
    objectName: text(value.objectName),
    action: text(value.action),
    result: value.result,
    reason: text(value.reason),
  }
  if (typeof value.dedupeKey === 'string' && value.dedupeKey)
    record.dedupeKey = value.dedupeKey
  return record
}

/**
 * Malformed bytes, a wrong shape or an unknown document version read back as an
 * empty list; a damaged audit log must never throw at the interface. Entries
 * that fail validation are dropped, the rest keep their stored (newest first)
 * order and are cut to the ring cap.
 */
function parseAutoRecords(raw: string): AutoRecord[] {
  if (!raw)
    return []
  let parsed: unknown
  try {
    parsed = JSON.parse(raw) as unknown
  }
  catch {
    return []
  }
  if (!isRecord(parsed) || parsed.version !== 1 || !Array.isArray(parsed.records))
    return []
  const records: AutoRecord[] = []
  for (const entry of parsed.records as unknown[]) {
    const record = normalizeAutoRecord(entry)
    if (record)
      records.push(record)
    if (records.length >= AUTO_RECORD_LIMIT)
      break
  }
  return records
}

function readRaw(accountId: string): string {
  if (!accountId || typeof window === 'undefined')
    return ''
  try {
    return window.localStorage.getItem(autoRecordsStorageKey(accountId)) ?? ''
  }
  catch {
    // Storage can be blocked (private mode, disabled cookies); read as empty.
    return ''
  }
}

/** True when a stored record already carries this idempotency key. */
function hasDedupeKey(records: AutoRecord[], dedupeKey: string | undefined): boolean {
  if (!dedupeKey)
    return false
  for (const record of records) {
    if (record.dedupeKey && record.dedupeKey === dedupeKey)
      return true
  }
  return false
}

/**
 * Ids are deterministic enough to stay stable in a log view (`r-{at}-{n}`) and
 * bumped past any existing id so a reload cannot collide.
 */
function uniqueId(records: AutoRecord[], at: number): string {
  const taken = new Set(records.map(record => record.id))
  let candidate = ''
  do {
    writeCounter += 1
    candidate = `r-${at}-${writeCounter}`
  }
  while (taken.has(candidate))
  return candidate
}

function notify(accountId: string): void {
  if (typeof window !== 'undefined') {
    try {
      window.dispatchEvent(new CustomEvent(AUTO_RECORDS_EVENT, { detail: { accountId } }))
    }
    catch {
      // A missing CustomEvent implementation must not break a write.
    }
  }
  for (const listener of [...(listeners.get(accountId) ?? [])])
    listener()
}

/** A cached snapshot must not be editable through the array handed to a view. */
function frozenCopy(records: AutoRecord[]): readonly AutoRecord[] {
  return Object.freeze([...records])
}

function commit(accountId: string, records: AutoRecord[]): void {
  const raw = JSON.stringify({ version: 1, records })
  try {
    if (typeof window !== 'undefined')
      window.localStorage.setItem(autoRecordsStorageKey(accountId), raw)
    snapshotCache.set(accountId, { raw, records: frozenCopy(records) })
  }
  catch {
    // A failed write leaves the previous snapshot in place; mounted views
    // still re-read below.
  }
  notify(accountId)
}

/** Prepend one record and re-apply the ring cap. */
function withNewRecord(records: AutoRecord[], record: AutoRecord): AutoRecord[] {
  return [record, ...records].slice(0, AUTO_RECORD_LIMIT)
}

/**
 * Ruling 1 gate. The paused state produces exactly this one record kind, and no
 * pause-skip is written while the master switch is on.
 */
export function shouldRecordPauseSkip(gate: PauseSkipGate): boolean {
  return !gate.masterEnabled && (gate.everEnabled || gate.savedAutoSwitchEnabled)
}

/**
 * Record one incoming item that arrived while the master switch was off.
 * Returns `null` when the gate refuses (default-all-off state, an unsaved
 * enable, a limit-only change, or a live master switch) and when the same
 * `messageId` was already recorded, so a replayed SSE event or a page reload
 * never writes the skip twice.
 */
export function appendPauseSkip(input: PauseSkipInput): AutoRecord | null {
  if (!input.accountId || !shouldRecordPauseSkip(input.gate))
    return null
  const at = stamp(input.at) || Date.now()
  const dedupeKey = input.messageId ? pauseSkipDedupeKey(input.messageId) : undefined
  const records = loadAutoRecords(input.accountId)
  if (hasDedupeKey(records, dedupeKey))
    return null
  const record: AutoRecord = {
    id: uniqueId(records, at),
    at,
    type: input.type,
    objectId: input.threadId || null,
    objectName: input.threadName,
    action: PAUSE_SKIP_ACTION,
    result: 'paused',
    reason: MASTER_PAUSED_REASON,
    ...(dedupeKey ? { dedupeKey } : {}),
  }
  commit(input.accountId, withNewRecord(records, record))
  return record
}

/**
 * Record an action that actually ran: success, skipped or failed. The master
 * switch is re-checked here, so a demo or replay button that forgot the guard
 * cannot add action records while automatic takeover is off. `paused` records
 * come from `appendPauseSkip` only; a record with its `dedupeKey` already stored
 * is dropped and returns `null`.
 */
export function appendActionRecord(input: ActionRecordInput): AutoRecord | null {
  if (!input.accountId || !input.masterEnabled)
    return null
  const normalized = normalizeAutoRecord({ ...input.record, id: '', at: input.record.at ?? Date.now() })
  if (!normalized || normalized.result === 'paused')
    return null
  const records = loadAutoRecords(input.accountId)
  if (hasDedupeKey(records, normalized.dedupeKey))
    return null
  const record: AutoRecord = { ...normalized, id: uniqueId(records, normalized.at) }
  commit(input.accountId, withNewRecord(records, record))
  return record
}

/** Newest first, at most `AUTO_RECORD_LIMIT` entries; a mutable copy. */
export function loadAutoRecords(accountId: string): AutoRecord[] {
  return [...getAutoRecordsSnapshot(accountId)]
}

/** True when the account has at least one readable record. */
export function hasStoredAutoRecords(accountId: string): boolean {
  return getAutoRecordsSnapshot(accountId).length > 0
}

/**
 * A stable snapshot for `useSyncExternalStore`: the same stored bytes return
 * the same (frozen) array reference until the next write.
 */
export function getAutoRecordsSnapshot(accountId: string): readonly AutoRecord[] {
  const raw = readRaw(accountId)
  const cached = snapshotCache.get(accountId)
  if (cached && cached.raw === raw)
    return cached.records
  const records = frozenCopy(parseAutoRecords(raw))
  snapshotCache.set(accountId, { raw, records })
  return records
}

/** Drop the account's stored key and notify. The UI owns the confirmation. */
export function clearAutoRecords(accountId: string): void {
  if (!accountId)
    return
  snapshotCache.delete(accountId)
  try {
    if (typeof window !== 'undefined')
      window.localStorage.removeItem(autoRecordsStorageKey(accountId))
  }
  catch {
    // Nothing left to notify about; mounted views still re-read below.
  }
  notify(accountId)
}

/** Subscribe to writes for one account; returns the unsubscribe function. */
export function subscribeAutoRecords(accountId: string, listener: () => void): () => void {
  if (!accountId)
    return () => {}
  let set = listeners.get(accountId)
  if (!set) {
    set = new Set<() => void>()
    listeners.set(accountId, set)
  }
  set.add(listener)
  return () => {
    const current = listeners.get(accountId)
    if (!current)
      return
    current.delete(listener)
    if (!current.size)
      listeners.delete(accountId)
  }
}
