// AI support workbench: queue, read-only chat, AI draft panel and manual send.
// Marking, grouping, mode switching and message reading came from phase one.
// This file adds AI configuration, streaming draft generation with timeouts,
// prompt overrides and the manual send with its uncertain-outcome handling.
// The state machine itself lives in ../support so this file only drives it.
// W1 adds the 「自动规则」 drawer entry, the automatic-records panel, the
// takeover banner and the per-thread A1 override; the drawer and panel are
// lazy chunks so opening them is the first time their code is fetched.

import { lazy, Suspense, useCallback, useEffect, useMemo, useRef, useState, useSyncExternalStore } from 'react'
import { createPortal } from 'react-dom'
import { subscribeAiConfigChanged } from '../ai-config-events'
import { wechatApi, WechatApiError, type AiConfig } from '../api'
import { sendFailureMessage } from '../errors'
import {
  compareMessages,
  formatClock,
  messageTypeLabel,
  previewText,
  threadKindLabel,
  threadName,
} from '../format'
import { useT } from '../i18n/useT'
import { sendRestriction } from '../send-restrictions'
import { applySendRestrictions, openAiSettings, selectSendDenied, setRailView } from '../store/actions'
import { useStore } from '../store/hooks'
import {
  DEFAULT_SUPPORT_PROMPT,
  SUPPORT_FIRST_TOKEN_TIMEOUT_MS,
  SUPPORT_TOTAL_TIMEOUT_MS,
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
  isAiNotConfigured,
  loadSupport,
  pendingCount,
  recoverStaleSupport,
  removeSupportThread,
  returnToAi,
  supportStatus,
  subscribeSupportMessage,
  takeoverThread,
  updateSupportThread,
  type SupportDraftState,
  type SupportMode,
  type SupportStatus,
  type SupportThreadRecord,
} from '../support'
import {
  getSupportRulesSnapshot,
  setThreadOverride,
  subscribeSupportRules,
  threadOverrideFor,
} from '../support-rules'
import type { SupportThreadOverride } from '../support-rules'
import { useSupport } from '../support-store'
import { noteSupportHumanSend } from '../support-auto'
import { clearHumanMessage } from '../support-human-at'
import type { AccountSummary, Message, SendIntent, Thread } from '../types'
import Icon from './Icon'
import LoadingDots from './LoadingDots'
import SupportConfigDrawer from './SupportConfigDrawer'
import SupportConfirmDialog from './SupportConfirmDialog'
import { useSupportModal } from './SupportRulesConfirm'
import ThreadAvatar from './ThreadAvatar'
import '../styles/components/support.css'

// Split out of the workbench chunk: first open imports the drawer / panel.
const SupportRulesDrawer = lazy(() => import('./SupportRulesDrawer'))
const SupportRecordsPanel = lazy(() => import('./SupportRecordsPanel'))

const QUEUE_PAGE_SIZE = 20
const CHAT_MESSAGE_LIMIT = 50
const SEND_POLL_ATTEMPTS = 40
const TERMINAL_SEND_STATES = new Set(['accepted', 'failed', 'needs_review', 'cancelled'])

type SupportFilter = 'all' | 'pending' | 'human'

type QueueRow = {
  thread: Thread
  record: SupportThreadRecord
  status: SupportStatus
}

type SendBubbleState = 'sending' | 'accepted' | 'needs_review' | 'failed' | 'cancelled'

type SendBubble = { text: string, state: SendBubbleState, error?: string }

/**
 * DOM value for a send bubble. External attributes use kebab-case while the
 * internal state key keeps the underscore form (`needs_review`).
 */
function sendBubbleDomState(state: SendBubbleState): 'sending' | 'accepted' | 'needs-review' | 'failed' | 'cancelled' {
  return state === 'needs_review' ? 'needs-review' : state
}

/** Why the current generation was aborted; decides which state it lands in. */
type AbortReason = 'user' | 'switch' | 'timeout' | 'supersede' | null

const STATUS_LABEL: Record<SupportStatus, string> = {
  pending: '待接管',
  ai: 'AI',
  human: '人工',
}

const GROUP_LABEL: Record<SupportStatus, string> = {
  pending: '待接管',
  ai: 'AI 回复中',
  human: '已接管',
}

const DRAFT_STATE_LABEL: Record<SupportDraftState, string> = {
  idle: '未生成',
  streaming: '生成中',
  ready: '草稿就绪',
  stopped: '已停止',
  failed: '生成失败',
  sending: '发送中',
  send_failed: '发送失败',
  sent: '已发送',
  needs_review: '结果待确认',
  cancelled: '已取消',
}

const SEND_BUBBLE_LABEL: Record<SendBubbleState, string> = {
  sending: '发送中… · 正在确认结果',
  accepted: '已发送 · 服务端已确认',
  needs_review: '结果待确认 · 请核对是否已送达，不提供重发',
  failed: '发送失败',
  cancelled: '已取消',
}

const GROUP_ORDER: readonly SupportStatus[] = ['pending', 'ai', 'human']

type Translate = (source: string) => string

function statusSummary(row: QueueRow, t: Translate): string {
  if (row.status === 'pending') {
    if (row.record.draftState === 'failed') {
      return row.record.draftFailure === 'timeout'
        ? t('AI 响应超时 · 已转待人工')
        : t('AI 生成失败 · 已转待人工')
    }
    if (row.record.draftState === 'send_failed')
      return t('发送失败 · 已转待人工')
    if (row.record.draftState === 'stopped')
      return t('草稿已停止 · 等待人工处理')
    return t('待人工处理')
  }
  if (row.status === 'ai')
    return t('AI 可以起草回复')
  return t('人工接管中')
}

function draftSummary(record: SupportThreadRecord): string {
  switch (record.draftState) {
    case 'streaming':
      return '正在生成草稿…'
    case 'ready':
      return '草稿已就绪，等待人工确认'
    case 'stopped':
      return '已停止，保留的部分文本可继续编辑'
    case 'failed':
      return record.draftError || 'AI 生成失败，可手动重试'
    case 'sending':
      return '发送中，正在确认结果'
    case 'send_failed':
      return record.draftError || '发送失败，可修改后重试'
    case 'sent':
      return '已发送，服务端已确认'
    case 'needs_review':
      return record.draftError || '发送结果待确认，请核对聊天记录'
    case 'cancelled':
      return '发送已取消'
    default:
      return '尚无草稿'
  }
}

