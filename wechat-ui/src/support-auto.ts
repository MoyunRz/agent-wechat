// AI support phase two — one live automatic-reply instance per active account.
//
// The executor owns deadlines; this module owns the decision pipeline and the
// leader-only bridge to the local support, AI-config, audit and send APIs.

import { isDesktop } from './platform/env'
import { wechatApi } from './api'
import type { Message, SendIntent } from './types'
import { buildDraftMessages, effectivePrompt, getSupportSnapshot, isAiNotConfigured, updateSupportThread } from './support'
import { createAutoExecutor } from './support-executor'
import { createSupportLeader } from './support-leader'
import type { LeaderChannel } from './support-leader'
import { appendActionRecord, appendPauseSkip } from './support-records'
import { lastHumanAt, recordHumanMessage } from './support-human-at'
import { recordSend, sentScopes } from './support-sent-ledger'
import {
  allowsAutoSendByWorkHours,
  checkAutoReplyOutput,
  checkFrequency,
  hitHumanKeyword,
  isAutoReplyDue,
  isHumanPauseActive,
  isQuietHours,
  nextAutoReplyDueAt,
  type SupportFrequencyLimits,
} from './support-risk'
import {
  refreshSupportAiConfig,
  subscribeSupportAiGate,
  supportAiConfigured,
  supportAiGate,
  watchSupportAiConfig,
} from './support-ai-config'
import {
  effectiveAutoReplyEnabled,
  getSupportRulesSnapshot,
  hasEnabledAutoSwitch,
  subscribeSupportRules,
} from './support-rules'

type PendingIncoming = {
  accountId: string
  threadId: string
  threadName: string
  messageId: string
  at: number
  firstIncomingAt: number
  /** Best-effort event fields; the fetched message is authoritative at send time. */
  messageType?: number
  threadKind?: string
  text?: string
  accountName?: string
}

type AutoInstance = {
  accountId: string
  leader: ReturnType<typeof createSupportLeader>
  executor: ReturnType<typeof createAutoExecutor>
  unsubscribeRules: () => void
  unsubscribeAiGate: () => void
  unwatchAiConfig: () => void
  removeWakeListeners: () => void
  pending: Map<string, PendingIncoming>
  waitingForAi: Map<string, PendingIncoming>
  inFlight: Set<string>
  attempted: Set<string>
  abortControllers: Set<AbortController>
}

/** The single live instance; null once stopped or before the first start. */
let instance: AutoInstance | null = null
const SEND_TERMINAL = new Set(['accepted', 'failed', 'needs_review', 'cancelled'])
const PER_THREAD_SEND_INTERVAL_MS = 30_000
const SEND_POLL_ATTEMPTS = 40

/**
 * Wraps a real `BroadcastChannel` in the injected `LeaderChannel` shape. The DOM
 * handler takes a full `MessageEvent`, while the leader module needs only data.
 */
function openLeaderChannel(name: string): LeaderChannel | null {
  if (typeof BroadcastChannel === 'undefined')
    return null
  try {
    const channel = new BroadcastChannel(name)
    const view: LeaderChannel = {
      postMessage: message => channel.postMessage(message),
      close: () => channel.close(),
      onmessage: null,
    }
    channel.onmessage = event => view.onmessage?.({ data: event.data })
    return view
  }
  catch {
    return null
  }
}

/** Every page-lifecycle wake reaches the same deadline + due predicate. */
function installWakeListeners(): () => void {
  if (typeof document === 'undefined' || typeof window === 'undefined')
    return () => {}
  const wake = () => wakeSupportAuto()
  const sources: Array<{ target: EventTarget, type: string }> = [
    { target: document, type: 'visibilitychange' },
    { target: document, type: 'resume' },
    { target: window, type: 'focus' },
  ]
  for (const source of sources)
    source.target.addEventListener(source.type, wake)
  return () => {
    for (const source of sources)
      source.target.removeEventListener(source.type, wake)
  }
}

