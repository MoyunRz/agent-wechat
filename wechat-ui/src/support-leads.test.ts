import { beforeEach, describe, expect, it } from 'vitest'
import {
  clearSupportLead,
  defaultSupportLead,
  getSupportLeadSnapshot,
  loadSupportLead,
  saveSupportLead,
  subscribeSupportLeads,
  SUPPORT_LEAD_SUMMARY_MAX_CHARS,
  supportLeadsStorageKey,
} from './support-leads'
import {
  defaultSupportRulesDocument,
  resetSupportRules,
  saveSupportRules,
  supportRulesStorageKey,
} from './support-rules'

const ACCOUNT = 'account-1'
const OTHER_ACCOUNT = 'account-2'
const THREAD = 'wxid_customer_a'
const OTHER_THREAD = 'wxid_customer_b'

function leadsRaw(accountId: string = ACCOUNT): string | null {
  return window.localStorage.getItem(supportLeadsStorageKey(accountId))
}

function storeLeadsRaw(value: string, accountId: string = ACCOUNT): void {
  window.localStorage.setItem(supportLeadsStorageKey(accountId), value)
}

function withNow<T>(value: number, run: () => T): T {
  const original = Date.now
  Date.now = () => value
  try {
    return run()
  }
  finally {
    Date.now = original
  }
}

beforeEach(() => {
  window.localStorage.clear()
})

describe('leads storage keys', () => {
  it('K1 uses the exact leads key, separate from the rules key', () => {
    expect(supportLeadsStorageKey('acct-7')).toBe('wx-support-leads-acct-7')
    expect(supportLeadsStorageKey('acct-7')).not.toContain('-demo-')
    expect(supportLeadsStorageKey('acct-7')).not.toBe(supportRulesStorageKey('acct-7'))
  })

  it('K2 leads and rules never share one entry', () => {
    saveSupportLead(ACCOUNT, THREAD, { intent: 'high' })
    expect(leadsRaw()).not.toBeNull()
    expect(window.localStorage.getItem(supportRulesStorageKey(ACCOUNT))).toBeNull()
    saveSupportRules(ACCOUNT, defaultSupportRulesDocument())
    expect(window.localStorage.getItem(supportRulesStorageKey(ACCOUNT))).not.toBeNull()
    // The rules write left the leads document alone.
    expect(JSON.parse(leadsRaw() ?? '{}').leads[THREAD].intent).toBe('high')
  })
})

describe('lead defaults and reads', () => {
  it('D1 defaultSupportLead equals the PRD D1–D7 default column', () => {
    expect(defaultSupportLead()).toEqual({
      intent: 'unknown',
      categories: [],
      budget: 'unknown',
      contact: '',
      summary: '',
      nextStep: '',
      status: 'new',
      updatedAt: 0,
    })
    expect(SUPPORT_LEAD_SUMMARY_MAX_CHARS).toBe(80)
  })

  it('D2 an unseen thread or account reads the defaults', () => {
    expect(loadSupportLead(ACCOUNT, THREAD)).toEqual(defaultSupportLead())
    expect(loadSupportLead(OTHER_ACCOUNT, THREAD)).toEqual(defaultSupportLead())
  })

  it('D3 corrupt JSON, wrong version and non-objects yield defaults', () => {
    for (const raw of ['{oops', 'null', '"x"', '[1]', JSON.stringify({ version: 2, leads: { [THREAD]: { intent: 'high' } } })]) {
      storeLeadsRaw(raw)
      expect(loadSupportLead(ACCOUNT, THREAD)).toEqual(defaultSupportLead())
    }
  })

  it('D4 localized labels and wrong types fall back field by field', () => {
    storeLeadsRaw(JSON.stringify({
      version: 1,
      leads: {
        [THREAD]: {
          intent: '高',
          categories: '产品咨询',
          budget: '1万+',
          contact: 42,
          summary: null,
          nextStep: '约电话',
          status: '新线索',
          updatedAt: 'yesterday',
        },
      },
    }))
    expect(loadSupportLead(ACCOUNT, THREAD)).toEqual(defaultSupportLead())
  })
})

