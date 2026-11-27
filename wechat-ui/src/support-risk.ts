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
  return value.trim().toLowerCase()
}

/**
 * A4: the first configured keyword contained in the message, or `null`. Matching
 * is a plain substring test on the trimmed message, so Chinese phrases match
 * inline and Latin keywords ignore case. Blank keywords are skipped. The keyword
 * is returned exactly as configured so a log line can show what was listed.
 */
export function hitHumanKeyword(text: string, keywords: readonly string[]): string | null {
  const message = keywordForm(text)
  if (!message)
    return null
  for (const keyword of keywords) {
    const needle = keywordForm(keyword)
    if (!needle)
      continue
    if (message.includes(needle))
      return keyword
  }
  return null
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
