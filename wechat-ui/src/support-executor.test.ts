import { describe, expect, it, vi } from 'vitest'
import { createAutoExecutor } from './support-executor'
import type { AutoTiming } from './support-executor'

type TimerRecord = { id: number, fireAt: number, callback: () => void, cancelled: boolean }

/**
 * Deterministic harness: a controllable clock, a timer registry the test drives
 * by hand, and a scripted `nextDueAt` so the executor's own arithmetic is never
 * what is under test.
 */
function createHarness(input: { start?: number, due: number[], isLeader?: () => boolean, throwOnDue?: boolean }) {
  let clock = input.start ?? 0
  let scripted = 0
  const timers: TimerRecord[] = []
  const nextDueInputs: { timing: AutoTiming, firstIncomingAt: number, lastIncomingAt: number | null }[] = []
  const fired: { threadId: string, dueAt: number }[] = []

  const executor = createAutoExecutor({
    now: () => clock,
    nextDueAt: (request) => {
      nextDueInputs.push(request)
      if (scripted >= input.due.length)
        throw new Error(`nextDueAt called ${scripted + 1} times, only ${input.due.length} deadlines scripted`)
      const dueAt = input.due[scripted]
      scripted += 1
      return dueAt
    },
    onDue: (item) => {
      fired.push(item)
      if (input.throwOnDue)
        throw new Error('onDue failed')
    },
    isLeader: input.isLeader,
    setTimer: (callback, delayMs) => {
      const record: TimerRecord = { id: timers.length + 1, fireAt: clock + delayMs, callback, cancelled: false }
      timers.push(record)
      return record.id
    },
    clearTimer: (handle) => {
      const record = timers.find(item => item.id === handle)
      if (record)
        record.cancelled = true
    },
  })

  return {
    executor,
    nextDueInputs,
    fired,
    setClock: (value: number) => { clock = value },
    advance: (ms: number) => { clock += ms },
    liveTimers: () => timers.filter(timer => !timer.cancelled),
    /** Runs every live timer whose fire time has passed, the way a real queue would. */
    runTimers: () => {
      const due = timers.filter(timer => !timer.cancelled && timer.fireAt <= clock)
      for (const timer of due) {
        timer.cancelled = true
        timer.callback()
      }
    },
  }
}

