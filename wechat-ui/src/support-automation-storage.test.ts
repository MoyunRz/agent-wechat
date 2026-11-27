import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { wechatApi } from './api'
import {
  refreshSupportAiConfig,
  resetSupportAiConfig,
  supportAiConfigured,
  supportAiGate,
} from './support-ai-config'
import {
  clearHumanMessage,
  humanAtStorageKey,
  lastHumanAt,
  recordHumanMessage,
} from './support-human-at'
import {
  SENT_BUCKET_LIMIT,
  SENT_DOCUMENT_LIMIT,
  clearSentLedger,
  loadSentLedger,
  recordSend,
  sentLedgerStorageKey,
  sentScopes,
} from './support-sent-ledger'
import { checkFrequency } from './support-risk'

const ACCOUNT = 'storage-test-account'
const NOW = Date.parse('2026-11-27T10:00:00.000Z')
const DAY = 24 * 60 * 60 * 1000

beforeEach(() => {
  vi.useFakeTimers()
  vi.setSystemTime(NOW)
  window.localStorage.clear()
  resetSupportAiConfig()
})

afterEach(() => {
  resetSupportAiConfig()
  vi.restoreAllMocks()
  vi.useRealTimers()
  window.localStorage.clear()
})

describe('automatic send ledger', () => {
  it('records one accepted time in every matching scope', () => {
    recordSend({ accountId: ACCOUNT, threadId: 'thread-a', customerWxid: 'customer-a', groupId: 'group-a' })

    expect(sentScopes(ACCOUNT, { threadId: 'thread-a', customerWxid: 'customer-a', groupId: 'group-a' })).toEqual({
      threadSentAt: [NOW],
      customerSentAt: [NOW],
      groupSentAt: [NOW],
      accountSentAt: [NOW],
    })
  })

  it('drops a stamp exactly at the 24-hour boundary and ignores future stamps', () => {
    recordSend({ accountId: ACCOUNT, threadId: 'thread-a', at: NOW - DAY })
    recordSend({ accountId: ACCOUNT, threadId: 'thread-a', at: NOW + 1_000 })

    expect(sentScopes(ACCOUNT, { threadId: 'thread-a' }, NOW).threadSentAt).toEqual([NOW + 1_000])
  })

  it('repairs damaged JSON on the next write and keeps the newest per-bucket entries', () => {
    window.localStorage.setItem(sentLedgerStorageKey(ACCOUNT), '{broken')
    expect(loadSentLedger(ACCOUNT)).toEqual({ version: 1, threads: {}, customers: {}, groups: {}, account: [] })
    recordSend({ accountId: ACCOUNT, threadId: 'thread-a' })
    expect(loadSentLedger(ACCOUNT).threads['thread-a']).toEqual([NOW])

    clearSentLedger(ACCOUNT)
    for (let index = 0; index <= SENT_BUCKET_LIMIT; index += 1)
      recordSend({ accountId: ACCOUNT, threadId: 'thread-a', at: NOW + index })
    const ledger = loadSentLedger(ACCOUNT, NOW + SENT_BUCKET_LIMIT)
    expect(ledger.threads['thread-a']).toHaveLength(SENT_BUCKET_LIMIT)
    expect(ledger.threads['thread-a'][0]).toBe(NOW + 1)
    let entries = ledger.account.length
    for (const values of Object.values(ledger.threads))
      entries += values.length
    for (const values of Object.values(ledger.customers))
      entries += values.length
    for (const values of Object.values(ledger.groups))
      entries += values.length
    expect(entries).toBeLessThanOrEqual(SENT_DOCUMENT_LIMIT)
  })

  it('caps the whole document at 5000 stamps and evicts the oldest entries', () => {
    const threads: Record<string, number[]> = {}
    const customers: Record<string, number[]> = {}
    const groups: Record<string, number[]> = {}
    const account: number[] = []
    for (let index = 0; index < 1_800; index += 1) {
      const at = NOW - 5_000 + index
      threads[`old-thread-${index}`] = [at]
      customers[`old-customer-${index}`] = [at]
      groups[`old-group-${index}`] = [at]
      account.push(at)
    }
    window.localStorage.setItem(sentLedgerStorageKey(ACCOUNT), JSON.stringify({
      version: 1, threads, customers, groups, account,
    }))

    recordSend({ accountId: ACCOUNT, threadId: 'new-thread', customerWxid: 'new-customer', groupId: 'new-group', at: NOW })

    const ledger = loadSentLedger(ACCOUNT)
    const total = ledger.account.length
      + Object.values(ledger.threads).reduce((sum, stamps) => sum + stamps.length, 0)
      + Object.values(ledger.customers).reduce((sum, stamps) => sum + stamps.length, 0)
      + Object.values(ledger.groups).reduce((sum, stamps) => sum + stamps.length, 0)
    expect(total).toBeLessThanOrEqual(SENT_DOCUMENT_LIMIT)
    expect(ledger.threads['old-thread-0']).toBeUndefined()
    expect(ledger.customers['old-customer-0']).toBeUndefined()
    expect(ledger.threads['new-thread']).toEqual([NOW])
    expect(ledger.customers['new-customer']).toEqual([NOW])
    expect(ledger.groups['new-group']).toEqual([NOW])
    expect(ledger.account.at(-1)).toBe(NOW)
  })

  it('fails open on unreadable storage and swallows write failures', () => {
    vi.spyOn(Storage.prototype, 'getItem').mockImplementation(function (this: Storage) {
      throw new DOMException('Storage access blocked', 'SecurityError')
    })
    const scopes = sentScopes(ACCOUNT, { threadId: 'thread-a', customerWxid: 'customer-a' })
    expect(scopes).toEqual({ threadSentAt: [], customerSentAt: [], groupSentAt: [], accountSentAt: [] })
    expect(checkFrequency({
      now: NOW,
      limits: { perThreadHour: 1, perCustomerDay: 1, perGroupHour: 1, accountGroupHour: 1 },
      threadSentAt: scopes.threadSentAt,
      customerSentAt: scopes.customerSentAt,
      groupSentAt: scopes.groupSentAt,
      accountGroupSentAt: scopes.accountSentAt,
    })).toEqual({ allowed: true })

    vi.restoreAllMocks()
    vi.spyOn(Storage.prototype, 'setItem').mockImplementation(function (this: Storage) {
      throw new DOMException('Storage quota exceeded', 'QuotaExceededError')
    })
    expect(() => recordSend({ accountId: ACCOUNT, threadId: 'thread-a' })).not.toThrow()
  })

  it('keeps each append ordered when the system clock moves backwards', () => {
    recordSend({ accountId: ACCOUNT, threadId: 'thread-a', at: NOW + 2 })
    recordSend({ accountId: ACCOUNT, threadId: 'thread-a', at: NOW + 1 })

    expect(loadSentLedger(ACCOUNT).threads['thread-a']).toEqual([NOW + 1, NOW + 2])
  })
})