describe('lead writes', () => {
  it('W1 a full canonical card round-trips', () => {
    const saved = withNow(1_700_000_000_000, () => saveSupportLead(ACCOUNT, THREAD, {
      intent: 'high',
      categories: ['产品咨询', '价格咨询', 'custom:批发'],
      budget: '5000_20000',
      contact: '138****8888',
      summary: '想了解价格，方便电话',
      nextStep: 'call',
      status: 'following',
    }))
    expect(saved.updatedAt).toBe(1_700_000_000_000)
    const loaded = loadSupportLead(ACCOUNT, THREAD)
    expect(loaded).toEqual(saved)
    expect(loaded.intent).toBe('high')
    expect(loaded.budget).toBe('5000_20000')
    expect(loaded.nextStep).toBe('call')
    expect(loaded.status).toBe('following')
    const stored = JSON.parse(leadsRaw() ?? '{}') as { version: number, leads: Record<string, unknown> }
    expect(stored.version).toBe(1)
    expect(stored.leads[THREAD]).toBeDefined()
  })

  it('W2 patches merge into the stored card and bump updatedAt', () => {
    withNow(1_700_000_000_000, () => saveSupportLead(ACCOUNT, THREAD, { intent: 'medium', summary: '初版摘要' }))
    const merged = withNow(1_700_000_060_000, () => saveSupportLead(ACCOUNT, THREAD, { status: 'won' }))
    expect(merged.intent).toBe('medium')
    expect(merged.summary).toBe('初版摘要')
    expect(merged.status).toBe('won')
    expect(merged.updatedAt).toBe(1_700_000_060_000)
    expect(loadSupportLead(ACCOUNT, THREAD)).toEqual(merged)
  })

  it('W3 an explicit updatedAt in the patch is honored', () => {
    const saved = saveSupportLead(ACCOUNT, THREAD, { intent: 'low', updatedAt: 1_600_000_000_000 })
    expect(saved.updatedAt).toBe(1_600_000_000_000)
    expect(loadSupportLead(ACCOUNT, THREAD).updatedAt).toBe(1_600_000_000_000)
  })

  it('W4 D5 summaries are truncated to 80 characters on save', () => {
    const ascii = saveSupportLead(ACCOUNT, 't-ascii', { summary: 'a'.repeat(100) })
    expect(ascii.summary).toHaveLength(80)
    const cjk = saveSupportLead(ACCOUNT, 't-cjk', { summary: '客'.repeat(100) })
    expect(Array.from(cjk.summary)).toHaveLength(80)
    expect(cjk.summary).toBe('客'.repeat(80))
    const emoji = saveSupportLead(ACCOUNT, 't-emoji', { summary: '🙂'.repeat(100) })
    // Code points, not UTF-16 units: no surrogate gets cut in half.
    expect(Array.from(emoji.summary)).toHaveLength(80)
    const exact = saveSupportLead(ACCOUNT, 't-exact', { summary: '客'.repeat(80) })
    expect(exact.summary).toHaveLength(80)
    expect(loadSupportLead(ACCOUNT, 't-ascii').summary).toBe('a'.repeat(80))
  })

  it('W5 categories drop non-strings, blanks and duplicates', () => {
    // The cast is deliberate: stored data of foreign shapes must not survive.
    const dirty = ['产品咨询', '产品咨询', ' 售后 ', 42, '', '  ', 'custom:批发'] as unknown as string[]
    const saved = saveSupportLead(ACCOUNT, THREAD, { categories: dirty })
    expect(saved.categories).toEqual(['产品咨询', '售后', 'custom:批发'])
  })

  it('W6 an empty thread id yields defaults and writes nothing', () => {
    expect(saveSupportLead(ACCOUNT, '', { intent: 'high' })).toEqual(defaultSupportLead())
    expect(leadsRaw()).toBeNull()
  })
})

