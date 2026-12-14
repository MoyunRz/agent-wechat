import { readFileSync } from 'node:fs'
import { beforeEach, describe, expect, it } from 'vitest'
import {
  defaultSupportRules,
  defaultSupportRulesDocument,
  effectiveAutoReplyEnabled,
  getSupportRulesSnapshot,
  hasEnabledAutoSwitch,
  hasStoredSupportRules,
  loadSupportRules,
  mentionAllAckKey,
  resetSupportRules,
  SUPPORT_A3_TEMPLATES,
  SUPPORT_A6_TEMPLATES,
  SUPPORT_B5_TEMPLATES,
  SUPPORT_HOUR_OPTIONS,
  SUPPORT_RULES_VERSION,
  saveSupportRules,
  setMasterEnabled,
  setThreadOverride,
  subscribeSupportRules,
  supportRulesStorageKey,
  threadOverrideFor,
  updateSupportRules,
  type SupportRules,
  type SupportRulesDocument,
  type SupportThreadOverride,
} from './support-rules'

const ACCOUNT = 'account-1'
const OTHER_ACCOUNT = 'account-2'

/** The PRD 6.2–6.5 default column, written out independently of the module. */
function prdDefaultRules(): SupportRules {
  return {
    A1: false,
    A2: 'silent8',
    A3: { enabled: false, text: '您好，{客户昵称}，我是{账号昵称}的客服助手，请问有什么可以帮您？' },
    A4: ['退款', '投诉', '转人工', '人工客服', '律师', '报警'],
    A5: 'retry_then_human',
    A6: '您的问题我已记录，稍后由人工客服为您详细解答。',
    A7: 500,
    A8: { enabled: false, start: '09:00', end: '18:00' },
    A9: { enabled: true, start: '22:00', end: '08:00' },
    A10: 10,
    A11: 30,
    A12: { enabled: true, pause: 5 },
    B1: false,
    B2: false,
    B3: '',
    B4: '',
    B5: { enabled: false, text: '您好，很高兴认识您，请问有什么可以帮您？' },
    B6: 5,
    B7: 20,
    B8: 'stop',
    C1: false,
    C2: [],
    C3: 'mentions_self',
    C4: true,
    C6: { enabled: true, window: 10 },
    C7: { enabled: true, pause: 5 },
    C8: 6,
    C9: 20,
    D8: false,
    D9: { first: true, every: true, manual: false },
    D10: true,
  }
}

function prdDefaultDocument(): SupportRulesDocument {
  return {
    version: 1,
    updatedAt: 0,
    masterEnabled: false,
    everEnabled: false,
    acknowledged: {},
    rules: prdDefaultRules(),
    threadOverrides: {},
  }
}

function storedRaw(accountId: string = ACCOUNT): string | null {
  return window.localStorage.getItem(supportRulesStorageKey(accountId))
}

function storeRaw(value: string, accountId: string = ACCOUNT): void {
  window.localStorage.setItem(supportRulesStorageKey(accountId), value)
}

/** Pin Date.now so updatedAt assertions are exact. */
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

describe('rules storage keys', () => {
  it('K1 uses the exact contract key without the demo namespace', () => {
    expect(supportRulesStorageKey('acct-7')).toBe('wx-support-rules-acct-7')
    expect(supportRulesStorageKey('acct-7')).not.toContain('-demo-')
    expect(SUPPORT_RULES_VERSION).toBe(1)
  })

  it('K2 never mentions the prototype demo namespace in either module', () => {
    for (const file of ['./support-rules.ts', './support-leads.ts']) {
      const source = readFileSync(new URL(file, import.meta.url), 'utf8')
      expect(source).not.toContain('-demo-')
    }
  })
})

