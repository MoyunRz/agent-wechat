import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { refreshSupportAiConfig, resetSupportAiConfig } from './support-ai-config'
import { wechatApi } from './api'
import type { GroupMember, Message, SendIntent } from './types'
import type { SupportRules, SupportRulesDocument } from './support-rules'
import {
  clearGroupLedger,
  groupAutoRuntimeStorageKey,
  installGroupAuto,
  __groupAutoPendingForTests,
} from './support-group-auto'
import { loadAutoRecords } from './support-records'
import { defaultSupportRulesDocument, supportRulesStorageKey } from './support-rules'
import { clearSentLedger, loadSentLedger, recordSend } from './support-sent-ledger'

const ACCOUNT = 'acct-group-send'
const GROUP = '5801234567@chatroom'
const NOW = Date.parse('2026-11-27T10:00:00.000Z')
const SENDER = 'wxid_asker'
type GroupAutoDeps = NonNullable<Parameters<typeof installGroupAuto>[0]>
type GroupAutoFunction<K extends keyof GroupAutoDeps> = NonNullable<GroupAutoDeps[K]> extends (...args: infer Args) => infer Result
? (...args: Args) => Result
: never

type GroupAiRequest = {
  model?: string
  reasoning_effort?: string
  messages?: Array<{ role?: string, content?: unknown }>
}

type RuntimeDocument = {
  dedup: Record<string, { text: string, at: number }>
  ownSends: Array<{ groupId: string, intentId: string, clientId: string, at: number, localMessageId?: string }>
}

type Seam = {
  noteIncoming: (event: {
    accountId: string
    threadId: string
    threadName?: string
    messageId: string
    at: number
  }) => Promise<void>
  isOwnSend: (input: { accountId: string, threadId: string, messageId: string }) => boolean
  noteSendUpdate: (intent: {
    id?: string
    accountId?: string
    intentId?: string
    clientId?: string
    localMessageId?: string
  }) => void
}

/** A C2 row whose C5 prompt is a string the test can assert exactly. */
function groupRow(prompt = 'GROUP OVERRIDE PROMPT'): SupportRules['C2'][number] {
  return { id: GROUP, name: 'Support group', selected: true, mode: 'follow', prompt, range: 'mentions_self' }
}

const engine = vi.hoisted(() => {
  const registrations: unknown[] = []
  return { registrations, register: vi.fn((seam: unknown) => { registrations.push(seam) }) }
})
vi.mock('./store/engine', () => ({ registerSupportGroupAuto: engine.register }))

function message(overrides: Partial<Message> = {}): Message {
  return {
    id: 'msg-1',
    accountId: ACCOUNT,
    threadId: GROUP,
    serverId: 'server-1',
    senderId: SENDER,
    type: 1,
    direction: 'incoming',
    body: 'How do I request a refund?',
    createdAt: new Date(NOW - 1000).toISOString(),
    version: 'v1',
    mentions: { state: 'known', userIds: [], self: true, all: false },
    ...overrides,
  }
}

function member(): GroupMember {
  return { id: SENDER, username: SENDER, displayName: 'Visitor', nickname: null, alias: null }
}

function sendIntent(overrides: Partial<SendIntent> = {}): SendIntent {
  return {
    id: 'send-1',
    accountId: ACCOUNT,
    destination: GROUP,
    state: 'accepted',
    clientId: null,
    serverId: 'server-send-1',
    errorCode: null,
    localMessageId: 'local-send-1',
    createdAt: new Date(NOW).toISOString(),
    ...overrides,
  }
}

function jsonReply(text: string): Response {
  return new Response(JSON.stringify({ choices: [{ message: { content: text } }] }), {
    headers: { 'content-type': 'application/json' },
  })
}

async function configureAi(model = 'group-model', reasoning = 'low'): Promise<void> {
  vi.mocked(wechatApi.getAiConfig).mockResolvedValue({
    baseUrl: 'https://ai.example.test',
    models: [model],
    model,
    reasoning,
    keyConfigured: true,
    updatedAt: null,
  })
  resetSupportAiConfig()
  await refreshSupportAiConfig(ACCOUNT)
}

function configureRules(patch: Partial<SupportRules> = {}): void {
  const base = defaultSupportRulesDocument()
  const document: SupportRulesDocument = {
    ...base,
    masterEnabled: true,
    everEnabled: true,
    rules: { ...base.rules, C1: true, C2: [groupRow()], ...patch },
  }
  window.localStorage.setItem(supportRulesStorageKey(ACCOUNT), JSON.stringify(document))
}

