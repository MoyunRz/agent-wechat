import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { wechatApi, WechatApiError } from '../api'
import { sendFailureMessage } from '../errors'
import { t } from '../i18n'
import {
  ensureSupportAuto,
  noteSupportAutoIncoming,
  noteSupportHumanSend,
  stopSupportAuto,
  wakeSupportAuto,
} from '../support-auto'
import { noteSendUpdate, recordOwnSendPending } from '../support-group-auto'
import { humanAtStorageKey } from '../support-human-at'
import type { AccountSummary, LocalMessage, Thread, WechatEvent } from '../types'
import {
  TOAST_RECENT_WINDOW_MS,
  counters,
  flags,
  registerMessageListHandle,
  resetCaches,
  threadMessagesCache,
  timers,
} from './caches'
import { getState, initialState, setMessages, setSession, setThreads, setUi, store } from './state'
import type { SupportFriendAutoSeam, SupportGroupAutoSeam, SupportGroupIncomingInput } from './engine'
import {
  ensureSupportFriendAuto,
  handleStreamEvent,
  noteSupportGroupIncoming,
  registerSupportFriendAuto,
  registerSupportGroupAuto,
  startEngine,
  startStream,
  stopStream,
  syncDocumentTitle,
} from './engine'

// The W1 automation glue is observed through mocks: the engine must wire it
// without running a real election, writing storage or opening a stream.
vi.mock('../support-auto')

/** Options of every `consumeEventStream` call, so the wake hook can be invoked. */
const streamCalls = vi.hoisted(() => ({ options: [] as Record<string, unknown>[] }))

vi.mock('../events', () => ({
  consumeEventStream: vi.fn((options: Record<string, unknown>) => {
    streamCalls.options.push(options)
    // Never resolves: the reconnect loop parks here instead of retrying.
    return new Promise<void>(() => {})
  }),
}))

function account(patch: Partial<AccountSummary> = {}): AccountSummary {
  return {
    id: 'account-1',
    alias: null,
    authenticated: true,
    connection: 'connected',
    ownUsername: 'wxid_self',
    ...patch,
  }
}

function thread(patch: Partial<Thread> = {}): Thread {
  return {
    id: 'thread-1',
    accountId: 'account-1',
    peerId: 'peer-1',
    kind: 'direct',
    displayName: 'Peer One',
    unreadCount: 0,
    readStateVersion: '',
    lastMessage: null,
    avatarMembers: [],
    ...patch,
  }
}

function message(patch: Partial<LocalMessage> = {}): LocalMessage {
  return {
    id: 'msg-1',
    accountId: 'account-1',
    threadId: 'thread-1',
    serverId: 'server-1',
    senderId: 'peer-1',
    type: 1,
    direction: 'incoming',
    body: 'hello',
    createdAt: '2026-05-05T10:00:00.000Z',
    version: 'v1',
    ...patch,
  }
}

function preview(createdAt: string, text = 'new message') {
  return {
    id: 'preview-1',
    senderId: 'peer-1',
    senderName: null,
    direction: 'incoming',
    type: 1,
    text,
    createdAt,
  }
}

function event(kind: string, data: Record<string, unknown> = {}, createdAt = new Date().toISOString(), cursor = 'cursor-1'): WechatEvent {
  return { cursor, kind, data, createdAt }
}

function resetStore(): void {
  store.setState(() => ({
    session: { ...initialState.session },
    threads: { ...initialState.threads, contactNames: new Map(), friendNames: new Set(), readAt: {} },
    messages: { ...initialState.messages, mediaByMessage: {}, attachments: [], searchResults: [] },
    ui: { ...initialState.ui, toasts: [] },
  }))
}

function resetFlags(): void {
  flags.disposed = false
  flags.bootedAt = Date.now()
  flags.streamActive = false
  flags.threadsInFlight = false
  flags.readSyncRunning = false
  flags.lastCursor = null
  flags.messageRefreshInFlight = null
  flags.autoReadThread = null
  flags.lastWarmTrigger = Date.now()
  flags.cachedOwnUsername = ''
  flags.lastDirectoryLoad = 0
  flags.autoLoginTriggered = false
  flags.streamAbort = null
}

async function flush(): Promise<void> {
  for (let index = 0; index < 12; index++)
    await Promise.resolve()
}

const originalMatchMedia = window.matchMedia

interface MatchMediaFixture {
  listeners: Array<(event: MediaQueryListEvent) => void>
  mediaQueryList: MediaQueryList
}

