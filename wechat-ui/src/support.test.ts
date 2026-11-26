import { beforeEach, describe, expect, it } from 'vitest'
import {
  DEFAULT_SUPPORT_PROMPT,
  SUPPORT_CONTEXT_MAX_CHARS,
  SUPPORT_CONTEXT_MAX_MESSAGES,
  aiConfigured,
  badgeText,
  buildDraftMessages,
  canGenerate,
  canReturnToAi,
  canSend,
  draftDeltaDone,
  draftFailed,
  draftNeedsReview,
  draftSendCancelled,
  draftSendFailed,
  draftSending,
  draftSent,
  draftStarted,
  draftStopped,
  effectivePrompt,
  getSupportSnapshot,
  isAiNotConfigured,
  loadSupport,
  markThread,
  noteIncoming,
  noteSupportIncoming,
  pendingCount,
  recoverStaleSupport,
  removeSupportThread,
  returnToAi,
  supportEligible,
  supportStatus,
  supportStorageKey,
  subscribeSupport,
  takeoverThread,
  unmarkThread,
  updateSupportAccount,
  updateSupportThread,
  type SupportAccountRecord,
  type SupportThreadRecord,
} from './support'
import type { Message, Thread } from './types'

const ACCOUNT = 'account-1'
const OTHER_ACCOUNT = 'account-2'

function thread(patch: Partial<Thread> = {}): Thread {
  return {
    id: 'thread-1',
    accountId: ACCOUNT,
    peerId: 'peer-1',
    kind: 'direct',
    displayName: 'Peer One',
    unreadCount: 0,
    readStateVersion: 'v1',
    lastMessage: null,
    avatarMembers: [],
    ...patch,
  }
}

function message(patch: Partial<Message> = {}): Message {
  return {
    id: 'msg-1',
    accountId: ACCOUNT,
    threadId: 'thread-1',
    serverId: null,
    senderId: null,
    type: 1,
    direction: 'incoming',
    body: 'hello',
    createdAt: '2026-01-01T00:00:00.000Z',
    version: 'v1',
    ...patch,
  }
}

function accountWith(threads: Record<string, SupportThreadRecord>): SupportAccountRecord {
  return { version: 1, defaultPrompt: '', threads }
}

beforeEach(() => {
  window.localStorage.clear()
})

