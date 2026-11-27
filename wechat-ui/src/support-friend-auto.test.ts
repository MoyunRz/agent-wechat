/**
 * Tests for the W3 friend auto-accept slice (`support-friend-auto.ts`).
 *
 * The engine imports this module and registers it on the friend-accept seam, so
 * importing the engine is what installs the automation; the first case drives it
 * through `ensureSupportFriendAuto` and the rest reach the exported lifecycle
 * directly. Everything runs on fake timers: the 20-second scan interval, the
 * five-second spacing and the 1.5-second operation poll are handed over by the
 * clock, never by waiting.
 *
 * One shape recurs throughout. `start()` opens the switches over an empty list,
 * so the baseline is empty and every request a test puts in the list afterwards
 * really is a request that arrived after the switches were opened. Putting a
 * request in the list *before* `start()` is how these cases prove the opposite:
 * that the feature leaves it alone.
 *
 * The routes are the contract these tests watch most: `username` goes to
 * preflight and accept, while the stored request `id` only ever keys the
 * in-session handled set and the audit dedupe keys.
 */

import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { FriendRequestItem, FriendRequestPreflight } from './api'
import { wechatApi } from './api'
import type { Operation, SendIntent, Thread } from './types'
import {
  FRIEND_AUTO_POLL_INTERVAL_MS,
  ensureFriendAuto,
  friendAutoEnabled,
  stopFriendAuto,
} from './support-friend-auto'
import { ensureSupportFriendAuto } from './store/engine' // importing it registers the seam
import {
  defaultSupportRulesDocument,
  saveSupportRules,
  type SupportRulesDocument,
} from './support-rules'
import { autoRecordsStorageKey, loadAutoRecords, type AutoRecord } from './support-records'
import { loadSentLedger, recordFriendAccept } from './support-sent-ledger'

const ACCOUNT = 'friend-auto-account'
const OTHER = 'friend-auto-other'
const NOW = Date.parse('2026-11-27T10:00:00.000Z')
const SECOND = 1000
const MINUTE = 60 * SECOND
const HOUR = 60 * MINUTE
const DAY = 24 * HOUR
const HALTED_EVENT = 'wx-support-friend-auto-halted'

/** Requests the mocked list route answers with; tests reassign this in place. */
let pending: FriendRequestItem[] = []

/** Every `wx-support-friend-auto-halted` detail seen since the last cleanup. */
let halted: Array<{ accountId: string, reason: string }> = []

/** The one window listener this file installs, removed again after each test. */
function observeHalted(event: Event): void {
  halted.push((event as CustomEvent<{ accountId: string, reason: string }>).detail)
}

function item(
  id: string,
  username: string,
  greeting = '你好，我想了解一下你们的套餐',
): FriendRequestItem {
  return {
    id,
    username,
    nickname: `Nickname ${username}`,
    alias: null,
    greeting,
    avatar: null,
    hasScene: true,
    scene: 3,
    createdAt: new Date(NOW).toISOString(),
  }
}

function preflight(username: string, ready: boolean, blocking: string[]): FriendRequestPreflight {
  return { username, found: blocking.length === 0, ready, dryRun: true, blocking }
}

function operation(state: string, id = 'op-accept-1'): Operation {
  return {
    id,
    accountId: ACCOUNT,
    kind: 'friend_request.accept',
    state,
    createdAt: new Date(NOW).toISOString(),
    updatedAt: new Date(NOW).toISOString(),
  }
}

function directThread(username: string, id = username): Thread {
  return {
    id,
    accountId: ACCOUNT,
    peerId: username,
    kind: 'direct',
    displayName: `Nickname ${username}`,
    unreadCount: 0,
    readStateVersion: '1',
  }
}

function sendIntent(state: string): SendIntent {
  return {
    id: 'send-1',
    accountId: ACCOUNT,
    destination: 'wxid_new',
    state,
    clientId: null,
    serverId: null,
    errorCode: null,
    createdAt: new Date(NOW).toISOString(),
  }
}

/**
 * A document with section B fully armed: master on, B1 and B2 on, and both risk
 * confirmations recorded. `configure` is the only other place a rule is
 * touched, so a test moves one gate without overwriting the rest.
 */
function armedDocument(configure: (document: SupportRulesDocument) => void = () => {}): SupportRulesDocument {
  const document = defaultSupportRulesDocument()
  document.masterEnabled = true
  document.rules.B1 = true
  document.rules.B2 = true
  document.acknowledged = { friend: true, 'source-scope': true }
  configure(document)
  return document
}