function runtime(): RuntimeDocument {
  const raw = window.localStorage.getItem(groupAutoRuntimeStorageKey(ACCOUNT))
  return raw ? JSON.parse(raw) as RuntimeDocument : { dedup: {}, ownSends: [] }
}

function records(): Record<string, unknown>[] {
  return loadAutoRecords(ACCOUNT) as unknown as Record<string, unknown>[]
}

function incoming(messageId = 'msg-1'): Promise<void> {
  return (engine.registrations.at(-1) as Seam).noteIncoming({
    accountId: ACCOUNT,
    threadId: GROUP,
    threadName: 'Support group',
    messageId,
    at: NOW,
  })
}

async function flushMicrotasks(): Promise<void> {
  for (let index = 0; index < 200; index += 1)
    await Promise.resolve()
}

function install(deps: Partial<GroupAutoDeps>): void {
  configureRules()
  installGroupAuto({
    readMessages: vi.fn(async () => [message()]),
    listGroupMembers: vi.fn(async () => [member()]),
    aiChat: vi.fn(async () => jsonReply('reply')),
    sendText: vi.fn(async () => sendIntent()),
    ...deps,
  })
}

beforeEach(() => {
  window.localStorage.clear()
  clearSentLedger(ACCOUNT)
  __groupAutoPendingForTests.length = 0
  vi.useFakeTimers({ now: NOW })
  vi.setSystemTime(NOW)
  resetSupportAiConfig()
  vi.spyOn(wechatApi, 'getAiConfig')
})

afterEach(() => {
  resetSupportAiConfig()
  vi.restoreAllMocks()
  vi.useRealTimers()
  window.localStorage.clear()
  clearGroupLedger(ACCOUNT)
  clearSentLedger(ACCOUNT)
  __groupAutoPendingForTests.length = 0
})

