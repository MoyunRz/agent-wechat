/**
 * Tests for the W4 stage-1 group module: the gate core `decideGroupArrival`, the
 * group view of the shared send ledger, and the isolation boundaries that keep a
 * group arrival out of the direct auto-reply pipeline.
 *
 * Send accounting is asserted bucket by bucket in the one shared ledger document
 * (`support-sent-ledger.ts`): a group send has to land in the group scopes and
 * nowhere else, above all not in the customer buckets. This module's own runtime
 * document keeps only the keyword holds and the C6 question watermarks.
 *
 * Every clock is a fixed constant passed in explicitly, so no case reads real time.
 * The engine and the API client are mocked: importing the module must register
 * exactly one seam, and no case may reach a send.
 */

import { readdirSync, readFileSync } from 'node:fs'
import { dirname, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { defaultSupportRules, defaultSupportRulesDocument, saveSupportRules, setMasterEnabled } from './support-rules'
import type { SupportRules, SupportRulesDocument } from './support-rules'
import { clearHumanMessage, humanAtStorageKey, lastHumanAt, recordHumanMessage } from './support-human-at'
import { getAutoRecordsSnapshot } from './support-records'
import { SENT_LEDGER_VERSION, clearSentLedger, loadSentLedger, sentLedgerStorageKey } from './support-sent-ledger'
import type { SentLedgerDocument } from './support-sent-ledger'
import { supportEligible } from './support'
import type { Message } from './types'
import type { GroupArrivalInput, GroupArrivalScopes, GroupDedupEntry, GroupRejectReason } from './support-group-auto'
import * as groupAuto from './support-group-auto'
import { wechatApi } from './api'

/**
 * Registration history the test owns. Vitest clears a mock's call list between
 * tests, so the seam captured at import time is recorded in this array instead of
 * read back from the mock afterwards.
 */
const engine = vi.hoisted(() => {
  const registrations: unknown[] = []
  return { registrations, register: vi.fn((seam: unknown) => { registrations.push(seam) }) }
})
vi.mock('./store/engine', () => ({ registerSupportGroupAuto: engine.register }))
vi.mock('./api', () => ({ wechatApi: { listMessages: vi.fn(), sendText: vi.fn() } }))

/**
 * Call capture for the shared ledger's single write exit. The group module must
 * record a send exactly once per accepted send and must never name a customer, so
 * the real implementation still runs and only the arguments are recorded.
 */
const sentLedger = vi.hoisted(() => ({ recordSend: [] as Array<{ input: Record<string, unknown>, now: number | undefined }> }))
vi.mock('./support-sent-ledger', async importOriginal => {
  const actual = await importOriginal<typeof import('./support-sent-ledger')>()
  return {
    ...actual,
    recordSend: (input: Parameters<typeof actual.recordSend>[0], now?: number) => {
      sentLedger.recordSend.push({ input: input as unknown as Record<string, unknown>, now })
      return actual.recordSend(input, now)
    },
  }
})

/** Every send the module handed to the shared ledger, oldest call first. */
const sendCalls = (): Array<{ input: Record<string, unknown>, now: number | undefined }> => sentLedger.recordSend

type SeamInput = {
  accountId: string
  threadId: string
  threadName: string
  messageId: string
  at: number
  accountName?: string
  messageType?: number
  text?: string
}
type HumanSendInput = { accountId: string, threadId: string, at: number }
type Seam = {
  noteIncoming: (input: SeamInput) => void
  noteHumanSend: (input: HumanSendInput) => void
  isOwnSend: (input: { accountId: string, threadId: string, messageId: string }) => boolean
  noteSendUpdate: (intent: Record<string, unknown>) => void
}

/** The seam the module installed for itself at import time. */
const importRegistrations = engine.registrations.length
const importSeam = engine.registrations[0] as Seam | undefined
const latestSeam = (): Seam => engine.registrations.at(-1) as Seam

/** Fixed decision clock: 2026-11-27T10:00:00Z. */
const NOW = Date.parse('2026-11-27T10:00:00.000Z')
const MINUTE = 60 * 1000
const ACCOUNT = 'acct-group'
const GROUP = '5801234567@chatroom'

/** One ISO timestamp offset from the fixed clock, in minutes. */
const stampAt = (minutesOffset: number): string => new Date(NOW + minutesOffset * MINUTE).toISOString()

/** A C2 row with otherwise sane defaults. */
function groupRow(overrides: Partial<SupportRules['C2'][number]> = {}) {
  return { id: GROUP, name: 'Support group', selected: true, mode: 'follow' as const, prompt: '', range: 'mentions_self' as const, ...overrides }
}

/** A document that passes every switch unless a case says otherwise. */
function docWith(rulesPatch: Partial<SupportRules> = {}, patch: Partial<SupportRulesDocument> = {}): SupportRulesDocument {
  return {
    ...defaultSupportRulesDocument(),
    masterEnabled: true,
    everEnabled: true,
    ...patch,
    rules: { ...defaultSupportRules(), C1: true, C2: [groupRow()], C3: 'mentions_self', ...rulesPatch },
  }
}

/** An incoming text message that mentions this account. */
function messageStub(overrides: Partial<Message> = {}): Message {
  return {
    id: 'msg-1',
    accountId: ACCOUNT,
    threadId: GROUP,
    serverId: 'srv-1',
    senderId: 'wxid_visitor',
    type: 1,
    direction: 'incoming',
    body: 'How do I request a refund?',
    createdAt: stampAt(-1),
    version: 'v1',
    mentions: { state: 'known', userIds: [], self: true, all: false },
    ...overrides,
  }
}

/** An empty decision input: no group send, no answered question. */
const emptyScopes = (): GroupArrivalScopes => ({ groupSentAt: [], accountGroupSentAt: [], dedup: {} })

/** Write a whole shared-ledger document, so one case can fill exactly one bucket. */
function seedSentLedger(accountId: string, patch: Partial<SentLedgerDocument>): void {
  const document: SentLedgerDocument = {
    version: SENT_LEDGER_VERSION,
    threads: {},
    customers: {},
    groups: {},
    accountGroups: [],
    account: [],
    friendAccepts: [],
    ...patch,
  }
  window.localStorage.setItem(sentLedgerStorageKey(accountId), JSON.stringify(document))
}

/**
 * Seed `count` send stamps into exactly one shared group bucket, then read the pair
 * back through the module's own view. C8 and C9 are filled one at a time so a case
 * that expects `limited_account` cannot first trip the group ceiling, and the read
 * goes through `groupSentScopes`, so the test proves the shared ledger is the source.
 */
function filledScopes(scope: 'group' | 'account', count: number, accountId = ACCOUNT, groupId = GROUP): GroupArrivalScopes {
  const stamps = Array.from({ length: count }, (_, index) => NOW - (index + 1) * MINUTE)
  seedSentLedger(accountId, scope === 'group' ? { groups: { [groupId]: stamps } } : { accountGroups: stamps })
  return { ...groupAuto.groupSentScopes(accountId, groupId, NOW), dedup: {} }
}

type GateCase = {
  /** Case label only; never reaches the decision. */
  name?: string
  doc?: SupportRulesDocument
  groupId?: string
  message?: Message | null
  /** Decision scopes, already read from the shared ledger or hand-made for C6. */
  scopes?: GroupArrivalScopes
  /** Fill one shared group bucket with this many stamps before the decision. */
  seeded?: { scope: 'group' | 'account', count: number }
  /** Seed this group's human anchor at this stamp before the decision. */
  humanAt?: number
  mentionsKnown?: boolean
  ackAccount?: boolean
  ackGroup?: boolean
  now?: number
  reason?: GroupRejectReason
}

/** Drop the two authorities' rows so one decision cannot inherit the last one's state. */
const resetGroupState = (): void => {
  window.localStorage.removeItem(groupAuto.groupAutoRuntimeStorageKey(ACCOUNT))
  window.localStorage.removeItem(humanAtStorageKey(ACCOUNT))
  // The shared ledger is the send account of record; a case only sees what it seeds.
  clearSentLedger(ACCOUNT)
  clearSentLedger('acct-group-other')
  clearSentLedger('acct-other')
  sentLedger.recordSend.splice(0)
}

/** Decide against whatever the two authorities currently hold: no reset, no seed. */
const decideRaw = (input: Partial<GroupArrivalInput> = {}) => groupAuto.decideGroupArrival({
  doc: docWith(),
  accountId: ACCOUNT,
  groupId: GROUP,
  message: messageStub(),
  now: NOW,
  scopes: emptyScopes(),
  ...input,
})

/** One isolated gate case: clear the authorities, seed the anchor the case asks for. */
const decide = (input: Omit<GateCase, 'name' | 'reason'> = {}): ReturnType<typeof groupAuto.decideGroupArrival> => {
  const { humanAt, seeded, ...gate } = input
  resetGroupState()
  // Seed after the reset, so the fill is what the gate then reads back.
  if (seeded)
    gate.scopes = filledScopes(seeded.scope, seeded.count)
  if (typeof humanAt === 'number')
    recordHumanMessage({ accountId: ACCOUNT, threadId: GROUP, at: humanAt })
  return decideRaw(gate)
}

/** One incoming message whose text contains the configured hand-to-human keyword. */
const keywordMessage = (body = '我要退款，马上'): Message => messageStub({ body })

/** Drive the C7-c keyword hold for one account through the gate itself. */
const holdGroup = (groupId = GROUP, accountId = ACCOUNT): void => {
  decideRaw({ accountId, groupId, message: keywordMessage() })
}

/** Let one engine callback finish its message read. */
const flush = async (): Promise<void> => {
  for (let index = 0; index < 4; index += 1)
    await Promise.resolve()
}

/**
 * Every non-test TypeScript source under `dir`, returned as paths relative to
 * `dir`. Used by the source-scanning sentinels, which read shipped code rather
 * than behaviour so a new write path cannot slip in unnoticed.
 */
function nonTestSourceFiles(dir: string, prefix = ''): string[] {
  const found: string[] = []
  for (const entry of readdirSync(resolve(dir, prefix), { withFileTypes: true })) {
    const relative = prefix === '' ? entry.name : `${prefix}/${entry.name}`
    if (entry.isDirectory())
      found.push(...nonTestSourceFiles(dir, relative))
    else if (/\.tsx?$/.test(entry.name) && !entry.name.includes('.test.'))
      found.push(relative)
  }
  return found
}

beforeEach(() => {
  window.localStorage.clear()
  groupAuto.__groupAutoPendingForTests.splice(0)
  vi.mocked(wechatApi.listMessages).mockReset()
  vi.mocked(wechatApi.sendText).mockReset()
})

describe('module isolation', () => {
  it('never references the direct auto-reply pipeline or sends', () => {
    const here = dirname(fileURLToPath(import.meta.url))
    const source = readFileSync(resolve(here, 'support-group-auto.ts'), 'utf8')
    expect(source).not.toMatch(/noteSupportAutoIncoming/)
    expect(source).not.toMatch(/noteSupportGroupAutoIncoming/)
    expect(source).not.toMatch(/updateSupportThread/)
    expect(source).not.toMatch(/from ['"]\.[^'"]*support-auto['"]/)
    // C13: the shared ledger is the one frequency account of record, so the group
    // module must reach it by name — both the writer and the reader are imported,
    // and the ledger's account-wide clear stays out of a module that does not own it.
    expect(source).toMatch(/import\s*\{[^}]*\brecordSend\b[^}]*\}\s*from\s*['"]\.\/support-sent-ledger['"]/)
    expect(source).toMatch(/import\s*\{[^}]*\bsentScopes\b[^}]*\}\s*from\s*['"]\.\/support-sent-ledger['"]/)
    // Reading the whole document or clearing the account-wide ledger are not this
    // module's business: `clearGroupLedger` only drops its own runtime bytes.
    expect(source).not.toMatch(/\bloadSentLedger\s*\(|\bclearSentLedger\s*\(/)
    // The second frequency account is gone: no private group-ledger prefix, key,
    // document or storage read survives anywhere in the shipped source.
    for (const pattern of [/support-group-sends/, /groupLedgerStorageKey/, /GroupSendLedger/, /loadGroupLedger/, /GROUP_LEDGER_VERSION/])
      expect(source).not.toMatch(pattern)
    // Stage 1's "never sends" pin is intentionally superseded by stage 3c.
    expect(source).not.toMatch(/rules\.A2\b|\.A2\b/)
    const sendCallSites = source.match(/wechatApi\.sendText\b/g) ?? []
    expect(sendCallSites).toHaveLength(1)
    expect(source.indexOf('wechatApi.sendText')).toBeGreaterThan(source.indexOf('async function evaluateIncoming('))
    expect(source).not.toMatch(/setInterval\s*\(/)
    const generateStart = source.indexOf('async function generateGroupReply(')
    const sleepStart = source.indexOf('function groupSendSleep(', generateStart)
    const sleepEnd = source.indexOf('function pollGroupSend(', sleepStart)
    expect(generateStart).toBeGreaterThan(-1)
    expect(sleepStart).toBeGreaterThan(generateStart)
    expect(sleepEnd).toBeGreaterThan(sleepStart)
    for (const match of source.matchAll(/setTimeout\s*\(/g)) {
      const timerIndex = match.index ?? -1
      expect(timerIndex >= generateStart && timerIndex < sleepStart || timerIndex >= sleepStart && timerIndex < sleepEnd).toBe(true)
    }
    // HARD RULE C3.2 plus contract C12.2-5: the group module writes the human anchor
    // from exactly one place — the seam's human-send entry point — and it never
    // widens that document. Every other call site would let a non-human path anchor
    // the pause, so the write is pinned to that one function body.
    const anchorWrites = source
      .split('\n')
      .filter(line => /\brecordHumanMessage\s*\(/.test(line) && !line.trimStart().startsWith('*'))
    expect(anchorWrites).toHaveLength(1)
    // One call, passing the validated ids and the engine's event stamp.
    expect(anchorWrites[0]?.trim()).toBe('recordHumanMessage({ accountId, threadId, at: input.at })')
    // The writer sits inside `noteGroupHumanSend`, which only the seam exposes.
    const writerStart = source.indexOf('function noteGroupHumanSend(')
    const writerEnd = source.indexOf('/** Install the group seam', writerStart)
    expect(writerStart).toBeGreaterThan(-1)
    expect(writerEnd).toBeGreaterThan(writerStart)
    expect(source.indexOf('recordHumanMessage({')).toBeGreaterThan(writerStart)
    expect(source.indexOf('recordHumanMessage({')).toBeLessThan(writerEnd)
    // Nothing else in the module touches the anchor: no direct store write, no
    // bulk clear, no invented second copy of "last human spoke".
    expect(source).not.toMatch(/HUMAN_AT_VERSION|HumanAtDocument/)
    expect(source).not.toMatch(/writeDocument|clearAllHumanAt|setItem\(humanAtStorageKey/)
    expect(source).not.toMatch(/lastGroupHumanAt|groupHumanAtAt|noteGroupHumanAt/)
    const exported = Object.keys(groupAuto).sort()
    expect(exported).not.toContain('noteSupportAutoIncoming')
    expect(exported).toEqual([
      'GROUP_MESSAGE_LIST_LIMIT',
      'GROUP_RUNTIME_VERSION',
      'MENTIONS_STATE_KNOWN',
      'MESSAGE_TYPE_TEXT',
      '__groupAutoPendingForTests',
      'clearGroupHumanHold',
      'clearGroupLedger',
      'decideGroupArrival',
      'groupAutoRuntimeStorageKey',
      'groupHumanHoldKeyword',
      'groupPauseState',
      'groupSentScopes',
      'installGroupAuto',
      'isGroupHumanHoldActive',
      'isOwnSend',
      'loadGroupAutoRuntime',
      'normalizeQuestionText',
      'noteSendUpdate',
      'recordGroupQuestion',
      'recordGroupSend',
      'recordOwnSendPending',
    ])
  })

  it('registers one seam with the incoming, human-send and local-send entry points', () => {
    expect(importRegistrations).toBe(1)
    expect(importSeam).toBeTruthy()
    // C12.2-5: the human anchor for a group has exactly one seam entry point, and it
    // is installed with the incoming one, so no second production path can appear.
    expect(Object.keys(importSeam ?? {})).toEqual(['noteIncoming', 'noteHumanSend', 'isOwnSend', 'noteSendUpdate'])
    expect(typeof importSeam?.noteHumanSend).toBe('function')
    expect(groupAuto.GROUP_MESSAGE_LIST_LIMIT).toBe(20)
    expect(groupAuto.MENTIONS_STATE_KNOWN).toBe('known')
    expect(groupAuto.MESSAGE_TYPE_TEXT).toBe(1)
    // C13: the private group ledger is gone, so its key helper and its shape version
    // no longer exist, and no `support-group-sends` bytes are ever written. Stamps
    // live only in the shared ledger, which is keyed by the account alone.
    expect(groupAuto).not.toHaveProperty('groupLedgerStorageKey')
    expect(groupAuto).not.toHaveProperty('loadGroupLedger')
    expect(groupAuto).not.toHaveProperty('GROUP_LEDGER_VERSION')
    groupAuto.recordGroupSend({ accountId: ACCOUNT, groupId: GROUP, at: NOW }, NOW)
    expect(Object.keys(window.localStorage)).toEqual([sentLedgerStorageKey(ACCOUNT)])
    expect(sentLedgerStorageKey(ACCOUNT)).not.toBe(groupAuto.groupAutoRuntimeStorageKey(ACCOUNT))
    // The runtime key is this module's own: not the ledger, not the anchor, not rules.
    expect(groupAuto.GROUP_RUNTIME_VERSION).toBe(1)
    expect(groupAuto.groupAutoRuntimeStorageKey(ACCOUNT)).toBe(`wx-support-group-auto-${ACCOUNT}`)
    expect(groupAuto.groupAutoRuntimeStorageKey(ACCOUNT)).not.toBe(humanAtStorageKey(ACCOUNT))
  })

  /**
   * Permanent sentinel for contract C11 clause 11: a group thread must never
   * reach the workbench `marked: true` state through any production path. Each
   * of the three checks below pins one half of that guarantee, so widening any
   * of them has to break this test deliberately.
   */
  it('keeps group threads out of the workbench marked state through every production path', () => {
    const srcDir = dirname(fileURLToPath(import.meta.url))

    // 1. The eligibility predicate is the gate, and it rejects both non-personal
    //    kinds while still accepting a direct thread.
    const account = { ownUsername: 'wxid_self' }
    for (const kindCase of [
      { kind: 'group', eligible: false },
      { kind: 'system', eligible: false },
      { kind: 'direct', eligible: true },
    ]) {
      const thread = { id: 'thread-1', peerId: 'wxid_visitor', kind: kindCase.kind }
      expect({ kind: kindCase.kind, eligible: supportEligible(thread, account) }).toEqual(kindCase)
    }

    // 2. `support.ts` is the only non-test module holding a `marked: true`
    //    literal, so the eligibility gate above guards the only door that exists.
    const sources = nonTestSourceFiles(srcDir)
    const markWriters = sources
      .filter(file => /marked:\s*true/.test(readFileSync(resolve(srcDir, file), 'utf8')))
      .sort()
    expect(markWriters).toEqual(['support.ts'])

    // 3. The single production caller of `markThread` sits behind two guards in
    //    the mark button, and the group module never touches that state at all.
    const button = readFileSync(resolve(srcDir, 'components/SupportMarkButton.tsx'), 'utf8')
    expect(button).not.toMatch(/marked:\s*true/)
    const markCall = button.indexOf('markThread(')
    const eligibilityGuard = button.indexOf('supportEligible(')
    const earlyReturn = button.search(/if\s*\(\s*!eligible\s*\)\s*return\s+null/)
    expect(markCall).toBeGreaterThan(-1)
    expect(eligibilityGuard).toBeGreaterThanOrEqual(0)
    expect(eligibilityGuard).toBeLessThan(markCall)
    expect(earlyReturn).toBeGreaterThanOrEqual(0)
    expect(earlyReturn).toBeLessThan(markCall)
    const groupSource = readFileSync(resolve(srcDir, 'support-group-auto.ts'), 'utf8')
    for (const symbol of ['markThread', 'updateSupportThread', 'marked'])
      expect(groupSource).not.toContain(symbol)
  })
})

describe('gate reasons', () => {
  /** Reject cases grouped by the stage of the chain that stops them. */
  const caseGroups: Array<{ title: string, cases: GateCase[] }> = [
    {
      title: 'switches',
      cases: [
        { name: 'master switch off', doc: docWith({}, { masterEnabled: false }), reason: 'master_off' },
        { name: 'C1 off while A1 is on', doc: docWith({ C1: false, A1: true }), reason: 'group_master_off' },
        { name: 'group missing from C2', doc: docWith({ C2: [] }), reason: 'group_unselected' },
        { name: 'C2 row not selected', doc: docWith({ C2: [groupRow({ selected: false })] }), reason: 'group_unselected' },
        { name: 'C2 row forced off', doc: docWith({ C2: [groupRow({ mode: 'off' })] }), reason: 'group_mode_off' },
      ],
    },
    {
      title: 'message evidence',
      cases: [
        { name: 'non-text message', message: messageStub({ type: 49 }), reason: 'not_text' },
        { name: 'no authoritative message', message: null, reason: 'not_text' },
        { name: 'outgoing message', message: messageStub({ direction: 'outgoing' }), reason: 'not_incoming' },
        { name: 'unknown mention state', message: messageStub({ mentions: { state: 'unknown', userIds: [], self: true, all: false } }), reason: 'mentions_unknown' },
        { name: 'missing mention field', message: messageStub({ mentions: undefined }), reason: 'mentions_unknown' },
        { name: 'seam reports the state unreadable', mentionsKnown: false, reason: 'mentions_unknown' },
      ],
    },
    {
      title: 'mention decision',
      cases: [
        { name: 'nobody addressed the account', message: messageStub({ mentions: { state: 'known', userIds: [], self: false, all: false } }), reason: 'no_mention' },
        {
          name: '@everyone range without confirmation',
          doc: docWith({ C2: [groupRow({ range: 'mentions_self_or_all' })] }),
          message: messageStub({ mentions: { state: 'known', userIds: [], self: true, all: false } }),
          reason: 'needs_ack',
        },
      ],
    },
    {
      title: 'protective guards',
      cases: [
        { name: 'human spoke in the group moments ago', humanAt: NOW - 30_000, reason: 'human_pause' },
        { name: 'keyword hit holds the group', message: messageStub({ body: '我要退款，马上' }), reason: 'human_hold' },
        {
          name: 'same question answered moments ago',
          scopes: { ...emptyScopes(), dedup: { [GROUP]: { text: 'how do i request a refund?', at: NOW - 2 * MINUTE } } },
          reason: 'duplicate_question',
        },
      ],
    },
    {
      title: 'ceilings',
      cases: [
        { name: 'C8 group ceiling reached', doc: docWith({ C8: 3 }), seeded: { scope: 'group', count: 3 }, reason: 'limited_group' },
        { name: 'C9 account ceiling reached', doc: docWith({ C9: 10 }), seeded: { scope: 'account', count: 10 }, reason: 'limited_account' },
      ],
    },
  ]

  const cases: GateCase[] = caseGroups.flatMap(group => group.cases)

  for (const group of caseGroups) {
    it(`rejects every ${group.title} case with its reason`, () => {
      for (const testCase of group.cases) {
        const { name, reason, ...input } = testCase
        expect({ name, decision: decide(input) }).toEqual({ name, decision: { allow: false, reason } })
      }
    })
  }

  it('covers all fourteen reject reasons', () => {
    const seen = new Set(cases.map(testCase => testCase.reason))
    expect([...seen].sort()).toEqual([
      'duplicate_question',
      'group_master_off',
      'group_mode_off',
      'group_unselected',
      'human_hold',
      'human_pause',
      'limited_account',
      'limited_group',
      'master_off',
      'mentions_unknown',
      'needs_ack',
      'no_mention',
      'not_incoming',
      'not_text',
    ])
    expect(seen.size).toBe(14)
  })

  it('accepts an addressed mention with every guard clear', () => {
    expect(decide()).toEqual({ allow: true, reason: 'eligible' })
  })

  it('accepts a @everyone mention once acknowledged, at group and account level', () => {
    expect(decide({
      doc: docWith({ C2: [groupRow({ range: 'mentions_self_or_all' })] }),
      message: messageStub({ mentions: { state: 'known', userIds: [], self: false, all: true } }),
      ackGroup: true,
    })).toEqual({ allow: true, reason: 'eligible' })
    // `range: 'follow'` inherits C3, so there the shared account key governs.
    const followsC3 = docWith({ C3: 'mentions_self_or_all', C2: [groupRow({ range: 'follow' })] })
    expect(decide({
      doc: followsC3,
      message: messageStub({ mentions: { state: 'known', userIds: [], self: false, all: true } }),
    })).toEqual({ allow: false, reason: 'needs_ack' })
    expect(decide({
      doc: followsC3,
      message: messageStub({ mentions: { state: 'known', userIds: [], self: false, all: true } }),
      ackAccount: true,
    })).toEqual({ allow: true, reason: 'eligible' })
  })

  it('honours an unreadable C2 mode and a blank group id', () => {
    expect(decide({ groupId: '' })).toEqual({ allow: false, reason: 'group_unselected' })
    // Contract C12.1-1 blocks a row by mode only against C1: with C1 on any mode
    // but `off` reaches the remaining gates, and with C1 off only `on` is allowed.
    const unreadable = { ...groupRow(), mode: 'always' } as unknown as SupportRules['C2'][number]
    expect(decide({ doc: docWith({ C1: true, C2: [unreadable] }) })).toEqual({ allow: true, reason: 'eligible' })
    expect(decide({ doc: docWith({ C1: false, C2: [unreadable] }) })).toEqual({ allow: false, reason: 'group_master_off' })
  })

  it('skips a guard that is off and never counts our own group send as a human anchor', () => {
    expect(decide({ humanAt: NOW - 30_000, doc: docWith({ C7: { enabled: false, pause: 5 } }) }).allow).toBe(true)
    expect(decide({
      doc: docWith({ C6: { enabled: false, window: 10 } }),
      scopes: { ...emptyScopes(), dedup: { [GROUP]: { text: 'how do i request a refund?', at: NOW - MINUTE } } },
    }).allow).toBe(true)
    // The shared ledger is the automatic send record; hard rule C3.2 keeps it out of
    // the human anchor document, so a full group bucket never pauses the automation.
    groupAuto.recordGroupSend({ accountId: ACCOUNT, groupId: GROUP, at: NOW - 30_000 }, NOW)
    expect(loadSentLedger(ACCOUNT, NOW).groups[GROUP]).toEqual([NOW - 30_000])
    expect(lastHumanAt(ACCOUNT, GROUP)).toBeNull()
    // Both C8/C9 feeds come back out of the shared document, and only those two.
    const stampScopes = groupAuto.groupSentScopes(ACCOUNT, GROUP, NOW)
    expect(stampScopes).toEqual({ groupSentAt: [NOW - 30_000], accountGroupSentAt: [NOW - 30_000] })
    expect(decide({ scopes: { ...stampScopes, dedup: {} } }).allow).toBe(true)
  })

  it('fails closed on damaged rules data without reading the wall clock', () => {
    const clock = vi.spyOn(Date, 'now').mockReturnValue(Number.NaN)
    try {
      expect(decide({ doc: { ...docWith(), rules: undefined } as unknown as SupportRulesDocument })).toEqual({ allow: false, reason: 'master_off' })
      expect(decide({ now: Number.NaN })).toEqual({ allow: false, reason: 'master_off' })
      // A missing or impossible ceiling tightens to "nothing left", never to unlimited.
      expect(decide({ doc: docWith({ C8: undefined } as unknown as Partial<SupportRules>) })).toEqual({ allow: false, reason: 'limited_group' })
      expect(decide({ doc: docWith({ C9: Number.NaN }) })).toEqual({ allow: false, reason: 'limited_account' })
      expect(decide()).toEqual({ allow: true, reason: 'eligible' })
      expect(clock).not.toHaveBeenCalled()
    }
    finally {
      clock.mockRestore()
    }
  })
})

/**
 * Contract C12.1-2, pinned cell by cell. `docWith`, `messageStub` and
 * `emptyScopes()` are the "every other gate passes" fixture, so `allow` here is
 * decided only by the four switch variables in the table.
 */
describe('C12.1 switch truth table', () => {
  type SwitchCell = {
    /** Label only; it never reaches the decision. */
    name: string
    masterEnabled: boolean
    selected: boolean
    C1: boolean
    mode: SupportRules['C2'][number]['mode']
    expected: { allow: true, reason: 'eligible' } | { allow: false, reason: GroupRejectReason }
  }

  const cells: SwitchCell[] = [
    { name: '1 master off', masterEnabled: false, selected: true, C1: true, mode: 'on', expected: { allow: false, reason: 'master_off' } },
    { name: '2 row unselected', masterEnabled: true, selected: false, C1: true, mode: 'on', expected: { allow: false, reason: 'group_unselected' } },
    { name: '3 C1 on, follow', masterEnabled: true, selected: true, C1: true, mode: 'follow', expected: { allow: true, reason: 'eligible' } },
    { name: '4 C1 on, on', masterEnabled: true, selected: true, C1: true, mode: 'on', expected: { allow: true, reason: 'eligible' } },
    { name: '5 C1 on, off', masterEnabled: true, selected: true, C1: true, mode: 'off', expected: { allow: false, reason: 'group_mode_off' } },
    { name: '6 C1 off, follow', masterEnabled: true, selected: true, C1: false, mode: 'follow', expected: { allow: false, reason: 'group_master_off' } },
    { name: '7 C1 off, on (reclassified)', masterEnabled: true, selected: true, C1: false, mode: 'on', expected: { allow: true, reason: 'eligible' } },
    { name: '8 C1 off, off', masterEnabled: true, selected: true, C1: false, mode: 'off', expected: { allow: false, reason: 'group_master_off' } },
  ]

  const switchDoc = (cell: SwitchCell): SupportRulesDocument => docWith(
    { C1: cell.C1, C2: [groupRow({ selected: cell.selected, mode: cell.mode })] },
    { masterEnabled: cell.masterEnabled },
  )

  for (const cell of cells) {
    it(`cell ${cell.name} decides ${cell.expected.allow ? 'allow' : cell.expected.reason}`, () => {
      expect({ cell: cell.name, decision: decide({ doc: switchDoc(cell) }) }).toEqual({ cell: cell.name, decision: cell.expected })
    })
  }

  it('lets cells 1 and 2 ignore C1 and mode entirely', () => {
    for (const C1 of [true, false]) {
      for (const mode of ['follow', 'on', 'off'] as const) {
        expect(decide({ doc: switchDoc({ name: '', masterEnabled: false, selected: true, C1, mode, expected: { allow: false, reason: 'master_off' } }) }))
          .toEqual({ allow: false, reason: 'master_off' })
        expect(decide({ doc: switchDoc({ name: '', masterEnabled: true, selected: false, C1, mode, expected: { allow: false, reason: 'group_unselected' } }) }))
          .toEqual({ allow: false, reason: 'group_unselected' })
      }
    }
  })

  /** The two gates this ruling deleted were invented: audit fields never admit. */
  it('ignores the audit fields when deciding cell 7', () => {
    const onRow = docWith({ C1: false, C2: [groupRow({ mode: 'on' })] }, { everEnabled: false })
    expect(decide({ doc: onRow })).toEqual({ allow: true, reason: 'eligible' })
    // No auto sub-switch is on anywhere in this document, yet the group is heard.
    const nothingElseOn = docWith({ A1: false, B1: false, D8: false, C1: false, C2: [groupRow({ mode: 'on' })] })
    expect(decide({ doc: nothingElseOn })).toEqual({ allow: true, reason: 'eligible' })
  })

  /**
   * Cell 7 waives the switch authorisation only. PRD C7, the PRD C8 ceiling and
   * the contract C7 mention rules must still stop the same row.
   */
  it('keeps every risk control on a forced-on row while C1 is off', () => {
    const cellSeven = () => docWith({ C1: false, C2: [groupRow({ mode: 'on' })] })
    expect(decide({ doc: cellSeven() })).toEqual({ allow: true, reason: 'eligible' })
    expect(decide({ doc: cellSeven(), humanAt: NOW - 30_000 })).toEqual({ allow: false, reason: 'human_pause' })
    expect(decide({ doc: cellSeven(), message: messageStub({ body: '我要退款，马上' }) })).toEqual({ allow: false, reason: 'human_hold' })
    expect(decide({ doc: docWith({ C1: false, C8: 3, C2: [groupRow({ mode: 'on' })] }), seeded: { scope: 'group', count: 3 } }))
      .toEqual({ allow: false, reason: 'limited_group' })
    expect(decide({ doc: docWith({ C1: false, C9: 10, C2: [groupRow({ mode: 'on' })] }), seeded: { scope: 'account', count: 10 } }))
      .toEqual({ allow: false, reason: 'limited_account' })
    expect(decide({
      doc: cellSeven(),
      message: messageStub({ mentions: { state: 'known', userIds: [], self: false, all: false } }),
    })).toEqual({ allow: false, reason: 'no_mention' })
    expect(decide({ doc: cellSeven(), message: messageStub({ type: 49 }) })).toEqual({ allow: false, reason: 'not_text' })
  })
})

describe('gate priority', () => {
  it('reports the group ceiling when both C8 and C9 are full', () => {
    // The ledger stores every bucket ascending, so the feed comes back oldest first.
    const stamps = [NOW - 2 * MINUTE, NOW - MINUTE]
    resetGroupState()
    seedSentLedger(ACCOUNT, { groups: { [GROUP]: stamps }, accountGroups: stamps })
    const scopes = groupAuto.groupSentScopes(ACCOUNT, GROUP, NOW)
    expect(scopes).toEqual({ groupSentAt: stamps, accountGroupSentAt: stamps })
    expect(decide({ doc: docWith({ C8: 2, C9: 2 }), scopes: { ...scopes, dedup: {} } })).toEqual({ allow: false, reason: 'limited_group' })
  })

  it('keeps a forced-on group inside C8 and C7', () => {
    expect(decide({ doc: docWith({ C8: 3, C2: [groupRow({ mode: 'on' })] }), seeded: { scope: 'group', count: 3 } }))
      .toEqual({ allow: false, reason: 'limited_group' })
    expect(decide({ doc: docWith({ C2: [groupRow({ mode: 'on' })] }), humanAt: NOW - 30_000 }))
      .toEqual({ allow: false, reason: 'human_pause' })
  })

  it('meters a group only against group buckets', () => {
    // The direct scopes are never passed to the group check at all: a full group
    // bucket blocks and an empty one allows, whichever way a direct budget is set.
    expect(decide({ doc: docWith({ C8: 1 }), seeded: { scope: 'group', count: 1 } }).allow).toBe(false)
    expect(decide({ doc: docWith({ C8: 1 }) }).allow).toBe(true)
  })
})

/**
 * W4 C12.2-3/4: the group pause is decided by the shared authorities, and the
 * C7-c keyword hold is this module's own runtime state. The anchor document and
 * `isHumanPauseActive` are never reimplemented here, so these cases pin that the
 * group path only reads them: the durations, the `manual` hold and the boundary all
 * come from `support-risk.ts` and `support-human-at.ts` unchanged.
 */
describe('PRD C7 pause over the human anchor', () => {
  it('holds a manual pause until the anchor is cleared by hand', () => {
    const doc = docWith({ C7: { enabled: true, pause: 'manual' } })
    recordHumanMessage({ accountId: ACCOUNT, threadId: GROUP, at: NOW - 40 * MINUTE })
    expect(decideRaw({ doc, now: NOW })).toEqual({ allow: false, reason: 'human_pause' })
    // A manual pause ignores elapsed time; only dropping the anchor resumes the group.
    expect(decideRaw({ doc, now: NOW + 3 * 60 * MINUTE })).toEqual({ allow: false, reason: 'human_pause' })
    expect(clearHumanMessage(ACCOUNT, GROUP)).toBe(true)
    expect(decideRaw({ doc, now: NOW + 3 * 60 * MINUTE })).toEqual({ allow: true, reason: 'eligible' })
  })

  it('keeps the numeric window exactly as `isHumanPauseActive` defines it', () => {
    const doc = docWith({ C7: { enabled: true, pause: 30 } })
    expect(decide({ doc, humanAt: NOW - 29 * MINUTE })).toEqual({ allow: false, reason: 'human_pause' })
    expect(decide({ doc, humanAt: NOW - 31 * MINUTE })).toEqual({ allow: true, reason: 'eligible' })
    // The boundary belongs to the authority: `now - lastHumanAt < pause * MINUTE_MS`.
    expect(decide({ doc, humanAt: NOW - 30 * MINUTE })).toEqual({ allow: true, reason: 'eligible' })
    expect(decide({ doc, humanAt: NOW - 30 * MINUTE + 1 })).toEqual({ allow: false, reason: 'human_pause' })
  })

  it('passes `off` when the row is disabled, so an anchor alone cannot block', () => {
    expect(decide({ doc: docWith({ C7: { enabled: false, pause: 'manual' } }), humanAt: NOW - MINUTE }))
      .toEqual({ allow: true, reason: 'eligible' })
    expect(decide({ doc: docWith({ C7: { enabled: false, pause: 30 } }), humanAt: NOW - MINUTE }))
      .toEqual({ allow: true, reason: 'eligible' })
  })

  it('reads one anchor per group and never answers on a missing accountId', () => {
    recordHumanMessage({ accountId: ACCOUNT, threadId: GROUP, at: NOW - MINUTE })
    expect(decideRaw({ doc: docWith({ C7: { enabled: true, pause: 'manual' } }) }))
      .toEqual({ allow: false, reason: 'human_pause' })
    // A different `@chatroom` id is a different anchor row, so it stays live.
    const otherRow = docWith({ C7: { enabled: true, pause: 'manual' }, C2: [groupRow({ id: 'other@chatroom' })] })
    expect(decideRaw({ doc: otherRow, groupId: 'other@chatroom' }))
      .toEqual({ allow: true, reason: 'eligible' })
    // Without an account there is no anchor to read; the gate still needs its evidence.
    expect(decideRaw({ accountId: '' })).toEqual({ allow: true, reason: 'eligible' })
    expect(decideRaw({ accountId: '', doc: docWith({ C8: 0 }) })).toEqual({ allow: false, reason: 'limited_group' })
  })
})

/**
 * W4 C12.2-5: the group human anchor now has a production writer. A group thread can
 * never reach the workbench state the direct path guards on, so the engine routes a
 * fresh human group send to this seam instead, and the seam writes the shared anchor.
 * These cases drive the real chain — seam → `support-human-at` storage → gate — with no
 * hand-made state, and pin the three boundaries: only a person writes it, only the
 * engine's non-`local_send` branch calls it, and a blank key stores nothing.
 */
describe('human send anchor (C12.2-5 production write path)', () => {
  /** The raw stored anchor document, to prove nothing was written at all. */
  const rawAnchor = (accountId = ACCOUNT): string | null =>
    window.localStorage.getItem(humanAtStorageKey(accountId))

  it('anchors the group so a manual C7 pause blocks, and resumes once cleared', () => {
    resetGroupState()
    const doc = docWith({ C7: { enabled: true, pause: 'manual' } })
    saveSupportRules(ACCOUNT, doc)
    // Live before the colleague speaks: the gate reaches the mention hit.
    expect(decideRaw({ doc, now: NOW })).toEqual({ allow: true, reason: 'eligible' })

    importSeam!.noteHumanSend({ accountId: ACCOUNT, threadId: GROUP, at: NOW - 40 * MINUTE })

    // The anchor went to the shared authority, not a private copy.
    expect(lastHumanAt(ACCOUNT, GROUP)).toBe(NOW - 40 * MINUTE)
    // End-to-end: the same @-mention hit is now held, past any pause duration.
    expect(decideRaw({ doc, now: NOW })).toEqual({ allow: false, reason: 'human_pause' })
    expect(decideRaw({ doc, now: NOW + 6 * 60 * MINUTE })).toEqual({ allow: false, reason: 'human_pause' })
    // The only release is a person resuming the group, which drops the anchor.
    expect(clearHumanMessage(ACCOUNT, GROUP)).toBe(true)
    expect(decideRaw({ doc, now: NOW + 6 * 60 * MINUTE })).toEqual({ allow: true, reason: 'eligible' })
  })

  it('writes only the anchor document: no ledger, runtime or record bytes', () => {
    resetGroupState()
    importSeam!.noteHumanSend({ accountId: ACCOUNT, threadId: GROUP, at: NOW })
    const key = humanAtStorageKey(ACCOUNT)
    expect(Object.keys(window.localStorage).sort()).toEqual([key])
    expect(JSON.parse(String(rawAnchor()))).toEqual({ version: 1, threads: { [GROUP]: NOW } })
    expect(groupAuto.groupSentScopes(ACCOUNT, GROUP)).toEqual({ groupSentAt: [], accountGroupSentAt: [] })
    expect(groupAuto.loadGroupAutoRuntime(ACCOUNT)).toEqual({ version: 1, holds: {}, keywords: {}, dedup: {}, ownSends: [] })
  })

  it('rejects a blank account, a blank group id and whitespace-only ids without storing', () => {
    for (const input of [
      { accountId: '', threadId: GROUP },
      { accountId: '   ', threadId: GROUP },
      { accountId: ACCOUNT, threadId: '' },
      { accountId: ACCOUNT, threadId: '   ' },
      { accountId: ACCOUNT, threadId: '\t' },
      { accountId: ACCOUNT, threadId: ' \t ' },
      { accountId: ACCOUNT, threadId: undefined as unknown as string },
      { accountId: undefined as unknown as string, threadId: GROUP },
    ]) {
      expect(() => importSeam!.noteHumanSend({ at: NOW, ...input })).not.toThrow()
    }
    expect(rawAnchor()).toBeNull()
    expect(rawAnchor('   ')).toBeNull()
    expect(lastHumanAt(ACCOUNT, GROUP)).toBeNull()
    expect(window.localStorage.length).toBe(0)
  })

  it('checks the send identity before either human-anchor writer', () => {
    const here = dirname(fileURLToPath(import.meta.url))
    const engineSource = readFileSync(resolve(here, 'store/engine.ts'), 'utf8')
    const identity = engineSource.indexOf('groupAutoSeam?.isOwnSend?.({')
    const groupCall = engineSource.indexOf('noteSupportGroupHumanSend({')
    const directCall = engineSource.indexOf('noteSupportHumanSend(accountId, threadId, at)')
    expect(identity).toBeGreaterThan(-1)
    expect(groupCall).toBeGreaterThan(identity)
    expect(directCall).toBeGreaterThan(identity)
    // Exactly one group human-send call site exists in the engine.
    expect(engineSource.split('noteSupportGroupHumanSend(').length - 1).toBe(2)
    // The seam entry point stays optional, so an unregistered or partial seam is a no-op.
    expect(engineSource).toMatch(/noteHumanSend\?\(input: SupportGroupHumanSendInput\)/)
    expect(engineSource).toMatch(/groupAutoSeam\?\.noteHumanSend\?\.\(input\)/)
  })
})

describe('local send identity', () => {
  const atClock = <T>(at: number, read: () => T): T => {
    const clock = vi.spyOn(Date, 'now').mockReturnValue(at)
    try {
      return read()
    }
    finally {
      clock.mockRestore()
    }
  }

  it('persists a pending send, backfills its daemon identity and exposes the lookup', () => {
    resetGroupState()
    atClock(NOW, () => groupAuto.recordOwnSendPending({
      accountId: ACCOUNT,
      groupId: GROUP,
      intentId: 'intent-1',
      clientId: 'client-1',
    }))

    expect(groupAuto.loadGroupAutoRuntime(ACCOUNT).ownSends).toEqual([{
      groupId: GROUP,
      intentId: 'intent-1',
      clientId: 'client-1',
      at: NOW,
    }])
    atClock(NOW + MINUTE, () => groupAuto.noteSendUpdate({
      id: 'intent-1',
      accountId: ACCOUNT,
      localMessageId: 'message-1',
    }))

    expect(groupAuto.loadGroupAutoRuntime(ACCOUNT).ownSends).toEqual([{
      groupId: GROUP,
      intentId: 'intent-1',
      clientId: 'client-1',
      localMessageId: 'message-1',
      at: NOW,
    }])
    atClock(NOW + MINUTE, () => {
      expect(latestSeam().isOwnSend({
        accountId: ACCOUNT,
        threadId: GROUP,
        messageId: 'message-1',
      })).toBe(true)
      expect(groupAuto.isOwnSend({
        accountId: ACCOUNT,
        threadId: 'another@chatroom',
        messageId: 'message-1',
      })).toBe(false)
      expect(groupAuto.isOwnSend({
        accountId: 'another-account',
        threadId: GROUP,
        messageId: 'message-1',
      })).toBe(false)
    })
  })

  it('matches a direct send after the accounted intent backfill and ignores unknown updates', () => {
    resetGroupState()
    atClock(NOW, () => groupAuto.recordOwnSendPending({
      accountId: ACCOUNT,
      groupId: '',
      intentId: 'intent-direct',
      clientId: 'client-direct',
    }))
    atClock(NOW + MINUTE, () => latestSeam().noteSendUpdate({
      clientId: 'client-direct',
      localMessageId: 'message-direct',
    }))
    expect(atClock(NOW + MINUTE, () => groupAuto.isOwnSend({
      accountId: ACCOUNT,
      threadId: 'any-direct-thread',
      messageId: 'message-direct',
    }))).toBe(true)

    const before = window.localStorage.getItem(groupAuto.groupAutoRuntimeStorageKey(ACCOUNT))
    atClock(NOW + 2 * MINUTE, () => groupAuto.noteSendUpdate({
      id: 'unknown-intent',
      clientId: 'unknown-client',
      accountId: ACCOUNT,
      localMessageId: 'unknown-message',
    }))
    expect(window.localStorage.getItem(groupAuto.groupAutoRuntimeStorageKey(ACCOUNT))).toBe(before)
  })

  it('expires completed sends after 24 hours but retains an unidentified pending send', () => {
    resetGroupState()
    atClock(NOW, () => groupAuto.recordOwnSendPending({
      accountId: ACCOUNT,
      groupId: GROUP,
      intentId: 'complete-me',
      clientId: 'complete-client',
    }))
    atClock(NOW, () => groupAuto.noteSendUpdate({ id: 'complete-me', localMessageId: 'complete-message' }))
    atClock(NOW, () => groupAuto.recordOwnSendPending({
      accountId: ACCOUNT,
      groupId: GROUP,
      intentId: 'still-pending',
      clientId: 'pending-client',
    }))

    const afterDay = NOW + 24 * 60 * MINUTE + 1
    expect(atClock(afterDay, () => groupAuto.isOwnSend({
      accountId: ACCOUNT,
      threadId: GROUP,
      messageId: 'complete-message',
    }))).toBe(false)
    atClock(afterDay, () => groupAuto.recordOwnSendPending({
      accountId: ACCOUNT,
      groupId: GROUP,
      intentId: 'after-expiry',
      clientId: 'after-expiry-client',
    }))
    expect(groupAuto.loadGroupAutoRuntime(ACCOUNT).ownSends.map(entry => entry.intentId))
      .toEqual(['after-expiry', 'still-pending'])
  })

  it('keeps the newest 200 own-send records and fails closed on damaged input', () => {
    resetGroupState()
    for (let index = 0; index < 205; index += 1) {
      atClock(NOW + index, () => groupAuto.recordOwnSendPending({
        accountId: ACCOUNT,
        groupId: GROUP,
        intentId: `intent-${index}`,
        clientId: `client-${index}`,
      }))
    }
    const records = groupAuto.loadGroupAutoRuntime(ACCOUNT).ownSends
    expect(records).toHaveLength(200)
    expect(records[0]?.intentId).toBe('intent-204')
    expect(records.at(-1)?.intentId).toBe('intent-5')

    for (const input of [
      { accountId: '', threadId: GROUP, messageId: 'message-1' },
      { accountId: ACCOUNT, threadId: '', messageId: 'message-1' },
      { accountId: ACCOUNT, threadId: GROUP, messageId: '' },
    ])
      expect(groupAuto.isOwnSend(input)).toBe(false)
    expect(() => groupAuto.noteSendUpdate({} as never)).not.toThrow()
  })
})

describe('PRD C7-c keyword hold', () => {
  it('holds the group past every pause duration until a person resumes it', () => {
    resetGroupState()
    const doc = docWith({ C7: { enabled: true, pause: 5 } })
    recordHumanMessage({ accountId: ACCOUNT, threadId: GROUP, at: NOW - MINUTE })
    // The hitting message is not answered, and it is what sets the hold.
    expect(decideRaw({ doc, message: keywordMessage() })).toEqual({ allow: false, reason: 'human_hold' })
    // The keyword row is runtime state only; the anchor document is untouched.
    expect(lastHumanAt(ACCOUNT, GROUP)).toBe(NOW - MINUTE)
    expect(groupAuto.isGroupHumanHoldActive(ACCOUNT, GROUP)).toBe(true)
    expect(groupAuto.groupHumanHoldKeyword(ACCOUNT, GROUP)).toBe('退款')
    // Even with the anchor cleared and the 5-minute window long gone, the hold stays.
    clearHumanMessage(ACCOUNT, GROUP)
    expect(groupAuto.groupPauseState({ accountId: ACCOUNT, groupId: GROUP, now: NOW + 6 * MINUTE })).toBe('human-hold')
    expect(decideRaw({ doc, now: NOW + 6 * MINUTE })).toEqual({ allow: false, reason: 'human_hold' })
    // Resuming clears both halves at once, which is the only way out.
    expect(groupAuto.clearGroupHumanHold(ACCOUNT, GROUP)).toBe(true)
    expect(lastHumanAt(ACCOUNT, GROUP)).toBeNull()
    expect(groupAuto.isGroupHumanHoldActive(ACCOUNT, GROUP)).toBe(false)
    expect(groupAuto.groupPauseState({ accountId: ACCOUNT, groupId: GROUP, now: NOW + 6 * MINUTE })).toBe('live')
    expect(decideRaw({ doc, now: NOW + 6 * MINUTE })).toEqual({ allow: true, reason: 'eligible' })
    expect(groupAuto.clearGroupHumanHold(ACCOUNT, GROUP)).toBe(false)
    expect(() => groupAuto.clearGroupHumanHold('', GROUP)).not.toThrow()
    expect(() => groupAuto.clearGroupHumanHold(ACCOUNT, '')).not.toThrow()
  })

  it('holds only for a configured keyword, case-folded, and never for a blank one', () => {
    resetGroupState()
    const english = docWith({ A4: ['refund'] })
    expect(decideRaw({ doc: english, message: messageStub({ body: 'Please REFUND now' }) }))
      .toEqual({ allow: false, reason: 'human_hold' })
    expect(groupAuto.groupHumanHoldKeyword(ACCOUNT, GROUP)).toBe('refund')
    // A blank keyword is ignored; a Latin keyword still needs its word boundary.
    resetGroupState()
    expect(decideRaw({ doc: docWith({ A4: [''] }), message: keywordMessage() }))
      .toEqual({ allow: true, reason: 'eligible' })
    expect(decideRaw({ doc: english, message: messageStub({ body: 'already refunded' }) }))
      .toEqual({ allow: true, reason: 'eligible' })
    // An empty keyword list holds nothing at all.
    expect(decideRaw({ doc: docWith({ A4: [] }), message: keywordMessage() }))
      .toEqual({ allow: true, reason: 'eligible' })
  })

  it('reports the state the drawer needs from the authorities alone', () => {
    resetGroupState()
    saveSupportRules(ACCOUNT, docWith({ C7: { enabled: true, pause: 30 } }))
    expect(groupAuto.groupPauseState({ accountId: ACCOUNT, groupId: GROUP, now: NOW })).toBe('live')
    recordHumanMessage({ accountId: ACCOUNT, threadId: GROUP, at: NOW - 10 * MINUTE })
    expect(groupAuto.groupPauseState({ accountId: ACCOUNT, groupId: GROUP, now: NOW })).toBe('human-pause')
    // A hold outranks the timed pause, and a blank scope is always reported live.
    holdGroup()
    expect(groupAuto.groupPauseState({ accountId: ACCOUNT, groupId: GROUP, now: NOW })).toBe('human-hold')
    expect(groupAuto.groupPauseState({ accountId: '', groupId: GROUP })).toBe('live')
    expect(groupAuto.groupPauseState({ accountId: ACCOUNT, groupId: '' })).toBe('live')
    expect(groupAuto.isGroupHumanHoldActive(ACCOUNT, 'other@chatroom')).toBe(false)
    // Disabled C7 still shows the pause as live while a keyword hold outranks it.
    saveSupportRules(ACCOUNT, docWith({ C7: { enabled: false, pause: 30 } }))
    groupAuto.clearGroupHumanHold(ACCOUNT, GROUP)
    expect(groupAuto.groupPauseState({ accountId: ACCOUNT, groupId: GROUP, now: NOW })).toBe('live')
  })

  it('keeps runtime state per account and reads damaged bytes as empty', () => {
    const other = 'acct-group-other'
    holdGroup(GROUP, other)
    expect(groupAuto.isGroupHumanHoldActive(other, GROUP)).toBe(true)
    expect(groupAuto.isGroupHumanHoldActive(ACCOUNT, GROUP)).toBe(false)
    expect(groupAuto.loadGroupAutoRuntime(ACCOUNT)).toEqual({ version: 1, holds: {}, keywords: {}, dedup: {}, ownSends: [] })
    const key = groupAuto.groupAutoRuntimeStorageKey(other)
    expect(Object.keys(window.localStorage)).toEqual([key])
    window.localStorage.setItem(key, JSON.stringify({ version: 1, holds: { [GROUP]: 'keyword' }, keywords: { [GROUP]: '退款' } }))
    expect(groupAuto.loadGroupAutoRuntime(other).holds[GROUP]).toBe('keyword')
    for (const broken of ['{not json', '', '[]', '"x"', 'null'])
      window.localStorage.setItem(key, broken)
    expect(() => groupAuto.loadGroupAutoRuntime(other)).not.toThrow()
    expect(groupAuto.loadGroupAutoRuntime(other)).toEqual({ version: 1, holds: {}, keywords: {}, dedup: {}, ownSends: [] })
    expect(groupAuto.isGroupHumanHoldActive(other, GROUP)).toBe(false)
    expect(groupAuto.groupHumanHoldKeyword(other, GROUP)).toBeNull()
    expect(groupAuto.groupPauseState({ accountId: other, groupId: GROUP, now: NOW })).toBe('live')
    // An unknown version, an unknown cause and a blank group id all read empty.
    window.localStorage.setItem(key, JSON.stringify({ version: 99, holds: { [GROUP]: 'keyword' } }))
    expect(groupAuto.loadGroupAutoRuntime(other)).toEqual({ version: 1, holds: {}, keywords: {}, dedup: {}, ownSends: [] })
    window.localStorage.setItem(key, JSON.stringify({
      version: 1,
      holds: { '': 'keyword', [GROUP]: 'forever', 'ok@chatroom': 'keyword' },
      keywords: { [GROUP]: 'x' },
      rules: { C7: { enabled: true, pause: 'manual' } },
      threads: { [GROUP]: NOW },
    }))
    expect(groupAuto.loadGroupAutoRuntime(other)).toEqual({ version: 1, holds: { 'ok@chatroom': 'keyword' }, keywords: {}, dedup: {}, ownSends: [] })
    // Nothing here writes the rules document or the anchor document.
    expect(window.localStorage.getItem(humanAtStorageKey(other))).toBeNull()
    holdGroup(GROUP, other)
    // The runtime document is the only place the group module writes, and it now also
    // carries the C6 watermarks — still exactly one document under this key.
    expect(Object.keys(JSON.parse(window.localStorage.getItem(key)!) as Record<string, unknown>).sort()).toEqual(['dedup', 'holds', 'keywords', 'ownSends', 'version'])
  })
})

/**
 * W4 C13: the group module has no frequency account of its own. Every stamp it
 * writes goes into the one shared ledger document, and every C8/C9 count it reads
 * comes back out of that same document, so these cases are a per-bucket accounting
 * table (architect ruling C13.3) rather than tests of a private document.
 *
 * Deliberately *not* here: retention trimming, the per-bucket 500 cap, the 5000
 * document cap and the damaged-bytes repair of the shared ledger. Those are the
 * ledger's own behaviour and `support-sent-ledger.test.ts` pins them (retention,
 * capacity, malformed bytes, throwing storage); repeating them on the group side
 * would only couple the two modules' tests. What the group side does pin is that it
 * never reaches past the ledger's own API, and that its runtime document stays bounded.
 */
describe('shared send ledger (group side)', () => {
  /** The keys this module's storage writes are limited to these two documents. */
  const storedKeys = (): string[] => Object.keys(window.localStorage).sort()

  it('writes one accepted group send into exactly the group buckets', () => {
    resetGroupState()
    groupAuto.recordGroupSend({ accountId: ACCOUNT, groupId: GROUP, at: NOW - MINUTE }, NOW)

    const ledger = loadSentLedger(ACCOUNT, NOW)
    // +1 in each of the four buckets a group send legitimately occupies.
    expect(ledger.threads).toEqual({ [GROUP]: [NOW - MINUTE] })
    expect(ledger.groups).toEqual({ [GROUP]: [NOW - MINUTE] })
    expect(ledger.accountGroups).toEqual([NOW - MINUTE])
    // The account bucket is capacity and eviction accounting only (C13.3 allows it).
    expect(ledger.account).toEqual([NOW - MINUTE])
    // Nothing customer-shaped: not the chatroom id, not the asker, no key at all.
    expect(ledger.customers).toEqual({})
    expect(ledger.friendAccepts).toEqual([])

    // One document only, and no trace of the deleted private group ledger.
    expect(storedKeys()).toEqual([sentLedgerStorageKey(ACCOUNT)])
    expect(storedKeys().filter(key => key.startsWith('support-group-sends'))).toEqual([])

    // The single write exit: exactly one `recordSend`, named as a group send, with no
    // customer scope. The chatroom id must never be passed as a customer wxid, and the
    // asker's wxid must never be passed either, or a group reply would spend A10/A11.
    expect(sendCalls()).toHaveLength(1)
    const call = sendCalls()[0]!
    expect(call.input).toEqual({ accountId: ACCOUNT, threadId: GROUP, groupId: GROUP, at: NOW - MINUTE })
    expect(call.input.groupId).toBe(GROUP)
    expect(call.input.customerWxid ?? null).toBeNull()
    expect('customerWxid' in call.input).toBe(false)
  })

  it('keeps group stamps per account and leaves other groups untouched', () => {
    resetGroupState()
    groupAuto.recordGroupSend({ accountId: ACCOUNT, groupId: GROUP, at: NOW - MINUTE }, NOW)
    groupAuto.recordGroupSend({ accountId: 'acct-other', groupId: GROUP, at: NOW - MINUTE }, NOW)

    expect(loadSentLedger(ACCOUNT, NOW).accountGroups).toEqual([NOW - MINUTE])
    expect(loadSentLedger('acct-other', NOW).accountGroups).toEqual([NOW - MINUTE])
    expect(storedKeys()).toEqual([sentLedgerStorageKey('acct-other'), sentLedgerStorageKey(ACCOUNT)].sort())
    // A second group on the same account is its own C8 bucket but shares C9.
    expect(groupAuto.groupSentScopes(ACCOUNT, 'other@chatroom', NOW))
      .toEqual({ groupSentAt: [], accountGroupSentAt: [NOW - MINUTE] })
  })

  it('writes nothing for a blank account or blank group id', () => {
    resetGroupState()
    expect(() => groupAuto.recordGroupSend({ accountId: '', groupId: GROUP }, NOW)).not.toThrow()
    expect(() => groupAuto.recordGroupSend({ accountId: ACCOUNT, groupId: '' }, NOW)).not.toThrow()
    expect(sendCalls()).toEqual([])
    expect(storedKeys()).toEqual([])
    // The module's own guard is not the only backstop: `recordSend` is fail-closed too.
    const empty = loadSentLedger(ACCOUNT, NOW)
    expect(empty).toEqual({
      version: SENT_LEDGER_VERSION,
      threads: {},
      customers: {},
      groups: {},
      accountGroups: [],
      account: [],
      friendAccepts: [],
    })
  })

  it('returns copied scopes, isolates other groups and clears only its own runtime', () => {
    resetGroupState()
    groupAuto.recordGroupSend({ accountId: ACCOUNT, groupId: GROUP, at: NOW }, NOW)
    // A keyword hold and a question watermark live in the runtime document.
    holdGroup()
    groupAuto.recordGroupQuestion({ accountId: ACCOUNT, groupId: GROUP, text: 'how do I refund?', at: NOW }, NOW)

    const scopes = groupAuto.groupSentScopes(ACCOUNT, GROUP, NOW)
    expect(scopes).toEqual({ groupSentAt: [NOW], accountGroupSentAt: [NOW] })
    // Both feeds are copies: mutating them cannot reach the ledger of record.
    scopes.groupSentAt.push(0)
    scopes.accountGroupSentAt.push(0)
    expect(loadSentLedger(ACCOUNT, NOW).accountGroups).toEqual([NOW])
    expect(groupAuto.groupSentScopes(ACCOUNT, GROUP, NOW)).toEqual({ groupSentAt: [NOW], accountGroupSentAt: [NOW] })

    // The new C13 semantics: clearing the group module forgets its own runtime state
    // only. The account-wide shared ledger, which also holds the direct pipeline's
    // thread and customer buckets, is not the group side's to erase.
    groupAuto.clearGroupLedger(ACCOUNT)
    expect(window.localStorage.getItem(groupAuto.groupAutoRuntimeStorageKey(ACCOUNT))).toBeNull()
    expect(groupAuto.loadGroupAutoRuntime(ACCOUNT)).toEqual({ version: 1, holds: {}, keywords: {}, dedup: {}, ownSends: [] })
    expect(groupAuto.isGroupHumanHoldActive(ACCOUNT, GROUP)).toBe(false)
    expect(window.localStorage.getItem(sentLedgerStorageKey(ACCOUNT))).not.toBeNull()
    expect(loadSentLedger(ACCOUNT, NOW).groups[GROUP]).toEqual([NOW])
    expect(groupAuto.groupSentScopes(ACCOUNT, GROUP, NOW)).toEqual({ groupSentAt: [NOW], accountGroupSentAt: [NOW] })
    expect(() => groupAuto.clearGroupLedger('')).not.toThrow()
  })

  it('records the question watermark in the runtime key, never in a send bucket', () => {
    resetGroupState()
    groupAuto.recordGroupSend({ accountId: ACCOUNT, groupId: GROUP, at: NOW - MINUTE }, NOW)
    const before = loadSentLedger(ACCOUNT, NOW)
    const anchorBefore = window.localStorage.getItem(humanAtStorageKey(ACCOUNT))
    const callsBefore = sendCalls().length

    groupAuto.recordGroupQuestion({ accountId: ACCOUNT, groupId: GROUP, text: '  How   DO I\n refund? ', at: NOW }, NOW)

    // One document changed: the group runtime key, and the watermark is in it.
    expect(JSON.parse(window.localStorage.getItem(groupAuto.groupAutoRuntimeStorageKey(ACCOUNT))!).dedup)
      .toEqual({ [GROUP]: { text: 'how do i refund?', at: NOW } })
    const after = loadSentLedger(ACCOUNT, NOW)
    expect(after).toEqual(before)
    expect(sendCalls()).toHaveLength(callsBefore)
    expect(window.localStorage.getItem(humanAtStorageKey(ACCOUNT))).toBe(anchorBefore)
    // The same watermark is what the pure gate reads back through `scopes`.
    expect(groupAuto.loadGroupAutoRuntime(ACCOUNT).dedup[GROUP]).toEqual({ text: 'how do i refund?', at: NOW })
    expect(groupAuto.normalizeQuestionText('  A\t B \n C ')).toBe('a b c')
    expect(groupAuto.normalizeQuestionText(null)).toBe('')
  })

  /**
   * The watermark trim is the group module's own rule now — the shared ledger never
   * held a question watermark, so this cannot be delegated to
   * `support-sent-ledger.test.ts`. Only the clock-driven paths trim, which is where
   * the gate reads watermarks from; the display read keeps every parseable entry and
   * relies on the count cap instead.
   */
  it('drops an expired question watermark while recording the next question', () => {
    resetGroupState()
    const stale = NOW - 25 * 60 * MINUTE
    const fresh = NOW - MINUTE
    window.localStorage.setItem(groupAuto.groupAutoRuntimeStorageKey(ACCOUNT), JSON.stringify({
      version: groupAuto.GROUP_RUNTIME_VERSION,
      holds: { [GROUP]: 'keyword' },
      keywords: { [GROUP]: '退款' },
      dedup: {
        'stale@chatroom': { text: 'an old question', at: stale },
        'fresh@chatroom': { text: 'a recent question', at: fresh },
      },
    }))
    // The clock-free display read keeps both and still reports the hold.
    const displayed = groupAuto.loadGroupAutoRuntime(ACCOUNT)
    expect(Object.keys(displayed.dedup).sort()).toEqual(['fresh@chatroom', 'stale@chatroom'])
    expect(displayed.holds[GROUP]).toBe('keyword')

    groupAuto.recordGroupQuestion({ accountId: ACCOUNT, groupId: GROUP, text: 'new question', at: NOW }, NOW)

    // The rewritten document keeps only in-window watermarks, plus the new one.
    const stored = JSON.parse(window.localStorage.getItem(groupAuto.groupAutoRuntimeStorageKey(ACCOUNT))!) as {
      dedup: Record<string, GroupDedupEntry>
      holds: Record<string, string>
      keywords: Record<string, string>
    }
    expect(Object.keys(stored.dedup).sort()).toEqual([GROUP, 'fresh@chatroom'])
    expect(stored.dedup[GROUP]).toEqual({ text: 'new question', at: NOW })
    // Trimming watermarks leaves the hold alone: one document, three independent fields.
    expect(stored.holds).toEqual({ [GROUP]: 'keyword' })
    expect(stored.keywords).toEqual({ [GROUP]: '退款' })
  })

  it('writes nothing for a blank question scope and reads damaged runtime bytes as empty', () => {
    resetGroupState()
    expect(() => groupAuto.recordGroupQuestion({ accountId: '', groupId: GROUP, text: 'question' }, NOW)).not.toThrow()
    expect(() => groupAuto.recordGroupQuestion({ accountId: ACCOUNT, groupId: '', text: 'question' }, NOW)).not.toThrow()
    expect(() => groupAuto.recordGroupQuestion({ accountId: ACCOUNT, groupId: GROUP, text: '   ' }, NOW)).not.toThrow()
    expect(storedKeys()).toEqual([])

    // Damaged runtime bytes still read empty, and the send feed is unaffected.
    window.localStorage.setItem(groupAuto.groupAutoRuntimeStorageKey(ACCOUNT), '{not json')
    expect(groupAuto.loadGroupAutoRuntime(ACCOUNT)).toEqual({ version: 1, holds: {}, keywords: {}, dedup: {}, ownSends: [] })
    groupAuto.recordGroupSend({ accountId: ACCOUNT, groupId: GROUP, at: NOW }, NOW)
    expect(groupAuto.groupSentScopes(ACCOUNT, GROUP, NOW)).toEqual({ groupSentAt: [NOW], accountGroupSentAt: [NOW] })
  })

  it('reads empty and never throws when storage is blocked', () => {
    resetGroupState()
    groupAuto.recordGroupSend({ accountId: ACCOUNT, groupId: GROUP, at: NOW }, NOW)
    const getProbe = vi.spyOn(Storage.prototype, 'getItem').mockImplementation(() => {
      throw new DOMException('Storage access blocked', 'SecurityError')
    })
    const setProbe = vi.spyOn(Storage.prototype, 'setItem').mockImplementation(() => {
      throw new DOMException('Storage quota exceeded', 'QuotaExceededError')
    })
    try {
      expect(groupAuto.groupSentScopes(ACCOUNT, GROUP, NOW)).toEqual({ groupSentAt: [], accountGroupSentAt: [] })
      expect(() => groupAuto.recordGroupSend({ accountId: ACCOUNT, groupId: GROUP, at: NOW + 1 }, NOW)).not.toThrow()
      expect(() => groupAuto.recordGroupQuestion({ accountId: ACCOUNT, groupId: GROUP, text: 'question', at: NOW }, NOW)).not.toThrow()
      expect(() => groupAuto.clearGroupLedger(ACCOUNT)).not.toThrow()
      expect(groupAuto.loadGroupAutoRuntime(ACCOUNT).dedup).toEqual({})
    }
    finally {
      getProbe.mockRestore()
      setProbe.mockRestore()
    }
    // The unreadable read lost nothing that was already stored.
    expect(loadSentLedger(ACCOUNT, NOW).groups[GROUP]).toEqual([NOW])
  })
})

describe('engine seam', () => {
  it('observes an eligible arrival instead of sending', async () => {
    saveSupportRules(ACCOUNT, docWith())
    vi.mocked(wechatApi.listMessages).mockResolvedValue({ items: [messageStub()] } as never)
    importSeam!.noteIncoming({ accountId: ACCOUNT, threadId: GROUP, threadName: 'Support group', messageId: 'msg-1', at: NOW })
    await flush()
    expect(groupAuto.__groupAutoPendingForTests).toEqual([{ accountId: ACCOUNT, groupId: GROUP, messageId: 'msg-1', at: NOW, reason: 'eligible' }])
    expect(wechatApi.listMessages).toHaveBeenCalledWith(ACCOUNT, GROUP, groupAuto.GROUP_MESSAGE_LIST_LIMIT)
    expect(wechatApi.sendText).not.toHaveBeenCalled()
  })

  it('ignores the cached prefilter and trusts the authoritative read', async () => {
    saveSupportRules(ACCOUNT, docWith())
    vi.mocked(wechatApi.listMessages).mockResolvedValue({ items: [messageStub({ type: 43, direction: 'outgoing' })] } as never)
    importSeam!.noteIncoming({
      accountId: ACCOUNT,
      threadId: GROUP,
      threadName: 'Support group',
      messageId: 'msg-1',
      at: NOW,
      messageType: 1,
      text: 'How do I request a refund?',
    })
    await flush()
    expect(groupAuto.__groupAutoPendingForTests).toEqual([])
  })

  it('leaves a paused arrival as one record and reads no messages', async () => {
    saveSupportRules(ACCOUNT, docWith())
    setMasterEnabled(ACCOUNT, false)
    vi.mocked(wechatApi.listMessages).mockResolvedValue({ items: [messageStub()] } as never)
    importSeam!.noteIncoming({ accountId: ACCOUNT, threadId: GROUP, threadName: 'Support group', messageId: 'msg-9', at: NOW })
    await flush()
    expect(groupAuto.__groupAutoPendingForTests).toEqual([])
    expect(wechatApi.listMessages).not.toHaveBeenCalled()
    expect(wechatApi.sendText).not.toHaveBeenCalled()
    const paused = getAutoRecordsSnapshot(ACCOUNT).filter(record => record.result === 'paused')
    expect(paused).toHaveLength(1)
    expect(paused[0]).toMatchObject({ type: 'group_reply', objectId: GROUP, action: 'pause_skip' })
  })

  it('answers nothing without evidence: failed read, missed message or blank ids', async () => {
    saveSupportRules(ACCOUNT, docWith())
    vi.mocked(wechatApi.listMessages).mockRejectedValueOnce(new Error('daemon unreachable'))
    importSeam!.noteIncoming({ accountId: ACCOUNT, threadId: GROUP, threadName: 'Support group', messageId: 'msg-1', at: NOW })
    await flush()
    vi.mocked(wechatApi.listMessages).mockResolvedValueOnce({ items: [messageStub({ id: 'msg-other' })] } as never)
    importSeam!.noteIncoming({ accountId: ACCOUNT, threadId: GROUP, threadName: 'Support group', messageId: 'msg-1', at: NOW })
    await flush()
    expect(() => importSeam!.noteIncoming({ accountId: '', threadId: GROUP, threadName: '', messageId: 'msg-1', at: NOW })).not.toThrow()
    expect(() => importSeam!.noteIncoming({ accountId: ACCOUNT, threadId: '', threadName: '', messageId: 'msg-1', at: NOW })).not.toThrow()
    expect(() => importSeam!.noteIncoming({ accountId: ACCOUNT, threadId: GROUP, threadName: '', messageId: '', at: NOW })).not.toThrow()
    await flush()
    expect(groupAuto.__groupAutoPendingForTests).toEqual([])
    expect(wechatApi.sendText).not.toHaveBeenCalled()
  })

  it('can be installed again with an injected read, for stage 3', async () => {
    saveSupportRules(ACCOUNT, docWith())
    groupAuto.installGroupAuto({ readMessages: async () => [messageStub({ id: 'msg-7' })] })
    latestSeam().noteIncoming({ accountId: ACCOUNT, threadId: GROUP, threadName: 'Support group', messageId: 'msg-7', at: NOW })
    await flush()
    expect(wechatApi.listMessages).not.toHaveBeenCalled()
    expect(groupAuto.__groupAutoPendingForTests).toEqual([{ accountId: ACCOUNT, groupId: GROUP, messageId: 'msg-7', at: NOW, reason: 'eligible' }])
  })
})
