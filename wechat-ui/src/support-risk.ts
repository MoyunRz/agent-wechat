// Risk-control base for the support automation (W1). These are the shared,
// account-level guards every automatic action consults: frequency limits, quiet
// hours, work hours, hand-off keywords, the human-priority pause and the reply
// schedule of contract ruling 2 (裁定二).
//
// The module is deliberately pure and dependency-free: no timers, no storage, no
// React. A schedule is expressed as a due timestamp that the caller checks on its
// own wake sources (SSE keep-alive, visibilitychange, resume, fallback tick), so
// being late never changes the semantics — see `isAutoReplyDue`.

/** A2 reply timing: right away, after N seconds of silence, or a fixed 30 s delay. */
export type SupportReplyTiming = 'immediate' | 'silent8' | 'silent20' | 'fixed30'

/** A10/A11/C8/C9 send limits. `null` means the layer is unlimited (「不限」). */
export type SupportFrequencyLimits = {
  /** A10 — one conversation, rolling hour. */
  perThreadHour: number | null
  /** A11 — one customer, rolling 24 hours. */
  perCustomerDay: number | null
  /** C8 — one group, rolling hour. */
  perGroupHour: number | null
  /** C9 — this account across its support groups, rolling hour. */
  accountGroupHour: number | null
}

/** The four frequency layers, in the order they are evaluated. */
export type FrequencyLayer = 'thread' | 'customer' | 'group' | 'account'

export type FrequencyCheck =
  | { allowed: true }
  | { allowed: false, layer: FrequencyLayer, limit: number, count: number }

const SECOND_MS = 1_000
const MINUTE_MS = 60 * SECOND_MS
const HOUR_MS = 60 * MINUTE_MS
const DAY_MS = 24 * HOUR_MS

/** Silent modes may never wait longer than this from the first unanswered message. */
export const SILENT_REPLY_CAP_MS = 60_000
/** 裁定二: fixed timing anchors on the first message and adds exactly this delay. */
export const FIXED_REPLY_DELAY_MS = 30_000

/**
 * Timestamps inside a trailing window: `now - windowMs <= t <= now`, open at the
 * old end, so a send exactly `windowMs` ago has already aged out. Future and
 * non-finite timestamps never count. Callers pass send times already scoped to
 * one thread, customer, group or account.
 */
export function countWithinWindow(timestamps: readonly number[], now: number, windowMs: number): number {
  if (!Number.isFinite(now) || !Number.isFinite(windowMs) || windowMs <= 0)
    return 0
  let count = 0
  for (const timestamp of timestamps) {
    if (!Number.isFinite(timestamp))
      continue
    if (timestamp > now)
      continue
    if (now - timestamp < windowMs)
      count += 1
  }
  return count
}

/**
 * C8/C9 as the group frequency ceilings, fail-closed: a missing, negative or
 * non-finite ceiling tightens to 0 ("nothing left"), never to unlimited. This is
 * the one authoritative derivation for the group path; it lives here (not in the
 * direct pipeline) so the group module can reach it without importing support-auto.
 */
export function groupFrequencyLimits(doc: { rules: { C8: number, C9: number } }): SupportFrequencyLimits {
  const ceiling = (value: unknown): number => (typeof value === 'number' && Number.isFinite(value) && value >= 0 ? value : 0)
  return { perThreadHour: null, perCustomerDay: null, perGroupHour: ceiling(doc.rules.C8), accountGroupHour: ceiling(doc.rules.C9) }
}

/**
 * Checks the four frequency layers in order — thread (1 h), customer (24 h),
 * group (1 h), account across groups (1 h) — and stops at the first one that is
 * used up. A reached limit blocks: `count >= limit` means the next send would
 * exceed the configured maximum.
 */
