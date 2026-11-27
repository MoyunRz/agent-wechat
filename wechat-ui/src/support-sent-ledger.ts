/**
 * Independent send ledger for automatic takeover (architect supplement C2).
 *
 * The four frequency layers of `checkFrequency` (PRD 6.7, A10/A11/C8/C9) need one
 * timestamp array per scope. The 200-entry ring in `support-records.ts` cannot
 * serve that: it truncates at 200 entries and drops a record whose `dedupeKey`
 * already exists, so a busy account's 24-hour count silently under-reports. This
 * module is the frequency ledger; the records store stays the display log.
 *
 * Frequency control reads only this key and the record panel reads only
 * `wx-support-records-*`. Neither may substitute for the other (C2.1, C2.8).
 *
 * Stored document, key `wx-support-sent-${accountId}`:
 *
 * ```json
 * { "version": 1,
 *   "threads":       { "[threadId]": [epochMs, ...] },
 *   "customers":     { "[customerWxid]": [epochMs, ...] },
 *   "groups":        { "[@chatroomId]": [epochMs, ...] },
 *   "accountGroups": [epochMs, ...],
 *   "account":       [epochMs, ...],
 *   "friendAccepts": [epochMs, ...] }
 * ```
 *
 * A single-chat `threadId` is the customer wxid and a group `threadId` is the
 * `@chatroom` id, so `threads` and `customers`/`groups` overlap by design; the
 * derived buckets are written together because `checkFrequency` takes four arrays
 * in one call (C2.2). `accountGroups` holds every automatic send that landed in a
 * group and is the C9 feed; `account` holds every automatic send, group or direct,
 * and is used only for capacity and eviction accounting. A direct reply must never
 * spend the account's group budget, so the two lists are kept apart.
 *
 * Automatic friend accepts (PRD 6.7 B6/B7) are a fifth, separate dimension. An
 * applicant is not a contact yet, so an accepted request carries no thread id,
 * customer wxid or `@chatroom` id — and `recordSend` returns silently when its
 * `threadId` is empty. `friendAccepts` therefore holds one timestamp per accept
 * that reached the terminal `accepted` state, and `recordFriendAccept` is the only
 * writer. It is account-wide, never part of the four reply-frequency arrays
 * `sentScopes` returns, and never charged to `account`/`accountGroups`, because an
 * accept is not a send.
 *
 * The ledger is fire-and-forget (C2.5): it never throws, it reads a damaged
 * document as empty and repairs it on the next write, and a caller that cannot
 * read it counts zero, so storage trouble never stops the automation. The last
 * lines of defence stay with the daemon: its per-thread 30-second send interval
 * and the one-hour send breaker a `needs_review` trips.
 *
 * Writing is the automatic chain's exclusive duty: exactly one entry per intent
 * whose poll reached the terminal `accepted` state. `queued`, `submitting`,
 * `failed`, `needs_review`, `cancelled` and every human send write nothing.
 */

/** Timestamps older than this are outside every window the rule matrix offers. */
export const SENT_LEDGER_RETENTION_MS = 24 * 60 * 60 * 1000
/** Oldest entries are dropped from the head once one bucket holds this many. */
export const SENT_BUCKET_LIMIT = 500
/** Ceiling for the whole document; the oldest entries across all buckets go. */
export const SENT_DOCUMENT_LIMIT = 5000

export const SENT_LEDGER_VERSION = 1

export type SentLedgerDocument = {
  version: 1
  /** Per-conversation send times, keyed by thread id. */
  threads: Record<string, number[]>
  /** Per-customer send times, keyed by the customer wxid. */
  customers: Record<string, number[]>
  /** Per-group send times, keyed by the `@chatroom` id. */
  groups: Record<string, number[]>
  /**
   * Timestamps of automatic sends that landed in a group, account-wide: this is
   * the C9 feed `checkFrequency` reads as `accountGroupSentAt`. `account` stays
   * the complete list of automatic sends and is used only for capacity and
   * eviction accounting, so a direct reply never spends the group budget.
   */
  accountGroups: number[]
  /** Every automatic send on this account, oldest first; capacity accounting only. */
  account: number[]
  /**
   * Timestamps of automatic friend accepts that reached the terminal `accepted`
   * state, oldest first (PRD 6.7 B6/B7). Account-wide and independent of the
   * send buckets: the window check counts this list over 60 minutes (B6) and
   * over the 24 hours this document retains (B7).
   */
  friendAccepts: number[]
}

