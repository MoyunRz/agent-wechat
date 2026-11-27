/**
 * Tests for the friend-accept dimension of the send ledger (architect C8.14,
 * PRD 6.7 B6/B7).
 *
 * `recordFriendAccept` exists because an applicant is not a contact yet: there is
 * no thread id, customer wxid or `@chatroom` id at accept time, and `recordSend`
 * returns silently when its `threadId` is empty. These tests cover the shape that
 * follows from that — a writer with no thread argument, its own account-wide
 * bucket, the shared 24-hour retention and capacity rules, and the guarantee that
 * an accept never enters the four reply-frequency arrays `sentScopes` returns.
 */

import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import {
  SENT_BUCKET_LIMIT,
  SENT_DOCUMENT_LIMIT,
  clearSentLedger,
  loadSentLedger,
  recordFriendAccept,
  recordSend,
  sentLedgerStorageKey,
  sentScopes,
} from './support-sent-ledger'
import { wechatApi } from './api'
import { ensureSupportAuto, noteSupportAutoIncoming, stopSupportAuto, wakeSupportAuto } from './support-auto'
import { refreshSupportAiConfig, resetSupportAiConfig } from './support-ai-config'
import { defaultSupportRulesDocument, saveSupportRules } from './support-rules'
import { loadAutoRecords } from './support-records'
import { updateSupportThread } from './support'

const ACCOUNT = 'ledger-test-account'
const OTHER = 'ledger-other-account'
const NOW = Date.parse('2026-11-27T10:00:00.000Z')
const DAY = 24 * 60 * 60 * 1000

const DIRECT_TARGET = { threadId: 'wxid_direct', customerWxid: 'wxid_direct' }
const GROUP_TARGET = { threadId: '@chatroom-a', groupId: '@chatroom-a' }

/** A direct thread the automation can actually reach a decision on. */
const AUTO_THREAD = 'wxid_gap_customer'
const SECOND = 1000

/**
 * A local `[start, end)` window that either contains the hour `now` falls in or
 * is guaranteed to miss it, so a gate can be forced on or off without depending
 * on the machine's timezone. The miss case sits twelve hours away, which cannot
 * wrap across midnight into the current hour.
 */
function hourWindow(now: number, mode: 'covers' | 'misses'): { start: string, end: string } {
  const hour = new Date(now).getHours()
  const start = mode === 'covers' ? hour : (hour + 12) % 24
  const end = (start + 1) % 24
  return { start: `${String(start).padStart(2, '0')}:00`, end: `${String(end).padStart(2, '0')}:00` }
}

async function flushMicrotasks(): Promise<void> {
  for (let index = 0; index < 32; index += 1)
    await Promise.resolve()
}

/**
 * Arm the automatic reply path: an enabled account, a marked AI-mode thread, a
 * configured upstream and one neutral inbound text message waiting at `at`.
 * `configure` is the only place the rule document is written, so a caller can
 * move a single gate without its settings being overwritten afterwards.
 */
async function armAutomation(
  at: number,
  configure: (doc: ReturnType<typeof defaultSupportRulesDocument>) => void = () => {},
  sendState: 'accepted' | 'needs_review' = 'accepted',
): Promise<void> {
  vi.spyOn(wechatApi, 'aiChatCompletions').mockResolvedValue(new Response(JSON.stringify({
    choices: [{ message: { content: 'A safe reply' } }],
  }), { headers: { 'content-type': 'application/json' } }))
  vi.spyOn(wechatApi, 'sendText').mockResolvedValue({
    id: 'send-1', accountId: ACCOUNT, destination: AUTO_THREAD, state: sendState,
    clientId: 'client-1', serverId: 'server-1', errorCode: null,
    createdAt: new Date(at).toISOString(),
  } as never)
  vi.spyOn(wechatApi, 'getAiConfig').mockResolvedValue({
    baseUrl: 'https://ai.example.test',
    models: ['test-model'],
    model: 'test-model',
    reasoning: '',
    keyConfigured: true,
    updatedAt: null,
  })
  vi.spyOn(wechatApi, 'getSend').mockResolvedValue({
    id: 'send-1', accountId: ACCOUNT, destination: AUTO_THREAD, state: sendState,
    clientId: 'client-1', serverId: 'server-1', errorCode: null,
    createdAt: new Date(at).toISOString(),
  } as never)
  await refreshSupportAiConfig(ACCOUNT)
  vi.spyOn(wechatApi, 'listMessages').mockResolvedValue({
    items: [{
      id: 'msg-1',
      accountId: ACCOUNT,
      threadId: AUTO_THREAD,
      serverId: null,
      senderId: AUTO_THREAD,
      type: 1,
      direction: 'incoming',
      body: '请问你们的套餐有哪些',
      createdAt: new Date(at).toISOString(),
      version: '1',
    }],
  } as never)

  const doc = defaultSupportRulesDocument()
  doc.masterEnabled = true
  doc.rules.A1 = true
  doc.rules.A2 = 'immediate'
  configure(doc)
  saveSupportRules(ACCOUNT, doc)
  updateSupportThread(ACCOUNT, AUTO_THREAD, { marked: true, mode: 'ai' })
  ensureSupportAuto(ACCOUNT)
  vi.setSystemTime(at)
  noteSupportAutoIncoming({
    accountId: ACCOUNT,
    threadId: AUTO_THREAD,
    threadName: 'Gap Customer',
    messageId: 'msg-1',
    at,
  })
  wakeSupportAuto()
  await flushMicrotasks()
}