function extractDelta(chunk: Record<string, unknown>): string {
  const choices = chunk.choices as Array<Record<string, unknown>> | undefined
  const delta = choices?.[0]?.delta as Record<string, unknown> | undefined
  return typeof delta?.content === 'string' ? delta.content : ''
}

function extractMessageContent(payload: Record<string, unknown>): string {
  const choices = payload.choices as Array<Record<string, unknown>> | undefined
  const message = choices?.[0]?.message as Record<string, unknown> | undefined
  return typeof message?.content === 'string' ? message.content : ''
}

function sleep(ms: number): Promise<void> {
  return new Promise(resolve => window.setTimeout(resolve, ms))
}

type SupportWorkbenchProps = { account: AccountSummary }

/**
 * Read-only guidance for the rules drawer's 「去 AI 设置」 link (PRD 6.8): the
 * unified settings own every field, so this dialog explains the delegation and
 * only deep-links to it. It deliberately contains no form control; Escape and
 * the backdrop close it through `useSupportModal`.
 */
function SupportAiSettingsHelp({
  onClose,
  onOpenSettings,
}: {
  onClose: () => void
  onOpenSettings: () => void
}) {
  const t = useT()
  const dialogRef = useSupportModal<HTMLElement>(true, onClose)
  return createPortal(
    <div
      className="support-ai-help-backdrop"
      onMouseDown={(event) => {
        if (event.target === event.currentTarget)
          onClose()
      }}
    >
      <section
        ref={dialogRef}
        className="support-ai-help"
        role="dialog"
        aria-modal="true"
        aria-labelledby="support-ai-help-title"
        aria-describedby="support-ai-help-desc"
        tabIndex={-1}
      >
        <h3 id="support-ai-help-title">{t('统一 AI 设置')}</h3>
        <div id="support-ai-help-desc" className="support-ai-help-body">
          <p>{t('模型服务地址、API Key、模型列表、当前模型与推理强度都在「设置 → AI 设置」里统一维护。')}</p>
          <p>{t('自动回复、群聊自动回复和线索分析共用这个账号的同一份 AI 配置，自动规则里不需要再填写。')}</p>
        </div>
        <footer className="support-ai-help-actions">
          <button type="button" className="support-ai-help-cancel" onClick={onClose}>
            {t('取消')}
          </button>
          <button type="button" className="support-ai-help-open" onClick={onOpenSettings}>
            {t('打开 AI 设置')}
          </button>
        </footer>
      </section>
    </div>,
    document.body,
  )
}