function stubMatchMedia(matches: boolean): MatchMediaFixture {
  const listeners: Array<(event: MediaQueryListEvent) => void> = []
  const mediaQueryList = {
    matches,
    media: '(max-width: 768px)',
    addEventListener: vi.fn((type: string, listener: (event: MediaQueryListEvent) => void) => {
      if (type === 'change')
        listeners.push(listener)
    }),
    removeEventListener: vi.fn(),
    addListener: vi.fn(),
    removeListener: vi.fn(),
    dispatchEvent: vi.fn(),
    onchange: null,
  } as unknown as MediaQueryList
  Object.defineProperty(window, 'matchMedia', {
    configurable: true,
    writable: true,
    value: vi.fn(() => mediaQueryList),
  })
  return { listeners, mediaQueryList }
}

function restoreMatchMedia(): void {
  if (originalMatchMedia) {
    Object.defineProperty(window, 'matchMedia', { configurable: true, writable: true, value: originalMatchMedia })
    return
  }
  Reflect.deleteProperty(window, 'matchMedia')
}

beforeEach(() => {
  vi.useFakeTimers()
  window.localStorage.clear()
  resetStore()
  resetCaches()
  resetFlags()
  // A seam registered by one test must not leak into the next one.
  registerSupportFriendAuto(null)
  registerSupportGroupAuto(null)
  registerMessageListHandle(null)
  vi.spyOn(wechatApi, 'listThreads').mockResolvedValue({ items: [], nextCursor: null })
  vi.spyOn(wechatApi, 'listMessages').mockResolvedValue({ items: [], nextCursor: null })
  vi.spyOn(wechatApi, 'markThreadRead').mockResolvedValue({})
  vi.spyOn(wechatApi, 'listContacts').mockResolvedValue({ items: [], nextCursor: null })
})

afterEach(() => {
  registerSupportFriendAuto(null)
  registerSupportGroupAuto(null)
  vi.restoreAllMocks()
  resetCaches()
  resetFlags()
  registerMessageListHandle(null)
  restoreMatchMedia()
  window.localStorage.clear()
  vi.useRealTimers()
  document.title = ''
})

describe('syncDocumentTitle', () => {
  it('shows the login title while signed out', () => {
    setSession({ account: null })
    syncDocumentTitle()
    expect(document.title).toBe(t('微信登录'))

    setSession({ account: account({ authenticated: false }) })
    syncDocumentTitle()
    expect(document.title).toBe(t('微信登录'))
  })

  it('appends the open conversation to the WeChat nickname', () => {
    setSession({ account: account(), selfName: '' })
    setThreads({ items: [thread({ displayName: 'Peer One' })], activeThreadId: 'thread-1' })
    syncDocumentTitle()
    expect(document.title).toBe(t('微信') + ' · Peer One')

    setSession({ selfName: '小明' })
    syncDocumentTitle()
    expect(document.title).toBe('小明 · Peer One')

    setThreads({ activeThreadId: null })
    syncDocumentTitle()
    expect(document.title).toBe('小明')
  })
})

