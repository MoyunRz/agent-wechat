/**
 * Proves the C8/C9 group ceilings really block the group send path, and that the
 * direct (single-chat) path cannot reach those buckets at all (contract C9.4-1).
 *
 * Recording a group send in the ledger's group bucket is not the proof:
 * `checkFrequency` skips any layer whose limit is `null`
 * (`if (limit === null) continue`), so a limit that never reaches the checker
 * blocks nothing. Every case below asserts the blocking return value itself.
 */

import { beforeEach, describe, expect, it } from 'vitest'
import { directFrequencyLimits, groupFrequencyLimits } from './support-auto'
import { checkFrequency } from './support-risk'
import {
  defaultSupportRulesDocument,
  getSupportRulesSnapshot,
  saveSupportRules,
} from './support-rules'

const ACCOUNT = 'acct-frequency-limits'
const MINUTE = 60 * 1000

/** Fixed clock: the rolling one-hour windows never depend on real time. */
const NOW = Date.parse('2026-11-27T10:00:00.000Z')

/** Saves a rule document with the given C8/C9 ceilings over the PRD defaults. */
function saveDoc(overrides: { C8?: number, C9?: number } = {}) {
  const base = defaultSupportRulesDocument()
  return saveSupportRules(ACCOUNT, {
    ...base,
    rules: {
      ...base.rules,
      C8: overrides.C8 ?? base.rules.C8,
      C9: overrides.C9 ?? base.rules.C9,
    },
  })
}

/** `count` sends inside the same rolling hour, the newest at `NOW`. */
function filledHour(count: number): number[] {
  return Array.from({ length: count }, (_, offset) => NOW - offset * MINUTE)
}

const NO_DIRECT_SENDS = {
  threadSentAt: [] as readonly number[],
  customerSentAt: [] as readonly number[],
}

beforeEach(() => {
  window.localStorage.clear()
})

describe('group frequency limits block the group path', () => {
  it('stops at C8 with the group layer and the configured ceiling', () => {
    const doc = saveDoc({ C8: 3, C9: 10 })
    expect(doc.rules.C8).toBe(3)

    // One below the ceiling still passes.
    expect(checkFrequency({
      now: NOW,
      limits: groupFrequencyLimits(doc),
      ...NO_DIRECT_SENDS,
      groupSentAt: filledHour(2),
      accountGroupSentAt: [],
    })).toEqual({ allowed: true })

    // The C8th send inside the window blocks, reporting the group layer.
    expect(checkFrequency({
      now: NOW,
      limits: groupFrequencyLimits(doc),
      ...NO_DIRECT_SENDS,
      groupSentAt: filledHour(3),
      accountGroupSentAt: [],
    })).toEqual({ allowed: false, layer: 'group', limit: 3, count: 3 })
  })

  it('stops at C9 with the account layer', () => {
    const doc = saveDoc({ C8: 3, C9: 10 })
    expect(doc.rules.C9).toBe(10)

    // The per-group bucket is empty, so the account ceiling is what stops it.
    expect(checkFrequency({
      now: NOW,
      limits: groupFrequencyLimits(doc),
      ...NO_DIRECT_SENDS,
      groupSentAt: [],
      accountGroupSentAt: filledHour(9),
    })).toEqual({ allowed: true })
    expect(checkFrequency({
      now: NOW,
      limits: groupFrequencyLimits(doc),
      ...NO_DIRECT_SENDS,
      groupSentAt: [],
      accountGroupSentAt: filledHour(10),
    })).toEqual({ allowed: false, layer: 'account', limit: 10, count: 10 })
  })

  it('evaluates the account layer even when the group layer still has room', () => {
    const doc = saveDoc({ C8: 20, C9: 10 })
    // Room in this group, exhausted across the account's groups.
    expect(checkFrequency({
      now: NOW,
      limits: groupFrequencyLimits(doc),
      ...NO_DIRECT_SENDS,
      groupSentAt: filledHour(4),
      accountGroupSentAt: filledHour(10),
    })).toEqual({ allowed: false, layer: 'account', limit: 10, count: 10 })
    // Both exhausted: the group layer is the one reported.
    expect(checkFrequency({
      now: NOW,
      limits: groupFrequencyLimits(doc),
      ...NO_DIRECT_SENDS,
      groupSentAt: filledHour(20),
      accountGroupSentAt: filledHour(10),
    })).toEqual({ allowed: false, layer: 'group', limit: 20, count: 20 })
  })

  it('uses the PRD default ceilings C8=6 and C9=20', () => {
    const doc = saveDoc()
    expect(groupFrequencyLimits(doc)).toEqual({
      perThreadHour: null,
      perCustomerDay: null,
      perGroupHour: 6,
      accountGroupHour: 20,
    })
    expect(checkFrequency({
      now: NOW,
      limits: groupFrequencyLimits(doc),
      ...NO_DIRECT_SENDS,
      groupSentAt: filledHour(6),
      accountGroupSentAt: [],
    })).toEqual({ allowed: false, layer: 'group', limit: 6, count: 6 })
  })
})

describe('direct frequency limits cannot reach the group buckets', () => {
  it('allows a direct check even with both group buckets used up', () => {
    const doc = saveDoc({ C8: 3, C9: 10 })
    const filled = {
      groupSentAt: filledHour(3),
      accountGroupSentAt: filledHour(10),
    }
    // The same buckets the group path stops on...
    expect(checkFrequency({
      now: NOW,
      limits: groupFrequencyLimits(doc),
      ...NO_DIRECT_SENDS,
      ...filled,
    })).toEqual({ allowed: false, layer: 'group', limit: 3, count: 3 })
    // ...are structurally skipped by the direct limits.
    expect(checkFrequency({
      now: NOW,
      limits: directFrequencyLimits(doc),
      ...NO_DIRECT_SENDS,
      ...filled,
    })).toEqual({ allowed: true })
  })

  it('pins the group layers to null and reads C8/C9 from the rules', () => {
    const doc = saveDoc({ C8: 3, C9: 10 })
    expect(getSupportRulesSnapshot(ACCOUNT).rules.C8).toBe(3)
    expect(getSupportRulesSnapshot(ACCOUNT).rules.C9).toBe(10)
    const direct = directFrequencyLimits(doc)
    expect(direct.perGroupHour).toBeNull()
    expect(direct.accountGroupHour).toBeNull()
    expect(direct.perThreadHour).toBe(doc.rules.A10)
    expect(direct.perCustomerDay).toBe(doc.rules.A11)
    const group = groupFrequencyLimits(doc)
    expect(group.perGroupHour).toBe(doc.rules.C8)
    expect(group.accountGroupHour).toBe(doc.rules.C9)
    expect(group.perThreadHour).toBeNull()
    expect(group.perCustomerDay).toBeNull()
  })
})
