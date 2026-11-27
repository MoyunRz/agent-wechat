/**
 * Tests for the automatic-action record store: the ruling-1 pause-skip gate
 * (six boundaries), the master-switch guard on action records, deduplication,
 * the newest-first 200 ring, per-account isolation and snapshot identity.
 */

import { readFileSync } from 'node:fs'
import { dirname, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import {
  AUTO_RECORD_LIMIT,
  appendActionRecord,
  appendPauseSkip,
  autoRecordsStorageKey,
  clearAutoRecords,
  getAutoRecordsSnapshot,
  hasStoredAutoRecords,
  loadAutoRecords,
  pauseSkipDedupeKey,
  shouldRecordPauseSkip,
  subscribeAutoRecords,
  type AutoRecord,
  type PauseSkipGate,
} from './support-records'

type ActionDraft = Omit<AutoRecord, 'id' | 'at'> & { at?: number }

const ACCOUNT = 'acct-A'
const OTHER = 'acct-B'
const AT = Date.parse('2026-11-27T10:00:00Z')

const BASE_ACTION: ActionDraft = {
  type: 'auto_reply',
  objectId: 'wxid_customer',
  objectName: 'Customer A',
  action: 'auto_send',
  result: 'success',
  reason: '',
  at: AT,
}

const disposers: Array<() => void> = []

function gate(overrides: Partial<PauseSkipGate> = {}): PauseSkipGate {
  return { masterEnabled: false, everEnabled: false, savedAutoSwitchEnabled: false, ...overrides }
}

function storedRaw(accountId = ACCOUNT): string {
  return window.localStorage.getItem(autoRecordsStorageKey(accountId)) ?? ''
}

function storedDoc(accountId = ACCOUNT): { version?: number, records?: AutoRecord[] } {
  return JSON.parse(storedRaw(accountId) || '{}') as { version?: number, records?: AutoRecord[] }
}

function appendSkip(messageId: string, gateOverrides: Partial<PauseSkipGate> = {}, accountId = ACCOUNT): AutoRecord | null {
  return appendPauseSkip({
    accountId,
    at: AT,
    type: 'auto_reply',
    threadId: 'wxid_customer',
    threadName: 'Customer A',
    messageId,
    gate: gate(gateOverrides),
  })
}

function appendAction(masterEnabled: boolean, overrides: Partial<ActionDraft> = {}, accountId = ACCOUNT): AutoRecord | null {
  return appendActionRecord({
    accountId,
    masterEnabled,
    record: { ...BASE_ACTION, ...overrides },
  })
}

beforeEach(() => {
  window.localStorage.clear()
})

afterEach(() => {
  for (const dispose of disposers.splice(0))
    dispose()
  vi.restoreAllMocks()
})

describe('module boundaries', () => {
  it('stays a pure storage module: no React, no i18n, no rules import', () => {
    // `import.meta.url` resolves through jsdom's global URL, so the source path
    // comes from `fileURLToPath` instead.
    const here = dirname(fileURLToPath(import.meta.url))
    const source = readFileSync(resolve(here, 'support-records.ts'), 'utf8')
    expect(source).not.toMatch(/from ['"]react['"]/)
    expect(source).not.toMatch(/from ['"]\.[^'"]*i18n[^'"]*['"]/)
    expect(source).not.toMatch(/from ['"]\.[^'"]*support-rules[^'"]*['"]/)
    // The module imports nothing at all, so there is no transitive edge either.
    expect([...source.matchAll(/^import .*$/gm)]).toEqual([])
    expect(source).not.toMatch(/(^|[^.\w])t\(/)
    expect(source).not.toMatch(/window\.(?!localStorage|dispatchEvent)/)
    expect(source).not.toContain('-demo-')
  })
})

describe('storage layout', () => {
  it('uses the exact per-account key with no demo suffix', () => {
    expect(autoRecordsStorageKey('acct-A')).toBe('wx-support-records-acct-A')
    expect(autoRecordsStorageKey(ACCOUNT)).not.toContain('-demo-')
    appendSkip('m-1', { everEnabled: true })
    const keys = Object.keys(window.localStorage)
    expect(keys).toEqual(['wx-support-records-acct-A'])
    for (const key of keys)
      expect(key).not.toContain('-demo-')
  })

  it('writes the documented version-1 shape, newest first', () => {
    appendAction(true, { action: 'auto_send', dedupeKey: 'send-1' })
    appendAction(true, { action: 'keyword_handoff', dedupeKey: 'send-2', at: AT + 1000 })
    const doc = storedDoc()
    expect(doc.version).toBe(1)
    expect(doc.records?.map(record => record.action)).toEqual(['keyword_handoff', 'auto_send'])
  })
})

describe('ruling 1 pause-skip gate', () => {
  it('boundary a: the fresh default state records nothing', () => {
    const fresh = gate()
    expect(shouldRecordPauseSkip(fresh)).toBe(false)
    expect(appendSkip('m-1')).toBeNull()
    expect(loadAutoRecords(ACCOUNT)).toEqual([])
    expect(storedRaw()).toBe('')
    expect(hasStoredAutoRecords(ACCOUNT)).toBe(false)
  })

  it('boundary b: an enabled and saved sub-switch records one pause-skip', () => {
    expect(shouldRecordPauseSkip(gate({ everEnabled: true }))).toBe(true)
    const record = appendSkip('m-1', { everEnabled: true })
    expect(record).not.toBeNull()
    expect(record).toMatchObject({
      at: AT,
      type: 'auto_reply',
      objectId: 'wxid_customer',
      objectName: 'Customer A',
      action: 'pause_skip',
      result: 'paused',
      reason: 'master_paused',
      dedupeKey: 'pause-skip:m-1',
    })
    expect(record?.id).toMatch(/^r-\d+-\d+$/)
    expect(loadAutoRecords(ACCOUNT)).toHaveLength(1)
    expect(storedDoc().records).toHaveLength(1)
  })

  it('boundary b: a saved-on sub-switch counts even without the sticky flag', () => {
    expect(shouldRecordPauseSkip(gate({ savedAutoSwitchEnabled: true }))).toBe(true)
    expect(appendSkip('m-2', { everEnabled: false, savedAutoSwitchEnabled: true })).not.toBeNull()
  })

  it('boundary c: an enable that was never saved records nothing', () => {
    // The caller reads `everEnabled` from the saved rules document, so an
    // unsaved toggle leaves both inputs false.
    expect(shouldRecordPauseSkip(gate({ everEnabled: false, savedAutoSwitchEnabled: false }))).toBe(false)
    expect(appendSkip('m-3', { everEnabled: false, savedAutoSwitchEnabled: false })).toBeNull()
    expect(loadAutoRecords(ACCOUNT)).toEqual([])
  })

  it('boundary d: the sticky flag keeps recording after every sub-switch is off', () => {
    expect(shouldRecordPauseSkip(gate({ everEnabled: true, savedAutoSwitchEnabled: false }))).toBe(true)
    expect(appendSkip('m-4', { everEnabled: true, savedAutoSwitchEnabled: false })).not.toBeNull()
    expect(loadAutoRecords(ACCOUNT).map(record => record.reason)).toEqual(['master_paused'])
  })

  it('boundary e: a limit-only change records nothing', () => {
    expect(shouldRecordPauseSkip(gate({ everEnabled: false, savedAutoSwitchEnabled: false }))).toBe(false)
    expect(appendSkip('m-5')).toBeNull()
    expect(hasStoredAutoRecords(ACCOUNT)).toBe(false)
  })

  it('boundary f: a live master switch never produces a pause-skip', () => {
    const live = gate({ masterEnabled: true, everEnabled: true, savedAutoSwitchEnabled: true })
    expect(shouldRecordPauseSkip(live)).toBe(false)
    expect(appendSkip('m-6', { masterEnabled: true, everEnabled: true })).toBeNull()
    expect(appendSkip('m-6', { masterEnabled: true, savedAutoSwitchEnabled: true })).toBeNull()
    expect(loadAutoRecords(ACCOUNT)).toEqual([])
  })

  it('applies the same rule to group and friend-request items', () => {
    const group = appendPauseSkip({
      accountId: ACCOUNT,
      at: AT,
      type: 'group_reply',
      threadId: 'group-1@chatroom',
      threadName: 'Product group',
      messageId: 'g-1',
      gate: gate({ everEnabled: true }),
    })
    const request = appendPauseSkip({
      accountId: ACCOUNT,
      at: AT + 1,
      type: 'friend_request',
      threadId: 'request-9',
      threadName: 'Stranger',
      messageId: 'r-9',
      gate: gate({ everEnabled: true }),
    })
    expect(group?.type).toBe('group_reply')
    expect(request?.type).toBe('friend_request')
    expect(loadAutoRecords(ACCOUNT).map(record => record.type)).toEqual(['friend_request', 'group_reply'])
  })
})

describe('action record master-switch guard', () => {
  it('refuses success, skipped and failed records while the master is off', () => {
    for (const result of ['success', 'skipped', 'failed'] as const) {
      expect(appendAction(false, { result, dedupeKey: `send-${result}` })).toBeNull()
    }
    expect(loadAutoRecords(ACCOUNT)).toEqual([])
    expect(storedRaw()).toBe('')
  })

  it('accepts them while the master is on and keeps the canonical codes', () => {
    const record = appendAction(true, {
      type: 'lead_analysis',
      action: 'auto_analyze',
      result: 'skipped',
      reason: 'rate_limited',
      dedupeKey: 'lead-1',
    })
    expect(record).toMatchObject({
      type: 'lead_analysis',
      action: 'auto_analyze',
      result: 'skipped',
      reason: 'rate_limited',
      dedupeKey: 'lead-1',
    })
    expect(loadAutoRecords(ACCOUNT)).toHaveLength(1)
  })

  it('never writes a paused record through the ungated path', () => {
    expect(appendAction(true, { result: 'paused', reason: 'master_paused' })).toBeNull()
    expect(loadAutoRecords(ACCOUNT)).toEqual([])
  })

  it('refuses a record whose type or result is not canonical', () => {
    expect(appendAction(true, { type: '自动回复' as AutoRecord['type'] })).toBeNull()
    expect(appendAction(true, { result: 'ok' as AutoRecord['result'] })).toBeNull()
    expect(loadAutoRecords(ACCOUNT)).toEqual([])
  })

  it('refuses an empty account id on both write paths', () => {
    expect(appendAction(true, {}, '')).toBeNull()
    expect(appendSkip('m-1', { everEnabled: true }, '')).toBeNull()
  })
})

describe('deduplication', () => {
  it('records one pause-skip per message id even when the event replays', () => {
    expect(appendSkip('m-1', { everEnabled: true })).not.toBeNull()
    expect(appendSkip('m-1', { everEnabled: true })).toBeNull()
    expect(appendSkip('m-1', { savedAutoSwitchEnabled: true })).toBeNull()
    expect(loadAutoRecords(ACCOUNT)).toHaveLength(1)
    expect(storedDoc().records).toHaveLength(1)
  })

  it('keeps the dedupe key across a reload read', () => {
    appendSkip('m-1', { everEnabled: true })
    // The stored bytes are what a reloaded page reads back, and they carry the key.
    expect(storedDoc().records?.[0].dedupeKey).toBe(pauseSkipDedupeKey('m-1'))
    window.localStorage.setItem(autoRecordsStorageKey(ACCOUNT), storedRaw())
    expect(getAutoRecordsSnapshot(ACCOUNT)[0].dedupeKey).toBe('pause-skip:m-1')
    expect(appendSkip('m-1', { everEnabled: true })).toBeNull()
  })

  it('records distinct messages separately', () => {
    appendSkip('m-1', { everEnabled: true })
    appendSkip('m-2', { everEnabled: true })
    expect(loadAutoRecords(ACCOUNT).map(record => record.dedupeKey))
      .toEqual(['pause-skip:m-2', 'pause-skip:m-1'])
  })

  it('still records a skip with no usable message id, without a dedupe key', () => {
    const first = appendSkip('', { everEnabled: true })
    const second = appendSkip('', { everEnabled: true })
    expect(first?.dedupeKey).toBeUndefined()
    expect(second?.dedupeKey).toBeUndefined()
    expect(loadAutoRecords(ACCOUNT)).toHaveLength(2)
  })

  it('dedupes action records that carry an idempotency key', () => {
    expect(appendAction(true, { dedupeKey: 'send-1' })).not.toBeNull()
    expect(appendAction(true, { dedupeKey: 'send-1', at: AT + 5000 })).toBeNull()
    expect(loadAutoRecords(ACCOUNT)).toHaveLength(1)
  })

  it('keeps two action records that have no dedupe key', () => {
    expect(appendAction(true)).not.toBeNull()
    expect(appendAction(true)).not.toBeNull()
    expect(loadAutoRecords(ACCOUNT)).toHaveLength(2)
  })
})

describe('order and ring cap', () => {
  it('caps the log at 200 records and drops the oldest', () => {
    expect(AUTO_RECORD_LIMIT).toBe(200)
    for (let index = 0; index < 205; index++)
      expect(appendAction(true, { at: AT + index, dedupeKey: `send-${index}` })).not.toBeNull()
    const records = loadAutoRecords(ACCOUNT)
    expect(records).toHaveLength(200)
    expect(records[0].at).toBe(AT + 204)
    expect(records[199].at).toBe(AT + 5)
    expect(records.some(record => record.at < AT + 5)).toBe(false)
    expect(storedDoc().records).toHaveLength(200)
  })

  it('shares one ring between pause-skip and action records', () => {
    appendAction(true, { at: AT, dedupeKey: 'send-1' })
    appendSkip('m-1', { everEnabled: true })
    const records = loadAutoRecords(ACCOUNT)
    expect(records.map(record => record.result)).toEqual(['paused', 'success'])
  })

  it('gives every record a unique id', () => {
    for (let index = 0; index < 10; index++)
      appendSkip(`m-${index}`, { everEnabled: true })
    const ids = loadAutoRecords(ACCOUNT).map(record => record.id)
    expect(new Set(ids).size).toBe(10)
  })
})

describe('clear', () => {
  it('removes every record and leaves an empty snapshot', () => {
    appendSkip('m-1', { everEnabled: true })
    expect(hasStoredAutoRecords(ACCOUNT)).toBe(true)
    clearAutoRecords(ACCOUNT)
    expect(loadAutoRecords(ACCOUNT)).toEqual([])
    expect(getAutoRecordsSnapshot(ACCOUNT)).toEqual([])
    expect(hasStoredAutoRecords(ACCOUNT)).toBe(false)
    expect(storedRaw()).toBe('')
  })

  it('notifies subscribers', () => {
    const listener = vi.fn()
    disposers.push(subscribeAutoRecords(ACCOUNT, listener))
    clearAutoRecords(ACCOUNT)
    expect(listener).toHaveBeenCalledTimes(1)
  })

  it('does not touch the rules document of the same account', () => {
    const rulesKey = `wx-support-rules-${ACCOUNT}`
    window.localStorage.setItem(rulesKey, '{"version":1}')
    appendSkip('m-1', { everEnabled: true })
    clearAutoRecords(ACCOUNT)
    expect(window.localStorage.getItem(rulesKey)).toBe('{"version":1}')
    expect(window.localStorage.getItem(autoRecordsStorageKey(ACCOUNT))).toBeNull()
  })

  it('ignores an unknown or empty account', () => {
    const listener = vi.fn()
    disposers.push(subscribeAutoRecords(OTHER, listener))
    expect(() => clearAutoRecords(OTHER)).not.toThrow()
    expect(() => clearAutoRecords('')).not.toThrow()
    expect(listener).toHaveBeenCalledTimes(1)
  })
})

describe('account isolation', () => {
  it('keeps two accounts in separate keys', () => {
    appendSkip('m-1', { everEnabled: true }, ACCOUNT)
    expect(loadAutoRecords(OTHER)).toEqual([])
    expect(hasStoredAutoRecords(OTHER)).toBe(false)
    appendAction(true, { objectId: 'wxid_other', objectName: 'Other', dedupeKey: 'send-1' }, OTHER)
    const names = (accountId: string) => loadAutoRecords(accountId).map(record => record.objectName)
    expect(names(ACCOUNT)).toEqual(['Customer A'])
    expect(names(OTHER)).toEqual(['Other'])
    expect(Object.keys(window.localStorage).sort()).toEqual([
      autoRecordsStorageKey(ACCOUNT),
      autoRecordsStorageKey(OTHER),
    ].sort())
  })

  it('dedupes per account, not globally', () => {
    expect(appendSkip('m-1', { everEnabled: true }, ACCOUNT)).not.toBeNull()
    expect(appendSkip('m-1', { everEnabled: true }, OTHER)).not.toBeNull()
    expect(loadAutoRecords(ACCOUNT)).toHaveLength(1)
    expect(loadAutoRecords(OTHER)).toHaveLength(1)
  })
})

describe('malformed data', () => {
  it('reads damaged or unexpected payloads as an empty list', () => {
    const payloads = [
      'not json at all',
      '',
      'null',
      '"a string"',
      '[1,2,3]',
      '{}',
      '{"version":1}',
      '{"version":1,"records":{}}',
      '{"version":2,"records":[{"id":"x","at":1,"type":"auto_reply","objectName":"","action":"a","result":"success","reason":""}]}',
      '{"version":1,"records":[{"type":"auto_reply"}]}',
    ]
    for (const payload of payloads) {
      window.localStorage.setItem(autoRecordsStorageKey(ACCOUNT), payload)
      expect(() => loadAutoRecords(ACCOUNT), payload).not.toThrow()
      expect(loadAutoRecords(ACCOUNT), payload).toEqual([])
      expect(hasStoredAutoRecords(ACCOUNT), payload).toBe(false)
    }
  })

  it('drops invalid entries but keeps the valid ones', () => {
    const valid: AutoRecord = {
      id: 'r-old-1',
      at: AT,
      type: 'friend_request',
      objectId: 'request-1',
      objectName: 'Stranger',
      action: 'auto_accept',
      result: 'success',
      reason: '',
    }
    window.localStorage.setItem(autoRecordsStorageKey(ACCOUNT), JSON.stringify({
      version: 1,
      records: [valid, { type: 'unknown_type' }, 'nope', null, { ...valid, id: 'r-old-2' }],
    }))
    expect(loadAutoRecords(ACCOUNT).map(record => record.id)).toEqual(['r-old-1', 'r-old-2'])
  })

  it('cuts an oversized stored document back to the cap', () => {
    const records = Array.from({ length: 250 }, (_, index) => ({
      id: `r-${index}`,
      at: AT + index,
      type: 'auto_reply',
      objectId: null,
      objectName: '',
      action: 'auto_send',
      result: 'success',
      reason: '',
    }))
    window.localStorage.setItem(autoRecordsStorageKey(ACCOUNT), JSON.stringify({ version: 1, records }))
    const loaded = loadAutoRecords(ACCOUNT)
    expect(loaded).toHaveLength(AUTO_RECORD_LIMIT)
    expect(loaded[0].id).toBe('r-0')
  })

  it('reads as empty when storage access throws', () => {
    appendSkip('m-1', { everEnabled: true })
    vi.spyOn(Storage.prototype, 'getItem').mockImplementation(() => {
      throw new Error('storage blocked')
    })
    expect(() => loadAutoRecords(ACCOUNT)).not.toThrow()
    expect(loadAutoRecords(ACCOUNT)).toEqual([])
    expect(hasStoredAutoRecords(ACCOUNT)).toBe(false)
  })
})

describe('snapshot identity', () => {
  it('returns the same frozen array until the next write', () => {
    const first = getAutoRecordsSnapshot(ACCOUNT)
    expect(getAutoRecordsSnapshot(ACCOUNT)).toBe(first)
    appendSkip('m-1', { everEnabled: true })
    const second = getAutoRecordsSnapshot(ACCOUNT)
    expect(second).not.toBe(first)
    expect(second).toHaveLength(1)
    expect(getAutoRecordsSnapshot(ACCOUNT)).toBe(second)
    expect(Object.isFrozen(second)).toBe(true)
  })

  it('hands loadAutoRecords a mutable copy', () => {
    appendSkip('m-1', { everEnabled: true })
    const snapshot = getAutoRecordsSnapshot(ACCOUNT)
    const copy = loadAutoRecords(ACCOUNT)
    expect(copy).not.toBe(snapshot)
    copy.pop()
    expect(copy).toHaveLength(0)
    expect(getAutoRecordsSnapshot(ACCOUNT)).toHaveLength(1)
  })

  it('picks up a write made outside this module, such as another tab', () => {
    expect(getAutoRecordsSnapshot(ACCOUNT)).toHaveLength(0)
    window.localStorage.setItem(autoRecordsStorageKey(ACCOUNT), JSON.stringify({
      version: 1,
      records: [{
        id: 'r-tab-1',
        at: AT,
        type: 'group_reply',
        objectId: 'group-1@chatroom',
        objectName: 'Product group',
        action: 'pause_skip',
        result: 'paused',
        reason: 'master_paused',
        dedupeKey: 'pause-skip:tab-1',
      }],
    }))
    expect(getAutoRecordsSnapshot(ACCOUNT)).toHaveLength(1)
    expect(appendSkip('tab-1', { everEnabled: true })).toBeNull()
  })
})

describe('subscriptions', () => {
  it('notifies once per write and stops after unsubscribe', () => {
    const listener = vi.fn()
    const unsubscribe = subscribeAutoRecords(ACCOUNT, listener)
    disposers.push(unsubscribe)
    appendSkip('m-1', { everEnabled: true })
    expect(listener).toHaveBeenCalledTimes(1)
    appendSkip('m-1', { everEnabled: true })
    expect(listener).toHaveBeenCalledTimes(1)
    unsubscribe()
    appendSkip('m-2', { everEnabled: true })
    expect(listener).toHaveBeenCalledTimes(1)
  })

  it('notifies on clear and ignores other accounts', () => {
    const mine = vi.fn()
    const theirs = vi.fn()
    disposers.push(subscribeAutoRecords(ACCOUNT, mine))
    disposers.push(subscribeAutoRecords(OTHER, theirs))
    appendAction(true, { dedupeKey: 'send-1' }, OTHER)
    expect(theirs).toHaveBeenCalledTimes(1)
    expect(mine).not.toHaveBeenCalled()
    clearAutoRecords(ACCOUNT)
    expect(mine).toHaveBeenCalledTimes(1)
    expect(theirs).toHaveBeenCalledTimes(1)
  })

  it('dispatches the change event for readers outside the listener set', () => {
    const seen: string[] = []
    const onEvent = (event: Event) => {
      const detail = (event as CustomEvent<{ accountId: string }>).detail
      seen.push(detail.accountId)
    }
    window.addEventListener('wx-support-records-changed', onEvent)
    appendSkip('m-1', { everEnabled: true })
    clearAutoRecords(ACCOUNT)
    window.removeEventListener('wx-support-records-changed', onEvent)
    expect(seen).toEqual([ACCOUNT, ACCOUNT])
  })

  it('ignores a subscriber for an empty account id', () => {
    const listener = vi.fn()
    const unsubscribe = subscribeAutoRecords('', listener)
    expect(() => unsubscribe()).not.toThrow()
    appendSkip('m-1', { everEnabled: true })
    expect(listener).not.toHaveBeenCalled()
  })
})
