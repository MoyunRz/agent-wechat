// Scroll anchor of the forwarded-history viewer (V09). A same-id body update
// changes the DOM height, and the browser emits a scroll event for the new
// layout. That event must not be mistaken for the reader's own scroll: the
// viewer restores the offset captured before the commit and clamps it.

import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { initialState, setMessages, store } from '../store/state'
import type { LocalMessage } from '../types'
import HistoryViewer from './HistoryViewer'

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

const NORMAL_BODY = '[Chat History] 周末山路计划\n林澈：集合点改到北坡入口。\n夏以南：第二队从山脊线走。'
const LONGER_BODY = `${NORMAL_BODY}\n林澈：北坡的风比山下大，带一件外套。\n夏以南：第二队会在山脊线等第一队。\n林澈：收到，手台保持开机。`
const SHORTER_BODY = '[Chat History] 周末山路计划\n林澈：集合点改到北坡入口。'

function historyMessage(body: string): LocalMessage {
  return {
    id: 'm-1',
    accountId: 'account-1',
    threadId: 'thread-1',
    serverId: 'srv-1',
    senderId: 'wxid_peer',
    type: 49,
    appMessageType: 19,
    direction: 'incoming',
    body,
    createdAt: '2026-11-24T10:00:00.000Z',
    version: 'v1',
  }
}

function resetStore(): void {
  store.setState(() => ({
    session: { ...initialState.session },
    threads: { ...initialState.threads, contactNames: new Map(), friendNames: new Set(), readAt: {} },
    messages: { ...initialState.messages, mediaByMessage: {}, attachments: [], searchResults: [] },
    ui: { ...initialState.ui, toasts: [] },
  }))
}

describe('HistoryViewer scroll anchor (V09)', () => {
  let root: Root | null = null
  let container: HTMLDivElement

  beforeEach(() => {
    resetStore()
    container = document.createElement('div')
    document.body.appendChild(container)
    setMessages({
      items: [historyMessage(NORMAL_BODY)],
      historyViewer: { messageId: 'm-1', source: 'message' },
    })
  })

  afterEach(() => {
    if (root)
      act(() => root?.unmount())
    root = null
    container.remove()
    resetStore()
  })

  function mount(): HTMLDivElement {
    root = createRoot(container)
    act(() => {
      root?.render(<HistoryViewer onClose={() => undefined} />)
    })
    const body = container.querySelector<HTMLDivElement>('.history-viewer-body')
    if (!body)
      throw new Error('history viewer body did not render')
    return body
  }

  function setBox(body: HTMLDivElement, height: number): void {
    Object.defineProperty(body, 'clientHeight', { configurable: true, get: () => 300 })
    Object.defineProperty(body, 'scrollHeight', { configurable: true, get: () => height })
  }

  it('keeps the reader position when a layout scroll fires during a same-id update', () => {
    const body = mount()
    setBox(body, 1000)
    // The reader scrolled to 240 before the message body changed.
    body.scrollTop = 240
    act(() => {
      body.dispatchEvent(new Event('scroll'))
    })

    // On the first measurement after the update the taller layout resets the
    // DOM scroll offset and emits the browser's own scroll event.
    let measured = 0
    Object.defineProperty(body, 'scrollHeight', {
      configurable: true,
      get() {
        measured += 1
        if (measured === 1) {
          body.scrollTop = 0
          body.dispatchEvent(new Event('scroll'))
        }
        return 2000
      },
    })

    act(() => {
      setMessages({ items: [historyMessage(LONGER_BODY)] })
    })

    expect(body.scrollTop).toBe(240)
  })

  it('clamps the kept position to the new maximum when the body gets shorter', () => {
    const body = mount()
    setBox(body, 1000)
    body.scrollTop = 240
    act(() => {
      body.dispatchEvent(new Event('scroll'))
    })

    act(() => {
      setMessages({ items: [historyMessage(LONGER_BODY)] })
    })
    expect(body.scrollTop).toBe(240)

    // 400px of content with a 300px viewport leaves at most 100px to scroll.
    setBox(body, 400)
    act(() => {
      setMessages({ items: [historyMessage(SHORTER_BODY)] })
    })

    expect(body.scrollTop).toBe(100)
  })
})
