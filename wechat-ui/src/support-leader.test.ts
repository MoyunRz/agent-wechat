import { describe, expect, it } from 'vitest'
import { createSupportLeader, SUPPORT_LEADER_CHANNEL_NAME, SUPPORT_LEADER_LOCK_PREFIX } from './support-leader'
import type { LeaderChannel, LeaderLockManager } from './support-leader'

type FakeLocks = LeaderLockManager & {
  /** Lock names currently held by a running callback, in acquisition order. */
  held: string[]
  /** Requests waiting for the holder to finish. */
  queued: number
}

/** Web Locks stand-in: exclusive, FIFO, released when the callback resolves. */
function createFakeLocks(): FakeLocks {
  const held: string[] = []
  const waiting: (() => void)[] = []
  let busy = false
  return {
    held,
    get queued() { return waiting.length },
    request: (name, _options, callback) => new Promise<void>((resolve, reject) => {
      const run = () => {
        busy = true
        held.push(name)
        void Promise.resolve(callback({ name })).then(
          () => {
            busy = false
            held.pop()
            waiting.shift()?.()
            resolve()
          },
          (error) => {
            busy = false
            held.pop()
            waiting.shift()?.()
            reject(error)
          },
        )
      }
      if (busy)
        waiting.push(run)
      else
        run()
    }),
  }
}

function createFakeChannel() {
  const posted: unknown[] = []
  let closed = 0
  const channel: LeaderChannel = {
    postMessage: message => { posted.push(message) },
    close: () => { closed += 1 },
    onmessage: null,
  }
  return { channel, posted, closeCount: () => closed }
}

function createFakeIntervals() {
  const records: { id: number, callback: () => void, delay: number, cleared: boolean }[] = []
  return {
    setInterval: (callback: () => void, delayMs: number) => {
      records.push({ id: records.length + 1, callback, delay: delayMs, cleared: false })
      return records.length
    },
    clearInterval: (handle: unknown) => {
      const record = records.find(item => item.id === handle)
      if (record)
        record.cleared = true
    },
    live: () => records.filter(record => !record.cleared),
    fire: (index = records.length - 1) => { records[index]?.callback() },
  }
}

/** Lets the queued lock callbacks and their promise chains settle. */
async function settle(): Promise<void> {
  for (let round = 0; round < 20; round += 1)
    await Promise.resolve()
}

function createTab(input: {
  locks: LeaderLockManager | null
  desktop?: boolean
  heartbeatMs?: number
  now?: () => number
  channel?: ReturnType<typeof createFakeChannel>
}) {
  const notifications: boolean[] = []
  const intervals = createFakeIntervals()
  const channel = input.channel ?? createFakeChannel()
  let channelCreations = 0
  const leader = createSupportLeader({
    accountId: 'acct-1',
    desktop: input.desktop ?? false,
    locks: input.locks,
    createChannel: () => { channelCreations += 1; return channel.channel },
    onLeaderChange: value => { notifications.push(value) },
    heartbeatMs: input.heartbeatMs,
    now: input.now,
    setInterval: intervals.setInterval,
    clearInterval: intervals.clearInterval,
  })
  return { leader, notifications, intervals, channel, channelCreations: () => channelCreations }
}

