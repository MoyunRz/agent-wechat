/**
 * Tests for the W4 stage-1 group module: the gate core `decideGroupArrival`, the
 * module's own ledger, and the isolation boundaries that keep a group arrival out
 * of the direct auto-reply pipeline.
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
import { getAutoRecordsSnapshot } from './support-records'
import { sentLedgerStorageKey } from './support-sent-ledger'
import { supportEligible } from './support'
import type { Message } from './types'
import type { GroupArrivalInput, GroupRejectReason, GroupSendLedger } from './support-group-auto'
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
type Seam = { noteIncoming: (input: SeamInput) => void }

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

/** A human utterance in the group, after the trigger. */
const humanUtterance = (minutesOffset = -0.5): Message => (
  messageStub({ id: 'msg-human', direction: 'outgoing', senderId: null, createdAt: stampAt(minutesOffset) })
)

const emptyLedger = (): GroupSendLedger => ({ groups: {}, accountGroups: [], dedup: {} })

/** A ledger holding `count` send stamps in one group scope. */
function filledLedger(scope: 'group' | 'account', count: number): GroupSendLedger {
  const ledger = emptyLedger()
  const stamps = Array.from({ length: count }, (_, index) => NOW - (index + 1) * MINUTE)
  if (scope === 'group')
    ledger.groups[GROUP] = stamps
  else
    ledger.accountGroups = stamps
  return ledger
}

type GateCase = {
  /** Case label only; never reaches the decision. */
  name?: string
  doc?: SupportRulesDocument
  groupId?: string
  message?: Message | null
  ledger?: GroupSendLedger
  recent?: readonly Message[]
  mentionsKnown?: boolean
  ackAccount?: boolean
  ackGroup?: boolean
  now?: number
  reason?: GroupRejectReason
}

