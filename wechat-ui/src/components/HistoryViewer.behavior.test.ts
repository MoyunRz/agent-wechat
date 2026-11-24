// Same-id updates, the viewer's close decision and the layer order. The
// message store is the only source the viewer reads, so refreshing a message
// replaces its text without adding a second bubble.

import { readFileSync } from 'node:fs'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { historyBodyText, parseHistorySource } from '../history'
import { mergeServerMessages } from '../store/actions/messages'
import { getState, initialState, setMessages, setThreads, store } from '../store/state'
import type { Message, QuoteReference, Thread } from '../types'
import { escapeLayer, historyCloseFocusTarget } from '../ui-layers'

const NORMAL_BODY = '[Chat History] 周末山路计划\n林澈：集合点改到北坡入口。\n夏以南：第二队从山脊线走。'
const UNAVAILABLE_BODY = '[Chat History] 群聊的聊天记录\n[Chat History unavailable]'

function message(patch: Partial<Message> = {}): Message {
  return {
    id: 'm-1',
    accountId: 'account-1',
    threadId: 'thread-1',
    serverId: 'srv-1',
    senderId: 'wxid_peer',
    type: 49,
    appMessageType: 19,
    direction: 'incoming',
    body: NORMAL_BODY,
    createdAt: '2026-11-24T10:00:00.000Z',
    version: 'v1',
    ...patch,
  }
}

function thread(): Thread {
  return {
    id: 'thread-1',
    accountId: 'account-1',
    peerId: 'room-1@chatroom',
    kind: 'group',
    displayName: '周末山路计划',
    unreadCount: 0,
    readStateVersion: 'v1',
  }
}

function quote(patch: Partial<QuoteReference> = {}): QuoteReference {
  return {
    serverId: 'srv-quoted',
    type: 1,
    ...patch,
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

beforeEach(() => {
  window.localStorage.clear()
  resetStore()
  setThreads({ items: [thread()], activeThreadId: 'thread-1' })
})

afterEach(() => {
  resetStore()
  window.localStorage.clear()
})

describe('message.updated for the same id', () => {
  it('replaces the body of one message and keeps a single row', () => {
    setMessages({
      items: [{ ...message(), appMessageType: 40, body: UNAVAILABLE_BODY }],
    })

    const stub = getState().messages.items[0]
    const before = parseHistorySource(stub, 'message')
    expect(before.readable).toBe(false)
    expect(historyBodyText(before)).not.toContain('林澈：集合点改到北坡入口。')

    mergeServerMessages([message({ appMessageType: 19, body: NORMAL_BODY, version: 'v2' })])

    const items = getState().messages.items
    expect(items).toHaveLength(1)
    expect(items[0]?.id).toBe('m-1')
    // The viewer reads the same message id from the store, so its text changes
    // in place and no second bubble or viewer layer is created.
    const after = parseHistorySource(items[0], 'message')
    expect(after.readable).toBe(true)
    expect(after.title).toBe('周末山路计划')
    expect(historyBodyText(after)).toContain('林澈：集合点改到北坡入口。')
    expect(historyBodyText(after)).not.toBe(historyBodyText(before))
  })

  it('updates a history quote from the same message in place', () => {
    setMessages({
      items: [message({
        type: 1,
        appMessageType: undefined,
        body: '这段讨论可以参考。',
        quote: quote({ type: 19, embeddedText: UNAVAILABLE_BODY }),
      })],
    })
    const quoted = getState().messages.items[0]
    expect(parseHistorySource(quoted, 'quote').readable).toBe(false)

    mergeServerMessages([message({
      id: 'm-1',
      type: 1,
      appMessageType: undefined,
      body: '这段讨论可以参考。',
      quote: quote({ type: 19, embeddedText: NORMAL_BODY }),
      version: 'v2',
    })])

    const items = getState().messages.items
    expect(items).toHaveLength(1)
    expect(parseHistorySource(items[0], 'quote').readable).toBe(true)
    expect(historyBodyText(parseHistorySource(items[0], 'quote'))).toContain('夏以南：第二队从山脊线走。')
  })
})

describe('history viewer decisions', () => {
  it('returns focus to the opening control, then to the chat title', () => {
    expect(historyCloseFocusTarget({ triggerConnected: true })).toBe('trigger')
    expect(historyCloseFocusTarget({ triggerConnected: false })).toBe('chat-title')
  })

  it('stacks the history viewer directly under the media viewer for Escape', () => {
    expect(escapeLayer({ mediaViewer: true, historyViewer: true, contactEditor: true, members: true, details: true })).toBe('viewer')
    expect(escapeLayer({ mediaViewer: false, historyViewer: true, contactEditor: true, members: true, details: true })).toBe('history')
    expect(escapeLayer({ mediaViewer: false, historyViewer: false, contactEditor: true, members: true, details: true })).toBe('contact')
  })
})

describe('history component source strings', () => {
  it('never promises a complete original text', () => {
    for (const path of ['./MessageBubble.tsx', './HistoryViewer.tsx']) {
      const text = readFileSync(new URL(path, import.meta.url), 'utf8')
      expect(text).not.toContain('完整原文')
    }
  })
})
