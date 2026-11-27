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
  stopSupportAuto,
  supportAutoLeader,
  wakeSupportAuto,
} from './support-auto'
import type { AutoExecutor } from './support-executor'
import { autoRecordsStorageKey, loadAutoRecords } from './support-records'
import {
  defaultSupportRulesDocument,
  resetSupportRules,
  saveSupportRules,
  setMasterEnabled,
  setThreadOverride,
  supportRulesStorageKey,
  type SupportReplyTiming,
} from './support-rules'
import { updateSupportThread } from './support'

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
}> = {}): void {
  noteSupportAutoIncoming({
    accountId: ACCOUNT,
    threadId: THREAD,
    threadName: 'Customer A',
    messageId: 'msg-1',
    ...patch,
  })
}

beforeEach(() => {
  captured.executors = []
  vi.useFakeTimers()
  vi.setSystemTime(NOW)
  window.localStorage.clear()
})

afterEach(() => {
  stopSupportAuto()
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
