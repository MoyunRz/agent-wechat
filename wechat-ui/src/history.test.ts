import { readFileSync } from 'node:fs'
import { describe, expect, it } from 'vitest'
import {
  canOpenHistoryViewer,
  clampHistoryQuote,
  historyBodyText,
  historyCardTitle,
  parseChannelsQuote,
  parseHistoryBody,
  parseHistoryQuote,
  quoteKind,
} from './history'
import type { QuoteReference } from './types'

const NORMAL_BODY = '[Chat History] 周末山路计划\n林澈：集合点改到北坡入口。\n夏以南：第二队从山脊线走。'
const UNAVAILABLE_BODY = '[Chat History] 群聊的聊天记录\n[Chat History unavailable]'
const TRUNCATED_BODY = '[Chat History] 群聊的聊天记录\n林澈：集合点改到北坡入口。\n[Chat History truncated]'

function quote(patch: Partial<QuoteReference> = {}): QuoteReference {
  return {
    serverId: 'srv-quoted',
    type: 1,
    ...patch,
  }
}

function source(path: string): string {
  return readFileSync(new URL(path, import.meta.url), 'utf8')
}

describe('parseHistoryBody', () => {
  it('reads the title and body lines without leaking the server marker', () => {
    const parsed = parseHistoryBody(NORMAL_BODY)

    expect(parsed.marker).toBe(true)
    expect(parsed.title).toBe('周末山路计划')
    expect(parsed.lines).toEqual(['林澈：集合点改到北坡入口。', '夏以南：第二队从山脊线走。'])
    expect(parsed.preview).toBe('林澈：集合点改到北坡入口。\n夏以南：第二队从山脊线走。')
    expect(parsed.readable).toBe(true)
    expect(parsed.unavailable).toBe(false)
    expect(parsed.truncated).toBe(false)
    expect(historyBodyText(parsed)).not.toContain('[Chat History]')
  })

  it('finds the marker at the start of any line and keeps the server line order', () => {
    const parsed = parseHistoryBody('林澈：转发一段记录\n[Chat History] 群聊的聊天记录\n许舟：我更新接驳车时间。')

    expect(parsed.marker).toBe(true)
    expect(parsed.title).toBe('群聊的聊天记录')
    expect(parsed.lines).toEqual(['林澈：转发一段记录', '许舟：我更新接驳车时间。'])
  })

  it('recognises the unavailable and truncated markers', () => {
    const unavailable = parseHistoryBody(UNAVAILABLE_BODY)
    expect(unavailable.marker).toBe(true)
    expect(unavailable.unavailable).toBe(true)
    expect(unavailable.readable).toBe(false)
    expect(unavailable.lines).toEqual([])

    const truncated = parseHistoryBody(TRUNCATED_BODY)
    expect(truncated.truncated).toBe(true)
    expect(truncated.readable).toBe(true)
    expect(truncated.lines).toEqual(['林澈：集合点改到北坡入口。'])
  })

  it('leaves ordinary text without a marker alone', () => {
    const parsed = parseHistoryBody('普通文本消息，不是转发记录。')

    expect(parsed.marker).toBe(false)
    expect(parsed.readable).toBe(true)
    expect(parsed.lines).toEqual(['普通文本消息，不是转发记录。'])
  })

  it('treats an unexpanded 40 stub as unavailable and not openable', () => {
    const parsed = parseHistoryBody(UNAVAILABLE_BODY)

    expect(parsed.marker).toBe(true)
    expect(parsed.title).toBe('群聊的聊天记录')
    expect(parsed.readable).toBe(false)
    expect(canOpenHistoryViewer(parsed)).toBe(false)
    expect(historyBodyText(parsed)).not.toContain('[Chat History')
  })

  it('treats a title-only marker without body text as unavailable', () => {
    const parsed = parseHistoryBody('[Chat History] 群聊的聊天记录')

    expect(parsed.marker).toBe(true)
    expect(parsed.readable).toBe(false)
    expect(canOpenHistoryViewer(parsed)).toBe(false)
  })
})

describe('historyCardTitle', () => {
  it('replaces an upgrade-notice stub title with the generic card title and keeps real titles', () => {
    const fallback = 'Group chat history'
    expect(historyCardTitle('Upgrade Client', fallback)).toBe(fallback)
    expect(historyCardTitle('当前微信版本不支持展示该内容，请升级至最新版本。', fallback)).toBe(fallback)
    expect(historyCardTitle('', fallback)).toBe(fallback)
    expect(historyCardTitle('周末山路计划', fallback)).toBe('周末山路计划')
  })
})

