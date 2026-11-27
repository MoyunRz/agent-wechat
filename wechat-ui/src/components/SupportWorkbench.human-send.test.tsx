/**
 * W2 case H-3: a human send accepted from the workbench must write
 * `lastHumanAt`, because that timestamp is what pauses automatic replies
 * (PRD 6.4 / architect C3.1). The wiring exists at
 * `SupportWorkbench.tsx:923` but no UI test asserted it.
 *
 * This drives the real thing rather than a spy: `ensureSupportAuto` runs the
 * actual leader election (jsdom has neither Web Locks nor BroadcastChannel,
 * which is the documented single-tab fallback where this tab leads), so the
 * assertion is that the timestamp really lands in storage. A separate file
 * keeps that live instance away from the other workbench suites.
 */

import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { wechatApi, type AiConfig } from '../api'
import { initialState, store } from '../store/state'
import { loadSupport, updateSupportThread } from '../support'
import { ensureSupportAuto, stopSupportAuto } from '../support-auto'
import { lastHumanAt } from '../support-human-at'
import { holdAnimationFrames, type AnimationFrames } from '../test/animation-frames'
import type { AccountSummary, SendIntent, Thread } from '../types'
import SupportWorkbench from './SupportWorkbench'

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

const ACCOUNT = 'workbench-human-send'
const THREAD = 'thread-1'

const account: AccountSummary = {
  id: ACCOUNT,
  alias: null,
  authenticated: true,
  connection: 'connected',
  ownUsername: 'wxid_self',
}

const thread: Thread = {
  id: THREAD,
  accountId: ACCOUNT,
  peerId: 'peer-1',
  kind: 'direct',
  displayName: 'Peer One',
  unreadCount: 0,
  readStateVersion: 'v1',
  lastMessage: null,
  avatarMembers: [],
}

function config(): AiConfig {
  return {
    baseUrl: 'https://api.example.com/v1',
    models: ['m'],
    model: 'm',
    reasoning: '',
    keyConfigured: true,
    updatedAt: null,
  }
}

function intent(state: SendIntent['state']): SendIntent {
  return {
    id: 'send-1',
    accountId: ACCOUNT,
    destination: THREAD,
    state,
    clientId: 'client-1',
    serverId: 'server-1',
    errorCode: null,
    createdAt: new Date().toISOString(),
  }
}

function buttonByText(text: string): HTMLButtonElement | undefined {
  return Array.from(container.querySelectorAll('button'))
    .find(button => (button.textContent ?? '').includes(text)) as HTMLButtonElement | undefined
}

let root: Root | null = null
let container: HTMLDivElement
let frames: AnimationFrames

/** Runs the held frames plus one fake-clock turn per round until at rest. */
async function settle(): Promise<void> {
  for (let round = 0; round < 8; round++) {
    await act(async () => {
      frames.drain()
      await vi.advanceTimersByTimeAsync(0)
    })
    if (frames.pending() === 0)
      return
  }
  throw new Error(`workbench never settled: ${frames.pending()} frames still queued`)
}

async function mountAndSelect(): Promise<void> {
  root = createRoot(container)
  await act(async () => {
    root?.render(<SupportWorkbench account={account} />)
  })
  await settle()
  const row = container.querySelector<HTMLButtonElement>('.support-row')
  if (!row)
    throw new Error('support row did not render')
  await act(async () => {
    row.click()
  })
  await settle()
}

beforeEach(() => {
  window.localStorage.clear()
  frames = holdAnimationFrames()
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] })
  store.setState(() => ({
    session: { ...initialState.session, account },
    threads: { ...initialState.threads, items: [thread], isNarrow: false },
    messages: { ...initialState.messages, mediaByMessage: {}, attachments: [], searchResults: [] },
    ui: { ...initialState.ui, toasts: [] },
  }))
  vi.spyOn(wechatApi, 'getAiConfig').mockResolvedValue(config())
  vi.spyOn(wechatApi, 'listMessages').mockResolvedValue({ items: [] })
  vi.spyOn(wechatApi, 'loadAvatarCached').mockResolvedValue(null)
  vi.spyOn(wechatApi, 'refreshAvatar').mockRejectedValue(new Error('offline'))
  container = document.createElement('div')
  document.body.appendChild(container)
  // A marked AI-mode thread holding a human-written draft is the state the
  // operator sends from.
  updateSupportThread(ACCOUNT, THREAD, {
    marked: true,
    mode: 'ai',
    draft: '人工写好的回复',
    draftState: 'ready',
  })
  ensureSupportAuto(ACCOUNT)
})

afterEach(() => {
  stopSupportAuto()
  if (root)
    act(() => root?.unmount())
  root = null
  container.remove()
  frames.restore()
  vi.useRealTimers()
  vi.restoreAllMocks()
  window.localStorage.clear()
})

describe('workbench human send writes the pause timestamp', () => {
  it('records lastHumanAt once the accepted send lands', async () => {
    const send = vi.spyOn(wechatApi, 'sendText').mockResolvedValue(intent('accepted'))
    await mountAndSelect()
    expect(lastHumanAt(ACCOUNT, THREAD)).toBeNull()

    const button = buttonByText('发送')
    expect(button).toBeTruthy()
    expect(button?.disabled).toBe(false)
    await act(async () => {
      button?.click()
    })
    await settle()

    expect(send).toHaveBeenCalledWith(ACCOUNT, THREAD, '人工写好的回复')
    expect(lastHumanAt(ACCOUNT, THREAD)).not.toBeNull()
    expect(loadSupport(ACCOUNT).threads[THREAD].draftState).toBe('sent')
  })

  it('records lastHumanAt when acceptance only shows up in the poll', async () => {
    vi.spyOn(wechatApi, 'sendText').mockResolvedValue(intent('queued'))
    vi.spyOn(wechatApi, 'getSend').mockResolvedValue(intent('accepted'))
    await mountAndSelect()

    const button = buttonByText('发送')
    await act(async () => {
      button?.click()
    })
    // The first poll is scheduled 150 ms out; the fake clock hands it over.
    await vi.advanceTimersByTimeAsync(150)
    await settle()

    expect(lastHumanAt(ACCOUNT, THREAD)).not.toBeNull()
  })

  it('leaves the pause untouched when the send failed', async () => {
    vi.spyOn(wechatApi, 'sendText').mockResolvedValue(intent('failed'))
    await mountAndSelect()

    const button = buttonByText('发送')
    await act(async () => {
      button?.click()
    })
    await settle()

    expect(lastHumanAt(ACCOUNT, THREAD)).toBeNull()
  })
})