describe('PRD defaults', () => {
  it('D1 defaultSupportRules equals the full PRD matrix default column', () => {
    expect(defaultSupportRules()).toEqual(prdDefaultRules())
  })

  it('D2 defaultSupportRulesDocument equals the full default document', () => {
    expect(defaultSupportRulesDocument()).toEqual(prdDefaultDocument())
  })

  it('D3 F4 hour options cover all 24 hour marks', () => {
    expect(SUPPORT_HOUR_OPTIONS).toEqual([
      '00:00', '01:00', '02:00', '03:00', '04:00', '05:00',
      '06:00', '07:00', '08:00', '09:00', '10:00', '11:00',
      '12:00', '13:00', '14:00', '15:00', '16:00', '17:00',
      '18:00', '19:00', '20:00', '21:00', '22:00', '23:00',
    ])
    expect(SUPPORT_HOUR_OPTIONS).toHaveLength(24)
    expect(SUPPORT_HOUR_OPTIONS[0]).toBe('00:00')
    expect(SUPPORT_HOUR_OPTIONS[23]).toBe('23:00')
  })

  it('D4 F8 template defaults are the real PRD sentences, never the labels', () => {
    const rules = defaultSupportRules()
    expect(rules.A3.text).toBe('您好，{客户昵称}，我是{账号昵称}的客服助手，请问有什么可以帮您？')
    expect(rules.A3.text).not.toBe('模板 1')
    expect(rules.A6).toBe('您的问题我已记录，稍后由人工客服为您详细解答。')
    expect(rules.B5.text).toBe('您好，很高兴认识您，请问有什么可以帮您？')
    expect(rules.B5.text).not.toBe('模板 1')
    // The dropdown presets are exported so the UI maps to texts, not labels.
    expect(SUPPORT_A3_TEMPLATES[0]).toBe(rules.A3.text)
    expect(SUPPORT_A6_TEMPLATES[0]).toBe(rules.A6)
    expect(SUPPORT_B5_TEMPLATES[0]).toBe(rules.B5.text)
    expect(rules.A3.enabled).toBe(false)
    expect(rules.B5.enabled).toBe(false)
  })

  it('D5 B2 is the single MVP all-sources checkbox and defaults unchecked', () => {
    expect(defaultSupportRules().B2).toBe(false)
  })

  it('D6 every call returns fresh mutable copies', () => {
    const first = defaultSupportRules()
    const second = defaultSupportRules()
    first.A4.push('临时词')
    first.A3.text = '改写'
    first.C2.push({ id: 'g', name: '', selected: false, mode: 'follow', prompt: '', range: 'follow' })
    expect(second).toEqual(prdDefaultRules())
  })
})