describe('createAutoExecutor', () => {
  it('fires nothing before the deadline, exactly at it, and only once', () => {
    const harness = createHarness({ due: [1_000] })
    harness.executor.noteIncoming({ threadId: 't1', at: 100, timing: 'silent8' })
    expect(harness.executor.pendingDueAt('t1')).toBe(1_000)

    harness.setClock(999)
    harness.executor.wake()
    expect(harness.fired).toEqual([])
    expect(harness.executor.pendingDueAt('t1')).toBe(1_000)

    harness.setClock(1_000)
    harness.executor.wake()
    expect(harness.fired).toEqual([{ threadId: 't1', dueAt: 1_000 }])

    // The deadline is consumed, so a second wake from another source is inert.
    harness.executor.wake()
    expect(harness.fired).toHaveLength(1)
    expect(harness.executor.pendingDueAt('t1')).toBeNull()
  })

  it('cancels a deadline in O(1), re-arms the new nearest deadline and is idempotent', () => {
    const harness = createHarness({ due: [3_000, 1_000, 2_000] })
    harness.executor.noteIncoming({ threadId: 't1', at: 100, timing: 'silent8' })
    harness.executor.noteIncoming({ threadId: 't2', at: 200, timing: 'silent8' })
    harness.executor.noteIncoming({ threadId: 't3', at: 300, timing: 'silent8' })
    expect(harness.liveTimers().map(timer => timer.fireAt)).toEqual([1_000])

    expect(harness.executor.cancel('t2')).toBe(true)
    expect(harness.executor.pending()).toEqual([
      { threadId: 't3', firstIncomingAt: 300, lastIncomingAt: 300, dueAt: 2_000 },
      { threadId: 't1', firstIncomingAt: 100, lastIncomingAt: 100, dueAt: 3_000 },
    ])
    expect(harness.liveTimers().map(timer => timer.fireAt)).toEqual([2_000])
    expect(harness.nextDueInputs).toHaveLength(3)

    expect(harness.executor.cancel('t2')).toBe(false)
    expect(harness.executor.cancel('missing')).toBe(false)
    expect(harness.liveTimers().map(timer => timer.fireAt)).toEqual([2_000])
    expect(harness.nextDueInputs).toHaveLength(3)
  })

  it('anchors the first unanswered message and records the latest arrival', () => {
    const harness = createHarness({ due: [1_000, 1_500] })
    harness.executor.noteIncoming({ threadId: 't1', at: 100, timing: 'silent8' })
    harness.executor.noteIncoming({ threadId: 't1', at: 400, timing: 'silent8' })

    expect(harness.nextDueInputs).toEqual([
      { timing: 'silent8', firstIncomingAt: 100, lastIncomingAt: 100 },
      { timing: 'silent8', firstIncomingAt: 100, lastIncomingAt: 400 },
    ])
    expect(harness.executor.pending()).toEqual([
      { threadId: 't1', firstIncomingAt: 100, lastIncomingAt: 400, dueAt: 1_500 },
    ])
  })

  it('replaces the earlier deadline when a silent-mode reset returns a later one', () => {
    const harness = createHarness({ due: [1_000, 1_500] })
    harness.executor.noteIncoming({ threadId: 't1', at: 100, timing: 'silent8' })
    harness.executor.noteIncoming({ threadId: 't1', at: 400, timing: 'silent8' })

    // Only the newest deadline is armed, and the superseded timer was cleared.
    expect(harness.liveTimers()).toEqual([expect.objectContaining({ fireAt: 1_500 })])

    harness.setClock(1_000)
    harness.executor.wake()
    expect(harness.fired).toEqual([])

    harness.setClock(1_500)
    harness.executor.wake()
    expect(harness.fired).toEqual([{ threadId: 't1', dueAt: 1_500 }])
  })

  it('stores whatever nextDueAt returns instead of computing its own deadline', () => {
    // A fixed-delay caller re-anchors on firstIncomingAt inside its own pure
    // function; the executor must not shift the value it was handed.
    const harness = createHarness({ due: [31_000, 31_000] })
    harness.executor.noteIncoming({ threadId: 't1', at: 1_000, timing: 'fixed30' })
    expect(harness.executor.pendingDueAt('t1')).toBe(31_000)

    harness.setClock(20_000)
    harness.executor.noteIncoming({ threadId: 't1', at: 20_000, timing: 'fixed30' })
    expect(harness.nextDueInputs[1]).toEqual({ timing: 'fixed30', firstIncomingAt: 1_000, lastIncomingAt: 20_000 })
    expect(harness.executor.pendingDueAt('t1')).toBe(31_000)

    harness.setClock(31_000)
    harness.executor.wake()
    expect(harness.fired).toEqual([{ threadId: 't1', dueAt: 31_000 }])
  })

  it('never fires as a follower and fires the same deadline once it leads', () => {
    let leader = false
    const harness = createHarness({ due: [1_000], isLeader: () => leader })
    harness.executor.noteIncoming({ threadId: 't1', at: 100, timing: 'immediate' })

    harness.setClock(2_000)
    harness.executor.wake()
    expect(harness.fired).toEqual([])
    // The deadline survives the follower wake, so nothing is lost.
    expect(harness.executor.pendingDueAt('t1')).toBe(1_000)

    leader = true
    harness.executor.wake()
    expect(harness.fired).toEqual([{ threadId: 't1', dueAt: 1_000 }])
  })

  it('fires several threads in deadline order, each exactly once', () => {
    const harness = createHarness({ due: [2_000, 1_000] })
    harness.executor.noteIncoming({ threadId: 't1', at: 100, timing: 'fixed30' })
    harness.executor.noteIncoming({ threadId: 't2', at: 200, timing: 'silent8' })
    expect(harness.executor.pending().map(item => item.threadId)).toEqual(['t2', 't1'])

    harness.setClock(2_500)
    harness.executor.wake()
    expect(harness.fired).toEqual([
      { threadId: 't2', dueAt: 1_000 },
      { threadId: 't1', dueAt: 2_000 },
    ])
    expect(harness.executor.pending()).toEqual([])
  })

  it('arms one timer for the nearest deadline and re-arms it after firing', () => {
    const harness = createHarness({ due: [1_000, 3_000] })
    harness.executor.noteIncoming({ threadId: 't1', at: 100, timing: 'silent8' })
    harness.executor.noteIncoming({ threadId: 't2', at: 200, timing: 'silent20' })
    // One wake source covers both conversations.
    expect(harness.liveTimers().map(timer => timer.fireAt)).toEqual([1_000])

    // A past deadline clamps to zero instead of asking for a negative delay.
    harness.setClock(1_000)
    harness.runTimers()
    expect(harness.fired).toEqual([{ threadId: 't1', dueAt: 1_000 }])
    expect(harness.liveTimers().map(timer => timer.fireAt)).toEqual([3_000])

    harness.setClock(3_000)
    harness.runTimers()
    expect(harness.fired).toEqual([
      { threadId: 't1', dueAt: 1_000 },
      { threadId: 't2', dueAt: 3_000 },
    ])
    expect(harness.liveTimers()).toEqual([])
  })

  it('does not double-fire when a timer wake and another wake source land together', () => {
    const harness = createHarness({ due: [1_000] })
    harness.executor.noteIncoming({ threadId: 't1', at: 100, timing: 'silent8' })
    harness.setClock(1_200)
    harness.runTimers()
    // An SSE keep-alive arrives while the timer callback is still settling.
    harness.executor.wake()
    harness.executor.wake()
    expect(harness.fired).toEqual([{ threadId: 't1', dueAt: 1_000 }])
  })

  it('re-arms a fired deadline at a pacing time without resetting its first anchor', () => {
    vi.useFakeTimers()
    vi.setSystemTime(new Date('2026-11-27T10:00:00.000Z'))
    try {
      const start = Date.now()
      const harness = createHarness({ start, due: [start + 8_000] })
      harness.executor.noteIncoming({ threadId: 't1', at: start, timing: 'silent8' })
      harness.setClock(start + 8_000)
      harness.executor.wake()
      expect(harness.executor.pendingDueAt('t1')).toBeNull()

      harness.executor.defer({
        threadId: 't1',
        dueAt: start + 30_000,
        firstIncomingAt: start,
        lastIncomingAt: start,
      })

      expect(harness.executor.pending()).toEqual([{
        threadId: 't1', firstIncomingAt: start, lastIncomingAt: start, dueAt: start + 30_000,
      }])
      harness.setClock(start + 30_000)
      harness.executor.wake()
      expect(harness.fired).toEqual([
        { threadId: 't1', dueAt: start + 8_000 },
        { threadId: 't1', dueAt: start + 30_000 },
      ])
    }
    finally {
      vi.useRealTimers()
    }
  })

  it('drops pending deadlines and the timer on stop', () => {
    const harness = createHarness({ due: [1_000, 2_000] })
    harness.executor.noteIncoming({ threadId: 't1', at: 100, timing: 'silent8' })
    harness.executor.noteIncoming({ threadId: 't2', at: 150, timing: 'silent8' })
    harness.executor.stop()

    expect(harness.executor.pending()).toEqual([])
    expect(harness.executor.pendingDueAt('t1')).toBeNull()
    expect(harness.liveTimers()).toEqual([])

    harness.setClock(5_000)
    harness.runTimers()
    harness.executor.wake()
    expect(harness.fired).toEqual([])
  })

  it('consumes the deadline before calling onDue, so a throwing handler cannot loop', () => {
    const harness = createHarness({ due: [1_000], throwOnDue: true })
    harness.executor.noteIncoming({ threadId: 't1', at: 100, timing: 'silent8' })
    harness.setClock(1_500)
    expect(() => harness.executor.wake()).toThrow('onDue failed')
    expect(harness.fired).toHaveLength(1)
    expect(harness.executor.pendingDueAt('t1')).toBeNull()
    expect(() => harness.executor.wake()).not.toThrow()
    expect(harness.fired).toHaveLength(1)
  })

  it('keeps the timer armed when nothing is pending', () => {
    const harness = createHarness({ due: [1_000] })
    expect(harness.liveTimers()).toEqual([])
    harness.executor.wake()
    expect(harness.liveTimers()).toEqual([])
    harness.executor.noteIncoming({ threadId: 't1', at: 100, timing: 'silent8' })
    expect(harness.liveTimers().map(timer => timer.fireAt)).toEqual([1_000])
    // An empty thread id never opens a deadline.
    harness.executor.noteIncoming({ threadId: '', at: 200, timing: 'silent8' })
    expect(harness.executor.pending()).toHaveLength(1)
  })
})
