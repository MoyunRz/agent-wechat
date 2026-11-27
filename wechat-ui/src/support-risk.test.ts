import { describe, expect, it } from 'vitest'
import {
  FIXED_REPLY_DELAY_MS,
  SILENT_REPLY_CAP_MS,
  allowsAutoSendByWorkHours,
  checkAutoReplyOutput,
  checkFrequency,
  countWithinWindow,
  hitHumanKeyword,
  isAutoReplyDue,
  isInTimeRange,
  isHumanPauseActive,
  isQuietHours,
  nextAutoReplyDueAt,
  type SupportFrequencyLimits,
} from './support-risk'

const SECOND = 1_000
const MINUTE = 60 * SECOND
const HOUR = 60 * MINUTE
const DAY = 24 * HOUR

/** Local, DST-proof timestamp on 2026-11-27 (month is 0-based). */
function at(hour: number, minute = 0, second = 0): number {
  return new Date(2026, 10, 27, hour, minute, second, 0).getTime()
}

/** The same clock reading on another day of that month. */
function onDay(dayOfMonth: number, hour: number, minute = 0): number {
  return new Date(2026, 10, dayOfMonth, hour, minute, 0, 0).getTime()
}

const NO_LIMITS: SupportFrequencyLimits = {
  perThreadHour: null,
  perCustomerDay: null,
  perGroupHour: null,
  accountGroupHour: null,
}

const NO_SENDS = {
  threadSentAt: [] as readonly number[],
  customerSentAt: [] as readonly number[],
  groupSentAt: [] as readonly number[],
  accountGroupSentAt: [] as readonly number[],
}

/** `now` at 12:00 local, so hour and 24 h windows stay inside the day. */
const NOW = at(12, 0)

describe('W1 rolling window count', () => {
  it('counts a trailing window that is open at the old end', () => {
    expect(countWithinWindow([], NOW, HOUR)).toBe(0)
    expect(countWithinWindow([NOW], NOW, HOUR)).toBe(1)
    expect(countWithinWindow([NOW - HOUR + 1], NOW, HOUR)).toBe(1)
    // Exactly windowMs old has already aged out.
    expect(countWithinWindow([NOW - HOUR], NOW, HOUR)).toBe(0)
    expect(countWithinWindow([NOW - HOUR - 1], NOW, HOUR)).toBe(0)
  })

  it('ignores future and non-finite timestamps', () => {
    expect(countWithinWindow([NOW + 1], NOW, HOUR)).toBe(0)
    expect(countWithinWindow([Number.NaN, Number.POSITIVE_INFINITY, Number.NEGATIVE_INFINITY], NOW, HOUR)).toBe(0)
    expect(countWithinWindow([NOW - MINUTE, NOW, NOW + MINUTE], NOW, HOUR)).toBe(2)
  })

  it('keeps the 24 h customer window wider than the 1 h thread window', () => {
    const twoHoursAgo = [NOW - 2 * HOUR]
    expect(countWithinWindow(twoHoursAgo, NOW, HOUR)).toBe(0)
    expect(countWithinWindow(twoHoursAgo, NOW, DAY)).toBe(1)
    expect(countWithinWindow([NOW - DAY], NOW, DAY)).toBe(0)
    expect(countWithinWindow([NOW - DAY + 1], NOW, DAY)).toBe(1)
  })
})