describe('handleStreamEvent: message events', () => {
  beforeEach(() => {
    setSession({ account: account(), selfName: 'self' })
  })

  it('counts a fresh committed message as unread on a background conversation', () => {
    const target = thread({ unreadCount: 1, lastMessage: preview(new Date().toISOString()) })
    const items = [target]
    setThreads({ items, activeThreadId: 'other-thread' })

    handleStreamEvent(event('message.committed', { threadId: 'thread-1' }))

    expect(target.unreadCount).toBe(2)
    // Subscribers are notified because the row was mutated in place.
    expect(getState().threads.items).not.toBe(items)
    expect(flags.lastCursor).toBe('cursor-1')
  })

  it('raises a toast card for a recent background message and auto-dismisses it', async () => {
    const target = thread({ unreadCount: 0, lastMessage: preview(new Date().toISOString(), 'ping') })
    // No open conversation: the background refresh must not auto-open a row.
    setThreads({ items: [target], activeThreadId: null })
    vi.spyOn(wechatApi, 'listThreads').mockResolvedValue({ items: [target], nextCursor: null })

    handleStreamEvent(event('message.committed', { threadId: 'thread-1' }))
    expect(getState().ui.toasts).toEqual([])

    await vi.advanceTimersByTimeAsync(500)
    const toasts = getState().ui.toasts
    expect(toasts).toHaveLength(1)
    expect(toasts[0]).toMatchObject({ threadId: 'thread-1', name: 'Peer One', preview: 'ping' })

    await vi.advanceTimersByTimeAsync(4_200)
    expect(getState().ui.toasts).toEqual([])
  })

  it('ignores message.updated for unread counting', async () => {
    const target = thread({ unreadCount: 0, lastMessage: preview(new Date().toISOString()) })
    setThreads({ items: [target], activeThreadId: 'other-thread' })

    handleStreamEvent(event('message.updated', { threadId: 'thread-1' }))
    await vi.advanceTimersByTimeAsync(600)

    expect(target.unreadCount).toBe(0)
    expect(getState().ui.toasts).toEqual([])
  })

  it('treats replayed history as stale and stays silent', async () => {
    const stale = new Date(Date.now() - 120_000).toISOString()
    const target = thread({ unreadCount: 0, lastMessage: preview(stale) })
    setThreads({ items: [target], activeThreadId: 'other-thread' })

    handleStreamEvent(event('message.committed', { threadId: 'thread-1' }, stale))
    await vi.advanceTimersByTimeAsync(600)

    expect(target.unreadCount).toBe(0)
    expect(getState().ui.toasts).toEqual([])
    // The reference freshness tolerance is one minute.
    expect(TOAST_RECENT_WINDOW_MS).toBe(10 * 60 * 1000)
  })

  it('ignores events for a conversation that is not in the list', () => {
    setThreads({ items: [], activeThreadId: null })
    expect(() => handleStreamEvent(event('message.committed', { threadId: 'unknown' }))).not.toThrow()
  })

  it('marks the open conversation read and shows the unseen pill', async () => {
    const open = thread({ unreadCount: 2, readStateVersion: 'v1', lastMessage: preview(new Date().toISOString()) })
    setThreads({ items: [open], activeThreadId: 'thread-1', detailsOpen: false })
    vi.spyOn(wechatApi, 'listThreads').mockResolvedValue({ items: [open], nextCursor: null })

    handleStreamEvent(event('message.committed', { threadId: 'thread-1' }))
    expect(getState().messages.unseenBelow).toBe(1)
    expect(open.unreadCount).toBe(0)

    // The debounced automatic read report fires once.
    await vi.advanceTimersByTimeAsync(400)
    expect(wechatApi.markThreadRead).toHaveBeenCalledTimes(1)
    expect(wechatApi.markThreadRead).toHaveBeenCalledWith('account-1', 'thread-1', 'v1')
  })

  it('does not show the unseen pill while the list is at the bottom', () => {
    setThreads({ items: [thread()], activeThreadId: 'thread-1' })
    registerMessageListHandle({
      scrollToBottom: vi.fn(),
      scrollToMessage: vi.fn(),
      isAtBottom: () => true,
    })

    handleStreamEvent(event('message.committed', { threadId: 'thread-1' }))
    expect(getState().messages.unseenBelow).toBe(0)
  })

  it('does not auto-report a read for message.updated', async () => {
    const open = thread({ unreadCount: 0, readStateVersion: 'v1' })
    setThreads({ items: [open], activeThreadId: 'thread-1' })

    handleStreamEvent(event('message.updated', { threadId: 'thread-1' }))
    await vi.advanceTimersByTimeAsync(500)

    expect(wechatApi.markThreadRead).not.toHaveBeenCalled()
  })
})

describe('handleStreamEvent: thread read-state', () => {
  it('clears the badge and drops that conversation toast', () => {
    const target = thread({ unreadCount: 4 })
    const items = [target]
    setThreads({ items, activeThreadId: null })
    setUi({
      toasts: [
        { id: 'toast-a', threadId: 'thread-1', name: 'A', preview: 'hi' },
        { id: 'toast-b', threadId: 'thread-2', name: 'B', preview: 'hi' },
      ],
    })

    handleStreamEvent(event('thread.read-state', { threadId: 'thread-1' }))

    expect(target.unreadCount).toBe(0)
    expect(getState().threads.items).not.toBe(items)
    expect(getState().ui.toasts.map(item => item.id)).toEqual(['toast-b'])
  })

  it('does not touch rows whose badge is already clear', () => {
    const target = thread({ unreadCount: 0 })
    const items = [target]
    setThreads({ items, activeThreadId: null })
    handleStreamEvent(event('thread.read-state', { threadId: 'thread-1' }))
    expect(getState().threads.items).toBe(items)
  })
})

describe('handleStreamEvent: list refresh events', () => {
  it('refreshes the conversation list after the debounce', async () => {
    setSession({ account: account() })
    handleStreamEvent(event('thread.updated'))
    await vi.advanceTimersByTimeAsync(349)
    expect(wechatApi.listThreads).not.toHaveBeenCalled()
    await vi.advanceTimersByTimeAsync(1)
    await flush()
    expect(wechatApi.listThreads).toHaveBeenCalledTimes(1)
  })

  it('refreshes the list for group and message events too', async () => {
    setSession({ account: account() })
    handleStreamEvent(event('group.updated'))
    await vi.advanceTimersByTimeAsync(350)
    await flush()
    expect(wechatApi.listThreads).toHaveBeenCalledTimes(1)
  })

  it('reloads the contact directory on contacts.updated', async () => {
    setSession({ account: account() })
    handleStreamEvent(event('contacts.updated'))
    await vi.advanceTimersByTimeAsync(350)
    await flush()
    expect(wechatApi.listContacts).toHaveBeenCalledTimes(1)
  })
})