function armRules(
  configure: (document: SupportRulesDocument) => void = () => {},
  accountId: string = ACCOUNT,
): void {
  saveSupportRules(accountId, armedDocument(configure))
}

/** The same document with only section A armed: every section B gate stays off. */
function armOtherOnly(): void {
  const document = defaultSupportRulesDocument()
  document.masterEnabled = true
  document.rules.A1 = true
  document.acknowledged = { friend: true, 'source-scope': true }
  saveSupportRules(ACCOUNT, document)
}

async function flush(): Promise<void> {
  for (let index = 0; index < 64; index += 1)
    await Promise.resolve()
}

/** Hands the clock over and lets the scan's promise chain catch up with it. */
async function tick(ms: number = FRIEND_AUTO_POLL_INTERVAL_MS): Promise<void> {
  await vi.advanceTimersByTimeAsync(ms)
  await flush()
}

/**
 * Arms section B, starts the instance over an empty list and lets the first
 * poll take that empty baseline, so every request a test adds afterwards
 * really is a request that arrived after the switches were opened.
 */
async function start(
  configure: (document: SupportRulesDocument) => void = () => {},
  accountId: string = ACCOUNT,
): Promise<void> {
  armRules(configure, accountId)
  ensureFriendAuto(accountId)
  await tick()
}

function records(action: string): AutoRecord[] {
  return loadAutoRecords(ACCOUNT).filter(record => record.action === action)
}

/** The applicant `username` each accept route was called with, in call order. */
function acceptedUsernames(): string[] {
  return vi.mocked(wechatApi.acceptFriendRequest).mock.calls.map(call => call[1])
}

function preflightedUsernames(): string[] {
  return vi.mocked(wechatApi.preflightFriendRequest).mock.calls.map(call => call[1])
}

function readsFor(accountId: string): number {
  return vi.mocked(wechatApi.listFriendRequests).mock.calls.filter(call => call[0] === accountId).length
}

beforeEach(() => {
  vi.useFakeTimers()
  vi.setSystemTime(NOW)
  window.localStorage.clear()
  pending = []
  halted = []
  window.addEventListener(HALTED_EVENT, observeHalted)

  vi.spyOn(wechatApi, 'listFriendRequests').mockImplementation(async () => ({ items: pending }))
  vi.spyOn(wechatApi, 'preflightFriendRequest').mockImplementation(
    async (_accountId, username) => preflight(username, true, []),
  )
  vi.spyOn(wechatApi, 'acceptFriendRequest').mockImplementation(async () => operation('accepted'))
  vi.spyOn(wechatApi, 'getOperation').mockImplementation(async () => operation('accepted'))
  vi.spyOn(wechatApi, 'listThreads').mockImplementation(async () => ({ items: [] }))
  vi.spyOn(wechatApi, 'sendText').mockImplementation(async () => sendIntent('accepted'))
})

afterEach(() => {
  window.removeEventListener(HALTED_EVENT, observeHalted)
  stopFriendAuto()
  vi.restoreAllMocks()
  vi.useRealTimers()
  window.localStorage.clear()
  pending = []
  halted = []
})

describe('the engine seam', () => {
  it('is installed by importing the engine, and one engine start reads the list once', async () => {
    armRules()
    pending = [item('req-1', 'wxid_a')]

    ensureSupportFriendAuto(ACCOUNT)
    await flush()

    // The engine's own start path reached this module, and the only read so far
    // is the baseline: nothing may be accepted out of it.
    expect(wechatApi.listFriendRequests).toHaveBeenCalledTimes(1)
    expect(wechatApi.preflightFriendRequest).not.toHaveBeenCalled()
    expect(wechatApi.acceptFriendRequest).not.toHaveBeenCalled()

    // The engine's teardown position stops the interval as well.
    stopFriendAuto()
    pending = [item('req-1', 'wxid_a'), item('req-2', 'wxid_b')]
    await tick(3 * FRIEND_AUTO_POLL_INTERVAL_MS)
    expect(wechatApi.listFriendRequests).toHaveBeenCalledTimes(1)
    expect(wechatApi.acceptFriendRequest).not.toHaveBeenCalled()
  })
})

