/**
 * W2 case H-4: the two human composer funnels must write `lastHumanAt` when a
 * send reaches `accepted`, because that timestamp is what pauses automatic
 * replies (PRD 6.4 / architect C3.1). `src/store/actions/messages.test.ts` has
 * 1464 lines of unrelated cases and never stubs `support-auto`, so the spy
 * lives in this separate file rather than changing that one's module graph.
 *
 * Two accepted paths exist: the synchronous one in `sendTextMessage` (the
 * daemon answered with a terminal state) and the polled one in `pollSend` (the
 * daemon queued first and the client had to ask). Both are asserted here.
 */

import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { wechatApi } from '../../api'
import type { AccountSummary, LocalMessage, SendIntent, Thread } from '../../types'
import { flags, registerComposerHandle, registerMessageListHandle, resetCaches } from '../caches'
import { initialState, setMessages, setSession, setThreads, store } from '../state'
import { sendMessage } from './messages'

vi.mock('../../support-auto', async importOriginal => {
  const actual = await importOriginal<typeof import('../../support-auto')>()
  return { ...actual, noteSupportHumanSend: vi.fn() }
})

const ACCOUNT = 'account-1'
const THREAD = 'thread-1'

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
    id: THREAD,
    accountId: ACCOUNT,
    peerId: 'peer-1',
    kind: 'direct',
    displayName: 'Peer One',
    unreadCount: 0,
    readStateVersion: 'v1',
    ...patch,
  }
}

function intent(patch: Partial<SendIntent> = {}): SendIntent {
  return {
    id: 'send-1',
    accountId: ACCOUNT,
    destination: THREAD,
    state: 'accepted',
    clientId: 'client-1',
    serverId: 'server-1',
    errorCode: null,
    createdAt: new Date().toISOString(),
    ...patch,
  }
}

async function flush(): Promise<void> {
  for (let round = 0; round < 8; round += 1)
    await vi.advanceTimersByTimeAsync(0)
}

beforeEach(() => {
  window.localStorage.clear()
  store.setState(() => ({
    session: { ...initialState.session },
    threads: { ...initialState.threads, contactNames: new Map(), friendNames: new Set(), readAt: {} },
    messages: { ...initialState.messages, mediaByMessage: {}, attachments: [], searchResults: [] },
    ui: { ...initialState.ui, toasts: [] },
  }))
  resetCaches()
  flags.disposed = false
  registerMessageListHandle(null)
  registerComposerHandle(null)
  setSession({ account: account() })
  setThreads({ items: [thread()], activeThreadId: THREAD })
  vi.spyOn(wechatApi, 'listMessages').mockResolvedValue({ items: [] })
})

afterEach(() => {
  vi.restoreAllMocks()
  vi.useRealTimers()
  window.localStorage.clear()
})

describe('human composer accepted sends pause the automation', () => {
  it('records the human reply when the daemon accepts synchronously', async () => {
    const { noteSupportHumanSend } = await import('../../support-auto')
    vi.mocked(noteSupportHumanSend).mockClear()
    const send = vi.spyOn(wechatApi, 'sendText').mockResolvedValue(intent({ state: 'accepted' }))
    setMessages({ draft: '我手动回一句' })

    vi.useFakeTimers()
    await sendMessage()
    await flush()

    expect(send).toHaveBeenCalledWith(ACCOUNT, THREAD, '我手动回一句', expect.anything())
    expect(noteSupportHumanSend).toHaveBeenCalledTimes(1)
    expect(noteSupportHumanSend).toHaveBeenCalledWith(ACCOUNT, THREAD)
  })

  it('records the human reply when acceptance only shows up in the poll', async () => {
    const { noteSupportHumanSend } = await import('../../support-auto')
    vi.mocked(noteSupportHumanSend).mockClear()
    vi.spyOn(wechatApi, 'sendText').mockResolvedValue(intent({ state: 'queued' }))
    const poll = vi.spyOn(wechatApi, 'getSend').mockResolvedValue(intent({ state: 'accepted' }))
    setMessages({ draft: '排队后才确认的那句' })

    vi.useFakeTimers()
    await sendMessage()
    // The first poll waits 150 ms; nothing here waits on wall clock beyond the
    // documented backoff the code itself schedules.
    await vi.advanceTimersByTimeAsync(150)
    await flush()

    expect(poll).toHaveBeenCalledWith(ACCOUNT, 'send-1')
    expect(noteSupportHumanSend).toHaveBeenCalledTimes(1)
    expect(noteSupportHumanSend).toHaveBeenCalledWith(ACCOUNT, THREAD)
  })

  it('does not record a human reply for a send that never reached accepted', async () => {
    const { noteSupportHumanSend } = await import('../../support-auto')
    vi.mocked(noteSupportHumanSend).mockClear()
    vi.spyOn(wechatApi, 'sendText').mockResolvedValue(intent({ state: 'failed', errorCode: 'send_failed' }))
    setMessages({ draft: '没发出去的一句' })

    vi.useFakeTimers()
    await sendMessage()
    await flush()

    expect(noteSupportHumanSend).not.toHaveBeenCalled()
    const local = (store.getState().messages.items as LocalMessage[]).at(-1)
    expect(local?.sendState).toBe('failed')
  })
})
