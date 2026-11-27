/**
 * `lastHumanAt` for the human-priority pause (architect supplement C3).
 *
 * A12/C7 stop the automation for a while after a person answers a customer. The
 * pause needs the moment a human last spoke, and phase one keeps no such value:
 * `SupportThreadRecord` has no outbound send time and its `updatedAt` moves with
 * every streaming draft write, so deriving it from the thread record is wrong.
 * This module owns the timestamp independently (C3.1).
 *
 * Stored document, key `wx-support-human-at-${accountId}`:
 *
 * ```json
 * { "version": 1, "threads": { "[threadId]": epochMs } }
 * ```
 *
 * HARD RULE (C3.2): only a message a person sent writes here. The automatic
 * chain never writes — not when it schedules, not when it sends, not when the
 * send reaches `accepted`. If it did, A12 would freeze the automation after its
 * first reply and A12 would defeat A1.
 *
 * Three write sources exist and all three are wired:
 *  1. a workbench manual send that reached `accepted`,
 *  2. a main-chat manual send that reached `accepted`, both the synchronous
 *     response and the polled terminal state,
 *  3. an `outgoing` `message.committed` event whose `origin` is not
 *     `local_send`, i.e. a person replying from the phone or the official
 *     client, timed by `event.createdAt`.
 *
 * `origin === 'local_send'` never writes: this daemon's own HTTP sends arrive
 * with it and may have been made by the automation, and the rule is that whoever
 * started a send records it. Only the elected leader tab writes at all, so the
 * three sources agree on one clock and one document.
 */

export const HUMAN_AT_VERSION = 1

export type HumanAtDocument = {
  version: 1
  threads: Record<string, number>
}

const STORAGE_PREFIX = 'wx-support-human-at-'

/** Storage key for one account; exported so tests and tools can inspect it. */
export function humanAtStorageKey(accountId: string): string {
  return `${STORAGE_PREFIX}${accountId}`
}

function emptyDocument(): HumanAtDocument {
  return { version: HUMAN_AT_VERSION, threads: {} }
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function normalizeDocument(raw: unknown): HumanAtDocument {
  if (!isRecord(raw) || raw.version !== HUMAN_AT_VERSION)
    return emptyDocument()
  const threads: Record<string, number> = {}
  if (isRecord(raw.threads)) {
    for (const [threadId, value] of Object.entries(raw.threads)) {
      if (!threadId)
        continue
      if (typeof value === 'number' && Number.isFinite(value))
        threads[threadId] = Math.floor(value)
    }
  }
  return { version: HUMAN_AT_VERSION, threads }
}

function readRaw(accountId: string): string {
  if (!accountId || typeof window === 'undefined')
    return ''
  try {
    return window.localStorage.getItem(humanAtStorageKey(accountId)) ?? ''
  }
  catch {
    return ''
  }
}

/** Read the whole document; unusable bytes read as an empty one, never a throw. */
export function loadHumanAt(accountId: string): HumanAtDocument {
  const raw = readRaw(accountId)
  if (!raw)
    return emptyDocument()
  try {
    return normalizeDocument(JSON.parse(raw) as unknown)
  }
  catch {
    return emptyDocument()
  }
}

function writeDocument(accountId: string, document: HumanAtDocument): void {
  if (!accountId || typeof window === 'undefined')
    return
  try {
    window.localStorage.setItem(humanAtStorageKey(accountId), JSON.stringify(document))
  }
  catch {
    // A blocked or full store loses the pause; it must not fail the human's send.
    return
  }
}

/**
 * The moment a human last spoke in this conversation, or `null`. `isHumanPauseActive`
 * reads `null` as "no pause" — the documented default (C3.1).
 */
export function lastHumanAt(accountId: string, threadId: string): number | null {
  if (!threadId)
    return null
  const value = loadHumanAt(accountId).threads[threadId]
  return typeof value === 'number' ? value : null
}

/**
 * ONLY HUMAN WRITES MAY CALL THIS (C3.2). Records that a person spoke; a later
 * automatic send must never reach it. The newest timestamp wins, so a replayed
 * event cannot move the pause backwards.
 */
export function recordHumanMessage(input: {
  accountId: string
  threadId: string
  /** When the human message was created; an accepted send passes `Date.now()`. */
  at?: number
}): boolean {
  const { accountId, threadId } = input
  if (!accountId || !threadId)
    return false
  const at = typeof input.at === 'number' && Number.isFinite(input.at)
    ? Math.floor(input.at)
    : Date.now()
  if (at <= 0)
    return false
  const document = loadHumanAt(accountId)
  const previous = document.threads[threadId]
  if (typeof previous === 'number' && previous >= at)
    return false
  document.threads[threadId] = at
  writeDocument(accountId, document)
  return true
}

/**
 * Drop one conversation's human stamp. Called when the operator hands a thread
 * back to the AI, which is the only way out of A12's `until_manual` pause (C3.6).
 */
export function clearHumanMessage(accountId: string, threadId: string): boolean {
  if (!accountId || !threadId)
    return false
  const document = loadHumanAt(accountId)
  if (!(threadId in document.threads))
    return false
  delete document.threads[threadId]
  writeDocument(accountId, document)
  return true
}

/** Forget an account's human stamps. Used when support marking is removed. */
export function clearAllHumanAt(accountId: string): void {
  if (!accountId || typeof window === 'undefined')
    return
  try {
    window.localStorage.removeItem(humanAtStorageKey(accountId))
  }
  catch {
    // Nothing left to clear.
  }
}