describe('the section B gates', () => {
  it('reads nothing at all while the rules hold the defaults', async () => {
    armOtherOnly()
    pending = [item('req-1', 'wxid_a')]

    ensureFriendAuto(ACCOUNT)
    await tick(3 * FRIEND_AUTO_POLL_INTERVAL_MS)

    expect(wechatApi.listFriendRequests).not.toHaveBeenCalled()
    expect(wechatApi.acceptFriendRequest).not.toHaveBeenCalled()
    expect(loadAutoRecords(ACCOUNT)).toEqual([])
  })

  it('needs all five conditions and blocks on every missing one', async () => {
    expect(friendAutoEnabled(armedDocument())).toBe(true)

    const breakers: Array<[string, (document: SupportRulesDocument) => void]> = [
      ['master switch off', document => { document.masterEnabled = false }],
      ['B1 off', document => { document.rules.B1 = false }],
      ['B2 off', document => { document.rules.B2 = false }],
      ['no friend acknowledgement', document => { delete document.acknowledged.friend }],
      ['no source-scope acknowledgement', document => { delete document.acknowledged['source-scope'] }],
      ['an acknowledgement that is not true', document => { document.acknowledged.friend = false }],
    ]

    for (const [, breaker] of breakers) {
      const document = armedDocument(breaker)
      expect(friendAutoEnabled(document)).toBe(false)

      stopFriendAuto()
      window.localStorage.clear()
      vi.clearAllMocks()
      saveSupportRules(ACCOUNT, document)
      pending = [item('req-1', 'wxid_a')]

      ensureFriendAuto(ACCOUNT)
      await tick()

      // A closed gate is not "read the list and decide nothing": the list is
      // never read at all, and no request reaches the daemon's routes.
      expect(wechatApi.listFriendRequests).not.toHaveBeenCalled()
      expect(wechatApi.acceptFriendRequest).not.toHaveBeenCalled()
      expect(loadAutoRecords(ACCOUNT)).toEqual([])
    }
  })

  it('stops reading the list once the gates close again', async () => {
    await start()
    expect(readsFor(ACCOUNT)).toBe(2)

    armOtherOnly()
    await tick()
    await tick()
    expect(readsFor(ACCOUNT)).toBe(2)
    expect(wechatApi.acceptFriendRequest).not.toHaveBeenCalled()
  })
})

describe('the baseline', () => {
  it('skips who was already waiting and accepts only who arrives afterwards', async () => {
    armRules()
    pending = [item('req-1', 'wxid_a')]

    ensureFriendAuto(ACCOUNT)
    await tick()
    expect(wechatApi.acceptFriendRequest).not.toHaveBeenCalled()

    pending = [item('req-1', 'wxid_a'), item('req-2', 'wxid_b')]
    await tick()

    expect(acceptedUsernames()).toEqual(['wxid_b'])
    // The routes take the applicant, never the stored message id of the item.
    expect(wechatApi.acceptFriendRequest).toHaveBeenCalledWith(ACCOUNT, 'wxid_b')
    expect(preflightedUsernames()).toEqual(['wxid_b'])
    expect(records('friend_accept')[0]).toMatchObject({
      result: 'success',
      reason: 'accepted',
      objectId: 'wxid_b',
      objectName: 'Nickname wxid_b',
      dedupeKey: 'friend-accept:req-2',
    })

    // The same request is never handled twice, poll after poll.
    await tick()
    await tick()
    expect(wechatApi.acceptFriendRequest).toHaveBeenCalledTimes(1)
  })

  it('accepts nothing from a baseline read that failed and retries the read', async () => {
    armRules()
    pending = [item('req-1', 'wxid_a')]
    vi.mocked(wechatApi.listFriendRequests).mockRejectedValueOnce(new Error('daemon unreachable'))

    ensureFriendAuto(ACCOUNT)
    await tick()
    await tick()

    // The first read failed, the second one became the baseline, and in both
    // rounds the request that was already waiting stayed untouched.
    expect(wechatApi.acceptFriendRequest).not.toHaveBeenCalled()
    expect(records('friend_list_failed')).toHaveLength(1)

    pending = [item('req-1', 'wxid_a'), item('req-2', 'wxid_b')]
    await tick()
    expect(acceptedUsernames()).toEqual(['wxid_b'])
  })

  it('takes a fresh baseline after the gates close and open again', async () => {
    armRules()
    pending = [item('req-1', 'wxid_a')]
    ensureFriendAuto(ACCOUNT)
    await tick()

    // Closed long enough for another request to arrive on its own.
    armOtherOnly()
    await tick()
    pending = [item('req-1', 'wxid_a'), item('req-2', 'wxid_b')]

    armRules()
    await tick()
    // That poll is the reopened baseline, so the newcomer is not accepted yet.
    expect(wechatApi.acceptFriendRequest).not.toHaveBeenCalled()

    pending = [...pending, item('req-3', 'wxid_c')]
    await tick()
    expect(acceptedUsernames()).toEqual(['wxid_c'])
  })
})

