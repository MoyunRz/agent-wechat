import { readdirSync, readFileSync } from 'node:fs'
import { dirname, join, relative, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import { describe, expect, it } from 'vitest'

const srcDir = dirname(fileURLToPath(import.meta.url))

const collectSourceFiles = (dir: string): string[] => readdirSync(dir, { withFileTypes: true }).flatMap((entry) => {
  const full = join(dir, entry.name)
  if (entry.isDirectory())
    return entry.name === '__mocks__' ? [] : collectSourceFiles(full)
  return /\.(ts|tsx)$/.test(entry.name) ? [full] : []
})

const scanned = collectSourceFiles(srcDir)
  .map(file => relative(srcDir, file))
  .filter(file => !/\.test\.tsx?$/.test(file))
  .filter(file => !`/${file}`.includes('/__mocks__/'))
  .filter(file => file !== 'support-risk.ts')

const violations = scanned.flatMap((file) => {
  const lines = readFileSync(resolve(srcDir, file), 'utf8').split('\n')
  return lines.flatMap((line, index) => {
    const code = line.trimStart()
    if (/^(\/\/|\*|\/\*|\*\/)/.test(code))
      return []
    const groupDerivation = /\b(?:perGroupHour|accountGroupHour)\b/.test(code) && /\bC[89]\b/.test(code)
    const foldedDerivation = /Math\.(?:min|max)/.test(code) && /\bC8\b/.test(code) && /\bC9\b/.test(code)
    return groupDerivation || foldedDerivation ? [`${file}:${index + 1}: ${code.trim()}`] : []
  })
})

describe('C8/C9 fail-closed derivation uniqueness', () => {
  it('keeps the only C8/C9 fail-closed derivation in support-risk.ts', () => {
    expect(scanned.length).toBeGreaterThan(50)

    const risk = readFileSync(resolve(srcDir, 'support-risk.ts'), 'utf8')
    expect(risk).toMatch(/perGroupHour\s*:\s*[^,\n]*C8/)
    expect(risk).toMatch(/accountGroupHour\s*:\s*[^,\n]*C9/)

    expect(
      violations,
      `C8/C9 fail-closed derivation may only live in support-risk.ts, but copies were found:\n${violations.join('\n')}`,
    ).toEqual([])
  })
})