/** The reason the display record carries for the decision just taken. */
function decidedReason(): string | undefined {
  return loadAutoRecords(ACCOUNT)[0]?.reason
}

beforeEach(() => {
  vi.useFakeTimers()
  vi.setSystemTime(NOW)
  window.localStorage.clear()
})

afterEach(() => {
  stopSupportAuto()
  resetSupportAiConfig()
  vi.restoreAllMocks()
  vi.useRealTimers()
  window.localStorage.clear()
})

/** Every stamp in the document, so a capacity test can bound the whole thing. */
function countAll(ledger: ReturnType<typeof loadSentLedger>): number {
  let total = ledger.account.length
    + ledger.accountGroups.length
    + ledger.friendAccepts.length
  for (const buckets of [ledger.threads, ledger.customers, ledger.groups]) {
    for (const stamps of Object.values(buckets))
      total += stamps.length
  }
  return total
}

function stored(): Record<string, unknown> {
  return JSON.parse(window.localStorage.getItem(sentLedgerStorageKey(ACCOUNT)) ?? '{}') as Record<string, unknown>
}

describe('friend-accept ledger', () => {
  it('records an accept with no threadId at all and keeps it out of the reply scopes', () => {
    expect(() => recordFriendAccept(ACCOUNT, NOW)).not.toThrow()

    const ledger = loadSentLedger(ACCOUNT, NOW)
    expect(ledger.friendAccepts).toEqual([NOW])
    // An accept is not a send: no reply-frequency array may see it, and the
    // send-only capacity buckets stay empty.
    expect(sentScopes(ACCOUNT, DIRECT_TARGET, NOW)).toEqual({
      threadSentAt: [],
      customerSentAt: [],
      groupSentAt: [],
      accountSentAt: [],
    })
    expect(sentScopes(ACCOUNT, GROUP_TARGET, NOW)).toEqual({
      threadSentAt: [],
      customerSentAt: [],
      groupSentAt: [],
      accountSentAt: [],
    })
    expect(ledger.account).toEqual([])
    expect(ledger.accountGroups).toEqual([])
  })

  it('needs_review writes nothing: this API takes no state, so only an accepted accept calls it', () => {
    // `recordFriendAccept` has no outcome parameter, so `queued`, `submitting`,
    // `failed`, `needs_review` and `cancelled` are all simply "not called". The
    // accepted-only rule is enforced at the W3 friend-accept call site, which is
    // the only place that decides whether to write here. `needs_review` is an
    // unknown outcome already handed to a person, so recording it would
    // double-count an accept that human then completes.
    expect(loadSentLedger(ACCOUNT, NOW).friendAccepts).toEqual([])

    // A send the automation did make must not spend the accept budget.
    recordSend({ accountId: ACCOUNT, threadId: 'wxid_direct', customerWxid: 'wxid_direct', at: NOW })
    expect(loadSentLedger(ACCOUNT, NOW).friendAccepts).toEqual([])

    recordFriendAccept(ACCOUNT, NOW)
    expect(loadSentLedger(ACCOUNT, NOW).friendAccepts).toEqual([NOW])
  })

  it('drops a stamp exactly at the 24-hour window and keeps one a millisecond inside it', () => {
    window.localStorage.setItem(sentLedgerStorageKey(ACCOUNT), JSON.stringify({
      version: 1,
      threads: {},
      customers: {},
      groups: {},
      accountGroups: [],
      account: [],
      friendAccepts: [NOW - DAY, NOW - DAY + 1],
    }))

    // `now - stamp < retentionMs` is the window boundary, so the exactly-24h-old
    // accept is outside it and the one a millisecond younger is inside.
    expect(loadSentLedger(ACCOUNT, NOW).friendAccepts).toEqual([NOW - DAY + 1])
    // Writing an already-expired accept is trimmed on read too, so it never
    // counts: the trim here runs before the append, exactly as `recordSend` does.
    recordFriendAccept(ACCOUNT, NOW - DAY)
    expect(loadSentLedger(ACCOUNT, NOW).friendAccepts).toEqual([NOW - DAY + 1])
  })

  it('caps the accept bucket at 500 entries, dropping the oldest accept first', () => {
    expect(() => {
      for (let index = 0; index <= SENT_BUCKET_LIMIT; index += 1)
        recordFriendAccept(ACCOUNT, NOW + index)
    }).not.toThrow()

    const ledger = loadSentLedger(ACCOUNT, NOW + SENT_BUCKET_LIMIT)
    expect(ledger.friendAccepts).toHaveLength(SENT_BUCKET_LIMIT)
    expect(ledger.friendAccepts[0]).toBe(NOW + 1)
    expect(ledger.friendAccepts.at(-1)).toBe(NOW + SENT_BUCKET_LIMIT)
  })

  it('caps the whole document at 5000 stamps and evicts the oldest sends before the accepts', () => {
    const threads: Record<string, number[]> = {}
    for (let bucket = 0; bucket < 26; bucket += 1) {
      const stamps: number[] = []
      for (let index = 0; index < 300; index += 1)
        stamps.push(NOW - 20_000 + bucket * 300 + index)
      threads[`thread-${bucket}`] = stamps
    }
    const friendAccepts: number[] = []
    for (let index = 0; index < 400; index += 1)
      friendAccepts.push(NOW - 400 + index)
    const threadSeeds = Object.values(threads).flat().sort((left, right) => left - right)
    // 7800 send stamps plus 400 accepts: already past the document ceiling.
    expect(threadSeeds.length + friendAccepts.length).toBeGreaterThan(SENT_DOCUMENT_LIMIT)
    window.localStorage.setItem(sentLedgerStorageKey(ACCOUNT), JSON.stringify({
      version: 1,
      threads,
      customers: {},
      groups: {},
      accountGroups: [],
      account: [],
      friendAccepts,
    }))

    expect(() => recordFriendAccept(ACCOUNT, NOW)).not.toThrow()

    const ledger = loadSentLedger(ACCOUNT, NOW)
    expect(countAll(ledger)).toBeLessThanOrEqual(SENT_DOCUMENT_LIMIT)
    // The newest accept survived, and nothing else in its bucket was lost: every
    // send stamp is older, so eviction took from the send side.
    expect(ledger.friendAccepts).toHaveLength(401)
    expect(ledger.friendAccepts.at(-1)).toBe(NOW)
    expect(ledger.friendAccepts[0]).toBe(NOW - 400)
    const survivingThreads = Object.values(ledger.threads).flat().sort((left, right) => left - right)
    expect(survivingThreads.length).toBeGreaterThan(0)
    // What is left is exactly the newest slice of what was seeded: the globally
    // oldest stamps are the ones that went.
    expect(survivingThreads).toEqual(threadSeeds.slice(threadSeeds.length - survivingThreads.length))
    expect(ledger.threads['thread-0']).toBeUndefined()
  })

  it('swallows storage failures and reads a blocked store as an empty ledger', () => {
    // Seed a document a blocked read must not be able to see.
    window.localStorage.setItem(sentLedgerStorageKey(ACCOUNT), JSON.stringify({
      version: 1,
      threads: {},
      customers: {},
      groups: {},
      accountGroups: [],
      account: [],
      friendAccepts: [NOW - 5],
    }))

    vi.spyOn(Storage.prototype, 'getItem').mockImplementation(function (this: Storage) {
      throw new DOMException('Storage access blocked', 'SecurityError')
    })
    expect(() => recordFriendAccept(ACCOUNT, NOW)).not.toThrow()
    expect(loadSentLedger(ACCOUNT, NOW).friendAccepts).toEqual([])

    vi.restoreAllMocks()
    // The write went through against a ledger read as empty, so only the new
    // stamp is stored and the unreachable older one is gone.
    expect(stored().friendAccepts).toEqual([NOW])

    vi.spyOn(Storage.prototype, 'setItem').mockImplementation(function (this: Storage) {
      throw new DOMException('Storage quota exceeded', 'QuotaExceededError')
    })
    expect(() => recordFriendAccept(ACCOUNT, NOW + 1)).not.toThrow()
    vi.restoreAllMocks()
    expect(loadSentLedger(ACCOUNT, NOW + 1).friendAccepts).toEqual([NOW])
  })

  it('keeps accepts per account', () => {
    recordFriendAccept(ACCOUNT, NOW)
    recordFriendAccept(OTHER, NOW + 5)

    expect(loadSentLedger(ACCOUNT, NOW + 5).friendAccepts).toEqual([NOW])
    expect(loadSentLedger(OTHER, NOW + 5).friendAccepts).toEqual([NOW + 5])
    expect(loadSentLedger('ledger-never-used', NOW + 5).friendAccepts).toEqual([])

    clearSentLedger(ACCOUNT)
    expect(loadSentLedger(ACCOUNT, NOW + 5).friendAccepts).toEqual([])
    expect(loadSentLedger(OTHER, NOW + 5).friendAccepts).toEqual([NOW + 5])
  })

  it('repairs damaged JSON to a document that carries an empty accept bucket', () => {
    window.localStorage.setItem(sentLedgerStorageKey(ACCOUNT), '{broken')

    const healed = {
      version: 1,
      threads: {},
      customers: {},
      groups: {},
      accountGroups: [],
      account: [],
      friendAccepts: [],
    }
    expect(loadSentLedger(ACCOUNT, NOW)).toEqual(healed)
    // The repair write stores the new shape, so the next read sees the bucket.
    expect(stored()).toEqual(healed)

    recordFriendAccept(ACCOUNT, NOW)
    expect(loadSentLedger(ACCOUNT, NOW).friendAccepts).toEqual([NOW])
  })

  it('reads a legacy document without an accept bucket as empty, not as damaged', () => {
    window.localStorage.setItem(sentLedgerStorageKey(ACCOUNT), JSON.stringify({
      version: 1,
      threads: { 'wxid_direct': [NOW - 1_000] },
      customers: {},
      groups: {},
      accountGroups: [],
      account: [NOW - 1_000],
    }))

    expect(loadSentLedger(ACCOUNT, NOW).friendAccepts).toEqual([])
    recordFriendAccept(ACCOUNT, NOW)
    const ledger = loadSentLedger(ACCOUNT, NOW)
    expect(ledger.friendAccepts).toEqual([NOW])
    // The pre-existing send buckets are carried through untouched.
    expect(ledger.threads['wxid_direct']).toEqual([NOW - 1_000])
    expect(ledger.account).toEqual([NOW - 1_000])
  })

  it('takes no threadId and no timestamp: the stamp falls back to the system clock', () => {
    expect(() => recordFriendAccept(ACCOUNT)).not.toThrow()
    expect(loadSentLedger(ACCOUNT, NOW).friendAccepts).toEqual([NOW])

    // A blank account id writes nothing, and a non-finite timestamp falls back.
    recordFriendAccept('', NOW)
    expect(window.localStorage.getItem(sentLedgerStorageKey(''))).toBeNull()
    recordFriendAccept(ACCOUNT, Number.NaN)
    expect(loadSentLedger(ACCOUNT, NOW).friendAccepts).toEqual([NOW, NOW])
  })

  it('keeps an accept inside the rolling 24-hour window until it ages out', () => {
    const acceptedAt = NOW - DAY + 1
    recordFriendAccept(ACCOUNT, acceptedAt)

    expect(loadSentLedger(ACCOUNT, NOW - 1).friendAccepts).toEqual([acceptedAt])
    expect(loadSentLedger(ACCOUNT, NOW).friendAccepts).toEqual([acceptedAt])
    // One millisecond short of 24 hours it still counts; at exactly 24 hours it
    // is gone, which is the same boundary B6 and B7 read out of this list.
    expect(loadSentLedger(ACCOUNT, acceptedAt + DAY - 1).friendAccepts).toEqual([acceptedAt])
    expect(loadSentLedger(ACCOUNT, acceptedAt + DAY).friendAccepts).toEqual([])
  })
})