describe('W1 frequency layers', () => {
  it('allows just below the limit and blocks at or above it', () => {
    const thread = { limits: { ...NO_LIMITS, perThreadHour: 5 } }
    expect(checkFrequency({
      now: NOW,
      ...thread,
      ...NO_SENDS,
      threadSentAt: Array.from({ length: 4 }, (_, i) => NOW - i * MINUTE),
    })).toEqual({ allowed: true })
    expect(checkFrequency({
      now: NOW,
      ...thread,
      ...NO_SENDS,
      threadSentAt: Array.from({ length: 5 }, (_, i) => NOW - i * MINUTE),
    })).toEqual({ allowed: false, layer: 'thread', limit: 5, count: 5 })
    expect(checkFrequency({
      now: NOW,
      ...thread,
      ...NO_SENDS,
      threadSentAt: Array.from({ length: 6 }, (_, i) => NOW - i * MINUTE),
    })).toEqual({ allowed: false, layer: 'thread', limit: 5, count: 6 })
  })

  it('checks each of the four layers against its own list', () => {
    const oneMinuteAgo = [NOW - MINUTE]
    const twoHoursAgo = [NOW - 2 * HOUR]
    expect(checkFrequency({
      now: NOW,
      limits: { ...NO_LIMITS, perCustomerDay: 1 },
      ...NO_SENDS,
      customerSentAt: twoHoursAgo,
    })).toEqual({ allowed: false, layer: 'customer', limit: 1, count: 1 })
    expect(checkFrequency({
      now: NOW,
      limits: { ...NO_LIMITS, perGroupHour: 1 },
      ...NO_SENDS,
      groupSentAt: oneMinuteAgo,
    })).toEqual({ allowed: false, layer: 'group', limit: 1, count: 1 })
    expect(checkFrequency({
      now: NOW,
      limits: { ...NO_LIMITS, accountGroupHour: 1 },
      ...NO_SENDS,
      accountGroupSentAt: oneMinuteAgo,
    })).toEqual({ allowed: false, layer: 'account', limit: 1, count: 1 })
    expect(checkFrequency({
      now: NOW,
      limits: { ...NO_LIMITS, perCustomerDay: 1 },
      ...NO_SENDS,
      customerSentAt: [NOW - DAY],
    })).toEqual({ allowed: true })
  })

  it('treats a null limit as unlimited', () => {
    const crowded = Array.from({ length: 500 }, (_, i) => NOW - i)
    expect(checkFrequency({ now: NOW, limits: NO_LIMITS, ...NO_SENDS, threadSentAt: crowded })).toEqual({ allowed: true })
    // A null layer does not hide a limited one.
    expect(checkFrequency({
      now: NOW,
      limits: { ...NO_LIMITS, perGroupHour: 6 },
      ...NO_SENDS,
      groupSentAt: crowded,
    })).toEqual({ allowed: false, layer: 'group', limit: 6, count: 500 })
  })

  it('reports the first blocked layer in thread, customer, group, account order', () => {
    const sent = Array.from({ length: 3 }, (_, i) => NOW - i * MINUTE)
    expect(checkFrequency({
      now: NOW,
      limits: { perThreadHour: 1, perCustomerDay: 1, perGroupHour: 1, accountGroupHour: 1 },
      threadSentAt: sent,
      customerSentAt: sent,
      groupSentAt: sent,
      accountGroupSentAt: sent,
    })).toEqual({ allowed: false, layer: 'thread', limit: 1, count: 3 })
    expect(checkFrequency({
      now: NOW,
      limits: { perThreadHour: null, perCustomerDay: 1, perGroupHour: 1, accountGroupHour: 1 },
      threadSentAt: sent,
      customerSentAt: sent,
      groupSentAt: sent,
      accountGroupSentAt: sent,
    })).toEqual({ allowed: false, layer: 'customer', limit: 1, count: 3 })
    expect(checkFrequency({
      now: NOW,
      limits: { perThreadHour: null, perCustomerDay: null, perGroupHour: 1, accountGroupHour: 1 },
      threadSentAt: sent,
      customerSentAt: sent,
      groupSentAt: sent,
      accountGroupSentAt: sent,
    })).toEqual({ allowed: false, layer: 'group', limit: 1, count: 3 })
    expect(checkFrequency({
      now: NOW,
      limits: { perThreadHour: null, perCustomerDay: null, perGroupHour: null, accountGroupHour: 1 },
      threadSentAt: sent,
      customerSentAt: sent,
      groupSentAt: sent,
      accountGroupSentAt: sent,
    })).toEqual({ allowed: false, layer: 'account', limit: 1, count: 3 })
  })
})

