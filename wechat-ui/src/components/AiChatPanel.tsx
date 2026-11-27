import { useCallback, useEffect, useRef, useState, type KeyboardEvent } from 'react'
import { emitAiConfigChanged, subscribeAiConfigChanged } from '../ai-config-events'
import { wechatApi, type AiConfig } from '../api'
import { useT } from '../i18n/useT'
import { renderMarkdown } from '../markdown'
import type { AccountSummary } from '../types'
import { openAiSettings } from '../store/actions'
import { useStore } from '../store/hooks'
import Icon from './Icon'
import '../styles/components/ai-chat.css'

type AiChatPanelProps = { account: AccountSummary }

/** One conversation message; a pending flag marks an assistant reply that is streaming. */
type AiMessage = { role: 'user' | 'assistant', content: string, pending?: boolean, failed?: boolean }

/** One conversation: its own message list and a title (defaults to the first user message). */
type AiSession = {
  id: string
  title: string
  createdAt: number
  updatedAt: number
  messages: AiMessage[]
}

/** Title of a fresh conversation; also the sentinel that lets the first message rename it. */
const NEW_SESSION_TITLE = '新会话'
/** Title of a conversation migrated from the old single-conversation key. */
const LEGACY_SESSION_TITLE = '历史会话'

/** Sessions are stored per WeChat account so switching accounts does not mix them up. */
const SESSION_STORE_PREFIX = 'wx-ai-chats-'
const LEGACY_STORE_PREFIX = 'wx-ai-chat-'

/**
 * Thinking placeholder shown before the first token arrives; a random hint is
 * picked every 3 seconds. Entries are Chinese source strings translated on
 * render.
 */
const THINKING_HINTS = [
  '正在思考…',
  '灵光乍现中 ✨',
  '神经元开足马力…',
  '正在组织语言…',
  '翻阅大脑百科…',
  '键盘敲得飞起…',
  '喝口水再想…',
  '让子弹再飞一会…',
  '认真琢磨中…',
  '马上就好…',
]

/** Reasoning-effort choices for the composer picker; the empty value sends nothing. */
const REASONING_OPTIONS: Array<{ value: string, label: string }> = [
  { value: '', label: '默认' },
  { value: 'minimal', label: '极简' },
  { value: 'low', label: '低' },
  { value: 'medium', label: '中' },
  { value: 'high', label: '高' },
]

function newId(): string {
  const random = typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function'
    ? crypto.randomUUID().slice(0, 8)
    : Math.random().toString(36).slice(2, 10)
  return `s-${Date.now().toString(36)}-${random}`
}

function createSession(): AiSession {
  const now = Date.now()
  return { id: newId(), title: NEW_SESSION_TITLE, createdAt: now, updatedAt: now, messages: [] }
}

function formatSessionTime(stamp: number): string {
  const date = new Date(stamp)
  const today = new Date()
  const sameDay = date.toDateString() === today.toDateString()
  return sameDay
    ? date.toLocaleTimeString('zh-CN', { hour: '2-digit', minute: '2-digit' })
    : date.toLocaleDateString('zh-CN', { month: 'numeric', day: 'numeric' })
}

function extractDelta(chunk: Record<string, unknown>): string {
  const choices = chunk.choices as Array<Record<string, unknown>> | undefined
  const first = choices?.[0]
  const delta = first?.delta as Record<string, unknown> | undefined
  return typeof delta?.content === 'string' ? delta.content : ''
}

function extractMessageContent(payload: Record<string, unknown>): string {
  const choices = payload.choices as Array<Record<string, unknown>> | undefined
  const message = choices?.[0]?.message as Record<string, unknown> | undefined
  return typeof message?.content === 'string' ? message.content : ''
}