describe('group send pipeline', () => {
  it('generates, mentions and records an accepted group send', async () => {
    await configureAi()
    const aiChat = vi.fn<GroupAutoFunction<'aiChat'>>(async () => jsonReply('The refund form is here.'))
    const sendText = vi.fn<GroupAutoFunction<'sendText'>>(async () => sendIntent({ id: 'send-real', clientId: 'client-real' }))
    install({
      aiChat,
      sendText,
      readMessages: vi.fn(async () => [
        message({ id: 'older', body: 'Earlier answer', direction: 'outgoing', createdAt: new Date(NOW - 5000).toISOString() }),
        message(),
      ]),
    })
    await incoming()
    await flushMicrotasks()

    expect(__groupAutoPendingForTests).toHaveLength(1)
    expect(aiChat).toHaveBeenCalledTimes(1)
    const request = aiChat.mock.calls[0]?.[1] as GroupAiRequest
    expect(request).toMatchObject({
      model: 'group-model',
      reasoning_effort: 'low',
    })
    const messages = request.messages ?? []
    expect(messages[0]).toMatchObject({ role: 'system', content: 'GROUP OVERRIDE PROMPT' })
    expect(messages).toHaveLength(3)
    expect(messages.at(-1)?.content).toContain('How do I request a refund?')
    expect(sendText).toHaveBeenCalledTimes(1)
    expect(sendText.mock.calls[0]?.[2]).toBe('@Visitor\u2005The refund form is here.')
    expect(sendText.mock.calls[0]?.[3]).toEqual({
      idempotencyKey: 'group-reply:acct-group-send:5801234567@chatroom:msg-1',
      mentions: { userIds: [SENDER], positions: [{ start: 0, end: '@Visitor\u2005'.length, index: 0 }] },
    })
    expect(loadSentLedger(ACCOUNT)).toMatchObject({
      groups: { [GROUP]: [NOW] },
      accountGroups: [NOW],
      account: [NOW],
    })
    expect(runtime().dedup[GROUP]).toMatchObject({ text: 'how do i request a refund?' })
    expect(records()).toHaveLength(1)
    expect(records()[0]).toMatchObject({ type: 'group_reply', action: 'auto_send', result: 'success', reason: 'sent' })
    expect(loadSentLedger(ACCOUNT).customers).toEqual({})
  })

  it('uses the account default prompt when the group prompt is empty', async () => {
    await configureAi()
    const aiChat = vi.fn<GroupAutoFunction<'aiChat'>>(async () => jsonReply('default answer'))
    install({
      aiChat,
      readMessages: vi.fn(async () => [message({ id: 'msg-empty-prompt' })]),
    })
    configureRules({ C2: [groupRow('')] })
    await incoming('msg-empty-prompt')
    await flushMicrotasks()
    const systemPrompt = (aiChat.mock.calls[0]?.[1] as GroupAiRequest).messages?.[0]?.content ?? ''
    expect(systemPrompt).not.toBe('')
    expect(systemPrompt).not.toBe('GROUP OVERRIDE PROMPT')
  })

  it('sends plain text without mention metadata when C4 is off', async () => {
    await configureAi()
    const sendText = vi.fn<GroupAutoFunction<'sendText'>>(async () => sendIntent())
    install({
      sendText,
      readMessages: vi.fn(async () => [message({ id: 'msg-c4-off' })]),
    })
    configureRules({ C4: false })
    await incoming('msg-c4-off')
    await flushMicrotasks()
    expect(sendText).toHaveBeenCalledTimes(1)
    expect(sendText.mock.calls[0]?.[2]).toBe('reply')
    expect(sendText.mock.calls[0]?.[3]).toEqual({ idempotencyKey: expect.any(String) })
  })

  it('fails closed when the sender is unknown', async () => {
    await configureAi()
    const sendText = vi.fn<GroupAutoFunction<'sendText'>>(async () => sendIntent())
    install({
      sendText,
      readMessages: vi.fn(async () => [message({ id: 'msg-no-sender', senderId: ' ' })]),
    })
    await incoming('msg-no-sender')
    await flushMicrotasks()
    expect(sendText).not.toHaveBeenCalled()
    expect((loadSentLedger(ACCOUNT).groups[GROUP] ?? [])).toEqual([])
    expect(runtime().ownSends).toEqual([])
    expect(records()[0]).toMatchObject({ result: 'skipped', reason: 'sender_unknown' })
  })

  it.each([
    ['empty', ''],
    ['too_long', 'x'.repeat(501)],
  ])('rejects output %s without sending', async (reason, reply) => {
    await configureAi()
    const aiChat = vi.fn<GroupAutoFunction<'aiChat'>>(async () => jsonReply(reply))
    const sendText = vi.fn<GroupAutoFunction<'sendText'>>(async () => sendIntent())
    install({
      aiChat,
      sendText,
      readMessages: vi.fn(async () => [message({ id: `msg-${reason}` })]),
    })
    await incoming(`msg-${reason}`)
    await flushMicrotasks()
    expect(aiChat).toHaveBeenCalledTimes(1)
    expect(sendText).not.toHaveBeenCalled()
    expect((loadSentLedger(ACCOUNT).groups[GROUP] ?? [])).toEqual([])
    expect(runtime().ownSends).toEqual([])
    expect(records()[0]).toMatchObject({ result: 'failed', reason })
  })

  it('does not wait for A2 before sending', async () => {
    await configureAi()
    const aiChat = vi.fn<GroupAutoFunction<'aiChat'>>(async () => jsonReply('instant'))
    const sendText = vi.fn<GroupAutoFunction<'sendText'>>(async () => sendIntent())
    install({ aiChat, sendText, readMessages: vi.fn(async () => [message({ id: 'msg-no-a2' })]) })
    await incoming('msg-no-a2')
    await flushMicrotasks()
    expect(aiChat).toHaveBeenCalledTimes(1)
    expect(sendText).toHaveBeenCalledTimes(1)
    expect(vi.getTimerCount()).toBe(0)
  })

  it('blocks generation and sending during quiet hours', async () => {
    await configureAi()
    const aiChat = vi.fn<GroupAutoFunction<'aiChat'>>(async () => jsonReply('night'))
    const sendText = vi.fn<GroupAutoFunction<'sendText'>>(async () => sendIntent())
    install({ aiChat, sendText, readMessages: vi.fn(async () => [message({ id: 'msg-night' })]) })
    const night = Date.parse('2026-11-27T23:00:00.000Z')
    vi.setSystemTime(night)
    await (engine.registrations.at(-1) as Seam).noteIncoming({
      accountId: ACCOUNT, threadId: GROUP, messageId: 'msg-night', at: night,
    })
    await flushMicrotasks()
    expect(aiChat).not.toHaveBeenCalled()
    expect(sendText).not.toHaveBeenCalled()
    expect(vi.getTimerCount()).toBe(0)
    expect(records()[0]).toMatchObject({ result: 'skipped', reason: 'quiet_hours' })
  })

  it('blocks generation outside working hours', async () => {
    await configureAi()
    const aiChat = vi.fn<GroupAutoFunction<'aiChat'>>(async () => jsonReply('outside'))
    const sendText = vi.fn<GroupAutoFunction<'sendText'>>(async () => sendIntent())
    const outsideDate = new Date(NOW)
    outsideDate.setHours(15, 0, 0, 0)
    const outside = outsideDate.getTime()
    install({
      aiChat,
      sendText,
      readMessages: vi.fn(async () => [message({ id: 'msg-outside', createdAt: new Date(outside - 1000).toISOString() })]),
    })
    configureRules({ A8: { enabled: true, start: '09:00', end: '12:00' } })
    vi.setSystemTime(outside)
    await (engine.registrations.at(-1) as Seam).noteIncoming({
      accountId: ACCOUNT, threadId: GROUP, messageId: 'msg-outside', at: outside,
    })
    await flushMicrotasks()
    expect(aiChat).not.toHaveBeenCalled()
    expect(sendText).not.toHaveBeenCalled()
    expect(vi.getTimerCount()).toBe(0)
    expect(records()[0]).toMatchObject({ result: 'skipped', reason: 'outside_work_hours' })
  })

  it('rechecks frequency limits after generation', async () => {
    await configureAi()
    const aiChat = vi.fn<GroupAutoFunction<'aiChat'>>(async () => jsonReply('one too many'))
    const sendText = vi.fn<GroupAutoFunction<'sendText'>>(async () => sendIntent())
    let readCall = 0
    install({
      aiChat,
      sendText,
      readMessages: vi.fn(async () => {
        readCall += 1
        if (readCall > 1) {
            Array.from({ length: 6 }, (_, index) => NOW - (index + 1) * 1000).forEach((at) => {
              recordSend({ accountId: ACCOUNT, threadId: GROUP, groupId: GROUP, at })
            })
        }
        return [message({ id: 'msg-limited' })]
      }),
    })
    await incoming('msg-limited')
    await flushMicrotasks()
    expect(sendText).not.toHaveBeenCalled()
    const ledgerJson = JSON.stringify(loadSentLedger(ACCOUNT))
    expect(ledgerJson).not.toContain(String(NOW))
    expect(runtime().ownSends).toHaveLength(0)
    expect(records()[0]).toMatchObject({ result: 'skipped', reason: 'limited_group' })
  })

  it('rechecks duplicate questions after generation', async () => {
    await configureAi()
    const aiChat = vi.fn<GroupAutoFunction<'aiChat'>>(async () => {
      const current = runtime()
      current.dedup[GROUP] = { text: 'how do i request a refund?', at: NOW }
      window.localStorage.setItem(groupAutoRuntimeStorageKey(ACCOUNT), JSON.stringify({
        version: 1, holds: {}, keywords: {}, dedup: current.dedup, ownSends: [],
      }))
      return jsonReply('duplicate')
    })
    const sendText = vi.fn<GroupAutoFunction<'sendText'>>(async () => sendIntent())
    install({
      aiChat,
      sendText,
      readMessages: vi.fn(async () => [message({ id: 'msg-duplicate' })]),
    })
    await incoming('msg-duplicate')
    await flushMicrotasks()
    expect(sendText).not.toHaveBeenCalled()
    expect(records()[0]).toMatchObject({ result: 'skipped', reason: 'duplicate_question' })
  })

  it.each([
    ['failed', 'msg-failed'],
    ['cancelled', 'msg-cancelled'],
  ] as const)('does not record %s sends', async (state, msgId) => {
    await configureAi()
    const sendText = vi.fn<GroupAutoFunction<'sendText'>>(async () => sendIntent({ state, localMessageId: undefined }))
    const getSend = vi.fn<GroupAutoFunction<'getSend'>>(async () => sendIntent())
    install({
      sendText,
      getSend,
      aiChat: vi.fn(async () => jsonReply('failed')),
      readMessages: vi.fn(async () => [message({ id: msgId })]),
    })
    await incoming(msgId)
    await flushMicrotasks()
    expect(getSend).not.toHaveBeenCalled()
    expect((loadSentLedger(ACCOUNT).groups[GROUP] ?? [])).toEqual([])
    expect(runtime().ownSends).toHaveLength(1)
    expect(runtime().ownSends[0]).toMatchObject({
      groupId: GROUP,
      intentId: 'send-1',
      clientId: `group-reply:acct-group-send:5801234567@chatroom:${msgId}`,
    })
    expect(records()[0]).toMatchObject({ result: 'failed', reason: 'send_failed' })
  })

  it('marks needs_review without retrying or recording', async () => {
    await configureAi()
    const sendText = vi.fn<GroupAutoFunction<'sendText'>>(async () => sendIntent({ state: 'needs_review', localMessageId: undefined }))
    install({
      sendText,
      aiChat: vi.fn(async () => jsonReply('review')),
      readMessages: vi.fn(async () => [message({ id: 'msg-review' })]),
    })
    await incoming('msg-review')
    await flushMicrotasks()
    expect(sendText).toHaveBeenCalledTimes(1)
    expect((loadSentLedger(ACCOUNT).groups[GROUP] ?? [])).toEqual([])
    expect(runtime().ownSends).toHaveLength(1)
    expect(runtime().ownSends[0]).toMatchObject({
      groupId: GROUP,
      intentId: 'send-1',
      clientId: 'group-reply:acct-group-send:5801234567@chatroom:msg-review',
    })
    expect(records()[0]).toMatchObject({ result: 'failed', reason: 'needs_review' })
  })

  it('marks thrown sends as needs_review without retrying', async () => {
    await configureAi()
    const sendText = vi.fn<GroupAutoFunction<'sendText'>>(async () => { throw new Error('network') })
    install({
      sendText,
      aiChat: vi.fn(async () => jsonReply('throw')),
      readMessages: vi.fn(async () => [message({ id: 'msg-thrown' })]),
    })
    await incoming('msg-thrown')
    await flushMicrotasks()
    expect(sendText).toHaveBeenCalledTimes(1)
    expect((loadSentLedger(ACCOUNT).groups[GROUP] ?? [])).toEqual([])
    expect(runtime().ownSends).toHaveLength(1)
    expect(runtime().ownSends[0]).toMatchObject({
      groupId: GROUP,
      intentId: 'group-reply:acct-group-send:5801234567@chatroom:msg-thrown',
    })
    expect(records()[0]).toMatchObject({ result: 'failed', reason: 'needs_review' })
  })

  it('polls a non-terminal intent to accepted', async () => {
    await configureAi()
    const sendText = vi.fn<GroupAutoFunction<'sendText'>>(async () => sendIntent({ id: 'send-running', state: 'running', localMessageId: undefined }))
    const getSend = vi.fn<GroupAutoFunction<'getSend'>>(async () => sendIntent({ id: 'send-running', state: 'accepted' }))
    install({
      sendText,
      getSend,
      aiChat: vi.fn(async () => jsonReply('poll')),
      readMessages: vi.fn(async () => [message({ id: 'msg-poll' })]),
    })
    const promise = (engine.registrations.at(-1) as Seam).noteIncoming({
      accountId: ACCOUNT, threadId: GROUP, messageId: 'msg-poll', at: NOW,
    })
    await vi.advanceTimersByTimeAsync(200)
    await promise
    expect(getSend).toHaveBeenCalledTimes(1)
    expect(loadSentLedger(ACCOUNT).groups[GROUP]).toEqual([NOW])
  })

  it.each([
    ['different intent id and null client id', 'msg-own-diff', 'send-real-id', null as string | null],
    ['different intent id and real client id', 'msg-own-realid', 'send-real-id-2', 'client-real'],
    ['same intent id as placeholder and real client id', 'msg-own-same', '', 'client-real'],
    ['same intent id as placeholder and null client id', 'msg-own-same-null', '', null as string | null],
  ])('reconciles one own-send row with %s', async (_name, messageId, rawIntentId, intentClientId) => {
    await configureAi()
    const key = `group-reply:acct-group-send:5801234567@chatroom:${messageId}`
    const intentId = rawIntentId === '' ? key : rawIntentId
    let hadPlaceholder = false
    const sendText = vi.fn<GroupAutoFunction<'sendText'>>(async () => {
      const ownSends = runtime().ownSends
      hadPlaceholder = ownSends.length === 1 && ownSends[0]?.intentId === key
      return sendIntent({ id: intentId, clientId: intentClientId })
    })
    install({
      sendText,
      aiChat: vi.fn(async () => jsonReply('own send')),
      readMessages: vi.fn(async () => [message({ id: messageId })]),
    })
    await incoming(messageId)
    const seam = engine.registrations.at(-1) as Seam
    await flushMicrotasks()
    expect(hadPlaceholder).toBe(true)
    const ownSends = runtime().ownSends
    expect(ownSends).toHaveLength(1)
    expect(ownSends[0]).toEqual({
      groupId: GROUP,
      intentId,
      clientId: intentClientId || key,
      at: NOW,
    })
    seam.noteSendUpdate({
      id: intentId,
      accountId: ACCOUNT,
      clientId: intentClientId ?? undefined,
      localMessageId: `local-send-own-${messageId}`,
    })
    expect(seam.isOwnSend({
      accountId: ACCOUNT,
      threadId: GROUP,
      messageId: `local-send-own-${messageId}`,
    })).toBe(true)
  })
})