describe('support storage (D1: every write merges)', () => {
  it('D1-a keeps the account prompt when a thread draft is written', () => {
    updateSupportAccount(ACCOUNT, { defaultPrompt: '账号默认提示词' })
    updateSupportThread(ACCOUNT, 'thread-1', { draft: '草稿内容', draftState: 'ready' })

    const loaded = loadSupport(ACCOUNT)
    expect(loaded.defaultPrompt).toBe('账号默认提示词')
    expect(loaded.threads['thread-1'].draft).toBe('草稿内容')
    expect(loaded.threads['thread-1'].draftState).toBe('ready')
  })

  it('D1-b removing a thread keeps the account prompt and drops only that thread', () => {
    updateSupportAccount(ACCOUNT, { defaultPrompt: '账号默认提示词' })
    updateSupportThread(ACCOUNT, 'thread-1', { marked: true, promptOverride: '会话覆盖' })
    updateSupportThread(ACCOUNT, 'thread-2', { marked: true, draft: '别的会话' })

    removeSupportThread(ACCOUNT, 'thread-1')

    const loaded = loadSupport(ACCOUNT)
    expect(loaded.defaultPrompt).toBe('账号默认提示词')
    expect(loaded.threads['thread-1']).toBeUndefined()
    expect(loaded.threads['thread-2'].draft).toBe('别的会话')
  })

  it('D1-c thread updates do not overwrite each other', () => {
    updateSupportThread(ACCOUNT, 'thread-1', { marked: true, draft: '一号草稿' })
    updateSupportThread(ACCOUNT, 'thread-2', { marked: true, mode: 'human' })

    const loaded = loadSupport(ACCOUNT)
    expect(loaded.threads['thread-1'].draft).toBe('一号草稿')
    expect(loaded.threads['thread-1'].mode).toBe('ai')
    expect(loaded.threads['thread-2'].mode).toBe('human')
    expect(loaded.threads['thread-2'].draft).toBe('')
  })

  it('D1-d keeps a prompt override through a draft edit and a reload', () => {
    updateSupportAccount(ACCOUNT, { defaultPrompt: '账号默认' })
    updateSupportThread(ACCOUNT, 'thread-1', { marked: true, promptOverride: '会话覆盖' })
    updateSupportThread(ACCOUNT, 'thread-1', { draft: '新草稿', draftState: 'ready' })

    const loaded = loadSupport(ACCOUNT)
    expect(loaded.defaultPrompt).toBe('账号默认')
    expect(loaded.threads['thread-1'].promptOverride).toBe('会话覆盖')
    expect(loaded.threads['thread-1'].draft).toBe('新草稿')
  })

  it('D1-e cancel-unmark keeps the account prompt and drops only the session override', () => {
    updateSupportAccount(ACCOUNT, { defaultPrompt: '账号默认' })
    updateSupportThread(ACCOUNT, 'thread-1', { marked: true, promptOverride: '会话覆盖' })

    removeSupportThread(ACCOUNT, 'thread-1')

    const loaded = loadSupport(ACCOUNT)
    expect(loaded.defaultPrompt).toBe('账号默认')
    expect(loaded.threads['thread-1']).toBeUndefined()
  })

  it('isolates accounts and reads a corrupt value without throwing', () => {
    updateSupportThread(ACCOUNT, 'thread-1', { draft: '一号账号' })
    updateSupportThread(OTHER_ACCOUNT, 'thread-2', { draft: '二号账号' })

    expect(loadSupport(ACCOUNT).threads['thread-1'].draft).toBe('一号账号')
    expect(loadSupport(ACCOUNT).threads['thread-2']).toBeUndefined()
    expect(loadSupport(OTHER_ACCOUNT).threads['thread-2'].draft).toBe('二号账号')
    expect(loadSupport(OTHER_ACCOUNT).threads['thread-1']).toBeUndefined()

    window.localStorage.setItem(supportStorageKey('broken'), '{not json')
    expect(loadSupport('broken')).toEqual({ version: 1, defaultPrompt: '', threads: {} })
  })

  it('fills missing fields and drops malformed thread entries', () => {
    window.localStorage.setItem(
      supportStorageKey(ACCOUNT),
      JSON.stringify({
        version: 1,
        defaultPrompt: 7,
        threads: {
          good: { marked: 'yes', mode: 'unknown', draftState: 'nonsense' },
          bad: 'not an object',
        },
      }),
    )
    const loaded = loadSupport(ACCOUNT)
    expect(loaded.defaultPrompt).toBe('')
    expect(loaded.threads.good).toEqual({
      marked: false,
      mode: 'ai',
      pendingSince: null,
      lastSeenMessageId: null,
      promptOverride: null,
      draft: '',
      draftState: 'idle',
      draftError: '',
      draftFailure: '',
      updatedAt: 0,
    })
    expect(loaded.threads.bad).toBeUndefined()
  })

  it('keeps a stable snapshot until the stored bytes change', () => {
    const first = getSupportSnapshot(ACCOUNT)
    expect(getSupportSnapshot(ACCOUNT)).toBe(first)

    updateSupportAccount(ACCOUNT, { defaultPrompt: '新提示词' })
    const second = getSupportSnapshot(ACCOUNT)
    expect(second).not.toBe(first)
    expect(second.defaultPrompt).toBe('新提示词')
  })

  it('notifies subscribers after a write', () => {
    let calls = 0
    const unsubscribe = subscribeSupport(() => { calls += 1 })
    updateSupportThread(ACCOUNT, 'thread-1', { marked: true })
    expect(calls).toBeGreaterThan(0)
    unsubscribe()
  })
})

