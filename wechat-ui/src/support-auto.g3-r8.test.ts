/**
 * G-3 / R-8: the front end must intercept an unconfigured AI upstream before it
 * ever calls the completion endpoint.
 *
 * The acceptance wording (方案 :171) is a call-count rule, not an error-mapping
 * rule: "fetch 到 `/ai/chat/completions` 的调用次数 = 0", independent of what the
 * daemon would answer (R-2). The existing zero-count assertions in
 * `support-auto.test.ts` cover the "all three switches off" and "all three on by
 * default" setups but not the forced-on override with an unconfigured account, so
 * this file adds that scenario at both boundaries where it can leak: arrival
 * (scheduling) and the due run (a gate that closed after the deadline was queued).
 *
 * The executor is captured through a thin callThrough wrapper, the same pattern
 * as `support-auto.test.ts:44`, so a test can still see whether a deadline was
 * queued without changing what the product code does.
 */

import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import {
  ensureSupportAuto,
  noteSupportAutoIncoming,
  stopSupportAuto,
  wakeSupportAuto,
} from './support-auto'
import type { AutoExecutor } from './support-executor'
import { loadAutoRecords } from './support-records'
import {
  defaultSupportRulesDocument,
  saveSupportRules,
  setThreadOverride,
} from './support-rules'
import { updateSupportThread } from './support'
import { wechatApi, type AiConfig } from './api'
import {
  refreshSupportAiConfig,
  resetSupportAiConfig,
  supportAiConfigured,
  supportAiGate,
} from './support-ai-config'

const captured = vi.hoisted(() => ({
  executors: null as null | AutoExecutor[],
}))

vi.mock('./support-executor', async importOriginal => {
  const actual = await importOriginal<typeof import('./support-executor')>()
  return {
    ...actual,
    createAutoExecutor: (options: Parameters<typeof actual.createAutoExecutor>[0]) => {
      const executor = actual.createAutoExecutor(options)
      captured.executors?.push(executor)
      return executor
    },
  }
})

const ACCOUNT = 'acct-r8'
const THREAD = 'wxid_r8_customer'
const NOW = Date.parse('2026-11-27T10:00:00.000Z')
const SECOND = 1000
const SILENT_8 = 8 * SECOND

function executor(): AutoExecutor {
  const latest = captured.executors?.at(-1)
  if (!latest)
    throw new Error('support-auto created no executor')
  return latest
}

async function flushPromises(): Promise<void> {
  for (let index = 0; index < 32; index += 1)
    await Promise.resolve()
}

function markThread(): void {
  updateSupportThread(ACCOUNT, THREAD, { marked: true, mode: 'ai' })
}

function incoming(messageId: string, at = NOW): void {
  noteSupportAutoIncoming({
    accountId: ACCOUNT,
    threadId: THREAD,
    threadName: 'R8 Customer',
    messageId,
    at,
  })
}

/** R-8 input: the account keeps AI off, but a thread override forces the thread on. */
function forcedOnWithoutAi(): void {
  const doc = defaultSupportRulesDocument()
  doc.masterEnabled = true
  doc.rules.A1 = false
  saveSupportRules(ACCOUNT, doc)
  markThread()
  setThreadOverride(ACCOUNT, THREAD, 'on')
}

/**
 * The R-8 shape itself: the daemon completion gate only checks `baseUrl`
 * (`actions.rs:215-217`), so a configured URL plus a stored key with no model at
 * all is a response the daemon hands out happily. `unconfiguredAi()` cannot prove
 * the front end blocks it, because that stub is closed on all three conditions at
 * once; deleting the model term from `aiConfigured()` leaves those tests green.
 * This stub isolates the missing-model dimension so the gate is pinned on exactly
 * the combination 方案 G-3 names.
 */
function r8DaemonSuperset(): AiConfig {
  return {
    baseUrl: 'https://ai.example.test',
    models: [],
    model: '',
    reasoning: '',
    keyConfigured: true,
    updatedAt: null,
  }
}

function unconfiguredAi() {
  return { baseUrl: '', models: [], model: '', reasoning: '', keyConfigured: false, updatedAt: null }
}

function configuredAi() {
  return {
    baseUrl: 'https://ai.example.test',
    models: ['test-model'],
    model: 'test-model',
    reasoning: '',
    keyConfigured: true,
    updatedAt: null,
  }
}

function spyTransport(): void {
  vi.spyOn(wechatApi, 'listMessages').mockResolvedValue({ items: [] } as never)
  vi.spyOn(wechatApi, 'aiChatCompletions').mockResolvedValue(new Response(JSON.stringify({
    choices: [{ message: { content: 'model response' } }],
  }), { headers: { 'content-type': 'application/json' } }))
  vi.spyOn(wechatApi, 'sendText').mockResolvedValue({
    id: 'send-1', accountId: ACCOUNT, destination: THREAD, state: 'accepted',
    clientId: 'client-1', serverId: 'server-1', errorCode: null,
    createdAt: new Date(NOW).toISOString(),
  } as never)
}