describe('human message timestamps', () => {
  it('keeps the newest human message and clears only the selected thread', () => {
    expect(recordHumanMessage({ accountId: ACCOUNT, threadId: 'thread-a', at: NOW + 2 })).toBe(true)
    expect(recordHumanMessage({ accountId: ACCOUNT, threadId: 'thread-a', at: NOW + 1 })).toBe(false)
    recordHumanMessage({ accountId: ACCOUNT, threadId: 'thread-b', at: NOW + 3 })
    expect(lastHumanAt(ACCOUNT, 'thread-a')).toBe(NOW + 2)
    expect(clearHumanMessage(ACCOUNT, 'thread-a')).toBe(true)
    expect(lastHumanAt(ACCOUNT, 'thread-a')).toBeNull()
    expect(lastHumanAt(ACCOUNT, 'thread-b')).toBe(NOW + 3)
    expect(window.localStorage.getItem(humanAtStorageKey(ACCOUNT))).not.toBeNull()
  })
})

describe('AI configuration gate', () => {
  it('fails closed on a failed read and shares one concurrent request', async () => {
    expect(supportAiConfigured(ACCOUNT)).toBe(false)
    let resolveConfig!: (value: Awaited<ReturnType<typeof wechatApi.getAiConfig>>) => void
    const pending = new Promise<Awaited<ReturnType<typeof wechatApi.getAiConfig>>>((resolve) => {
      resolveConfig = resolve
    })
    const read = vi.spyOn(wechatApi, 'getAiConfig').mockReturnValue(pending)
    const first = refreshSupportAiConfig(ACCOUNT)
    const second = refreshSupportAiConfig(ACCOUNT)
    expect(read).toHaveBeenCalledTimes(1)
    expect(supportAiConfigured(ACCOUNT)).toBe(false)

    resolveConfig({
      baseUrl: 'https://ai.example.test',
      models: ['model-a'],
      model: 'model-a',
      reasoning: '',
      keyConfigured: true,
      updatedAt: null,
    })
    await expect(Promise.all([first, second])).resolves.toEqual([
      expect.objectContaining({ loaded: true, configured: true, model: 'model-a' }),
      expect.objectContaining({ loaded: true, configured: true, model: 'model-a' }),
    ])
    expect(supportAiConfigured(ACCOUNT)).toBe(true)
  })

  it('treats incomplete configuration as loaded but closed', async () => {
    vi.spyOn(wechatApi, 'getAiConfig').mockResolvedValue({
      baseUrl: '',
      models: [],
      model: '',
      reasoning: '',
      keyConfigured: false,
      updatedAt: null,
    })

    await refreshSupportAiConfig(ACCOUNT)

    expect(supportAiGate(ACCOUNT)).toMatchObject({ loaded: true, configured: false })
    expect(supportAiConfigured(ACCOUNT)).toBe(false)
  })
})