describe('handleStreamEvent: send.updated', () => {
  function seedLocal(patch: Partial<LocalMessage> = {}): LocalMessage {
    const local = message({
      id: 'local-1',
      serverId: null,
      sendId: 'send-1',
      sendState: 'queued',
      local: true,
      pending: true,
      direction: 'outgoing',
      senderId: 'wxid_self',
      body: 'ping',
      ...patch,
    })
    setSession({ account: account() })
    setMessages({ items: [local] })
    setThreads({ items: [], activeThreadId: 'other-thread' })
    return local
  }

  it('accepts the send and clears the pending flag', () => {
    const local = seedLocal()
    const items = getState().messages.items

    handleStreamEvent(event('send.updated', { id: 'send-1', state: 'accepted' }))

    expect(local.sendState).toBe('accepted')
    expect(local.pending).toBe(false)
    expect(getState().messages.items).not.toBe(items)
  })

  it('maps a failed send to the human-readable error code', () => {
    const local = seedLocal()
    handleStreamEvent(event('send.updated', { id: 'send-1', state: 'failed', errorCode: 'auth_required' }))

    expect(local.sendState).toBe('failed')
    expect(local.pending).toBe(false)
    expect(local.sendError).toBe(sendFailureMessage('auth_required'))
  })

  it('flags an uncertain send as needing review', () => {
    const local = seedLocal()
    handleStreamEvent(event('send.updated', { id: 'send-1', state: 'needs_review' }))

    expect(local.sendState).toBe('needs_review')
    expect(local.pending).toBe(false)
    expect(local.sendError).toBe(t('发送结果待确认，请检查聊天记录'))
  })

  it('ignores unknown send ids, missing states and server rows', () => {
    const local = seedLocal()
    const items = getState().messages.items

    handleStreamEvent(event('send.updated', { id: 'send-unknown', state: 'accepted' }))
    handleStreamEvent(event('send.updated', { id: 'send-1' }))
    expect(getState().messages.items).toBe(items)
    expect(local.sendState).toBe('queued')

    const server = message({ id: 'srv-1', local: false, sendId: 'send-1' })
    setMessages({ items: [server] })
    handleStreamEvent(event('send.updated', { id: 'send-1', state: 'failed' }))
    expect(server.sendState).toBeUndefined()
  })

  it('refreshes the open conversation after an accepted send in it', async () => {
    const local = seedLocal({ threadId: 'thread-1' })
    setThreads({ items: [thread()], activeThreadId: 'thread-1' })

    handleStreamEvent(event('send.updated', { id: 'send-1', state: 'accepted' }))
    await vi.advanceTimersByTimeAsync(200)
    await flush()

    expect(local.pending).toBe(false)
    expect(wechatApi.listMessages).toHaveBeenCalled()
  })

  it('hands every send update to the group seam without letting its failure block the bubble', () => {
    const local = seedLocal()
    const noteSendUpdate = vi.fn(() => { throw new Error('identity store unavailable') })
    registerSupportGroupAuto({ noteIncoming: vi.fn(), noteSendUpdate })

    expect(() => handleStreamEvent(event('send.updated', {
      id: 'send-1',
      state: 'accepted',
      localMessageId: 'message-from-daemon',
    }))).not.toThrow()

    expect(noteSendUpdate).toHaveBeenCalledWith(expect.objectContaining({
      id: 'send-1',
      localMessageId: 'message-from-daemon',
    }))
    expect(local.sendState).toBe('accepted')
    expect(local.pending).toBe(false)
  })
})

describe('handleStreamEvent: account events', () => {
  beforeEach(() => {
    setSession({
      account: account(),
      selfName: 'self',
    })
  })

  it('polls the account once after a burst of account events', async () => {
    const next = account({ connection: 'connected' })
    const getAccount = vi.spyOn(wechatApi, 'getAccount').mockResolvedValue(next)

    handleStreamEvent(event('account.updated'))
    await vi.advanceTimersByTimeAsync(400)
    handleStreamEvent(event('login.updated'))
    await vi.advanceTimersByTimeAsync(799)
    expect(getAccount).not.toHaveBeenCalled()

    await vi.advanceTimersByTimeAsync(1)
    await flush()
    expect(getAccount).toHaveBeenCalledTimes(1)
    expect(getAccount).toHaveBeenCalledWith('account-1')
    expect(getState().session.account).toEqual(next)
  })

  it('surfaces an expired session from the account poll', async () => {
    vi.spyOn(wechatApi, 'getAccount').mockRejectedValue(new WechatApiError('expired', 401))

    handleStreamEvent(event('account.updated'))
    await vi.advanceTimersByTimeAsync(800)
    await flush()

    expect(getState().session.bootError).toBe(t('登录状态已失效，请重新登录微信。'))
  })
})

