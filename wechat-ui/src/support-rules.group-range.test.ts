/**
 * C7 per-group mention range, storage layer only (work order item 3).
 *
 * `range: 'follow'` is an inherit marker: it means "use the account C3 scope"
 * and must never be copied into, or rewritten by, the account-level value.
 * Resolving the effective range for an inbound group message belongs to the
 * group inbound path (W4, codex); there is no such resolver in this baseline,
 * so that half is reported BLOCKED rather than asserted with a stand-in.
 */
import { beforeEach, describe, expect, it } from 'vitest'
import {
  defaultSupportRulesDocument,
  loadSupportRules,
  saveSupportRules,
  supportRulesStorageKey,
  type SupportGroupRule,
} from './support-rules'

const ACCOUNT = 'acct-range'

function row(id: string, patch: Partial<SupportGroupRule> = {}): SupportGroupRule {
  return {
    id,
    name: id,
    selected: true,
    mode: 'follow',
    prompt: '',
    range: 'follow',
    ...patch,
  }
}

function storeRaw(raw: string): void {
  window.localStorage.setItem(supportRulesStorageKey(ACCOUNT), raw)
}

beforeEach(() => {
  window.localStorage.clear()
})

describe('C7 per-group range: normalization', () => {
  it('a legacy row without range loads as follow', () => {
    const doc = defaultSupportRulesDocument()
    storeRaw(JSON.stringify({
      ...doc,
      rules: { ...doc.rules, C2: [{ id: 'legacy', name: 'Legacy', selected: true, mode: 'follow', prompt: '' }] },
    }))
    expect(loadSupportRules(ACCOUNT).rules.C2[0].range).toBe('follow')
  })

  it.each([
    ['an unknown string', 'mentions_everyone'],
    ['an empty string', ''],
    ['a number', 7],
    ['null', null],
    ['an object', { range: 'mentions_self' }],
  ])('%s normalizes to follow', (_label, value) => {
    const doc = defaultSupportRulesDocument()
    storeRaw(JSON.stringify({
      ...doc,
      rules: {
        ...doc.rules,
        C2: [{ id: 'bad', name: 'Bad', selected: true, mode: 'follow', prompt: '', range: value }],
      },
    }))
    expect(loadSupportRules(ACCOUNT).rules.C2[0].range).toBe('follow')
  })
})

describe('C7 per-group range: persistence', () => {
  it('round-trips all three allowed values and preserves row order', () => {
    const doc = defaultSupportRulesDocument()
    const rows = [
      row('group-follow', { range: 'follow' }),
      row('group-self', { range: 'mentions_self' }),
      row('group-all', { range: 'mentions_self_or_all' }),
    ]
    saveSupportRules(ACCOUNT, { ...doc, rules: { ...doc.rules, C2: rows } })

    const loaded = loadSupportRules(ACCOUNT)
    expect(loaded.rules.C2.map(group => [group.id, group.range])).toEqual([
      ['group-follow', 'follow'],
      ['group-self', 'mentions_self'],
      ['group-all', 'mentions_self_or_all'],
    ])
  })

  it('a follow row stays follow when an unrelated rule is saved', () => {
    const doc = defaultSupportRulesDocument()
    saveSupportRules(ACCOUNT, { ...doc, rules: { ...doc.rules, C2: [row('group-a')] } })

    const loaded = loadSupportRules(ACCOUNT)
    saveSupportRules(ACCOUNT, { ...loaded, rules: { ...loaded.rules, A1: true } })

    expect(loadSupportRules(ACCOUNT).rules.C2[0].range).toBe('follow')
  })

  it('changing the account C3 scope never rewrites a stored follow row', () => {
    const doc = defaultSupportRulesDocument()
    saveSupportRules(ACCOUNT, { ...doc, rules: { ...doc.rules, C2: [row('group-a')] } })
    expect(loadSupportRules(ACCOUNT).rules.C3).toBe('mentions_self')

    const loaded = loadSupportRules(ACCOUNT)
    saveSupportRules(ACCOUNT, { ...loaded, rules: { ...loaded.rules, C3: 'mentions_self_or_all' } })

    const after = loadSupportRules(ACCOUNT)
    expect(after.rules.C3).toBe('mentions_self_or_all')
    // The marker keeps inheriting: it must not be frozen to the old or new value.
    expect(after.rules.C2[0].range).toBe('follow')
  })
})