function safeRecord(active: AutoInstance, input: {
  threadId: string
  threadName: string
  messageId: string
  action?: string
  result: 'success' | 'skipped' | 'failed'
  reason: string
  at?: number
}): void {
  const rules = getSupportRulesSnapshot(active.accountId)
  if (!rules.masterEnabled)
    return
  appendActionRecord({
    accountId: active.accountId,
    masterEnabled: true,
    record: {
      at: input.at,
      type: 'auto_reply',
      objectId: input.threadId,
      objectName: input.threadName || input.threadId,
      action: input.action ?? 'auto_reply',
      result: input.result,
      reason: input.reason,
      ...(input.messageId ? { dedupeKey: `${input.reason}:${input.messageId}` } : {}),
    },
  })
}

function keepForAi(active: AutoInstance, incoming: PendingIncoming): void {
  active.waitingForAi.set(incoming.threadId, incoming)
  safeRecord(active, {
    threadId: incoming.threadId,
    threadName: incoming.threadName,
    messageId: incoming.messageId,
    at: incoming.at,
    result: 'skipped',
    reason: 'ai_not_configured',
  })
}

function scheduleIncoming(active: AutoInstance, incoming: PendingIncoming): void {
  const doc = getSupportRulesSnapshot(active.accountId)
  const thread = getSupportSnapshot(active.accountId).threads[incoming.threadId]
  if (!doc.masterEnabled || !thread?.marked || thread.mode !== 'ai'
    || !effectiveAutoReplyEnabled(doc, incoming.threadId)) {
    active.executor.cancel(incoming.threadId)
    active.pending.delete(incoming.threadId)
    active.waitingForAi.delete(incoming.threadId)
    return
  }
  if (!supportAiConfigured(active.accountId)) {
    keepForAi(active, incoming)
    return
  }
  if (isHumanPauseActive({
    now: Date.now(),
    lastHumanAt: lastHumanAt(active.accountId, incoming.threadId),
    pause: pauseValue(doc),
  })) {
    active.executor.cancel(incoming.threadId)
    active.pending.delete(incoming.threadId)
    active.waitingForAi.delete(incoming.threadId)
    safeRecord(active, {
      threadId: incoming.threadId,
      threadName: incoming.threadName,
      messageId: incoming.messageId,
      at: incoming.at,
      result: 'skipped',
      reason: 'human_pause',
    })
    return
  }
  active.waitingForAi.delete(incoming.threadId)
  active.pending.set(incoming.threadId, incoming)
  active.executor.noteIncoming({
    threadId: incoming.threadId,
    at: incoming.at,
    timing: doc.rules.A2,
    firstIncomingAt: incoming.firstIncomingAt,
  })
}

function recheckWaiting(active: AutoInstance): void {
  if (!supportAiConfigured(active.accountId))
    return
  for (const incoming of [...active.waitingForAi.values()])
    scheduleIncoming(active, incoming)
  active.executor.wake()
}

function takeover(active: AutoInstance, incoming: PendingIncoming): void {
  const current = getSupportSnapshot(active.accountId).threads[incoming.threadId]
  if (current?.marked)
    updateSupportThread(active.accountId, incoming.threadId, { mode: 'human', pendingSince: null })
}

function dueDecision(active: AutoInstance, incoming: PendingIncoming, reason: string, result: 'skipped' | 'failed' = 'skipped'): void {
  safeRecord(active, {
    threadId: incoming.threadId,
    threadName: incoming.threadName,
    messageId: incoming.messageId,
    at: Date.now(),
    result,
    reason,
  })
  if (active.pending.get(incoming.threadId)?.messageId === incoming.messageId)
    active.pending.delete(incoming.threadId)
}

/** FNV-1a is only used to keep malformed/oversize identifiers within the daemon key bounds. */
function stableIdempotencyKey(threadId: string, messageId: string): string {
  const raw = `auto-reply:${threadId}:${messageId}`
  if (/^[\x21-\x7e]+$/.test(raw) && new TextEncoder().encode(raw).length <= 200)
    return raw
  let hash = 0x811c9dc5
  for (const character of raw) {
    hash ^= character.codePointAt(0) ?? 0
    hash = Math.imul(hash, 0x01000193) >>> 0
  }
  return `auto-reply:${hash.toString(16).padStart(8, '0')}`
}

function pauseValue(doc: ReturnType<typeof getSupportRulesSnapshot>): 'off' | 5 | 15 | 30 | 'manual' {
  if (!doc.rules.A12.enabled)
    return 'off'
  const pause = doc.rules.A12.pause
  return pause === 'manual' || pause === 5 || pause === 15 || pause === 30 ? pause : 5
}