export default function AiChatPanel({ account }: AiChatPanelProps) {
  const t = useT()
  const isNarrow = useStore(state => state.threads.isNarrow)
  const storeKey = `${SESSION_STORE_PREFIX}${account.id}`
  /** Phone: the session list and the open conversation are two screens. */
  const [mobileListOpen, setMobileListOpen] = useState(true)

  const [sessions, setSessions] = useState<AiSession[]>([])
  /** Archived conversations: hidden from the list, restorable from the sidebar. */
  const [archived, setArchived] = useState<AiSession[]>([])
  const [activeId, setActiveId] = useState('')
  /** Account whose sessions are in state; keeps persistence off the wrong key after a switch. */
  const [loadedAccountId, setLoadedAccountId] = useState('')
  const [draft, setDraft] = useState('')
  const [streaming, setStreaming] = useState(false)
  const [error, setError] = useState('')
  const [archivedOpen, setArchivedOpen] = useState(false)

  const listRef = useRef<HTMLDivElement | null>(null)
  const aborterRef = useRef<AbortController | null>(null)

  const activeSession = sessions.find(session => session.id === activeId) ?? null
  const messages = activeSession?.messages ?? []

  /**
   * Display a stored session title. Only the default titles are translated; a
   * title taken from the first user message is shown as typed.
   */
  function sessionTitle(title: string): string {
    return title === NEW_SESSION_TITLE || title === LEGACY_SESSION_TITLE ? t(title) : title
  }

  // ---- session management ----

  function loadSessions(): void {
    // Migrate the old single-conversation key by keeping its history as one session.
    let migrated: AiSession | null = null
    try {
      const legacy = window.localStorage.getItem(`${LEGACY_STORE_PREFIX}${account.id}`)
      const fresh = window.localStorage.getItem(storeKey)
      if (legacy && !fresh) {
        const parsed = JSON.parse(legacy) as unknown
        if (Array.isArray(parsed)) {
          const items = parsed.filter((item): item is AiMessage =>
            typeof item === 'object' && item !== null
            && ((item as AiMessage).role === 'user' || (item as AiMessage).role === 'assistant')
            && typeof (item as AiMessage).content === 'string')
          if (items.length) {
            const firstUser = items.find(message => message.role === 'user')
            migrated = {
              id: newId(),
              title: firstUser?.content.slice(0, 24) || LEGACY_SESSION_TITLE,
              createdAt: Date.now(),
              updatedAt: Date.now(),
              messages: items,
            }
          }
        }
        window.localStorage.removeItem(`${LEGACY_STORE_PREFIX}${account.id}`)
      }
    }
    catch {
      // A failed migration must not block loading; continue as if there were none.
    }

    let nextSessions: AiSession[]
    let nextArchived: AiSession[]
    try {
      const raw = window.localStorage.getItem(storeKey)
      const parsed = raw ? JSON.parse(raw) as unknown : null
      const list = Array.isArray((parsed as { sessions?: unknown })?.sessions)
        ? ((parsed as { sessions: unknown[] }).sessions.filter((item): item is AiSession =>
          typeof item === 'object' && item !== null
          && typeof (item as AiSession).id === 'string'
          && Array.isArray((item as AiSession).messages)) as AiSession[])
        : []
      const storedArchived = Array.isArray((parsed as { archived?: unknown })?.archived)
        ? ((parsed as { archived: unknown[] }).archived.filter((item): item is AiSession =>
          typeof item === 'object' && item !== null
          && typeof (item as AiSession).id === 'string'
          && Array.isArray((item as AiSession).messages)) as AiSession[])
        : []
      nextSessions = migrated ? [migrated, ...list] : list
      nextArchived = storedArchived
    }
    catch {
      nextSessions = migrated ? [migrated] : []
      nextArchived = []
    }
    if (!nextSessions.length)
      nextSessions = [createSession()]
    setSessions(nextSessions)
    setArchived(nextArchived)
    setActiveId(nextSessions[0].id)
    setLoadedAccountId(account.id)
  }

  /**
   * Scroll the message list to the latest message. The Vue component awaited
   * nextTick(); React commits pending state before the animation frame, so the
   * frame callback measures the updated scroll height.
   */
  function scrollBottom(): void {
    const element = listRef.current
    if (!element)
      return
    window.requestAnimationFrame(() => {
      element.scrollTo({ top: element.scrollHeight })
    })
  }

  function selectSession(id: string): void {
    if (streaming)
      return
    setActiveId(id)
    setConfigError(false)
    setError('')
    setMobileListOpen(false)
    scrollBottom()
  }

  function createNewSession(): void {
    if (streaming)
      return
    // Do not stack another empty conversation on an existing empty one.
    if (activeSession && !activeSession.messages.length) {
      setMobileListOpen(false)
      scrollBottom()
      return
    }
    const session = createSession()
    setSessions(list => [session, ...list])
    setActiveId(session.id)
    setConfigError(false)
    setError('')
    setMobileListOpen(false)
    scrollBottom()
  }

  function deleteSession(id: string): void {
    if (streaming)
      return
    const index = sessions.findIndex(session => session.id === id)
    if (index >= 0) {
      const remaining = sessions.filter(session => session.id !== id)
      if (activeId === id) {
        const next = remaining.length ? remaining : [createSession()]
        setSessions(next)
        setActiveId(next[0].id)
      }
      else {
        setSessions(remaining)
      }
    }
    else {
      setArchived(list => list.filter(session => session.id !== id))
    }
  }

  /** Archive a conversation: move it out of the list, keeping one empty session behind. */
  function archiveSession(id: string): void {
    if (streaming)
      return
    const session = sessions.find(item => item.id === id)
    if (!session)
      return
    const remaining = sessions.filter(item => item.id !== id)
    setArchived(list => [session, ...list])
    if (activeId === id) {
      const next = remaining.length ? remaining : [createSession()]
      setSessions(next)
      setActiveId(next[0].id)
    }
    else {
      setSessions(remaining)
    }
  }

  /** Restore an archived conversation to the top of the list and select it. */
  function restoreSession(id: string): void {
    if (streaming)
      return
    const session = archived.find(item => item.id === id)
    if (!session)
      return
    setArchived(list => list.filter(item => item.id !== id))
    setSessions(list => [session, ...list])
    setActiveId(session.id)
  }

  function clearActiveSession(): void {
    if (!activeSession)
      return
    const sessionId = activeSession.id
    setSessions(list => list.map(session => session.id !== sessionId
      ? session
      : { ...session, messages: [], title: NEW_SESSION_TITLE, updatedAt: Date.now() }))
  }

  // ---- thinking placeholder ----

  const [thinkingHint, setThinkingHint] = useState('正在思考…')
  const thinkingHintRef = useRef('正在思考…')
  const thinkingTimerRef = useRef<number | null>(null)

  function randomThinkingHint(): void {
    let next = THINKING_HINTS[Math.floor(Math.random() * THINKING_HINTS.length)]
    // Never show the same hint twice in a row.
    if (next === thinkingHintRef.current && THINKING_HINTS.length > 1)
      next = THINKING_HINTS[(THINKING_HINTS.indexOf(next) + 1) % THINKING_HINTS.length]
    thinkingHintRef.current = next
    setThinkingHint(next)
  }

  function startThinking(): void {
    randomThinkingHint()
    stopThinking()
    thinkingTimerRef.current = window.setInterval(randomThinkingHint, 3000)
  }

  function stopThinking(): void {
    if (thinkingTimerRef.current !== null) {
      window.clearInterval(thinkingTimerRef.current)
      thinkingTimerRef.current = null
    }
  }

  // ---- configuration ----

  const [config, setConfig] = useState<AiConfig | null>(null)
  const [configLoading, setConfigLoading] = useState(false)
  const [selectedModel, setSelectedModel] = useState('')
  /** Reasoning effort; empty means the request carries no reasoning_effort. */
  const [selectedReasoning, setSelectedReasoning] = useState('')
  /** Model and reasoning-effort popover inside the composer. */
  const [pickerOpen, setPickerOpen] = useState(false)
  /** True only when the current error asks the reader to configure a provider. */
  const [configError, setConfigError] = useState(false)

  const configured = Boolean(config && config.baseUrl && config.keyConfigured && selectedModel)

  const loadConfig = useCallback(async (): Promise<void> => {
    setConfigLoading(true)
    try {
      const next = await wechatApi.getAiConfig(account.id)
      setConfig(next)
      setSelectedModel(next.model || next.models[0] || '')
      setSelectedReasoning(next.reasoning || '')
    }
    catch (e) {
      setConfigError(false)
      setError((e as Error).message || String(e))
    }
    finally {
      setConfigLoading(false)
    }
  }, [account.id])

  async function changeModel(model: string): Promise<void> {
    setSelectedModel(model)
    // Persist the choice to the daemon so it survives a different browser.
    if (config && config.baseUrl && config.keyConfigured) {
      try {
        await wechatApi.saveAiConfig(account.id, {
          baseUrl: config.baseUrl,
          models: config.models,
          model,
          reasoning: selectedReasoning,
        })
        emitAiConfigChanged(account.id)
      }
      catch {
        // A failed selection does not block the conversation; settings save it again.
      }
    }
  }

  async function changeReasoning(reasoning: string): Promise<void> {
    setSelectedReasoning(reasoning)
    if (config && config.baseUrl && config.keyConfigured) {
      try {
        await wechatApi.saveAiConfig(account.id, {
          baseUrl: config.baseUrl,
          models: config.models,
          model: selectedModel,
          reasoning,
        })
        emitAiConfigChanged(account.id)
      }
      catch {
        // A failed selection does not block the conversation; settings save it again.
      }
    }
  }

  // ---- conversation ----

  function stopStreaming(): void {
    aborterRef.current?.abort()
    aborterRef.current = null
  }

  /** Parse an OpenAI-compatible SSE stream: data chunks, ended by [DONE]. */
  async function consumeSse(response: Response, onDelta: (delta: string) => void): Promise<void> {
    const reader = response.body?.getReader()
    if (!reader)
      throw new Error(t('AI 服务未返回任何内容。'))
    const decoder = new TextDecoder()
    let buffer = ''
    for (;;) {
      const { done, value } = await reader.read()
      if (done)
        break
      buffer += decoder.decode(value, { stream: true })
      let index = buffer.indexOf('\n')
      while (index >= 0) {
        const line = buffer.slice(0, index).trim()
        buffer = buffer.slice(index + 1)
        index = buffer.indexOf('\n')
        if (!line.startsWith('data:'))
          continue
        const data = line.slice(5).trim()
        if (data === '[DONE]')
          return
        try {
          const chunk = JSON.parse(data) as Record<string, unknown>
          const delta = extractDelta(chunk)
          if (delta)
            onDelta(delta)
        }
        catch {
          // Ignore lines that are not JSON (keepalive comments and the like).
        }
      }
    }
  }

  async function send(): Promise<void> {
    const text = draft.trim()
    if (!text || streaming)
      return
    if (!configured) {
      setConfigError(true)
      setError(t('请先到左下角 设置 → AI 设置，配置服务地址、API Key 和模型。'))
      return
    }
    const current = activeSession
    if (!current)
      return
    setConfigError(false)
    setError('')
    setDraft('')
    const reply: AiMessage = { role: 'assistant', content: '', pending: true }
    const nextMessages: AiMessage[] = [...current.messages, { role: 'user', content: text }, reply]
    const replyIndex = nextMessages.length - 1
    const nextSession: AiSession = {
      ...current,
      // The first user message names the conversation.
      title: current.title === NEW_SESSION_TITLE ? text.slice(0, 24) : current.title,
      updatedAt: Date.now(),
      messages: nextMessages,
    }
    // Keep the most recently used conversation at the top of the list.
    setSessions(list => [nextSession, ...list.filter(session => session.id !== current.id)])
    scrollBottom()

    setStreaming(true)
    startThinking()
    aborterRef.current = new AbortController()
    let replyContent = ''
    const appendDelta = (delta: string): void => {
      replyContent += delta
      setSessions(list => list.map(session => session.id !== current.id
        ? session
        : {
            ...session,
            messages: session.messages.map((message, index) =>
              index === replyIndex ? { ...message, content: replyContent } : message),
          }))
      scrollBottom()
    }
    try {
      const history = nextMessages
        .filter(message => !message.pending && message.content)
        .map(message => ({ role: message.role, content: message.content }))
      const response = await wechatApi.aiChatCompletions(account.id, {
        model: selectedModel,
        messages: history,
        stream: true,
        // Empty values are not sent: some models and services reject the parameter.
        ...(selectedReasoning ? { reasoning_effort: selectedReasoning } : {}),
      })
      const contentType = response.headers.get('content-type') ?? ''
      if (contentType.includes('text/event-stream'))
        await consumeSse(response, appendDelta)
      else
        replyContent = extractMessageContent(await response.json() as Record<string, unknown>)

      const content = replyContent
      setSessions(list => list.map(session => {
        if (session.id !== current.id)
          return session
        const updated = session.messages.map((message, index) =>
          index === replyIndex ? { ...message, content, pending: false } : message)
        return {
          ...session,
          updatedAt: Date.now(),
          // An empty reply is removed instead of leaving an empty bubble.
          messages: content ? updated : updated.filter((_, index) => index !== replyIndex),
        }
      }))
    }
    catch (e) {
      const aborted = (e as Error).name === 'AbortError'
      const content = aborted
        ? (replyContent ? `${replyContent}\n${t('（已停止）')}` : t('（已停止）'))
        : replyContent || ((e as Error).message || String(e))
      setSessions(list => list.map(session => session.id !== current.id
        ? session
        : {
            ...session,
            updatedAt: Date.now(),
            messages: session.messages.map((message, index) =>
              index === replyIndex
                ? { ...message, content, pending: false, ...(aborted ? {} : { failed: true }) }
                : message),
          }))
    }
    finally {
      setStreaming(false)
      stopThinking()
      aborterRef.current = null
      scrollBottom()
    }
  }

  // ---- effects ----

  useEffect(() => {
    // Sessions and AI settings are per account; reload both when it changes.
    stopStreaming()
    loadSessions()
    void loadConfig()
  }, [account.id, loadConfig])

  useEffect(() => {
    // A provider save elsewhere (AI settings) updates the header, picker and
    // configured banner without a page reload.
    return subscribeAiConfigChanged((id) => {
      if (id === account.id)
        void loadConfig()
    })
  }, [account.id, loadConfig])

  useEffect(() => {
    // Same payload the Vue deep watcher wrote on every session change. Skip
    // until the state belongs to the current account so a switch cannot write
    // one account's sessions into another account's key.
    if (loadedAccountId !== account.id)
      return
    try {
      window.localStorage.setItem(storeKey, JSON.stringify({ sessions, archived, activeId }))
    }
    catch {
      // Storage can be unavailable; keep the sessions in memory only.
    }
  }, [storeKey, account.id, loadedAccountId, sessions, archived, activeId])

  useEffect(() => () => {
    aborterRef.current?.abort()
    stopThinking()
  }, [])

  // ---- rendering helpers ----

  function handleSessionActionKeyDown(event: KeyboardEvent<HTMLSpanElement>, action: () => void): void {
    // Mirrors the @keydown.enter.stop.prevent modifier on the spans acting as buttons.
    if (event.key !== 'Enter')
      return
    event.stopPropagation()
    event.preventDefault()
    action()
  }

  function handleComposerKeyDown(event: KeyboardEvent<HTMLTextAreaElement>): void {
    // A phone keyboard's Enter inserts a newline; the send button submits.
    if (isNarrow)
      return
    // Mirrors @keydown.enter.exact.prevent: Enter alone sends, Shift+Enter wraps.
    if (event.key !== 'Enter' || event.shiftKey || event.ctrlKey || event.altKey || event.metaKey)
      return
    event.preventDefault()
    void send()
  }

  const mobileList = isNarrow && mobileListOpen
  const mobileChat = isNarrow && !mobileListOpen

  return (
    <>
      <section className={`ai-page${mobileList ? ' is-mobile-list' : ''}${mobileChat ? ' is-mobile-chat' : ''}`}>
        <header className="ai-head">
          {isNarrow && mobileChat && (
            <button
              type="button"
              className="icon-button back-button"
              title={t('返回')}
              aria-label={t('返回')}
              onClick={() => setMobileListOpen(true)}
            >
              <Icon name="chevron-left" size={20} />
            </button>
          )}
          <div className="ai-heading">
            <h2>{mobileChat && activeSession ? sessionTitle(activeSession.title) : t('AI 对话')}</h2>
            <p className="ai-sub">
              {configLoading
                ? t('正在读取 AI 配置…')
                : configured ? selectedModel : t('未配置 AI 服务')}
            </p>
          </div>
          <div className="ai-head-actions">
            {messages.length > 0 && !mobileList && (
              <button
                className="ai-ghost"
                type="button"
                disabled={streaming}
                title={t('清空当前会话')}
                onClick={clearActiveSession}
              >
                {t('清空对话')}
              </button>
            )}
            <button className="ai-icon-button" type="button" title={t('AI 设置')} onClick={() => openAiSettings()}>
              <Icon name="settings" size={17} />
            </button>
          </div>
        </header>

        <div className="ai-body">
          <aside className="ai-sidebar">
            <button
              className="ai-new-session"
              type="button"
              title={t('新建会话')}
              aria-label={t('新建会话')}
              disabled={streaming}
              onClick={createNewSession}
            >
              <Icon name="plus" size={14} />
              <span className="ai-new-session-label">{t('新建会话')}</span>
            </button>
            <div className="ai-session-list">
              {sessions.map(session => (
                <button
                  key={session.id}
                  className={`ai-session-item${session.id === activeId ? ' active' : ''}`}
                  type="button"
                  onClick={() => selectSession(session.id)}
                >
                  <span className="ai-session-title">{sessionTitle(session.title)}</span>
                  <span className="ai-session-time">{formatSessionTime(session.updatedAt)}</span>
                  <span className="ai-session-actions">
                    <span
                      className="ai-session-action"
                      title={t('归档会话')}
                      role="button"
                      tabIndex={0}
                      onClick={event => { event.stopPropagation(); archiveSession(session.id) }}
                      onKeyDown={event => handleSessionActionKeyDown(event, () => archiveSession(session.id))}
                    >
                      <Icon name="archive" size={13} />
                    </span>
                    {sessions.length > 1 && (
                      <span
                        className="ai-session-action"
                        title={t('删除会话')}
                        role="button"
                        tabIndex={0}
                        onClick={event => { event.stopPropagation(); deleteSession(session.id) }}
                        onKeyDown={event => handleSessionActionKeyDown(event, () => deleteSession(session.id))}
                      >
                        <Icon name="trash" size={13} />
                      </span>
                    )}
                  </span>
                </button>
              ))}
            </div>

            {archived.length > 0 && (
              <div className="ai-archived">
                <button className="ai-archived-toggle" type="button" onClick={() => setArchivedOpen(open => !open)}>
                  <Icon name={archivedOpen ? 'chevron-down' : 'chevron-right'} size={12} />
                  {t('已归档 · {count}', { count: archived.length })}
                </button>
                {archivedOpen && (
                  <div className="ai-archived-list">
                    {archived.map(session => (
                      <div key={session.id} className="ai-archived-item">
                        <span className="ai-session-title" title={sessionTitle(session.title)}>
                          {sessionTitle(session.title)}
                        </span>
                        <span className="ai-archived-actions">
                          <span
                            className="ai-session-action"
                            title={t('恢复会话')}
                            role="button"
                            tabIndex={0}
                            onClick={() => restoreSession(session.id)}
                          >
                            <Icon name="archive-restore" size={13} />
                          </span>
                          <span
                            className="ai-session-action"
                            title={t('彻底删除')}
                            role="button"
                            tabIndex={0}
                            onClick={() => deleteSession(session.id)}
                          >
                            <Icon name="trash" size={13} />
                          </span>
                        </span>
                      </div>
                    ))}
                  </div>
                )}
              </div>
            )}
          </aside>

          <main className="ai-main">
            <div ref={listRef} className="ai-list">
              {!messages.length && (
                <div className="ai-empty">
                  <div className="ai-empty-icon"><Icon name="gpt" size={30} /></div>
                  <p>{t('开始与 AI 助手的新对话。')}</p>
                  <p>
                    {t('发送前请先配置 OpenAI 兼容的服务地址、API Key 与模型。')}
                  </p>
                  <button className="ai-ghost" type="button" onClick={() => openAiSettings()}>
                    {t('去 AI 设置')}
                  </button>
                </div>
              )}

              {messages.map(message => (
                <div
                  key={`${message.role}-${message.content.slice(0, 24)}`}
                  className="ai-row"
                  data-role={message.role}
                >
                  <div className="ai-bubble" data-failed={message.failed || undefined}>
                    <span className="ai-content">
                      {message.pending && !message.content
                        ? <span className="ai-thinking">{t(thinkingHint)}</span>
                        : message.role === 'assistant'
                          ? (
                            <>
                              {/* Assistant replies render as markdown (already sanitized); user text stays plain. */}
                              <span
                                className="ai-md"
                                dangerouslySetInnerHTML={{ __html: renderMarkdown(message.content) }}
                              />
                              {message.pending && <span className="ai-cursor" />}
                            </>
                          )
                          : message.content}
                    </span>
                  </div>
                </div>
              ))}

              {error && (
                <div className="ai-error">
                  <Icon name="alert" size={13} />
                  <span>{error}</span>
                  {configError && (
                    <button className="ai-ghost" type="button" onClick={() => openAiSettings()}>
                      {t('去 AI 设置')}
                    </button>
                  )}
                </div>
              )}
            </div>

            <footer className="ai-composer">
              <div className="ai-composer-box">
                <textarea
                  className="ai-input"
                  rows={2}
                  placeholder={t(isNarrow ? '输入消息…' : '输入消息，Enter 发送，Shift+Enter 换行')}
                  disabled={streaming}
                  value={draft}
                  onChange={event => setDraft(event.target.value)}
                  onKeyDown={handleComposerKeyDown}
                />
                <div className="ai-composer-bar">
                  <button
                    className="ai-model-pill"
                    type="button"
                    disabled={!config?.models.length}
                    aria-expanded={pickerOpen}
                    title={t('选择模型与思考程度')}
                    onClick={() => setPickerOpen(open => !open)}
                  >
                    <span className="ai-model-pill-name">{selectedModel || t('选择模型')}</span>
                    <Icon name="chevron-down" size={13} />
                  </button>
                  <div className="ai-composer-spacer" />
                  {streaming
                    ? (
                      <button className="ai-stop" type="button" title={t('停止生成')} onClick={stopStreaming}>
                        <Icon name="close" size={16} />
                      </button>
                    )
                    : (
                      <button
                        className="ai-send"
                        type="button"
                        disabled={!draft.trim()}
                        title={t('发送')}
                        onClick={() => void send()}
                      >
                        <Icon name="send" size={16} />
                      </button>
                    )}
                </div>

                {pickerOpen && (
                  <>
                    <div className="ai-picker-backdrop" onClick={() => setPickerOpen(false)} />
                    <div className="ai-picker" role="dialog" aria-label={t('选择模型与思考程度')}>
                      <div className="ai-picker-section">
                        <div className="ai-picker-label">{t('思考程度')}</div>
                        <div className="ai-picker-segments">
                          {REASONING_OPTIONS.map(option => (
                            <button
                              key={option.value}
                              type="button"
                              className={`ai-segment${selectedReasoning === option.value ? ' active' : ''}`}
                              onClick={() => void changeReasoning(option.value)}
                            >
                              {t(option.label)}
                            </button>
                          ))}
                        </div>
                      </div>
                      <div className="ai-picker-models">
                        {(config?.models ?? []).map(model => (
                          <button
                            key={model}
                            type="button"
                            className={`ai-picker-model${model === selectedModel ? ' active' : ''}`}
                            onClick={() => { void changeModel(model); setPickerOpen(false) }}
                          >
                            <span className="ai-picker-model-name">{model}</span>
                            {model === selectedModel && <Icon name="check" size={14} />}
                          </button>
                        ))}
                      </div>
                      <button
                        className="ai-picker-add"
                        type="button"
                        onClick={() => { setPickerOpen(false); openAiSettings() }}
                      >
                        <Icon name="settings" size={14} />
                        {t('添加模型 / AI 设置')}
                      </button>
                    </div>
                  </>
                )}
              </div>
            </footer>
          </main>
        </div>
      </section>

      </>
  )
}