function expectNoCompletionsAndNoSend(): void {
  expect(wechatApi.aiChatCompletions).not.toHaveBeenCalled()
  expect(wechatApi.sendText).not.toHaveBeenCalled()
}

beforeEach(() => {
  captured.executors = []
  vi.useFakeTimers()
  vi.setSystemTime(NOW)
  window.localStorage.clear()
  resetSupportAiConfig()
  vi.spyOn(wechatApi, 'getAiConfig').mockResolvedValue(configuredAi())
})

afterEach(() => {
  stopSupportAuto()
  resetSupportAiConfig()
  vi.restoreAllMocks()
  vi.useRealTimers()
  window.localStorage.clear()
})

describe('R-8: forced-on thread with an unconfigured AI upstream', () => {
  it('never calls /ai/chat/completions at arrival, and queues no deadline', async () => {
    forcedOnWithoutAi()
    vi.mocked(wechatApi.getAiConfig).mockResolvedValue(unconfiguredAi())
    await refreshSupportAiConfig(ACCOUNT)
    ensureSupportAuto(ACCOUNT)
    spyTransport()

    incoming('forced-on-no-ai')

    // Nothing may fire later either: with no configuration there is no deadline.
    await vi.advanceTimersByTimeAsync(60 * SECOND)
    await flushPromises()

    expectNoCompletionsAndNoSend()
    expect(wechatApi.listMessages).not.toHaveBeenCalled()
    expect(executor().pendingDueAt(THREAD)).toBeNull()
    expect(loadAutoRecords(ACCOUNT)[0]).toMatchObject({ reason: 'ai_not_configured', result: 'skipped' })
  })

  it('makes no completion request when the gate closes before a queued deadline', async () => {
    forcedOnWithoutAi()
    ensureSupportAuto(ACCOUNT)
    spyTransport()
    incoming('forced-on-queued', NOW)
    await flushPromises()
    expect(executor().pendingDueAt(THREAD)).toBe(NOW + SILENT_8)

    vi.mocked(wechatApi.getAiConfig).mockResolvedValue(unconfiguredAi())
    await refreshSupportAiConfig(ACCOUNT)
    vi.setSystemTime(NOW + SILENT_8)
    wakeSupportAuto()
    await flushPromises()
    await vi.advanceTimersByTimeAsync(60 * SECOND)
    await flushPromises()

    expectNoCompletionsAndNoSend()
    expect(wechatApi.listMessages).not.toHaveBeenCalled()
    expect(loadAutoRecords(ACCOUNT)[0]).toMatchObject({ reason: 'ai_not_configured', result: 'skipped' })
  })
})

describe('R-8: baseUrl and key present, model missing (the daemon-superset shape)', () => {
  it('blocks at arrival even though the daemon would serve this configuration', async () => {
    forcedOnWithoutAi()
    vi.mocked(wechatApi.getAiConfig).mockResolvedValue(r8DaemonSuperset())
    await refreshSupportAiConfig(ACCOUNT)

    // The whole point of R-8: this configuration passes the daemon completion
    // gate, so the front end is the only thing standing between it and a
    // completion request. The cached gate must read it as closed.
    expect(supportAiGate(ACCOUNT)).toMatchObject({ loaded: true, configured: false })
    expect(supportAiConfigured(ACCOUNT)).toBe(false)

    ensureSupportAuto(ACCOUNT)
    spyTransport()
    incoming('r8-no-model')
    await vi.advanceTimersByTimeAsync(60 * SECOND)
    await flushPromises()

    expectNoCompletionsAndNoSend()
    expect(wechatApi.listMessages).not.toHaveBeenCalled()
    expect(executor().pendingDueAt(THREAD)).toBeNull()
    expect(loadAutoRecords(ACCOUNT)[0]).toMatchObject({ reason: 'ai_not_configured', result: 'skipped' })
  })

  it('drops the queued deadline when only the model disappears before the due run', async () => {
    forcedOnWithoutAi()
    ensureSupportAuto(ACCOUNT)
    spyTransport()
    incoming('r8-no-model-due', NOW)
    await flushPromises()
    expect(executor().pendingDueAt(THREAD)).toBe(NOW + SILENT_8)

    vi.mocked(wechatApi.getAiConfig).mockResolvedValue(r8DaemonSuperset())
    await refreshSupportAiConfig(ACCOUNT)
    vi.setSystemTime(NOW + SILENT_8)
    wakeSupportAuto()
    await flushPromises()
    await vi.advanceTimersByTimeAsync(60 * SECOND)
    await flushPromises()

    expectNoCompletionsAndNoSend()
    expect(wechatApi.listMessages).not.toHaveBeenCalled()
    expect(loadAutoRecords(ACCOUNT)[0]).toMatchObject({ reason: 'ai_not_configured', result: 'skipped' })
  })
})