describe('W1 quiet hours', () => {
  const quiet = { enabled: true, start: '22:00', end: '08:00' }

  it('wraps midnight for the default 22:00–08:00 window', () => {
    expect(isQuietHours(at(21, 59), quiet)).toBe(false)
    expect(isQuietHours(at(22, 0), quiet)).toBe(true)
    expect(isQuietHours(at(23, 59), quiet)).toBe(true)
    expect(isQuietHours(at(0, 0), quiet)).toBe(true)
    expect(isQuietHours(at(7, 59), quiet)).toBe(true)
    expect(isQuietHours(at(8, 0), quiet)).toBe(false)
  })

  it('stays quiet on the next evening too', () => {
    expect(isQuietHours(onDay(28, 22, 30), quiet)).toBe(true)
    expect(isQuietHours(onDay(28, 12, 0), quiet)).toBe(false)
  })

  it('does not fire while the window is disabled', () => {
    expect(isQuietHours(at(23, 0), { ...quiet, enabled: false })).toBe(false)
    expect(isQuietHours(at(3, 0), { enabled: false, start: '22:00', end: '08:00' })).toBe(false)
  })

  it('treats start === end as an inactive window', () => {
    expect(isQuietHours(at(8, 0), { enabled: true, start: '08:00', end: '08:00' })).toBe(false)
    expect(isQuietHours(at(23, 0), { enabled: true, start: '22:00', end: '22:00' })).toBe(false)
  })

  it('uses a half-open range that excludes the end minute', () => {
    expect(isInTimeRange(at(9, 0), { start: '09:00', end: '10:00' })).toBe(true)
    expect(isInTimeRange(at(9, 59), { start: '09:00', end: '10:00' })).toBe(true)
    expect(isInTimeRange(at(10, 0), { start: '09:00', end: '10:00' })).toBe(false)
  })

  it('leaves an unparseable window inactive', () => {
    expect(isInTimeRange(at(23, 0), { start: '11pm', end: '08:00' })).toBe(false)
    expect(isInTimeRange(at(23, 0), { start: '', end: '08:00' })).toBe(false)
    expect(isInTimeRange(at(23, 0), { start: '24:00', end: '08:00' })).toBe(false)
  })
})

describe('W1 work hours', () => {
  const work = { enabled: true, start: '09:00', end: '18:00' }
  /** The A8 default from `support-rules.ts`: the window is off. */
  const a8Default = { enabled: false, start: '09:00', end: '18:00' }

  it('covers 09:00–18:00 only', () => {
    expect(allowsAutoSendByWorkHours(at(8, 59), work)).toBe(false)
    expect(allowsAutoSendByWorkHours(at(9, 0), work)).toBe(true)
    expect(allowsAutoSendByWorkHours(at(12, 0), work)).toBe(true)
    expect(allowsAutoSendByWorkHours(at(17, 59), work)).toBe(true)
    expect(allowsAutoSendByWorkHours(at(18, 0), work)).toBe(false)
  })

  it('allows every hour while the window is disabled', () => {
    expect(allowsAutoSendByWorkHours(at(12, 0), { ...work, enabled: false })).toBe(true)
    expect(allowsAutoSendByWorkHours(at(0, 0), a8Default)).toBe(true)
    expect(allowsAutoSendByWorkHours(at(13, 0), a8Default)).toBe(true)
    expect(allowsAutoSendByWorkHours(at(23, 30), a8Default)).toBe(true)
  })

  it('blocks the hours outside an enabled window', () => {
    expect(allowsAutoSendByWorkHours(at(8, 59), work)).toBe(false)
    expect(allowsAutoSendByWorkHours(at(18, 0), work)).toBe(false)
    expect(allowsAutoSendByWorkHours(at(0, 0), work)).toBe(false)
    expect(allowsAutoSendByWorkHours(at(23, 30), work)).toBe(false)
  })

  it('allows the hours inside an enabled window', () => {
    expect(allowsAutoSendByWorkHours(at(9, 0), work)).toBe(true)
    expect(allowsAutoSendByWorkHours(at(12, 0), work)).toBe(true)
    expect(allowsAutoSendByWorkHours(at(17, 59), work)).toBe(true)
  })

  it('allows nothing for a degenerate enabled window', () => {
    expect(allowsAutoSendByWorkHours(at(9, 0), { enabled: true, start: '09:00', end: '09:00' })).toBe(false)
    expect(allowsAutoSendByWorkHours(at(12, 0), { enabled: true, start: '12:00', end: '12:00' })).toBe(false)
  })
})