describe('load and save', () => {
  it('L1 an account with nothing stored loads the defaults', () => {
    expect(hasStoredSupportRules(ACCOUNT)).toBe(false)
    expect(loadSupportRules(ACCOUNT)).toEqual(prdDefaultDocument())
  })

  it('L2 hasStoredSupportRules flips on after a save and counts corrupt data too', () => {
    saveSupportRules(ACCOUNT, defaultSupportRulesDocument())
    expect(hasStoredSupportRules(ACCOUNT)).toBe(true)
    storeRaw('not json at all')
    expect(hasStoredSupportRules(ACCOUNT)).toBe(true)
  })

  it('L3 a full custom document round-trips through storage', () => {
    const custom = defaultSupportRulesDocument()
    custom.masterEnabled = true
    custom.acknowledged.B1 = true
    custom.threadOverrides['thread-9'] = 'off'
    custom.rules = {
      A1: true,
      A2: 'fixed30',
      A3: { enabled: true, text: '自定义欢迎语 {客户昵称}' },
      A4: ['退款', '定制词'],
      A5: 'fallback',
      A6: '抱歉，我需要确认一下，稍后回复您。',
      A7: null,
      A8: { enabled: true, start: '00:00', end: '23:00' },
      A9: { enabled: false, start: '06:00', end: '07:00' },
      A10: null,
      A11: 10,
      A12: { enabled: false, pause: 'manual' },
      B1: true,
      B2: true,
      B3: '合作',
      B4: '推广,贷款',
      B5: { enabled: true, text: '您好，已通过您的好友申请，请说说您的需求。' },
      B6: 3,
      B7: 50,
      B8: 'record_only',
      C1: true,
      C2: [{ id: 'g1@chatroom', name: '产品咨询群', selected: true, mode: 'on', prompt: '群提示词', range: 'mentions_self_or_all' }],
      C3: 'mentions_self_or_all',
      C4: false,
      C6: { enabled: false, window: 30 },
      C7: { enabled: false, pause: 15 },
      C8: 20,
      C9: 10,
      D8: true,
      D9: { first: false, every: true, manual: true },
      D10: true,
    }
    const saved = withNow(1_700_000_000_000, () => saveSupportRules(ACCOUNT, custom))
    expect(saved.updatedAt).toBe(1_700_000_000_000)
    // A1 is on, so this save flips the sticky flag on.
    expect(saved.everEnabled).toBe(true)
    expect(loadSupportRules(ACCOUNT)).toEqual(saved)
    const stored = JSON.parse(storedRaw() ?? '{}') as Record<string, unknown>
    expect(stored.version).toBe(1)
    expect((stored.rules as Record<string, unknown>).A2).toBe('fixed30')
  })

  it('L4 the persisted document is exactly one plain JSON object', () => {
    const doc = defaultSupportRulesDocument()
    // Functions and unknown keys must not survive into storage.
    const polluted = {
      ...doc,
      rules: { ...defaultSupportRules(), sneaky: () => 0 },
    } as unknown as SupportRulesDocument
    saveSupportRules(ACCOUNT, polluted)
    const stored = JSON.parse(storedRaw() ?? '{}') as Record<string, unknown>
    expect(Object.keys(stored).sort()).toEqual([
      'acknowledged', 'everEnabled', 'masterEnabled', 'rules', 'threadOverrides', 'updatedAt', 'version',
    ])
    expect(Object.keys(stored.rules as Record<string, unknown>).sort()).toEqual([
      'A1', 'A10', 'A11', 'A12', 'A2', 'A3', 'A4', 'A5', 'A6', 'A7', 'A8', 'A9',
      'B1', 'B2', 'B3', 'B4', 'B5', 'B6', 'B7', 'B8',
      'C1', 'C2', 'C3', 'C4', 'C6', 'C7', 'C8', 'C9',
      'D10', 'D8', 'D9',
    ])
  })

  it('L5 save writes the complete document and bumps updatedAt', () => {
    const first = withNow(1_700_000_000_000, () => saveSupportRules(ACCOUNT, defaultSupportRulesDocument()))
    const second = withNow(1_700_000_005_000, () => setMasterEnabled(ACCOUNT, true))
    expect(first.updatedAt).toBe(1_700_000_000_000)
    expect(second.updatedAt).toBe(1_700_000_005_000)
    expect(second.masterEnabled).toBe(true)
    expect(loadSupportRules(ACCOUNT).updatedAt).toBe(1_700_000_005_000)
    // The whole document is always present, not a partial patch.
    expect(loadSupportRules(ACCOUNT)).toEqual(second)
  })

  it('L6 load merges stored values over defaults field by field', () => {
    storeRaw(JSON.stringify({
      version: 1,
      masterEnabled: true,
      rules: { A1: true, A9: { enabled: true, start: '06:00' } },
    }))
    const loaded = loadSupportRules(ACCOUNT)
    expect(loaded.masterEnabled).toBe(true)
    expect(loaded.rules.A1).toBe(true)
    expect(loaded.rules.A9).toEqual({ enabled: true, start: '06:00', end: '08:00' })
    // Everything that was not stored keeps its PRD default.
    expect(loaded.rules.A2).toBe('silent8')
    expect(loaded.rules.A4).toEqual(prdDefaultRules().A4)
    expect(loaded.rules.B1).toBe(false)
    expect(loaded.rules.C2).toEqual([])
    expect(loaded.acknowledged).toEqual({})
    expect(loaded.threadOverrides).toEqual({})
    expect(loaded.updatedAt).toBe(0)
  })

  it('L12 an archive with the retired B7 of 50 normalizes to the default 20', () => {
    // An old archive written before PRD v1.7 ruling ③: bypass saveSupportRules, which would normalize on write.
    storeRaw(JSON.stringify({ version: 1, rules: { B7: 50 } }))
    expect(() => loadSupportRules(ACCOUNT)).not.toThrow()
    expect(loadSupportRules(ACCOUNT).rules.B7).toBe(20)
  })

  it('L7 corrupt JSON and non-object values fall back to defaults', () => {
    for (const raw of ['{oops', '', 'null', '"a string"', '[1,2]', '42']) {
      storeRaw(raw)
      expect(loadSupportRules(ACCOUNT)).toEqual(prdDefaultDocument())
    }
  })

  it('L8 a wrong document version yields the defaults', () => {
    storeRaw(JSON.stringify({ version: 2, masterEnabled: true, rules: { A1: true } }))
    expect(loadSupportRules(ACCOUNT)).toEqual(prdDefaultDocument())
    storeRaw(JSON.stringify({ masterEnabled: true, rules: { A1: true } }))
    expect(loadSupportRules(ACCOUNT)).toEqual(prdDefaultDocument())
  })

  it('L9 wrong field types fall back field by field without throwing', () => {
    storeRaw(JSON.stringify({
      version: 1,
      updatedAt: 'soon',
      masterEnabled: 'yes',
      everEnabled: 'yes',
      acknowledged: { A1: 1, B1: true, C1: 'no' },
      threadOverrides: { 't-1': 'force', 't-2': 'off', '': 'on' },
      rules: 'not-an-object',
    }))
    const loaded = loadSupportRules(ACCOUNT)
    expect(loaded.updatedAt).toBe(0)
    expect(loaded.masterEnabled).toBe(false)
    expect(loaded.everEnabled).toBe(false)
    expect(loaded.acknowledged).toEqual({ B1: true })
    expect(loaded.threadOverrides).toEqual({ 't-2': 'off' })
    expect(loaded.rules).toEqual(prdDefaultRules())
  })

  it('L10 localized labels and out-of-enum values never survive', () => {
    storeRaw(JSON.stringify({
      version: 1,
      rules: {
        A1: 'true',
        A2: '静默 8 秒',
        A3: { enabled: 'yes', text: 42 },
        A4: '退款',
        A5: '重试 1 次后转人工',
        A7: '500',
        A8: { enabled: true, start: 9, end: '18:00' },
        A10: 'unlimited',
        A12: { enabled: 'y', pause: 99 },
        B6: '5',
        B8: '停止并提示',
        C2: 'g1',
        C3: '仅 @我',
        C4: 'on',
        C6: { enabled: 'y', window: 5 },
        C7: { enabled: true, pause: 'manual' },
        D9: { first: 'y' },
        D10: 'x',
      },
    }))
    const rules = loadSupportRules(ACCOUNT).rules
    const d = prdDefaultRules()
    expect(rules.A1).toBe(d.A1)
    expect(rules.A2).toBe(d.A2)
    expect(rules.A3).toEqual(d.A3)
    expect(rules.A4).toEqual(d.A4)
    expect(rules.A5).toBe(d.A5)
    expect(rules.A7).toBe(d.A7)
    expect(rules.A8).toEqual({ enabled: true, start: '09:00', end: '18:00' })
    expect(rules.A10).toBe(d.A10)
    expect(rules.A12).toEqual(d.A12)
    expect(rules.B6).toBe(d.B6)
    expect(rules.B8).toBe(d.B8)
    expect(rules.C2).toEqual([])
    expect(rules.C3).toBe(d.C3)
    expect(rules.C4).toBe(d.C4)
    expect(rules.C6).toEqual(d.C6)
    // C12.2-1: 'manual' is now in-domain for the PRD C7 group pause, so it must
    // survive the round-trip; out-of-enum values still collapse (A12/B6/C6 above).
    expect(rules.C7).toEqual({ enabled: true, pause: 'manual' })
    expect(rules.D9).toEqual(d.D9)
    expect(rules.D10).toBe(true)
  })

  it('L11 legitimate null limits round-trip', () => {
    const doc = defaultSupportRulesDocument()
    doc.rules.A7 = null
    doc.rules.A10 = null
    doc.rules.A11 = null
    saveSupportRules(ACCOUNT, doc)
    const rules = loadSupportRules(ACCOUNT).rules
    expect(rules.A7).toBeNull()
    expect(rules.A10).toBeNull()
    expect(rules.A11).toBeNull()
  })
})

