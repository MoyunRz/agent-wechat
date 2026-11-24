// Forwarded chat history arrives as one server-rendered plain-text body. The
// daemon marks it with bracketed lines and keeps the forwarded entries in the
// order the server sent them; this module only reads those markers. It never
// rebuilds per-entry avatars, names or timestamps that the contract does not
// provide.

import type { QuoteReference } from './types'

/** Marker lines the daemon puts on the first (and last) line of the body. */
const NORMAL_MARKER = '[Chat History]'
const UNAVAILABLE_MARKER = '[Chat History unavailable]'
const TRUNCATED_MARKER = '[Chat History truncated]'
const CHANNELS_MARKERS = ['[Channels video]', '[Channels]'] as const

export type HistoryBody = {
  /** A server marker line was found: the body is a forwarded chat history. */
  marker: boolean
  /** Text after `[Chat History]`; empty when the server sent none. */
  title: string
  /** Body lines without marker lines, in the server's original order. */
  lines: string[]
  /** First three body lines, joined with newlines. */
  preview: string
  /** The server said the record cannot be shown. */
  unavailable: boolean
  /** The server sent only part of the record. */
  truncated: boolean
  /** Body text exists after removing the marker lines. */
  readable: boolean
}

type MarkerKind = 'normal' | 'unavailable' | 'truncated'

function markerOnLine(line: string): { kind: MarkerKind, rest: string } | null {
  // The marker starts a line; a forwarded sender line may precede it.
  const text = line.trimStart()
  if (text.startsWith(UNAVAILABLE_MARKER))
    return { kind: 'unavailable', rest: '' }
  if (text.startsWith(TRUNCATED_MARKER))
    return { kind: 'truncated', rest: '' }
  if (text.startsWith(NORMAL_MARKER))
    return { kind: 'normal', rest: text.slice(NORMAL_MARKER.length).trim() }
  return null
}

/** Reads the daemon's forwarded-chat marker lines out of one message body. */
export function parseHistoryBody(body: string | null | undefined): HistoryBody {
  const text = (body ?? '').replace(/\r\n?/g, '\n')
  const sourceLines = text.split('\n')
  const lines: string[] = []
  let marker = false
  let title = ''
  let unavailable = false
  let truncated = false

  for (const line of sourceLines) {
    const found = markerOnLine(line)
    if (!found) {
      lines.push(line)
      continue
    }
    marker = true
    if (found.kind === 'unavailable')
      unavailable = true
    else if (found.kind === 'truncated')
      truncated = true
    else if (!title && found.rest)
      title = found.rest
  }

  // Only leading and trailing blank lines are dropped; blank lines inside the
  // forwarded text stay where the server put them.
  while (lines.length > 0 && !lines[0]!.trim())
    lines.shift()
  while (lines.length > 0 && !lines[lines.length - 1]!.trim())
    lines.pop()

  return {
    marker,
    title,
    lines,
    preview: lines.slice(0, 3).join('\n'),
    unavailable,
    truncated,
    readable: !unavailable && lines.some(line => Boolean(line.trim())),
  }
}

/** The plain text the history viewer shows for one body. */
export function historyBodyText(parsed: HistoryBody): string {
  return parsed.lines.join('\n')
}

/**
 * Titles an unexpanded 40 stub can carry instead of the real chat name: the
 * English client-upgrade notice or the localized link placeholder. Neither
 * describes the forwarded record, so the card shows its generic title.
 */
const HISTORY_TITLE_PLACEHOLDERS = new Set([
  'Upgrade Client',
  '当前微信版本不支持展示该内容，请升级至最新版本。',
])

/**
 * The title a forwarded-history card shows. Parsing still returns the title the
 * server sent; only the display falls back to the generic name when that title
 * is an upgrade notice or empty.
 */
export function historyCardTitle(title: string, fallback: string): string {
  const trimmed = title.trim()
  if (!trimmed || HISTORY_TITLE_PLACEHOLDERS.has(trimmed))
    return fallback
  return trimmed
}

/** A viewer opens only when the server-provided body has readable text. */
export function canOpenHistoryViewer(parsed: Pick<HistoryBody, 'readable'>): boolean {
  return parsed.readable
}

export type HistoryQuote = HistoryBody & {
  /** Readable body text without marker lines. */
  text: string
}

