/**
 * Tests for the W1 runtime glue (`support-auto.ts`): the ruling-1 pause-skip
 * trail, the A2 deadline handed to the executor, per-account isolation, the
 * immediate effect of the master switch and the teardown of listeners, pending
 * deadlines and leadership.
 *
 * The executor is captured through a thin wrapper around the real factory, so
 * these tests exercise the actual deadline arithmetic of `nextAutoReplyDueAt`
 * while still being able to inspect `pendingDueAt`. The real leader runs: jsdom
 * has neither Web Locks nor BroadcastChannel, which is the documented
 * single-tab fallback where this tab is the leader.
 */

import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import {
  ensureSupportAuto,
  noteSupportAutoIncoming,
  noteSupportHumanSend,
  stopSupportAuto,
  supportAutoLeader,
  wakeSupportAuto,
} from './support-auto'
import type { AutoExecutor } from './support-executor'
import { autoRecordsStorageKey, loadAutoRecords } from './support-records'
import { sentLedgerStorageKey } from './support-sent-ledger'
import { clearHumanMessage, humanAtStorageKey, lastHumanAt, recordHumanMessage } from './support-human-at'
import {
  defaultSupportRulesDocument,
  resetSupportRules,
  saveSupportRules,
  setMasterEnabled,
  setThreadOverride,
  supportRulesStorageKey,
  type SupportReplyTiming,
} from './support-rules'
import { getSupportSnapshot, updateSupportThread } from './support'
import { wechatApi, WechatApiError } from './api'
import { refreshSupportAiConfig, resetSupportAiConfig } from './support-ai-config'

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

captured.executors = []

const ACCOUNT = 'acct-A'
const OTHER = 'acct-B'
const THREAD = 'wxid_customer'
const NOW = Date.parse('2026-11-27T10:00:00.000Z')
const SECOND = 1000

type SaveOverrides = {
  masterEnabled?: boolean
  A1?: boolean
  A2?: SupportReplyTiming
}

/** Saves a rule document derived from the PRD defaults. */
function save(accountId: string, overrides: SaveOverrides = {}): void {
  const base = defaultSupportRulesDocument()
  saveSupportRules(accountId, {
    ...base,
    masterEnabled: overrides.masterEnabled ?? false,
    rules: { ...base.rules, A1: overrides.A1 ?? false, A2: overrides.A2 ?? base.rules.A2 },
  })
}

function markThread(accountId: string, threadId = THREAD): void {
  updateSupportThread(accountId, threadId, { marked: true })
}

/** The executor of the live instance; tests create exactly one at a time. */
function executor(): AutoExecutor {
  const latest = captured.executors?.at(-1)
  if (!latest)
    throw new Error('support-auto created no executor')
  return latest
}

function incoming(patch: Partial<{
  accountId: string
  threadId: string
  threadName: string
  messageId: string
  at: number
  messageType?: number
  threadKind?: string
  text?: string
  accountName?: string
}> = {}): void {
  noteSupportAutoIncoming({
    accountId: ACCOUNT,
    threadId: THREAD,
    threadName: 'Customer A',
    messageId: 'msg-1',
    ...patch,
  })
}

beforeEach(async () => {
  captured.executors = []
  vi.useFakeTimers()
  vi.setSystemTime(NOW)
  window.localStorage.clear()
  resetSupportAiConfig()
  vi.spyOn(wechatApi, 'getAiConfig').mockResolvedValue({
    baseUrl: 'https://ai.example.test',
    models: ['test-model'],
    model: 'test-model',
    reasoning: '',
    keyConfigured: true,
    updatedAt: null,
  })
  await refreshSupportAiConfig(ACCOUNT)
  await refreshSupportAiConfig(OTHER)
})

afterEach(() => {
  stopSupportAuto()
  resetSupportAiConfig()
  vi.restoreAllMocks()
  vi.useRealTimers()
  window.localStorage.clear()
})

describe('ensureSupportAuto', () => {
  it('creates one instance per account and never for an empty id', () => {
    ensureSupportAuto(ACCOUNT)
    const first = executor()
    ensureSupportAuto(ACCOUNT)
    expect(captured.executors).toHaveLength(1)
    expect(executor()).toBe(first)

    stopSupportAuto()
    captured.executors = []
    ensureSupportAuto('')
    expect(captured.executors).toEqual([])
    expect(supportAutoLeader()).toBe(false)
  })

  it('is leader without Web Locks and reports no leader once stopped', () => {
    ensureSupportAuto(ACCOUNT)
    expect(supportAutoLeader()).toBe(true)
    stopSupportAuto()
    expect(supportAutoLeader()).toBe(false)
    expect(() => wakeSupportAuto()).not.toThrow()
  })
})

