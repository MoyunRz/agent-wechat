// AI support phase two — the W1 runtime glue for automatic takeover.
//
// This module owns exactly one live instance per active account:
//   - the leader election (`support-leader`), so several tabs of the same
//     account run the rules in only one of them (PRD 6.9, contract Q4.2),
//   - the reply-deadline executor (`support-executor`), whose only predicate is
//     "now >= dueAt" (contract ruling 2), and
//   - the wake sources that drive that predicate.
//
// The schedule decision itself lives elsewhere and is only read here: the
// deadline comes from `nextAutoReplyDueAt` (silent modes reset and are capped,
// the fixed 30 s mode anchors on the first unanswered message), and whether a
// thread may reply at all comes from `effectiveAutoReplyEnabled`.
//
// W1 deliberately does nothing when a deadline expires. `onDue` is an empty
// hook: generation, output checks, sending and their records are W2, so this
// file never sends and never invents a record beyond the ruling-1 pause-skip.
//
// Storage: none of its own. Rules are read from `wx-support-rules-{accountId}`
// and the only write is the audit record through `appendPauseSkip`, which
// applies the ruling-1 gate itself.

import { isDesktop } from './platform/env'
import { getSupportSnapshot } from './support'
import { createAutoExecutor } from './support-executor'
import { createSupportLeader } from './support-leader'
import type { LeaderChannel } from './support-leader'
import { appendPauseSkip } from './support-records'
import { nextAutoReplyDueAt } from './support-risk'
import {
  effectiveAutoReplyEnabled,
  getSupportRulesSnapshot,
  hasEnabledAutoSwitch,
  subscribeSupportRules,
} from './support-rules'

type AutoInstance = {
  accountId: string
  leader: ReturnType<typeof createSupportLeader>
  executor: ReturnType<typeof createAutoExecutor>
  unsubscribeRules: () => void
  removeWakeListeners: () => void
}

/** The single live instance; null once stopped or before the first start. */
let instance: AutoInstance | null = null

/**
 * Wraps a real `BroadcastChannel` in the injected `LeaderChannel` shape. The DOM
 * handler takes a full `MessageEvent`, which is not assignable to the narrow
 * `{ data }` the leader module expects, so the frame is forwarded by hand.
 */
function openLeaderChannel(name: string): LeaderChannel | null {
  if (typeof BroadcastChannel === 'undefined')
    return null
  try {
    const channel = new BroadcastChannel(name)
    const view: LeaderChannel = {
      postMessage: message => channel.postMessage(message),
      close: () => channel.close(),
      onmessage: null,
    }
    // Read the handler at call time: `start()` assigns it after this returns and
    // `stop()` clears it before closing.
    channel.onmessage = event => view.onmessage?.({ data: event.data })
    return view
  }
  catch {
    // Heartbeats are informational only — the Web Lock decides leadership, so an
    // unavailable channel must not stop the election.
    return null
  }
}

/**
 * Installs the page-lifecycle wake sources and returns their remover.
 *
 * A due check may run late but must never be missed, so every wake source calls
 * the same `wakeSupportAuto`. These listeners plus the SSE activity hook (which
 * also sees the daemon's 15 s keep-alive frames) and the executor's own fallback
 * timer are the four wake sources of contract ruling 2. A frozen or closed page
 * still misses them all, which is the documented P0 limit (PRD 6.9).
 */
function installWakeListeners(): () => void {
  if (typeof document === 'undefined' || typeof window === 'undefined')
    return () => {}
  const wake = () => {
    wakeSupportAuto()
  }
  const sources: Array<{ target: EventTarget, type: string }> = [
    // Returning to a visible tab, and the mobile page-resume signal.
    { target: document, type: 'visibilitychange' },
    { target: document, type: 'resume' },
    // Refocusing a window that stayed visible the whole time.
    { target: window, type: 'focus' },
  ]
  for (const source of sources)
    source.target.addEventListener(source.type, wake)
  return () => {
    for (const source of sources)
      source.target.removeEventListener(source.type, wake)
  }
}

/**
 * Starts the automation for one account, or does nothing when it already runs
 * for that account. Switching accounts stops the previous instance first, so
 * rules, records and leadership of two accounts never overlap (PRD scenario 13).
 */