describe('isolation', () => {
  it('I1 cards are separate per thread', () => {
    saveSupportLead(ACCOUNT, THREAD, { intent: 'high', status: 'won' })
    expect(loadSupportLead(ACCOUNT, OTHER_THREAD)).toEqual(defaultSupportLead())
  })

  it('I2 cards are separate per account (PRD scenario 13)', () => {
    saveSupportLead(ACCOUNT, THREAD, { intent: 'high' })
    expect(loadSupportLead(OTHER_ACCOUNT, THREAD)).toEqual(defaultSupportLead())
    saveSupportLead(OTHER_ACCOUNT, THREAD, { intent: 'low' })
    expect(loadSupportLead(ACCOUNT, THREAD).intent).toBe('high')
    expect(loadSupportLead(OTHER_ACCOUNT, THREAD).intent).toBe('low')
  })

  it('I3 resetting the rules document keeps every lead (review F3)', () => {
    const doc = defaultSupportRulesDocument()
    doc.rules.A1 = true
    saveSupportRules(ACCOUNT, doc)
    saveSupportLead(ACCOUNT, THREAD, { intent: 'high', summary: '预算 1 万左右' })
    saveSupportLead(ACCOUNT, OTHER_THREAD, { status: 'following' })
    resetSupportRules(ACCOUNT)
    expect(loadSupportLead(ACCOUNT, THREAD).intent).toBe('high')
    expect(loadSupportLead(ACCOUNT, THREAD).summary).toBe('预算 1 万左右')
    expect(loadSupportLead(ACCOUNT, OTHER_THREAD).status).toBe('following')
    expect(leadsRaw()).not.toBeNull()
  })
})

describe('clearing', () => {
  it('C1 clear removes one card and leaves the others', () => {
    saveSupportLead(ACCOUNT, THREAD, { intent: 'high' })
    saveSupportLead(ACCOUNT, OTHER_THREAD, { intent: 'low' })
    clearSupportLead(ACCOUNT, THREAD)
    expect(loadSupportLead(ACCOUNT, THREAD)).toEqual(defaultSupportLead())
    expect(loadSupportLead(ACCOUNT, OTHER_THREAD).intent).toBe('low')
    expect(JSON.parse(leadsRaw() ?? '{}').leads[THREAD]).toBeUndefined()
  })

  it('C2 clearing an unseen thread writes nothing', () => {
    saveSupportLead(ACCOUNT, THREAD, { intent: 'high' })
    const before = leadsRaw()
    const document = clearSupportLead(ACCOUNT, OTHER_THREAD)
    expect(document.leads[THREAD]?.intent).toBe('high')
    expect(leadsRaw()).toBe(before)
  })
})

describe('React snapshot binding', () => {
  it('N1 snapshots keep their identity between writes, defaults included', () => {
    const missing = getSupportLeadSnapshot(ACCOUNT, THREAD)
    expect(missing).toEqual(defaultSupportLead())
    expect(getSupportLeadSnapshot(ACCOUNT, THREAD)).toBe(missing)
    const saved = saveSupportLead(ACCOUNT, THREAD, { intent: 'high' })
    const snap = getSupportLeadSnapshot(ACCOUNT, THREAD)
    expect(snap).not.toBe(missing)
    expect(snap).toEqual(saved)
    expect(getSupportLeadSnapshot(ACCOUNT, THREAD)).toBe(snap)
    // Another account's write must not churn this account's card.
    saveSupportLead(OTHER_ACCOUNT, THREAD, { intent: 'low' })
    expect(getSupportLeadSnapshot(ACCOUNT, THREAD)).toBe(snap)
    clearSupportLead(ACCOUNT, THREAD)
    expect(getSupportLeadSnapshot(ACCOUNT, THREAD)).not.toBe(snap)
  })

  it('N2 subscribers fire only for their own account until unsubscribed', () => {
    let calls = 0
    const stop = subscribeSupportLeads(ACCOUNT, () => { calls += 1 })
    saveSupportLead(ACCOUNT, THREAD, { intent: 'high' })
    expect(calls).toBe(1)
    saveSupportLead(OTHER_ACCOUNT, THREAD, { intent: 'low' })
    expect(calls).toBe(1)
    clearSupportLead(ACCOUNT, THREAD)
    expect(calls).toBe(2)
    stop()
    saveSupportLead(ACCOUNT, THREAD, { intent: 'medium' })
    expect(calls).toBe(2)
  })
})