describe('pause-skip recording (contract ruling 1)', () => {
  it('writes nothing for an account that never configured a rule', () => {
    ensureSupportAuto(ACCOUNT)
    markThread(ACCOUNT)
    incoming({ messageId: 'msg-1' })
    incoming({ messageId: 'msg-2' })

    expect(loadAutoRecords(ACCOUNT)).toEqual([])
    expect(window.localStorage.getItem(autoRecordsStorageKey(ACCOUNT))).toBeNull()
    expect(window.localStorage.getItem(supportRulesStorageKey(ACCOUNT))).toBeNull()
    expect(executor().pendingDueAt(THREAD)).toBeNull()
  })

  it('records one paused skip per message once a sub-switch was saved and paused', () => {
    save(ACCOUNT, { A1: true, masterEnabled: false })
    markThread(ACCOUNT)
    ensureSupportAuto(ACCOUNT)

    incoming({ messageId: 'msg-1', at: NOW })

    const records = loadAutoRecords(ACCOUNT)
    expect(records).toHaveLength(1)
    expect(records[0]).toMatchObject({
      at: NOW,
      type: 'auto_reply',
      objectId: THREAD,
      objectName: 'Customer A',
      action: 'pause_skip',
      result: 'paused',
      reason: 'master_paused',
      dedupeKey: 'pause-skip:msg-1',
    })
    // A replayed event for the same message never adds a second record.
    incoming({ messageId: 'msg-1', at: NOW + SECOND })
    expect(loadAutoRecords(ACCOUNT)).toHaveLength(1)
    // A different message does.
    incoming({ messageId: 'msg-2', at: NOW + 2 * SECOND })
    const after = loadAutoRecords(ACCOUNT)
    expect(after).toHaveLength(2)
    expect(after.map(record => record.dedupeKey)).toEqual(['pause-skip:msg-2', 'pause-skip:msg-1'])
    // Pausing schedules nothing.
    expect(executor().pendingDueAt(THREAD)).toBeNull()
  })

  it('drops the trail after restoring the defaults', () => {
    save(ACCOUNT, { A1: true })
    resetSupportRules(ACCOUNT)
    markThread(ACCOUNT)
    ensureSupportAuto(ACCOUNT)

    incoming({ messageId: 'msg-1' })

    expect(loadAutoRecords(ACCOUNT)).toEqual([])
    expect(window.localStorage.getItem(autoRecordsStorageKey(ACCOUNT))).toBeNull()
  })

  it('keeps records separate per account', () => {
    save(ACCOUNT, { A1: true })
    save(OTHER, { A1: true })
    markThread(ACCOUNT)
    markThread(OTHER)
    ensureSupportAuto(ACCOUNT)

    incoming({ accountId: ACCOUNT, messageId: 'a-1' })
    // The other account takes over the single instance and writes its own log.
    incoming({ accountId: OTHER, messageId: 'b-1' })
    expect(captured.executors).toHaveLength(2)

    expect(loadAutoRecords(ACCOUNT).map(record => record.dedupeKey)).toEqual(['pause-skip:a-1'])
    expect(loadAutoRecords(OTHER).map(record => record.dedupeKey)).toEqual(['pause-skip:b-1'])
  })

  it('ignores a thread that is not marked as support', () => {
    save(ACCOUNT, { A1: true, masterEnabled: false })
    ensureSupportAuto(ACCOUNT)

    incoming({ messageId: 'msg-1' })

    expect(loadAutoRecords(ACCOUNT)).toEqual([])
    expect(executor().pendingDueAt(THREAD)).toBeNull()
  })
})

describe('scheduling (PRD 6.2 with ruling 2)', () => {
  it('queues the silent-8 deadline and resets it on a later message', () => {
    save(ACCOUNT, { A1: true, masterEnabled: true })
    markThread(ACCOUNT)
    ensureSupportAuto(ACCOUNT)

    incoming({ messageId: 'msg-1', at: NOW })
    expect(executor().pendingDueAt(THREAD)).toBe(NOW + 8 * SECOND)
    // An answered message writes no audit record.
    expect(loadAutoRecords(ACCOUNT)).toEqual([])

    incoming({ messageId: 'msg-2', at: NOW + 3 * SECOND })
    expect(executor().pendingDueAt(THREAD)).toBe(NOW + 11 * SECOND)
  })

  it('caps the silence at 60 seconds from the first unanswered message', () => {
    save(ACCOUNT, { A1: true, masterEnabled: true })
    markThread(ACCOUNT)
    ensureSupportAuto(ACCOUNT)

    for (let index = 0; index <= 7; index++)
      incoming({ messageId: `msg-${index}`, at: NOW + index * 10 * SECOND })

    expect(executor().pendingDueAt(THREAD)).toBe(NOW + 60 * SECOND)
  })

  it('anchors the fixed 30 second mode on the first message and never resets', () => {
    save(ACCOUNT, { A1: true, masterEnabled: true, A2: 'fixed30' })
    markThread(ACCOUNT)
    ensureSupportAuto(ACCOUNT)

    incoming({ messageId: 'msg-1', at: NOW })
    expect(executor().pendingDueAt(THREAD)).toBe(NOW + 30 * SECOND)

    incoming({ messageId: 'msg-2', at: NOW + 10 * SECOND })
    expect(executor().pendingDueAt(THREAD)).toBe(NOW + 30 * SECOND)
  })

  it('schedules through a forced-on thread override even with the account off', () => {
    save(ACCOUNT, { A1: false, masterEnabled: true })
    markThread(ACCOUNT)
    setThreadOverride(ACCOUNT, THREAD, 'on')
    ensureSupportAuto(ACCOUNT)

    incoming({ messageId: 'msg-1', at: NOW })
    expect(executor().pendingDueAt(THREAD)).toBe(NOW + 8 * SECOND)
  })

  it('does nothing for a forced-off thread or an off account default', () => {
    save(ACCOUNT, { A1: true, masterEnabled: true })
    markThread(ACCOUNT)
    setThreadOverride(ACCOUNT, THREAD, 'off')
    ensureSupportAuto(ACCOUNT)

    incoming({ messageId: 'msg-1', at: NOW })
    expect(executor().pendingDueAt(THREAD)).toBeNull()
    expect(loadAutoRecords(ACCOUNT)).toEqual([])

    setThreadOverride(ACCOUNT, THREAD, null)
    save(ACCOUNT, { A1: false, masterEnabled: true })
    incoming({ messageId: 'msg-2', at: NOW })
    expect(executor().pendingDueAt(THREAD)).toBeNull()
    expect(loadAutoRecords(ACCOUNT)).toEqual([])
  })

  it('cancels a pending deadline the moment the master switch is turned off', () => {
    save(ACCOUNT, { A1: true, masterEnabled: true })
    markThread(ACCOUNT)
    ensureSupportAuto(ACCOUNT)
    const live = executor()

    incoming({ messageId: 'msg-1', at: NOW })
    expect(live.pendingDueAt(THREAD)).not.toBeNull()

    setMasterEnabled(ACCOUNT, false)
    expect(live.pendingDueAt(THREAD)).toBeNull()
  })
})