describe('W1 hand-off keywords', () => {
  const builtins = ['退款', '投诉', '转人工', '人工客服', '律师', '报警']

  it('matches a Chinese phrase inside the message', () => {
    expect(hitHumanKeyword('我要退款', builtins)).toBe('退款')
    expect(hitHumanKeyword(' 请转人工 谢谢 ', builtins)).toBe('转人工')
    expect(hitHumanKeyword('再不处理我就去投诉了', builtins)).toBe('投诉')
  })

  it('returns the earliest configured keyword that matches', () => {
    expect(hitHumanKeyword('我要退款和投诉', builtins)).toBe('退款')
    expect(hitHumanKeyword('我要退款和投诉', ['投诉', '退款'])).toBe('投诉')
  })

  it('ignores Latin case on either side', () => {
    expect(hitHumanKeyword('please REFUND me now', ['refund'])).toBe('refund')
    expect(hitHumanKeyword('please Refund me now', ['REFUND'])).toBe('REFUND')
    expect(hitHumanKeyword('I want a refund', [])).toBeNull()
  })

  it('skips blank keywords and reports no match as null', () => {
    expect(hitHumanKeyword('我要退款', ['', '   ', '退款'])).toBe('退款')
    expect(hitHumanKeyword('我要退款', ['', '  '])).toBeNull()
    expect(hitHumanKeyword('今天天气不错', builtins)).toBeNull()
    expect(hitHumanKeyword('', builtins)).toBeNull()
    expect(hitHumanKeyword('   ', builtins)).toBeNull()
  })

  it('returns the keyword exactly as configured', () => {
    expect(hitHumanKeyword('我要 投诉', [' 投诉 '])).toBe(' 投诉 ')
  })

  it('normalizes full-width text, excludes compounds and negated requests', () => {
    expect(hitHumanKeyword('请转人工客服', ['人工'])).toBe('人工')
    expect(hitHumanKeyword('我想用人工智能助手', ['人工'])).toBeNull()
    expect(hitHumanKeyword('不用人工客服', ['人工'])).toBeNull()
    expect(hitHumanKeyword('别转人工', ['转人工'])).toBeNull()
    expect(hitHumanKeyword('我想转人工', ['转人工'])).toBe('转人工')
    expect(hitHumanKeyword('退款 REFUND', ['refund'])).toBe('refund')
    expect(hitHumanKeyword('REFUNDED', ['refund'])).toBeNull()
    expect(hitHumanKeyword('请退款', ['退款'])).toBe('退款')
    expect(hitHumanKeyword('请退ｒｅｆｕｎｄ', ['refund'])).toBe('refund')
  })
})

describe('automatic reply output validation', () => {
  it('checks in stable order and returns trimmed text', () => {
    expect(checkAutoReplyOutput('  好的  ', 10)).toEqual({ ok: true, text: '好的' })
    expect(checkAutoReplyOutput('  ', 10)).toEqual({ ok: false, reason: 'empty' })
    expect(checkAutoReplyOutput('12345', 4)).toEqual({ ok: false, reason: 'too_long' })
    expect(checkAutoReplyOutput('联系 https://example.com', null)).toEqual({ ok: false, reason: 'has_link' })
    expect(checkAutoReplyOutput('加我微信: wxid_abcd', null)).toEqual({ ok: false, reason: 'has_contact' })
    expect(checkAutoReplyOutput('123456', null)).toEqual({ ok: true, text: '123456' })
  })
})

