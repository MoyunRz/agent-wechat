// AI support workbench: local per-account state, derived counts and the pure
// state machine used by the queue, the chat header and the draft panel.
//
// Storage shape (see the phase-one contract, §2.1):
//
//   wx-support-${accountId} = {
//     version: 1,
//     defaultPrompt: string,
//     threads: { [threadId]: SupportThreadRecord },
//   }
//
// Every write reads the latest stored account, merges only the requested
// fields and writes the complete account back. A full-key overwrite would drop
// the account-level prompt whenever a thread update lands (R2 verification D1).

import type { AccountSummary, Message, Thread } from './types'
import { t } from './i18n'

export type SupportMode = 'ai' | 'human'

export type SupportDraftFailure = 'timeout' | 'generation' | ''

export type SupportDraftState
  = | 'idle'
    | 'streaming'
    | 'ready'
    | 'stopped'
    | 'failed'
    | 'sending'
    | 'send_failed'
    | 'sent'
    | 'needs_review'
    | 'cancelled'

export type SupportThreadRecord = {
  marked: boolean
  mode: SupportMode
  /** When the thread started waiting for a human; null means nothing is pending. */
  pendingSince: number | null
  /** Last message the human has seen; never advanced by an incoming note. */
  lastSeenMessageId: string | null
  /** Per-thread system prompt; null/empty means the account default applies. */
  promptOverride: string | null
  draft: string
  draftState: SupportDraftState
  draftError: string
  /** Why the last generation failed; drives the queue summary without text matching. */
  draftFailure: SupportDraftFailure
  updatedAt: number
}

export type SupportAccountRecord = {
  version: 1
  defaultPrompt: string
  threads: Record<string, SupportThreadRecord>
}

/** Status derived from a marked thread record; unmarked threads have none. */
export type SupportStatus = 'pending' | 'ai' | 'human'

export type SupportAiConfig = { configured: boolean }

/** The fields of the daemon AI config that decide whether drafting is possible. */
export type SupportAiConfigFields = {
  baseUrl?: string | null
  keyConfigured?: boolean | null
  model?: string | null
  models?: readonly string[] | null
}

/**
 * AI is configured only when a base URL is set, a key is stored and at least
 * one model is selected or listed. The daemon never returns the key itself.
 */
export function aiConfigured(config: SupportAiConfigFields | null | undefined): boolean {
  if (!config)
    return false
  return Boolean(config.baseUrl && config.keyConfigured && (config.model || config.models?.[0]))
}

/**
 * The daemon reports a missing AI configuration as `ai_not_configured`, which
 * its error table maps to a generic 500. Only the code proves the cause; the
 * HTTP status must never be used for this decision (contract §3.3).
 */
export function isAiNotConfigured(error: unknown): boolean {
  return typeof error === 'object'
    && error !== null
    && (error as { code?: unknown }).code === 'ai_not_configured'
}

/** First-token and whole-request ceilings for draft generation (contract §3.2). */
export const SUPPORT_FIRST_TOKEN_TIMEOUT_MS = 20_000
export const SUPPORT_TOTAL_TIMEOUT_MS = 120_000

/** Built-in fallback used when neither the account nor the thread sets a prompt. */
export const DEFAULT_SUPPORT_PROMPT = '你是一名耐心、专业的微信客服助手。请根据对话历史，用简洁、礼貌的中文回答客户的问题；不确定的信息不要编造，必要时说明会转交人工处理。只输出要发送给客户的回复正文。'

/** Context window defaults from the phase-one contract, §3.1. */
export const SUPPORT_CONTEXT_MAX_MESSAGES = 20
export const SUPPORT_CONTEXT_MAX_CHARS = 8000

const STORAGE_PREFIX = 'wx-support-'
const DRAFT_STATES: readonly SupportDraftState[] = [
  'idle',
  'streaming',
  'ready',
  'stopped',
  'failed',
  'sending',
  'send_failed',
  'sent',
  'needs_review',
  'cancelled',
]

type SnapshotEntry = { raw: string, record: SupportAccountRecord }

const listeners = new Set<() => void>()
const snapshotCache = new Map<string, SnapshotEntry>()

/** Storage key for one account; kept exported so tests and tools can inspect it. */
export function supportStorageKey(accountId: string): string {
  return `${STORAGE_PREFIX}${accountId}`
}

