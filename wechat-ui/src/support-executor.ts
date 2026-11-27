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

type DeadlineNode = AutoDeadline & {
  previous: DeadlineNode | null
  next: DeadlineNode | null
}

export type AutoExecutor = {
  /** Records one incoming message: anchors the thread, recomputes its deadline, reschedules. */
  noteIncoming(input: { threadId: string, at: number, timing: AutoTiming, firstIncomingAt?: number }): void
  /** Fires every deadline that is due as of now. Safe to call from any wake source. */
  wake(): void
  /** Pending deadline for a thread, or null when nothing is pending. */
  pendingDueAt(threadId: string): number | null
  /** Snapshot of the pending deadlines, nearest due first. */
  pending(): AutoDeadline[]
  /**
   * Cancel one thread's pending reply. Returns whether a deadline was removed.
   * Idempotent: a second call for the same thread answers `false` and does
   * nothing, and so does a call for a thread that never had one. The schedule is
   * re-armed in the same call, so the nearest remaining deadline keeps its timer
   * instead of idling until the next wake source.
   */
  cancel(threadId: string): boolean
  /**
   * Re-arm a thread at an explicit time instead of the computed one. Used when a
   * send was held back by pacing: the thread keeps its original message anchors
   * and is due again when the pace clears, without going through `nextDueAt`.
   */
  defer(input: {
    threadId: string
    dueAt: number
    /** Original anchor needed when deferring a deadline already fired by `wake`. */
    firstIncomingAt?: number
    lastIncomingAt?: number
  }): void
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

  const deadlines = new Map<string, DeadlineNode>()
  let firstDeadline: DeadlineNode | null = null
  let lastDeadline: DeadlineNode | null = null
  let timerHandle: unknown = null

  function clearScheduled(): void {
    if (timerHandle === null)
      return
    const handle = timerHandle
    timerHandle = null
    clearTimer(handle)
  }

  function compareDeadlines(left: AutoDeadline, right: AutoDeadline): number {
    return left.dueAt - right.dueAt
      || (left.threadId < right.threadId ? -1 : left.threadId > right.threadId ? 1 : 0)
  }

  /** Unlink by node handle so cancel never scans the pending set. */
  function unlink(deadline: DeadlineNode): void {
    if (deadline.previous)
      deadline.previous.next = deadline.next
    else
      firstDeadline = deadline.next
    if (deadline.next)
      deadline.next.previous = deadline.previous
    else
      lastDeadline = deadline.previous
    deadline.previous = null
    deadline.next = null
    deadlines.delete(deadline.threadId)
  }

  /** Insert in due order; scheduling and cancelling can read the head directly. */
  function insert(input: AutoDeadline): DeadlineNode {
    const deadline: DeadlineNode = { ...input, previous: null, next: null }
    if (lastDeadline && compareDeadlines(lastDeadline, deadline) <= 0) {
      deadline.previous = lastDeadline
      lastDeadline.next = deadline
      lastDeadline = deadline
    }
    else {
      let previous: DeadlineNode | null = null
      let next = firstDeadline
      while (next && compareDeadlines(next, deadline) <= 0) {
        previous = next
        next = next.next
      }
      deadline.previous = previous
      deadline.next = next
      if (previous)
        previous.next = deadline
      else
        firstDeadline = deadline
      if (next)
        next.previous = deadline
      else
        lastDeadline = deadline
    }
    deadlines.set(deadline.threadId, deadline)
    return deadline
  }

  /** Re-arms the single timer for the nearest pending deadline; none when empty. */
  function schedule(): void {
    clearScheduled()
    const nearest = firstDeadline?.dueAt ?? null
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
    while (firstDeadline && firstDeadline.dueAt <= at) {
      const deadline = firstDeadline
      fired.push({
        threadId: deadline.threadId,
        firstIncomingAt: deadline.firstIncomingAt,
        lastIncomingAt: deadline.lastIncomingAt,
        dueAt: deadline.dueAt,
      })
      unlink(deadline)
    }
    // The ordered list makes callbacks deterministic and removes each due item
    // before callbacks run, preventing a re-entrant wake from firing it twice.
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
      const firstIncomingAt = existing ? existing.firstIncomingAt : (input.firstIncomingAt ?? input.at)
      const dueAt = options.nextDueAt({
        timing: input.timing,
        firstIncomingAt,
        lastIncomingAt: input.at,
      })
      if (existing)
        unlink(existing)
      insert({ threadId: input.threadId, firstIncomingAt, lastIncomingAt: input.at, dueAt })
      schedule()
    },
    wake,
    pendingDueAt(threadId) {
      const deadline = deadlines.get(threadId)
      return deadline ? deadline.dueAt : null
    },
    cancel(threadId) {
      // The node is found by thread id and unlinked directly; schedule reads the
      // new head, so cancellation and nearest-deadline rearming are O(1).
      const deadline = deadlines.get(threadId)
      if (!deadline)
        return false
      unlink(deadline)
      schedule()
      return true
    },
    defer(input) {
      if (!input.threadId)
        return
      const deadline = deadlines.get(input.threadId)
      if (deadline) {
        unlink(deadline)
        insert({ ...deadline, dueAt: input.dueAt })
        schedule()
        return
      }
      if (!Number.isFinite(input.firstIncomingAt) || !Number.isFinite(input.lastIncomingAt))
        return
      insert({
        threadId: input.threadId,
        firstIncomingAt: input.firstIncomingAt as number,
        lastIncomingAt: input.lastIncomingAt as number,
        dueAt: input.dueAt,
      })
      schedule()
    },
    pending() {
      const output: AutoDeadline[] = []
      for (let deadline = firstDeadline; deadline; deadline = deadline.next) {
        output.push({
          threadId: deadline.threadId,
          firstIncomingAt: deadline.firstIncomingAt,
          lastIncomingAt: deadline.lastIncomingAt,
          dueAt: deadline.dueAt,
        })
      }
      return output
    },
    stop() {
      clearScheduled()
      deadlines.clear()
      firstDeadline = null
      lastDeadline = null
    },
  }
}