describe('createSupportLeader', () => {
  it('grants the first tab and keeps the second queued until the first stops', async () => {
    const locks = createFakeLocks()
    const first = createTab({ locks })
    first.leader.start()
    await settle()
    expect(first.leader.isLeader()).toBe(true)
    expect(first.notifications).toEqual([true])
    expect(locks.held).toEqual([`${SUPPORT_LEADER_LOCK_PREFIX}acct-1`])
    expect(locks.queued).toBe(0)

    const second = createTab({ locks })
    second.leader.start()
    await settle()
    expect(second.leader.isLeader()).toBe(false)
    // Already a follower before start, so no announcement is needed.
    expect(second.notifications).toEqual([])
    expect(locks.queued).toBe(1)
    expect(second.channel.posted).toEqual([])

    first.leader.stop()
    await settle()
    expect(first.notifications).toEqual([true, false])
    expect(first.leader.isLeader()).toBe(false)
    expect(second.leader.isLeader()).toBe(true)
    expect(second.notifications).toEqual([true])
    expect(locks.queued).toBe(0)
    expect(locks.held).toEqual([`${SUPPORT_LEADER_LOCK_PREFIX}acct-1`])

    second.leader.stop()
    await settle()
    expect(locks.held).toEqual([])
  })

  it('is leader at once on desktop without a lock or a channel', async () => {
    let lockRequests = 0
    let channelCreations = 0
    const notifications: boolean[] = []
    const leader = createSupportLeader({
      accountId: 'acct-1',
      desktop: true,
      locks: { request: () => { lockRequests += 1; return Promise.resolve() } },
      createChannel: () => { channelCreations += 1; return null },
      onLeaderChange: value => { notifications.push(value) },
    })
    expect(leader.isLeader()).toBe(false)
    leader.start()
    await settle()
    expect(leader.isLeader()).toBe(true)
    expect(notifications).toEqual([true])
    expect(lockRequests).toBe(0)
    expect(channelCreations).toBe(0)
    leader.stop()
    await settle()
    expect(notifications).toEqual([true, false])
    expect(leader.isLeader()).toBe(false)
  })

  it('posts a heartbeat every interval and lets a follower record the newest one', async () => {
    let clock = 1_000
    const locks = createFakeLocks()
    const leaderTab = createTab({ locks, now: () => clock })
    leaderTab.leader.start()
    await settle()

    // Default cadence, one live interval, nothing posted until a tick.
    expect(leaderTab.intervals.live().map(record => record.delay)).toEqual([5_000])
    expect(leaderTab.channel.posted).toEqual([])

    leaderTab.intervals.fire()
    clock = 6_000
    leaderTab.intervals.fire()
    expect(leaderTab.channel.posted).toEqual([
      { type: 'heartbeat', accountId: 'acct-1', at: 1_000 },
      { type: 'heartbeat', accountId: 'acct-1', at: 6_000 },
    ])
    // A BroadcastChannel never echoes to the posting tab, so the leader has no
    // heartbeat of its own to record.
    expect(leaderTab.leader.lastHeartbeatAt()).toBeNull()

    const follower = createTab({ locks })
    follower.leader.start()
    await settle()
    expect(follower.channel.channel.onmessage).toBeTypeOf('function')
    expect(follower.leader.lastHeartbeatAt()).toBeNull()

    const receive = (data: unknown) => { follower.channel.channel.onmessage?.({ data }) }
    receive({ type: 'heartbeat', accountId: 'other-account', at: 9_000 })
    expect(follower.leader.lastHeartbeatAt()).toBeNull()
    receive('heartbeat')
    receive(null)
    receive({ type: 'heartbeat', accountId: 'acct-1', at: Number.NaN })
    expect(follower.leader.lastHeartbeatAt()).toBeNull()

    receive({ type: 'heartbeat', accountId: 'acct-1', at: 7_000 })
    expect(follower.leader.lastHeartbeatAt()).toBe(7_000)
    // An older frame never moves the observed liveness backwards.
    receive({ type: 'heartbeat', accountId: 'acct-1', at: 6_500 })
    expect(follower.leader.lastHeartbeatAt()).toBe(7_000)
    receive({ type: 'heartbeat', accountId: 'acct-1', at: 8_000 })
    expect(follower.leader.lastHeartbeatAt()).toBe(8_000)
    // A follower never posts.
    expect(follower.channel.posted).toEqual([])
    expect(follower.intervals.live()).toEqual([])
  })

  it('honours a custom heartbeat cadence', async () => {
    const locks = createFakeLocks()
    const tab = createTab({ locks, heartbeatMs: 1_200 })
    tab.leader.start()
    await settle()
    expect(tab.intervals.live().map(record => record.delay)).toEqual([1_200])
    tab.leader.stop()
    expect(tab.intervals.live()).toEqual([])
  })

  it('releases the lock, closes the channel and clears the interval on stop', async () => {
    const locks = createFakeLocks()
    const tab = createTab({ locks })
    tab.leader.start()
    await settle()
    expect(tab.channel.channel.onmessage).toBeTypeOf('function')

    tab.leader.stop()
    await settle()
    expect(tab.notifications).toEqual([true, false])
    expect(tab.leader.isLeader()).toBe(false)
    expect(tab.intervals.live()).toEqual([])
    expect(tab.channel.closeCount()).toBe(1)
    expect(tab.channel.channel.onmessage).toBeNull()
    expect(locks.held).toEqual([])
  })

  it('is idempotent on start, tolerates stop before start and never repeats a notification', async () => {
    const locks = createFakeLocks()
    const idle = createTab({ locks })
    idle.leader.stop()
    await settle()
    expect(idle.notifications).toEqual([])
    expect(idle.channelCreations()).toBe(0)
    expect(locks.held).toEqual([])

    const tab = createTab({ locks })
    tab.leader.start()
    tab.leader.start()
    await settle()
    expect(locks.held).toEqual([`${SUPPORT_LEADER_LOCK_PREFIX}acct-1`])
    expect(tab.channelCreations()).toBe(1)
    expect(tab.notifications).toEqual([true])

    tab.leader.stop()
    tab.leader.stop()
    await settle()
    expect(tab.notifications).toEqual([true, false])
    expect(tab.channel.closeCount()).toBe(1)

    // Restarting contends again and becomes leader once the lock is free.
    tab.leader.start()
    await settle()
    expect(tab.notifications).toEqual([true, false, true])
    tab.leader.stop()
    await settle()
    expect(tab.notifications).toEqual([true, false, true, false])
  })

  it('becomes leader without Web Locks, on the documented single-tab assumption', async () => {
    const tab = createTab({ locks: null })
    tab.leader.start()
    await settle()
    expect(tab.leader.isLeader()).toBe(true)
    expect(tab.notifications).toEqual([true])
    tab.leader.stop()
    expect(tab.notifications).toEqual([true, false])
  })

  it('ignores a queued grant that arrives after stop', async () => {
    const locks = createFakeLocks()
    const holder = createTab({ locks })
    holder.leader.start()
    await settle()

    const waiter = createTab({ locks })
    waiter.leader.start()
    await settle()
    expect(locks.queued).toBe(1)

    waiter.leader.stop()
    await settle()
    holder.leader.stop()
    await settle()

    expect(waiter.leader.isLeader()).toBe(false)
    expect(waiter.notifications).toEqual([])
    expect(locks.held).toEqual([])
    expect(locks.queued).toBe(0)
  })

  it('does not let a stale queued attempt take the lock after a restart', async () => {
    const locks = createFakeLocks()
    const holder = createTab({ locks })
    holder.leader.start()
    await settle()

    const waiter = createTab({ locks })
    waiter.leader.start()
    await settle()
    // Stopped and restarted while the first request was still queued, so two
    // requests from this tab are waiting and only the newer one may hold.
    waiter.leader.stop()
    waiter.leader.start()
    await settle()
    expect(locks.queued).toBe(2)

    holder.leader.stop()
    await settle()
    expect(waiter.leader.isLeader()).toBe(true)
    expect(waiter.notifications).toEqual([true])
    expect(locks.held).toEqual([`${SUPPORT_LEADER_LOCK_PREFIX}acct-1`])
    // The stale attempt released at once instead of holding the lock for a
    // request the tab had already abandoned.
    expect(locks.queued).toBe(0)

    waiter.leader.stop()
    await settle()
    expect(locks.held).toEqual([])
    expect(locks.queued).toBe(0)
    expect(waiter.notifications).toEqual([true, false])
  })

  it('names the lock after the account and shares one channel name', async () => {
    const locks = createFakeLocks()
    const tab = createTab({ locks })
    tab.leader.start()
    await settle()
    expect(locks.held).toEqual([`${SUPPORT_LEADER_LOCK_PREFIX}acct-1`])
    expect(SUPPORT_LEADER_CHANNEL_NAME).toBe('wx-support-leader')
    tab.leader.stop()
  })
})
