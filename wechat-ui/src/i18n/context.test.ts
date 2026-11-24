// Contextual source translations. One Chinese source string can need different
// English forms, so `t(source, vars, context)` looks up `source#context`
// first.

import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import en from './dict/en/index'
import zh from './dict/zh/index'
import { installDictionaries, setLocale, t } from './index'

beforeEach(() => {
  window.localStorage.clear()
  installDictionaries({ en, zh })
  setLocale('zh')
})

afterEach(() => {
  window.localStorage.clear()
})

describe('contextual translations', () => {
  it('uses the plural directory title and the singular sender fallback in English', () => {
    setLocale('en')

    expect(t('群成员', undefined, 'members')).toBe('Group members')
    expect(t('群成员', undefined, 'sender')).toBe('Group member')
  })

  it('keeps the Chinese source string for both contexts', () => {
    expect(t('群成员', undefined, 'members')).toBe('群成员')
    expect(t('群成员', undefined, 'sender')).toBe('群成员')
  })

  it('prefers the contextual entry, then the base entry, then the source', () => {
    installDictionaries({ en: { '前缀': 'base', '前缀#few': 'few' }, zh: {} })
    setLocale('en')

    expect(t('前缀', undefined, 'few')).toBe('few')
    expect(t('前缀', undefined, 'other')).toBe('base')
    expect(t('群成员', undefined, 'members')).toBe('群成员')
  })

  it('does not keep an English variant after switching back to Chinese', () => {
    setLocale('en')
    expect(t('群成员', undefined, 'members')).toBe('Group members')
    expect(t('群成员', undefined, 'sender')).toBe('Group member')

    setLocale('zh')
    expect(t('群成员', undefined, 'members')).toBe('群成员')
    expect(t('群成员', undefined, 'sender')).toBe('群成员')
  })
})
