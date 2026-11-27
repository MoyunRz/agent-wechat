/**
 * C3.8-T 验收口径（2026-11-27 裁定）：C3.8 十步顺序的自动化验收采用「跨模块
 * gate 调用序列探针」：测试侧 `vi.mock('./support-risk'|'./support-rules'|
 * './support-ai-config'|'./support-records')`，包裹原实现（callThrough，禁止
 * 替换返回值）并记录调用次序，结合 `./api` mock 的调用计数与
 * `appendActionRecord` 的 `reason` 序列断言顺序与短路点。禁止以导出 step 数组、
 * 顺序回调或任何使 fail-closed 判定顺序在运行时可变的形态作为测试注入点；
 * `runDue` 维持模块私有。探针确实无法覆盖的步骤，逐步记为「代码走查验收」。
 *
 * 覆盖 S-1～S-4：
 * - S-1 前四步（master → aiConfigured → humanPause → keyword）都在取上下文与发送之前；
 * - S-2 任一前置命中即 `listMessages`/`aiChatCompletions`/`sendText` 零调用；
 * - S-3 quiet 先于 work-hours，二者先于 frequency（第 7 步）；
 * - S-4 短路归因由 `appendActionRecord` 的 `reason` 序列锁定。
 *
 * 探针只包一层 callThrough：每个被包裹的函数都会先记录事件名，再调用真实实现，
 * 返回值原样透传。因此任何一条断言都不会因为「探针替换了返回值」而假绿。
 */

import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { AutoExecutor } from './support-executor'

const probe = vi.hoisted(() => ({
  /** Cross-module gate call sequence for one due run. */
  seq: [] as string[],
  /** Every `appendActionRecord` reason, in write order. */
  reasons: [] as string[],
  /** Live executors created for the automation instance, for cancel-order probes. */
  executors: [] as AutoExecutor[],
}))

vi.mock('./support-risk', async importOriginal => {
  const actual = await importOriginal<typeof import('./support-risk')>()
  return {
    ...actual,
    isAutoReplyDue: (...args: Parameters<typeof actual.isAutoReplyDue>) => {
      probe.seq.push('due')
      return actual.isAutoReplyDue(...args)
    },
    isHumanPauseActive: (...args: Parameters<typeof actual.isHumanPauseActive>) => {
      probe.seq.push('humanPause')
      return actual.isHumanPauseActive(...args)
    },
    hitHumanKeyword: (...args: Parameters<typeof actual.hitHumanKeyword>) => {
      probe.seq.push('keyword')
      return actual.hitHumanKeyword(...args)
    },
    isQuietHours: (...args: Parameters<typeof actual.isQuietHours>) => {
      probe.seq.push('quiet')
      return actual.isQuietHours(...args)
    },
    allowsAutoSendByWorkHours: (...args: Parameters<typeof actual.allowsAutoSendByWorkHours>) => {
      probe.seq.push('workHours')
      return actual.allowsAutoSendByWorkHours(...args)
    },
    checkFrequency: (...args: Parameters<typeof actual.checkFrequency>) => {
      probe.seq.push('frequency')
      return actual.checkFrequency(...args)
    },
    checkAutoReplyOutput: (...args: Parameters<typeof actual.checkAutoReplyOutput>) => {
      probe.seq.push('checkOutput')
      return actual.checkAutoReplyOutput(...args)
    },
  }
})

vi.mock('./support-ai-config', async importOriginal => {
  const actual = await importOriginal<typeof import('./support-ai-config')>()
  return {
    ...actual,
    supportAiConfigured: (...args: Parameters<typeof actual.supportAiConfigured>) => {
      probe.seq.push('aiConfigured')
      return actual.supportAiConfigured(...args)
    },
  }
})