describe('the keyword filters', () => {
  it('B4 skips permanently: no preflight, no accept, and no second look', async () => {
    await start(document => { document.rules.B4 = '代理,distributor' })
    pending = [item('req-1', 'wxid_a', '我是区域代理，想谈合作')]

    await tick()
    await tick()

    expect(wechatApi.preflightFriendRequest).not.toHaveBeenCalled()
    expect(wechatApi.acceptFriendRequest).not.toHaveBeenCalled()
    expect(records('friend_skip_blocklist')).toHaveLength(1)
    expect(records('friend_skip_blocklist')[0]).toMatchObject({
      result: 'skipped',
      reason: 'blocklist_keyword',
      objectId: 'wxid_a',
      dedupeKey: 'friend-skip-blocklist:req-1',
    })
  })

  it('matches the list case-insensitively across greeting, nickname, alias and username', async () => {
    await start(document => { document.rules.B4 = 'DISTRIBUTOR' })
    pending = [item('req-1', 'wxid_a', '你好，我是 distributor 名下的')]

    await tick()

    expect(wechatApi.acceptFriendRequest).not.toHaveBeenCalled()
    expect(records('friend_skip_blocklist')).toHaveLength(1)
  })

  it('B3 keeps a request out unless it is hit, and lets it through when it is', async () => {
    await start(document => { document.rules.B3 = '售后，咨询' })
    pending = [item('req-1', 'wxid_a', '你好'), item('req-2', 'wxid_b', '我想咨询一下售后')]

    await tick()

    expect(acceptedUsernames()).toEqual(['wxid_b'])
    expect(records('friend_skip_keyword')).toHaveLength(1)
    expect(records('friend_skip_keyword')[0]).toMatchObject({
      objectId: 'wxid_a',
      reason: 'no_pass_keyword',
      result: 'skipped',
    })
    // A keyword miss is not remembered as handled, but the dedupe key keeps a
    // repeated skip from growing the audit ring.
    await tick()
    expect(preflightedUsernames()).toEqual(['wxid_b'])
    expect(records('friend_skip_keyword')).toHaveLength(1)
  })

  it('treats an empty B3 as no filter at all', async () => {
    await start(document => { document.rules.B3 = '' })
    pending = [item('req-1', 'wxid_a', '你好'), item('req-2', 'wxid_b', '售后')]

    await tick(2 * FRIEND_AUTO_POLL_INTERVAL_MS)

    expect(acceptedUsernames().sort()).toEqual(['wxid_a', 'wxid_b'])
    expect(records('friend_skip_keyword')).toEqual([])
  })
})