describe('account isolation (PRD scenario 13)', () => {
  it('I1 one account never reads or writes another account document', () => {
    const doc = defaultSupportRulesDocument()
    doc.rules.A1 = true
    doc.masterEnabled = true
    saveSupportRules(ACCOUNT, doc)
    expect(loadSupportRules(OTHER_ACCOUNT)).toEqual(prdDefaultDocument())
    expect(window.localStorage.getItem(supportRulesStorageKey(OTHER_ACCOUNT))).toBeNull()
    setThreadOverride(OTHER_ACCOUNT, 't-1', 'on')
    expect(loadSupportRules(ACCOUNT).rules.A1).toBe(true)
    expect(loadSupportRules(ACCOUNT).threadOverrides).toEqual({})
    expect(loadSupportRules(OTHER_ACCOUNT).threadOverrides).toEqual({ 't-1': 'on' })
  })
})

describe('hasEnabledAutoSwitch (contract §3 ruling one)', () => {
  it('S1 the untouched default state has no enabled auto switch', () => {
    // A9/A12/C6/C7 are on by default yet must not count, or scenario 1 breaks.
    expect(hasEnabledAutoSwitch(defaultSupportRules())).toBe(false)
    const rules = defaultSupportRules()
    rules.A9.enabled = true
    rules.A12 = { enabled: true, pause: 30 }
    rules.C6 = { enabled: true, window: 30 }
    rules.C7 = { enabled: true, pause: 30 }
    expect(hasEnabledAutoSwitch(rules)).toBe(false)
  })

  it('S2 every auto switch counts, including the A3/B5 templates and D8', () => {
    const triggers: Array<[string, (rules: SupportRules) => void]> = [
      ['A1', r => { r.A1 = true }],
      ['B1', r => { r.B1 = true }],
      ['C1', r => { r.C1 = true }],
      // D8 is included as a deliberately broad reading (review §5.2): lead
      // analysis is an automatic action, so an extra audit beats a missing one.
      ['D8', r => { r.D8 = true }],
      ['A3.enabled', r => { r.A3 = { ...r.A3, enabled: true } }],
      ['B5.enabled', r => { r.B5 = { ...r.B5, enabled: true } }],
    ]
    for (const [, mutate] of triggers) {
      const rules = defaultSupportRules()
      mutate(rules)
      expect(hasEnabledAutoSwitch(rules)).toBe(true)
    }
  })
})