describe('handleStreamEvent: cursor tracking', () => {
  it('remembers the newest cursor and keeps the previous one for empty ids', () => {
    flags.lastCursor = 'old'
    handleStreamEvent(event('thread.updated', {}, new Date().toISOString(), 'new'))
    expect(flags.lastCursor).toBe('new')

    handleStreamEvent(event('thread.updated', {}, new Date().toISOString(), ''))
    expect(flags.lastCursor).toBe('new')
  })
})

describe('engine lifecycle', () => {
  async function bootEngine(options: { authenticated?: boolean } = {}): Promise<() => void> {
    stubMatchMedia(true)
    const slot = options.authenticated
      ? account({ savedLogin: true })
      : account({ authenticated: false, connection: 'disconnected' })
    vi.spyOn(wechatApi, 'listAccounts').mockResolvedValue([slot])
    // Do not start a QR login while the account is signed out.
    flags.autoLoginTriggered = true
    const dispose = startEngine()
    await flush()
    return dispose
  }

  it('boots, applies settings, detects the narrow layout and installs listeners', async () => {
    setUi({ themeId: 'green' })
    const fixture = stubMatchMedia(true)
    vi.spyOn(wechatApi, 'listAccounts').mockResolvedValue([account({ authenticated: false, connection: 'disconnected' })])
    flags.autoLoginTriggered = true

    const dispose = startEngine()
    await flush()

    expect(getState().session.booting).toBe(false)
    expect(getState().session.account?.id).toBe('account-1')
    expect(getState().threads.isNarrow).toBe(true)
    expect(document.title).toBe(t('微信登录'))
    expect(document.documentElement.style.getPropertyValue('--accent')).toBe('#22c55e')
    expect(timers.account).not.toBeNull()
    expect(fixture.listeners).toHaveLength(1)

    setMessages({ lightboxSrc: 'blob:image' })
    window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' }))
    expect(getState().messages.lightboxSrc).toBeNull()

    dispose()
    expect(flags.disposed).toBe(true)
    expect(timers.account).toBeNull()
    expect(getState().session.streamStatus).toBe('idle')

    // The keydown listener is gone after dispose.
    setMessages({ lightboxSrc: 'blob:image' })
    window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' }))
    expect(getState().messages.lightboxSrc).toBe('blob:image')
  })

  it('mirrors the App.vue watchers for the title and the contact profile', async () => {
    const dispose = await bootEngine()

    vi.spyOn(wechatApi, 'getContact').mockResolvedValue({
      id: 'contact-1',
      username: 'peer-1',
      displayName: 'Loaded Profile',
    })
    setSession({ account: account(), selfName: 'Me' })
    setThreads({
      items: [thread({ peerId: 'peer-1', displayName: 'Peer One' })],
      activeThreadId: 'thread-1',
      detailsOpen: true,
    })
    await flush()

    expect(document.title).toBe('Me · Peer One')
    expect(wechatApi.getContact).toHaveBeenCalledWith('account-1', 'peer-1')
    expect(getState().threads.contactProfile?.displayName).toBe('Loaded Profile')

    setThreads({ detailsOpen: false })
    await flush()
    expect(getState().threads.contactProfile).toBeNull()

    // After dispose the watchers no longer react.
    dispose()
    setSession({ selfName: 'Renamed' })
    expect(document.title).toBe('Me · Peer One')
  })

  it('starts no stream while signed out and stops one on demand', async () => {
    setSession({ account: null })
    startStream()
    expect(getState().session.streamStatus).toBe('idle')
    expect(flags.streamActive).toBe(false)

    const token = counters.streamToken
    stopStream()
    expect(counters.streamToken).toBe(token + 1)
    expect(getState().session.streamStatus).toBe('idle')
  })
})