describe('the preflight', () => {
  it('accepts nothing when the daemon says the request is not ready', async () => {
    await start()
    vi.mocked(wechatApi.preflightFriendRequest).mockImplementation(
      async (_accountId, username) => preflight(username, false, []),
    )
    pending = [item('req-1', 'wxid_a')]

    await tick()
    await tick()

    expect(wechatApi.acceptFriendRequest).not.toHaveBeenCalled()
    expect(records('friend_skip_preflight')).toHaveLength(1)
    expect(records('friend_skip_preflight')[0]).toMatchObject({ reason: 'not_ready' })
    // A refusal without a named reason still ends the request, so the second
    // poll did not ask again.
    expect(preflightedUsernames()).toEqual(['wxid_a'])
  })

  it('ends a request the daemon has already settled', async () => {
    await start()
    vi.mocked(wechatApi.preflightFriendRequest).mockImplementation(
      async (_accountId, username) => preflight(username, false, ['already_friends']),
    )
    pending = [item('req-1', 'wxid_a')]

    await tick()
    await tick()

    expect(wechatApi.acceptFriendRequest).not.toHaveBeenCalled()
    expect(preflightedUsernames()).toEqual(['wxid_a'])
    expect(records('friend_skip_preflight')[0]).toMatchObject({ reason: 'already_friends', result: 'skipped' })
  })

  it('keeps a gate_closed request retryable and writes no record for it', async () => {
    await start()
    vi.mocked(wechatApi.preflightFriendRequest).mockImplementation(
      async (_accountId, username) => preflight(username, false, ['gate_closed']),
    )
    pending = [item('req-1', 'wxid_a')]

    await tick()
    expect(wechatApi.acceptFriendRequest).not.toHaveBeenCalled()
    expect(records('friend_skip_preflight')).toEqual([])

    await tick()
    expect(preflightedUsernames()).toEqual(['wxid_a', 'wxid_a'])

    // The same request is accepted as soon as the daemon's gate opens again.
    vi.mocked(wechatApi.preflightFriendRequest).mockImplementation(
      async (_accountId, username) => preflight(username, true, []),
    )
    await tick()
    expect(acceptedUsernames()).toEqual(['wxid_a'])
  })

  it('leaves a request retryable when the preflight call itself fails', async () => {
    await start()
    pending = [item('req-1', 'wxid_a')]
    vi.mocked(wechatApi.preflightFriendRequest).mockRejectedValueOnce(new Error('404'))

    await expect(tick()).resolves.toBeUndefined()

    expect(wechatApi.acceptFriendRequest).not.toHaveBeenCalled()
    expect(records('friend_preflight_failed')).toHaveLength(1)

    await tick()
    expect(acceptedUsernames()).toEqual(['wxid_a'])
  })
})

describe('the B6 and B7 ceilings', () => {
  it('stops at the hourly ceiling, announces it once and keeps the trail', async () => {
    for (let index = 0; index < 5; index += 1)
      recordFriendAccept(ACCOUNT, NOW - index * MINUTE)
    await start()
    pending = [item('req-1', 'wxid_a')]

    await tick()
    expect(wechatApi.acceptFriendRequest).not.toHaveBeenCalled()
    expect(halted).toEqual([{ accountId: ACCOUNT, reason: 'B6' }])
    expect(records('friend_limit_stop')).toHaveLength(1)
    expect(records('friend_limit_stop')[0]).toMatchObject({
      result: 'skipped',
      reason: 'hourly_friend_limit',
      objectId: null,
    })

    // The same ceiling inside the same window is one record and one event.
    await tick()
    await tick()
    expect(records('friend_limit_stop')).toHaveLength(1)
    expect(halted).toHaveLength(1)
    expect(wechatApi.acceptFriendRequest).not.toHaveBeenCalled()
  })

  it('stops at the daily ceiling with its own reason and event detail', async () => {
    // The hour is empty and the day is full, so only B7 can be the reason.
    for (let index = 0; index < 10; index += 1)
      recordFriendAccept(ACCOUNT, NOW - (2 + index) * HOUR)
    await start((document) => {
      document.rules.B6 = 20
      document.rules.B7 = 10
    })
    pending = [item('req-1', 'wxid_a')]

    await tick()
    await tick()

    expect(wechatApi.acceptFriendRequest).not.toHaveBeenCalled()
    expect(records('friend_limit_stop')[0]).toMatchObject({ reason: 'daily_friend_limit' })
    expect(halted).toEqual([{ accountId: ACCOUNT, reason: 'B7' }])
  })

  it('records a reached ceiling without any event under B8 record_only', async () => {
    for (let index = 0; index < 5; index += 1)
      recordFriendAccept(ACCOUNT, NOW - index * MINUTE)
    await start(document => { document.rules.B8 = 'record_only' })
    pending = [item('req-1', 'wxid_a')]

    await tick()
    await tick()

    expect(wechatApi.acceptFriendRequest).not.toHaveBeenCalled()
    expect(halted).toEqual([])
    expect(records('friend_limit_stop')).toEqual([])
    expect(records('friend_limit_record_only')).toHaveLength(1)
    expect(records('friend_limit_record_only')[0]).toMatchObject({ reason: 'hourly_friend_limit' })
  })

  it('resumes on its own once the window has room again', async () => {
    for (let index = 0; index < 5; index += 1)
      recordFriendAccept(ACCOUNT, NOW - index * MINUTE)
    await start()
    pending = [item('req-1', 'wxid_a')]

    await tick()
    expect(wechatApi.acceptFriendRequest).not.toHaveBeenCalled()

    // Seventy minutes on, those stamps have left the B6 hour and still fit the
    // B7 day, and the request was never dropped while it waited.
    vi.setSystemTime(NOW + 70 * MINUTE)
    await tick()
    expect(acceptedUsernames()).toEqual(['wxid_a'])
    expect(loadSentLedger(ACCOUNT, NOW + 70 * MINUTE).friendAccepts).toHaveLength(5)
  })
})