export function checkFrequency(input: {
  now: number
  limits: SupportFrequencyLimits
  threadSentAt: readonly number[]
  customerSentAt: readonly number[]
  groupSentAt: readonly number[]
  accountGroupSentAt: readonly number[]
}): FrequencyCheck {
  const layers: ReadonlyArray<{
    layer: FrequencyLayer
    limit: number | null
    sentAt: readonly number[]
    windowMs: number
  }> = [
    { layer: 'thread', limit: input.limits.perThreadHour, sentAt: input.threadSentAt, windowMs: HOUR_MS },
    { layer: 'customer', limit: input.limits.perCustomerDay, sentAt: input.customerSentAt, windowMs: DAY_MS },
    { layer: 'group', limit: input.limits.perGroupHour, sentAt: input.groupSentAt, windowMs: HOUR_MS },
    { layer: 'account', limit: input.limits.accountGroupHour, sentAt: input.accountGroupSentAt, windowMs: HOUR_MS },
  ]
  for (const entry of layers) {
    const limit = entry.limit
    if (limit === null)
      continue
    const count = countWithinWindow(entry.sentAt, input.now, entry.windowMs)
    if (count >= limit)
      return { allowed: false, layer: entry.layer, limit, count }
  }
  return { allowed: true }
}

/** `'HH:MM'` as minutes after local midnight, or `null` when unparseable. */
function clockMinutes(value: string): number | null {
  const match = /^\s*(\d{1,2}):(\d{2})\s*$/.exec(value)
  if (!match)
    return null
  const hour = Number(match[1])
  const minute = Number(match[2])
  if (hour > 23 || minute > 59)
    return null
  return hour * 60 + minute
}

/** Minutes after local midnight on the device clock. */
function localDayMinutes(now: number): number {
  const date = new Date(now)
  return date.getHours() * 60 + date.getMinutes()
}

/**
 * Whether `now` falls in a `[start, end)` window on the local clock. A window
 * whose start is later than its end wraps midnight, so 22:00–08:00 covers
 * 22:00–23:59 and 00:00–07:59. `start === end` (or an unparseable bound) is an
 * empty window and always false.
 */
export function isInTimeRange(now: number, window: { start: string, end: string }): boolean {
  const start = clockMinutes(window.start)
  const end = clockMinutes(window.end)
  if (start === null || end === null || start === end)
    return false
  const minute = localDayMinutes(now)
  if (start < end)
    return minute >= start && minute < end
  return minute >= start || minute < end
}

/** A9: inside the quiet window means "queue only, never auto-send". */
export function isQuietHours(now: number, window: { enabled: boolean, start: string, end: string }): boolean {
  if (!window.enabled)
    return false
  return isInTimeRange(now, window)
}

/**
 * A8: whether an automatic send is allowed by the work-hours setting. `true`
 * means allowed. A disabled window places no time restriction, so every hour
 * passes; when enabled, only times inside the `[start, end)` window pass, and a
 * degenerate `start === end` window covers nothing, so it blocks. Call it as a
 * permission gate:
 * `if (!allowsAutoSendByWorkHours(now, rules.A8)) return 'outside_work_hours'`.
 */
export function allowsAutoSendByWorkHours(now: number, window: { enabled: boolean, start: string, end: string }): boolean {
  if (!window.enabled)
    return true
  return isInTimeRange(now, window)
}

/** Comparison form of a message and a keyword: trimmed, lowercase (a no-op for Chinese). */
function keywordForm(value: string): string {
  return value.normalize('NFKC').trim().toLowerCase()
}

/**
 * A4 exclusions. The built-in list is user-editable and an operator who adds the
 * plain word 「人工」 must not have every mention of *artificial intelligence*
 * transferred to a person, so the phrase 「人工」 is only treated as a request for
 * a human agent when it is not part of a compound word and not negated.
 *
 * Words that absorb 「人工」 into a different meaning. `before` binds to the left of
 * the phrase (人工智能), `after` to its right (人工呼吸).
 */
const HUMAN_COMPOUNDS_BEFORE: readonly string[] = ['智能']
const HUMAN_COMPOUNDS_AFTER: readonly string[] = ['呼吸', '降雨', '流产', '成本', '智', '驾驶']
/**
 * Cues that reverse the phrase: 不用人工, 不要人工, 无需人工, 不需要人工, 别转人工,
 * 没人人工. They are matched as suffixes of the short text immediately before 「人工」.
 */
