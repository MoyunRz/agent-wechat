// Phase-two automatic-reply scheduler (W1).
//
// Semantics are "deadline + due check", never "setTimeout fires on time": a
// backgrounded tab gets its chained timers throttled to one wake per minute,
// and a frozen or closed page runs nothing at all (contract Q4.3). So timers are
// only one of four wake sources (SSE activity including the daemon's 15s
// keep-alive, visibilitychange/resume, the fallback timer, manual refresh); the
// only predicate is `now >= dueAt`. Late wakes therefore fire every missed
// deadline exactly once, and an early wake never fires one.
//
// This module holds pending deadlines and nothing else: no rule config, no AI
// calls and no sending. Deciding *when* a thread is due belongs to the caller's
// pure `nextDueAt` function (silent modes reset on every incoming message and
// are capped, the fixed 30s mode anchors on the first unanswered message and
// never resets - ruling 2), so the executor only stores whatever value it
// returns.

export type AutoTiming = 'immediate' | 'silent8' | 'silent20' | 'fixed30'

export type AutoDeadline = {
  /** Thread the deadline belongs to; one deadline per thread. */
  threadId: string
  /** Arrival of the first unanswered incoming message, kept across later ones. */
  firstIncomingAt: number
  /** Arrival of the most recent incoming message. */
  lastIncomingAt: number
  /** Timestamp returned by `nextDueAt`; the reply runs at the first wake after it. */
  dueAt: number
}

export type AutoExecutorOptions = {
  /** Clock returning epoch milliseconds. Defaults to `Date.now`. */
  now?: () => number
  /**
   * Pure deadline calculation for one incoming message. Called once per
   * `noteIncoming` and its return value is stored verbatim as `dueAt`.
   * `lastIncomingAt` is the arrival time of the message just noted, which
   * equals `firstIncomingAt` for the first unanswered message of a thread.
   */
  nextDueAt: (input: { timing: AutoTiming, firstIncomingAt: number, lastIncomingAt: number | null }) => number
  /** Called once per expired deadline, in due order, with the deadline removed. */
  onDue: (item: { threadId: string, dueAt: number }) => void
  /**
   * Leadership gate: a non-leader tab renders read-only and must never execute
   * rules, so `wake()` returns without firing. Defaults to treating this tab as
   * the leader, for callers that do not run an election.
   */
  isLeader?: () => boolean
  /** Wake-source injection. Defaults to the global timer functions. */
  setTimer?: (callback: () => void, delayMs: number) => unknown
  clearTimer?: (handle: unknown) => void
}

export type AutoExecutor = {
  /** Records one incoming message: anchors the thread, recomputes its deadline, reschedules. */
  noteIncoming(input: { threadId: string, at: number, timing: AutoTiming }): void
  /** Fires every deadline that is due as of now. Safe to call from any wake source. */
  wake(): void
  /** Pending deadline for a thread, or null when nothing is pending. */
  pendingDueAt(threadId: string): number | null
  /** Snapshot of the pending deadlines, nearest due first. */
  pending(): AutoDeadline[]
  /** Clears the scheduled timer and every pending deadline. */
  stop(): void
}

/**
 * Single-flight deadline scheduler for automatic replies.
 *
 * At most one timer is outstanding at a time and it always points at the
 * nearest pending deadline, so the cost stays O(pending threads) per wake and a
 * hidden tab with a handful of waiting conversations schedules a single timer
 * instead of one per thread.
 */
export function createAutoExecutor(options: AutoExecutorOptions): AutoExecutor {
  const now = options.now ?? (() => Date.now())
  const setTimer = options.setTimer ?? ((callback: () => void, delayMs: number) => setTimeout(callback, delayMs))
  const clearTimer = options.clearTimer ?? ((handle: unknown) => { clearTimeout(handle as ReturnType<typeof setTimeout>) })
  const isLeader = options.isLeader ?? (() => true)

  const deadlines = new Map<string, AutoDeadline>()
  let timerHandle: unknown = null

  function clearScheduled(): void {
    if (timerHandle === null)
      return
    const handle = timerHandle
    timerHandle = null
    clearTimer(handle)
  }

  /** Re-arms the single timer for the nearest pending deadline; none when empty. */
  function schedule(): void {
    clearScheduled()
    let nearest: number | null = null
    for (const deadline of deadlines.values()) {
      if (nearest === null || deadline.dueAt < nearest)
        nearest = deadline.dueAt
    }
    if (nearest === null)
      return
    // A deadline that already passed still needs a wake, hence the clamp: the
    // compensating checks above must not have to wait for a negative delay.
    const delay = Math.max(0, nearest - now())
    timerHandle = setTimer(() => {
      timerHandle = null
      wake()
    }, delay)
  }

  function wake(): void {
    // A non-leader tab never executes rules; it keeps collecting deadlines and
    // fires them once it takes leadership, because those deadlines are still
    // in the past when the next wake arrives.
    if (!isLeader())
      return
    const at = now()
    const fired: AutoDeadline[] = []
    for (const deadline of deadlines.values()) {
      if (deadline.dueAt <= at)
        fired.push(deadline)
    }
    // Deterministic order for the caller's per-thread send pacing.
    fired.sort((a, b) => a.dueAt - b.dueAt || (a.threadId < b.threadId ? -1 : a.threadId > b.threadId ? 1 : 0))
    // Removed before the callbacks run, so a re-entrant wake() (an onDue
    // handler that triggers another check) can never fire the same deadline
    // twice.
    for (const deadline of fired)
      deadlines.delete(deadline.threadId)
    try {
      for (const deadline of fired)
        options.onDue({ threadId: deadline.threadId, dueAt: deadline.dueAt })
    }
    finally {
      // A throwing handler must not strand the remaining deadlines or the timer.
      schedule()
    }
  }

  return {
    noteIncoming(input) {
      if (!input.threadId)
        return
      const existing = deadlines.get(input.threadId)
      // The first unanswered message anchors the thread; later ones only extend
      // the arrival time. Whether that resets the countdown is the caller's
      // `nextDueAt` decision.
      const firstIncomingAt = existing ? existing.firstIncomingAt : input.at
      const dueAt = options.nextDueAt({
        timing: input.timing,
        firstIncomingAt,
        lastIncomingAt: input.at,
      })
      deadlines.set(input.threadId, { threadId: input.threadId, firstIncomingAt, lastIncomingAt: input.at, dueAt })
      schedule()
    },
    wake,
    pendingDueAt(threadId) {
      const deadline = deadlines.get(threadId)
      return deadline ? deadline.dueAt : null
    },
    pending() {
      return [...deadlines.values()]
        .map(deadline => ({ ...deadline }))
        .sort((a, b) => a.dueAt - b.dueAt || (a.threadId < b.threadId ? -1 : a.threadId > b.threadId ? 1 : 0))
    },
    stop() {
      clearScheduled()
      deadlines.clear()
    },
  }
}