describe('everEnabled stickiness (review §5.2)', () => {
  it('E1 toggling the master switch alone never sets everEnabled', () => {
    const on = setMasterEnabled(ACCOUNT, true)
    expect(on.masterEnabled).toBe(true)
    expect(on.everEnabled).toBe(false)
    const off = setMasterEnabled(ACCOUNT, false)
    expect(off.everEnabled).toBe(false)
  })

  it('E2 saving rules with an enabled auto switch turns it on', () => {
    const doc = defaultSupportRulesDocument()
    doc.rules.A1 = true
    expect(saveSupportRules(ACCOUNT, doc).everEnabled).toBe(true)
    // D8 alone is enough under the broad reading; A1 can be off again.
    const d8Only = defaultSupportRulesDocument()
    d8Only.rules.D8 = true
    expect(saveSupportRules(OTHER_ACCOUNT, d8Only).everEnabled).toBe(true)
  })

  it('E3 a later all-off save keeps the sticky flag', () => {
    const doc = defaultSupportRulesDocument()
    doc.rules.A1 = true
    saveSupportRules(ACCOUNT, doc)
    const after = saveSupportRules(ACCOUNT, defaultSupportRulesDocument())
    expect(after.rules.A1).toBe(false)
    expect(after.everEnabled).toBe(true)
    expect(loadSupportRules(ACCOUNT).everEnabled).toBe(true)
  })

  it('E4 the advisory flag in a saved document cannot set it by itself', () => {
    const doc = defaultSupportRulesDocument()
    doc.everEnabled = true
    expect(saveSupportRules(ACCOUNT, doc).everEnabled).toBe(false)
  })

  it('E5 a thread-override-only save never sets it', () => {
    setThreadOverride(ACCOUNT, 't-1', 'on')
    expect(loadSupportRules(ACCOUNT).everEnabled).toBe(false)
  })

  it('E6 reset clears it (review §5.2 boundary ②)', () => {
    const doc = defaultSupportRulesDocument()
    doc.rules.A1 = true
    saveSupportRules(ACCOUNT, doc)
    expect(loadSupportRules(ACCOUNT).everEnabled).toBe(true)
    const after = resetSupportRules(ACCOUNT)
    expect(after.everEnabled).toBe(false)
    expect(loadSupportRules(ACCOUNT).everEnabled).toBe(false)
  })
})

describe('thread overrides (review F5)', () => {
  it('T1 overrides persist per threadId and survive reload', () => {
    setThreadOverride(ACCOUNT, 't-on', 'on')
    setThreadOverride(ACCOUNT, 't-off', 'off')
    const reloaded = loadSupportRules(ACCOUNT)
    expect(reloaded.threadOverrides).toEqual({ 't-on': 'on', 't-off': 'off' })
    expect(threadOverrideFor(reloaded, 't-on')).toBe('on')
    expect(threadOverrideFor(reloaded, 't-off')).toBe('off')
  })

  it('T2 a thread without an override follows the account default', () => {
    const doc = loadSupportRules(ACCOUNT)
    expect(threadOverrideFor(doc, 'missing')).toBe('follow')
    expect(doc.threadOverrides.missing).toBeUndefined()
  })

  it('T3 null or follow removes the entry', () => {
    setThreadOverride(ACCOUNT, 't-1', 'on')
    expect(setThreadOverride(ACCOUNT, 't-1', null).threadOverrides['t-1']).toBeUndefined()
    setThreadOverride(ACCOUNT, 't-2', 'off')
    expect(setThreadOverride(ACCOUNT, 't-2', 'follow').threadOverrides['t-2']).toBeUndefined()
    expect(loadSupportRules(ACCOUNT).threadOverrides).toEqual({})
  })

  it('T4 an empty thread id changes nothing', () => {
    setThreadOverride(ACCOUNT, 't-1', 'on')
    const before = loadSupportRules(ACCOUNT)
    expect(setThreadOverride(ACCOUNT, '', 'off')).toEqual(before)
  })

  it('T5 effectiveAutoReplyEnabled obeys the master × override × A1 truth table', () => {
    function doc(master: boolean, a1: boolean, override: SupportThreadOverride | null) {
      const base = defaultSupportRulesDocument()
      base.masterEnabled = master
      base.rules.A1 = a1
      if (override && override !== 'follow')
        base.threadOverrides['t-1'] = override
      return base
    }
    // Master off: nothing runs, not even a forced-on override.
    for (const a1 of [false, true]) {
      for (const override of ['follow', 'on', 'off'] as const)
        expect(effectiveAutoReplyEnabled(doc(false, a1, override), 't-1')).toBe(false)
    }
    // Master on, A1 off: only the forced-on override runs.
    expect(effectiveAutoReplyEnabled(doc(true, false, 'follow'), 't-1')).toBe(false)
    expect(effectiveAutoReplyEnabled(doc(true, false, 'on'), 't-1')).toBe(true)
    expect(effectiveAutoReplyEnabled(doc(true, false, 'off'), 't-1')).toBe(false)
    // Master on, A1 on: follow inherits, off blocks.
    expect(effectiveAutoReplyEnabled(doc(true, true, 'follow'), 't-1')).toBe(true)
    expect(effectiveAutoReplyEnabled(doc(true, true, 'on'), 't-1')).toBe(true)
    expect(effectiveAutoReplyEnabled(doc(true, true, 'off'), 't-1')).toBe(false)
    // A thread with no entry inherits A1 under a master-on account.
    expect(effectiveAutoReplyEnabled(doc(true, true, null), 'other')).toBe(true)
    expect(effectiveAutoReplyEnabled(doc(true, false, null), 'other')).toBe(false)
  })
})