describe('support status machine', () => {
  it('marks, notes an incoming message and counts pending', () => {
    const marked = markThread(null, 'thread-1')
    expect(marked.marked).toBe(true)
    expect(marked.mode).toBe('ai')
    expect(supportStatus(marked)).toBe('ai')

    const waiting = noteIncoming(marked, 'msg-2')
    expect(waiting.lastSeenMessageId).toBeNull()
    expect(waiting.pendingSince).not.toBeNull()
    expect(supportStatus(waiting)).toBe('pending')
    expect(pendingCount(accountWith({ 'thread-1': waiting }))).toBe(1)
  })

  it('takes over without creating or losing the existing draft', () => {
    const marked = noteIncoming(markThread(null, 'thread-1'), 'msg-2')
    const empty = takeoverThread(marked)
    expect(empty.mode).toBe('human')
    expect(empty.pendingSince).toBeNull()
    expect(empty.draft).toBe('')
    expect(supportStatus(empty)).toBe('human')
    expect(pendingCount(accountWith({ 'thread-1': empty }))).toBe(0)

    const withDraft = takeoverThread({ ...marked, draft: '接管前的草稿', draftState: 'ready' })
    expect(withDraft.draft).toBe('接管前的草稿')
    expect(withDraft.draftState).toBe('ready')
  })

  it('refuses to return to AI with an unsent draft or an uncertain send', () => {
    const human = takeoverThread(noteIncoming(markThread(null, 'thread-1'), 'msg-2'))

    const withDraft: SupportThreadRecord = { ...human, draft: '还没发', draftState: 'ready' }
    expect(canReturnToAi(withDraft)).toBe(false)
    expect(returnToAi(withDraft)).toBe(withDraft)

    const stopped: SupportThreadRecord = { ...human, draft: '部分草稿', draftState: 'stopped' }
    expect(canReturnToAi(stopped)).toBe(false)

    const reviewing: SupportThreadRecord = {
      ...human,
      draft: '待确认',
      draftState: 'needs_review',
    }
    expect(canReturnToAi(reviewing)).toBe(false)
    expect(returnToAi(reviewing)).toBe(reviewing)

    const sending: SupportThreadRecord = { ...human, draft: '发送中', draftState: 'sending' }
    expect(canReturnToAi(sending)).toBe(false)

    const clean: SupportThreadRecord = { ...human, draft: '', draftState: 'idle' }
    expect(canReturnToAi(clean)).toBe(true)
    const back = returnToAi(clean)
    expect(back.mode).toBe('ai')
    expect(back.pendingSince).toBeNull()
  })

  it('hands the thread back only after a clean human takeover', () => {
    const human = takeoverThread(markThread(null, 'thread-1'))
    const withDraft: SupportThreadRecord = { ...human, draft: '已人工编辑', draftState: 'ready' }
    const sent = draftSent(withDraft)
    expect(canReturnToAi(sent)).toBe(true)
    expect(pendingCount(accountWith({ 'thread-1': sent }))).toBe(0)
  })

  it('unmark clears the session state and stops counting', () => {
    const waiting = noteIncoming(markThread(null, 'thread-1'), 'msg-2')
    const withExtras: SupportThreadRecord = {
      ...waiting,
      promptOverride: '会话覆盖',
      draft: '草稿',
      draftState: 'ready',
    }
    const cleared = unmarkThread(withExtras)
    expect(cleared.marked).toBe(false)
    expect(cleared.pendingSince).toBeNull()
    expect(cleared.lastSeenMessageId).toBeNull()
    expect(cleared.promptOverride).toBeNull()
    expect(cleared.draft).toBe('')
    expect(cleared.draftState).toBe('idle')
    expect(supportStatus(cleared)).toBeNull()
    expect(pendingCount(accountWith({ 'thread-1': cleared }))).toBe(0)
  })

  it('leaves a human thread untouched when a message arrives', () => {
    const human = takeoverThread(noteIncoming(markThread(null, 'thread-1'), 'msg-2'))
    expect(noteIncoming(human, 'msg-3')).toBe(human)
    expect(pendingCount(accountWith({ 'thread-1': noteIncoming(human, 'msg-3') }))).toBe(0)
  })
})