const HUMAN_NEGATION_SUFFIXES: readonly string[] = [
  '不用', '不要', '无需', '不需要', '别转', '别', '莫', '勿', '非', '不', '无', '没', '拒绝',
]

/** True when the phrase is the customer asking for a person, in some form. */
function mentionsHuman(needle: string): boolean {
  return needle.includes('人工')
}

/** ASCII-only keywords are Latin words and need a word boundary; Chinese does not. */
function isLatinWord(needle: string): boolean {
  return /^[\x20-\x7e]+$/.test(needle)
}

function isWordBoundary(message: string, index: number): boolean {
  if (index < 0 || index > message.length)
    return false
  if (index === 0 || index === message.length)
    return true
  const before = message.charCodeAt(index - 1)
  const after = message.charCodeAt(index)
  const word = (code: number): boolean => (code >= 48 && code <= 57)
    || (code >= 97 && code <= 122)
    || (code >= 65 && code <= 90)
  return !word(before) || !word(after)
}

/**
 * Whether one occurrence of `needle` at `start` really asks for a human agent.
 * Compound words and negated phrases are refused here, so a later occurrence of
 * the same keyword can still match.
 */
function occurrenceCounts(message: string, needle: string, start: number): boolean {
  const end = start + needle.length
  if (isLatinWord(needle)) {
    // The characters around a Latin keyword must not be word characters.
    if (!isWordBoundary(message, start) || !isWordBoundary(message, end))
      return false
  }
  if (!mentionsHuman(needle))
    return true
  // Anchor the checks on the 「人工」 inside the phrase, not on the phrase edges:
  // 转人工 has 「转」 before 「人工」 and 「别」 before that.
  const humanAt = message.indexOf('人工', start)
  if (humanAt < 0 || humanAt >= end)
    return true
  for (const compound of HUMAN_COMPOUNDS_BEFORE) {
    if (message.slice(Math.max(0, humanAt - compound.length), humanAt) === compound)
      return false
  }
  const tail = message.slice(end, end + 2)
  for (const compound of HUMAN_COMPOUNDS_AFTER) {
    if (tail.startsWith(compound))
      return false
  }
  const prefix = message.slice(Math.max(0, humanAt - 6), humanAt)
  for (const cue of HUMAN_NEGATION_SUFFIXES) {
    if (prefix.endsWith(cue))
      return false
  }
  return true
}

/** First occurrence of `needle` that counts as a request for a human agent. */
function keywordHits(message: string, needle: string): boolean {
  if (!needle)
    return false
  let at = message.indexOf(needle)
  while (at >= 0) {
    if (occurrenceCounts(message, needle, at))
      return true
    at = message.indexOf(needle, at + 1)
  }
  return false
}

/**
 * A4: the first configured keyword the message asks for a person with, or `null`.
 * A plain substring test would transfer a customer who says 人工智能 to an agent
 * because 「人工」 is one of the words, so two exclusions apply to any keyword
 * containing 「人工」: a compound that changes its meaning (人工智能, 人工呼吸) and a
 * negation within two characters on the left (不用人工, 不要人工, 无需人工, 别转人工).
 * Purely Latin keywords also need a word boundary, so `refund` cannot match
 * `refunded`. Matching itself ignores case and surrounding blanks on both sides,
 * and the keyword comes back exactly as configured so a log line can show what
 * was listed.
 */
export function hitHumanKeyword(text: string, keywords: readonly string[]): string | null {
  const message = keywordForm(text)
  if (!message)
    return null
  for (const keyword of keywords) {
    const needle = keywordForm(keyword)
    if (!needle)
      continue
    if (keywordHits(message, needle))
      return keyword
  }
  return null
}