const decide = (input: GateCase = {}) => groupAuto.decideGroupArrival({
  doc: docWith(),
  groupId: GROUP,
  message: messageStub(),
  now: NOW,
  ledger: emptyLedger(),
  ...input,
  name: undefined,
} as GroupArrivalInput)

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
    expect(source).not.toMatch(/\brecordSend\b|\bsentScopes\b|\bloadSentLedger\b/)
    expect(source).not.toMatch(/sendText\s*\(|setTimeout|setInterval/)
    const exported = Object.keys(groupAuto).sort()
    expect(exported).not.toContain('noteSupportAutoIncoming')
    expect(exported).toEqual([
      'GROUP_LEDGER_VERSION',
      'GROUP_MESSAGE_LIST_LIMIT',
      'MENTIONS_STATE_KNOWN',
      'MESSAGE_TYPE_TEXT',
      '__groupAutoPendingForTests',
      'clearGroupLedger',
      'decideGroupArrival',
      'groupLedgerStorageKey',
      'groupSentScopes',
      'installGroupAuto',
      'loadGroupLedger',
      'normalizeQuestionText',
      'recordGroupQuestion',
      'recordGroupSend',
    ])
  })

  it('registers one seam with only the incoming entry point', () => {
    expect(importRegistrations).toBe(1)
    expect(importSeam).toBeTruthy()
    expect(Object.keys(importSeam ?? {})).toEqual(['noteIncoming'])
    expect(groupAuto.GROUP_MESSAGE_LIST_LIMIT).toBe(20)
    expect(groupAuto.MENTIONS_STATE_KNOWN).toBe('known')
    expect(groupAuto.MESSAGE_TYPE_TEXT).toBe(1)
    expect(groupAuto.GROUP_LEDGER_VERSION).toBe(1)
    expect(groupAuto.groupLedgerStorageKey(ACCOUNT)).toBe(`support-group-sends:v1:${ACCOUNT}`)
    expect(groupAuto.groupLedgerStorageKey(ACCOUNT)).not.toBe(sentLedgerStorageKey(ACCOUNT))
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
        { name: 'human spoke in the group moments ago', recent: [humanUtterance()], reason: 'human_pause' },
        {
          name: 'same question answered moments ago',
          ledger: { ...emptyLedger(), dedup: { [GROUP]: { text: 'how do i request a refund?', at: NOW - 2 * MINUTE } } },
          reason: 'duplicate_question',
        },
      ],
    },
    {
      title: 'ceilings',
      cases: [
        { name: 'C8 group ceiling reached', doc: docWith({ C8: 3 }), ledger: filledLedger('group', 3), reason: 'limited_group' },
        { name: 'C9 account ceiling reached', doc: docWith({ C9: 10 }), ledger: filledLedger('account', 10), reason: 'limited_account' },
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

  it('covers all thirteen reject reasons', () => {
    const seen = new Set(cases.map(testCase => testCase.reason))
    expect([...seen].sort()).toEqual([
      'duplicate_question',
      'group_master_off',
      'group_mode_off',
      'group_unselected',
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
    expect(seen.size).toBe(13)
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

  it('skips a guard that is off and never counts its own send as a human utterance', () => {
    const utterance = humanUtterance()
    const stamp = Date.parse(utterance.createdAt!)
    expect(decide({ doc: docWith({ C7: { enabled: false, pause: 5 } }), recent: [utterance] }).allow).toBe(true)
    expect(decide({
      doc: docWith({ C6: { enabled: false, window: 10 } }),
      ledger: { ...emptyLedger(), dedup: { [GROUP]: { text: 'how do i request a refund?', at: NOW - MINUTE } } },
    }).allow).toBe(true)
    expect(decide({ recent: [utterance], ledger: { groups: { [GROUP]: [stamp] }, accountGroups: [stamp], dedup: {} } }).allow).toBe(true)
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
 * `emptyLedger()` are the "every other gate passes" fixture, so `allow` here is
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
    expect(decide({ doc: cellSeven(), recent: [humanUtterance()] })).toEqual({ allow: false, reason: 'human_pause' })
    expect(decide({ doc: docWith({ C1: false, C8: 3, C2: [groupRow({ mode: 'on' })] }), ledger: filledLedger('group', 3) }))
      .toEqual({ allow: false, reason: 'limited_group' })
    expect(decide({ doc: docWith({ C1: false, C9: 10, C2: [groupRow({ mode: 'on' })] }), ledger: filledLedger('account', 10) }))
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
    const ledger: GroupSendLedger = { groups: { [GROUP]: [NOW - MINUTE, NOW - 2 * MINUTE] }, accountGroups: [NOW - MINUTE, NOW - 2 * MINUTE], dedup: {} }
    expect(decide({ doc: docWith({ C8: 2, C9: 2 }), ledger })).toEqual({ allow: false, reason: 'limited_group' })
  })

  it('keeps a forced-on group inside C8 and C7', () => {
    expect(decide({ doc: docWith({ C8: 3, C2: [groupRow({ mode: 'on' })] }), ledger: filledLedger('group', 3) }))
      .toEqual({ allow: false, reason: 'limited_group' })
    expect(decide({ doc: docWith({ C2: [groupRow({ mode: 'on' })] }), recent: [humanUtterance()] }))
      .toEqual({ allow: false, reason: 'human_pause' })
  })

  it('meters a group only against group buckets', () => {
    // The direct scopes are passed empty on purpose: a full group ledger blocks and
    // an empty one allows, whichever way a direct budget is configured.
    expect(decide({ doc: docWith({ C8: 1 }), ledger: filledLedger('group', 1) }).allow).toBe(false)
    expect(decide({ doc: docWith({ C8: 1 }) }).allow).toBe(true)
  })
})

describe('group ledger', () => {
  it('writes only the group scopes, under its own key and account', () => {
    groupAuto.recordGroupSend({ accountId: ACCOUNT, groupId: GROUP, at: NOW - MINUTE }, NOW)
    const key = groupAuto.groupLedgerStorageKey(ACCOUNT)
    const stored = JSON.parse(window.localStorage.getItem(key)!) as Record<string, unknown>
    expect(Object.keys(stored).sort()).toEqual(['accountGroups', 'dedup', 'groups', 'version'])
    expect(stored.groups).toEqual({ [GROUP]: [NOW - MINUTE] })
    expect(stored.accountGroups).toEqual([NOW - MINUTE])
    expect(Object.keys(window.localStorage)).toEqual([key])
    expect(window.localStorage.getItem(sentLedgerStorageKey(ACCOUNT))).toBeNull()
    groupAuto.recordGroupSend({ accountId: 'acct-other', groupId: GROUP, at: NOW - MINUTE }, NOW)
    expect(groupAuto.loadGroupLedger(ACCOUNT, NOW).accountGroups).toEqual([NOW - MINUTE])
    expect(groupAuto.loadGroupLedger('acct-other', NOW).accountGroups).toEqual([NOW - MINUTE])
  })

  it('drops stamps and watermarks older than the 24-hour retention', () => {
    const old = NOW - 25 * 60 * MINUTE
    window.localStorage.setItem(groupAuto.groupLedgerStorageKey(ACCOUNT), JSON.stringify({
      version: groupAuto.GROUP_LEDGER_VERSION,
      groups: { [GROUP]: [old, NOW - MINUTE] },
      accountGroups: [old, NOW - MINUTE],
      dedup: { [GROUP]: { text: 'stale question', at: old }, 'other@chatroom': { text: 'fresh question', at: NOW - MINUTE } },
    }))
    const ledger = groupAuto.loadGroupLedger(ACCOUNT, NOW)
    expect(ledger.groups[GROUP]).toEqual([NOW - MINUTE])
    expect(ledger.accountGroups).toEqual([NOW - MINUTE])
    expect(Object.keys(ledger.dedup)).toEqual(['other@chatroom'])
  })

  it('caps one bucket at 500 and the whole document at 5000', () => {
    // Newest-first seeding, so the oldest stamps are the ones that must go.
    const overfull = Array.from({ length: 600 }, (_, index) => NOW - index * 1000)
    window.localStorage.setItem(groupAuto.groupLedgerStorageKey(ACCOUNT), JSON.stringify({
      version: groupAuto.GROUP_LEDGER_VERSION,
      groups: { [GROUP]: overfull },
      accountGroups: [],
      dedup: {},
    }))
    const capped = groupAuto.loadGroupLedger(ACCOUNT, NOW)
    expect(capped.groups[GROUP]).toHaveLength(500)
    expect(capped.groups[GROUP]).toContain(NOW - 1000)
    expect(capped.groups[GROUP]).not.toContain(overfull[overfull.length - 1])
    const manyGroups: Record<string, number[]> = {}
    for (let index = 0; index < 11; index += 1)
      manyGroups[`group-${index}@chatroom`] = Array.from({ length: 500 }, (_, stamp) => NOW - stamp * 1000)
    window.localStorage.setItem(groupAuto.groupLedgerStorageKey(ACCOUNT), JSON.stringify({
      version: groupAuto.GROUP_LEDGER_VERSION,
      groups: manyGroups,
      accountGroups: [],
      dedup: {},
    }))
    const fitted = groupAuto.loadGroupLedger(ACCOUNT, NOW)
    const total = Object.values(fitted.groups).reduce((sum, list) => sum + list.length, 0)
    expect(total).toBeLessThanOrEqual(5000)
    expect(Object.values(fitted.groups).flat()).toContain(NOW - 1000)
  })

  it('writes nothing for a blank account, group id or question', () => {
    groupAuto.recordGroupSend({ accountId: '', groupId: GROUP }, NOW)
    groupAuto.recordGroupSend({ accountId: ACCOUNT, groupId: '' }, NOW)
    groupAuto.recordGroupQuestion({ accountId: '', groupId: GROUP, text: 'question' }, NOW)
    groupAuto.recordGroupQuestion({ accountId: ACCOUNT, groupId: '', text: 'question' }, NOW)
    groupAuto.recordGroupQuestion({ accountId: ACCOUNT, groupId: GROUP, text: '   ' }, NOW)
    expect(Object.keys(window.localStorage)).toEqual([])
    expect(groupAuto.loadGroupLedger(ACCOUNT, NOW)).toEqual(emptyLedger())
  })

  it('reads damaged stored bytes as an empty ledger without throwing', () => {
    const key = groupAuto.groupLedgerStorageKey(ACCOUNT)
    window.localStorage.setItem(key, '{not json')
    expect(() => groupAuto.loadGroupLedger(ACCOUNT, NOW)).not.toThrow()
    expect(groupAuto.loadGroupLedger(ACCOUNT, NOW)).toEqual(emptyLedger())
    window.localStorage.setItem(key, JSON.stringify({ version: 99, groups: { [GROUP]: [NOW] }, accountGroups: [NOW], dedup: {} }))
    expect(groupAuto.loadGroupLedger(ACCOUNT, NOW)).toEqual(emptyLedger())
    window.localStorage.setItem(key, JSON.stringify({
      version: groupAuto.GROUP_LEDGER_VERSION,
      groups: 'nope',
      threads: { [GROUP]: [NOW] },
      customers: { wxid_visitor: [NOW] },
      accountGroups: [NOW, 'x', null, Number.POSITIVE_INFINITY],
      dedup: { [GROUP]: { text: '', at: NOW }, other: { text: 'kept' } },
    }))
    expect(groupAuto.loadGroupLedger(ACCOUNT, NOW)).toEqual({ groups: {}, accountGroups: [NOW], dedup: {} })
    expect(() => groupAuto.recordGroupSend({ accountId: ACCOUNT, groupId: GROUP }, NOW)).not.toThrow()
  })

  it('returns copied scopes, isolates other groups and clears on request', () => {
    groupAuto.recordGroupSend({ accountId: ACCOUNT, groupId: GROUP }, NOW)
    const missing = groupAuto.groupSentScopes(ACCOUNT, 'other@chatroom', NOW)
    expect(missing.groupSentAt).toEqual([])
    expect(missing.accountGroupSentAt).toEqual([NOW])
    const scopes = groupAuto.groupSentScopes(ACCOUNT, GROUP, NOW)
    expect(scopes).toEqual({ groupSentAt: [NOW], accountGroupSentAt: [NOW] })
    scopes.groupSentAt.push(0)
    scopes.accountGroupSentAt.push(0)
    expect(groupAuto.loadGroupLedger(ACCOUNT, NOW).accountGroups).toHaveLength(1)
    groupAuto.clearGroupLedger(ACCOUNT)
    expect(window.localStorage.getItem(groupAuto.groupLedgerStorageKey(ACCOUNT))).toBeNull()
    expect(groupAuto.loadGroupLedger(ACCOUNT, NOW)).toEqual(emptyLedger())
    expect(() => groupAuto.clearGroupLedger('')).not.toThrow()
  })

  it('records the question watermark without touching a stamp bucket', () => {
    groupAuto.recordGroupSend({ accountId: ACCOUNT, groupId: GROUP, at: NOW - MINUTE }, NOW)
    const before = groupAuto.loadGroupLedger(ACCOUNT, NOW)
    groupAuto.recordGroupQuestion({ accountId: ACCOUNT, groupId: GROUP, text: '  How   DO I\n refund? ', at: NOW }, NOW)
    const after = groupAuto.loadGroupLedger(ACCOUNT, NOW)
    expect(after.groups).toEqual(before.groups)
    expect(after.accountGroups).toEqual(before.accountGroups)
    expect(after.dedup[GROUP]).toEqual({ text: 'how do i refund?', at: NOW })
    expect(groupAuto.normalizeQuestionText('  A\t B \n C ')).toBe('a b c')
    expect(groupAuto.normalizeQuestionText(null)).toBe('')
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