describe('support automation wiring', () => {
  beforeEach(() => {
    setSession({ account: account(), selfName: 'self' })
    streamCalls.options.length = 0
    vi.mocked(ensureSupportAuto).mockClear()
    vi.mocked(noteSupportAutoIncoming).mockClear()
    vi.mocked(stopSupportAuto).mockClear()
    vi.mocked(wakeSupportAuto).mockClear()
  })

  it('starts the automation with the stream and stops it with the stream', () => {
    startStream()
    expect(ensureSupportAuto).toHaveBeenCalledTimes(1)
    expect(ensureSupportAuto).toHaveBeenCalledWith('account-1')
    // startStream resets first, and that reset stops the previous instance.
    expect(stopSupportAuto).toHaveBeenCalledTimes(1)

    stopStream()
    expect(stopSupportAuto).toHaveBeenCalledTimes(2)
  })

  it('stops the automation even when nothing was started', () => {
    stopStream()
    expect(stopSupportAuto).toHaveBeenCalledTimes(1)
    expect(ensureSupportAuto).not.toHaveBeenCalled()
  })

  it('uses every stream frame, keep-alive included, as a wake source', () => {
    startStream()
    const options = streamCalls.options.at(-1) as { onActivity?: () => void }
    expect(typeof options.onActivity).toBe('function')

    vi.mocked(wakeSupportAuto).mockClear()
    options.onActivity?.()
    expect(wakeSupportAuto).toHaveBeenCalledTimes(1)
  })

  it('notes a fresh incoming message with the account, thread and arrival time', () => {
    const createdAt = new Date().toISOString()
    setThreads({ items: [thread({ displayName: 'Peer One' })], activeThreadId: 'other-thread' })

    handleStreamEvent(event(
      'message.committed',
      { threadId: 'thread-1', direction: 'incoming', messageId: 'msg-9' },
      createdAt,
    ))

    expect(noteSupportAutoIncoming).toHaveBeenCalledTimes(1)
    expect(noteSupportAutoIncoming).toHaveBeenCalledWith({
      accountId: 'account-1',
      threadId: 'thread-1',
      threadName: 'Peer One',
      messageId: 'msg-9',
      at: Date.parse(createdAt),
      threadKind: 'direct',
      accountName: 'self',
    })
  })

  it('records a fresh non-local outgoing message as a human reply', () => {
    const createdAt = new Date().toISOString()
    setThreads({ items: [thread()], activeThreadId: 'other-thread' })

    handleStreamEvent(event('message.committed', {
      threadId: 'thread-1', direction: 'outgoing', origin: 'official_client', messageId: 'out-1',
    }, createdAt))
    handleStreamEvent(event('message.committed', {
      threadId: 'thread-1', direction: 'outgoing', origin: 'local_send', messageId: 'local-1',
    }, createdAt))

    expect(noteSupportHumanSend).toHaveBeenCalledTimes(1)
    expect(noteSupportHumanSend).toHaveBeenCalledWith('account-1', 'thread-1', Date.parse(createdAt))
  })

  it('falls back to the thread id when the conversation is not listed', () => {
    setThreads({ items: [], activeThreadId: null })

    handleStreamEvent(event('message.committed', { threadId: 'thread-9', direction: 'incoming', messageId: 'msg-1' }))

    expect(noteSupportAutoIncoming).toHaveBeenCalledWith(expect.objectContaining({
      threadId: 'thread-9',
      threadName: 'thread-9',
    }))
  })

  it('skips replayed, updated and outgoing messages', () => {
    const stale = new Date(Date.now() - 120_000).toISOString()
    setThreads({ items: [thread()], activeThreadId: 'other-thread' })

    // Replayed history after a reload or a reconnect.
    handleStreamEvent(event('message.committed', { threadId: 'thread-1', direction: 'incoming', messageId: 'msg-1' }, stale))
    // Media completion, edits and read receipts on older messages.
    handleStreamEvent(event('message.updated', { threadId: 'thread-1', direction: 'incoming', messageId: 'msg-2' }))
    // The operator's own send.
    handleStreamEvent(event('message.committed', { threadId: 'thread-1', direction: 'outgoing', messageId: 'msg-3' }))

    expect(noteSupportAutoIncoming).not.toHaveBeenCalled()
  })

  it('keeps the unread and read-receipt behaviour untouched', async () => {
    const target = thread({ unreadCount: 1, lastMessage: preview(new Date().toISOString()) })
    setThreads({ items: [target], activeThreadId: 'other-thread' })

    handleStreamEvent(event('message.committed', { threadId: 'thread-1', direction: 'incoming', messageId: 'msg-1' }))

    expect(target.unreadCount).toBe(2)
    await vi.advanceTimersByTimeAsync(400)
    expect(wechatApi.markThreadRead).not.toHaveBeenCalled()
  })
})