function emptySupportAccount(): SupportAccountRecord {
  return { version: 1, defaultPrompt: '', threads: {} }
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function isDraftState(value: unknown): value is SupportDraftState {
  return typeof value === 'string' && (DRAFT_STATES as readonly string[]).includes(value)
}

function isDraftFailure(value: unknown): value is SupportDraftFailure {
  return value === 'timeout' || value === 'generation'
}

/** A thread record with every field present and no assumptions about the input. */
export function normalizeSupportThread(raw: unknown): SupportThreadRecord {
  const source = isRecord(raw) ? raw : {}
  const pendingSince = typeof source.pendingSince === 'number' && Number.isFinite(source.pendingSince)
    ? source.pendingSince
    : null
  const lastSeenMessageId = typeof source.lastSeenMessageId === 'string' && source.lastSeenMessageId.trim()
    ? source.lastSeenMessageId
    : null
  const override = typeof source.promptOverride === 'string' && source.promptOverride.trim()
    ? source.promptOverride
    : null
  return {
    marked: source.marked === true,
    mode: source.mode === 'human' ? 'human' : 'ai',
    pendingSince,
    lastSeenMessageId,
    promptOverride: override,
    draft: typeof source.draft === 'string' ? source.draft : '',
    draftState: isDraftState(source.draftState) ? source.draftState : 'idle',
    draftError: typeof source.draftError === 'string' ? source.draftError : '',
    // Records written before this field existed simply have no failure kind.
    draftFailure: isDraftFailure(source.draftFailure) ? source.draftFailure : '',
    updatedAt: typeof source.updatedAt === 'number' && Number.isFinite(source.updatedAt)
      ? source.updatedAt
      : 0,
  }
}

/** Validate a stored account and fill in whatever the record is missing. */
export function normalizeSupportAccount(raw: unknown): SupportAccountRecord {
  const source = isRecord(raw) ? raw : {}
  const threads: Record<string, SupportThreadRecord> = {}
  if (isRecord(source.threads)) {
    for (const [threadId, value] of Object.entries(source.threads)) {
      if (!threadId || !isRecord(value))
        continue
      threads[threadId] = normalizeSupportThread(value)
    }
  }
  return {
    version: 1,
    defaultPrompt: typeof source.defaultPrompt === 'string' ? source.defaultPrompt : '',
    threads,
  }
}

function readRawSupport(accountId: string): string {
  if (typeof window === 'undefined')
    return ''
  try {
    return window.localStorage.getItem(supportStorageKey(accountId)) ?? ''
  }
  catch {
    return ''
  }
}

function parseSupportAccount(raw: string): SupportAccountRecord {
  if (!raw)
    return emptySupportAccount()
  try {
    return normalizeSupportAccount(JSON.parse(raw) as unknown)
  }
  catch {
    // A corrupt value must never reach the interface.
    return emptySupportAccount()
  }
}

/** Always reads the latest stored value, bypassing the snapshot cache. */
function readSupportAccount(accountId: string): SupportAccountRecord {
  return parseSupportAccount(readRawSupport(accountId))
}

function notifySupportChanged(accountId: string): void {
  for (const listener of listeners)
    listener()
  if (typeof window === 'undefined')
    return
  try {
    window.dispatchEvent(new CustomEvent('wx-support-changed', { detail: { accountId } }))
  }
  catch {
    // A missing CustomEvent implementation must not break a write.
  }
}

function commitSupportAccount(accountId: string, account: SupportAccountRecord): SupportAccountRecord {
  const next = normalizeSupportAccount(account)
  const raw = JSON.stringify(next)
  if (typeof window !== 'undefined') {
    try {
      window.localStorage.setItem(supportStorageKey(accountId), raw)
      snapshotCache.set(accountId, { raw, record: next })
    }
    catch {
      // Storage can be unavailable or full; mounted views still re-read below.
    }
  }
  notifySupportChanged(accountId)
  return next
}

/** Subscribe to every support-store write (and to `wx-support-changed` readers). */
export function subscribeSupport(listener: () => void): () => void {
  listeners.add(listener)
  return () => {
    listeners.delete(listener)
  }
}

const messageListeners = new Set<(accountId: string, threadId: string) => void>()

/**
 * Subscribe to committed messages that may belong to an open support chat. The
 * workbench uses this to refresh only its own conversation, without touching
 * the main message store.
 */
export function subscribeSupportMessage(
  listener: (accountId: string, threadId: string) => void,
): () => void {
  messageListeners.add(listener)
  return () => {
    messageListeners.delete(listener)
  }
}

/** Report a committed message; callers filter by account and conversation. */
export function emitSupportMessage(accountId: string, threadId: string): void {
  if (!accountId || !threadId)
    return
  for (const listener of messageListeners)
    listener(accountId, threadId)
}

/**
 * A stable snapshot for `useSyncExternalStore`: the same stored bytes return
 * the same object reference, so React does not loop on unchanged data.
 */
export function getSupportSnapshot(accountId: string): SupportAccountRecord {
  const raw = readRawSupport(accountId)
  const cached = snapshotCache.get(accountId)
  if (cached && cached.raw === raw)
    return cached.record
  const record = parseSupportAccount(raw)
  snapshotCache.set(accountId, { raw, record })
  return record
}

/** Reads one account's support state. Corrupt or missing data yields defaults. */
export function loadSupport(accountId: string): SupportAccountRecord {
  return getSupportSnapshot(accountId)
}

/** Update account-level fields only; thread records are merged, never replaced. */
export function updateSupportAccount(
  accountId: string,
  patch: Partial<Pick<SupportAccountRecord, 'defaultPrompt'>>,
): SupportAccountRecord {
  const account = readSupportAccount(accountId)
  if (patch.defaultPrompt !== undefined)
    account.defaultPrompt = patch.defaultPrompt
  return commitSupportAccount(accountId, account)
}

/**
 * Merge one thread's fields into the latest stored account and write the whole
 * record back. This is the only write path for thread state.
 */
export function updateSupportThread(
  accountId: string,
  threadId: string,
  patch: Partial<SupportThreadRecord>,
): SupportAccountRecord {
  const account = readSupportAccount(accountId)
  const merged: Record<string, unknown> = { ...normalizeSupportThread(account.threads[threadId]) }
  for (const [key, value] of Object.entries(patch)) {
    if (value !== undefined)
      merged[key] = value
  }
  if (patch.updatedAt === undefined)
    merged.updatedAt = Date.now()
  account.threads[threadId] = normalizeSupportThread(merged)
  return commitSupportAccount(accountId, account)
}

/** Delete only one thread entry; the account-level prompt is untouched. */
export function removeSupportThread(accountId: string, threadId: string): SupportAccountRecord {
  const account = readSupportAccount(accountId)
  if (!(threadId in account.threads))
    return account
  delete account.threads[threadId]
  return commitSupportAccount(accountId, account)
}

/**
 * A fresh incoming message in a marked AI thread makes it wait for a human.
 * An unmarked thread or a human-handled thread is left alone.
 */
export function noteSupportIncoming(accountId: string, threadId: string, messageId: string): boolean {
  const account = readSupportAccount(accountId)
  const current = account.threads[threadId]
  if (!current || !current.marked || current.mode !== 'ai')
    return false
  account.threads[threadId] = noteIncoming(current, messageId)
  commitSupportAccount(accountId, account)
  return true
}

/** Derived status: only a marked thread has one. */
export function supportStatus(record: SupportThreadRecord | null | undefined): SupportStatus | null {
  if (!record?.marked)
    return null
  if (record.mode === 'human')
    return 'human'
  return record.pendingSince != null ? 'pending' : 'ai'
}

/** Number of marked AI threads waiting for a human. */
export function pendingCount(account: SupportAccountRecord | null | undefined): number {
  if (!account)
    return 0
  let count = 0
  for (const record of Object.values(account.threads)) {
    if (record.marked && record.mode === 'ai' && record.pendingSince != null)
      count += 1
  }
  return count
}

/** Rail and queue badge text; everything above 99 is capped. */
export function badgeText(count: number): string {
  return count > 99 ? '99+' : String(count)
}

/**
 * Whether a conversation can be marked for support: direct chats only, never
 * a group, a system chat or the account itself. `gh_` and `@openim` peers are
 * allowed (the contract treats them as official support conversations).
 */
export function supportEligible(
  thread: Pick<Thread, 'id' | 'peerId' | 'kind'> | null | undefined,
  account: Pick<AccountSummary, 'ownUsername'> | { ownUsername?: string | null } | null | undefined,
): boolean {
  if (!thread)
    return false
  if (thread.kind === 'group' || thread.kind === 'system')
    return false
  const peer = (thread.peerId || thread.id || '').trim()
  if (!peer)
    return false
  const own = (account?.ownUsername ?? '').trim()
  return !own || peer !== own
}

// ---- pure state machine -------------------------------------------------

/** Mark a conversation for the workbench with a clean state. */
export function markThread(
  _record: SupportThreadRecord | null | undefined,
  _threadId?: string,
): SupportThreadRecord {
  return {
    marked: true,
    mode: 'ai',
    pendingSince: null,
    lastSeenMessageId: null,
    promptOverride: null,
    draft: '',
    draftState: 'idle',
    draftError: '',
    draftFailure: '',
    updatedAt: Date.now(),
  }
}

/** Clear every per-thread field; the storage entry itself is removed separately. */
export function unmarkThread(_record: SupportThreadRecord): SupportThreadRecord {
  return {
    marked: false,
    mode: 'ai',
    pendingSince: null,
    lastSeenMessageId: null,
    promptOverride: null,
    draft: '',
    draftState: 'idle',
    draftError: '',
    draftFailure: '',
    updatedAt: Date.now(),
  }
}

/**
 * Take the conversation over. A draft that existed before the takeover stays
 * (marked by its state); no new draft is created (R2-8).
 */
export function takeoverThread(record: SupportThreadRecord): SupportThreadRecord {
  const hasDraft = record.draft.trim() !== ''
  return {
    ...record,
    mode: 'human',
    pendingSince: null,
    draftState: hasDraft ? record.draftState : 'idle',
    draftError: hasDraft ? record.draftError : '',
    draftFailure: hasDraft ? record.draftFailure : '',
    updatedAt: Date.now(),
  }
}

/** A thread may hand control back only with no unsent draft and no uncertain send. */
export function canReturnToAi(record: SupportThreadRecord | null | undefined): boolean {
  if (!record?.marked || record.mode !== 'human')
    return false
  if (record.draftState === 'sending' || record.draftState === 'needs_review')
    return false
  if (record.draft.trim() !== '' && record.draftState !== 'sent')
    return false
  return true
}

/** Hand control back to the AI; returns the record unchanged when not allowed. */
export function returnToAi(record: SupportThreadRecord): SupportThreadRecord {
  if (!canReturnToAi(record))
    return record
  return {
    ...record,
    mode: 'ai',
    pendingSince: record.draft.trim() ? Date.now() : null,
    updatedAt: Date.now(),
  }
}

/**
 * A new incoming message waits for a human. The read position does not move:
 * the message has not been handled yet.
 */
export function noteIncoming(record: SupportThreadRecord, _messageId: string): SupportThreadRecord {
  if (!record.marked || record.mode !== 'ai')
    return record
  return { ...record, pendingSince: Date.now(), updatedAt: Date.now() }
}

export function draftStarted(record: SupportThreadRecord): SupportThreadRecord {
  return {
    ...record,
    marked: true,
    mode: 'ai',
    draft: '',
    draftState: 'streaming',
    draftError: '',
    draftFailure: '',
    pendingSince: null,
    updatedAt: Date.now(),
  }
}

/** Streaming partial text; the caller merges the visible draft as it arrives. */
export function draftDelta(record: SupportThreadRecord, draft: string): SupportThreadRecord {
  return { ...record, draft, updatedAt: Date.now() }
}

/** Generation finished: the draft is ready for a human to review and send. */
export function draftDeltaDone(record: SupportThreadRecord, draft?: string): SupportThreadRecord {
  return {
    ...record,
    mode: 'ai',
    draft: draft ?? record.draft,
    draftState: 'ready',
    draftError: '',
    draftFailure: '',
    pendingSince: Date.now(),
    updatedAt: Date.now(),
  }
}

/** The human stopped generation: keep the partial text, editable, no resend. */
export function draftStopped(record: SupportThreadRecord, draft?: string): SupportThreadRecord {
  return {
    ...record,
    draft: draft ?? record.draft,
    draftState: 'stopped',
    draftFailure: '',
    pendingSince: Date.now(),
    updatedAt: Date.now(),
  }
}

/**
 * Failure and timeout always leave the thread in AI mode and waiting for a
 * human. A previous human takeover never survives an AI failure (R2 D2).
 */
export function draftFailed(
  record: SupportThreadRecord,
  error = '',
  failure: Exclude<SupportDraftFailure, ''> = 'generation',
): SupportThreadRecord {
  return {
    ...record,
    mode: 'ai',
    draftState: 'failed',
    draftError: error,
    draftFailure: failure,
    pendingSince: Date.now(),
    updatedAt: Date.now(),
  }
}

/** The human started sending the draft. */
export function draftSending(record: SupportThreadRecord): SupportThreadRecord {
  return {
    ...record,
    mode: 'human',
    draftState: 'sending',
    draftError: '',
    draftFailure: '',
    pendingSince: null,
    updatedAt: Date.now(),
  }
}

/** The daemon accepted the send: the draft clears and the human owns the thread. */
export function draftSent(record: SupportThreadRecord): SupportThreadRecord {
  return {
    ...record,
    mode: 'human',
    draft: '',
    draftState: 'sent',
    draftError: '',
    draftFailure: '',
    pendingSince: null,
    updatedAt: Date.now(),
  }
}

/** Send outcome unknown: keep the text, never offer a one-click resend. */
export function draftNeedsReview(record: SupportThreadRecord, error = ''): SupportThreadRecord {
  return {
    ...record,
    mode: 'human',
    draftState: 'needs_review',
    draftError: error,
    draftFailure: '',
    pendingSince: null,
    updatedAt: Date.now(),
  }
}

/**
 * The send failed before anything was accepted. Keep the text editable, stop
 * the send state and restore the mode the thread had before the attempt: a
 * refused send must not lock AI drafting (contract A11).
 */
export function draftSendFailed(
  record: SupportThreadRecord,
  error = '',
  mode: SupportMode = record.mode,
): SupportThreadRecord {
  return {
    ...record,
    mode,
    draftState: 'send_failed',
    draftError: error,
    draftFailure: '',
    pendingSince: mode === 'ai' ? Date.now() : null,
    updatedAt: Date.now(),
  }
}

/** The daemon cancelled the send: keep the text, restore the previous mode. */
export function draftSendCancelled(
  record: SupportThreadRecord,
  mode: SupportMode = record.mode,
): SupportThreadRecord {
  return {
    ...record,
    mode,
    draftState: 'cancelled',
    draftError: '',
    draftFailure: '',
    pendingSince: mode === 'ai' ? Date.now() : null,
    updatedAt: Date.now(),
  }
}

/**
 * Recover in-progress states that have no live request behind them any more:
 * a generation that was abandoned by a reload or a view change, and a send
 * whose poll is gone. Streaming keeps its partial text as a stopped draft;
 * a send with an unknown outcome becomes `needs_review` so it is never resent
 * blindly. The whole account is written once and only when something changed,
 * so repeated calls are idempotent and do not notify subscribers.
 */
export function recoverStaleSupport(accountId: string): SupportAccountRecord {
  const account = readSupportAccount(accountId)
  let changed = false
  for (const [threadId, record] of Object.entries(account.threads)) {
    if (!record.marked)
      continue
    if (record.draftState === 'streaming') {
      account.threads[threadId] = draftStopped(record, record.draft)
      changed = true
    }
    else if (record.draftState === 'sending') {
      account.threads[threadId] = draftNeedsReview(record, '发送结果待确认，请检查聊天记录')
      changed = true
    }
  }
  return changed ? commitSupportAccount(accountId, account) : account
}

export function canGenerate(
  record: SupportThreadRecord | null | undefined,
  config: SupportAiConfig | null | undefined,
): boolean {
  if (!record?.marked || record.mode !== 'ai' || !config?.configured)
    return false
  return record.draftState !== 'streaming'
    && record.draftState !== 'sending'
    && record.draftState !== 'needs_review'
}

export function canSend(record: SupportThreadRecord | null | undefined, sendDenied: boolean): boolean {
  if (!record?.marked || sendDenied)
    return false
  if (!record.draft.trim())
    return false
  return record.draftState !== 'sending' && record.draftState !== 'needs_review'
}

/** Per-thread override first, then the account default, then the built-in prompt. */
export function effectivePrompt(
  account: SupportAccountRecord | null | undefined,
  threadId: string,
): string {
  const override = account?.threads[threadId]?.promptOverride?.trim()
  if (override)
    return override
  const fallback = account?.defaultPrompt?.trim()
  return fallback || t(DEFAULT_SUPPORT_PROMPT)
}

// ---- prompt context -----------------------------------------------------

export type DraftChatRole = 'system' | 'user' | 'assistant'

export type DraftChatMessage = { role: DraftChatRole, content: string }

/** The subset of `Message` the context builder reads. */
export type DraftSourceMessage = Pick<Message, 'type' | 'direction' | 'body' | 'appMessageType'>
  & Partial<Pick<Message, 'id' | 'createdAt'>>

type Candidate = { role: 'user' | 'assistant', content: string, time: number, id: string, index: number }

function placeholderForType(type: number): string {
  switch (type) {
    case 3:
      return '[图片]'
    case 34:
      return '[语音]'
    case 43:
      return '[视频]'
    case 47:
      return '[表情]'
    case 48:
      return '[位置]'
    default:
      // Cards, files, applications and anything unknown stay generic: raw XML
      // or binary payloads must never enter the prompt.
      return '[消息]'
  }
}

function directionRole(direction: string | null): 'user' | 'assistant' | null {
  if (direction === 'incoming')
    return 'user'
  if (direction === 'outgoing')
    return 'assistant'
  return null
}

function contentFor(message: DraftSourceMessage): string | null {
  if (message.type !== 1)
    return placeholderForType(message.type)
  const body = message.body?.trim()
  return body ? body : null
}

/**
 * Build the OpenAI-compatible message list for a draft:
 * - the system prompt is always first and never truncated;
 * - incoming text maps to `user`, outgoing text to `assistant`;
 * - non-text messages become placeholders instead of raw bodies;
 * - the history window is the newest messages within 20 entries / 8000 chars;
 * - the latest customer message ends the list, without a duplicate copy.
 */
export function buildDraftMessages(input: {
  messages: ReadonlyArray<DraftSourceMessage>
  systemPrompt: string
}): DraftChatMessage[] {
  const candidates: Candidate[] = []
  input.messages.forEach((message, index) => {
    const role = directionRole(message.direction)
    if (!role)
      return
    const content = contentFor(message)
    if (content === null)
      return
    const time = message.createdAt ? Date.parse(message.createdAt) : Number.NaN
    candidates.push({
      role,
      content,
      time: Number.isFinite(time) ? time : 0,
      id: message.id ?? '',
      index,
    })
  })
  candidates.sort((left, right) => {
    if (left.time !== right.time)
      return left.time - right.time
    if (left.id !== right.id)
      return left.id.localeCompare(right.id)
    return left.index - right.index
  })

  const windowed: Candidate[] = []
  let chars = 0
  for (let index = candidates.length - 1; index >= 0; index -= 1) {
    if (windowed.length >= SUPPORT_CONTEXT_MAX_MESSAGES)
      break
    const next = candidates[index]
    // Always keep the newest message, even when it alone exceeds the budget.
    if (windowed.length > 0 && chars + next.content.length > SUPPORT_CONTEXT_MAX_CHARS)
      break
    windowed.unshift(next)
    chars += next.content.length
  }

  // The draft answers the latest customer message, so it must be the final
  // item. Move it when it is already inside the window; append it otherwise.
  let latestCustomer: Candidate | null = null
  for (let index = candidates.length - 1; index >= 0; index -= 1) {
    if (candidates[index].role === 'user') {
      latestCustomer = candidates[index]
      break
    }
  }
  if (latestCustomer) {
    const at = windowed.lastIndexOf(latestCustomer)
    if (at >= 0 && at !== windowed.length - 1) {
      windowed.splice(at, 1)
      windowed.push(latestCustomer)
    }
    else if (at < 0) {
      windowed.push(latestCustomer)
      while (windowed.length > SUPPORT_CONTEXT_MAX_MESSAGES)
        windowed.shift()
    }
  }

  return [
    { role: 'system', content: input.systemPrompt },
    ...windowed.map(message => ({ role: message.role, content: message.content })),
  ]
}