describe('AI draft outcomes (D2: failure stays AI + pending)', () => {
  it('draftFailed always returns to AI mode with a pending marker', () => {
    const human = takeoverThread(noteIncoming(markThread(null, 'thread-1'), 'msg-2'))
    const failed = draftFailed(human, 'AI 生成失败')

    expect(failed.mode).toBe('ai')
    expect(failed.pendingSince).not.toBeNull()
    expect(failed.draftState).toBe('failed')
    expect(failed.draftError).toBe('AI 生成失败')
    expect(failed.draftFailure).toBe('generation')
    expect(supportStatus(failed)).toBe('pending')
    expect(canReturnToAi(failed)).toBe(false)
  })

  it('stores a structured timeout kind independent of the localized text', () => {
    const human = takeoverThread(noteIncoming(markThread(null, 'thread-1'), 'msg-2'))
    const failed = draftFailed(human, '任意本地化文案', 'timeout')

    expect(failed.mode).toBe('ai')
    expect(failed.pendingSince).not.toBeNull()
    expect(failed.draftState).toBe('failed')
    expect(failed.draftError).toBe('任意本地化文案')
    expect(failed.draftFailure).toBe('timeout')
    expect(supportStatus(failed)).toBe('pending')
  })

  it('clears the failure kind when the draft or send moves on', () => {
    const failed = draftFailed(markThread(null, 'thread-1'), '失败', 'timeout')

    expect(draftStarted(failed).draftFailure).toBe('')
    expect(draftDeltaDone(failed, '草稿').draftFailure).toBe('')
    expect(draftStopped(failed, '半截').draftFailure).toBe('')
    expect(draftNeedsReview(failed, '待确认').draftFailure).toBe('')
    expect(draftSendFailed(failed, '发送失败').draftFailure).toBe('')
    expect(draftSent(failed).draftFailure).toBe('')
  })

  it('defaults an old stored record without the failure kind to an empty value', () => {
    window.localStorage.setItem(
      supportStorageKey(ACCOUNT),
      JSON.stringify({
        version: 1,
        defaultPrompt: '',
        threads: {
          legacy: { marked: true, mode: 'ai', draftState: 'failed', draftError: 'AI 响应超时' },
        },
      }),
    )

    const record = loadSupport(ACCOUNT).threads.legacy
    expect(record.draftFailure).toBe('')
    expect(record.draftState).toBe('failed')
  })

  it('a stored human record turns into AI + pending after a failure', () => {
    updateSupportThread(ACCOUNT, 'thread-1', {
      marked: true,
      mode: 'human',
      draft: '接管前草稿',
      draftState: 'ready',
    })
    const stored = loadSupport(ACCOUNT).threads['thread-1']
    updateSupportThread(ACCOUNT, 'thread-1', draftFailed(stored, 'AI 响应超时'))

    const after = loadSupport(ACCOUNT).threads['thread-1']
    expect(after.mode).toBe('ai')
    expect(after.pendingSince).not.toBeNull()
    expect(after.draftState).toBe('failed')
    expect(supportStatus(after)).toBe('pending')
  })

  it('a stopped draft keeps its partial text and does not auto-resend', () => {
    let record = draftStarted(markThread(null, 'thread-1'))
    expect(record.draftState).toBe('streaming')
    record = draftDeltaDone(record, '半句话')
    record = draftStopped(record, '半句话')
    expect(record.draft).toBe('半句话')
    expect(record.draftState).toBe('stopped')
    expect(record.mode).toBe('ai')
  })

  it('a ready draft waits for a human', () => {
    const ready = draftDeltaDone(draftStarted(markThread(null, 'thread-1')), '完整草稿')
    expect(ready.draftState).toBe('ready')
    expect(ready.draft).toBe('完整草稿')
    expect(supportStatus(ready)).toBe('pending')
    expect(canSend(ready, false)).toBe(true)
    expect(canSend(ready, true)).toBe(false)
  })

  it('sending and unknown outcomes keep human ownership', () => {
    const ready = draftDeltaDone(draftStarted(markThread(null, 'thread-1')), '草稿')

    const sending = draftSending(ready)
    expect(sending.mode).toBe('human')
    expect(sending.draftState).toBe('sending')
    expect(canSend(sending, false)).toBe(false)

    const review = draftNeedsReview(sending, '发送结果待确认')
    expect(review.mode).toBe('human')
    expect(review.draftState).toBe('needs_review')
    expect(review.draft).toBe('草稿')
    expect(canReturnToAi(review)).toBe(false)

    const sent = draftSent(review)
    expect(sent.mode).toBe('human')
    expect(sent.draft).toBe('')
    expect(sent.draftState).toBe('sent')
    expect(sent.pendingSince).toBeNull()
  })

  it('a send failure keeps the draft and restores the pre-send mode', () => {
    const ready = draftDeltaDone(draftStarted(markThread(null, 'thread-1')), '待发送草稿')
    const sending = draftSending(ready)
    expect(sending.mode).toBe('human')

    const failed = draftSendFailed(sending, '发送失败，请稍后重试。', 'ai')
    expect(failed.mode).toBe('ai')
    expect(failed.pendingSince).not.toBeNull()
    expect(failed.draftState).toBe('send_failed')
    expect(failed.draft).toBe('待发送草稿')
    expect(failed.draftError).toBe('发送失败，请稍后重试。')
    expect(canSend(failed, false)).toBe(true)

    const cancelled = draftSendCancelled(sending, 'human')
    expect(cancelled.mode).toBe('human')
    expect(cancelled.draftState).toBe('cancelled')
    expect(cancelled.draft).toBe('待发送草稿')
    expect(cancelled.pendingSince).toBeNull()
  })

  it('an unknown send outcome locks the draft and blocks returning to AI', () => {
    const ready = draftDeltaDone(draftStarted(markThread(null, 'thread-1')), '不确定的草稿')
    const review = draftNeedsReview(draftSending(ready), '发送结果待确认，请检查聊天记录')
    expect(review.mode).toBe('human')
    expect(review.draftState).toBe('needs_review')
    expect(review.draft).toBe('不确定的草稿')
    expect(canSend(review, false)).toBe(false)
    expect(canReturnToAi(review)).toBe(false)
    expect(pendingCount(accountWith({ 'thread-1': review }))).toBe(0)
  })
})