describe('W1 human-priority pause', () => {
  const humanSpokeAt = at(10, 0)

  it('never pauses when the option is off', () => {
    expect(isHumanPauseActive({ now: humanSpokeAt + SECOND, lastHumanAt: humanSpokeAt, pause: 'off' })).toBe(false)
    expect(isHumanPauseActive({ now: humanSpokeAt + HOUR, lastHumanAt: humanSpokeAt, pause: 'off' })).toBe(false)
  })

  it('ends exactly at the 5, 15 and 30 minute boundary', () => {
    for (const minutes of [5, 15, 30] as const) {
      const endsAt = humanSpokeAt + minutes * MINUTE
      expect(isHumanPauseActive({ now: endsAt - 1, lastHumanAt: humanSpokeAt, pause: minutes })).toBe(true)
      expect(isHumanPauseActive({ now: endsAt, lastHumanAt: humanSpokeAt, pause: minutes })).toBe(false)
      expect(isHumanPauseActive({ now: endsAt + 1, lastHumanAt: humanSpokeAt, pause: minutes })).toBe(false)
      expect(isHumanPauseActive({ now: humanSpokeAt, lastHumanAt: humanSpokeAt, pause: minutes })).toBe(true)
    }
  })

  it('keeps "manual" paused until a human is recorded, then forever', () => {
    expect(isHumanPauseActive({ now: humanSpokeAt, lastHumanAt: null, pause: 'manual' })).toBe(false)
    expect(isHumanPauseActive({ now: humanSpokeAt + SECOND, lastHumanAt: humanSpokeAt, pause: 'manual' })).toBe(true)
    expect(isHumanPauseActive({ now: humanSpokeAt + 7 * DAY, lastHumanAt: humanSpokeAt, pause: 'manual' })).toBe(true)
  })

  it('does not pause when no human message was ever sent', () => {
    expect(isHumanPauseActive({ now: at(23, 0), lastHumanAt: null, pause: 5 })).toBe(false)
    expect(isHumanPauseActive({ now: at(23, 0), lastHumanAt: null, pause: 30 })).toBe(false)
  })

  it('resumes after the window and pauses again on a newer human send', () => {
    expect(isHumanPauseActive({ now: humanSpokeAt + 6 * MINUTE, lastHumanAt: humanSpokeAt, pause: 5 })).toBe(false)
    const later = humanSpokeAt + 6 * MINUTE
    expect(isHumanPauseActive({ now: later + MINUTE, lastHumanAt: later, pause: 5 })).toBe(true)
  })
})