/**
 * A quote carries its forwarded record as `embeddedText`; it uses the same
 * server markers as a forwarded message body.
 */
export function parseHistoryQuote(
  quote: Pick<QuoteReference, 'type' | 'embeddedText'> | null | undefined,
): HistoryQuote {
  const parsed = parseHistoryBody(quote?.embeddedText)
  return { ...parsed, text: historyBodyText(parsed) }
}

export type HistorySourceMessage = {
  body?: string | null
  quote?: QuoteReference | null
}

/**
 * The record a viewer reads for one open message: the forwarded body itself,
 * or the history quote the message carries. Both are read from the already
 * loaded message, so a same-id update changes the text in place.
 */
export function parseHistorySource(
  message: HistorySourceMessage | null | undefined,
  source: 'message' | 'quote',
): HistoryQuote | HistoryBody {
  return source === 'quote'
    ? parseHistoryQuote(message?.quote)
    : parseHistoryBody(message?.body)
}

/** True when the quote is a forwarded chat history. */
export function isHistoryQuote(quote: QuoteReference | null | undefined): boolean {
  if (!quote)
    return false
  return quote.type === 19 || parseHistoryBody(quote.embeddedText).marker
}

export type ChannelsQuote = {
  /** Publisher from the embedded link, when the contract provided one. */
  publisher: string
  /** Title from the embedded link. */
  title: string
  /** Description from the embedded link. */
  description: string
  /** Text after the Channels marker, used when the link has no title/copy. */
  body: string
}

function channelsMarker(text: string): string {
  return CHANNELS_MARKERS.find(marker => text.startsWith(marker)) ?? ''
}

/** True when the quote points at a Channels video or post. */
export function isChannelsQuote(quote: QuoteReference | null | undefined): boolean {
  if (!quote)
    return false
  const text = (quote.embeddedText ?? '').trim()
  if (channelsMarker(text))
    return true
  return Boolean(quote.embeddedLink)
    && CHANNELS_MARKERS.some(marker => text.includes(marker))
}

/**
 * Channels quote text. The quote contract has no cover URL, so the quote falls
 * back to publisher plus title/description text; nothing here requests media.
 */
export function parseChannelsQuote(quote: Pick<QuoteReference, 'embeddedText' | 'embeddedLink'> | null | undefined): ChannelsQuote {
  const text = (quote?.embeddedText ?? '').trim()
  const marker = channelsMarker(text)
  const remainder = marker ? text.slice(marker.length).trim() : text
  const link = quote?.embeddedLink
  return {
    publisher: link?.sourceName?.trim() ?? '',
    title: link?.title?.trim() ?? '',
    description: link?.description?.trim() ?? '',
    body: remainder,
  }
}

/** What kind of quote block a message carries. */
export type QuoteKind = 'none' | 'plain' | 'channels' | 'history'

export function quoteKind(quote: QuoteReference | null | undefined): QuoteKind {
  if (!quote)
    return 'none'
  if (isChannelsQuote(quote))
    return 'channels'
  if (isHistoryQuote(quote))
    return 'history'
  return 'plain'
}

export type HistoryQuoteClamp = {
  maxChars: number
  maxLines: number
}

function ellipsis(text: string): string {
  return `${text.replace(/[\s…]+$/u, '')}…`
}

/**
 * Clamps a quoted history preview by Unicode code points and lines. The result
 * keeps the server's readable text and gains one ellipsis when anything was
 * cut; surrogate pairs are never split because counting goes by code point.
 */
export function clampHistoryQuote(text: string, limits: HistoryQuoteClamp): string {
  const normalized = text.replace(/\r\n?/g, '\n')
  const lines = normalized.split('\n')
  while (lines.length > 0 && !lines[lines.length - 1]!.trim())
    lines.pop()

  let clipped = false
  if (lines.length > limits.maxLines) {
    lines.splice(limits.maxLines)
    clipped = true
  }

  let result = lines.join('\n').replace(/\s+$/u, '')
  if (clipped)
    result = ellipsis(result)

  const points = Array.from(result)
  if (points.length > limits.maxChars) {
    result = ellipsis(points.slice(0, Math.max(0, limits.maxChars - 1)).join(''))
  }
  return result
}