export function ensureSupportAuto(accountId: string): void {
  if (!accountId)
    return
  if (instance?.accountId === accountId)
    return

  stopSupportAuto()

  const leader = createSupportLeader({
    accountId,
    // The Tauri shell declares a single window, so a desktop run needs no
    // election (contract §5 item 17).
    desktop: isDesktop(),
    locks: typeof navigator !== 'undefined' ? navigator.locks ?? null : null,
    createChannel: openLeaderChannel,
    onLeaderChange: (next) => {
      // Only a gained leadership needs a pass: a follower never fires a
      // deadline, and the deadlines stay pending until this tab leads.
      if (next)
        wakeSupportAuto()
    },
  })

  const executor = createAutoExecutor({
    nextDueAt: ({ timing, firstIncomingAt, lastIncomingAt }) =>
      nextAutoReplyDueAt({ timing, firstIncomingAt, lastIncomingAt }),
    onDue: () => {
      // W1 skeleton: an expired deadline is a reply to generate and send, which
      // is W2's job. Nothing is sent and no record is invented here.
    },
    isLeader: () => leader.isLeader(),
  })

  const unsubscribeRules = subscribeSupportRules(accountId, () => {
    const snapshot = getSupportRulesSnapshot(accountId)
    if (snapshot.masterEnabled) {
      wakeSupportAuto()
      return
    }
    // One-click pause: drop the queued deadlines instead of leaving them to fire on the
    // next wake (PRD 6.7, scenario 12). Messages that arrive while paused are
    // audited by `noteSupportAutoIncoming`, not answered.
    executor.stop()
  })

  // Assign the instance before `start()`: granting leadership must be able to
  // reach a fully wired executor.
  instance = {
    accountId,
    leader,
    executor,
    unsubscribeRules,
    removeWakeListeners: installWakeListeners(),
  }
  leader.start()
}

/** Tears the instance down. Safe to call when nothing was ever started. */
export function stopSupportAuto(): void {
  const active = instance
  // Clear the reference first, so any callback fired by the teardown below
  // cannot reach a half-stopped instance.
  instance = null
  if (!active)
    return
  active.removeWakeListeners()
  active.unsubscribeRules()
  active.executor.stop()
  active.leader.stop()
}

/** Runs the due check for the live instance; a no-op once stopped. */
export function wakeSupportAuto(): void {
  instance?.executor.wake()
}

/**
 * Whether this tab is the elected executor, for callers that must stay read-only
 * without one (false before `ensureSupportAuto` and after `stopSupportAuto`).
 */
export function supportAutoLeader(): boolean {
  return instance?.leader.isLeader() === true
}

/**
 * Handles one incoming customer message for the automation.
 *
 * The caller filters freshness, direction and the message kind; this applies the
 * takeover gates: the conversation must be a marked support thread, a paused
 * account only writes the ruling-1 audit record, and a live account schedules a
 * reply only when `effectiveAutoReplyEnabled` says so for that thread.
 */
export function noteSupportAutoIncoming(input: {
  accountId: string
  threadId: string
  threadName: string
  messageId: string
  at?: number
}): void {
  const { accountId, threadId, messageId } = input
  if (!accountId || !threadId)
    return
  if (!instance || instance.accountId !== accountId)
    ensureSupportAuto(accountId)
  const active = instance
  if (!active || active.accountId !== accountId)
    return

  // Direct support conversations only (PRD 6.2). Group threads wait for W4,
  // which adds the @-mention scope check on top of this path.
  const thread = getSupportSnapshot(accountId).threads[threadId]
  if (!thread || thread.marked !== true)
    return

  const at = typeof input.at === 'number' && Number.isFinite(input.at) ? input.at : Date.now()
  // One read of the document: the master switch, the gate flags and the A2
  // timing below all come from the same snapshot.
  const doc = getSupportRulesSnapshot(accountId)

  if (!doc.masterEnabled) {
    // Ruling 1: only an account that has ever enabled and saved an automatic
    // sub-switch leaves a pause-skip trail; the untouched default stays silent.
    appendPauseSkip({
      accountId,
      at,
      type: 'auto_reply',
      threadId,
      threadName: input.threadName || threadId,
      messageId,
      gate: {
        masterEnabled: false,
        everEnabled: doc.everEnabled,
        savedAutoSwitchEnabled: hasEnabledAutoSwitch(doc.rules),
      },
    })
    return
  }

  // Master on, but this thread may be forced off (or the account default off):
  // then nothing is scheduled and the phase-one queue behaviour stands.
  if (effectiveAutoReplyEnabled(doc, threadId))
    active.executor.noteIncoming({ threadId, at, timing: doc.rules.A2 })
}