describe('W1 reply schedule (裁定二)', () => {
  const first = at(22, 30, 0)

  it('exposes the documented constants', () => {
    expect(SILENT_REPLY_CAP_MS).toBe(60_000)
    expect(FIXED_REPLY_DELAY_MS).toBe(30_000)
  })

  it('replies at the newest message when immediate', () => {
    expect(nextAutoReplyDueAt({ timing: 'immediate', firstIncomingAt: first, lastIncomingAt: null })).toBe(first)
    expect(nextAutoReplyDueAt({ timing: 'immediate', firstIncomingAt: first, lastIncomingAt: first + 3_000 })).toBe(first + 3_000)
  })

  it('resets the silent timer on every new message', () => {
    expect(nextAutoReplyDueAt({ timing: 'silent8', firstIncomingAt: first, lastIncomingAt: null })).toBe(first + 8_000)
    expect(nextAutoReplyDueAt({ timing: 'silent8', firstIncomingAt: first, lastIncomingAt: first + 3_000 })).toBe(first + 11_000)
    expect(nextAutoReplyDueAt({ timing: 'silent8', firstIncomingAt: first, lastIncomingAt: first + 20_000 })).toBe(first + 28_000)
    expect(nextAutoReplyDueAt({ timing: 'silent20', firstIncomingAt: first, lastIncomingAt: first + 20_000 })).toBe(first + 40_000)
  })

  it('caps silent waiting at 60 s from the first unanswered message', () => {
    expect(nextAutoReplyDueAt({ timing: 'silent8', firstIncomingAt: first, lastIncomingAt: first + 59_000 })).toBe(first + SILENT_REPLY_CAP_MS)
    expect(nextAutoReplyDueAt({ timing: 'silent8', firstIncomingAt: first, lastIncomingAt: first + 120_000 })).toBe(first + SILENT_REPLY_CAP_MS)
    expect(nextAutoReplyDueAt({ timing: 'silent20', firstIncomingAt: first, lastIncomingAt: first + 50_000 })).toBe(first + SILENT_REPLY_CAP_MS)
    expect(nextAutoReplyDueAt({ timing: 'silent20', firstIncomingAt: first, lastIncomingAt: first + 300_000 })).toBe(first + SILENT_REPLY_CAP_MS)
    // The cap is the latest possible due time, so it never moves with new messages.
    const capped = nextAutoReplyDueAt({ timing: 'silent8', firstIncomingAt: first, lastIncomingAt: first + 59_000 })
    for (const delay of [60_000, 90_000, 600_000]) {
      expect(nextAutoReplyDueAt({ timing: 'silent8', firstIncomingAt: first, lastIncomingAt: first + delay })).toBe(capped)
    }
  })

  it('anchors fixed30 on the first message and ignores later ones', () => {
    expect(nextAutoReplyDueAt({ timing: 'fixed30', firstIncomingAt: first, lastIncomingAt: null })).toBe(first + FIXED_REPLY_DELAY_MS)
    expect(nextAutoReplyDueAt({ timing: 'fixed30', firstIncomingAt: first, lastIncomingAt: first + 25_000 })).toBe(first + FIXED_REPLY_DELAY_MS)
    // No 60 s cap in fixed mode: the deadline is still the first-anchored 30 s.
    expect(nextAutoReplyDueAt({ timing: 'fixed30', firstIncomingAt: first, lastIncomingAt: first + 59_000 })).toBe(first + FIXED_REPLY_DELAY_MS)
    expect(nextAutoReplyDueAt({ timing: 'fixed30', firstIncomingAt: first, lastIncomingAt: first + 300_000 })).toBe(first + FIXED_REPLY_DELAY_MS)
    expect(nextAutoReplyDueAt({ timing: 'fixed30', firstIncomingAt: first, lastIncomingAt: first })).toBe(first + FIXED_REPLY_DELAY_MS)
  })

  it('is due from the deadline onwards, one millisecond either side', () => {
    const dueAt = nextAutoReplyDueAt({ timing: 'silent8', firstIncomingAt: first, lastIncomingAt: first + 3_000 })
    expect(dueAt).toBe(first + 11_000)
    expect(isAutoReplyDue(dueAt - 1, dueAt)).toBe(false)
    expect(isAutoReplyDue(dueAt, dueAt)).toBe(true)
    expect(isAutoReplyDue(dueAt + 1, dueAt)).toBe(true)
  })

  it('reads the clock through the same local timestamps the UI builds', () => {
    // A message at 22:30:00 local, silence reset by a message at 22:30:59.
    const due = nextAutoReplyDueAt({ timing: 'silent8', firstIncomingAt: at(22, 30), lastIncomingAt: at(22, 30, 59) })
    expect(new Date(due).getHours()).toBe(22)
    expect(new Date(due).getMinutes()).toBe(31)
    expect(new Date(due).getSeconds()).toBe(0)
    // 22:31:00 is due, 22:30:59 is not.
    expect(isAutoReplyDue(at(22, 31), due)).toBe(true)
    expect(isAutoReplyDue(at(22, 30, 59), due)).toBe(false)
    // The same moment falls inside quiet hours, so the reply is queued instead.
    expect(isQuietHours(due, { enabled: true, start: '22:00', end: '08:00' })).toBe(true)
  })
})