describe('C1 AI gate and terminal auto-send path', () => {
  async function flushPromises(): Promise<void> {
    for (let index = 0; index < 32; index += 1)
      await Promise.resolve()
  }

  function message(id: string, patch: Record<string, unknown> = {}) {
    return {
      id,
      accountId: ACCOUNT,
      threadId: THREAD,
      serverId: null,
      senderId: 'wxid_customer',
      type: 1,
      direction: 'incoming',
      body: '您好，请介绍一下服务',
      createdAt: new Date(NOW).toISOString(),
      version: '1',
      ...patch,
    }
  }

  it('keeps a forced-on thread behind the AI gate', async () => {
    const doc = defaultSupportRulesDocument()
    doc.masterEnabled = true
    doc.rules.A1 = false
    saveSupportRules(ACCOUNT, doc)
    markThread(ACCOUNT)
    setThreadOverride(ACCOUNT, THREAD, 'on')
    vi.mocked(wechatApi.getAiConfig).mockResolvedValue({
      baseUrl: '', models: [], model: '', reasoning: '', keyConfigured: false, updatedAt: null,
    })
    resetSupportAiConfig()
    ensureSupportAuto(ACCOUNT)
    await refreshSupportAiConfig(ACCOUNT)

    incoming({ messageId: 'forced-on-no-ai', at: NOW })

    expect(executor().pendingDueAt(THREAD)).toBeNull()
    expect(loadAutoRecords(ACCOUNT)[0]).toMatchObject({ reason: 'ai_not_configured', result: 'skipped' })
  })

  it('holds an arrival while configuration is unknown and re-judges it when the gate opens', async () => {
    resetSupportAiConfig()
    let resolveConfig!: (value: Awaited<ReturnType<typeof wechatApi.getAiConfig>>) => void
    const configRead = new Promise<Awaited<ReturnType<typeof wechatApi.getAiConfig>>>((resolve) => {
      resolveConfig = resolve
    })
    vi.mocked(wechatApi.getAiConfig).mockReturnValue(configRead)
    save(ACCOUNT, { A1: true, masterEnabled: true })
    markThread(ACCOUNT)
    ensureSupportAuto(ACCOUNT)

    incoming({ messageId: 'waiting-message', at: NOW })
    expect(executor().pendingDueAt(THREAD)).toBeNull()
    expect(loadAutoRecords(ACCOUNT)[0]).toMatchObject({ reason: 'ai_not_configured', result: 'skipped' })

    resolveConfig({
      baseUrl: 'https://ai.example.test',
      models: ['test-model'],
      model: 'test-model',
      reasoning: '',
      keyConfigured: true,
      updatedAt: null,
    })
    await flushPromises()
    expect(executor().pendingDueAt(THREAD)).toBe(NOW + 8 * SECOND)
  })

  it('does not schedule a cached non-text message or a known group thread', () => {
    save(ACCOUNT, { A1: true, masterEnabled: true })
    markThread(ACCOUNT)
    ensureSupportAuto(ACCOUNT)

    incoming({ messageId: 'picture', messageType: 3, at: NOW })
    expect(executor().pendingDueAt(THREAD)).toBeNull()
    expect(loadAutoRecords(ACCOUNT)[0]).toMatchObject({ reason: 'not_text', result: 'skipped' })

    incoming({ messageId: 'group-message', threadKind: 'group', at: NOW + SECOND })
    expect(executor().pendingDueAt(THREAD)).toBeNull()
    expect(loadAutoRecords(ACCOUNT)).toHaveLength(1)
  })

  it('rechecks a scheduled thread when the AI config closes before its deadline', async () => {
    save(ACCOUNT, { A1: true, masterEnabled: true })
    markThread(ACCOUNT)
    ensureSupportAuto(ACCOUNT)
    vi.spyOn(wechatApi, 'listMessages').mockResolvedValue({ items: [] } as never)
    vi.spyOn(wechatApi, 'sendText')
    incoming({ messageId: 'scheduled', at: NOW })
    expect(executor().pendingDueAt(THREAD)).toBe(NOW + 8 * SECOND)
    await flushPromises()

    vi.mocked(wechatApi.getAiConfig).mockResolvedValue({
      baseUrl: '', models: [], model: '', reasoning: '', keyConfigured: false, updatedAt: null,
    })
    await refreshSupportAiConfig(ACCOUNT)
    vi.setSystemTime(NOW + 8 * SECOND)
    wakeSupportAuto()
    await flushPromises()

    expect(wechatApi.listMessages).not.toHaveBeenCalled()
    expect(wechatApi.sendText).not.toHaveBeenCalled()
    expect(loadAutoRecords(ACCOUNT)[0]).toMatchObject({ reason: 'ai_not_configured', result: 'skipped' })
  })

  it('uses A3 for the first inbound message and replaces both greeting names', async () => {
    const doc = defaultSupportRulesDocument()
    doc.masterEnabled = true
    doc.rules.A1 = true
    doc.rules.A2 = 'immediate'
    doc.rules.A3 = { enabled: true, text: '您好，{客户昵称}，我是{账号昵称}。' }
    saveSupportRules(ACCOUNT, doc)
    markThread(ACCOUNT)
    ensureSupportAuto(ACCOUNT)
    vi.spyOn(wechatApi, 'listMessages').mockResolvedValue({ items: [message('msg-1')] } as never)
    vi.spyOn(wechatApi, 'aiChatCompletions').mockResolvedValue(new Response(JSON.stringify({
      choices: [{ message: { content: 'model response' } }],
    }), { headers: { 'content-type': 'application/json' } }))
    vi.spyOn(wechatApi, 'sendText').mockResolvedValue({
      id: 'send-1', accountId: ACCOUNT, destination: THREAD, state: 'accepted',
      clientId: 'client-1', serverId: 'server-1', errorCode: null, createdAt: new Date(NOW).toISOString(),
    })

    incoming({ messageId: 'msg-1', at: NOW, accountName: 'Support account' })
    wakeSupportAuto()
    await flushPromises()

    expect(wechatApi.aiChatCompletions).not.toHaveBeenCalled()
    expect(wechatApi.sendText).toHaveBeenCalledWith(
      ACCOUNT,
      THREAD,
      '您好，Customer A，我是Support account。',
      { idempotencyKey: 'auto-reply:wxid_customer:msg-1' },
    )
  })

  it('fails closed when message history cannot establish the newest incoming message', async () => {
    save(ACCOUNT, { A1: true, A2: 'immediate', masterEnabled: true })
    markThread(ACCOUNT)
    ensureSupportAuto(ACCOUNT)
    vi.spyOn(wechatApi, 'listMessages').mockResolvedValue({
      items: [
        message('z-old', { createdAt: new Date(NOW - SECOND).toISOString() }),
        message('a-new', { createdAt: null }),
      ],
    } as never)
    const generate = vi.spyOn(wechatApi, 'aiChatCompletions')
    const send = vi.spyOn(wechatApi, 'sendText')

    incoming({ messageId: 'a-new', at: NOW })
    wakeSupportAuto()
    await flushPromises()

    expect(generate).not.toHaveBeenCalled()
    expect(send).not.toHaveBeenCalled()
    expect(loadAutoRecords(ACCOUNT)[0]).toMatchObject({ reason: 'no_customer_message', result: 'skipped' })
  })

  it('does not start the AI gate for a marked thread already in human mode', () => {
    save(ACCOUNT, { A1: true, masterEnabled: true })
    markThread(ACCOUNT)
    updateSupportThread(ACCOUNT, THREAD, { mode: 'human' })
    resetSupportAiConfig()
    ensureSupportAuto(ACCOUNT)

    incoming({ messageId: 'human-mode-message', at: NOW })

    expect(executor().pendingDueAt(THREAD)).toBeNull()
    expect(loadAutoRecords(ACCOUNT)).toEqual([])
  })

  it('recovers from a stale AI request after the account automation stops', async () => {
    save(ACCOUNT, { A1: true, A2: 'immediate', masterEnabled: true })
    markThread(ACCOUNT)
    ensureSupportAuto(ACCOUNT)
    vi.spyOn(wechatApi, 'listMessages').mockResolvedValue({ items: [message('msg-1')] } as never)
    let resolveCompletion!: (response: Response) => void
    const completion = new Promise<Response>((resolve) => {
      resolveCompletion = resolve
    })
    const generate = vi.spyOn(wechatApi, 'aiChatCompletions').mockReturnValue(completion)
    const send = vi.spyOn(wechatApi, 'sendText')

    incoming({ messageId: 'msg-1', at: NOW })
    wakeSupportAuto()
    await flushPromises()
    expect(generate).toHaveBeenCalledTimes(1)
    const signal = generate.mock.calls[0][2]

    stopSupportAuto()
    expect(signal?.aborted).toBe(true)
    resolveCompletion(new Response(JSON.stringify({
      choices: [{ message: { content: 'A safe reply' } }],
    }), { headers: { 'content-type': 'application/json' } }))
    await flushPromises()

    expect(send).not.toHaveBeenCalled()
    expect(getSupportSnapshot(ACCOUNT).threads[THREAD].mode).toBe('ai')
  })

  it('aborts a stalled first-token request and follows A5 without sending', async () => {
    const doc = defaultSupportRulesDocument()
    doc.masterEnabled = true
    doc.rules.A1 = true
    doc.rules.A2 = 'immediate'
    doc.rules.A5 = 'human'
    saveSupportRules(ACCOUNT, doc)
    markThread(ACCOUNT)
    ensureSupportAuto(ACCOUNT)
    vi.spyOn(wechatApi, 'listMessages').mockResolvedValue({ items: [message('msg-1')] } as never)
    const generate = vi.spyOn(wechatApi, 'aiChatCompletions').mockImplementation((_account, _body, signal) => (
      new Promise<Response>((_resolve, reject) => {
        signal?.addEventListener('abort', () => reject(new DOMException('Aborted', 'AbortError')), { once: true })
      })
    ))
    const send = vi.spyOn(wechatApi, 'sendText')

    incoming({ messageId: 'msg-1', at: NOW })
    wakeSupportAuto()
    await flushPromises()
    expect(generate).toHaveBeenCalledTimes(1)

    await vi.advanceTimersByTimeAsync(20_000)
    await flushPromises()

    expect(generate.mock.calls[0][2]?.aborted).toBe(true)
    expect(send).not.toHaveBeenCalled()
    expect(getSupportSnapshot(ACCOUNT).threads[THREAD].mode).toBe('human')
    expect(window.localStorage.getItem(sentLedgerStorageKey(ACCOUNT))).toBeNull()
  })

  it('does not send a generated reply after an accepted human send cancels it', async () => {
    const doc = defaultSupportRulesDocument()
    doc.masterEnabled = true
    doc.rules.A1 = true
    doc.rules.A2 = 'immediate'
    doc.rules.A12.enabled = false
    saveSupportRules(ACCOUNT, doc)
    markThread(ACCOUNT)
    ensureSupportAuto(ACCOUNT)
    const history = vi.spyOn(wechatApi, 'listMessages').mockResolvedValue({ items: [message('msg-1')] } as never)
    let resolveCompletion!: (response: Response) => void
    const completion = new Promise<Response>((resolve) => {
      resolveCompletion = resolve
    })
    const generate = vi.spyOn(wechatApi, 'aiChatCompletions').mockReturnValue(completion)
    const send = vi.spyOn(wechatApi, 'sendText')

    incoming({ messageId: 'msg-1', at: NOW })
    wakeSupportAuto()
    await flushPromises()
    expect(generate).toHaveBeenCalledTimes(1)

    noteSupportHumanSend(ACCOUNT, THREAD, NOW + SECOND)
    resolveCompletion(new Response(JSON.stringify({
      choices: [{ message: { content: 'A safe reply' } }],
    }), { headers: { 'content-type': 'application/json' } }))
    await flushPromises()

    expect(history).toHaveBeenCalledTimes(1)
    expect(send).not.toHaveBeenCalled()
    expect(lastHumanAt(ACCOUNT, THREAD)).toBe(NOW + SECOND)
  })

  it('routes an upstream 401 through the configured A5 handoff', async () => {
    const doc = defaultSupportRulesDocument()
    doc.masterEnabled = true
    doc.rules.A1 = true
    doc.rules.A2 = 'immediate'
    doc.rules.A5 = 'human'
    saveSupportRules(ACCOUNT, doc)
    markThread(ACCOUNT)
    ensureSupportAuto(ACCOUNT)
    vi.spyOn(wechatApi, 'listMessages').mockResolvedValue({ items: [message('msg-1')] } as never)
    const generate = vi.spyOn(wechatApi, 'aiChatCompletions').mockRejectedValue(new WechatApiError('unauthorized', 401))
    const send = vi.spyOn(wechatApi, 'sendText')

    incoming({ messageId: 'msg-1', at: NOW })
    wakeSupportAuto()
    await flushPromises()

    expect(generate).toHaveBeenCalledTimes(1)
    expect(send).not.toHaveBeenCalled()
    expect(getSupportSnapshot(ACCOUNT).threads[THREAD].mode).toBe('human')
    expect(loadAutoRecords(ACCOUNT)).toContainEqual(expect.objectContaining({ reason: 'generation_failed', result: 'failed' }))
    expect(window.localStorage.getItem(sentLedgerStorageKey(ACCOUNT))).toBeNull()
  })

  it('routes an upstream 502 through the configured A5 handoff', async () => {
    const doc = defaultSupportRulesDocument()
    doc.masterEnabled = true
    doc.rules.A1 = true
    doc.rules.A2 = 'immediate'
    doc.rules.A5 = 'human'
    saveSupportRules(ACCOUNT, doc)
    markThread(ACCOUNT)
    ensureSupportAuto(ACCOUNT)
    vi.spyOn(wechatApi, 'listMessages').mockResolvedValue({ items: [message('msg-1')] } as never)
    const generate = vi.spyOn(wechatApi, 'aiChatCompletions').mockRejectedValue(new WechatApiError('bad_gateway', 502))
    const send = vi.spyOn(wechatApi, 'sendText')

    incoming({ messageId: 'msg-1', at: NOW })
    wakeSupportAuto()
    await flushPromises()

    expect(generate).toHaveBeenCalledTimes(1)
    expect(send).not.toHaveBeenCalled()
    expect(getSupportSnapshot(ACCOUNT).threads[THREAD].mode).toBe('human')
    expect(loadAutoRecords(ACCOUNT)).toContainEqual(expect.objectContaining({ reason: 'generation_failed', result: 'failed' }))
    expect(window.localStorage.getItem(sentLedgerStorageKey(ACCOUNT))).toBeNull()
  })

  it('paces repeated sends by 30 seconds without losing the new message anchor', async () => {
    save(ACCOUNT, { A1: true, A2: 'immediate', masterEnabled: true })
    markThread(ACCOUNT)
    ensureSupportAuto(ACCOUNT)
    let currentMessage = message('first')
    vi.spyOn(wechatApi, 'listMessages').mockImplementation(async () => ({ items: [currentMessage] }) as never)
    const generate = vi.spyOn(wechatApi, 'aiChatCompletions').mockImplementation(async () => new Response(JSON.stringify({
      choices: [{ message: { content: 'A safe reply' } }],
    }), { headers: { 'content-type': 'application/json' } }))
    vi.spyOn(wechatApi, 'sendText').mockImplementation(async () => ({
      id: `send-${Date.now()}`, accountId: ACCOUNT, destination: THREAD, state: 'accepted',
      clientId: 'client', serverId: 'server', errorCode: null, createdAt: new Date(Date.now()).toISOString(),
    }))

    incoming({ messageId: 'first', at: NOW })
    wakeSupportAuto()
    await flushPromises()
    expect(wechatApi.sendText).toHaveBeenCalledTimes(1)

    vi.setSystemTime(NOW + SECOND)
    currentMessage = message('second', { createdAt: new Date(NOW + SECOND).toISOString() })
    incoming({ messageId: 'second', at: NOW + SECOND })
    wakeSupportAuto()
    await flushPromises()
    expect(wechatApi.sendText).toHaveBeenCalledTimes(1)
    expect(executor().pendingDueAt(THREAD)).toBe(NOW + 30 * SECOND)

    vi.setSystemTime(NOW + 5 * SECOND)
    currentMessage = message('third', { createdAt: new Date(NOW + 5 * SECOND).toISOString() })
    incoming({ messageId: 'third', at: NOW + 5 * SECOND })
    wakeSupportAuto()
    await flushPromises()
    expect(executor().pending()).toEqual([{
      threadId: THREAD,
      firstIncomingAt: NOW + SECOND,
      lastIncomingAt: NOW + 5 * SECOND,
      dueAt: NOW + 30 * SECOND,
    }])

    vi.setSystemTime(NOW + 30 * SECOND)
    currentMessage = message('third', { createdAt: new Date(NOW + 5 * SECOND).toISOString() })
    wakeSupportAuto()
    await flushPromises()

    expect(executor().pendingDueAt(THREAD)).toBeNull()
    expect(generate).toHaveBeenCalledTimes(2)
    const reasons = loadAutoRecords(ACCOUNT).map(record => record.reason)
    expect(reasons.filter(reason => reason === 'sent')).toHaveLength(2)
    expect(reasons.filter(reason => reason === 'send_pacing')).toHaveLength(2)
    expect(wechatApi.sendText).toHaveBeenCalledTimes(2)
    expect(lastHumanAt(ACCOUNT, THREAD)).toBeNull()
  })

  it('does not let accepted automatic replies create a human pause', async () => {
    const doc = defaultSupportRulesDocument()
    doc.masterEnabled = true
    doc.rules.A1 = true
    doc.rules.A2 = 'immediate'
    doc.rules.A12 = { enabled: true, pause: 5 }
    doc.rules.A10 = 10
    saveSupportRules(ACCOUNT, doc)
    markThread(ACCOUNT)
    ensureSupportAuto(ACCOUNT)
    let currentMessage = message('msg-0')
    vi.spyOn(wechatApi, 'listMessages').mockImplementation(async () => ({ items: [currentMessage] }) as never)
    vi.spyOn(wechatApi, 'aiChatCompletions').mockImplementation(async () => new Response(JSON.stringify({
      choices: [{ message: { content: 'A safe reply' } }],
    }), { headers: { 'content-type': 'application/json' } }))
    vi.spyOn(wechatApi, 'sendText').mockImplementation(async (_account, _thread, _text, _options) => ({
      id: `send-${currentMessage.id}`, accountId: ACCOUNT, destination: THREAD, state: 'accepted',
      clientId: `client-${currentMessage.id}`, serverId: `server-${currentMessage.id}`, errorCode: null,
      createdAt: new Date(Date.now()).toISOString(),
    }))

    for (let round = 0; round < 6; round += 1) {
      const at = NOW + round * 30 * SECOND
      vi.setSystemTime(at)
      currentMessage = message(`msg-${round}`, { createdAt: new Date(at).toISOString() })
      incoming({ messageId: currentMessage.id, at })
      wakeSupportAuto()
      await flushPromises()
      expect(lastHumanAt(ACCOUNT, THREAD)).toBeNull()
      expect(executor().pendingDueAt(THREAD)).toBeNull()
    }

    expect(wechatApi.sendText).toHaveBeenCalledTimes(6)
    expect(getSupportSnapshot(ACCOUNT).threads[THREAD].mode).toBe('ai')
  })

  it('reaches generation, stable send idempotency and accepted-ledger ordering', async () => {
    save(ACCOUNT, { A1: true, A2: 'immediate', masterEnabled: true })
    markThread(ACCOUNT)
    ensureSupportAuto(ACCOUNT)
    const storageWrites: string[] = []
    const originalSetItem = Storage.prototype.setItem
    vi.spyOn(Storage.prototype, 'setItem').mockImplementation(function (this: Storage, key, value) {
      storageWrites.push(key)
      return originalSetItem.call(this, key, value)
    })
    vi.spyOn(wechatApi, 'listMessages').mockResolvedValue({ items: [message('msg-1')] } as never)
    vi.spyOn(wechatApi, 'aiChatCompletions').mockResolvedValue(new Response(JSON.stringify({
      choices: [{ message: { content: '您好，我来为您介绍。' } }],
    }), { headers: { 'content-type': 'application/json' } }))
    vi.spyOn(wechatApi, 'sendText').mockResolvedValue({
      id: 'send-1', accountId: ACCOUNT, destination: THREAD, state: 'accepted',
      clientId: 'client-1', serverId: 'server-1', errorCode: null, createdAt: new Date(NOW).toISOString(),
    })

    incoming({ messageId: 'msg-1', at: NOW })
    wakeSupportAuto()
    await flushPromises()

    expect(wechatApi.sendText).toHaveBeenCalledWith(
      ACCOUNT,
      THREAD,
      '您好，我来为您介绍。',
      { idempotencyKey: 'auto-reply:wxid_customer:msg-1' },
    )
    const ledger = JSON.parse(window.localStorage.getItem(sentLedgerStorageKey(ACCOUNT)) ?? '{}')
    expect(ledger.threads[THREAD]).toEqual([NOW])
    expect(loadAutoRecords(ACCOUNT)[0]).toMatchObject({ action: 'auto_send', result: 'success', reason: 'sent' })
    const ledgerWrite = storageWrites.indexOf(sentLedgerStorageKey(ACCOUNT))
    const recordsWrite = storageWrites.indexOf(autoRecordsStorageKey(ACCOUNT))
    expect(ledgerWrite).toBeGreaterThanOrEqual(0)
    expect(recordsWrite).toBeGreaterThan(ledgerWrite)
  })

  it('checks human pause again at the deadline before fetching history', async () => {
    save(ACCOUNT, { A1: true, masterEnabled: true })
    markThread(ACCOUNT)
    ensureSupportAuto(ACCOUNT)
    const history = vi.spyOn(wechatApi, 'listMessages').mockResolvedValue({ items: [] } as never)
    incoming({ messageId: 'scheduled-before-human', at: NOW })
    expect(executor().pendingDueAt(THREAD)).toBe(NOW + 8 * SECOND)

    recordHumanMessage({ accountId: ACCOUNT, threadId: THREAD, at: NOW + SECOND })
    vi.setSystemTime(NOW + 8 * SECOND)
    wakeSupportAuto()
    await flushPromises()

    expect(history).not.toHaveBeenCalled()
    expect(loadAutoRecords(ACCOUNT)[0]).toMatchObject({ reason: 'human_pause', result: 'skipped' })
  })

  it('uses authoritative history to hand off when the customer asks for a person', async () => {
    save(ACCOUNT, { A1: true, A2: 'immediate', masterEnabled: true })
    markThread(ACCOUNT)
    ensureSupportAuto(ACCOUNT)
    vi.spyOn(wechatApi, 'listMessages').mockResolvedValue({ items: [message('keyword-message', { body: '我要人工客服' })] } as never)
    const generate = vi.spyOn(wechatApi, 'aiChatCompletions')
    const send = vi.spyOn(wechatApi, 'sendText')

    incoming({ messageId: 'keyword-message', at: NOW })
    wakeSupportAuto()
    await flushPromises()

    expect(generate).not.toHaveBeenCalled()
    expect(send).not.toHaveBeenCalled()
    expect(getSupportSnapshot(ACCOUNT).threads[THREAD].mode).toBe('human')
    expect(loadAutoRecords(ACCOUNT)[0]).toMatchObject({ reason: 'human_keyword', result: 'skipped' })
  })

  it('does not backfill messages after a timed human pause expires', () => {
    const doc = defaultSupportRulesDocument()
    doc.masterEnabled = true
    doc.rules.A1 = true
    doc.rules.A12 = { enabled: true, pause: 5 }
    saveSupportRules(ACCOUNT, doc)
    markThread(ACCOUNT)
    recordHumanMessage({ accountId: ACCOUNT, threadId: THREAD, at: NOW })
    ensureSupportAuto(ACCOUNT)

    vi.setSystemTime(NOW + SECOND)
    incoming({ messageId: 'during-human-pause', at: NOW + SECOND })
    expect(executor().pendingDueAt(THREAD)).toBeNull()

    vi.setSystemTime(NOW + 5 * 60 * SECOND)
    incoming({ messageId: 'after-human-pause', at: NOW + 5 * 60 * SECOND })

    expect(executor().pending()).toEqual([{
      threadId: THREAD,
      firstIncomingAt: NOW + 5 * 60 * SECOND,
      lastIncomingAt: NOW + 5 * 60 * SECOND,
      dueAt: NOW + 5 * 60 * SECOND + 8 * SECOND,
    }])
  })

  it('keeps the manual human pause until an explicit resume clears it', () => {
    const doc = defaultSupportRulesDocument()
    doc.masterEnabled = true
    doc.rules.A1 = true
    doc.rules.A12 = { enabled: true, pause: 'manual' }
    saveSupportRules(ACCOUNT, doc)
    markThread(ACCOUNT)
    recordHumanMessage({ accountId: ACCOUNT, threadId: THREAD, at: NOW })
    ensureSupportAuto(ACCOUNT)

    incoming({ messageId: 'manual-pause-first', at: NOW })
    vi.setSystemTime(NOW + 24 * 60 * 60 * SECOND)
    incoming({ messageId: 'manual-pause-later', at: NOW + 24 * 60 * 60 * SECOND })
    expect(executor().pendingDueAt(THREAD)).toBeNull()

    clearHumanMessage(ACCOUNT, THREAD)
    incoming({ messageId: 'manual-pause-resumed', at: NOW + 24 * 60 * 60 * SECOND + SECOND })
    expect(executor().pendingDueAt(THREAD)).toBe(NOW + 24 * 60 * 60 * SECOND + SECOND + 8 * SECOND)
  })

  it('does not schedule while the human-priority pause is active', () => {
    const doc = defaultSupportRulesDocument()
    doc.masterEnabled = true
    doc.rules.A1 = true
    doc.rules.A12 = { enabled: true, pause: 5 }
    saveSupportRules(ACCOUNT, doc)
    markThread(ACCOUNT)
    recordHumanMessage({ accountId: ACCOUNT, threadId: THREAD, at: NOW - SECOND })
    ensureSupportAuto(ACCOUNT)

    incoming({ messageId: 'during-pause', at: NOW })

    expect(executor().pendingDueAt(THREAD)).toBeNull()
    expect(loadAutoRecords(ACCOUNT)[0]).toMatchObject({ reason: 'human_pause', result: 'skipped' })
  })

  it.each(['failed', 'needs_review', 'cancelled'] as const)('does not count a %s intent as an accepted send', async (state) => {
    save(ACCOUNT, { A1: true, A2: 'immediate', masterEnabled: true })
    markThread(ACCOUNT)
    ensureSupportAuto(ACCOUNT)
    vi.spyOn(wechatApi, 'listMessages').mockResolvedValue({ items: [message('msg-1')] } as never)
    vi.spyOn(wechatApi, 'aiChatCompletions').mockResolvedValue(new Response(JSON.stringify({
      choices: [{ message: { content: 'A safe reply' } }],
    }), { headers: { 'content-type': 'application/json' } }))
    vi.spyOn(wechatApi, 'sendText').mockResolvedValue({
      id: `send-${state}`, accountId: ACCOUNT, destination: THREAD, state,
      clientId: null, serverId: null, errorCode: null, createdAt: new Date(NOW).toISOString(),
    })

    incoming({ messageId: 'msg-1', at: NOW })
    wakeSupportAuto()
    await flushPromises()

    expect(window.localStorage.getItem(sentLedgerStorageKey(ACCOUNT))).toBeNull()
    if (state === 'needs_review')
      expect(getSupportSnapshot(ACCOUNT).threads[THREAD].mode).toBe('human')
  })

  it('polls a queued intent to accepted before recording the send', async () => {
    save(ACCOUNT, { A1: true, A2: 'immediate', masterEnabled: true })
    markThread(ACCOUNT)
    ensureSupportAuto(ACCOUNT)
    vi.spyOn(wechatApi, 'listMessages').mockResolvedValue({ items: [message('msg-1')] } as never)
    vi.spyOn(wechatApi, 'aiChatCompletions').mockResolvedValue(new Response(JSON.stringify({
      choices: [{ message: { content: 'A safe reply' } }],
    }), { headers: { 'content-type': 'application/json' } }))
    vi.spyOn(wechatApi, 'sendText').mockResolvedValue({
      id: 'send-queued', accountId: ACCOUNT, destination: THREAD, state: 'queued',
      clientId: null, serverId: null, errorCode: null, createdAt: new Date(NOW).toISOString(),
    })
    vi.spyOn(wechatApi, 'getSend').mockResolvedValue({
      id: 'send-queued', accountId: ACCOUNT, destination: THREAD, state: 'accepted',
      clientId: 'client-1', serverId: 'server-1', errorCode: null, createdAt: new Date(NOW).toISOString(),
    })

    incoming({ messageId: 'msg-1', at: NOW })
    wakeSupportAuto()
    await flushPromises()

    expect(wechatApi.getSend).toHaveBeenCalledWith(ACCOUNT, 'send-queued')
    expect(JSON.parse(window.localStorage.getItem(sentLedgerStorageKey(ACCOUNT)) ?? '{}').threads[THREAD]).toEqual([NOW])
  })

  it('records accepted human sends and cancels the queued reply', () => {
    save(ACCOUNT, { A1: true, masterEnabled: true })
    markThread(ACCOUNT)
    ensureSupportAuto(ACCOUNT)
    incoming({ messageId: 'msg-1', at: NOW })
    expect(executor().pendingDueAt(THREAD)).toBe(NOW + 8 * SECOND)

    noteSupportHumanSend(ACCOUNT, THREAD, NOW + SECOND)

    expect(executor().pendingDueAt(THREAD)).toBeNull()
    expect(lastHumanAt(ACCOUNT, THREAD)).toBe(NOW + SECOND)
    expect(window.localStorage.getItem(humanAtStorageKey(ACCOUNT))).not.toBeNull()
  })
})