describe('the accept and its outcome', () => {
  it('writes the ledger once and a success record for a terminal accepted', async () => {
    await start()
    pending = [item('req-2', 'wxid_b')]

    await tick()
    await tick()

    expect(loadSentLedger(ACCOUNT, NOW).friendAccepts).toEqual([NOW])
    expect(records('friend_accept')).toHaveLength(1)
    expect(records('friend_accept')[0]).toMatchObject({ result: 'success', reason: 'accepted' })
    // An accept is not a send: it never enters the reply-frequency buckets.
    expect(loadSentLedger(ACCOUNT, NOW).account).toEqual([])
    expect(loadSentLedger(ACCOUNT, NOW).threads).toEqual({})
  })

  it('polls an operation that starts queued, then records and books it', async () => {
    await start()
    pending = [item('req-2', 'wxid_b')]
    vi.mocked(wechatApi.acceptFriendRequest).mockImplementation(async () => operation('queued', 'op-polled'))
    let polls = 0
    vi.mocked(wechatApi.getOperation).mockImplementation(async (_accountId, id) => {
      polls += 1
      return operation(polls < 3 ? 'submitting' : 'accepted', id)
    })

    await tick()

    expect(wechatApi.getOperation).toHaveBeenCalledWith(ACCOUNT, 'op-polled')
    expect(polls).toBe(3)
    expect(loadSentLedger(ACCOUNT, NOW + 3 * 1_500).friendAccepts).toHaveLength(1)
    expect(records('friend_accept')[0]).toMatchObject({ result: 'success' })
  })

  it('books nothing for failed, needs_review, cancelled or a poll that never settles', async () => {
    for (const state of ['failed', 'needs_review', 'cancelled']) {
      stopFriendAuto()
      window.localStorage.clear()
      vi.clearAllMocks()
      await start()
      pending = [item('req-1', 'wxid_a')]
      vi.mocked(wechatApi.acceptFriendRequest).mockImplementation(async () => operation(state))

      await tick()

      expect(loadSentLedger(ACCOUNT, NOW).friendAccepts).toEqual([])
      expect(records('friend_accept')).toHaveLength(1)
      expect(records('friend_accept')[0]).toMatchObject({ result: 'failed', reason: state })
    }

    // Never settling is needs_review: the daemon may still have taken the
    // request, so the budget stays untouched and nothing is thrown.
    stopFriendAuto()
    window.localStorage.clear()
    vi.clearAllMocks()
    await start()
    pending = [item('req-1', 'wxid_a')]
    vi.mocked(wechatApi.acceptFriendRequest).mockImplementation(async () => operation('queued'))
    vi.mocked(wechatApi.getOperation).mockImplementation(async () => operation('queued'))

    await expect(tick(31 * SECOND)).resolves.toBeUndefined()

    expect(vi.mocked(wechatApi.getOperation)).toHaveBeenCalledTimes(20)
    expect(loadSentLedger(ACCOUNT, NOW).friendAccepts).toEqual([])
    expect(records('friend_accept')[0]).toMatchObject({ result: 'failed', reason: 'needs_review' })

    // And the scan goes on working afterwards.
    await tick()
    expect(readsFor(ACCOUNT)).toBeGreaterThan(2)
  })

  it('never re-accepts a request whose submission threw', async () => {
    await start()
    pending = [item('req-1', 'wxid_a')]
    vi.mocked(wechatApi.acceptFriendRequest).mockRejectedValueOnce(new Error('502'))

    await tick()

    expect(wechatApi.acceptFriendRequest).toHaveBeenCalledTimes(1)
    expect(records('friend_accept')[0]).toMatchObject({ result: 'failed', reason: 'request_failed' })

    // The id was remembered before the call, so an answer that never arrived
    // cannot become a second accept for the same applicant.
    await tick()
    await tick()
    expect(wechatApi.acceptFriendRequest).toHaveBeenCalledTimes(1)
  })

  it('keeps five seconds between two accept submissions', async () => {
    await start()
    pending = [item('req-1', 'wxid_a'), item('req-2', 'wxid_b')]

    // One poll accepts a single candidate and gives up on the next for spacing.
    await tick()
    expect(acceptedUsernames()).toEqual(['wxid_a'])

    // A rule change two seconds later scans again, and the spacing holds.
    armRules()
    await tick(2 * SECOND)
    expect(acceptedUsernames()).toEqual(['wxid_a'])

    await tick()
    expect(acceptedUsernames()).toEqual(['wxid_a', 'wxid_b'])
  })

  it('stops asking the daemon for anything once the instance is stopped', async () => {
    await start()
    pending = [item('req-1', 'wxid_a')]
    vi.mocked(wechatApi.acceptFriendRequest).mockImplementation(async () => operation('queued'))
    vi.mocked(wechatApi.getOperation).mockImplementation(async () => operation('queued'))

    await tick()
    const polls = vi.mocked(wechatApi.getOperation).mock.calls.length
    const reads = readsFor(ACCOUNT)
    expect(polls).toBeGreaterThan(0)

    stopFriendAuto()
    await tick(DAY)

    // A scan asleep in the operation poll released its wait instead of sending
    // another request after teardown, and the interval is gone.
    expect(vi.mocked(wechatApi.getOperation).mock.calls.length).toBe(polls)
    expect(readsFor(ACCOUNT)).toBe(reads)
    expect(loadSentLedger(ACCOUNT, NOW).friendAccepts).toEqual([])
  })
})

