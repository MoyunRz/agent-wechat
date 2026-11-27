// Dictionary completeness for the AI support workbench. `pnpm i18n check`
// only covers pages under docs/, so this test reads the module's own source
// files and fails when a Chinese source string has no English translation.

import fs from 'node:fs'
import { fileURLToPath } from 'node:url'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import {
  DEFAULT_SUPPORT_PROMPT,
  effectivePrompt,
} from '../support'
import en from './dict/en/index'
import zh from './dict/zh/index'
import { installDictionaries, setLocale, t } from './index'

const SOURCE_FILES = [
  '../components/SupportWorkbench.tsx',
  '../components/SupportConfigDrawer.tsx',
  '../components/SupportMarkButton.tsx',
  '../components/SupportConfirmDialog.tsx',
  '../components/SupportRulesDrawer.tsx',
  '../components/SupportRulesConfirm.tsx',
  '../components/SupportRecordsPanel.tsx',
  '../support.ts',
  '../components/AppRail.tsx',
  '../components/settings/AiSettings.tsx',
  '../components/AiChatPanel.tsx',
  '../components/settings/SettingsPanel.tsx',
]

const STRING_LITERAL = /(['"])(?:\\.|(?!\1)[^\\\n])*\1/g
const CHINESE = /[一-龥]/

/** Every single- or double-quoted literal containing Chinese, deduplicated. */
function chineseSourceStrings(): string[] {
  const seen = new Set<string>()
  for (const relative of SOURCE_FILES) {
    const file = fileURLToPath(new URL(relative, import.meta.url))
    const text = fs.readFileSync(file, 'utf8')
    for (const match of text.matchAll(STRING_LITERAL)) {
      const inner = match[0].slice(1, -1)
      if (CHINESE.test(inner))
        seen.add(inner)
    }
  }
  return [...seen]
}

beforeEach(() => {
  window.localStorage.clear()
  installDictionaries({ en, zh })
  setLocale('zh')
})

afterEach(() => {
  setLocale('zh')
  window.localStorage.clear()
})

describe('support workbench English dictionary', () => {
  it('translates every Chinese source string used by the module', () => {
    const sources = chineseSourceStrings()
    // Guard against the extractor silently matching nothing.
    expect(sources.length).toBeGreaterThan(50)

    const missing: string[] = []
    for (const source of sources) {
      const translation = en[source]
      if (typeof translation !== 'string' || !translation.trim())
        missing.push(source)
      else if (translation === source || CHINESE.test(translation))
        missing.push(`${source} => ${translation}`)
    }

    expect(missing).toEqual([])
  })

  it('translates the built-in prompt as one dictionary key', () => {
    setLocale('en')

    const translated = t(DEFAULT_SUPPORT_PROMPT)
    expect(translated).not.toBe(DEFAULT_SUPPORT_PROMPT)
    expect(CHINESE.test(translated)).toBe(false)
    // effectivePrompt returns the same translated fallback.
    expect(effectivePrompt(null, 'thread-1')).toBe(translated)
  })
})