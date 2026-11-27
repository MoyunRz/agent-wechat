/**
 * C9.4-2 (架构师 v1.4): a direct-chat automatic send must never spend the
 * group bucket.
 *
 * `recordSend` writes the group/C9 arrays only when it is given a `groupId`, and
 * `support-auto` calls it with `{ accountId, threadId, customerWxid, at }` only —
 * this file pins that call shape so "仅群发计入群桶" cannot silently regress.
 *
 * The ledger module is wrapped with a callThrough mock: every argument is
 * captured, then the real `recordSend` runs unchanged, so the assertions cover
 * both the call shape and the document it actually wrote. The same callThrough
 * pattern (and the real write) is used by `support-auto.order.test.ts`, but that
 * file is owned by another in-flight slice, so this is a separate file.
 */

import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import {
  ensureSupportAuto,
  noteSupportAutoIncoming,
  stopSupportAuto,
  wakeSupportAuto,
} from './support-auto'
import { loadAutoRecords } from './support-records'
import { loadSentLedger } from './support-sent-ledger'
import { defaultSupportRulesDocument, saveSupportRules } from './support-rules'
import { updateSupportThread } from './support'
import { wechatApi } from './api'
import { refreshSupportAiConfig, resetSupportAiConfig } from './support-ai-config'

const captured = vi.hoisted(() => ({
  sends: [] as unknown[],
}))

vi.mock('./support-sent-ledger', async importOriginal => {
  const actual = await importOriginal<typeof import('./support-sent-ledger')>()
  return {
    ...actual,
    recordSend: (...args: Parameters<typeof actual.recordSend>) => {
      captured.sends.push(args[0])
      return actual.recordSend(...args)
    },
  }
})

const ACCOUNT = 'acct-direct-send'
const THREAD = 'wxid_direct_customer'
const NOW = Date.parse('2026-11-27T10:00:00.000Z')

type RecordSendInput = {
  accountId: string
  threadId: string
  customerWxid?: string | null
  groupId?: string | null
  at?: number
}

async function flushPromises(): Promise<void> {
  for (let index = 0; index < 32; index += 1)
    await Promise.resolve()
}

beforeEach(async () => {
  captured.sends = []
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

describe('C9.4-2: a direct-chat auto send stays out of the group buckets', () => {
  it('passes no groupId to recordSend and writes only the direct buckets', async () => {
    const doc = defaultSupportRulesDocument()
    doc.masterEnabled = true
    doc.rules.A1 = true
    doc.rules.A2 = 'immediate'
    saveSupportRules(ACCOUNT, doc)
    updateSupportThread(ACCOUNT, THREAD, { marked: true, mode: 'ai' })
    ensureSupportAuto(ACCOUNT)
    vi.spyOn(wechatApi, 'listMessages').mockResolvedValue({
      items: [{
        id: 'msg-1',
        accountId: ACCOUNT,
        threadId: THREAD,
        serverId: null,
        senderId: THREAD,
        type: 1,
        direction: 'incoming',
        body: '请问你们的套餐有哪些',
        createdAt: new Date(NOW).toISOString(),
        version: '1',
      }],
    } as never)
    vi.spyOn(wechatApi, 'aiChatCompletions').mockResolvedValue(new Response(JSON.stringify({
      choices: [{ message: { content: 'A safe reply' } }],
    }), { headers: { 'content-type': 'application/json' } }))
    vi.spyOn(wechatApi, 'sendText').mockResolvedValue({
      id: 'send-1', accountId: ACCOUNT, destination: THREAD, state: 'accepted',
      clientId: 'client-1', serverId: 'server-1', errorCode: null,
      createdAt: new Date(NOW).toISOString(),
    } as never)

    noteSupportAutoIncoming({
      accountId: ACCOUNT,
      threadId: THREAD,
      threadName: 'Direct Customer',
      messageId: 'msg-1',
      at: NOW,
    })
    wakeSupportAuto()
    await flushPromises()

    expect(wechatApi.sendText).toHaveBeenCalledTimes(1)
    expect(captured.sends).toHaveLength(1)
    const last = captured.sends.at(-1) as RecordSendInput
    expect(Object.keys(last)).not.toContain('groupId')
    expect(last).toEqual({
      accountId: ACCOUNT,
      threadId: THREAD,
      customerWxid: THREAD,
      at: NOW,
    })

    const ledger = loadSentLedger(ACCOUNT, NOW)
    expect(ledger.threads[THREAD]).toEqual([NOW])
    expect(ledger.customers[THREAD]).toEqual([NOW])
    expect(ledger.groups).toEqual({})
    expect(ledger.accountGroups).toEqual([])
    expect(loadAutoRecords(ACCOUNT)[0]).toMatchObject({ action: 'auto_send', result: 'success', reason: 'sent' })
  })
})