describe('per-bucket capacity of the send ledger', () => {
  // W2 case L-6: the 500-stamp ceiling was only ever asserted for a `threads`
  // bucket, so the two group buckets could have grown unbounded without a test
  // noticing. A single group target fills `groups`, `accountGroups` and
  // `threads` with the same stamps, which is what the ceiling has to hold for.
  it('caps the account group bucket at 500 entries, dropping the oldest group send first', () => {
    expect(() => {
      for (let index = 0; index <= SENT_BUCKET_LIMIT; index += 1)
        recordSend({ accountId: ACCOUNT, ...GROUP_TARGET, at: NOW + index })
    }).not.toThrow()

    const last = NOW + SENT_BUCKET_LIMIT
    const ledger = loadSentLedger(ACCOUNT, last)
    expect(ledger.accountGroups).toHaveLength(SENT_BUCKET_LIMIT)
    expect(ledger.accountGroups[0]).toBe(NOW + 1)
    expect(ledger.accountGroups.at(-1)).toBe(last)
    // C9 reads this scope, so the ceiling is what bounds the account-wide count.
    expect(sentScopes(ACCOUNT, GROUP_TARGET, last).accountSentAt).toHaveLength(SENT_BUCKET_LIMIT)
  })

  it('caps a single group bucket at 500 entries while the other buckets keep counting', () => {
    for (let index = 0; index <= SENT_BUCKET_LIMIT; index += 1)
      recordSend({ accountId: ACCOUNT, ...GROUP_TARGET, at: NOW + index })

    const last = NOW + SENT_BUCKET_LIMIT
    const ledger = loadSentLedger(ACCOUNT, last)
    expect(ledger.groups['@chatroom-a']).toHaveLength(SENT_BUCKET_LIMIT)
    expect(ledger.groups['@chatroom-a'][0]).toBe(NOW + 1)
    // C8 reads the per-group scope, so the same ceiling bounds that layer too.
    expect(sentScopes(ACCOUNT, GROUP_TARGET, last).groupSentAt).toHaveLength(SENT_BUCKET_LIMIT)
    // `account` is the capacity/eviction list: it takes the same 500 ceiling and
    // still holds one stamp per group send, direct or not.
    expect(ledger.account).toHaveLength(SENT_BUCKET_LIMIT)
    expect(countAll(ledger)).toBeLessThanOrEqual(SENT_DOCUMENT_LIMIT)
  })

  it('keeps direct sends out of the capped group buckets when both are full', () => {
    for (let index = 0; index <= SENT_BUCKET_LIMIT; index += 1)
      recordSend({ accountId: ACCOUNT, ...GROUP_TARGET, at: NOW + index })
    const last = NOW + SENT_BUCKET_LIMIT

    // A direct send on top of a full group ledger must not displace a group stamp
    // from the C9 feed, and must not appear in it either.
    recordSend({ accountId: ACCOUNT, ...DIRECT_TARGET, at: last + 1 })
    const ledger = loadSentLedger(ACCOUNT, last + 1)
    expect(ledger.accountGroups).toHaveLength(SENT_BUCKET_LIMIT)
    expect(ledger.accountGroups).not.toContain(last + 1)
    expect(ledger.threads['wxid_direct']).toEqual([last + 1])
    expect(sentScopes(ACCOUNT, DIRECT_TARGET, last + 1).accountSentAt).toHaveLength(SENT_BUCKET_LIMIT)
  })
})