vi.mock('./support-rules', async importOriginal => {
  const actual = await importOriginal<typeof import('./support-rules')>()
  return {
    ...actual,
    getSupportRulesSnapshot: (...args: Parameters<typeof actual.getSupportRulesSnapshot>) => {
      probe.seq.push('rules')
      return actual.getSupportRulesSnapshot(...args)
    },
  }
})

vi.mock('./support-sent-ledger', async importOriginal => {
  const actual = await importOriginal<typeof import('./support-sent-ledger')>()
  return {
    ...actual,
    sentScopes: (...args: Parameters<typeof actual.sentScopes>) => {
      probe.seq.push('sentScopes')
      return actual.sentScopes(...args)
    },
  }
})

vi.mock('./support', async importOriginal => {
  const actual = await importOriginal<typeof import('./support')>()
  return {
    ...actual,
    getSupportSnapshot: (...args: Parameters<typeof actual.getSupportSnapshot>) => {
      probe.seq.push('context')
      return actual.getSupportSnapshot(...args)
    },
  }
})

vi.mock('./support-records', async importOriginal => {
  const actual = await importOriginal<typeof import('./support-records')>()
  return {
    ...actual,
    appendActionRecord: (input: Parameters<typeof actual.appendActionRecord>[0]) => {
      probe.seq.push(`record:${input.record.reason}`)
      probe.reasons.push(input.record.reason)
      return actual.appendActionRecord(input)
    },
  }
})

vi.mock('./support-human-at', async importOriginal => {
  const actual = await importOriginal<typeof import('./support-human-at')>()
  return {
    ...actual,
    recordHumanMessage: (...args: Parameters<typeof actual.recordHumanMessage>) => {
      probe.seq.push('humanAt')
      return actual.recordHumanMessage(...args)
    },
  }
})

/**
 * H-13 keeps the real executor and only captures the instance, so the `cancel`
 * spy below observes the production object that `noteSupportHumanSend` uses.
 */
vi.mock('./support-executor', async importOriginal => {
  const actual = await importOriginal<typeof import('./support-executor')>()
  return {
    ...actual,
    createAutoExecutor: (options: Parameters<typeof actual.createAutoExecutor>[0]) => {
      const executor = actual.createAutoExecutor(options)
      probe.executors.push(executor)
      return executor
    },
  }
})

import { ensureSupportAuto, noteSupportAutoIncoming, noteSupportHumanSend, stopSupportAuto, wakeSupportAuto } from './support-auto'
import { loadAutoRecords } from './support-records'
import { lastHumanAt, recordHumanMessage } from './support-human-at'
import { recordSend } from './support-sent-ledger'
import {
  defaultSupportRulesDocument,
  saveSupportRules,
  type SupportRulesDocument,
} from './support-rules'
import { updateSupportThread } from './support'
import { wechatApi } from './api'
import { refreshSupportAiConfig, resetSupportAiConfig } from './support-ai-config'

const ACCOUNT = 'acct-A'
const THREAD = 'wxid_customer'
/** 2026-11-27T10:00:00Z == 18:00 local (Asia/Singapore), inside the work-hours windows below. */
const NOW = Date.parse('2026-11-27T10:00:00.000Z')
const SECOND = 1000
const SILENT_8 = 8 * SECOND

type RulesPatch = (doc: SupportRulesDocument) => void

/** Saves a master-on document with A1 on, then applies per-test gate windows. */
function save(accountId: string, patch: RulesPatch = () => {}): void {
  const doc = defaultSupportRulesDocument()
  doc.masterEnabled = true
  doc.rules.A1 = true
  patch(doc)
  saveSupportRules(accountId, doc)
}

function markThread(accountId: string, threadId = THREAD): void {
  updateSupportThread(accountId, threadId, { marked: true })
}

function incoming(patch: Partial<{ messageId: string, at: number, text: string, accountName: string }> = {}): void {
  noteSupportAutoIncoming({
    accountId: ACCOUNT,
    threadId: THREAD,
    threadName: 'Customer A',
    messageId: 'msg-1',
    at: NOW,
    ...patch,
  })
}

