// Single-executor leadership for the automatic rules (W1).
//
// Why this exists: support state lives in one localStorage document per account
// (`wx-support-${accountId}`) and every write is a read-merge-write of that
// whole document. Two tabs running the rules at the same time would both reply
// and would race on that document, so exactly one tab executes and the others
// render read-only. The repository has no cross-tab coordination primitive at
// all today, hence this module (contract Q4.2).
//
// Mechanism: an exclusive Web Lock is the election (the browser releases it
// automatically when the holding tab closes or crashes, which a localStorage
// lease cannot do), and a BroadcastChannel heartbeat lets the waiting tabs
// report how long the leader has been silent.
//
// Desktop skips the election entirely: the Tauri shell declares a single
// `main` window (`packages/desktop/src-tauri/tauri.conf.json`, `app.windows`)
// and `tauri_plugin_single_instance::init` only re-shows and re-focuses that
// window when a second process starts (`src-tauri/src/main.rs`), so no second
// window or tab can ever run this UI. A second process would also have to share
// the same daemon and profile, which the one-writer rule forbids.
//
// All lock/channel/timer access is injected, so tests run in jsdom without real
// Web Locks and the caller can degrade when an API is missing.

export const SUPPORT_LEADER_LOCK_PREFIX = 'wx-support-leader-'
export const SUPPORT_LEADER_CHANNEL_NAME = 'wx-support-leader'

export type LeaderLockManager = {
  request(name: string, options: { mode: 'exclusive' }, callback: (lock: unknown) => Promise<void>): Promise<void>
}

export type LeaderChannel = {
  postMessage(message: unknown): void
  close(): void
  onmessage: ((event: { data: unknown }) => void) | null
}

export type SupportLeaderOptions = {
  /** Account the lock and the heartbeats are scoped to. */
  accountId: string
  /** True in the Tauri shell: one window, so no election is needed. */
  desktop: boolean
  /** `navigator.locks` when present, otherwise null/undefined. */
  locks?: LeaderLockManager | null
  /** Opens the heartbeat channel, or returns null when BroadcastChannel is unavailable. */
  createChannel?: (name: string) => LeaderChannel | null
  /** Called only when the leadership value changes. */
  onLeaderChange: (leader: boolean) => void
  /** Heartbeat interval in milliseconds. Defaults to 5000. */
  heartbeatMs?: number
  now?: () => number
  /** Timer injection so tests never wait in real time. */
  setInterval?: (callback: () => void, delayMs: number) => unknown
  clearInterval?: (handle: unknown) => void
}

/** Heartbeat frame posted by the leader on the channel. */
type LeaderHeartbeat = {
  type: 'heartbeat'
  accountId: string
  at: number
}

function isHeartbeat(value: unknown, accountId: string): value is LeaderHeartbeat {
  if (!value || typeof value !== 'object')
    return false
  const record = value as Record<string, unknown>
  return record.type === 'heartbeat'
    && record.accountId === accountId
    && typeof record.at === 'number'
    && Number.isFinite(record.at)
}

/**
 * Creates the leader handle for one account. `start()` asks for the lock and
 * keeps it until `stop()`; `isLeader()` gates every rule execution.
 */
export function createSupportLeader(options: SupportLeaderOptions): {
  start: () => void
  stop: () => void
  isLeader: () => boolean
  lastHeartbeatAt: () => number | null
} {
  const now = options.now ?? (() => Date.now())
  const heartbeatMs = options.heartbeatMs ?? 5_000
  const scheduleHeartbeat = options.setInterval ?? ((callback: () => void, delayMs: number) => setInterval(callback, delayMs))
  const cancelHeartbeat = options.clearInterval ?? ((handle: unknown) => { clearInterval(handle as ReturnType<typeof setInterval>) })

  let running = false
  let leader = false
  /** Bumped by stop() so a lock request that was still queued cannot resurrect a stopped handle. */
  let generation = 0
  let channel: LeaderChannel | null = null
  let heartbeatHandle: unknown = null
  let releaseHold: (() => void) | null = null
  let lastHeartbeat: number | null = null

  function publish(value: boolean): void {
    // The handle starts as a follower, so an initial `false` needs no
    // announcement and the same value is never delivered twice in a row.
    if (leader === value)
      return
    leader = value
    options.onLeaderChange(value)
  }

  function stopHeartbeat(): void {
    if (heartbeatHandle === null)
      return
    const handle = heartbeatHandle
    heartbeatHandle = null
    cancelHeartbeat(handle)
  }

  function closeChannel(): void {
    if (!channel)
      return
    const closing = channel
    channel = null
    closing.onmessage = null
    closing.close()
  }

  function postHeartbeat(): void {
    channel?.postMessage({ type: 'heartbeat', accountId: options.accountId, at: now() } satisfies LeaderHeartbeat)
  }

  function handleChannelMessage(event: { data: unknown }): void {
    if (!isHeartbeat(event.data, options.accountId))
      return
    // A waiting tab only needs the newest proof of life, so an out-of-order or
    // replayed frame never moves the observed time backwards.
    if (lastHeartbeat === null || event.data.at >= lastHeartbeat)
      lastHeartbeat = event.data.at
  }

  function openChannel(): void {
    if (channel)
      return
    const created = options.createChannel?.(SUPPORT_LEADER_CHANNEL_NAME) ?? null
    if (!created)
      return
    created.onmessage = handleChannelMessage
    channel = created
  }

  function startWeb(): void {
    // Listen before contending: a tab that ends up second has to observe the
    // current leader's heartbeats while its lock request is queued.
    openChannel()

    const locks = options.locks
    if (!locks) {
      // No Web Locks (old browser or a non-secure context). Nothing in the
      // repository can coordinate across tabs without them, and a localStorage
      // lease would keep a crashed tab's lease blocking for a whole timeout, so
      // the fallback is the documented single-tab assumption: this tab executes.
      publish(true)
      return
    }

    const attempt = ++generation
    void locks
      .request(`${SUPPORT_LEADER_LOCK_PREFIX}${options.accountId}`, { mode: 'exclusive' }, async () => {
        // `stop()` may run while this request is still queued; a lock granted
        // after shutdown belongs to a stale attempt and must not resurrect it.
        // Releasing here returns the lock to the browser queue.
        if (!running || attempt !== generation)
          return
        publish(true)
        stopHeartbeat()
        heartbeatHandle = scheduleHeartbeat(postHeartbeat, heartbeatMs)
        // Hold the lock until stop() resolves this promise; the browser then
        // grants it to the next queued tab.
        await new Promise<void>((resolve) => { releaseHold = resolve })
        releaseHold = null
        stopHeartbeat()
        publish(false)
      })
      .catch(() => {
        // A rejected request leaves this tab without leadership; it stays
        // read-only and a later start() can retry.
        if (attempt === generation) {
          stopHeartbeat()
          publish(false)
        }
      })
  }

  return {
    start() {
      if (running)
        return
      running = true
      lastHeartbeat = null
      if (options.desktop) {
        // Single window: this tab is the only possible executor.
        publish(true)
        return
      }
      startWeb()
    },
    stop() {
      // stop() before start() is a no-op: nothing was announced, so nothing
      // may be retracted.
      if (!running)
        return
      running = false
      stopHeartbeat()
      closeChannel()
      publish(false)
      const resolve = releaseHold
      releaseHold = null
      resolve?.()
    },
    isLeader() {
      return leader
    },
    lastHeartbeatAt() {
      return lastHeartbeat
    },
  }
}