describe('noteSupportIncoming', () => {
  it('only updates marked AI threads and persists pending', () => {
    updateSupportThread(ACCOUNT, 'thread-1', { marked: true, mode: 'ai' })
    updateSupportThread(ACCOUNT, 'thread-2', { marked: true, mode: 'human' })
    updateSupportThread(ACCOUNT, 'thread-3', { marked: false })

    expect(noteSupportIncoming(ACCOUNT, 'thread-1', 'msg-1')).toBe(true)
    expect(noteSupportIncoming(ACCOUNT, 'thread-2', 'msg-2')).toBe(false)
    expect(noteSupportIncoming(ACCOUNT, 'thread-3', 'msg-3')).toBe(false)
    expect(noteSupportIncoming(ACCOUNT, 'missing', 'msg-4')).toBe(false)

    const loaded = loadSupport(ACCOUNT)
    expect(loaded.threads['thread-1'].pendingSince).not.toBeNull()
    expect(loaded.threads['thread-2'].pendingSince).toBeNull()
    expect(loaded.threads['thread-3'].pendingSince).toBeNull()
    expect(pendingCount(loaded)).toBe(1)
  })
})

describe('supportEligible', () => {
  const account = { ownUsername: 'wxid_self' }

  it('rejects groups, system chats and the account itself', () => {
    expect(supportEligible(thread({ kind: 'group' }), account)).toBe(false)
    expect(supportEligible(thread({ kind: 'system' }), account)).toBe(false)
    expect(supportEligible(thread({ peerId: 'wxid_self' }), account)).toBe(false)
  })

  it('accepts direct chats including gh_ and @openim peers', () => {
    expect(supportEligible(thread(), account)).toBe(true)
    expect(supportEligible(thread({ peerId: 'gh_abcd' }), account)).toBe(true)
    expect(supportEligible(thread({ peerId: 'kf@openim' }), account)).toBe(true)
  })
})

describe('effectivePrompt', () => {
  it('prefers the thread override, then the account default, then the built-in', () => {
    const override = {
      version: 1 as const,
      defaultPrompt: '账号默认',
      threads: { t1: { ...markThread(null, 't1'), promptOverride: '会话覆盖' } },
    }
    expect(effectivePrompt(override, 't1')).toBe('会话覆盖')
    expect(effectivePrompt({ ...override, threads: {} }, 't1')).toBe('账号默认')
    expect(effectivePrompt(null, 't1')).toBe(DEFAULT_SUPPORT_PROMPT)
  })
})