describe('stopSupportAuto', () => {
  it('clears deadlines, wake listeners and the rules subscription', () => {
    save(ACCOUNT, { A1: true, masterEnabled: true })
    markThread(ACCOUNT)
    ensureSupportAuto(ACCOUNT)
    const live = executor()
    const wakeSpy = vi.spyOn(live, 'wake')
    const stopSpy = vi.spyOn(live, 'stop')

    incoming({ messageId: 'msg-1', at: NOW })
    expect(live.pendingDueAt(THREAD)).toBe(NOW + 8 * SECOND)

    // Each page-lifecycle wake source reaches the executor while it runs.
    document.dispatchEvent(new Event('visibilitychange'))
    document.dispatchEvent(new Event('resume'))
    window.dispatchEvent(new Event('focus'))
    expect(wakeSpy).toHaveBeenCalledTimes(3)

    stopSupportAuto()
    expect(live.pendingDueAt(THREAD)).toBeNull()
    expect(live.pending()).toEqual([])
    expect(supportAutoLeader()).toBe(false)

    wakeSpy.mockClear()
    stopSpy.mockClear()
    document.dispatchEvent(new Event('visibilitychange'))
    document.dispatchEvent(new Event('resume'))
    window.dispatchEvent(new Event('focus'))
    wakeSupportAuto()
    // Stopped: the listeners are gone and a manual wake is a no-op.
    expect(wakeSpy).not.toHaveBeenCalled()

    // The rules subscription is gone too, so a pause no longer reaches it.
    setMasterEnabled(ACCOUNT, false)
    expect(stopSpy).not.toHaveBeenCalled()
  })
})