async function flushPromises(): Promise<void> {
  for (let index = 0; index < 32; index += 1)
    await Promise.resolve()
}

/** Runs the silence-8 deadline that `incoming` just scheduled, with a clean probe. */
async function runDueNow(at = NOW + SILENT_8): Promise<void> {
  probe.seq.length = 0
  probe.reasons.length = 0
  vi.setSystemTime(at)
  wakeSupportAuto()
  await flushPromises()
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

function acceptedSend() {
  return {
    id: 'send-1',
    accountId: ACCOUNT,
    destination: THREAD,
    state: 'accepted',
    clientId: 'client-1',
    serverId: 'server-1',
    errorCode: null,
    createdAt: new Date(NOW).toISOString(),
  }
}

function modelReply(text = 'model response') {
  return new Response(JSON.stringify({ choices: [{ message: { content: text } }] }), {
    headers: { 'content-type': 'application/json' },
  })
}

/** First-occurrence positions, failing the test when an expected event never fired. */
function positions(...names: string[]): number[] {
  return names.map((name) => {
    const index = probe.seq.indexOf(name)
    expect(index, `probe event "${name}" was never recorded; seq=${probe.seq.join(' > ')}`).toBeGreaterThanOrEqual(0)
    return index
  })
}

/** Asserts the named events fired exactly in this relative order. */
function expectOrder(...names: string[]): void {
  const at = positions(...names)
  for (let index = 1; index < at.length; index += 1)
    expect(at[index], `${names[index - 1]} must precede ${names[index]}; seq=${probe.seq.join(' > ')}`).toBeGreaterThan(at[index - 1])
}

function expectNoDownstream(): void {
  expect(wechatApi.listMessages).not.toHaveBeenCalled()
  expect(wechatApi.aiChatCompletions).not.toHaveBeenCalled()
  expect(wechatApi.sendText).not.toHaveBeenCalled()
}

function spyDownstream(history: unknown[] = [message('msg-1')]): void {
  vi.spyOn(wechatApi, 'listMessages').mockImplementation(async () => {
    probe.seq.push('listMessages')
    return { items: history } as never
  })
  vi.spyOn(wechatApi, 'aiChatCompletions').mockImplementation(async () => {
    probe.seq.push('ai')
    return modelReply()
  })
  vi.spyOn(wechatApi, 'sendText').mockImplementation(async () => {
    probe.seq.push('sendText')
    return acceptedSend() as never
  })
}

beforeEach(async () => {
  probe.seq.length = 0
  probe.reasons.length = 0
  probe.executors.length = 0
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

describe('S-1: the first four gates run before context, generation and send', () => {
  it('orders master -> aiConfigured -> humanPause -> keyword before listMessages and sendText', async () => {
    save(ACCOUNT)
    markThread(ACCOUNT)
    ensureSupportAuto(ACCOUNT)
    spyDownstream()

    // The cached SSE body is present so the step-4 early keyword gate is probed
    // before the history fetch, exactly as in production.
    incoming({ messageId: 'msg-1', text: '你好' })
    await runDueNow()

    expectOrder(
      'due',
      'rules',
      'context',
      'aiConfigured',
      'humanPause',
      'keyword',
      'listMessages',
      'quiet',
      'workHours',
      'sentScopes',
      'frequency',
      'ai',
      'checkOutput',
      'sendText',
    )
    expect(wechatApi.sendText).toHaveBeenCalledTimes(1)
    expect(loadAutoRecords(ACCOUNT)[0]).toMatchObject({ action: 'auto_send', result: 'success', reason: 'sent' })
  })

  it('step 1 drops the deadline silently when the thread is no longer in AI mode', async () => {
    save(ACCOUNT)
    markThread(ACCOUNT)
    ensureSupportAuto(ACCOUNT)
    spyDownstream()

    incoming({ messageId: 'msg-1' })
    // The customer was handed to a person after the deadline was queued; no
    // rule document changed, so no subscription cancels the pending deadline
    // and runDue itself has to reject it.
    updateSupportThread(ACCOUNT, THREAD, { mode: 'human' })
    await runDueNow()

    expectNoDownstream()
    // The due run opened with the rules snapshot and the thread record, then
    // returned at step 1: no later gate, no context fetch, no record.
    expect(probe.seq.slice(0, 3)).toEqual(['due', 'rules', 'context'])
    expect(probe.seq).not.toContain('humanPause')
    expect(probe.seq).not.toContain('keyword')
    expect(probe.seq).not.toContain('quiet')
    expect(probe.reasons).toEqual([])
    expect(loadAutoRecords(ACCOUNT)).toEqual([])
  })

  it('a master-off delivery never schedules a run that could reach the context', async () => {
    save(ACCOUNT, (doc) => { doc.masterEnabled = false })
    markThread(ACCOUNT)
    ensureSupportAuto(ACCOUNT)
    spyDownstream()

    probe.seq.length = 0
    probe.reasons.length = 0
    incoming({ messageId: 'msg-off' })
    await vi.advanceTimersByTimeAsync(60_000)
    await flushPromises()

    expectNoDownstream()
    // The scheduling predicate mirrors step 1 and short-circuits before any
    // gate, so no deadline exists to reach the context; the only trail is the
    // documented pause-skip record.
    expect(probe.seq).not.toContain('due')
    expect(probe.seq).not.toContain('listMessages')
    expect(probe.seq).not.toContain('ai')
    expect(probe.seq).not.toContain('humanPause')
    expect(probe.seq).not.toContain('keyword')
    const records = loadAutoRecords(ACCOUNT)
    expect(records.every(record => record.action === 'pause_skip' && record.reason === 'master_paused')).toBe(true)
  })

  it('step 2 keeps the message for AI without touching history when the gate closes', async () => {
    save(ACCOUNT)
    markThread(ACCOUNT)
    ensureSupportAuto(ACCOUNT)
    spyDownstream()

    incoming({ messageId: 'scheduled' })
    await flushPromises()
    vi.mocked(wechatApi.getAiConfig).mockResolvedValue({
      baseUrl: '', models: [], model: '', reasoning: '', keyConfigured: false, updatedAt: null,
    })
    await refreshSupportAiConfig(ACCOUNT)
    await runDueNow()

    expectNoDownstream()
    expectOrder('due', 'rules', 'context', 'aiConfigured')
    expect(probe.seq).not.toContain('humanPause')
    expect(probe.seq).not.toContain('keyword')
    expect(loadAutoRecords(ACCOUNT)[0]).toMatchObject({ reason: 'ai_not_configured', result: 'skipped' })
  })

  it('step 3 human pause stops before the keyword gate and before history', async () => {
    save(ACCOUNT)
    markThread(ACCOUNT)
    ensureSupportAuto(ACCOUNT)
    spyDownstream()

    incoming({ messageId: 'scheduled-before-human' })
    recordHumanMessage({ accountId: ACCOUNT, threadId: THREAD, at: NOW + SECOND })
    await runDueNow()

    expectNoDownstream()
    expectOrder('due', 'rules', 'context', 'aiConfigured', 'humanPause')
    expect(probe.seq).not.toContain('keyword')
    expect(loadAutoRecords(ACCOUNT)[0]).toMatchObject({ reason: 'human_pause', result: 'skipped' })
  })
})

describe('S-2: any precondition hit leaves listMessages / aiChatCompletions / sendText untouched', () => {
  it('a cached-body keyword hit hands off with zero calls', async () => {
    save(ACCOUNT)
    markThread(ACCOUNT)
    ensureSupportAuto(ACCOUNT)
    spyDownstream()

    incoming({ messageId: 'cached-keyword', text: '我要转人工' })
    await runDueNow()

    expectNoDownstream()
    expectOrder('due', 'rules', 'context', 'aiConfigured', 'humanPause', 'keyword', 'record:human_keyword')
    expect(loadAutoRecords(ACCOUNT)[0]).toMatchObject({ reason: 'human_keyword', result: 'skipped' })
  })

  it('the authoritative history keyword hands off before generation', async () => {
    save(ACCOUNT)
    markThread(ACCOUNT)
    ensureSupportAuto(ACCOUNT)
    spyDownstream([message('msg-1', { body: '我要人工客服' })])

    incoming({ messageId: 'msg-1' })
    await runDueNow()

    expect(wechatApi.listMessages).toHaveBeenCalledTimes(1)
    expect(wechatApi.aiChatCompletions).not.toHaveBeenCalled()
    expect(wechatApi.sendText).not.toHaveBeenCalled()
    expect(loadAutoRecords(ACCOUNT)[0]).toMatchObject({ reason: 'human_keyword', result: 'skipped' })
  })
})

describe('S-3/S-4: quiet -> work-hours -> frequency ordering and reason attribution', () => {
  it('quiet hours wins over a work-hours window that would itself allow the send', async () => {
    save(ACCOUNT, (doc) => {
      doc.rules.A9 = { enabled: true, start: '17:00', end: '19:00' }
      doc.rules.A8 = { enabled: true, start: '09:00', end: '23:00' }
    })
    markThread(ACCOUNT)
    ensureSupportAuto(ACCOUNT)
    spyDownstream()

    incoming({ messageId: 'msg-1' })
    await runDueNow()

    expect(wechatApi.listMessages).toHaveBeenCalledTimes(1)
    expect(wechatApi.aiChatCompletions).not.toHaveBeenCalled()
    expect(wechatApi.sendText).not.toHaveBeenCalled()
    // Quiet returned first, so the work-hours gate was never consulted. Were
    // the two swapped, this window would pass and the reason would change.
    expect(probe.seq).not.toContain('workHours')
    expect(probe.seq).not.toContain('sentScopes')
    expect(probe.seq).not.toContain('frequency')
    expect(probe.reasons).toEqual(['quiet_hours'])
    expect(loadAutoRecords(ACCOUNT)[0]).toMatchObject({ reason: 'quiet_hours', result: 'skipped' })
  })

  it('the same 09:00-23:00 window allows the send once quiet hours are off', async () => {
    save(ACCOUNT, (doc) => {
      doc.rules.A9 = { enabled: false, start: '22:00', end: '08:00' }
      doc.rules.A8 = { enabled: true, start: '09:00', end: '23:00' }
    })
    markThread(ACCOUNT)
    ensureSupportAuto(ACCOUNT)
    spyDownstream()

    incoming({ messageId: 'msg-1' })
    await runDueNow()

    expectOrder('quiet', 'workHours', 'sentScopes', 'frequency', 'checkOutput', 'sendText')
    expect(loadAutoRecords(ACCOUNT)[0]).toMatchObject({ reason: 'sent', result: 'success' })
  })

  it('an outside-work-hours hit returns before the frequency ledger is read', async () => {
    save(ACCOUNT, (doc) => {
      doc.rules.A9 = { enabled: false, start: '22:00', end: '08:00' }
      doc.rules.A8 = { enabled: true, start: '09:00', end: '10:00' }
    })
    markThread(ACCOUNT)
    ensureSupportAuto(ACCOUNT)
    spyDownstream()

    incoming({ messageId: 'msg-1' })
    await runDueNow()

    expect(wechatApi.aiChatCompletions).not.toHaveBeenCalled()
    expect(wechatApi.sendText).not.toHaveBeenCalled()
    expectOrder('quiet', 'workHours', 'record:outside_work_hours')
    expect(probe.seq).not.toContain('sentScopes')
    expect(probe.seq).not.toContain('frequency')
    expect(probe.reasons).toEqual(['outside_work_hours'])
  })

  it('frequency is checked after quiet and work hours, and blocks before generation', async () => {
    save(ACCOUNT, (doc) => {
      doc.rules.A9 = { enabled: false, start: '22:00', end: '08:00' }
      doc.rules.A8 = { enabled: false, start: '09:00', end: '18:00' }
    })
    markThread(ACCOUNT)
    ensureSupportAuto(ACCOUNT)
    spyDownstream()
    for (let index = 0; index < 10; index += 1)
      recordSend({ accountId: ACCOUNT, threadId: THREAD, customerWxid: THREAD, at: NOW - (index + 1) * SECOND })

    incoming({ messageId: 'msg-1' })
    await runDueNow()

    expect(wechatApi.aiChatCompletions).not.toHaveBeenCalled()
    expect(wechatApi.sendText).not.toHaveBeenCalled()
    expectOrder('quiet', 'workHours', 'sentScopes', 'frequency', 'record:over_frequency')
    expect(probe.reasons).toEqual(['over_frequency'])
    expect(loadAutoRecords(ACCOUNT)[0]).toMatchObject({ reason: 'over_frequency', result: 'skipped' })
  })
})

describe('H-13: a human send records the timestamp before cancelling the queued reply', () => {
  it('writes lastHumanAt first, then cancels the pending deadline', () => {
    save(ACCOUNT, (doc) => {
      doc.rules.A12 = { enabled: true, pause: 5 }
    })
    markThread(ACCOUNT)
    ensureSupportAuto(ACCOUNT)

    incoming({ messageId: 'scheduled-before-human' })
    const live = probe.executors.at(-1)
    expect(live, 'support-auto created no executor').toBeTruthy()
    if (!live)
      return
    expect(live.pendingDueAt(THREAD)).toBe(NOW + SILENT_8)

    const realCancel = live.cancel.bind(live)
    vi.spyOn(live, 'cancel').mockImplementation((threadId: string) => {
      probe.seq.push('cancel')
      return realCancel(threadId)
    })

    // Clear the setup sequence so only the human-send path is under test.
    probe.seq.length = 0
    noteSupportHumanSend(ACCOUNT, THREAD, NOW + SECOND)

    // C3.6 scenario 4: the timestamp is durable before the queued reply is dropped,
    // so a wake between the two writes can only skip (human pause), never send.
    expectOrder('humanAt', 'cancel')
    expect(live.pendingDueAt(THREAD)).toBeNull()
    expect(lastHumanAt(ACCOUNT, THREAD)).toBe(NOW + SECOND)
  })

  it('an older stamp cannot move the pause backwards, and the pair still runs in order', () => {
    save(ACCOUNT, (doc) => {
      doc.rules.A12 = { enabled: true, pause: 5 }
    })
    markThread(ACCOUNT)
    ensureSupportAuto(ACCOUNT)

    noteSupportHumanSend(ACCOUNT, THREAD, NOW + 5 * SECOND)
    incoming({ messageId: 'after-first-human' })
    const live = probe.executors.at(-1)
    if (!live)
      throw new Error('support-auto created no executor')
    const realCancel = live.cancel.bind(live)
    let cancels = 0
    vi.spyOn(live, 'cancel').mockImplementation((threadId: string) => {
      cancels += 1
      probe.seq.push('cancel')
      return realCancel(threadId)
    })

    probe.seq.length = 0
    noteSupportHumanSend(ACCOUNT, THREAD, NOW + SECOND)

    // The older stamp is rejected by recordHumanMessage, and cancel still runs on
    // the live instance; the newest timestamp is what the pause reads.
    expectOrder('humanAt', 'cancel')
    expect(lastHumanAt(ACCOUNT, THREAD)).toBe(NOW + 5 * SECOND)
    expect(cancels).toBe(1)
  })
})