describe('one instance per account', () => {
  it('is idempotent for the same account and takes over for another', async () => {
    armRules()
    armRules(() => {}, OTHER)

    ensureFriendAuto(ACCOUNT)
    await tick()
    expect(readsFor(ACCOUNT)).toBe(2)

    // Same account again: no new instance, so the interval does not double.
    ensureFriendAuto(ACCOUNT)
    await tick()
    expect(readsFor(ACCOUNT)).toBe(3)

    // Another account takes the single instance over and the old one goes
    // silent: its reads stop where they were.
    ensureFriendAuto(OTHER)
    await tick()
    await tick()
    await tick()

    expect(readsFor(ACCOUNT)).toBe(3)
    expect(readsFor(OTHER)).toBe(3)
  })

  it('ignores an empty account id', async () => {
    armRules()
    pending = [item('req-1', 'wxid_a')]

    ensureFriendAuto('')
    await tick()

    expect(wechatApi.listFriendRequests).not.toHaveBeenCalled()
    expect(() => stopFriendAuto()).not.toThrow()
  })

  it('is safe to stop before anything was ever started', () => {
    expect(() => stopFriendAuto()).not.toThrow()
    expect(() => stopFriendAuto()).not.toThrow()
  })
})

describe('the B5 welcome', () => {
  const WELCOME = '您好，已通过您的好友申请，请说说您的需求。'

  it('sends the saved text into the applicant\'s direct thread with a request-scoped key', async () => {
    await start(document => { document.rules.B5 = { enabled: true, text: WELCOME } })
    pending = [item('req-2', 'wxid_b')]
    vi.mocked(wechatApi.listThreads).mockImplementation(async () => ({
      items: [directThread('wxid_other', 'other-thread'), directThread('wxid_b')],
    }))

    await tick()
    await tick()

    expect(wechatApi.sendText).toHaveBeenCalledWith(
      ACCOUNT,
      'wxid_b',
      WELCOME,
      { idempotencyKey: 'friend-welcome:req-2' },
    )
    expect(wechatApi.listThreads).toHaveBeenCalledWith(ACCOUNT, 100)
    expect(records('friend_welcome')).toHaveLength(1)
    expect(records('friend_welcome')[0]).toMatchObject({ result: 'success', reason: 'accepted' })
    // The welcome is a send, not an accept: it spends no extra accept budget.
    expect(loadSentLedger(ACCOUNT, NOW).friendAccepts).toHaveLength(1)
  })

  it('keeps the recorded accept when the welcome send is refused', async () => {
    await start(document => { document.rules.B5 = { enabled: true, text: WELCOME } })
    pending = [item('req-2', 'wxid_b')]
    vi.mocked(wechatApi.listThreads).mockImplementation(async () => ({ items: [directThread('wxid_b')] }))
    vi.mocked(wechatApi.sendText).mockRejectedValue(new Error('send restricted'))

    await expect((async () => {
      await tick()
      await tick()
    })()).resolves.toBeUndefined()

    expect(loadSentLedger(ACCOUNT, NOW).friendAccepts).toHaveLength(1)
    expect(records('friend_accept')).toHaveLength(1)
    expect(records('friend_accept')[0]).toMatchObject({ result: 'success' })
    // Exactly one extra record for the welcome, and no exception reached us.
    expect(records('friend_welcome')).toHaveLength(1)
    expect(records('friend_welcome')[0]).toMatchObject({
      result: 'failed',
      reason: 'send_failed',
      dedupeKey: 'friend-welcome:req-2',
    })
  })

  it('records a skip and sends nothing when the applicant has no direct thread', async () => {
    await start(document => { document.rules.B5 = { enabled: true, text: WELCOME } })
    pending = [item('req-2', 'wxid_b')]
    vi.mocked(wechatApi.listThreads).mockImplementation(async () => ({
      items: [directThread('wxid_c', 'unrelated-thread'), { ...directThread('wxid_b'), kind: 'group' }],
    }))

    await tick()
    await tick()

    expect(wechatApi.sendText).not.toHaveBeenCalled()
    expect(loadSentLedger(ACCOUNT, NOW).friendAccepts).toHaveLength(1)
    expect(records('friend_welcome_skipped')).toHaveLength(1)
    expect(records('friend_welcome_skipped')[0]).toMatchObject({
      result: 'skipped',
      reason: 'no_direct_thread',
      dedupeKey: 'friend-welcome-skip:req-2',
    })
  })

  it('stays out of the way while B5 is off or blank', async () => {
    await start(document => { document.rules.B5 = { enabled: true, text: '   ' } })
    pending = [item('req-2', 'wxid_b')]

    await tick()
    await tick()

    expect(wechatApi.listThreads).not.toHaveBeenCalled()
    expect(wechatApi.sendText).not.toHaveBeenCalled()
    expect(records('friend_accept')).toHaveLength(1)
  })

  it('is never attempted for a request that was not accepted', async () => {
    await start(document => { document.rules.B5 = { enabled: true, text: WELCOME } })
    pending = [item('req-2', 'wxid_b')]
    vi.mocked(wechatApi.acceptFriendRequest).mockImplementation(async () => operation('failed'))

    await tick()
    await tick()

    expect(wechatApi.listThreads).not.toHaveBeenCalled()
    expect(wechatApi.sendText).not.toHaveBeenCalled()
    expect(loadSentLedger(ACCOUNT, NOW).friendAccepts).toEqual([])
  })

  it('does not ask for threads while B5 is off', async () => {
    await start()
    pending = [item('req-2', 'wxid_b')]
    vi.mocked(wechatApi.listThreads).mockImplementation(async () => ({ items: [directThread('wxid_b')] }))

    await tick()
    await tick()

    expect(wechatApi.listThreads).not.toHaveBeenCalled()
    expect(wechatApi.sendText).not.toHaveBeenCalled()
    expect(loadSentLedger(ACCOUNT, NOW).friendAccepts).toHaveLength(1)
  })
})

describe('one scan in call order', () => {
  it('goes list, preflight, accept, poll and then the ledger', async () => {
    await start()
    pending = [item('req-9', 'wxid_new')]

    await tick()

    expect(readsFor(ACCOUNT)).toBe(2)
    expect(preflightedUsernames()).toEqual(['wxid_new'])
    expect(acceptedUsernames()).toEqual(['wxid_new'])
    expect(vi.mocked(wechatApi.getOperation).mock.calls.map(call => call[1])).toEqual(['op-accept-1'])
    expect(loadSentLedger(ACCOUNT, NOW).friendAccepts).toHaveLength(1)

    // The audit trail is the whole story of the request, and the only identity
    // it carries is the applicant username.
    const stored = JSON.parse(window.localStorage.getItem(autoRecordsStorageKey(ACCOUNT)) ?? '{}') as {
      records?: AutoRecord[]
    }
    expect((stored.records ?? []).map(record => record.action)).toEqual(['friend_accept'])
    expect((stored.records ?? []).map(record => record.objectId)).toEqual(['wxid_new'])
    expect((stored.records ?? []).every(record => record.type === 'friend_request')).toBe(true)
  })
})