describe('buildDraftMessages', () => {
  it('puts the system prompt first and maps directions', () => {
    const result = buildDraftMessages({
      systemPrompt: '你是客服',
      messages: [
        message({ id: 'm1', direction: 'incoming', body: '你好' }),
        message({ id: 'm2', direction: 'outgoing', body: '您好，请问有什么可以帮您？', createdAt: '2026-01-01T00:00:01.000Z' }),
        message({ id: 'm3', direction: 'incoming', body: '我想咨询', createdAt: '2026-01-01T00:00:02.000Z' }),
      ],
    })
    expect(result).toEqual([
      { role: 'system', content: '你是客服' },
      { role: 'user', content: '你好' },
      { role: 'assistant', content: '您好，请问有什么可以帮您？' },
      { role: 'user', content: '我想咨询' },
    ])
  })

  it('never truncates or moves the system prompt', () => {
    const systemPrompt = 'S'.repeat(SUPPORT_CONTEXT_MAX_CHARS + 500)
    const result = buildDraftMessages({ systemPrompt, messages: [message({ body: 'hi' })] })
    expect(result[0]).toEqual({ role: 'system', content: systemPrompt })
    expect(result[0].content.length).toBe(SUPPORT_CONTEXT_MAX_CHARS + 500)
  })

  it('replaces non-text messages with placeholders and skips unknown directions', () => {
    const result = buildDraftMessages({
      systemPrompt: 'sys',
      messages: [
        message({ id: 'm1', type: 3, direction: 'incoming', body: '<xml>raw</xml>' }),
        message({ id: 'm2', type: 34, direction: 'outgoing', body: '<voice>' }),
        message({ id: 'm3', type: 49, direction: 'incoming', body: '<appmsg>' }),
        message({ id: 'm4', type: 1, direction: null, body: 'ignored' }),
        message({ id: 'm5', type: 1, direction: 'other', body: 'also ignored' }),
      ],
    })
    expect(result.slice(1)).toEqual([
      { role: 'user', content: '[图片]' },
      { role: 'assistant', content: '[语音]' },
      { role: 'user', content: '[消息]' },
    ])
  })

  it('keeps the newest 20 messages', () => {
    const messages = Array.from({ length: 25 }, (_, index) => message({
      id: `m${index}`,
      direction: 'outgoing',
      body: `msg-${index}`,
      createdAt: new Date(Date.UTC(2026, 0, 1, 0, 0, index)).toISOString(),
    }))
    const result = buildDraftMessages({ systemPrompt: 'sys', messages })
    expect(result).toHaveLength(SUPPORT_CONTEXT_MAX_MESSAGES + 1)
    expect(result[1].content).toBe('msg-5')
    expect(result[result.length - 1].content).toBe('msg-24')
  })

  it('stops at 8000 characters while keeping the newest message', () => {
    const messages = Array.from({ length: 10 }, (_, index) => message({
      id: `big-${index}`,
      direction: 'outgoing',
      body: 'x'.repeat(1000),
      createdAt: new Date(Date.UTC(2026, 0, 1, 0, 0, index)).toISOString(),
    }))
    messages.push(message({
      id: 'latest',
      direction: 'incoming',
      body: 'c'.repeat(10),
      createdAt: new Date(Date.UTC(2026, 0, 1, 0, 0, 10)).toISOString(),
    }))

    const result = buildDraftMessages({ systemPrompt: 'sys', messages })
    const history = result.slice(1)
    // 10 chars + seven 1000-char messages = 7010; the next one would cross 8000.
    expect(history).toHaveLength(8)
    expect(history.reduce((sum, item) => sum + item.content.length, 0)).toBe(7010)
    expect(history[history.length - 1]).toEqual({ role: 'user', content: 'c'.repeat(10) })
  })

  it('ends with the latest customer message without duplicating it', () => {
    const result = buildDraftMessages({
      systemPrompt: 'sys',
      messages: [
        message({ id: 'c1', direction: 'incoming', body: '第一问', createdAt: '2026-01-01T00:00:00.000Z' }),
        message({ id: 'a1', direction: 'outgoing', body: '第一答', createdAt: '2026-01-01T00:00:01.000Z' }),
        message({ id: 'c2', direction: 'incoming', body: '第二问', createdAt: '2026-01-01T00:00:02.000Z' }),
        message({ id: 'a2', direction: 'outgoing', body: '第二答', createdAt: '2026-01-01T00:00:03.000Z' }),
      ],
    })
    expect(result[result.length - 1]).toEqual({ role: 'user', content: '第二问' })
    expect(result.filter(item => item.content === '第二问')).toHaveLength(1)
  })

  it('appends the latest customer message when the window starts after it', () => {
    const messages = [
      message({ id: 'old-customer', direction: 'incoming', body: '很旧的问题', createdAt: '2026-01-01T00:00:00.000Z' }),
    ]
    for (let index = 0; index < 24; index += 1) {
      messages.push(message({
        id: `out-${index}`,
        direction: 'outgoing',
        body: `回复 ${index}`,
        createdAt: new Date(Date.UTC(2026, 0, 1, 0, 0, index + 1)).toISOString(),
      }))
    }
    const result = buildDraftMessages({ systemPrompt: 'sys', messages })
    expect(result[result.length - 1]).toEqual({ role: 'user', content: '很旧的问题' })
    expect(result.filter(item => item.content === '很旧的问题')).toHaveLength(1)
  })
})