describe('C7 group range and acknowledgements', () => {
  // Invalidation is directional (architect ruling C8.12): only a scope that
  // stops carrying `mentions_self_or_all` retires its acknowledgement.
  it('M1 the account ack survives the save that turns @everyone on', () => {
    // This is the real drawer order: acceptAsk stores the ack while the saved
    // scope is still mentions_self, then the operator presses save.
    const stored = defaultSupportRulesDocument()
    stored.acknowledged[mentionAllAckKey()] = true
    saveSupportRules(ACCOUNT, stored)

    const loaded = loadSupportRules(ACCOUNT)
    expect(loaded.rules.C3).toBe('mentions_self')
    expect(mentionAllAckKey()).toBe('mention-all')
    expect(mentionAllAckKey('group-a')).toBe('mention-all:group-a')

    const saved = saveSupportRules(ACCOUNT, {
      ...loaded,
      rules: { ...loaded.rules, C3: 'mentions_self_or_all' as const },
    })
    // "The high-risk switch has been confirmed" keeps exactly one truth source.
    expect(saved.rules.C3).toBe('mentions_self_or_all')
    expect(saved.acknowledged[mentionAllAckKey()]).toBe(true)
    const reloaded = loadSupportRules(ACCOUNT)
    expect(reloaded.rules.C3).toBe('mentions_self_or_all')
    expect(reloaded.acknowledged[mentionAllAckKey()]).toBe(true)
  })

  it('M2 the account ack is cleared when @everyone is saved off again', () => {
    const stored = defaultSupportRulesDocument()
    stored.rules.C3 = 'mentions_self_or_all'
    stored.acknowledged[mentionAllAckKey()] = true
    saveSupportRules(ACCOUNT, stored)
    expect(loadSupportRules(ACCOUNT).acknowledged[mentionAllAckKey()]).toBe(true)

    const loaded = loadSupportRules(ACCOUNT)
    const saved = saveSupportRules(ACCOUNT, {
      ...loaded,
      rules: { ...loaded.rules, C3: 'mentions_self' as const },
    })
    expect(saved.acknowledged[mentionAllAckKey()]).toBeUndefined()
    expect(loadSupportRules(ACCOUNT).acknowledged[mentionAllAckKey()]).toBeUndefined()
  })

  it('M3 a group ack survives the save that turns its range to @everyone', () => {
    const stored = defaultSupportRulesDocument()
    stored.rules.C2 = [{
      id: 'group-a', name: 'Group A', selected: true, mode: 'follow', prompt: '', range: 'follow',
    }]
    stored.acknowledged[mentionAllAckKey('group-a')] = true
    saveSupportRules(ACCOUNT, stored)

    const loaded = loadSupportRules(ACCOUNT)
    const saved = saveSupportRules(ACCOUNT, {
      ...loaded,
      rules: {
        ...loaded.rules,
        C2: [{ ...loaded.rules.C2[0], range: 'mentions_self_or_all' as const }],
      },
    })
    expect(saved.rules.C2[0].range).toBe('mentions_self_or_all')
    expect(saved.acknowledged[mentionAllAckKey('group-a')]).toBe(true)
    expect(loadSupportRules(ACCOUNT).acknowledged[mentionAllAckKey('group-a')]).toBe(true)
  })

  it('M4 a group ack is cleared when its range drops back off @everyone', () => {
    const stored = defaultSupportRulesDocument()
    stored.rules.C2 = [{
      id: 'group-a', name: 'Group A', selected: true, mode: 'follow', prompt: '', range: 'mentions_self_or_all',
    }]
    stored.acknowledged[mentionAllAckKey('group-a')] = true
    saveSupportRules(ACCOUNT, stored)

    const loaded = loadSupportRules(ACCOUNT)
    const saved = saveSupportRules(ACCOUNT, {
      ...loaded,
      rules: {
        ...loaded.rules,
        C2: [{ ...loaded.rules.C2[0], range: 'mentions_self' as const }],
      },
    })
    expect(saved.rules.C2[0].range).toBe('mentions_self')
    expect(saved.acknowledged[mentionAllAckKey('group-a')]).toBeUndefined()
    expect(loadSupportRules(ACCOUNT).acknowledged[mentionAllAckKey('group-a')]).toBeUndefined()
  })

  it('M5 deleting an @everyone group row clears only that group ack', () => {
    const stored = defaultSupportRulesDocument()
    stored.rules.C2 = [
      { id: 'group-a', name: 'Group A', selected: true, mode: 'follow', prompt: '', range: 'mentions_self_or_all' },
      { id: 'group-b', name: 'Group B', selected: true, mode: 'follow', prompt: '', range: 'mentions_self_or_all' },
    ]
    stored.acknowledged[mentionAllAckKey('group-a')] = true
    stored.acknowledged[mentionAllAckKey('group-b')] = true
    saveSupportRules(ACCOUNT, stored)

    const loaded = loadSupportRules(ACCOUNT)
    const saved = saveSupportRules(ACCOUNT, {
      ...loaded,
      rules: { ...loaded.rules, C2: [loaded.rules.C2[1]] },
    })
    expect(saved.rules.C2.map(group => group.id)).toEqual(['group-b'])
    // A row that disappears counts as "no longer @everyone".
    expect(saved.acknowledged[mentionAllAckKey('group-a')]).toBeUndefined()
    expect(loadSupportRules(ACCOUNT).acknowledged[mentionAllAckKey('group-a')]).toBeUndefined()
    // The untouched scope keeps its evidence.
    expect(saved.acknowledged[mentionAllAckKey('group-b')]).toBe(true)
    expect(loadSupportRules(ACCOUNT).acknowledged[mentionAllAckKey('group-b')]).toBe(true)
  })

  it('M6 master-switch and thread-override writes never clear an ack', () => {
    const stored = defaultSupportRulesDocument()
    stored.rules.C3 = 'mentions_self_or_all'
    stored.rules.C2 = [{
      id: 'group-a', name: 'Group A', selected: true, mode: 'follow', prompt: '', range: 'mentions_self_or_all',
    }]
    stored.acknowledged[mentionAllAckKey()] = true
    stored.acknowledged[mentionAllAckKey('group-a')] = true
    saveSupportRules(ACCOUNT, stored)

    const afterPause = setMasterEnabled(ACCOUNT, true)
    expect(afterPause.acknowledged[mentionAllAckKey()]).toBe(true)
    expect(afterPause.acknowledged[mentionAllAckKey('group-a')]).toBe(true)

    const afterOverride = setThreadOverride(ACCOUNT, 't-1', 'off')
    expect(afterOverride.threadOverrides['t-1']).toBe('off')
    expect(afterOverride.acknowledged[mentionAllAckKey()]).toBe(true)
    expect(afterOverride.acknowledged[mentionAllAckKey('group-a')]).toBe(true)
    const reloaded = loadSupportRules(ACCOUNT)
    expect(reloaded.acknowledged[mentionAllAckKey()]).toBe(true)
    expect(reloaded.acknowledged[mentionAllAckKey('group-a')]).toBe(true)
  })

  it('M7 reset wipes both mention-all keys with the rest of acknowledged', () => {
    const stored = defaultSupportRulesDocument()
    stored.rules.C3 = 'mentions_self_or_all'
    stored.rules.C2 = [{
      id: 'group-a', name: 'Group A', selected: true, mode: 'follow', prompt: '', range: 'mentions_self_or_all',
    }]
    stored.acknowledged[mentionAllAckKey()] = true
    stored.acknowledged[mentionAllAckKey('group-a')] = true
    saveSupportRules(ACCOUNT, stored)

    expect(resetSupportRules(ACCOUNT).acknowledged).toEqual({})
    expect(loadSupportRules(ACCOUNT).acknowledged).toEqual({})
  })

  it('M8 the account ack is kept while the group ack of the same save is cleared', () => {
    // Same save, two scopes, judged per key: the group drops @everyone and the
    // account gains it.
    const stored = defaultSupportRulesDocument()
    stored.rules.C2 = [{
      id: 'group-a', name: 'Group A', selected: true, mode: 'follow', prompt: '', range: 'mentions_self_or_all',
    }]
    stored.acknowledged[mentionAllAckKey()] = true
    stored.acknowledged[mentionAllAckKey('group-a')] = true
    saveSupportRules(ACCOUNT, stored)

    const loaded = loadSupportRules(ACCOUNT)
    const saved = saveSupportRules(ACCOUNT, {
      ...loaded,
      rules: {
        ...loaded.rules,
        C3: 'mentions_self_or_all' as const,
        C2: [{ ...loaded.rules.C2[0], range: 'mentions_self' as const }],
      },
    })
    expect(saved.rules.C3).toBe('mentions_self_or_all')
    expect(saved.rules.C2[0].range).toBe('mentions_self')
    expect(saved.acknowledged[mentionAllAckKey()]).toBe(true)
    expect(saved.acknowledged[mentionAllAckKey('group-a')]).toBeUndefined()
  })

  it('M9 a mixed old document normalizes legacy rows to follow', () => {
    storeRaw(JSON.stringify({
      ...defaultSupportRulesDocument(),
      rules: {
        ...defaultSupportRulesDocument().rules,
        C2: [{ id: 'legacy', name: 'Legacy', selected: true, mode: 'follow', prompt: '' }],
      },
    }))
    expect(loadSupportRules(ACCOUNT).rules.C2[0].range).toBe('follow')
  })
})

