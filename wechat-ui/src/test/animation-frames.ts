/**
 * Deterministic stand-in for the browser's animation-frame callbacks.
 *
 * Several overlays here defer work by one frame: the deferred local read, the
 * initial focus, a two-frame presence transition. A test that waits on the wall
 * clock instead races whatever that callback does next, because a frame lands
 * whenever the browser feels like it. Holding the frames makes the test decide
 * the exact moment the queued work runs, and lets it assert the state of the
 * window *before* it runs.
 *
 * Callbacks are keyed by the handle they were given, so cancelling an already
 * delivered handle is a no-op for anything queued afterwards — the same
 * lifetime the real API has.
 */
export interface AnimationFrames {
  /** Run the callbacks queued right now; anything they queue waits for the next call. */
  flushOnce: () => void
  /** Keep flushing until nothing is queued, or give up after a bounded number of rounds. */
  drain: () => void
  /** Callbacks waiting to run. */
  pending: () => number
  /** Put the browser's own functions back. */
  restore: () => void
}

/** Rounds `drain` is allowed before the queue is treated as a runaway loop. */
const DRAIN_ROUNDS = 32

export function holdAnimationFrames(): AnimationFrames {
  const realRequest = window.requestAnimationFrame
  const realCancel = window.cancelAnimationFrame
  const queued = new Map<number, FrameRequestCallback>()
  let nextHandle = 1

  window.requestAnimationFrame = (callback: FrameRequestCallback): number => {
    const handle = nextHandle++
    queued.set(handle, callback)
    return handle
  }
  window.cancelAnimationFrame = (handle: number): void => {
    queued.delete(handle)
  }

  function flushOnce(): void {
    // Snapshot the handles: a callback that queues another frame belongs to
    // the next batch, and a callback may cancel a later one in this batch, so
    // each entry is looked up again when its turn comes.
    for (const handle of Array.from(queued.keys())) {
      const callback = queued.get(handle)
      if (!callback)
        continue
      queued.delete(handle)
      callback(performance.now())
    }
  }

  function drain(): void {
    for (let round = 0; round < DRAIN_ROUNDS && queued.size > 0; round++)
      flushOnce()
    if (queued.size > 0)
      throw new Error(`animation frames never settled: ${queued.size} still queued after ${DRAIN_ROUNDS} rounds`)
  }

  return {
    flushOnce,
    drain,
    pending: () => queued.size,
    restore() {
      queued.clear()
      window.requestAnimationFrame = realRequest
      window.cancelAnimationFrame = realCancel
    },
  }
}