describe('automation registration seams', () => {
  const room = 'room-1@chatroom'

  function groupThread(patch: Partial<Thread> = {}): Thread {
    return thread({ id: room, peerId: room, kind: 'group', displayName: 'Room One', ...patch })
  }

  beforeEach(() => {
    setSession({ account: account(), selfName: 'self' })
    vi.mocked(noteSupportAutoIncoming).mockClear()
  })

  it('changes nothing while no seam is registered', async () => {
    const target = groupThread({ unreadCount: 1, lastMessage: preview(new Date().toISOString()) })
    setThreads({ items: [target], activeThreadId: 'other-thread' })

    expect(() => startStream()).not.toThrow()
    stopStream()
    expect(() => handleStreamEvent(event(
      'message.committed',
      { threadId: room, direction: 'incoming', messageId: 'msg-1' },
    ))).not.toThrow()
    expect(() => ensureSupportFriendAuto('account-1')).not.toThrow()
    const input: SupportGroupIncomingInput = {
      accountId: 'account-1',
      threadId: room,
      threadName: 'Room One',
      messageId: 'msg-1',
      at: Date.now(),
    }
    expect(() => noteSupportGroupIncoming(input)).not.toThrow()

    // Exactly the state the engine produced before these seams existed.
    expect(target.unreadCount).toBe(2)
    expect(getState().ui.toasts).toEqual([])
    expect(getState().session.streamStatus).toBe('idle')
    expect(flags.streamActive).toBe(false)
    expect(vi.mocked(noteSupportAutoIncoming).mock.calls).toHaveLength(1)
  })

  it('hands the stream lifecycle to a registered friend seam', () => {
    const ensure = vi.fn()
    const stop = vi.fn()
    const seam: SupportFriendAutoSeam = { ensure, stop }
    registerSupportFriendAuto(seam)

    startStream()
    expect(ensure).toHaveBeenCalledTimes(1)
    expect(ensure).toHaveBeenCalledWith('account-1')
    // startStream resets the previous stream first, and that reset stops the seam.
    expect(stop.mock.calls).toEqual([[]])

    stopStream()
    expect(stop.mock.calls).toEqual([[], []])

    // Clearing the registration returns the engine to its no-op behaviour.
    registerSupportFriendAuto(null)
    startStream()
    stopStream()
    expect(ensure).toHaveBeenCalledTimes(1)
    expect(stop).toHaveBeenCalledTimes(2)
  })

  it('reports a fresh incoming group message with the fields the engine computed', () => {
    const noteIncoming = vi.fn()
    const seam: SupportGroupAutoSeam = { noteIncoming }
    registerSupportGroupAuto(seam)
    threadMessagesCache.set(room, {
      items: [message({ id: 'msg-9', threadId: room, type: 49, body: '@me help' })],
      cursor: null,
    })
    setThreads({ items: [groupThread()], activeThreadId: 'other-thread' })
    const createdAt = new Date().toISOString()

    handleStreamEvent(event(
      'message.committed',
      { threadId: room, direction: 'incoming', messageId: 'msg-9' },
      createdAt,
    ))

    expect(noteIncoming).toHaveBeenCalledTimes(1)
    expect(noteIncoming).toHaveBeenCalledWith({
      accountId: 'account-1',
      threadId: room,
      threadName: 'Room One',
      messageId: 'msg-9',
      at: Date.parse(createdAt),
      accountName: 'self',
      messageType: 49,
      text: '@me help',
    })
  })

  it('names an unlisted chatroom by its id and never passes a broken timestamp', () => {
    const noteIncoming = vi.fn()
    registerSupportGroupAuto({ noteIncoming })
    setThreads({ items: [], activeThreadId: null })

    handleStreamEvent(event(
      'message.committed',
      { threadId: 'room-9@chatroom', direction: 'incoming', messageId: 'msg-7' },
      'not-a-timestamp',
    ))

    expect(noteIncoming).toHaveBeenCalledTimes(1)
    expect(noteIncoming).toHaveBeenCalledWith({
      accountId: 'account-1',
      threadId: 'room-9@chatroom',
      threadName: 'room-9@chatroom',
      messageId: 'msg-7',
      // The event time is unreadable, so the seam gets the clock at arrival.
      at: Date.now(),
      accountName: 'self',
    })
  })

  it('skips direct chats, replayed frames, updates and outgoing messages', () => {
    const noteIncoming = vi.fn()
    registerSupportGroupAuto({ noteIncoming })
    setThreads({
      items: [groupThread(), thread({ id: 'thread-1', kind: 'direct' })],
      activeThreadId: 'other-thread',
    })
    const stale = new Date(Date.now() - 120_000).toISOString()

    // A direct chat, listed or not, is never a group incoming.
    handleStreamEvent(event('message.committed', { threadId: 'thread-1', direction: 'incoming', messageId: 'msg-1' }))
    handleStreamEvent(event('message.committed', { threadId: 'thread-9', direction: 'incoming', messageId: 'msg-2' }))
    // Replayed history after a reload or a reconnect.
    handleStreamEvent(event('message.committed', { threadId: room, direction: 'incoming', messageId: 'msg-3' }, stale))
    // Media completion, edits and read receipts on older messages.
    handleStreamEvent(event('message.updated', { threadId: room, direction: 'incoming', messageId: 'msg-4' }))
    // The operator's own group message.
    handleStreamEvent(event('message.committed', { threadId: room, direction: 'outgoing', messageId: 'msg-5' }))

    expect(noteIncoming).not.toHaveBeenCalled()
    // Only the two fresh incoming frames still reach the existing executor path.
    expect(vi.mocked(noteSupportAutoIncoming).mock.calls.map(call => call[0]?.messageId)).toEqual(['msg-1', 'msg-2'])

    registerSupportGroupAuto(null)
    handleStreamEvent(event('message.committed', { threadId: room, direction: 'incoming', messageId: 'msg-6' }))
    expect(noteIncoming).not.toHaveBeenCalled()
  })
})

