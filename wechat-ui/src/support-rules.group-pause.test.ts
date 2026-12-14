/**
 * PRD C7 group human pause, storage layer only (architect C12.2-1/2/3).
 *
 * The stored `pause` widened from `number` to `number | 'manual'`, so this file
 * proves three things: a minutes-only archive still reads unchanged, an archive
 * or draft holding `'manual'` survives a real save-and-reload, and every other
 * value falls back to the shortest pause instead of being read as manual.
 * Manual means "silent until a person resumes", so a wrong upgrade costs far
 * more than a wrong downgrade and the normalizer must never infer it.
 *
 * Everything goes through the entry points production uses
 * (`saveSupportRules` / `loadSupportRules` / `updateSupportRules` over
 * `localStorage`); the internal normalizer is never called directly.
 */
import { beforeEach, describe, expect, it } from 'vitest'
import {
  defaultSupportRules,
  defaultSupportRulesDocument,
  loadSupportRules,
  saveSupportRules,
  SUPPORT_RULES_VERSION,
  supportRulesStorageKey,
  updateSupportRules,
  type SupportGroupHumanPause,
  type SupportRulesDocument,
} from './support-rules'

const ACCOUNT = 'acct-group-pause'

function storedRaw(): string | null {
  return window.localStorage.getItem(supportRulesStorageKey(ACCOUNT))
}

function storeRaw(value: string): void {
  window.localStorage.setItem(supportRulesStorageKey(ACCOUNT), value)
}

/** One default document with only the PRD C7 row replaced. */
function docWithC7(pause: SupportGroupHumanPause): SupportRulesDocument {
  const doc = defaultSupportRulesDocument()
  doc.rules = { ...defaultSupportRules(), C7: pause }
  return doc
}

/** Write one pause value through the save path, then read it back from disk. */
function roundTrip(pause: number | 'manual'): SupportGroupHumanPause {
  saveSupportRules(ACCOUNT, docWithC7({ enabled: true, pause }))
  return loadSupportRules(ACCOUNT).rules.C7
}

beforeEach(() => {
  window.localStorage.clear()
})

describe('PRD C7 group pause: defaults', () => {
  it('C1 an account with nothing stored reads enabled with a 5 minute pause', () => {
    expect(loadSupportRules(ACCOUNT).rules.C7).toEqual({ enabled: true, pause: 5 })
    expect(defaultSupportRules().C7).toEqual({ enabled: true, pause: 5 })
  })

  it('C2 the document version stays 1 because only the read side widened', () => {
    // An archive written before this change can only hold 5 | 15 | 30, so there
    // is nothing to migrate. Raise the version and this assertion fails.
    expect(SUPPORT_RULES_VERSION).toBe(1)
    expect(defaultSupportRulesDocument().version).toBe(1)
  })
})

describe('PRD C7 group pause: minutes archives', () => {
  it.each([5, 15, 30])('M1 a stored pause of %i minutes round-trips unchanged', (minutes) => {
    expect(roundTrip(minutes)).toEqual({ enabled: true, pause: minutes })
  })

  it('M2 enabled false is kept for every stored minute value', () => {
    for (const minutes of [5, 15, 30]) {
      window.localStorage.clear()
      saveSupportRules(ACCOUNT, docWithC7({ enabled: false, pause: minutes }))
      expect(loadSupportRules(ACCOUNT).rules.C7).toEqual({ enabled: false, pause: minutes })
    }
  })

  it('M3 an archive stored as JSON reads back with its minute value', () => {
    storeRaw(JSON.stringify(docWithC7({ enabled: true, pause: 30 })))
    const loaded = loadSupportRules(ACCOUNT)
    expect(loaded.rules.C7).toEqual({ enabled: true, pause: 30 })
    expect(loaded.version).toBe(1)
  })
})