/** The four arrays `checkFrequency` takes, in that module's parameter order. */
export type SentScopes = {
  threadSentAt: number[]
  customerSentAt: number[]
  groupSentAt: number[]
  /** Group sends only, account-wide (C9); a direct send never appears here. */
  accountSentAt: number[]
}

const STORAGE_PREFIX = 'wx-support-sent-'

/** Storage key for one account; exported so tests and tools can inspect it. */
export function sentLedgerStorageKey(accountId: string): string {
  return `${STORAGE_PREFIX}${accountId}`
}

function emptyLedger(): SentLedgerDocument {
  return {
    version: SENT_LEDGER_VERSION,
    threads: {},
    customers: {},
    groups: {},
    accountGroups: [],
    account: [],
    friendAccepts: [],
  }
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

/** Finite numbers only, ascending: head-drop eviction and the window trim rely on it. */
function stampList(value: unknown): number[] {
  if (!Array.isArray(value))
    return []
  const out: number[] = []
  for (const item of value) {
    if (typeof item === 'number' && Number.isFinite(item))
      out.push(Math.floor(item))
  }
  out.sort((left, right) => left - right)
  return out
}

/** One entry per object key; blank keys and empty lists are dropped. */
function stampBuckets(value: unknown): Record<string, number[]> {
  const out: Record<string, number[]> = {}
  if (!isRecord(value))
    return out
  for (const [key, list] of Object.entries(value)) {
    if (!key)
      continue
    const stamps = stampList(list)
    if (stamps.length)
      out[key] = stamps
  }
  return out
}

/** Union of every bucket's stamps, oldest first; duplicates are kept. */
function unionStamps(buckets: Record<string, number[]>): number[] {
  const all: number[] = []
  for (const stamps of Object.values(buckets))
    all.push(...stamps)
  all.sort((left, right) => left - right)
  return all
}

function normalizeLedger(raw: unknown): SentLedgerDocument {
  if (!isRecord(raw) || raw.version !== SENT_LEDGER_VERSION)
    return emptyLedger()
  const groups = stampBuckets(raw.groups)
  // One-time upgrade path: a document written before `accountGroups` existed
  // records group sends only under `groups`, so read the account-wide group feed
  // from the union of those buckets. Every stamp counts, duplicates included,
  // because each group send is its own account-level send. The next write stores
  // the derived list in its own field and the upgrade never runs again.
  const accountGroups = Array.isArray(raw.accountGroups)
    ? stampList(raw.accountGroups)
    : stampList(unionStamps(groups))
  return {
    version: SENT_LEDGER_VERSION,
    threads: stampBuckets(raw.threads),
    customers: stampBuckets(raw.customers),
    groups,
    accountGroups,
    account: stampList(raw.account),
    // Documents written before the accept dimension existed simply have no
    // accepts yet; a missing field reads as empty, so this is not a migration.
    friendAccepts: stampList(raw.friendAccepts),
  }
}

/**
 * Drop entries older than the retention window. `now - timestamp < retentionMs`
 * is the boundary `countWithinWindow` uses, so a stamp exactly 24 hours old is
 * gone here and would not have counted there either (C2.3, C2.4).
 */
function trimLedger(ledger: SentLedgerDocument, now: number): SentLedgerDocument {
  const keep = (list: number[]): number[] => (
    list.filter(timestamp => now - timestamp < SENT_LEDGER_RETENTION_MS)
  )
  const trimBuckets = (buckets: Record<string, number[]>): Record<string, number[]> => (
    mapBuckets(buckets, keep)
  )
  return {
    version: SENT_LEDGER_VERSION,
    threads: trimBuckets(ledger.threads),
    customers: trimBuckets(ledger.customers),
    groups: trimBuckets(ledger.groups),
    accountGroups: keep(ledger.accountGroups),
    account: keep(ledger.account),
    // Same 24-hour retention as the send buckets: B6 counts a shorter rolling
    // window out of this list, and B7 counts exactly this one.
    friendAccepts: keep(ledger.friendAccepts),
  }
}

/** Rebuild a bucket map through `transform`, dropping lists that end up empty. */
function mapBuckets(
  buckets: Record<string, number[]>,
  transform: (list: number[]) => number[],
): Record<string, number[]> {
  const out: Record<string, number[]> = {}
  for (const [key, list] of Object.entries(buckets)) {
    const next = transform(list)
    if (next.length)
      out[key] = next
  }
  return out
}

function countStamps(ledger: SentLedgerDocument): number {
  let total = ledger.account.length + ledger.accountGroups.length + ledger.friendAccepts.length
  for (const buckets of [ledger.threads, ledger.customers, ledger.groups]) {
    for (const list of Object.values(buckets))
      total += list.length
  }
  return total
}

/**
 * Capacity handling never throws and never loses the entry just written: the
 * newest timestamps survive, so eviction takes from the oldest end only — each
 * bucket first, then the globally oldest entries until the document fits (C2.4).
 */
function capLedger(ledger: SentLedgerDocument): SentLedgerDocument {
  const capBucket = (list: number[]): number[] => (
    list.length > SENT_BUCKET_LIMIT ? list.slice(list.length - SENT_BUCKET_LIMIT) : list
  )
  const capped: SentLedgerDocument = {
    version: SENT_LEDGER_VERSION,
    threads: mapBuckets(ledger.threads, capBucket),
    customers: mapBuckets(ledger.customers, capBucket),
    groups: mapBuckets(ledger.groups, capBucket),
    accountGroups: capBucket(ledger.accountGroups),
    account: capBucket(ledger.account),
    friendAccepts: capBucket(ledger.friendAccepts),
  }
  let overflow = countStamps(capped) - SENT_DOCUMENT_LIMIT
  if (overflow <= 0)
    return capped

  const lists: number[][] = [capped.account, capped.accountGroups, capped.friendAccepts]
  for (const buckets of [capped.threads, capped.customers, capped.groups]) {
    for (const list of Object.values(buckets))
      lists.push(list)
  }
  while (overflow > 0) {
    // Remove the single globally oldest head, then re-scan. Lists are ascending,
    // so one pass over the heads finds the oldest entry present.
    let oldestIndex = -1
    let oldest: number | null = null
    for (let index = 0; index < lists.length; index += 1) {
      const head = lists[index][0]
      if (head === undefined)
        continue
      if (oldest === null || head < oldest) {
        oldest = head
        oldestIndex = index
      }
    }
    if (oldestIndex < 0)
      break
    lists[oldestIndex].shift()
    overflow -= 1
  }
  return {
    version: SENT_LEDGER_VERSION,
    threads: mapBuckets(capped.threads, list => list),
    customers: mapBuckets(capped.customers, list => list),
    groups: mapBuckets(capped.groups, list => list),
    accountGroups: capped.accountGroups,
    account: capped.account,
    friendAccepts: capped.friendAccepts,
  }
}

function readRaw(accountId: string): string | null {
  if (!accountId || typeof window === 'undefined')
    return null
  try {
    return window.localStorage.getItem(sentLedgerStorageKey(accountId))
  }
  catch {
    // Blocked storage reads as no ledger; the automation keeps running.
    return null
  }
}

function writeLedger(accountId: string, ledger: SentLedgerDocument): void {
  if (!accountId || typeof window === 'undefined')
    return
  try {
    window.localStorage.setItem(sentLedgerStorageKey(accountId), JSON.stringify(ledger))
  }
  catch {
    // A full or blocked store loses the ledger entry but must not fail the send.
  }
}

/** Malformed bytes, a wrong shape or an unknown version: nothing usable. */
function parseLedger(raw: string | null): SentLedgerDocument | null {
  if (raw === null || raw === '')
    return null
  let parsed: unknown
  try {
    parsed = JSON.parse(raw) as unknown
  }
  catch {
    return null
  }
  return isRecord(parsed) && parsed.version === SENT_LEDGER_VERSION
    ? normalizeLedger(parsed)
    : null
}

/**
 * Read the account's ledger trimmed to the retention window. A missing,
 * unreadable or malformed value yields an empty ledger — never a throw — and a
 * malformed value is repaired by writing a fresh empty document (C2.5).
 */
export function loadSentLedger(accountId: string, now = Date.now()): SentLedgerDocument {
  const raw = readRaw(accountId)
  if (raw === null || raw === '')
    return emptyLedger()
  const parsed = parseLedger(raw)
  if (parsed === null) {
    writeLedger(accountId, emptyLedger())
    return emptyLedger()
  }
  return trimLedger(parsed, now)
}

/**
 * Record one accepted automatic send. The timestamp is appended to every scope
 * that contains it, so a later `checkFrequency` call reads all four arrays from
 * one document; the account-wide bucket takes only sends that landed in a group.
 * Retention trimming and capacity caps apply on write too (C2.4).
 */
export function recordSend(input: {
  accountId: string
  threadId: string
  /** Customer wxid; a direct thread's `threadId` already is that wxid. */
  customerWxid?: string | null
  /** `@chatroom` id when the send landed in a group. */
  groupId?: string | null
  at?: number
}, now = Date.now()): void {
  const { accountId, threadId } = input
  if (!accountId || !threadId)
    return
  const at = typeof input.at === 'number' && Number.isFinite(input.at) ? Math.floor(input.at) : now
  const ledger = trimLedger(parseLedger(readRaw(accountId)) ?? emptyLedger(), now)
  const customer = input.customerWxid?.trim() ?? ''
  const group = input.groupId?.trim() ?? ''

  const append = (buckets: Record<string, number[]>, key: string): void => {
    buckets[key] = [...(buckets[key] ?? []), at].sort((left, right) => left - right)
  }
  append(ledger.threads, threadId)
  if (customer)
    append(ledger.customers, customer)
  if (group) {
    append(ledger.groups, group)
    // Only a send that reached a group spends the account's C9 group budget.
    ledger.accountGroups = [...ledger.accountGroups, at].sort((left, right) => left - right)
  }
  // `account` keeps every send, direct included, for capacity and eviction accounting.
  ledger.account = [...ledger.account, at].sort((left, right) => left - right)

  writeLedger(accountId, capLedger(ledger))
}

/**
 * Record one accepted automatic friend accept (PRD 6.7 B6/B7).
 *
 * This is a separate writer, not a `recordSend` caller: `recordSend` requires a
 * `threadId` and returns silently when it is empty, and an applicant who is not a
 * contact yet has no thread id, customer wxid or `@chatroom` id to pass. So the
 * accept dimension writes its own account-wide bucket and nothing else — never the
 * four reply-frequency arrays, and never `account`/`accountGroups`, because an
 * accept is not a send. As with `recordSend` this never throws: a blocked read
 * counts as an empty ledger and a failed write loses the entry only.
 *
 * Write timing (C8.14, mirroring C2.7 for sends): call this exactly once, after the
 * friend-accept operation reaches the terminal `accepted` state. Write nothing for
 * `queued`, `submitting`, `failed`, `needs_review` or `cancelled` — `needs_review`
 * is an unknown outcome already handed to a human, so recording it would
 * double-count an accept the human then completes.
 *
 * @param accountId Account the accept belongs to; a blank id writes nothing.
 * @param at Accept timestamp. Defaults to the current time; non-finite values do
 * the same, and fractional values are floored like every other stamp here.
 */
export function recordFriendAccept(accountId: string, at?: number): void {
  if (!accountId)
    return
  const now = Date.now()
  const stamp = typeof at === 'number' && Number.isFinite(at) ? Math.floor(at) : now
  const ledger = trimLedger(parseLedger(readRaw(accountId)) ?? emptyLedger(), now)
  ledger.friendAccepts = [...ledger.friendAccepts, stamp].sort((left, right) => left - right)

  writeLedger(accountId, capLedger(ledger))
}

/**
 * The four arrays `checkFrequency` expects, scoped to one send target. A scope
 * with no entries reads as an empty list, which the frequency check counts as
 * zero — the documented fail-open behaviour (C2.5). `accountSentAt` is the C9
 * scope: group sends only, taken from all of the account's groups.
 */
export function sentScopes(accountId: string, input: {
  threadId: string
  customerWxid?: string | null
  groupId?: string | null
}, now = Date.now()): SentScopes {
  const ledger = loadSentLedger(accountId, now)
  const customer = input.customerWxid?.trim() ?? ''
  const group = input.groupId?.trim() ?? ''
  return {
    threadSentAt: input.threadId ? [...(ledger.threads[input.threadId] ?? [])] : [],
    customerSentAt: customer ? [...(ledger.customers[customer] ?? [])] : [],
    groupSentAt: group ? [...(ledger.groups[group] ?? [])] : [],
    accountSentAt: [...ledger.accountGroups],
  }
}

/** Forget an account's ledger. Used by the account teardown path and by tests. */
export function clearSentLedger(accountId: string): void {
  if (!accountId || typeof window === 'undefined')
    return
  try {
    window.localStorage.removeItem(sentLedgerStorageKey(accountId))
  }
  catch {
    // Nothing left to clear.
  }
}