describe('updateSupportRules', () => {
  it('U1 the updater edits a copy and its result is persisted', () => {
    saveSupportRules(ACCOUNT, defaultSupportRulesDocument())
    const before = getSupportRulesSnapshot(ACCOUNT)
    const saved = updateSupportRules(ACCOUNT, (draft) => {
      draft.rules.A1 = true
      draft.acknowledged.A1 = true
      return draft
    })
    expect(saved.rules.A1).toBe(true)
    expect(saved.acknowledged.A1).toBe(true)
    expect(saved.everEnabled).toBe(true)
    expect(loadSupportRules(ACCOUNT).rules.A1).toBe(true)
    // The snapshot handed to callers earlier is never mutated in place.
    expect(before.rules.A1).toBe(false)
    expect(before.acknowledged.A1).toBeUndefined()
  })
})

describe('resetSupportRules', () => {
  it('R1 restores the safe defaults and wipes state flags only', () => {
    const doc = defaultSupportRulesDocument()
    doc.masterEnabled = true
    doc.everEnabled = true
    doc.rules.A1 = true
    doc.acknowledged.B1 = true
    doc.threadOverrides['t-1'] = 'off'
    saveSupportRules(ACCOUNT, doc)
    const after = resetSupportRules(ACCOUNT)
    expect(after.masterEnabled).toBe(false)
    expect(after.everEnabled).toBe(false)
    expect(after.acknowledged).toEqual({})
    expect(after.threadOverrides).toEqual({})
    expect(after.rules).toEqual(prdDefaultRules())
    expect(loadSupportRules(ACCOUNT).rules).toEqual(prdDefaultRules())
  })

  it('R2 reset works even over corrupt storage', () => {
    storeRaw('{{{broken')
    const after = resetSupportRules(ACCOUNT)
    expect(after.rules).toEqual(prdDefaultRules())
    expect(loadSupportRules(ACCOUNT).rules.A1).toBe(false)
  })
})

describe('React snapshot binding', () => {
  it('N1 the snapshot keeps its identity between writes', () => {
    const snapshot = getSupportRulesSnapshot(ACCOUNT)
    expect(getSupportRulesSnapshot(ACCOUNT)).toBe(snapshot)
    expect(loadSupportRules(ACCOUNT)).toBe(snapshot)
    // Another account's write must not churn this account's snapshot.
    setMasterEnabled(OTHER_ACCOUNT, true)
    expect(getSupportRulesSnapshot(ACCOUNT)).toBe(snapshot)
    setMasterEnabled(ACCOUNT, true)
    expect(getSupportRulesSnapshot(ACCOUNT)).not.toBe(snapshot)
  })

  it('N2 subscribers fire only for their own account until unsubscribed', () => {
    let calls = 0
    const stop = subscribeSupportRules(ACCOUNT, () => { calls += 1 })
    setMasterEnabled(ACCOUNT, true)
    expect(calls).toBe(1)
    setMasterEnabled(OTHER_ACCOUNT, true)
    expect(calls).toBe(1)
    resetSupportRules(ACCOUNT)
    expect(calls).toBe(2)
    stop()
    setMasterEnabled(ACCOUNT, false)
    expect(calls).toBe(2)
  })
})