export default function SupportWorkbench({ account }: SupportWorkbenchProps) {
  const t = useT()
  const isNarrow = useStore(state => state.threads.isNarrow)
  const threadItems = useStore(state => state.threads.items)
  const sendDenied = useStore(selectSendDenied)
  const support = useSupport(account.id)

  const [filter, setFilter] = useState<SupportFilter>('all')
  const [pageSize, setPageSize] = useState(QUEUE_PAGE_SIZE)
  const [selectedId, setSelectedId] = useState<string | null>(null)
  const [mobileDetail, setMobileDetail] = useState(false)
  const [configOpen, setConfigOpen] = useState(false)
  const [unmarkOpen, setUnmarkOpen] = useState(false)
  const [rulesOpen, setRulesOpen] = useState(false)
  const [recordsOpen, setRecordsOpen] = useState(false)
  const [aiHelpOpen, setAiHelpOpen] = useState(false)

  const [aiConfig, setAiConfig] = useState<AiConfig | null>(null)
  const [configStatus, setConfigStatus] = useState<'loading' | 'ready' | 'error'>('loading')

  const [chatMessages, setChatMessages] = useState<Message[]>([])
  const [chatLoading, setChatLoading] = useState(false)
  const [chatError, setChatError] = useState('')
  const [sendBubbles, setSendBubbles] = useState<Record<string, SendBubble>>({})
  const [streamThreadId, setStreamThreadId] = useState<string | null>(null)

  const firstRowRef = useRef<HTMLButtonElement | null>(null)
  const emptyGuideRef = useRef<HTMLButtonElement | null>(null)
  const unmarkTriggerRef = useRef<HTMLButtonElement | null>(null)
  const configTriggerRef = useRef<HTMLButtonElement | null>(null)
  const rulesTriggerRef = useRef<HTMLButtonElement | null>(null)
  const chatBodyRef = useRef<HTMLDivElement | null>(null)
  const draftInputRef = useRef<HTMLTextAreaElement | null>(null)
  const selectedIdRef = useRef<string | null>(null)
  const pendingChatRefreshRef = useRef<Set<string>>(new Set())
  const accountIdRef = useRef(account.id)
  accountIdRef.current = account.id

  const generationRef = useRef(0)
  const abortRef = useRef<AbortController | null>(null)
  const abortReasonRef = useRef<AbortReason>(null)
  const streamThreadRef = useRef<string | null>(null)
  const firstTokenTimerRef = useRef<number | null>(null)
  const totalTimerRef = useRef<number | null>(null)
  const configRequestRef = useRef(0)
  const sendingIdsRef = useRef<Set<string>>(new Set())

  const configured = aiConfigured(aiConfig)

  // W1 rules document: the takeover banner and the per-thread override read it
  // live, so a drawer save, a master toggle or an override change repaints this
  // view without a remount. The subscription follows the account (PRD 13).
  const subscribeRules = useCallback(
    (onChange: () => void) => subscribeSupportRules(account.id, onChange),
    [account.id],
  )
  const readRulesSnapshot = useCallback(() => getSupportRulesSnapshot(account.id), [account.id])
  const rulesDoc = useSyncExternalStore(subscribeRules, readRulesSnapshot, readRulesSnapshot)

  useEffect(() => {
    selectedIdRef.current = selectedId
  }, [selectedId])

  const rows = useMemo<QueueRow[]>(() => {
    const byId = new Map(threadItems.map(thread => [thread.id, thread]))
    const order: Record<SupportStatus, number> = { pending: 1, ai: 2, human: 3 }
    const list: QueueRow[] = []
    for (const [threadId, record] of Object.entries(support.threads)) {
      if (!record.marked)
        continue
      const thread = byId.get(threadId)
      // Entries without metadata stay in storage; they simply cannot render.
      if (!thread)
        continue
      const status = supportStatus(record)
      if (!status)
        continue
      list.push({ thread, record, status })
    }
    list.sort((left, right) => {
      if (left.status !== right.status)
        return order[left.status] - order[right.status]
      if (left.status === 'pending') {
        return (left.record.pendingSince ?? 0) - (right.record.pendingSince ?? 0)
      }
      return right.record.updatedAt - left.record.updatedAt
    })
    return list
  }, [support, threadItems])

  const filteredRows = useMemo(
    () => (filter === 'all' ? rows : rows.filter(row => row.status === filter)),
    [rows, filter],
  )

  const visibleRows = useMemo(
    () => filteredRows.slice(0, pageSize),
    [filteredRows, pageSize],
  )

  const groups = useMemo(
    () => GROUP_ORDER
      .map(status => ({
        status,
        rows: visibleRows.filter(row => row.status === status),
      }))
      .filter(group => group.rows.length > 0),
    [visibleRows],
  )

  const firstVisibleId = groups[0]?.rows[0]?.thread.id ?? null
  const selected = rows.find(row => row.thread.id === selectedId) ?? null
  const pending = pendingCount(support)
  const totalPending = rows.filter(row => row.status === 'pending').length
  const totalHuman = rows.filter(row => row.status === 'human').length

  const loadAiConfig = useCallback(async (): Promise<void> => {
    // A slower answer for a previous account must not overwrite this one.
    const request = configRequestRef.current + 1
    configRequestRef.current = request
    setConfigStatus('loading')
    try {
      const next = await wechatApi.getAiConfig(account.id)
      if (configRequestRef.current !== request)
        return
      setAiConfig(next)
      setConfigStatus('ready')
    }
    catch {
      if (configRequestRef.current !== request)
        return
      // A failed read must not block the queue or the conversation.
      setAiConfig(null)
      setConfigStatus('error')
    }
  }, [account.id])

  useEffect(() => {
    void loadAiConfig()
  }, [loadAiConfig])

  // A save in the AI settings modal changes the model the next draft uses and
  // whether the unconfigured banner still applies. Other accounts' writes are
  // ignored; remounting already reads the configuration again.
  useEffect(() => subscribeAiConfigChanged((accountId) => {
    if (accountId === account.id)
      void loadAiConfig()
  }), [account.id, loadAiConfig])

  useEffect(() => {
    setSelectedId(null)
    setMobileDetail(false)
    setPageSize(QUEUE_PAGE_SIZE)
    setFilter('all')
    setConfigOpen(false)
    setRulesOpen(false)
    setRecordsOpen(false)
    setAiHelpOpen(false)
    setSendBubbles({})
    setStreamThreadId(null)
    streamThreadRef.current = null
    abortRef.current = null
    abortReasonRef.current = null
    sendingIdsRef.current.clear()
  }, [account.id])

  // A workbench opened again (fresh mount or account switch) has no live
  // generation or send poll behind the stored states. Recover them before the
  // queue renders; the store write refreshes `useSupport`.
  useEffect(() => {
    recoverStaleSupport(account.id)
  }, [account.id])

  useEffect(() => {
    setPageSize(QUEUE_PAGE_SIZE)
  }, [filter])

  useEffect(() => {
    if (selectedId && !rows.some(row => row.thread.id === selectedId))
      setSelectedId(null)
  }, [rows, selectedId])

  useEffect(() => {
    if (!rows.length)
      setMobileDetail(false)
  }, [rows.length])

  // Switching conversations aborts a running generation. The captured thread
  // id keeps the partial text with the conversation it belongs to; the new
  // conversation never receives a delta.
  useEffect(() => {
    const running = streamThreadRef.current
    if (!running || !abortRef.current || running === selectedId)
      return
    abortReasonRef.current = 'switch'
    abortRef.current.abort()
  }, [selectedId])

  // Account change and unmount abandon the request. A generation that is still
  // running is first persisted as stopped with its partial text, so the thread
  // never stays locked in `streaming`; then the abort drops the live request.
  useEffect(() => {
    const accountId = account.id
    return () => {
      const runningThreadId = streamThreadRef.current
      if (runningThreadId) {
        const latest = loadSupport(accountId).threads[runningThreadId]
        if (latest?.draftState === 'streaming')
          updateSupportThread(accountId, runningThreadId, draftStopped(latest, latest.draft))
      }
      generationRef.current += 1
      abortReasonRef.current = 'supersede'
      abortRef.current?.abort()
      abortRef.current = null
    }
  }, [account.id])

  useEffect(() => {
    if (!selectedId) {
      setChatMessages([])
      setChatError('')
      setChatLoading(false)
      return undefined
    }
    let cancelled = false
    setChatLoading(true)
    setChatError('')
    setChatMessages([])
    void wechatApi.listMessages(account.id, selectedId, CHAT_MESSAGE_LIMIT)
      .then((response) => {
        if (cancelled)
          return
        setChatMessages((response.items ?? []).slice().sort(compareMessages))
      })
      .catch((error: unknown) => {
        if (cancelled)
          return
        setChatError((error as Error).message || String(error))
      })
      .finally(() => {
        if (!cancelled)
          setChatLoading(false)
      })
    return () => {
      cancelled = true
    }
  }, [account.id, selectedId])

  // After a reload the in-memory bubble is gone, but an uncertain send keeps
  // its text and state in the stored record. Derive the same warning bubble so
  // "查看聊天记录" always has a real target.
  const selectedSendBubble = useMemo<SendBubble | null>(() => {
    if (!selected)
      return null
    const live = sendBubbles[selected.thread.id]
    if (live)
      return live
    if (selected.record.draftState === 'needs_review' && selected.record.draft.trim())
      return { text: selected.record.draft, state: 'needs_review' }
    return null
  }, [selected, sendBubbles])

  // A send interrupted by a reload has no in-flight poll any more. Treat it as
  // an unknown outcome rather than leaving the draft locked forever.
  useEffect(() => {
    if (!selected)
      return
    const threadId = selected.thread.id
    if (selected.record.draftState !== 'sending' || sendingIdsRef.current.has(threadId))
      return
    updateSupportThread(
      account.id,
      threadId,
      draftNeedsReview(selected.record, t('发送结果待确认，请检查聊天记录')),
    )
  }, [selected, account.id, t])

  useEffect(() => {
    if (chatLoading)
      return
    const frame = window.requestAnimationFrame(() => {
      const element = chatBodyRef.current
      if (element)
        element.scrollTop = element.scrollHeight
    })
    return () => window.cancelAnimationFrame(frame)
  }, [chatMessages, chatLoading, selectedId, selectedSendBubble])

  useEffect(() => {
    if (!selected || selected.record.draftState !== 'streaming')
      return
    const element = draftInputRef.current
    if (element)
      element.scrollTop = element.scrollHeight
  }, [selected?.record.draft, selected?.record.draftState])

  const refreshChat = useCallback(async (threadId: string): Promise<void> => {
    try {
      const response = await wechatApi.listMessages(account.id, threadId, CHAT_MESSAGE_LIMIT)
      if (selectedIdRef.current !== threadId)
        return
      setChatMessages((response.items ?? []).slice().sort(compareMessages))
      setChatError('')
    }
    catch {
      // The draft is already cleared; a stale list is better than an error.
    }
  }, [account.id])

  // A committed message in the open conversation refreshes this workbench's
  // own list. Events that arrive together are coalesced into one refresh, and
  // only the selected conversation is touched.
  useEffect(() => subscribeSupportMessage((accountId, threadId) => {
    if (accountId !== account.id || threadId !== selectedIdRef.current)
      return
    if (pendingChatRefreshRef.current.has(threadId))
      return
    pendingChatRefreshRef.current.add(threadId)
    void Promise.resolve().then(() => {
      pendingChatRefreshRef.current.delete(threadId)
      if (selectedIdRef.current === threadId)
        void refreshChat(threadId)
    })
  }), [account.id, refreshChat])

  function selectRow(threadId: string): void {
    setSelectedId(threadId)
    setMobileDetail(true)
  }

  function backToList(): void {
    setMobileDetail(false)
    window.requestAnimationFrame(() => firstRowRef.current?.focus())
  }

  function focusFirstQueueRow(): void {
    const target = firstRowRef.current ?? emptyGuideRef.current
    target?.focus()
  }

  function applyRecord(record: SupportThreadRecord): void {
    if (!selected)
      return
    updateSupportThread(account.id, selected.thread.id, record)
  }

  function handleModeAction(): void {
    if (!selected)
      return
    if (selected.record.mode === 'human') {
      if (canReturnToAi(selected.record)) {
        clearHumanMessage(account.id, selected.thread.id)
        applyRecord(returnToAi(selected.record))
      }
      return
    }
    applyRecord(takeoverThread(selected.record))
  }

  function closeUnmarkDialog(): void {
    setUnmarkOpen(false)
    window.requestAnimationFrame(() => unmarkTriggerRef.current?.focus())
  }

  /** Close the drawer and return focus to the button that opened it. Escape,
   *  the close button and the backdrop all use this path. */
  function closeConfig(): void {
    setConfigOpen(false)
    window.requestAnimationFrame(() => configTriggerRef.current?.focus())
  }

  /** Same return path for the 「自动规则」 drawer; the drawer calls this once
   *  it has settled its own unsaved-changes question. */
  function closeRules(): void {
    setRulesOpen(false)
    window.requestAnimationFrame(() => rulesTriggerRef.current?.focus())
  }

  /** Persist the selected conversation's A1 override immediately (review F5). */
  function changeThreadOverride(value: string): void {
    if (!selected)
      return
    setThreadOverride(account.id, selected.thread.id, value as SupportThreadOverride)
  }

  function confirmUnmark(): void {
    if (!selected)
      return
    const threadId = selected.thread.id
    // A running generation is abandoned; it must not recreate the entry.
    if (streamThreadRef.current === threadId) {
      generationRef.current += 1
      abortReasonRef.current = 'supersede'
      abortRef.current?.abort()
      abortRef.current = null
      streamThreadRef.current = null
      setStreamThreadId(null)
    }
    removeSupportThread(account.id, threadId)
    setSendBubbles((current) => {
      const next = { ...current }
      delete next[threadId]
      return next
    })
    setUnmarkOpen(false)
    setSelectedId(null)
    setMobileDetail(false)
    window.requestAnimationFrame(() => firstRowRef.current?.focus())
  }

  /** Parse an OpenAI-compatible SSE stream, ending at [DONE]. */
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
          // Keepalive comments and non-JSON lines are ignored.
        }
      }
    }
  }

  function clearGenerationTimers(): void {
    if (firstTokenTimerRef.current !== null) {
      window.clearTimeout(firstTokenTimerRef.current)
      firstTokenTimerRef.current = null
    }
    if (totalTimerRef.current !== null) {
      window.clearTimeout(totalTimerRef.current)
      totalTimerRef.current = null
    }
  }

  function stopGeneration(): void {
    if (!abortRef.current)
      return
    abortReasonRef.current = 'user'
    abortRef.current.abort()
  }

  async function generateDraft(): Promise<void> {
    if (!selected)
      return
    const accountId = account.id
    const threadId = selected.thread.id
    const record = loadSupport(accountId).threads[threadId] ?? selected.record
    // sendDenied deliberately does not appear here: a read-only account can
    // still ask AI for a draft (A11).
    if (!canGenerate(record, { configured }))
      return
    const model = aiConfig?.model || aiConfig?.models?.[0] || ''
    if (!model)
      return

    // A new generation supersedes any previous request immediately.
    if (abortRef.current) {
      generationRef.current += 1
      abortReasonRef.current = 'supersede'
      abortRef.current.abort()
    }
    const generation = generationRef.current + 1
    generationRef.current = generation
    const aborter = new AbortController()
    abortRef.current = aborter
    abortReasonRef.current = null
    streamThreadRef.current = threadId
    setStreamThreadId(threadId)
    setSendBubbles((current) => {
      const next = { ...current }
      delete next[threadId]
      return next
    })
    updateSupportThread(accountId, threadId, draftStarted(record))

    let accumulated = ''
    let firstTokenSeen = false
    totalTimerRef.current = window.setTimeout(() => {
      abortReasonRef.current = 'timeout'
      aborter.abort()
    }, SUPPORT_TOTAL_TIMEOUT_MS)

    try {
      const response = await wechatApi.listMessages(accountId, threadId, CHAT_MESSAGE_LIMIT)
      if (generationRef.current !== generation)
        return
      const systemPrompt = effectivePrompt(loadSupport(accountId), threadId)
      const messages = buildDraftMessages({ messages: response.items ?? [], systemPrompt })

      firstTokenTimerRef.current = window.setTimeout(() => {
        if (!firstTokenSeen) {
          abortReasonRef.current = 'timeout'
          aborter.abort()
        }
      }, SUPPORT_FIRST_TOKEN_TIMEOUT_MS)

      const completion = await wechatApi.aiChatCompletions(accountId, {
        model,
        stream: true,
        messages,
        // Omitting an empty value keeps models that reject it working.
        ...(aiConfig?.reasoning ? { reasoning_effort: aiConfig.reasoning } : {}),
      }, aborter.signal)

      const append = (delta: string): void => {
        if (generationRef.current !== generation || streamThreadRef.current !== threadId)
          return
        if (!firstTokenSeen) {
          firstTokenSeen = true
          if (firstTokenTimerRef.current !== null) {
            window.clearTimeout(firstTokenTimerRef.current)
            firstTokenTimerRef.current = null
          }
        }
        accumulated += delta
        updateSupportThread(accountId, threadId, { draft: accumulated })
      }

      const contentType = completion.headers.get('content-type') ?? ''
      if (contentType.includes('text/event-stream'))
        await consumeSse(completion, append)
      else
        accumulated = extractMessageContent(await completion.json() as Record<string, unknown>)

      if (generationRef.current !== generation)
        return
      const latest = loadSupport(accountId).threads[threadId]
      if (latest)
        updateSupportThread(accountId, threadId, draftDeltaDone(latest, accumulated))
    }
    catch (error) {
      if (generationRef.current !== generation)
        return
      const latest = loadSupport(accountId).threads[threadId]
      if (!latest)
        return
      if (abortReasonRef.current === 'timeout') {
        updateSupportThread(accountId, threadId, draftFailed(latest, t('AI 响应超时'), 'timeout'))
      }
      else if (abortReasonRef.current === 'user' || abortReasonRef.current === 'switch') {
        updateSupportThread(accountId, threadId, draftStopped(latest, accumulated))
      }
      else if (isAiNotConfigured(error)) {
        // The server, not the HTTP status, proves the configuration is missing.
        // Show the unconfigured banner and leave the thread waiting for setup,
        // not pretending a draft failed.
        setAiConfig(current => (current ? { ...current, keyConfigured: false } : current))
        updateSupportThread(accountId, threadId, { draftState: 'idle', draftError: '' })
      }
      else {
        updateSupportThread(accountId, threadId, draftFailed(latest, t('AI 生成失败'), 'generation'))
      }
    }
    finally {
      clearGenerationTimers()
      if (generationRef.current === generation) {
        abortRef.current = null
        streamThreadRef.current = null
        abortReasonRef.current = null
        setStreamThreadId(null)
      }
    }
  }

  function changeDraft(value: string): void {
    if (!selected)
      return
    const record = selected.record
    // A send in flight and an uncertain outcome keep the text locked.
    if (record.draftState === 'streaming' || record.draftState === 'sending' || record.draftState === 'needs_review')
      return
    updateSupportThread(account.id, selected.thread.id, {
      draft: value,
      draftState: value.trim() ? 'ready' : 'idle',
      draftError: '',
      pendingSince: record.mode === 'ai' && value.trim()
        ? record.pendingSince ?? Date.now()
        : record.pendingSince,
    })
  }

  function changePromptOverride(value: string): void {
    if (!selected)
      return
    updateSupportThread(account.id, selected.thread.id, {
      promptOverride: value.trim() ? value : null,
    })
  }

  async function pollSend(sendId: string, accountId: string): Promise<SendIntent | null> {
    let last: SendIntent | null = null
    for (let attempt = 0; attempt < SEND_POLL_ATTEMPTS; attempt += 1) {
      // Same rhythm as the chat send: tight at first, then back off.
      await sleep(attempt < 5 ? 150 : 700)
      try {
        last = await wechatApi.getSend(accountId, sendId)
      }
      catch {
        continue
      }
      if (TERMINAL_SEND_STATES.has(last.state))
        return last
    }
    return last
  }

  async function sendDraft(): Promise<void> {
    if (!selected || sendDenied)
      return
    const accountId = account.id
    const threadId = selected.thread.id
    if (sendingIdsRef.current.has(threadId))
      return
    const record = loadSupport(accountId).threads[threadId]
    if (!record || !canSend(record, sendDenied))
      return
    const text = record.draft
    const previousMode: SupportMode = record.mode

    sendingIdsRef.current.add(threadId)
    updateSupportThread(accountId, threadId, draftSending(record))
    setSendBubbles(current => ({ ...current, [threadId]: { text, state: 'sending' } }))

    try {
      const intent = await wechatApi.sendText(accountId, threadId, text)
      let final = intent
      if (!TERMINAL_SEND_STATES.has(intent.state)) {
        const polled = await pollSend(intent.id, accountId)
        if (polled)
          final = polled
      }
      const state = final.state
      const latest = loadSupport(accountId).threads[threadId]
      // Persist the outcome even after an account switch (it belongs to the
      // old account), but only touch the visible UI for the current account.
      const stillCurrent = accountIdRef.current === accountId
      if (state === 'accepted') {
        if (latest)
          updateSupportThread(accountId, threadId, draftSent(latest))
        noteSupportHumanSend(accountId, threadId)
        if (stillCurrent)
          setSendBubbles(current => ({ ...current, [threadId]: { text, state: 'accepted' } }))
        if (stillCurrent && selectedIdRef.current === threadId)
          await refreshChat(threadId)
      }
      else if (state === 'failed') {
        const message = sendFailureMessage(final.errorCode)
        if (latest)
          updateSupportThread(accountId, threadId, draftSendFailed(latest, message, previousMode))
        if (stillCurrent) {
          setSendBubbles(current => ({ ...current, [threadId]: { text, state: 'failed', error: message } }))
          applySendRestrictions(sendRestriction({ code: final.errorCode, state: final.state }))
        }
      }
      else if (state === 'cancelled') {
        if (latest)
          updateSupportThread(accountId, threadId, draftSendCancelled(latest, previousMode))
        if (stillCurrent)
          setSendBubbles(current => ({ ...current, [threadId]: { text, state: 'cancelled' } }))
      }
      else {
        // needs_review, or still no terminal answer after polling: the result is
        // unknown. Keep the text and never offer a one-click resend.
        const message = t('发送结果待确认，请检查聊天记录')
        if (latest)
          updateSupportThread(accountId, threadId, draftNeedsReview(latest, message))
        if (stillCurrent)
          setSendBubbles(current => ({ ...current, [threadId]: { text, state: 'needs_review' } }))
      }
    }
    catch (error) {
      const message = error instanceof WechatApiError
        ? (error.message || sendFailureMessage(error.code))
        : sendFailureMessage(error)
      const latest = loadSupport(accountId).threads[threadId]
      if (latest)
        updateSupportThread(accountId, threadId, draftSendFailed(latest, message, previousMode))
      if (accountIdRef.current === accountId) {
        setSendBubbles(current => ({ ...current, [threadId]: { text, state: 'failed', error: message } }))
        if (error instanceof WechatApiError)
          applySendRestrictions(sendRestriction({ status: error.status, code: error.code }))
      }
    }
    finally {
      sendingIdsRef.current.delete(threadId)
    }
  }

  function viewRecord(): void {
    const body = chatBodyRef.current
    if (!body)
      return
    window.requestAnimationFrame(() => {
      const target = body.querySelector<HTMLElement>('[data-msgstate="needs-review"]')
      if (target && typeof target.scrollIntoView === 'function')
        target.scrollIntoView({ block: 'end' })
      else
        body.scrollTop = body.scrollHeight
    })
  }

  const showDetail = isNarrow && Boolean(selected) && mobileDetail
  const returnBlocked = selected
    ? selected.record.draftState === 'needs_review'
      ? t('发送结果待确认，确认前不能交还 AI。')
      : t('有未发送的草稿，发送或清空后才能交还 AI。')
    : ''
  const draftEditable = selected
    ? selected.record.draftState !== 'streaming'
      && selected.record.draftState !== 'sending'
      && selected.record.draftState !== 'needs_review'
    : false
  const generateAllowed = selected ? canGenerate(selected.record, { configured }) : false
  const sendAllowed = selected ? canSend(selected.record, sendDenied) : false
  const streaming = selected ? streamThreadId === selected.thread.id : false
  const hasDraft = Boolean(selected?.record.draft)
  // The queue only holds conversations the operator marked; every row is a
  // direct chat, so the override control belongs to the selected one alone.
  const threadOverride = selected ? threadOverrideFor(rulesDoc, selected.thread.id) : 'follow'

  return (
    <section className={`support-page${showDetail ? ' is-mobile-detail' : ''}`}>
      <header className="support-head">
        {showDetail && (
          <button
            type="button"
            className="icon-button back-button"
            title={t('返回客服队列')}
            aria-label={t('返回客服队列')}
            onClick={backToList}
          >
            <Icon name="chevron-left" size={20} />
          </button>
        )}
        <div className="support-heading">
          <h2>{t('AI 客服')}</h2>
          <p className="support-sub">{t('AI 起草 · 人工确认发送')}</p>
        </div>
        <div className="support-head-actions">
          <button
            ref={configTriggerRef}
            type="button"
            className="support-config-button"
            title={t('客服提示词')}
            aria-expanded={configOpen}
            onClick={() => setConfigOpen(true)}
          >
            <Icon name="settings" size={16} />
            <span>{t('提示词')}</span>
          </button>
          <button
            ref={rulesTriggerRef}
            type="button"
            className="support-config-button"
            title={t('自动规则')}
            aria-expanded={rulesOpen}
            onClick={() => setRulesOpen(true)}
          >
            <Icon name="gpt" size={16} />
            <span>{t('自动规则')}</span>
          </button>
        </div>
      </header>

      <div className="support-banners">
        {sendDenied && (
          <div className="support-banner danger" role="alert">
            <Icon name="alert" size={14} />
            <span>{t('工作台所有发送操作均已禁用')}</span>
          </div>
        )}
        {configStatus === 'error'
          ? (
            <div className="support-banner warning" role="status" aria-live="polite">
              <Icon name="alert" size={14} />
              <span>{t('AI 配置读取失败，不影响查看会话。')}</span>
              <button type="button" className="support-link-button" onClick={() => void loadAiConfig()}>
                {t('重试')}
              </button>
            </div>
          )
          : configStatus === 'ready' && !configured
            ? (
              <div className="support-banner warning" role="status" aria-live="polite">
                <Icon name="alert" size={14} />
                <span>{t('未配置 AI 服务')}</span>
                <button type="button" className="support-link-button" onClick={() => openAiSettings()}>
                  {t('去配置')}
                </button>
              </div>
            )
            : null}
        {/* The takeover status stays visible in both master states, together
            with the two P0 execution-limit phrases (review §5.3). */}
        <div
          className="support-banner support-auto-banner"
          role="status"
          aria-live="polite"
          data-auto-master={rulesDoc.masterEnabled ? 'on' : 'off'}
        >
          <Icon name="headset" size={14} />
          <span>
            {rulesDoc.masterEnabled
              ? t('自动接管已开启 · 关闭页面后自动回复暂停，后台标签最坏约 15 秒延迟')
              : t('自动接管已暂停 · 规则只保存、不生效；关闭页面后自动回复暂停，后台标签最坏约 15 秒延迟')}
          </span>
        </div>
      </div>

      <div className="support-body">
        <aside className="support-queue" aria-label={t('客服会话队列')}>
          <div className="support-queue-head">
            <span className="support-queue-title">{t('客服会话')} · {rows.length}</span>
            {pending > 0 && (
              <span className="support-pending-capsule">{badgeText(pending)} {t('待接管')}</span>
            )}
          </div>

          <div className="support-filters" role="group" aria-label={t('筛选客服会话')}>
            <button
              type="button"
              className={`support-chip${filter === 'all' ? ' active' : ''}`}
              aria-pressed={filter === 'all'}
              onClick={() => setFilter('all')}
            >
              {t('全部')} <span>{rows.length}</span>
            </button>
            <button
              type="button"
              className={`support-chip${filter === 'pending' ? ' active' : ''}`}
              aria-pressed={filter === 'pending'}
              onClick={() => setFilter('pending')}
            >
              {t('待接管')} <span>{totalPending}</span>
            </button>
            <button
              type="button"
              className={`support-chip${filter === 'human' ? ' active' : ''}`}
              aria-pressed={filter === 'human'}
              onClick={() => setFilter('human')}
            >
              {t('已接管')} <span>{totalHuman}</span>
            </button>
          </div>

          <div className="support-queue-list scrollbar-thin">
            {rows.length === 0
              ? (
                <div className="support-empty">
                  <span className="support-empty-icon"><Icon name="headset" size={26} /></span>
                  <p>{t('还没有客服会话。')}</p>
                  <p className="support-empty-hint">{t('在聊天里打开一个单聊，点「标记为客服」把它加入工作台。')}</p>
                  <button
                    ref={emptyGuideRef}
                    type="button"
                    className="support-empty-button"
                    onClick={() => setRailView('chats')}
                  >
                    {t('去聊天里选择会话')}
                  </button>
                </div>
              )
              : filteredRows.length === 0
                ? <div className="support-empty"><p>{t('没有符合当前筛选的会话。')}</p></div>
                : (
                  <>
                    {groups.map(group => (
                      <section key={group.status} className="support-group">
                        <div className="support-group-head">
                          <span>{t(GROUP_LABEL[group.status])}</span>
                          <span>{group.rows.length}</span>
                        </div>
                        {group.rows.map((row) => (
                          <button
                            key={row.thread.id}
                            ref={row.thread.id === firstVisibleId ? firstRowRef : undefined}
                            type="button"
                            className={`support-row${row.thread.id === selectedId ? ' active' : ''}`}
                            data-status={row.status}
                            onClick={() => selectRow(row.thread.id)}
                          >
                            <ThreadAvatar
                              accountId={account.id}
                              name={threadName(row.thread)}
                              username={row.thread.peerId}
                              kind={row.thread.kind}
                              members={row.thread.avatarMembers}
                              size={38}
                            />
                            <span className="support-row-main">
                              <span className="support-row-top">
                                <strong>{threadName(row.thread)}</strong>
                                <em>{t(threadKindLabel(row.thread.kind, row.thread.peerId))}</em>
                              </span>
                              <span className="support-row-preview">{t(previewText(row.thread))}</span>
                            </span>
                            <span className="support-row-status" data-status={row.status}>
                              {t(STATUS_LABEL[row.status])}
                            </span>
                          </button>
                        ))}
                      </section>
                    ))}
                    {filteredRows.length > pageSize && (
                      <button
                        type="button"
                        className="support-load-more"
                        onClick={() => setPageSize(size => size + QUEUE_PAGE_SIZE)}
                      >
                        {t('加载更多')}
                      </button>
                    )}
                  </>
                )}
          </div>
        </aside>

        <main className="support-chat">
          {!selected
            ? (
              <div className="support-chat-empty">
                <span className="support-chat-empty-icon"><Icon name="headset" size={30} /></span>
                <p>{t('选择一个客服会话开始查看聊天记录。')}</p>
                {rows.length === 0
                  ? (
                    <button type="button" onClick={() => setRailView('chats')}>
                      {t('去聊天里选择会话')}
                    </button>
                  )
                  : (
                    <button type="button" onClick={focusFirstQueueRow}>
                      {t('选择会话')}
                    </button>
                  )}
              </div>
            )
            : (
              <>
                <header className="support-chat-head">
                  <ThreadAvatar
                    accountId={account.id}
                    name={threadName(selected.thread)}
                    username={selected.thread.peerId}
                    kind={selected.thread.kind}
                    members={selected.thread.avatarMembers}
                    size={34}
                  />
                  <div className="support-chat-title">
                    <h3>{threadName(selected.thread)}</h3>
                    <p>{t(threadKindLabel(selected.thread.kind, selected.thread.peerId))} · {statusSummary(selected, t)}</p>
                  </div>
                  <div className="support-chat-actions">
                    <div className="support-override">
                      <select
                        className="support-override-select"
                        aria-label={t('本会话自动回复覆盖')}
                        value={threadOverride}
                        onChange={event => changeThreadOverride(event.target.value)}
                      >
                        <option value="follow">{t('跟随账号默认')}</option>
                        <option value="on">{t('强制开')}</option>
                        <option value="off">{t('强制关')}</option>
                      </select>
                      {threadOverride === 'off' && (
                        <span className="support-override-badge" data-override="off">
                          {t('自动回复已强制关闭')}
                        </span>
                      )}
                      {threadOverride === 'on' && (
                        <span className="support-override-badge" data-override="on">
                          {t('自动回复强制开启')}
                        </span>
                      )}
                    </div>
                    {selected.record.mode === 'human'
                      ? (
                        <button
                          type="button"
                          className="support-action"
                          disabled={!canReturnToAi(selected.record)}
                          title={canReturnToAi(selected.record) ? t('交还 AI') : returnBlocked}
                          onClick={handleModeAction}
                        >
                          {t('交还 AI')}
                        </button>
                      )
                      : (
                        <button
                          type="button"
                          className="support-action primary"
                          title={t('接管会话')}
                          onClick={handleModeAction}
                        >
                          {t('接管会话')}
                        </button>
                      )}
                    <button
                      ref={unmarkTriggerRef}
                      type="button"
                      className="support-action danger"
                      title={t('取消客服标记')}
                      onClick={() => setUnmarkOpen(true)}
                    >
                      <Icon name="headset" size={13} />
                      <span>{t('取消标记')}</span>
                    </button>
                  </div>
                </header>

                <div className="support-chat-status" data-status={selected.status}>
                  <span className="support-status-dot" data-status={selected.status} />
                  {statusSummary(selected, t)}
                </div>

                <div ref={chatBodyRef} className="support-chat-body scrollbar-thin">
                  {chatLoading
                    ? <div className="support-chat-loading"><LoadingDots /></div>
                    : chatError
                      ? (
                        <div className="support-error">
                          <Icon name="alert" size={13} />
                          <span>{chatError}</span>
                        </div>
                      )
                      : chatMessages.length === 0 && !selectedSendBubble
                        ? <p className="support-chat-hint">{t('暂无消息记录')}</p>
                        : chatMessages.map((message) => {
                          const outgoing = message.direction === 'outgoing'
                          const text = message.type === 1
                            ? (message.body ?? '')
                            : messageTypeLabel(message.type, message.appMessageType)
                          return (
                            <div
                              key={message.id}
                              className={`support-bubble-row${outgoing ? ' outgoing' : ''}`}
                            >
                              <div className="support-bubble">
                                <span>{text || t('（空消息）')}</span>
                                <time>{formatClock(message.createdAt)}</time>
                              </div>
                            </div>
                          )
                        })}
                  {selectedSendBubble && (
                    <div className="support-bubble-row outgoing">
                      <div
                        className="support-bubble support-send-bubble"
                        data-msgstate={sendBubbleDomState(selectedSendBubble.state)}
                      >
                        <span>{selectedSendBubble.text || t('（空消息）')}</span>
                        <span className="support-send-state" data-state={sendBubbleDomState(selectedSendBubble.state)}>
                          {selectedSendBubble.state === 'failed' && selectedSendBubble.error
                            ? selectedSendBubble.error
                            : t(SEND_BUBBLE_LABEL[selectedSendBubble.state])}
                        </span>
                      </div>
                    </div>
                  )}
                </div>
              </>
            )}
        </main>

        <aside className="support-draft" aria-label={t('AI 草稿')}>
          <header className="support-draft-head">
            <h3>{t('AI 草稿')}</h3>
            {selected && (
              <span className="support-draft-state" data-state={selected.record.draftState}>
                {t(DRAFT_STATE_LABEL[selected.record.draftState])}
              </span>
            )}
          </header>

          {!selected
            ? <p className="support-draft-hint">{t('选择会话后在这里查看 AI 草稿。')}</p>
            : (
              <div className="support-draft-body">
                <div className="support-draft-status" data-status={selected.status}>
                  <span className="support-status-dot" data-status={selected.status} />
                  {t(draftSummary(selected.record))}
                </div>

                {selected.record.mode === 'human' && hasDraft && (
                  <p className="support-draft-note">{t('草稿为接管前 AI 生成保留。')}</p>
                )}

                <textarea
                  ref={draftInputRef}
                  className="support-draft-input"
                  value={selected.record.draft}
                  readOnly={!draftEditable}
                  placeholder={t('点击「生成草稿」，或直接输入回复。')}
                  aria-label={t('AI 草稿')}
                  onChange={event => changeDraft(event.target.value)}
                />

                {selected.record.draftError
                  && selected.record.draftState !== 'needs_review'
                  && selected.record.draftState !== 'send_failed' && (
                  <div className="support-error">
                    <Icon name="alert" size={13} />
                    <span>{selected.record.draftError}</span>
                  </div>
                )}

                <details className="support-prompt">
                  <summary>{t('提示词 · 账号默认 + 会话覆盖')}</summary>
                  <div className="support-prompt-body">
                    <div className="support-prompt-label">{t('账号默认（在配置页编辑）')}</div>
                    <pre className="support-prompt-text">
                      {support.defaultPrompt.trim() || t(DEFAULT_SUPPORT_PROMPT)}
                    </pre>
                    <label className="support-prompt-label" htmlFor="support-prompt-override">
                      {t('会话覆盖（留空使用账号默认）')}
                    </label>
                    <textarea
                      id="support-prompt-override"
                      className="support-prompt-input"
                      rows={4}
                      value={selected.record.promptOverride ?? ''}
                      placeholder={t('留空则使用账号默认提示词')}
                      onChange={event => changePromptOverride(event.target.value)}
                    />
                  </div>
                </details>

                <div className="support-draft-actions">
                  {selected.record.draftState !== 'needs_review' && (streaming
                    ? (
                      <button type="button" onClick={stopGeneration}>
                        {t('停止')}
                      </button>
                    )
                    : (
                      <button
                        type="button"
                        disabled={!generateAllowed}
                        title={generateAllowed
                          ? t('生成草稿')
                          : t(!configured ? '请先配置 AI 服务' : '当前会话暂不能生成草稿')}
                        onClick={() => void generateDraft()}
                      >
                        {selected.record.draftState === 'failed'
                          ? t('重试')
                          : hasDraft ? t('重新生成') : t('生成草稿')}
                      </button>
                    ))}

                  {selected.record.draftState === 'needs_review'
                    ? (
                      <button type="button" onClick={viewRecord}>
                        {t('查看聊天记录')}
                      </button>
                    )
                    : (
                      <button
                        type="button"
                        disabled={!sendAllowed}
                        title={sendDenied
                          ? t('发送已禁用')
                          : t(sendAllowed ? '发送' : '当前不能发送')}
                        onClick={() => void sendDraft()}
                      >
                        {selected.record.draftState === 'sending' ? t('发送中…') : t('发送')}
                      </button>
                    )}
                </div>

                <p className="support-draft-note">
                  {t('首 token 20 秒、整体 120 秒超时会按失败处理，不自动重试。')}
                </p>
              </div>
            )}
        </aside>
      </div>

      {configOpen && (
        <SupportConfigDrawer
          accountId={account.id}
          defaultPrompt={support.defaultPrompt}
          onClose={closeConfig}
          onOpenAiSettings={() => {
            closeConfig()
            openAiSettings()
          }}
        />
      )}

      {rulesOpen && (
        <Suspense fallback={null}>
          <SupportRulesDrawer
            accountId={account.id}
            configured={configured}
            selectedThreadId={selected?.thread.id ?? null}
            selectedThreadName={selected ? threadName(selected.thread) : null}
            onClose={closeRules}
            onOpenRecords={() => setRecordsOpen(true)}
            onOpenAiSettings={() => setAiHelpOpen(true)}
          />
        </Suspense>
      )}

      {/* The records panel opens above the drawer; `useSupportModal` returns
          focus to the drawer's records button when it closes, leaving the
          drawer mounted, so this path needs no focus handling here. */}
      {recordsOpen && (
        <Suspense fallback={null}>
          <SupportRecordsPanel accountId={account.id} onClose={() => setRecordsOpen(false)} />
        </Suspense>
      )}

      {aiHelpOpen && (
        <SupportAiSettingsHelp
          onClose={() => setAiHelpOpen(false)}
          onOpenSettings={() => {
            setAiHelpOpen(false)
            openAiSettings()
          }}
        />
      )}

      <SupportConfirmDialog
        open={unmarkOpen}
        title={t('取消客服标记？')}
        description={t('该会话将移出 AI 客服工作台，模式、草稿和提示词覆盖会被清空。聊天记录不受影响。')}
        confirmLabel={t('取消标记')}
        danger
        onCancel={closeUnmarkDialog}
        onConfirm={confirmUnmark}
      />
    </section>
  )
}