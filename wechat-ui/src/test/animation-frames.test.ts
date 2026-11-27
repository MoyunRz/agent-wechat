import { afterEach, describe, expect, it } from 'vitest'
import { holdAnimationFrames, type AnimationFrames } from './animation-frames'

describe('holdAnimationFrames', () => {
  let frames: AnimationFrames | null = null

  afterEach(() => {
    frames?.restore()
    frames = null
  })

  it('holds a queued callback until the test flushes it', () => {
    frames = holdAnimationFrames()
    const seen: number[] = []
    const handle = window.requestAnimationFrame(time => seen.push(time))
    expect(handle).toBeGreaterThan(0)
    expect(seen).toEqual([])
    expect(frames.pending()).toBe(1)
    frames.flushOnce()
    expect(seen).toHaveLength(1)
    expect(frames.pending()).toBe(0)
    // A flush with nothing queued is harmless, and a callback never runs twice.
    frames.flushOnce()
    expect(seen).toHaveLength(1)
  })

  it('drops a callback cancelled before its frame ran', () => {
    frames = holdAnimationFrames()
    const seen: string[] = []
    const kept = window.requestAnimationFrame(() => seen.push('kept'))
    const dropped = window.requestAnimationFrame(() => seen.push('dropped'))
    window.cancelAnimationFrame(dropped)
    frames.flushOnce()
    expect(seen).toEqual(['kept'])
    // Cancelling a handle that already ran changes nothing either.
    window.cancelAnimationFrame(kept)
    expect(frames.pending()).toBe(0)
  })

  it('keeps a stale handle from cancelling a callback queued after a flush', () => {
    frames = holdAnimationFrames()
    const seen: string[] = []
    const first = window.requestAnimationFrame(() => seen.push('first'))
    window.requestAnimationFrame(() => seen.push('second'))
    frames.flushOnce()
    expect(seen).toEqual(['first', 'second'])

    const third = window.requestAnimationFrame(() => seen.push('third'))
    // The browser never reuses a handle it has already delivered, so cancelling
    // the old one must leave the callback queued after it untouched.
    window.cancelAnimationFrame(first)
    expect(frames.pending()).toBe(1)
    frames.flushOnce()
    expect(seen).toEqual(['first', 'second', 'third'])
    window.cancelAnimationFrame(third)
  })

  it('leaves a frame queued by a callback for the next batch', () => {
    frames = holdAnimationFrames()
    const seen: string[] = []
    window.requestAnimationFrame(() => {
      seen.push('outer')
      window.requestAnimationFrame(() => seen.push('inner'))
    })
    frames.flushOnce()
    expect(seen).toEqual(['outer'])
    expect(frames.pending()).toBe(1)
    frames.drain()
    expect(seen).toEqual(['outer', 'inner'])
    expect(frames.pending()).toBe(0)
  })

  it('drains a chain of frames without a runaway loop', () => {
    frames = holdAnimationFrames()
    let steps = 0
    const queue = () => {
      window.requestAnimationFrame(() => {
        steps++
        if (steps < 5)
          queue()
      })
    }
    queue()
    frames.drain()
    expect(steps).toBe(5)

    // A callback that always re-queues itself is reported, not looped over.
    const again: FrameRequestCallback = () => {
      window.requestAnimationFrame(again)
    }
    window.requestAnimationFrame(again)
    expect(() => frames?.drain()).toThrow(/never settled/)
  })

  it('hands the browser functions back on restore', () => {
    const request = window.requestAnimationFrame
    const cancel = window.cancelAnimationFrame
    frames = holdAnimationFrames()
    expect(window.requestAnimationFrame).not.toBe(request)
    frames.restore()
    expect(window.requestAnimationFrame).toBe(request)
    expect(window.cancelAnimationFrame).toBe(cancel)
  })
})
