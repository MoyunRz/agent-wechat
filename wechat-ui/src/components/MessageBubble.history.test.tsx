// Rendered markup for the forwarded-history card and quote variants. The
// stores and daemon are never called: rendering proves which controls the
// bubble offers, and that a Channels quote cannot trigger media work.

import { renderToStaticMarkup } from 'react-dom/server'
import { describe, expect, it } from 'vitest'
import type { AccountSummary, LocalMessage, QuoteReference, Thread } from '../types'
import MessageBubble from './MessageBubble'

const NORMAL_BODY = '[Chat History] 周末山路计划\n林澈：集合点改到北坡入口。\n夏以南：第二队从山脊线走。'
const UNAVAILABLE_BODY = '[Chat History] 群聊的聊天记录\n[Chat History unavailable]'

const thread: Thread = {
  id: 'thread-1',
  accountId: 'account-1',
  peerId: 'room-1@chatroom',
  kind: 'group',
  displayName: '周末山路计划',
  unreadCount: 0,
  readStateVersion: 'v1',
}

const account: AccountSummary = {
  id: 'account-1',
  alias: null,
  authenticated: true,
  connection: 'online',
  ownUsername: 'wxid_self',
}

function message(patch: Partial<LocalMessage> = {}): LocalMessage {
  return {
    id: 'm-1',
    accountId: 'account-1',
    threadId: 'thread-1',
    serverId: null,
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

function quote(patch: Partial<QuoteReference> = {}): QuoteReference {
  return {
    serverId: 'srv-quoted',
    type: 1,
    ...patch,
  }
}

function markup(item: LocalMessage): string {
  return renderToStaticMarkup(<MessageBubble message={item} thread={thread} account={account} />)
}

describe('forwarded history card markup (V08)', () => {
  it('shows one title, a preview and the viewer button without the raw marker', () => {
    const html = markup(message())

    expect(html).toContain('周末山路计划')
    expect(html).toContain('林澈：集合点改到北坡入口。')
    expect(html).toContain('查看聊天记录')
    expect(html).toContain('data-history-trigger="m-1:card"')
    expect(html).not.toContain('[Chat History]')
    expect(html).not.toContain('[Chat History unavailable]')
  })

  it('shows the unavailable state for an unexpanded 40 stub and offers no viewer', () => {
    const html = markup(message({ appMessageType: 40, body: UNAVAILABLE_BODY }))

    expect(html).toContain('聊天记录暂不可用')
    expect(html).not.toContain('查看聊天记录')
    expect(html).not.toContain('data-history-trigger')
    expect(html).not.toContain('[Chat History')
  })

  it('keeps ordinary text out of the card', () => {
    const html = markup(message({ appMessageType: undefined, type: 1, body: '普通文本消息' }))

    expect(html).not.toContain('history-card')
    expect(html).toContain('普通文本消息')
  })
})

describe('Channels quote markup (V12)', () => {
  it('shows the publisher and text with no media, link or video action', () => {
    const html = markup(message({
      type: 1,
      appMessageType: undefined,
      body: '先看阿澈发的路线参考。',
      quote: quote({
        type: 49,
        senderName: '林澈',
        embeddedText: '[Channels video] 北坡步道的秋色记录',
        embeddedLink: {
          title: '北坡步道的秋色记录',
          description: '从北坡入口到山脊观景台。',
          url: 'https://example.invalid/video',
          sourceName: '北坡步道记',
        },
      }),
    }))

    expect(html).toContain('北坡步道记')
    expect(html).toContain('从北坡入口到山脊观景台。')
    expect(html).not.toContain('[Channels')
    expect(html).not.toContain('<img')
    expect(html).not.toContain('<video')
    expect(html).not.toContain('href=')
    expect(html).not.toContain('data-media-trigger')
    expect(html).not.toContain('查看封面')
    expect(html).not.toContain('播放')
  })
})

describe('history quote markup (V13)', () => {
  it('renders a readable preview and one viewer button', () => {
    const html = markup(message({
      type: 1,
      appMessageType: undefined,
      body: '这段讨论可以参考。',
      quote: quote({ type: 19, senderName: '林澈', embeddedText: NORMAL_BODY }),
    }))

    expect(html).toContain('林澈')
    expect(html).toContain('林澈：集合点改到北坡入口。')
    expect(html).toContain('查看聊天记录')
    expect(html).toContain('data-history-trigger="m-1:quote"')
    expect(html).not.toContain('[Chat History]')
    expect(html).not.toContain('href=')
  })

  it('shows the unavailable label and no viewer button without readable text', () => {
    const html = markup(message({
      type: 1,
      appMessageType: undefined,
      body: '这段讨论可以参考。',
      quote: quote({ type: 49, senderName: '林澈', embeddedText: UNAVAILABLE_BODY }),
    }))

    expect(html).toContain('聊天记录暂不可用')
    expect(html).not.toContain('查看聊天记录')
    expect(html).not.toContain('data-history-trigger')
    expect(html).not.toContain('[Chat History')
  })
})