describe('decision records of the automatic reply path', () => {
  // W2 case L-15: `dueDecision` writes these reasons, and until now not one of
  // them was asserted anywhere, so the operator-facing wording rendered by
  // `SupportRecordsPanel` ('达到发送频次上限', '安静时段，等待人工处理', '非工作时段')
  // had no regression guard. They live in this file because
  // `src/support-auto.test.ts` is owned by the in-flight slice/w2-case-audit
  // branch, and writing there would collide with it.

  it('records over_frequency when the thread hour ceiling is already spent', async () => {
    // Five accepted sends inside the last hour fill the per-thread layer, which
    // `checkFrequency` reads out of the ledger's `threads` bucket.
    for (let index = 0; index < 5; index += 1)
      recordSend({ accountId: ACCOUNT, threadId: AUTO_THREAD, customerWxid: AUTO_THREAD, at: NOW - index * SECOND })

    await armAutomation(NOW, doc => {
      doc.rules.A9 = { enabled: false, start: '22:00', end: '08:00' }
      doc.rules.A10 = 5
    })

    expect(decidedReason()).toBe('over_frequency')
    expect(wechatApi.aiChatCompletions).not.toHaveBeenCalled()
    expect(wechatApi.sendText).not.toHaveBeenCalled()
  })

  it('records quiet_hours while the do-not-disturb window covers the clock', async () => {
    await armAutomation(NOW, doc => {
      doc.rules.A9 = { enabled: true, ...hourWindow(NOW, 'covers') }
    })

    expect(decidedReason()).toBe('quiet_hours')
    expect(wechatApi.aiChatCompletions).not.toHaveBeenCalled()
    expect(wechatApi.sendText).not.toHaveBeenCalled()
  })

  it('records outside_work_hours when the work-hours window misses the clock', async () => {
    await armAutomation(NOW, doc => {
      doc.rules.A9 = { enabled: false, start: '22:00', end: '08:00' }
      doc.rules.A8 = { enabled: true, ...hourWindow(NOW, 'misses') }
    })

    expect(decidedReason()).toBe('outside_work_hours')
    expect(wechatApi.aiChatCompletions).not.toHaveBeenCalled()
    expect(wechatApi.sendText).not.toHaveBeenCalled()
  })

  it('reaches a send outcome when neither time window blocks it', async () => {
    // Guards the two window cases above: if both gates always blocked, their
    // assertions would pass for the wrong reason. This one moves past Steps 5
    // and 6 and lands on the send path instead.
    await armAutomation(NOW, doc => {
      doc.rules.A9 = { enabled: true, ...hourWindow(NOW, 'misses') }
      doc.rules.A8 = { enabled: true, ...hourWindow(NOW, 'covers') }
    })

    expect(decidedReason()).toBe('sent')
    expect(wechatApi.sendText).toHaveBeenCalledTimes(1)
    expect(loadSentLedger(ACCOUNT, NOW).threads[AUTO_THREAD]).toEqual([NOW])
  })

  it('records needs_review when the daemon parks the intent for a human', async () => {
    await armAutomation(NOW, () => {}, 'needs_review')

    expect(decidedReason()).toBe('needs_review')
    expect(loadAutoRecords(ACCOUNT)[0]).toMatchObject({ reason: 'needs_review', result: 'failed' })
    expect(wechatApi.sendText).toHaveBeenCalledTimes(1)
    // A parked intent was never accepted, so it must not spend the frequency
    // ledger (C2.5: only the terminal `accepted` state writes one entry).
    expect(loadSentLedger(ACCOUNT, NOW).threads[AUTO_THREAD] ?? []).toEqual([])
  })

  it('records duplicate_intent when the same message is replayed after a send', async () => {
    await armAutomation(NOW)
    expect(decidedReason()).toBe('sent')

    // The replay regenerates before step 10, so the completion mock has to hand
    // out a fresh Response: a body can only be consumed once.
    vi.mocked(wechatApi.aiChatCompletions).mockImplementation(async () => new Response(JSON.stringify({
      choices: [{ message: { content: 'A safe reply' } }],
    }), { headers: { 'content-type': 'application/json' } }))
    // Replaying the same message id after the per-thread pacing interval keeps
    // the stable idempotency key unchanged, so step 10 refuses a second send.
    const replayAt = NOW + 31 * SECOND
    vi.setSystemTime(replayAt)
    noteSupportAutoIncoming({
      accountId: ACCOUNT,
      threadId: AUTO_THREAD,
      threadName: 'Gap Customer',
      messageId: 'msg-1',
      at: replayAt,
    })
    wakeSupportAuto()
    await flushMicrotasks()

    expect(decidedReason()).toBe('duplicate_intent')
    expect(loadAutoRecords(ACCOUNT)[0]).toMatchObject({ reason: 'duplicate_intent', result: 'skipped' })
    expect(wechatApi.sendText).toHaveBeenCalledTimes(1)
    expect(loadSentLedger(ACCOUNT, replayAt).threads[AUTO_THREAD]).toEqual([NOW])
  })
})