describe('AI configuration detection', () => {
  it('isAiNotConfigured trusts only the error code, never the status', () => {
    expect(isAiNotConfigured({ code: 'ai_not_configured', status: 500 })).toBe(true)
    expect(isAiNotConfigured({ code: 'ai_upstream_error', status: 500 })).toBe(false)
    // A bare 500 says nothing about the configuration.
    expect(isAiNotConfigured({ status: 500 })).toBe(false)
    expect(isAiNotConfigured({ code: 'ai_not_configured' })).toBe(true)
    expect(isAiNotConfigured(new Error('ai_not_configured'))).toBe(false)
    expect(isAiNotConfigured(null)).toBe(false)
    expect(isAiNotConfigured(undefined)).toBe(false)
  })

  it('requires a base URL, a stored key and at least one model', () => {
    expect(aiConfigured(null)).toBe(false)
    expect(aiConfigured({ baseUrl: 'https://api.example.com/v1', keyConfigured: true, models: ['m'] })).toBe(true)
    expect(aiConfigured({ baseUrl: 'https://api.example.com/v1', keyConfigured: true, model: 'm', models: [] })).toBe(true)
    expect(aiConfigured({ baseUrl: 'https://api.example.com/v1', keyConfigured: false, models: ['m'] })).toBe(false)
    expect(aiConfigured({ baseUrl: '', keyConfigured: true, models: ['m'] })).toBe(false)
    expect(aiConfigured({ baseUrl: 'https://api.example.com/v1', keyConfigured: true, models: [] })).toBe(false)
  })
})

describe('generation and send eligibility', () => {
  const readyConfig = { configured: true }

  it('canGenerate needs a marked AI thread with no active generation, send or review', () => {
    const marked = markThread(null, 'thread-1')
    expect(canGenerate(marked, readyConfig)).toBe(true)
    expect(canGenerate(marked, { configured: false })).toBe(false)
    expect(canGenerate({ ...marked, marked: false }, readyConfig)).toBe(false)
    expect(canGenerate({ ...marked, mode: 'human' }, readyConfig)).toBe(false)
    expect(canGenerate({ ...marked, draftState: 'streaming' }, readyConfig)).toBe(false)
    expect(canGenerate({ ...marked, draftState: 'sending' }, readyConfig)).toBe(false)
    expect(canGenerate({ ...marked, draftState: 'needs_review' }, readyConfig)).toBe(false)
    // A failed or stopped draft can be generated again by hand.
    expect(canGenerate({ ...marked, draftState: 'failed' }, readyConfig)).toBe(true)
    expect(canGenerate({ ...marked, draftState: 'stopped' }, readyConfig)).toBe(true)
  })

  it('canSend needs text, no active send and no global send denial', () => {
    const ready = draftDeltaDone(draftStarted(markThread(null, 'thread-1')), '草稿')
    expect(canSend(ready, false)).toBe(true)
    expect(canSend(ready, true)).toBe(false)
    expect(canSend({ ...ready, draft: '   ' }, false)).toBe(false)
    expect(canSend({ ...ready, draft: '' }, false)).toBe(false)
    expect(canSend({ ...ready, draftState: 'sending' }, false)).toBe(false)
    expect(canSend({ ...ready, draftState: 'needs_review' }, false)).toBe(false)
    expect(canSend(null, false)).toBe(false)
  })
})