describe('PRD C7 group pause: manual', () => {
  it('N1 a manual pause survives save, reload and the stored JSON', () => {
    const saved = saveSupportRules(ACCOUNT, docWithC7({ enabled: true, pause: 'manual' }))
    expect(saved.rules.C7).toEqual({ enabled: true, pause: 'manual' })
    expect(loadSupportRules(ACCOUNT).rules.C7).toEqual({ enabled: true, pause: 'manual' })
    // No save-side validator strips it: the literal reaches localStorage.
    const stored = JSON.parse(storedRaw() ?? '{}') as {
      version: number
      rules: { C7: SupportGroupHumanPause }
    }
    expect(stored.version).toBe(1)
    expect(stored.rules.C7).toEqual({ enabled: true, pause: 'manual' })
  })

  it('N2 manual is independent of the enabled switch', () => {
    saveSupportRules(ACCOUNT, docWithC7({ enabled: false, pause: 'manual' }))
    expect(loadSupportRules(ACCOUNT).rules.C7).toEqual({ enabled: false, pause: 'manual' })
  })

  it('N3 an archive that already holds manual reads back manual', () => {
    storeRaw(JSON.stringify(docWithC7({ enabled: true, pause: 'manual' })))
    expect(loadSupportRules(ACCOUNT).rules.C7).toEqual({ enabled: true, pause: 'manual' })
  })

  it('N4 manual survives an unrelated edit to the same document', () => {
    saveSupportRules(ACCOUNT, docWithC7({ enabled: true, pause: 'manual' }))
    updateSupportRules(ACCOUNT, draft => ({ ...draft, masterEnabled: true }))
    const after = loadSupportRules(ACCOUNT)
    expect(after.masterEnabled).toBe(true)
    expect(after.rules.C7).toEqual({ enabled: true, pause: 'manual' })
  })

  it('N5 the value can move between minutes and manual', () => {
    expect(roundTrip(15).pause).toBe(15)
    expect(roundTrip('manual').pause).toBe('manual')
    expect(roundTrip(5).pause).toBe(5)
  })
})

describe('PRD C7 group pause: unusable values fall back to 5 minutes', () => {
  const notManual = 'manual'
  const rejected: Array<[string, unknown]> = [
    ['manual with a trailing space', 'manual '],
    ['manual in uppercase', 'MANUAL'],
    ['the manual label in Chinese', '直到手动恢复'],
    ['a boolean standing in for manual', true],
    ['a numeric string', '15'],
    ['zero', 0],
    ['a minute value outside the choices', 60],
    ['a negative number', -5],
    ['NaN', Number.NaN],
    ['null', null],
    ['undefined', undefined],
    ['an empty object', {}],
    ['a nested object', { pause: 'manual' }],
  ]

  it.each(rejected)('R1 %s in an archive reads as 5 minutes', (_label, value) => {
    storeRaw(JSON.stringify(docWithC7({ enabled: true, pause: value as number | 'manual' })))
    const pause = loadSupportRules(ACCOUNT).rules.C7
    expect(pause.pause).toBe(5)
    expect(pause.pause).not.toBe(notManual)
    expect(pause.enabled).toBe(true)
  })

  it.each(rejected)('R2 %s cannot be persisted through the save path either', (_label, value) => {
    saveSupportRules(ACCOUNT, docWithC7({ enabled: true, pause: value as number | 'manual' }))
    const pause = loadSupportRules(ACCOUNT).rules.C7
    expect(pause.pause).toBe(5)
    expect(pause.pause).not.toBe(notManual)
    expect(JSON.parse(storedRaw() ?? '{}')).toMatchObject({ rules: { C7: { pause: 5 } } })
  })

  it.each([
    ['a string', 'mentions_self'],
    ['a bare number', 15],
    ['an array', [{ enabled: true, pause: 30 }]],
    ['null', null],
    ['absent', undefined],
  ])('R3 a PRD C7 row that is %s reads as the default row', (_label, value) => {
    const rules = { ...defaultSupportRules() } as Record<string, unknown>
    if (value !== undefined)
      rules.C7 = value
    storeRaw(JSON.stringify({ ...defaultSupportRulesDocument(), rules }))
    const pause = loadSupportRules(ACCOUNT).rules.C7
    expect(pause).toEqual({ enabled: true, pause: 5 })
    expect(pause.pause).not.toBe(notManual)
  })

  it('R4 one bad pause leaves the neighbouring rows alone', () => {
    storeRaw(JSON.stringify({
      ...defaultSupportRulesDocument(),
      rules: { ...defaultSupportRules(), C7: { enabled: true, pause: 'MANUAL' } },
    }))
    const loaded = loadSupportRules(ACCOUNT)
    expect(loaded.rules.C7).toEqual({ enabled: true, pause: 5 })
    expect(loaded.rules.C6).toEqual({ enabled: true, window: 10 })
    expect(loaded.rules.A12).toEqual({ enabled: true, pause: 5 })
  })

  it('R5 the enabled switch is still read from a row with a bad pause', () => {
    const broken = { enabled: false, pause: 'manual ' } as unknown as SupportGroupHumanPause
    storeRaw(JSON.stringify(docWithC7(broken)))
    expect(loadSupportRules(ACCOUNT).rules.C7).toEqual({ enabled: false, pause: 5 })
  })

  it('R6 re-saving a minutes row keeps that row', () => {
    saveSupportRules(ACCOUNT, docWithC7({ enabled: true, pause: 30 }))
    saveSupportRules(ACCOUNT, loadSupportRules(ACCOUNT))
    expect(loadSupportRules(ACCOUNT).rules.C7).toEqual({ enabled: true, pause: 30 })
  })
})