describe('quote classification', () => {
  it('classifies a Channels quote and exposes only publisher and text', () => {
    const channels = quote({
      type: 49,
      embeddedText: '[Channels video] 北坡步道的秋色记录',
      embeddedLink: {
        title: '北坡步道的秋色记录',
        description: '从北坡入口到山脊观景台。',
        url: 'https://example.invalid/video',
        sourceName: '北坡步道记',
      },
    })

    expect(quoteKind(channels)).toBe('channels')
    const parsed = parseChannelsQuote(channels)
    expect(parsed.publisher).toBe('北坡步道记')
    expect(parsed.description).toBe('从北坡入口到山脊观景台。')
    expect(parsed.body).toBe('北坡步道的秋色记录')
  })

  it('classifies an embeddedLink carrying the Channels marker', () => {
    expect(quoteKind(quote({
      type: 49,
      embeddedText: '北坡步道记：秋色记录 [Channels]',
      embeddedLink: {
        title: '秋色记录',
        description: null,
        url: null,
        sourceName: '北坡步道记',
      },
    }))).toBe('channels')
  })

  it('classifies a history quote by subtype or marker', () => {
    expect(quoteKind(quote({ type: 19 }))).toBe('history')
    expect(quoteKind(quote({ type: 49, embeddedText: NORMAL_BODY }))).toBe('history')

    const parsed = parseHistoryQuote(quote({ type: 19, embeddedText: NORMAL_BODY }))
    expect(parsed.readable).toBe(true)
    expect(parsed.title).toBe('周末山路计划')
    expect(parsed.text).not.toContain('[Chat History]')
  })

  it('keeps an ordinary text quote plain', () => {
    expect(quoteKind(quote({ type: 1, embeddedText: '收到，我周六会到。' }))).toBe('plain')
    expect(quoteKind(null)).toBe('none')
  })

  it('never derives a media action from a Channels quote', () => {
    const channels = quote({
      type: 49,
      embeddedText: '[Channels] 秋色记录',
      embeddedLink: {
        title: '秋色记录',
        description: null,
        url: 'https://example.invalid/video',
        sourceName: '北坡步道记',
      },
    })

    expect(quoteKind(channels)).toBe('channels')
    // The parser returns plain strings only: no asset, URL or action field.
    expect(Object.keys(parseChannelsQuote(channels)).sort()).toEqual(['body', 'description', 'publisher', 'title'])
  })
})

describe('clampHistoryQuote', () => {
  const limits = { maxChars: 280, maxLines: 3 }

  it('keeps short text unchanged', () => {
    expect(clampHistoryQuote('林澈：集合点改到北坡入口。', limits)).toBe('林澈：集合点改到北坡入口。')
  })

  it('limits the preview to three lines and adds one ellipsis', () => {
    const result = clampHistoryQuote('一\n二\n三\n四\n五', limits)
    expect(result.split('\n')).toHaveLength(3)
    expect(result.endsWith('…')).toBe(true)
    expect(result).toBe('一\n二\n三…')
  })

  it('counts Unicode code points and never splits a surrogate pair', () => {
    const result = clampHistoryQuote('😀'.repeat(400), limits)

    expect(Array.from(result)).toHaveLength(280)
    expect(result.endsWith('…')).toBe(true)
    // A lone high surrogate would mean a code point was cut in half.
    expect(result).not.toMatch(/[\uD800-\uDBFF](?![\uDC00-\uDFFF])/)
  })
})

describe('history viewer open condition', () => {
  it('opens only when the body has readable text', () => {
    expect(canOpenHistoryViewer(parseHistoryBody(NORMAL_BODY))).toBe(true)
    expect(canOpenHistoryViewer(parseHistoryBody(UNAVAILABLE_BODY))).toBe(false)
    expect(canOpenHistoryViewer(parseHistoryBody(''))).toBe(false)
  })
})

describe('history source strings', () => {
  it('never promises a complete original text', () => {
    for (const path of ['./history.ts', './i18n/dict/en/history.json'])
      expect(source(path)).not.toContain('完整原文')
  })
})
