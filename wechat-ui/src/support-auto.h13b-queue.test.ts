/**
 * H-13b: a customer message that arrives inside the A12 human-priority window
 * must still land in the workbench's pending queue while the automation stays
 * silent.
 *
 * Production order (store/engine.ts:347 then :352): `noteSupportIncoming` marks
 * the thread as waiting for a human, then `noteSupportAutoIncoming` decides
 * whether an automatic reply is allowed. The A12 branch in the latter cancels
 * the deadline and records `human_pause`; it never touches the queue, so the
 * queue entry is what makes the skipped message visible to the operator.
 *
 * The assertions below are against the real modules (no stand-in queue): the
 * status comes from `supportStatus`/`pendingCount`, which is exactly what
 * `SupportWorkbench` renders (components/SupportWorkbench.tsx:325-360).
 */
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { ensureSupportAuto, noteSupportAutoIncoming, noteSupportHumanSend, stopSupportAuto, wakeSupportAuto } from './support-auto'
import type { AutoExecutor } from './support-executor'
import { loadAutoRecords } from './support-records'
import {
  getSupportSnapshot,
  noteSupportIncoming,
  pendingCount,
  supportStatus,
  updateSupportThread,
} from './support'
import { defaultSupportRulesDocument, saveSupportRules } from './support-rules'
import { wechatApi } from './api'
import { refreshSupportAiConfig, resetSupportAiConfig } from './support-ai-config'

const captured = vi.hoisted(() => ({
  executors: [] as AutoExecutor[],
}))

vi.mock('./support-executor', async importOriginal => {
  const actual = await importOriginal<typeof import('./support-executor')>()
  return {
    ...actual,
    createAutoExecutor: (options: Parameters<typeof actual.createAutoExecutor>[0]) => {
      const executor = actual.createAutoExecutor(options)
      captured.executors.push(executor)
      return executor
    },
  }
})

const ACCOUNT = 'acct-A'
const THREAD = 'wxid_customer'
const NOW = Date.parse('2026-11-27T10:00:00.000Z')
const SECOND = 1000
const MINUTE = 60 * SECOND

function executor(): AutoExecutor {
  const live = captured.executors.at(-1)
  if (!live)
    throw new Error('support-auto created no executor')
  return live
}

function save(): void {
  const doc = defaultSupportRulesDocument()
  doc.masterEnabled = true
  doc.rules.A1 = true
  doc.rules.A2 = 'silent8'
  doc.rules.A12 = { enabled: true, pause: 5 }
  saveSupportRules(ACCOUNT, doc)
}

function markThread(): void {
  updateSupportThread(ACCOUNT, THREAD, { marked: true })
}

/** The production order of a fresh message: queue first, automation second. */
function messageArrives(at: number, messageId: string): void {
  vi.setSystemTime(at)
  expect(noteSupportIncoming(ACCOUNT, THREAD, messageId)).toBe(true)
  noteSupportAutoIncoming({
    accountId: ACCOUNT,
    threadId: THREAD,
    threadName: 'Customer A',
    messageId,
    at,
  })
}

function message(id: string, at: number) {
  return {
    id,
    accountId: ACCOUNT,
    threadId: THREAD,
    serverId: null,
    senderId: 'wxid_customer',
    type: 1,
    direction: 'incoming',
    body: '您好，请介绍一下服务',
    createdAt: new Date(at).toISOString(),
    version: '1',
  }
}

async function flushPromises(): Promise<void> {
  for (let index = 0; index < 32; index += 1)
    await Promise.resolve()
}

beforeEach(async () => {
  captured.executors.length = 0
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
})

afterEach(() => {
  stopSupportAuto()
  resetSupportAiConfig()
  vi.restoreAllMocks()
  vi.useRealTimers()
  window.localStorage.clear()
})

describe('H-13b: messages inside the A12 window enter the pending queue', () => {
  it('three messages during the window are queued, recorded as human_pause and never scheduled', () => {
    save()
    markThread()
    ensureSupportAuto(ACCOUNT)
    const send = vi.spyOn(wechatApi, 'sendText')
    const generate = vi.spyOn(wechatApi, 'aiChatCompletions')

    noteSupportHumanSend(ACCOUNT, THREAD, NOW)

    const arrivals = [NOW + 1 * SECOND, NOW + 2 * SECOND, NOW + 3 * SECOND]
    for (const [index, at] of arrivals.entries()) {
      const messageId = `during-pause-${index}`
      messageArrives(at, messageId)

      const record = getSupportSnapshot(ACCOUNT).threads[THREAD]
      // The landing point that exists today: support.ts:480-484 sets pendingSince,
      // and supportStatus/pendingCount are the queue's own derivation.
      expect(record.pendingSince).toBe(at)
      expect(supportStatus(record)).toBe('pending')
      expect(pendingCount(getSupportSnapshot(ACCOUNT))).toBe(1)
      expect(executor().pendingDueAt(THREAD)).toBeNull()
    }

    expect(send).not.toHaveBeenCalled()
    expect(generate).not.toHaveBeenCalled()
    expect(loadAutoRecords(ACCOUNT).filter(record => record.reason === 'human_pause')).toHaveLength(arrivals.length)
  })

  it('after the window a new message is queued, answered once, and the queue entry clears', async () => {
    save()
    markThread()
    ensureSupportAuto(ACCOUNT)
    vi.spyOn(wechatApi, 'listMessages').mockResolvedValue({ items: [message('msg-1', NOW)] } as never)
    vi.spyOn(wechatApi, 'aiChatCompletions').mockResolvedValue(new Response(JSON.stringify({
      choices: [{ message: { content: 'A safe reply' } }],
    }), { headers: { 'content-type': 'application/json' } }))
    const send = vi.spyOn(wechatApi, 'sendText').mockResolvedValue({
      id: 'send-1', accountId: ACCOUNT, destination: THREAD, state: 'accepted',
      clientId: 'client-1', serverId: 'server-1', errorCode: null,
      createdAt: new Date(NOW).toISOString(),
    })

    noteSupportHumanSend(ACCOUNT, THREAD, NOW)

    // One second before the window closes the message only queues.
    const justBefore = NOW + 5 * MINUTE - SECOND
    messageArrives(justBefore, 'just-before')
    expect(supportStatus(getSupportSnapshot(ACCOUNT).threads[THREAD])).toBe('pending')
    expect(executor().pendingDueAt(THREAD)).toBeNull()
    expect(send).not.toHaveBeenCalled()

    // At the boundary the pause is over: queued again, then the real send clears it.
    const after = NOW + 5 * MINUTE
    messageArrives(after, 'after-pause')
    expect(executor().pendingDueAt(THREAD)).toBe(after + 8 * SECOND)

    vi.setSystemTime(after + 8 * SECOND)
    wakeSupportAuto()
    await flushPromises()

    expect(send).toHaveBeenCalledTimes(1)
    const record = getSupportSnapshot(ACCOUNT).threads[THREAD]
    expect(record.pendingSince).toBeNull()
    expect(supportStatus(record)).toBe('ai')
    expect(pendingCount(getSupportSnapshot(ACCOUNT))).toBe(0)
  })
})