describe('automation registration seams: local send identity gate', () => {
  const room = 'local-room@chatroom'
  const direct = 'local-direct'

  beforeEach(() => {
    setSession({ account: account(), selfName: 'self' })
    vi.mocked(noteSupportHumanSend).mockClear()
  })

  function emitOutgoing(threadId: string, messageId: string): void {
    handleStreamEvent(event('message.committed', {
      threadId,
      direction: 'outgoing',
      origin: 'live',
      messageId,
    }))
  }

  it('keeps a recognised local send out of both human-anchor writers', () => {
    const noteHumanSend = vi.fn()
    const isOwnSend = vi.fn(({ messageId }: { messageId: string }) => (
      messageId === 'own-group' || messageId === 'own-direct'
    ))
    registerSupportGroupAuto({ noteIncoming: vi.fn(), noteHumanSend, isOwnSend })

    emitOutgoing(room, 'own-group')
    emitOutgoing(direct, 'own-direct')

    expect(noteHumanSend).not.toHaveBeenCalled()
    expect(noteSupportHumanSend).not.toHaveBeenCalled()
    expect(isOwnSend).toHaveBeenCalledTimes(2)
  })

  it('writes both anchors when no local send identity matches', () => {
    const noteHumanSend = vi.fn()
    registerSupportGroupAuto({
      noteIncoming: vi.fn(),
      noteHumanSend,
      isOwnSend: () => false,
    })

    emitOutgoing(room, 'person-group')
    emitOutgoing(direct, 'person-direct')

    expect(noteHumanSend).toHaveBeenCalledTimes(1)
    expect(noteHumanSend).toHaveBeenCalledWith(expect.objectContaining({ accountId: 'account-1', threadId: room }))
    expect(noteSupportHumanSend).toHaveBeenCalledTimes(1)
    expect(noteSupportHumanSend).toHaveBeenCalledWith('account-1', direct, expect.any(Number))
  })

  it('writes both anchors when the local send lookup throws', () => {
    const noteHumanSend = vi.fn()
    registerSupportGroupAuto({
      noteIncoming: vi.fn(),
      noteHumanSend,
      isOwnSend: () => { throw new Error('storage unavailable') },
    })

    emitOutgoing(room, 'unverified-group')
    emitOutgoing(direct, 'unverified-direct')

    expect(noteHumanSend).toHaveBeenCalledTimes(1)
    expect(noteSupportHumanSend).toHaveBeenCalledTimes(1)
  })

  it('recognises a persisted send after its runtime and module are rebuilt', async () => {
    recordOwnSendPending({ accountId: 'account-1', groupId: room, intentId: 'intent-group', clientId: 'client-group' })
    noteSendUpdate({ id: 'intent-group', localMessageId: 'reloaded-group' })
    recordOwnSendPending({ accountId: 'account-1', groupId: '', intentId: 'intent-direct', clientId: 'client-direct' })
    noteSendUpdate({ clientId: 'client-direct', localMessageId: 'reloaded-direct' })

    vi.resetModules()
    const reloadedGroup = await import('../support-group-auto')
    const reloadedSupport = await import('../support-auto')
    const reloadedState = await import('./state')
    const reloadedEngine = await import('./engine')
    vi.mocked(reloadedSupport.noteSupportHumanSend).mockClear()
    reloadedState.setSession({ account: account(), selfName: 'self' })

    reloadedEngine.handleStreamEvent(event('message.committed', {
      threadId: room,
      direction: 'outgoing',
      origin: 'live',
      messageId: 'reloaded-group',
    }))
    reloadedEngine.handleStreamEvent(event('message.committed', {
      threadId: direct,
      direction: 'outgoing',
      origin: 'live',
      messageId: 'reloaded-direct',
    }))

    expect(reloadedGroup.isOwnSend({ accountId: 'account-1', threadId: room, messageId: 'reloaded-group' })).toBe(true)
    expect(reloadedSupport.noteSupportHumanSend).not.toHaveBeenCalled()
    expect(window.localStorage.getItem(humanAtStorageKey('account-1'))).toBeNull()
  })
})