describe('buildDraftMessages with the effective prompt', () => {
  it('uses the thread override as the system prompt', () => {
    const account: SupportAccountRecord = {
      version: 1,
      defaultPrompt: '账号默认',
      threads: {
        t1: { ...markThread(null, 't1'), promptOverride: '会话覆盖' },
        t2: { ...markThread(null, 't2') },
      },
    }

    const overridden = buildDraftMessages({
      systemPrompt: effectivePrompt(account, 't1'),
      messages: [message({ body: '客户问题' })],
    })
    expect(overridden[0]).toEqual({ role: 'system', content: '会话覆盖' })

    const inherited = buildDraftMessages({
      systemPrompt: effectivePrompt(account, 't2'),
      messages: [message({ body: '客户问题' })],
    })
    expect(inherited[0]).toEqual({ role: 'system', content: '账号默认' })
  })
})

describe('recoverStaleSupport', () => {
  it('turns an abandoned generation into a stopped draft and keeps its text', () => {
    updateSupportThread(ACCOUNT, 'thread-1', {
      marked: true,
      mode: 'ai',
      draft: '半截回复',
      draftState: 'streaming',
      pendingSince: null,
    })

    const record = recoverStaleSupport(ACCOUNT).threads['thread-1']
    expect(record.draftState).toBe('stopped')
    expect(record.draft).toBe('半截回复')
    expect(record.pendingSince).not.toBeNull()
    expect(record.mode).toBe('ai')
    // The partial text can be edited or regenerated, never resent automatically.
    expect(canGenerate(record, { configured: true })).toBe(true)
  })

  it('marks an interrupted send as needs_review and keeps it un-resendable', () => {
    updateSupportThread(ACCOUNT, 'thread-1', {
      marked: true,
      mode: 'human',
      draft: '已发出的回复',
      draftState: 'sending',
    })

    const record = recoverStaleSupport(ACCOUNT).threads['thread-1']
    expect(record.draftState).toBe('needs_review')
    expect(record.draft).toBe('已发出的回复')
    expect(record.draftError).toContain('发送结果待确认')
    expect(canReturnToAi(record)).toBe(false)
    expect(canSend(record, false)).toBe(false)
  })

  it('leaves ready and human records untouched and does not notify when nothing changed', () => {
    updateSupportThread(ACCOUNT, 'thread-1', { marked: true, mode: 'ai', draft: '就绪', draftState: 'ready' })
    updateSupportThread(ACCOUNT, 'thread-2', { marked: true, mode: 'human', draft: '', draftState: 'idle' })
    const before = loadSupport(ACCOUNT)
    let calls = 0
    const unsubscribe = subscribeSupport(() => { calls += 1 })

    const recovered = recoverStaleSupport(ACCOUNT)
    unsubscribe()

    expect(calls).toBe(0)
    expect(recovered.threads['thread-1'].draftState).toBe('ready')
    expect(recovered.threads['thread-2'].mode).toBe('human')
    expect(recovered.threads['thread-1'].updatedAt).toBe(before.threads['thread-1'].updatedAt)
    expect(recovered.threads['thread-2'].updatedAt).toBe(before.threads['thread-2'].updatedAt)
  })

  it('recovers only the requested account', () => {
    updateSupportThread(ACCOUNT, 'thread-1', { marked: true, mode: 'ai', draft: '甲', draftState: 'streaming' })
    updateSupportThread(OTHER_ACCOUNT, 'thread-2', { marked: true, mode: 'ai', draft: '乙', draftState: 'streaming' })

    recoverStaleSupport(ACCOUNT)

    expect(loadSupport(ACCOUNT).threads['thread-1'].draftState).toBe('stopped')
    expect(loadSupport(OTHER_ACCOUNT).threads['thread-2'].draftState).toBe('streaming')
  })

  it('is idempotent: a second call finds nothing stale and writes nothing', () => {
    updateSupportThread(ACCOUNT, 'thread-1', { marked: true, mode: 'ai', draft: '半截', draftState: 'streaming' })
    let calls = 0
    const unsubscribe = subscribeSupport(() => { calls += 1 })

    recoverStaleSupport(ACCOUNT)
    recoverStaleSupport(ACCOUNT)
    unsubscribe()

    expect(calls).toBe(1)
    expect(loadSupport(ACCOUNT).threads['thread-1'].draftState).toBe('stopped')
  })
})

describe('badgeText', () => {
  it('caps counts above 99', () => {
    expect(badgeText(0)).toBe('0')
    expect(badgeText(99)).toBe('99')
    expect(badgeText(100)).toBe('99+')
    expect(badgeText(105)).toBe('99+')
  })
})