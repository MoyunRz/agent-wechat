/**
 * Boot integration for the W4 group module. The group seam has to be installed by
 * the app entry point, not as a side effect of opening the lazily loaded rules
 * drawer, and the installed seam must drive a real incoming group message through
 * the engine into the gate.
 */

import { readFileSync } from 'node:fs'
import { dirname, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { AccountSummary, Message, Thread, WechatEvent } from './types'

const apiMock = vi.hoisted(() => ({ listMessages: vi.fn() }))
vi.mock('./api', async importOriginal => {
  const actual = await importOriginal<typeof import('./api')>()
  return {
    ...actual,
    wechatApi: { ...actual.wechatApi, listMessages: apiMock.listMessages },
  }
})

/**
 * The direct auto-reply pipeline is a different feature; this test only drives the
 * group seam, so none of its lifecycle or scheduling may start here.
 */
vi.mock('./support-auto', () => ({
  ensureSupportAuto: vi.fn(),
  noteSupportAutoIncoming: vi.fn(),
  noteSupportHumanSend: vi.fn(),
  stopSupportAuto: vi.fn(),
  wakeSupportAuto: vi.fn(),
}))

/**
 * Calls to the paused-arrival record, captured before the real implementation runs.
 * The group module owns no record storage, so the spy only observes the arguments.
 */
const pauseRecords = vi.hoisted(() => ({ appendPauseSkip: [] as Record<string, unknown>[] }))
vi.mock('./support-records', async importOriginal => {
  const actual = await importOriginal<typeof import('./support-records')>()
  return {
    ...actual,
    appendPauseSkip: (input: Parameters<typeof actual.appendPauseSkip>[0]) => {
      pauseRecords.appendPauseSkip.push(input as unknown as Record<string, unknown>)
      return actual.appendPauseSkip(input)
    },
  }
})

const ACCOUNT = 'account-1'
const ROOM = 'support-room@chatroom'
const here = dirname(fileURLToPath(import.meta.url))

function account(patch: Partial<AccountSummary> = {}): AccountSummary {
  return {
    id: ACCOUNT,
    alias: null,
    authenticated: true,
    connection: 'connected',
    ownUsername: 'wxid_self',
    ...patch,
  }
}

function thread(patch: Partial<Thread> = {}): Thread {
  return {
    id: ROOM,
    accountId: ACCOUNT,
    peerId: ROOM,
    kind: 'group',
    displayName: 'Room One',
    unreadCount: 0,
    readStateVersion: '',
    lastMessage: null,
    avatarMembers: [],
    ...patch,
  }
}

/** One incoming text message that mentions this account in the support group. */
function message(patch: Partial<Message> = {}): Message {
  return {
    id: 'msg-1',
    accountId: ACCOUNT,
    threadId: ROOM,
    serverId: 'server-1',
    senderId: 'wxid_visitor',
    type: 1,
    direction: 'incoming',
    body: 'How do I request a refund?',
    createdAt: new Date().toISOString(),
    version: 'v1',
    mentions: { state: 'known', userIds: [], self: true, all: false },
    ...patch,
  }
}

function event(kind: string, data: Record<string, unknown> = {}, createdAt = new Date().toISOString(), cursor = 'cursor-1'): WechatEvent {
  return { cursor, kind, data, createdAt }
}

/** A C2 row that follows C1 and requires a direct mention. */
function groupRow() {
  return { id: ROOM, name: 'Room One', selected: true, mode: 'follow' as const, prompt: '', range: 'mentions_self' as const }
}

/** Let the seam's authoritative message read finish before asserting. */
async function flush(): Promise<void> {
  for (let index = 0; index < 12; index += 1)
    await Promise.resolve()
}

/**
 * Fresh module graph per case: the boot import has to run before the engine, state,
 * caches and rules are imported, exactly as `main.tsx` loads the app.
 */
async function boot() {
  vi.resetModules()
  const groupAuto = await import('./support-group-auto')
  const engine = await import('./store/engine')
  const state = await import('./store/state')
  const caches = await import('./store/caches')
  const rules = await import('./support-rules')
  groupAuto.__groupAutoPendingForTests.length = 0
  return { groupAuto, engine, state, caches, rules }
}

beforeEach(() => {
  vi.useFakeTimers()
  window.localStorage.clear()
  apiMock.listMessages.mockReset()
  pauseRecords.appendPauseSkip.splice(0)
})

afterEach(() => {
  vi.useRealTimers()
})

describe('boot registration in the app entry', () => {
  it('imports the group auto module from main.tsx at boot', () => {
    const source = readFileSync(resolve(here, 'main.tsx'), 'utf8')
    const lines = source.split('\n').map(line => line.trim())
    expect(lines).toContain("import './support-group-auto'")
  })

  it('keeps the rules drawer lazily loaded', () => {
    const source = readFileSync(resolve(here, 'components/SupportWorkbench.tsx'), 'utf8')
    expect(source).toContain("lazy(() => import('./SupportRulesDrawer'))")
  })
})

describe('the boot-installed seam drives a real group arrival', () => {
  it('records a paused group reply while the master switch is off', async () => {
    const { engine, state, caches, rules } = await boot()
    rules.saveSupportRules(ACCOUNT, rules.defaultSupportRulesDocument())
    apiMock.listMessages.mockResolvedValue({ items: [message()] })
    state.setSession({ account: account(), selfName: 'self' })
    state.setThreads({ items: [thread()], activeThreadId: 'other-thread' })
    caches.threadMessagesCache.set(ROOM, { items: [message()], cursor: null })

    engine.handleStreamEvent(event('message.committed', { threadId: ROOM, direction: 'incoming', messageId: 'msg-1' }))
    await flush()

    expect(pauseRecords.appendPauseSkip).toEqual(expect.arrayContaining([
      expect.objectContaining({ type: 'group_reply', threadId: ROOM, messageId: 'msg-1' }),
    ]))
  })

  it('queues an answerable group arrival from the boot-installed seam', async () => {
    const { groupAuto, engine, state, caches, rules } = await boot()
    rules.saveSupportRules(ACCOUNT, {
      ...rules.defaultSupportRulesDocument(),
      masterEnabled: true,
      everEnabled: true,
      rules: { ...rules.defaultSupportRules(), C1: true, C2: [groupRow()], C3: 'mentions_self' },
    })
    apiMock.listMessages.mockResolvedValue({ items: [message()] })
    state.setSession({ account: account(), selfName: 'self' })
    state.setThreads({ items: [thread()], activeThreadId: 'other-thread' })
    caches.threadMessagesCache.set(ROOM, { items: [message()], cursor: null })

    engine.handleStreamEvent(event('message.committed', { threadId: ROOM, direction: 'incoming', messageId: 'msg-1' }))
    await flush()

    expect(groupAuto.__groupAutoPendingForTests).toHaveLength(1)
    expect(groupAuto.__groupAutoPendingForTests[0]).toMatchObject({
      accountId: ACCOUNT,
      groupId: ROOM,
      messageId: 'msg-1',
    })
  })
})