function newestIncoming(messages: readonly Message[]): Message | null {
  const incoming = messages.filter(message => message.direction === 'incoming')
  if (!incoming.length)
    return null
  const timestamps = incoming.map(message => message.createdAt ? Date.parse(message.createdAt) : Number.NaN)
  // An unknown timestamp or a same-millisecond tie cannot establish which inbound
  // message is newest. Fail closed rather than guessing from opaque message IDs.
  if (timestamps.some(timestamp => !Number.isFinite(timestamp)))
    return null
  const latestAt = Math.max(...timestamps)
  const latest = incoming.filter((_, index) => timestamps[index] === latestAt)
  return latest.length === 1 ? latest[0] : null
}

function hasNewerOutgoing(messages: readonly Message[], customer: Message): boolean {
  const customerAt = customer.createdAt ? Date.parse(customer.createdAt) : Number.NaN
  if (!Number.isFinite(customerAt))
    return true
  return messages.some((message) => {
    if (message.direction !== 'outgoing')
      return false
    const at = message.createdAt ? Date.parse(message.createdAt) : Number.NaN
    // An outgoing item without a comparable timestamp may already have answered
    // the customer; treating it as answered avoids a duplicate auto-send.
    return !Number.isFinite(at) || at >= customerAt
  })
}

function interpolateWelcome(text: string, incoming: PendingIncoming, ownName: string): string {
  return text
    .replaceAll('{客户昵称}', incoming.threadName || incoming.threadId)
    .replaceAll('{账号昵称}', ownName || '客服')
}

function extractDelta(chunk: Record<string, unknown>): string {
  const choices = chunk.choices as Array<Record<string, unknown>> | undefined
  const delta = choices?.[0]?.delta as Record<string, unknown> | undefined
  return typeof delta?.content === 'string' ? delta.content : ''
}

function extractMessageContent(payload: Record<string, unknown>): string {
  const choices = payload.choices as Array<Record<string, unknown>> | undefined
  const message = choices?.[0]?.message as Record<string, unknown> | undefined
  return typeof message?.content === 'string' ? message.content : ''
}