/** Why a generated reply may not be sent, as a stable record code. */
export type AutoReplyCheck =
  | { ok: true, text: string }
  | { ok: false, reason: 'empty' | 'too_long' | 'has_link' | 'has_contact' }

/** URLs and site references; a reply must never carry the customer off-platform. */
const LINK_PATTERN = /(?:https?:\/\/|ftp:\/\/|www\.)[^\s]+|(?:^|[^a-z0-9_])(?:[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.)+[a-z]{2,}(?::\d+)?(?:\/[^\s]*)?/i
/** Direct-contact handles: a phone number, an e-mail address, or an explicit handle. */
const CONTACT_PATTERN = /(1[3-9]\d{9}|[\w.+-]+@[\w-]+\.[\w.-]+|(qq|wechat|weixin|vx|微信|威信|扣扣)\s*[:：号]?\s*[a-z0-9_-]{4,})/i

/**
 * Output gate for one generated reply (PRD 6.2 流程 step 3 plus A7). The text is
 * trimmed first, then every check runs on the trimmed form: empty, longer than
 * the A7 ceiling (`null` is 不限), a link, or contact details. A rejection names
 * the reason as a stable code so the audit record and the UI stay translatable.
 */
export function checkAutoReplyOutput(text: string, limit: number | null): AutoReplyCheck {
  const cleaned = text.trim()
  if (!cleaned)
    return { ok: false, reason: 'empty' }
  if (limit !== null && Number.isFinite(limit) && limit > 0 && cleaned.length > limit)
    return { ok: false, reason: 'too_long' }
  if (LINK_PATTERN.test(cleaned))
    return { ok: false, reason: 'has_link' }
  if (CONTACT_PATTERN.test(cleaned))
    return { ok: false, reason: 'has_contact' }
  return { ok: true, text: cleaned }
}


/**
 * A12/C7: whether a human spoke recently enough that the automation stands down.
 * `'manual'` stays paused until the operator resumes the session, so any recorded
 * human send keeps it active. Numeric pauses end exactly at the boundary.
 */
export function isHumanPauseActive(input: {
  now: number
  lastHumanAt: number | null
  pause: 'off' | 5 | 15 | 30 | 'manual'
}): boolean {
  const { now, lastHumanAt, pause } = input
  if (pause === 'off' || lastHumanAt === null)
    return false
  if (pause === 'manual')
    return true
  return now - lastHumanAt < pause * MINUTE_MS
}

/**
 * When the next auto reply is due, as an absolute timestamp (裁定二).
 *
 * - `immediate`: now, i.e. the newest incoming message.
 * - `silent8`/`silent20`: N seconds after the newest message, so each new message
 *   resets the silence, capped at `SILENT_REPLY_CAP_MS` from the first unanswered
 *   message. The cap is anchored on `firstIncomingAt` and never moves.
 * - `fixed30`: `firstIncomingAt + FIXED_REPLY_DELAY_MS`. Later messages join the
 *   reply context but never move the deadline, and the silent cap does not apply.
 */
export function nextAutoReplyDueAt(input: {
  timing: SupportReplyTiming
  firstIncomingAt: number
  lastIncomingAt: number | null
}): number {
  const { timing, firstIncomingAt } = input
  const lastIncomingAt = input.lastIncomingAt ?? firstIncomingAt
  switch (timing) {
    case 'immediate':
      return lastIncomingAt
    case 'silent8':
      return Math.min(lastIncomingAt + 8 * SECOND_MS, firstIncomingAt + SILENT_REPLY_CAP_MS)
    case 'silent20':
      return Math.min(lastIncomingAt + 20 * SECOND_MS, firstIncomingAt + SILENT_REPLY_CAP_MS)
    case 'fixed30':
      return firstIncomingAt + FIXED_REPLY_DELAY_MS
  }
}

/**
 * Pure due check for the wake-up pass. `now` is compared with `>=`, so a late
 * wake-up still fires; the timer is only a wake source, never the truth.
 */
export function isAutoReplyDue(now: number, dueAt: number): boolean {
  return now >= dueAt
}