async function consumeCompletion(response: Response, firstToken: () => void): Promise<string> {
  const contentType = response.headers.get('content-type') ?? ''
  if (!contentType.includes('text/event-stream'))
    return extractMessageContent(await response.json() as Record<string, unknown>)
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
        const delta = extractDelta(JSON.parse(data) as Record<string, unknown>)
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

async function generateReply(active: AutoInstance, incoming: PendingIncoming, messages: Message[]): Promise<string> {
  const gate = supportAiGate(active.accountId)
  const model = gate.model || gate.config?.models?.[0] || ''
  if (!model)
    throw new Error('AI model is unavailable')
  const controller = new AbortController()
  active.abortControllers.add(controller)
  let firstTokenSeen = false
  let firstTokenTimer: ReturnType<typeof setTimeout> | null = null
  const totalTimer = setTimeout(() => controller.abort(), 120_000)
  try {
    const requestMessages = buildDraftMessages({
      messages,
      systemPrompt: effectivePrompt(getSupportSnapshot(active.accountId), incoming.threadId),
    })
    firstTokenTimer = setTimeout(() => {
      if (!firstTokenSeen)
        controller.abort()
    }, 20_000)
    const response = await wechatApi.aiChatCompletions(active.accountId, {
      model,
      stream: true,
      messages: requestMessages,
      ...(gate.reasoning ? { reasoning_effort: gate.reasoning } : {}),
    }, controller.signal)
    const content = await consumeCompletion(response, () => {
      firstTokenSeen = true
      if (firstTokenTimer !== null) {
        clearTimeout(firstTokenTimer)
        firstTokenTimer = null
      }
    })
    return content
  }
  finally {
    clearTimeout(totalTimer)
    if (firstTokenTimer !== null)
      clearTimeout(firstTokenTimer)
    active.abortControllers.delete(controller)
  }
}

function sleep(ms: number): Promise<void> {
  return new Promise(resolve => setTimeout(resolve, ms))
}

async function pollSend(accountId: string, sendId: string): Promise<SendIntent | null> {
  let latest: SendIntent | null = null
  for (let attempt = 0; attempt < SEND_POLL_ATTEMPTS; attempt += 1) {
    if (attempt > 0)
      await sleep(attempt < 5 ? 150 : 700)
    try {
      latest = await wechatApi.getSend(accountId, sendId)
    }
    catch {
      continue
    }
    if (SEND_TERMINAL.has(latest.state))
      return latest
  }
  return latest
}

/**
 * Limits the direct reply pipeline may carry: the two group ceilings are
 * literal `null`, so no call site can hand the single-chat path a group limit
 * without failing to compile. `null` is assignable to `number | null`, which is
 * why `checkFrequency` needs neither a signature change nor a cast — tsc is the
 * gate (contract C9.4-1).
 */
export type DirectFrequencyLimits = {
  perThreadHour: number | null
  perCustomerDay: number | null
  perGroupHour: null
  accountGroupHour: null
}

/** A10/A11 only; the group layers stay structurally unreachable for direct chats. */
export function directFrequencyLimits(doc: ReturnType<typeof getSupportRulesSnapshot>): DirectFrequencyLimits {
  return {
    perThreadHour: doc.rules.A10,
    perCustomerDay: doc.rules.A11,
    perGroupHour: null,
    accountGroupHour: null,
  }
}

/**
 * C8/C9 for the group module — the only consumer allowed to read them is the
 * implementation registered through `registerSupportGroupAuto`. A group send's
 * `threadId` IS the `@chatroom` id, so carrying A10 here would make the thread
 * and group layers meter the same bucket twice: the group path takes only the
 * two group ceilings.
 */
export function groupFrequencyLimits(doc: ReturnType<typeof getSupportRulesSnapshot>): SupportFrequencyLimits {
  return {
    perThreadHour: null,
    perCustomerDay: null,
    perGroupHour: doc.rules.C8,
    accountGroupHour: doc.rules.C9,
  }
}

function maybeDeferForPacing(active: AutoInstance, incoming: PendingIncoming): boolean {
  const scopes = sentScopes(active.accountId, { threadId: incoming.threadId, customerWxid: incoming.threadId })
  const latest = scopes.threadSentAt.at(-1)
  if (latest === undefined || Date.now() - latest >= PER_THREAD_SEND_INTERVAL_MS)
    return false
  active.executor.defer({
    threadId: incoming.threadId,
    dueAt: latest + PER_THREAD_SEND_INTERVAL_MS,
    firstIncomingAt: incoming.firstIncomingAt,
    lastIncomingAt: incoming.at,
  })
  safeRecord(active, {
    threadId: incoming.threadId,
    threadName: incoming.threadName,
    messageId: incoming.messageId,
    result: 'skipped',
    reason: 'send_pacing',
  })
  return true
}

function revalidate(active: AutoInstance, incoming: PendingIncoming): boolean {
  const doc = getSupportRulesSnapshot(active.accountId)
  const thread = getSupportSnapshot(active.accountId).threads[incoming.threadId]
  return doc.masterEnabled
    && !!thread?.marked
    && thread.mode === 'ai'
    && effectiveAutoReplyEnabled(doc, incoming.threadId)
    && active.pending.get(incoming.threadId)?.messageId === incoming.messageId
}

function isCurrentLeader(active: AutoInstance): boolean {
  return instance === active && active.leader.isLeader()
}

async function runDue(active: AutoInstance, threadId: string, dueAt: number): Promise<void> {
  let incoming = active.pending.get(threadId)
  if (!incoming || !isCurrentLeader(active))
    return
  if (active.inFlight.has(threadId)) {
    active.executor.defer({
      threadId,
      dueAt: Date.now() + 1_000,
      firstIncomingAt: incoming.firstIncomingAt,
      lastIncomingAt: incoming.at,
    })
    return
  }
  active.inFlight.add(threadId)
  try {
    const now = Date.now()
    if (!isAutoReplyDue(now, dueAt))
      return
    let doc = getSupportRulesSnapshot(active.accountId)
    let thread = getSupportSnapshot(active.accountId).threads[threadId]
    // Step 1: account master switch. A forced-on thread never bypasses it.
    if (!doc.masterEnabled || !thread?.marked || thread.mode !== 'ai'
      || !effectiveAutoReplyEnabled(doc, threadId)) {
      active.pending.delete(threadId)
      return
    }
    // Step 2: the single fail-closed AI-config gate.
    if (!supportAiConfigured(active.accountId)) {
      keepForAi(active, incoming)
      return
    }
    // Step 3 can short-circuit without a history request.
    if (isHumanPauseActive({ now, lastHumanAt: lastHumanAt(active.accountId, threadId), pause: pauseValue(doc) })) {
      dueDecision(active, incoming, 'human_pause')
      return
    }
    // The cached event body is only a best-effort early check; a hit safely
    // hands off, while a miss is not enough to prove there is no keyword.
    if (incoming.text && hitHumanKeyword(incoming.text, doc.rules.A4)) {
      takeover(active, incoming)
      dueDecision(active, incoming, 'human_keyword')
      return
    }
    const response = await wechatApi.listMessages(active.accountId, threadId, 50)
    if (!isCurrentLeader(active))
      return
    if (!revalidate(active, incoming)) {
      active.pending.delete(threadId)
      return
    }
    if (!supportAiConfigured(active.accountId)) {
      keepForAi(active, incoming)
      return
    }
    const messages = response.items ?? []
    const customer = newestIncoming(messages)
    if (!customer) {
      dueDecision(active, incoming, 'no_customer_message')
      return
    }
    if (customer.type !== 1) {
      incoming = { ...incoming, messageId: customer.id || incoming.messageId, messageType: customer.type }
      active.pending.set(threadId, incoming)
      dueDecision(active, incoming, 'not_text')
      return
    }
    if (hasNewerOutgoing(messages, customer)) {
      dueDecision(active, incoming, 'already_answered')
      return
    }
    incoming = { ...incoming, messageId: customer.id || incoming.messageId, text: customer.body ?? '' }
    active.pending.set(threadId, incoming)
    doc = getSupportRulesSnapshot(active.accountId)
    if (isHumanPauseActive({
      now: Date.now(),
      lastHumanAt: lastHumanAt(active.accountId, threadId),
      pause: pauseValue(doc),
    })) {
      dueDecision(active, incoming, 'human_pause')
      return
    }

    // Step 4: transfer keywords. The fetched latest customer text is authoritative.
    doc = getSupportRulesSnapshot(active.accountId)
    const keyword = hitHumanKeyword(customer.body ?? '', doc.rules.A4)
    if (keyword) {
      takeover(active, incoming)
      dueDecision(active, incoming, 'human_keyword')
      return
    }
    // Step 5/6: quiet hours queue for a human; work hours block automatic sends.
    const gateNow = Date.now()
    if (isQuietHours(gateNow, doc.rules.A9)) {
      dueDecision(active, incoming, 'quiet_hours')
      return
    }
    if (!allowsAutoSendByWorkHours(gateNow, doc.rules.A8)) {
      dueDecision(active, incoming, 'outside_work_hours')
      return
    }
    // Step 7: the independent rolling send ledger, not the display ring.
    const scopes = sentScopes(active.accountId, { threadId, customerWxid: threadId })
    const frequency = checkFrequency({
      now: gateNow,
      limits: directFrequencyLimits(doc),
      threadSentAt: scopes.threadSentAt,
      customerSentAt: scopes.customerSentAt,
      groupSentAt: scopes.groupSentAt,
      accountGroupSentAt: scopes.accountSentAt,
    })
    if (!frequency.allowed) {
      dueDecision(active, incoming, 'over_frequency')
      return
    }
    if (maybeDeferForPacing(active, incoming))
      return

    // A3 is the configured first-message greeting; later messages use the model.
    let output: string
    const incomingMessages = messages.filter(message => message.direction === 'incoming')
    if (doc.rules.A3.enabled && incomingMessages.length === 1 && scopes.threadSentAt.length === 0) {
      output = interpolateWelcome(doc.rules.A3.text, incoming, incoming.accountName ?? '')
    }
    else {
      try {
        output = await generateReply(active, incoming, messages)
        if (!isCurrentLeader(active))
          return
      }
      catch (error) {
        if (!isCurrentLeader(active))
          return
        if (isAiNotConfigured(error)) {
          const gate = await refreshSupportAiConfig(active.accountId)
          if (!isCurrentLeader(active))
            return
          if (!gate.configured) {
            keepForAi(active, incoming)
            return
          }
        }
        const latestDoc = getSupportRulesSnapshot(active.accountId)
        safeRecord(active, {
          threadId,
          threadName: incoming.threadName,
          messageId: incoming.messageId,
          result: 'failed',
          reason: 'generation_failed',
        })
        if (latestDoc.rules.A5 === 'retry_then_human') {
          try {
            output = await generateReply(active, incoming, messages)
            if (!isCurrentLeader(active))
              return
          }
          catch {
            if (!isCurrentLeader(active))
              return
            takeover(active, incoming)
            dueDecision(active, incoming, 'generation_failed', 'failed')
            return
          }
        }
        else if (latestDoc.rules.A5 === 'fallback') {
          output = latestDoc.rules.A6
        }
        else {
          takeover(active, incoming)
          dueDecision(active, incoming, 'generation_failed', 'failed')
          return
        }
      }
    }

    // Step 8/9: re-read every mutable gate and the latest customer message so a
    // changed rule, human send or newer reply cannot slip through generation.
    if (!revalidate(active, incoming)) {
      if (active.pending.get(threadId)?.messageId === incoming.messageId)
        active.pending.delete(threadId)
      return
    }
    const latestMessages = (await wechatApi.listMessages(active.accountId, threadId, 50)).items ?? []
    if (!isCurrentLeader(active))
      return
    const latestCustomer = newestIncoming(latestMessages)
    if (!latestCustomer || latestCustomer.id !== incoming.messageId || hasNewerOutgoing(latestMessages, latestCustomer)) {
      dueDecision(active, incoming, 'context_changed')
      return
    }
    doc = getSupportRulesSnapshot(active.accountId)
    thread = getSupportSnapshot(active.accountId).threads[threadId]
    if (!doc.masterEnabled || !thread?.marked || thread.mode !== 'ai'
      || !effectiveAutoReplyEnabled(doc, threadId)) {
      active.pending.delete(threadId)
      return
    }
    if (!supportAiConfigured(active.accountId)) {
      keepForAi(active, incoming)
      return
    }
    const sendNow = Date.now()
    if (isHumanPauseActive({
      now: sendNow,
      lastHumanAt: lastHumanAt(active.accountId, threadId),
      pause: pauseValue(doc),
    })) {
      dueDecision(active, incoming, 'human_pause')
      return
    }
    if (hitHumanKeyword(latestCustomer.body ?? '', doc.rules.A4)) {
      takeover(active, incoming)
      dueDecision(active, incoming, 'human_keyword')
      return
    }
    if (isQuietHours(sendNow, doc.rules.A9)) {
      dueDecision(active, incoming, 'quiet_hours')
      return
    }
    if (!allowsAutoSendByWorkHours(sendNow, doc.rules.A8)) {
      dueDecision(active, incoming, 'outside_work_hours')
      return
    }
    const latestScopes = sentScopes(active.accountId, { threadId, customerWxid: threadId })
    const latestFrequency = checkFrequency({
      now: sendNow,
      limits: directFrequencyLimits(doc),
      threadSentAt: latestScopes.threadSentAt,
      customerSentAt: latestScopes.customerSentAt,
      groupSentAt: latestScopes.groupSentAt,
      accountGroupSentAt: latestScopes.accountSentAt,
    })
    if (!latestFrequency.allowed) {
      dueDecision(active, incoming, 'over_frequency')
      return
    }
    const check = checkAutoReplyOutput(output, doc.rules.A7)
    if (!check.ok) {
      takeover(active, incoming)
      dueDecision(active, incoming, check.reason, 'failed')
      return
    }

    // Step 10: stable idempotency, then poll to a terminal state. A timeout or
    // needs_review is never retried because the daemon may already have accepted it.
    if (!isCurrentLeader(active))
      return
    const idempotencyKey = stableIdempotencyKey(threadId, incoming.messageId)
    if (active.attempted.has(idempotencyKey)) {
      dueDecision(active, incoming, 'duplicate_intent')
      return
    }
    active.attempted.add(idempotencyKey)
    let intent: SendIntent | null = null
    try {
      intent = await wechatApi.sendText(active.accountId, threadId, check.text, { idempotencyKey })
      if (!SEND_TERMINAL.has(intent.state))
        intent = await pollSend(active.accountId, intent.id)
    }
    catch {
      takeover(active, incoming)
      dueDecision(active, incoming, 'needs_review', 'failed')
      return
    }
    if (intent?.state === 'accepted') {
      // C2.7: the frequency ledger is written before the display record.
      recordSend({ accountId: active.accountId, threadId, customerWxid: threadId, at: Date.now() })
      safeRecord(active, {
        threadId,
        threadName: incoming.threadName,
        messageId: incoming.messageId,
        action: 'auto_send',
        result: 'success',
        reason: 'sent',
      })
      if (active.pending.get(threadId)?.messageId === incoming.messageId) {
        updateSupportThread(active.accountId, threadId, { pendingSince: null })
        active.pending.delete(threadId)
      }
      return
    }
    if (intent?.state === 'failed' || intent?.state === 'cancelled') {
      dueDecision(active, incoming, 'send_failed', 'failed')
      return
    }
    takeover(active, incoming)
    dueDecision(active, incoming, 'needs_review', 'failed')
  }
  catch {
    // A history/config read failure is fail-closed and leaves a human-visible
    // record rather than allowing a stale or partially read context to send.
    if (isCurrentLeader(active))
      dueDecision(active, incoming, 'generation_failed', 'failed')
  }
  finally {
    active.inFlight.delete(threadId)
  }
}

/** Starts the automation for one account; switching accounts stops the old one. */
export function ensureSupportAuto(accountId: string): void {
  if (!accountId)
    return
  if (instance?.accountId === accountId)
    return
  stopSupportAuto()

  const leader = createSupportLeader({
    accountId,
    desktop: isDesktop(),
    locks: typeof navigator !== 'undefined' ? navigator.locks ?? null : null,
    createChannel: openLeaderChannel,
    onLeaderChange: next => {
      if (next)
        wakeSupportAuto()
    },
  })
  const pending = new Map<string, PendingIncoming>()
  const waitingForAi = new Map<string, PendingIncoming>()
  const active: AutoInstance = {
    accountId,
    leader,
    executor: null as unknown as ReturnType<typeof createAutoExecutor>,
    unsubscribeRules: () => {},
    unsubscribeAiGate: () => {},
    unwatchAiConfig: () => {},
    removeWakeListeners: () => {},
    pending,
    waitingForAi,
    inFlight: new Set(),
    attempted: new Set(),
    abortControllers: new Set(),
  }
  active.executor = createAutoExecutor({
    nextDueAt: ({ timing, firstIncomingAt, lastIncomingAt }) =>
      nextAutoReplyDueAt({ timing, firstIncomingAt, lastIncomingAt }),
    onDue: ({ threadId, dueAt }) => {
      void runDue(active, threadId, dueAt)
    },
    isLeader: () => leader.isLeader(),
  })
  active.unsubscribeRules = subscribeSupportRules(accountId, () => {
    const snapshot = getSupportRulesSnapshot(accountId)
    if (snapshot.masterEnabled) {
      for (const deadline of active.executor.pending()) {
        if (!effectiveAutoReplyEnabled(snapshot, deadline.threadId)) {
          active.executor.cancel(deadline.threadId)
          active.pending.delete(deadline.threadId)
          continue
        }
        active.executor.noteIncoming({
          threadId: deadline.threadId,
          at: deadline.lastIncomingAt,
          firstIncomingAt: deadline.firstIncomingAt,
          timing: snapshot.rules.A2,
        })
      }
      recheckWaiting(active)
      wakeSupportAuto()
      return
    }
    active.executor.stop()
    active.pending.clear()
    active.waitingForAi.clear()
  })
  active.unwatchAiConfig = watchSupportAiConfig(accountId)
  active.unsubscribeAiGate = subscribeSupportAiGate(accountId, () => recheckWaiting(active))
  active.removeWakeListeners = installWakeListeners()
  instance = active
  leader.start()
}

/** Tears the instance down. Safe to call when nothing was ever started. */
export function stopSupportAuto(): void {
  const active = instance
  instance = null
  if (!active)
    return
  active.removeWakeListeners()
  active.unsubscribeRules()
  active.unsubscribeAiGate()
  active.unwatchAiConfig()
  for (const controller of active.abortControllers)
    controller.abort()
  active.abortControllers.clear()
  active.executor.stop()
  active.leader.stop()
}

/** Runs the due check for the live instance; a no-op once stopped. */
export function wakeSupportAuto(): void {
  instance?.executor.wake()
}

/** Whether this tab is the elected executor. */
export function supportAutoLeader(): boolean {
  return instance?.leader.isLeader() === true
}

/**
 * Record a person-authored accepted send. Automatic sends must never call this;
 * only the two human composer accepted paths use it. The leader writes once and
 * cancels a queued auto reply in the same call (C3.2, C3.6).
 */
export function noteSupportHumanSend(accountId: string, threadId: string, at = Date.now()): void {
  const active = instance
  if (!active || active.accountId !== accountId || !active.leader.isLeader())
    return
  const thread = getSupportSnapshot(accountId).threads[threadId]
  if (!thread?.marked)
    return
  recordHumanMessage({ accountId, threadId, at })
  active.executor.cancel(threadId)
  active.pending.delete(threadId)
  active.waitingForAi.delete(threadId)
}

/**
 * Handles a fresh incoming message for a marked direct-support conversation.
 * Message-kind checks are best-effort here and authoritative in the due-time
 * history read. Unknown config fails closed but is replayed when the gate opens.
 */
export function noteSupportAutoIncoming(input: {
  accountId: string
  threadId: string
  threadName: string
  messageId: string
  at?: number
  messageType?: number
  threadKind?: string
  text?: string
  accountName?: string
}): void {
  const { accountId, threadId, messageId } = input
  if (!accountId || !threadId)
    return
  if (!instance || instance.accountId !== accountId)
    ensureSupportAuto(accountId)
  const active = instance
  if (!active || active.accountId !== accountId)
    return

  const thread = getSupportSnapshot(accountId).threads[threadId]
  if (!thread || thread.marked !== true || (input.threadKind && input.threadKind !== 'direct'))
    return
  if (thread.mode !== 'ai') {
    active.executor.cancel(threadId)
    active.pending.delete(threadId)
    active.waitingForAi.delete(threadId)
    return
  }
  const at = typeof input.at === 'number' && Number.isFinite(input.at) ? input.at : Date.now()
  const previous = active.pending.get(threadId) ?? active.waitingForAi.get(threadId)
  const incoming: PendingIncoming = {
    accountId,
    threadId,
    threadName: input.threadName || threadId,
    messageId,
    at,
    firstIncomingAt: previous?.firstIncomingAt ?? at,
    ...(typeof input.messageType === 'number' ? { messageType: input.messageType } : {}),
    ...(typeof input.threadKind === 'string' ? { threadKind: input.threadKind } : {}),
    ...(typeof input.text === 'string' ? { text: input.text } : {}),
    ...(typeof input.accountName === 'string' ? { accountName: input.accountName } : {}),
  }
  const doc = getSupportRulesSnapshot(accountId)
  if (!doc.masterEnabled) {
    appendPauseSkip({
      accountId,
      at,
      type: 'auto_reply',
      threadId,
      threadName: incoming.threadName,
      messageId,
      gate: {
        masterEnabled: false,
        everEnabled: doc.everEnabled,
        savedAutoSwitchEnabled: hasEnabledAutoSwitch(doc.rules),
      },
    })
    return
  }
  if (!effectiveAutoReplyEnabled(doc, threadId)) {
    active.executor.cancel(threadId)
    active.pending.delete(threadId)
    active.waitingForAi.delete(threadId)
    return
  }
  if (!supportAiConfigured(accountId)) {
    keepForAi(active, incoming)
    return
  }
  if (input.messageType !== undefined && input.messageType !== 1) {
    active.executor.cancel(threadId)
    active.pending.delete(threadId)
    active.waitingForAi.delete(threadId)
    safeRecord(active, {
      threadId,
      threadName: incoming.threadName,
      messageId,
      at,
      result: 'skipped',
      reason: 'not_text',
    })
    return
  }
  scheduleIncoming(active, incoming)
}
