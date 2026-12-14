// AI support phase two, W1 — the 「自动规则」 drawer: the master switch, the four
// rule sections (PRD 6.2–6.5), the risk confirmations and the local save path.
//
// Storage rules that shape this file:
// - the account rule document (rules, acknowledgements, master switch, thread
//   overrides) is read and written through `support-rules.ts`;
// - the D1–D7 lead card is a conversation-level document in `support-leads.ts`
//   and never enters the rules document (prototype review F3);
// - the master switch and the risk acknowledgements persist immediately, while
//   every rule edit waits for the save action; nothing here sends a message or
//   calls the daemon.
//
// Model, address, key, model list and reasoning belong to the unified AI
// settings (PRD 6.8): this drawer only reads the `configured` flag and offers a
// deep link, so an unconfigured account cannot start an automatic send.

import type { ReactNode } from 'react'
import { useEffect, useRef, useState } from 'react'
import { createPortal } from 'react-dom'
import { wechatApi } from '../api'
import { useT } from '../i18n/useT'
import { openFriendAcceptGate } from '../support-friend-auto'
import { AUTO_RECORD_LIMIT, getAutoRecordsSnapshot, subscribeAutoRecords } from '../support-records'
import { clearHumanMessage } from '../support-human-at'
import { clearGroupHumanHold, groupPauseState } from '../support-group-auto'
import { loadSupportLead, saveSupportLead } from '../support-leads'
import type {
  SupportLead,
  SupportLeadBudget,
  SupportLeadIntent,
  SupportLeadNextStep,
  SupportLeadStatus,
} from '../support-leads'
import { SUPPORT_LEAD_SUMMARY_MAX_CHARS } from '../support-leads'
import {
  SUPPORT_A3_TEMPLATES,
  SUPPORT_A6_TEMPLATES,
  SUPPORT_B5_TEMPLATES,
  SUPPORT_HOUR_OPTIONS,
  defaultSupportRules,
  defaultSupportRulesDocument,
  hasStoredSupportRules,
  loadSupportRules,
  mentionAllAckKey,
  resetSupportRules,
  saveSupportRules,
  setMasterEnabled,
  supportRulesStorageKey,
} from '../support-rules'
import type {
  SupportFailoverAction,
  SupportFriendLimitAction,
  SupportGroupScope,
  SupportGroupRange,
  SupportLeadTiming,
  SupportReplyTiming,
  SupportRules,
  SupportRulesDocument,
  SupportThreadOverride,
  SupportTimeWindow,
} from '../support-rules'
import Icon from './Icon'
import SupportConfirmDialog from './SupportConfirmDialog'
import SupportRulesConfirm from './SupportRulesConfirm'
import SupportGroupPicker, {
  deriveUnavailable,
  groupIdSuffix,
  groupIdentityText,
  groupOwnerSuffix,
  groupUnavailableLabel,
  readGroupProfile,
} from './SupportGroupPicker'
import type {
  GroupReadMap,
  GroupUnavailableMap,
  SupportGroupAddition,
} from './SupportGroupPicker'
import '../styles/components/support-rules.css'

/**
 * The confirmations this drawer raises. The kind doubles as the key inside the
 * stored document's `acknowledged` map, so the modal, the document and any later
 * audit of what the operator agreed to all use one name. `mention-all` is the
 * exception: the account-level scope and one group's range share this kind but
 * write their own key, so every ask also carries that key explicitly.
 */
type SupportConfirmKind
  = | 'reply'
    | 'group-reply'
    | 'friend'
    | 'welcome-reply'
    | 'welcome-friend'
    | 'source-scope'
    | 'mention-all'

type SupportRulesDrawerProps = {
  accountId: string
  /** Whether the unified AI settings are complete for this account. */
  configured: boolean
  selectedThreadId: string | null
  selectedThreadName: string | null
  onClose: () => void
  onOpenRecords: () => void
  onOpenAiSettings: () => void
}

/** What the drawer shows before the form: reading, no document, or a failure. */
type DrawerView = 'loading' | 'normal' | 'empty' | 'error'

type Choice = { value: string, label: string }

/** A choice the operator may not pick, with the reason in its label (§11.5). */
type RangeChoice = Choice & { disabled?: boolean }

type PendingAsk = {
  kind: SupportConfirmKind
  /**
   * The exact `acknowledged` key that accepting writes. Account-level risks use
   * the kind itself, and `mention-all` uses `mentionAllAckKey()`, while a
   * per-group range uses `mentionAllAckKey(groupId)` under the same kind.
   */
  ackKey: string
  /** Runs when the operator accepts; the rule switch turns on here. */
  apply: () => void
  /** Runs when the operator cancels, to pull a control back to its old value. */
  revert?: () => void
}

/**
 * The `acknowledged` key an account-level confirmation writes. A per-group
 * @everyone range keeps the same kind but writes `mentionAllAckKey(groupId)`.
 */
function acknowledgeKeyFor(kind: SupportConfirmKind): string {
  return kind === 'mention-all' ? mentionAllAckKey() : kind
}

const FOCUSABLE = [
  'button:not([disabled])',
  '[href]',
  'input:not([disabled])',
  'select:not([disabled])',
  'textarea:not([disabled])',
  '[tabindex]:not([tabindex="-1"])',
].join(', ')

/** Selects hold strings, so the rules' `null` (unlimited) gets this code. */
const UNLIMITED = 'unlimited'
/** The template dropdown's free-text entry; the text itself is what is stored. */
const CUSTOM_TEXT = '__custom__'

/** B4 example words: added only when the operator picks them, never on by default. */
const FRIEND_BLOCK_EXAMPLES = ['推广', '贷款', '兼职', '刷单', '博彩']

/** D2 preset categories stored as codes; anything else is a custom entry. */
const LEAD_CATEGORY_TEXT: Record<string, string> = {
  product: '产品咨询',
  price: '价格咨询',
  after_sales: '售后',
  partner: '合作',
  complaint: '投诉',
  other: '其他',
}
/** D2 ceiling from PRD 6.5: at most three categories the operator added. */
const LEAD_CUSTOM_CATEGORY_LIMIT = 3

const REPLY_TIMING_TEXT: Record<SupportReplyTiming, string> = {
  immediate: '立即',
  silent8: '静默 8 秒',
  silent20: '静默 20 秒',
  fixed30: '固定延迟 30 秒',
}

const FAILOVER_TEXT: Record<SupportFailoverAction, string> = {
  retry_then_human: '重试 1 次后转人工',
  human: '直接转人工',
  fallback: '发送兜底话术',
}

const FRIEND_LIMIT_TEXT: Record<SupportFriendLimitAction, string> = {
  stop: '停止并提示',
  record_only: '仅记录不处理',
}

const GROUP_SCOPE_TEXT: Record<SupportGroupScope, string> = {
  mentions_self: '仅 @我',
  mentions_self_or_all: '@我或 @所有人',
}

const GROUP_MODE_TEXT: Record<SupportThreadOverride, string> = {
  follow: '跟随账号默认',
  on: '开',
  off: '关',
}

/** 契约 C7 per-group range; the two mention labels are the account-level C3 ones. */
const GROUP_RANGE_TEXT: Record<SupportGroupRange, string> = {
  follow: '跟随账号默认',
  mentions_self: '仅 @我',
  mentions_self_or_all: '@我或 @所有人',
}

const A12_PAUSE_TEXT: Record<string, string> = {
  '5': '5 分钟',
  '15': '15 分钟',
  '30': '30 分钟',
  manual: '直到手动恢复',
}

const C6_WINDOW_TEXT: Record<string, string> = {
  '10': '10 分钟',
  '30': '30 分钟',
}

/** PRD C7 pause choices; 5 | 15 | 30 minutes or 'manual' (until resumed). */
const C7_PAUSE_TEXT: Record<string, string> = {
  '5': '5 分钟',
  '15': '15 分钟',
  '30': '30 分钟',
  manual: '直到手动恢复',
}

const LEAD_INTENT_TEXT: Record<SupportLeadIntent, string> = {
  high: '高',
  medium: '中',
  low: '低',
  unknown: '未知',
}

const LEAD_BUDGET_TEXT: Record<SupportLeadBudget, string> = {
  not_mentioned: '未提及',
  under_1000: '1000 以下',
  '1000_5000': '1000–5000',
  '5000_20000': '5000–2 万',
  over_20000: '2 万以上',
  unknown: '未知',
}

const LEAD_NEXT_STEP_TEXT: Record<Exclude<SupportLeadNextStep, ''>, string> = {
  quote: '报价',
  materials: '发资料',
  call: '约电话',
  human: '转人工',
  follow_up: '继续跟进',
}

const LEAD_STATUS_TEXT: Record<SupportLeadStatus, string> = {
  new: '新线索',
  following: '跟进中',
  won: '已成交',
  invalid: '无效',
}

/** Rules and leads are plain JSON values, so a round trip is a deep copy. */
function copyRules(rules: SupportRules): SupportRules {
  return JSON.parse(JSON.stringify(rules)) as SupportRules
}

function copyLead(lead: SupportLead): SupportLead {
  return JSON.parse(JSON.stringify(lead)) as SupportLead
}

/**
 * Equality with sorted keys: the draft is rebuilt through object spreads while
 * the stored document comes out of the module's normalizer, so property order
 * alone must never look like an unsaved change.
 */
function stableText(value: unknown): string {
  return JSON.stringify(value, (_key, item) => {
    if (!item || typeof item !== 'object' || Array.isArray(item))
      return item
    const sorted: Record<string, unknown> = {}
    for (const name of Object.keys(item).sort())
      sorted[name] = (item as Record<string, unknown>)[name]
    return sorted
  })
}

function sameValue(left: unknown, right: unknown): boolean {
  return stableText(left) === stableText(right)
}

/** Ceiling selects hold strings, so the stored `null` means unlimited here. */
function numberToChoice(value: number | null): string {
  return value === null ? UNLIMITED : String(value)
}

function choiceToNumber(value: string): number | null {
  return value === UNLIMITED ? null : Number(value)
}

function errorText(error: unknown): string {
  return error instanceof Error ? error.message : String(error)
}

/** Split a comma separated field, dropping blanks; both commas are accepted. */
function splitWords(value: string): string[] {
  return value.split(/[，,]/).map(word => word.trim()).filter(Boolean)
}

/** Select entries in map order, with every label translated by the caller. */
function choicesFromTexts(
  texts: Record<string, string>,
  translate: (source: string) => string,
): Choice[] {
  return Object.keys(texts).map(code => ({ value: code, label: translate(texts[code]) }))
}

/** Numeric ceilings, optionally ending with the unlimited entry. */
function limitChoices(
  numbers: readonly number[],
  translate: (source: string) => string,
  allowUnlimited = false,
): Choice[] {
  const choices: Choice[] = numbers.map(value => ({ value: String(value), label: String(value) }))
  if (allowUnlimited)
    choices.push({ value: UNLIMITED, label: translate('不限') })
  return choices
}

/** One rule row: the item id, its name, a hint and the control column. */
function RuleRow({
  code,
  item,
  label,
  hint,
  error,
  children,
}: {
  code: string
  item: string
  label: string
  hint?: string
  error?: string
  children: ReactNode
}) {
  return (
    <div className="support-rules-row" data-item={item}>
      <div className="support-rules-row-text">
        <p className="support-rules-row-name">
          <span className="support-rules-code" aria-hidden="true">{code}</span>
          <strong>{label}</strong>
        </p>
        {hint ? <small className="support-rules-hint">{hint}</small> : null}
        {error ? <small className="support-rules-error-text" role="alert">{error}</small> : null}
      </div>
      <div className="support-rules-row-control">{children}</div>
    </div>
  )
}

/** A collapsible PRD section; the summary is a native keyboard-toggleable one. */
function RuleSection({
  code,
  title,
  intro,
  children,
}: {
  code: string
  title: string
  intro: string
  children: ReactNode
}) {
  return (
    <details className="support-rules-section" data-section={code} open>
      <summary>
        <span className="support-rules-code" aria-hidden="true">{code}</span>
        {title}
      </summary>
      <div className="support-rules-section-body">
        <p className="support-rules-intro">{intro}</p>
        {children}
      </div>
    </details>
  )
}

/**
 * Release one group by hand. Rendered only for a selected row that is actually
 * held: a manual PRD C7 pause, which has no timer to expire, or a PRD A4 keyword
 * hold, which never expires either. A timed pause expires on its own, so a row in
 * the timed state shows no button; the caller picks the action and the notice.
 */
function GroupRestoreButton({
  group,
  label,
  notice,
  onClick,
}: {
  group: string
  label: string
  notice: string
  onClick: () => void
}) {
  return (
    <button
      type="button"
      className="support-rules-quiet"
      data-group-restore={group}
      title={notice}
      onClick={onClick}
    >
      {label}
    </button>
  )
}

function Toggle({
  label,
  checked,
  disabled = false,
  onChange,
}: {
  label: string
  checked: boolean
  disabled?: boolean
  onChange: (next: boolean) => void
}) {
  return (
    <label className="support-rules-switch">
      <input
        type="checkbox"
        role="switch"
        aria-label={label}
        checked={checked}
        disabled={disabled}
        onChange={event => onChange(event.target.checked)}
      />
      <span className="support-rules-switch-track" aria-hidden="true" />
    </label>
  )
}

function CheckBox({
  label,
  checked,
  disabled = false,
  readOnly = false,
  onChange,
}: {
  label: string
  checked: boolean
  disabled?: boolean
  readOnly?: boolean
  onChange?: (next: boolean) => void
}) {
  return (
    <label className="support-rules-check">
      <input
        type="checkbox"
        aria-label={label}
        checked={checked}
        disabled={disabled || readOnly}
        onChange={event => onChange?.(event.target.checked)}
      />
      <span>{label}</span>
    </label>
  )
}

function ChoiceSelect({
  label,
  value,
  choices,
  disabled = false,
  onChange,
}: {
  label: string
  value: string
  choices: Choice[]
  disabled?: boolean
  onChange?: (next: string) => void
}) {
  return (
    <select
      className="support-rules-select"
      aria-label={label}
      value={value}
      disabled={disabled}
      onChange={event => onChange?.(event.target.value)}
    >
      {choices.map(choice => (
        <option key={choice.value} value={choice.value}>{choice.label}</option>
      ))}
    </select>
  )
}

/**
 * 契约 C7 range select. Unlike `ChoiceSelect` it can disable a single option, which
 * is how a group whose profile says `canMentionAll=false` refuses
 * 「@我或 @所有人」 without hiding the other choices (§11.5). A value that is
 * already stored stays selectable-visible: an illegal or now-unreachable stored
 * value is never rewritten behind the operator's back.
 */
function GroupRangeSelect({
  label,
  value,
  choices,
  disabled = false,
  onChange,
}: {
  label: string
  value: string
  choices: RangeChoice[]
  disabled?: boolean
  onChange?: (next: string) => void
}) {
  return (
    <select
      className="support-rules-select"
      aria-label={label}
      value={value}
      disabled={disabled}
      onChange={event => onChange?.(event.target.value)}
    >
      {choices.map(choice => (
        <option
          key={choice.value}
          value={choice.value}
          disabled={choice.disabled === true}
        >
          {choice.label}
        </option>
      ))}
    </select>
  )
}

export default function SupportRulesDrawer({
  accountId,
  configured,
  selectedThreadId,
  selectedThreadName,
  onClose,
  onOpenRecords,
  onOpenAiSettings,
}: SupportRulesDrawerProps) {
  const t = useT()

  const [view, setView] = useState<DrawerView>('loading')
  const [loadFailure, setLoadFailure] = useState('')
  const [reloadToken, setReloadToken] = useState(0)
  const [stored, setStored] = useState<SupportRulesDocument>(defaultSupportRulesDocument)
  const [draft, setDraft] = useState<SupportRules | null>(null)
  // A rules draft started from the empty state is worth saving even while it
  // still equals the defaults, because that save creates the first document.
  const [startedFromEmpty, setStartedFromEmpty] = useState(false)
  const [storedLead, setStoredLead] = useState<SupportLead | null>(null)
  const [draftLead, setDraftLead] = useState<SupportLead | null>(null)
  const [recordCount, setRecordCount] = useState(0)
  const [notice, setNotice] = useState('')
  const [confirmKind, setConfirmKind] = useState<SupportConfirmKind | null>(null)
  const [dialog, setDialog] = useState<'cancel' | 'reset' | null>(null)
  const [friendGuard, setFriendGuard] = useState('')
  const [keywordDraft, setKeywordDraft] = useState('')
  const [categoryDraft, setCategoryDraft] = useState('')
  const [categoryGuard, setCategoryGuard] = useState('')
  const [openPromptGroup, setOpenPromptGroup] = useState('')
  // W4 §11: the read-only group list lives in `SupportGroupPicker`, but the
  // stage-two profile reads and the "unusable group" verdicts are shared with
  // the C2 rows, so the drawer owns both maps. They are request results, never
  // a second copy of settled state: nothing here is persisted.
  const [groupDetails, setGroupDetails] = useState<GroupReadMap>({})
  const [groupUnavailable, setGroupUnavailable] = useState<GroupUnavailableMap>({})
  // R2d: the manual C7 release is live pause state from `support-human-at`, not
  // a rule, so it is outside the draft/save path. The drawer only reads it, and
  // this counter forces the rerender that shows or hides a row's restore button
  // the moment the anchor changes.
  const [groupPauseRevision, setGroupPauseRevision] = useState(0)

  const drawerRef = useRef<HTMLElement | null>(null)
  const pendingAsk = useRef<PendingAsk | null>(null)
  const noticeTimer = useRef<number | null>(null)
  const threadRef = useRef(selectedThreadId)
  const draftLeadRef = useRef(draftLead)
  const storedLeadRef = useRef(storedLead)
  const closeRef = useRef(onClose)
  const requestCloseRef = useRef<() => void>(() => {})
  const overlayOpenRef = useRef(false)
  // Set to false on unmount so the per-group read loop stops writing state to a
  // drawer that is gone, and the account's own id is asked once per account.
  const aliveRef = useRef(true)
  const ownUsernameRef = useRef<string | null | undefined>(undefined)

  useEffect(() => () => {
    aliveRef.current = false
  }, [])

  threadRef.current = selectedThreadId
  draftLeadRef.current = draftLead
  storedLeadRef.current = storedLead
  closeRef.current = onClose

  const masterOn = stored.masterEnabled
  const overlayOpen = confirmKind !== null || dialog !== null
  overlayOpenRef.current = overlayOpen

  function acknowledged(kind: SupportConfirmKind, ackKey = acknowledgeKeyFor(kind)): boolean {
    return stored.acknowledged[ackKey] === true
  }

  // ---- reading the local documents ---------------------------------------

  useEffect(() => {
    setView('loading')
    setDraft(null)
    let cancelled = false
    // The account's own id only identifies this account, so an account switch or
    // a reload asks again instead of reusing the previous answer.
    ownUsernameRef.current = undefined
    // The first paint stays a skeleton for one frame: reading localStorage can
    // be slow when the quota is nearly full, and the click that opened the
    // drawer should not wait for it.
    const frame = window.requestAnimationFrame(() => {
      if (cancelled)
        return
      try {
        // `support-rules.ts` reads defensively, so probe the raw read first:
        // blocked or full storage must surface as a failure the operator can
        // retry, not as an account that has no rules.
        window.localStorage.getItem(supportRulesStorageKey(accountId))
        const document = loadSupportRules(accountId)
        const threadId = threadRef.current
        const lead = threadId ? copyLead(loadSupportLead(accountId, threadId)) : null
        setStored(document)
        setDraft(copyRules(document.rules))
        setStoredLead(lead)
        setDraftLead(lead ? copyLead(lead) : null)
        setStartedFromEmpty(false)
        setLoadFailure('')
        setView(hasStoredSupportRules(accountId) ? 'normal' : 'empty')
      }
      catch (error) {
        setLoadFailure(errorText(error))
        setView('error')
      }
    })
    return () => {
      cancelled = true
      window.cancelAnimationFrame(frame)
    }
  }, [accountId, reloadToken])

  // A conversation switch reloads only the lead card, because the rules are
  // account level and their unsaved draft stays on screen. Edits made for the
  // previous conversation belong to a card that is no longer shown, so they are
  // dropped and the operator is told instead of losing them silently.
  useEffect(() => {
    if (!selectedThreadId) {
      setStoredLead(null)
      setDraftLead(null)
      return
    }
    const lead = copyLead(loadSupportLead(accountId, selectedThreadId))
    const unsaved = draftLeadRef.current && storedLeadRef.current
      && !sameValue(draftLeadRef.current, storedLeadRef.current)
    setStoredLead(lead)
    setDraftLead(lead)
    if (unsaved)
      announce(t('已切换会话，未保存的线索编辑已丢弃。'))
  }, [accountId, selectedThreadId])

  useEffect(() => {
    const refresh = () => setRecordCount(getAutoRecordsSnapshot(accountId).length)
    refresh()
    return subscribeAutoRecords(accountId, refresh)
  }, [accountId])

  // ---- overlay behaviour: initial focus, trap, Escape, inert shell --------

  useEffect(() => {
    // Focus starts on the drawer; the caller returns focus to whatever opened
    // it once this component unmounts.
    //
    // Invariant (WCAG 2.4.3): the panel container never takes focus away from
    // something inside the drawer that already has it. This effect re-runs on
    // every view change, so an unguarded `focus()` would pull the operator's
    // focus off the control they are on — or off a confirmation — as soon as
    // the next frame landed. Initial focus therefore happens only while focus
    // is still outside the drawer, i.e. the first time it opens.
    const frame = window.requestAnimationFrame(() => {
      const node = drawerRef.current
      if (!node || node.contains(document.activeElement))
        return
      node.focus()
    })
    return () => window.cancelAnimationFrame(frame)
  }, [view])

  // The background must stop taking focus and pointer events while the drawer
  // is open. The drawer is portaled to `document.body`, so marking the shell
  // inert can never reach the drawer itself.
  useEffect(() => {
    const shell = document.querySelector<HTMLElement>('.app-shell')
    const previousInert = shell?.getAttribute('inert') ?? null
    const previousHidden = shell?.getAttribute('aria-hidden') ?? null
    if (shell) {
      shell.setAttribute('inert', '')
      shell.setAttribute('aria-hidden', 'true')
    }
    return () => {
      if (!shell)
        return
      if (previousInert === null)
        shell.removeAttribute('inert')
      else
        shell.setAttribute('inert', previousInert)
      if (previousHidden === null)
        shell.removeAttribute('aria-hidden')
      else
        shell.setAttribute('aria-hidden', previousHidden)
    }
  }, [])

  useEffect(() => {
    function handleKeyDown(event: KeyboardEvent): void {
      // A confirmation owns Escape and Tab while it is open.
      if (overlayOpenRef.current)
        return
      if (event.key === 'Escape') {
        event.preventDefault()
        requestCloseRef.current()
        return
      }
      if (event.key !== 'Tab')
        return
      const node = drawerRef.current
      if (!node)
        return
      const focusable = Array.from(node.querySelectorAll<HTMLElement>(FOCUSABLE))
        .filter(element => !element.closest('details:not([open])'))
      if (!focusable.length) {
        event.preventDefault()
        node.focus()
        return
      }
      const first = focusable[0]
      const last = focusable[focusable.length - 1]
      const active = document.activeElement
      if (event.shiftKey && (active === first || active === node)) {
        event.preventDefault()
        last.focus()
      }
      else if (!event.shiftKey && active === last) {
        event.preventDefault()
        first.focus()
      }
    }

    document.addEventListener('keydown', handleKeyDown)
    return () => document.removeEventListener('keydown', handleKeyDown)
  }, [])

  // ---- draft plumbing -----------------------------------------------------

  function announce(message: string): void {
    setNotice(message)
    if (noticeTimer.current !== null)
      window.clearTimeout(noticeTimer.current)
    noticeTimer.current = window.setTimeout(() => setNotice(''), 5000)
  }

  useEffect(() => () => {
    if (noticeTimer.current !== null)
      window.clearTimeout(noticeTimer.current)
  }, [])

  function patchRules(patch: Partial<SupportRules>): void {
    setDraft(previous => (previous ? { ...previous, ...patch } : previous))
  }

  function patchLead(patch: Partial<SupportLead>): void {
    setDraftLead(previous => (previous ? { ...previous, ...patch } : previous))
  }

  const rulesDirty = draft !== null && !sameValue(draft, stored.rules)
  const leadDirty = draftLead !== null && storedLead !== null && !sameValue(draftLead, storedLead)
  const dirty = view === 'normal' && (rulesDirty || leadDirty || startedFromEmpty)

  // An automatic send switch that is on with no text left would send nothing, so
  // saving waits until the operator fills it in or picks another preset.
  const blankTextRows = draft
    ? [
        draft.A3.enabled && !draft.A3.text.trim() ? 'A3' : '',
        draft.B5.enabled && !draft.B5.text.trim() ? 'B5' : '',
        draft.A5 === 'fallback' && !draft.A6.trim() ? 'A6' : '',
      ].filter(Boolean)
    : []
  const saveBlocked = blankTextRows.length > 0

  // ---- master switch ------------------------------------------------------

  function applyMaster(next: boolean): void {
    // The master switch is the one-click pause: it persists on its own and never
    // travels through the draft and save path.
    setStored(setMasterEnabled(accountId, next))
    announce(next
      ? t('自动接管已开启，只处理开启之后的新消息。')
      : t('自动接管已暂停，规则只保存、不生效。'))
  }

  // ---- risk confirmations -------------------------------------------------

  function ask(
    kind: SupportConfirmKind,
    apply: () => void,
    revert?: () => void,
    ackKey = acknowledgeKeyFor(kind),
  ): void {
    pendingAsk.current = { kind, ackKey, apply, revert }
    setConfirmKind(kind)
  }

  function cancelAsk(): void {
    const pending = pendingAsk.current
    pendingAsk.current = null
    setConfirmKind(null)
    if (pending?.revert)
      pending.revert()
  }

  function acceptAsk(result: { alsoMaster: boolean }): void {
    const pending = pendingAsk.current
    pendingAsk.current = null
    setConfirmKind(null)
    if (!pending)
      return
    // Accepting the risk is stored at once, on top of the latest document, so it
    // survives a cancelled save and a page reload.
    const latest = loadSupportRules(accountId)
    setStored(saveSupportRules(accountId, {
      ...latest,
      acknowledged: { ...latest.acknowledged, [pending.ackKey]: true },
    }))
    pending.apply()
    if (result.alsoMaster && !latest.masterEnabled)
      setStored(setMasterEnabled(accountId, true))
  }

  /** A sending switch: ask once, then turn on. Cancelling leaves it off. */
  function gateSwitch(kind: SupportConfirmKind, enable: () => void, turningOn: boolean): void {
    if (!turningOn || acknowledged(kind)) {
      enable()
      return
    }
    ask(kind, enable)
  }

  // ---- section A ----------------------------------------------------------

  function changeAutoReply(next: boolean): void {
    if (!configured)
      return
    gateSwitch('reply', () => patchRules({ A1: next }), next)
  }

  function changeWelcomeReply(next: boolean): void {
    if (!draft)
      return
    gateSwitch(
      'welcome-reply',
      () => patchRules({ A3: { ...draft.A3, enabled: next } }),
      next,
    )
  }

  /**
   * A3 / A6 / B5 store the sentence that will really be sent, never a dropdown
   * label (prototype review F8); picking the free-text entry clears it so an
   * empty sentence cannot be mistaken for the preset it replaced.
   */
  function writeTemplateText(key: 'A3' | 'B5', value: string): void {
    if (!draft)
      return
    const text = value === CUSTOM_TEXT ? '' : value
    patchRules({ [key]: { ...draft[key], text } } as Partial<SupportRules>)
  }

  function writeFallbackText(value: string): void {
    patchRules({ A6: value === CUSTOM_TEXT ? '' : value })
  }

  function addKeyword(): void {
    if (!draft)
      return
    const word = keywordDraft.trim()
    if (!word || draft.A4.includes(word)) {
      setKeywordDraft('')
      return
    }
    patchRules({ A4: [...draft.A4, word] })
    setKeywordDraft('')
  }

  function changeTimeWindow(
    code: 'A8' | 'A9',
    patch: Partial<SupportTimeWindow>,
  ): void {
    if (!draft)
      return
    patchRules({ [code]: { ...draft[code], ...patch } } as Partial<SupportRules>)
  }

  function changeHumanPausePause(value: string): void {
    if (!draft)
      return
    patchRules({
      A12: { ...draft.A12, pause: value === 'manual' ? 'manual' : Number(value) },
    })
  }

  /** Change the PRD C7 pause: a number of minutes or 'manual' until resumed. */
  function changeGroupPausePause(value: string): void {
    if (!draft)
      return
    patchRules({
      C7: { ...draft.C7, pause: value === 'manual' ? 'manual' : Number(value) },
    })
  }

  // ---- section B ----------------------------------------------------------

  /**
   * B1 is a composite action: the rule only turns on after the daemon's
   * friend-request gate is open. `openFriendAcceptGate` never throws and
   * reports `false` when the gate could not be opened, so a failure leaves
   * the draft untouched and the row explains why it stayed off.
   */
  async function armFriendAcceptGate(): Promise<void> {
    const opened = await openFriendAcceptGate(accountId)
    if (!opened) {
      setFriendGuard(t('未能开启好友验证通道，自动通过保持关闭。'))
      return
    }
    setFriendGuard('')
    patchRules({ B1: true, B2: true })
  }

  function changeFriendAuto(next: boolean): void {
    if (!draft)
      return
    if (!next) {
      patchRules({ B1: false })
      setFriendGuard('')
      return
    }
    // Accepting all sources is part of the friend risk: turning this on with the
    // scope unchecked would approve requests nobody agreed to cover.
    if (acknowledged('friend') && !draft.B2) {
      setFriendGuard(t('先确认并勾选「全部来源（来源识别待接口）」。'))
      return
    }
    setFriendGuard('')
    gateSwitch('friend', () => { void armFriendAcceptGate() }, true)
  }

  function changeSourceScope(next: boolean): void {
    if (!next) {
      patchRules({ B2: false })
      return
    }
    if (acknowledged('source-scope')) {
      patchRules({ B2: true })
      return
    }
    ask(
      'source-scope',
      () => patchRules({ B2: true }),
      () => patchRules({ B2: false }),
    )
  }

  function changeWelcomeFriend(next: boolean): void {
    if (!draft)
      return
    gateSwitch(
      'welcome-friend',
      () => patchRules({ B5: { ...draft.B5, enabled: next } }),
      next,
    )
  }

  function appendBlockExample(word: string): void {
    if (!draft)
      return
    const words = splitWords(draft.B4)
    if (words.includes(word))
      return
    patchRules({ B4: [...words, word].join('，') })
  }

  // ---- section C ----------------------------------------------------------

  function changeGroupReply(next: boolean): void {
    if (!configured)
      return
    gateSwitch('group-reply', () => patchRules({ C1: next }), next)
  }

  function changeGroupScope(value: string): void {
    const scope = value as SupportGroupScope
    if (scope === 'mentions_self' || acknowledged('mention-all')) {
      patchRules({ C3: scope })
      return
    }
    // Show the new value while asking, and pull it back if the operator cancels.
    patchRules({ C3: scope })
    ask('mention-all', () => {}, () => patchRules({ C3: 'mentions_self' }))
  }

  function changeGroupRow(groupId: string, patch: Partial<SupportRules['C2'][number]>): void {
    if (!draft)
      return
    patchRules({
      C2: draft.C2.map(group => (group.id === groupId ? { ...group, ...patch } : group)),
    })
  }

  // ---- W4 §11: the read-only group list ------------------------------------

  /**
   * The account's own WeChat id, asked once per account. It only labels a row's
   * identity (`ownerId === ownUsername` / `administratorIds`); a missing value
   * keeps the identity unread rather than guessed.
   */
  async function resolveOwnUsername(): Promise<string | null> {
    if (ownUsernameRef.current !== undefined)
      return ownUsernameRef.current
    try {
      const account = await wechatApi.getAccount(accountId)
      ownUsernameRef.current = account.ownUsername ?? null
    }
    catch {
      ownUsernameRef.current = null
    }
    return ownUsernameRef.current
  }

  /**
   * Stage two for the picker and the C2 rows: one `GET /groups/{id}` per group.
   * `missingFromList` marks rows the picker dropped from a complete, unfiltered
   * page; a profile that says nothing against membership then counts as the
   * list-level tombstone, because the page is the catalog and the group is not
   * in it. An unread or failed profile never marks anything.
   */
  async function readGroupIds(groupIds: string[], missingFromList = false): Promise<void> {
    const targets = groupIds.filter(Boolean)
    if (!targets.length)
      return
    const own = await resolveOwnUsername()
    for (const groupId of targets) {
      if (!aliveRef.current)
        return
      setGroupDetails(previous => ({ ...previous, [groupId]: { status: 'loading' } }))
      const state = await readGroupProfile(accountId, groupId, own)
      if (!aliveRef.current)
        return
      setGroupDetails(previous => ({ ...previous, [groupId]: state }))
      if (state.status !== 'ready')
        continue
      const reason = deriveUnavailable(state) ?? (missingFromList ? ('tombstone' as const) : null)
      setGroupUnavailable(previous => {
        if (reason)
          return { ...previous, [groupId]: reason }
        if (!(groupId in previous))
          return previous
        const next = { ...previous }
        delete next[groupId]
        return next
      })
    }
  }

  /** Tick a listed group into the drafted C2 list; nothing is sent anywhere. */
  function addSupportGroup(group: SupportGroupAddition): void {
    if (!draft || draft.C2.some(row => row.id === group.id))
      return
    patchRules({
      C2: [
        ...draft.C2,
        { id: group.id, name: group.name, selected: true, mode: 'follow', prompt: '', range: 'follow' },
      ],
    })
    announce(t('已加入客服群清单，保存后生效。'))
  }

  /**
   * Drop C2 rows the operator confirmed removing. The rows themselves wait for
   * the save like every other rule edit, but the group's `mention-all:{id}`
   * acknowledgement is retired immediately, exactly as the confirmation states.
   * Only that key and the C2 rows are touched; no new storage key exists.
   */
  function removeSupportGroups(groupIds: string[]): void {
    if (!draft || !groupIds.length)
      return
    const dropping = new Set(groupIds)
    patchRules({ C2: draft.C2.filter(row => !dropping.has(row.id)) })
    if (dropping.has(openPromptGroup))
      setOpenPromptGroup('')
    const latest = loadSupportRules(accountId)
    const acknowledged = { ...latest.acknowledged }
    let retired = false
    for (const groupId of dropping) {
      const key = mentionAllAckKey(groupId)
      if (key in acknowledged) {
        delete acknowledged[key]
        retired = true
      }
    }
    if (retired)
      setStored(saveSupportRules(accountId, { ...latest, acknowledged }))
    announce(t('已移除这些客服群，提示词覆盖与 @所有人 确认一并清除。'))
  }

  /** The range option list for one group, with §11.5's permission gate. */
  function groupRangeChoices(groupId: string): RangeChoice[] {
    const canMentionAll = groupDetails[groupId]?.canMentionAll
    return (Object.keys(GROUP_RANGE_TEXT) as SupportGroupRange[]).map(code => {
      const label = t(GROUP_RANGE_TEXT[code])
      if (code !== 'mentions_self_or_all' || canMentionAll !== false)
        return { value: code, label }
      // Only a read profile that says `false` can forbid the choice.
      return { value: code, label: `${label}${t('（无权限 · 不可选）')}`, disabled: true }
    })
  }

  /** What this group actually answers with, including the §11.5 downgrade. */
  function groupEffectiveNote(groupId: string, range: SupportGroupRange): string {
    const reason = groupUnavailable[groupId]
    if (reason)
      return t(groupUnavailableLabel(reason))
    const resolvesToAll = range === 'mentions_self_or_all'
      || (range === 'follow' && draft?.C3 === 'mentions_self_or_all')
    if (resolvesToAll && groupDetails[groupId]?.canMentionAll === false)
      return `${t('仅 @我')} · ${t('无 @所有人 权限 · 实际只响应 @我')}`
    return range === 'follow'
      ? `${t('跟随账号默认')} · ${t(GROUP_SCOPE_TEXT[draft?.C3 ?? 'mentions_self'])}`
      : t(GROUP_RANGE_TEXT[range])
  }

  /** The inline §11.5 explanation for one row's permission state. */
  function groupPermissionNote(groupId: string, range: SupportGroupRange): string {
    const detail = groupDetails[groupId]
    if (!detail || detail.status === 'loading')
      return t('群资料未读取：listGroups 不返回 canMentionAll，权限尚未确立。可先选择，能否 @所有人 以逐群读取的群资料为准。')
    if (detail.status === 'error')
      return t('群资料读取失败，权限保持未读取，这里不会猜测权限；能否 @所有人 以重新读取后的群资料为准。')
    if (detail.canMentionAll === false)
      return range === 'follow' && draft?.C3 === 'mentions_self_or_all'
        ? t('群资料 canMentionAll=false：这个群跟随的账号范围含 @所有人，但本群没有该权限，实际只响应 @我。')
        : t('群资料 canMentionAll=false：你在该群不是群主/管理员，@所有人 选项已禁用；需要时请让群主提升权限后重新读取群资料。')
    if (detail.canMentionAll === null)
      return t('canMentionAll=null：群资料未记录该权限（旧服务端省略字段），可选但微信侧可能拒绝，发送失败会转人工。')
    return t('群资料 canMentionAll=true：可以 @所有人。')
  }

  /**
   * 契约 C7 per-group range. Only a change that adds @everyone needs the risk gate,
   * and it shares the account-level `mention-all` kind with its own
   * `mentionAllAckKey(groupId)` acknowledgement, exactly like C3 does for the
   * account. The range never decides a send by itself here: group automatic
   * replies still run through C1 and the later matching batch.
   */
  function changeGroupRange(groupId: string, value: string): void {
    if (!draft)
      return
    const range = value as SupportGroupRange
    const group = draft.C2.find(item => item.id === groupId)
    if (!group || group.range === range)
      return
    // A read profile that forbids @everyone keeps the stored value untouched and
    // explains itself instead of silently rewriting the operator's choice.
    if (range === 'mentions_self_or_all' && groupDetails[groupId]?.canMentionAll === false) {
      announce(t('该群 canMentionAll=false，无法选择 @我或 @所有人。'))
      return
    }
    if (groupUnavailable[groupId]) {
      announce(t('这个群当前不可用，选择响应范围不会让它自动回复。'))
      return
    }
    if (range !== 'mentions_self_or_all' || acknowledged('mention-all', mentionAllAckKey(groupId))) {
      changeGroupRow(groupId, { range })
      return
    }
    // Show the new value while asking, and pull it back if the operator cancels.
    changeGroupRow(groupId, { range })
    ask(
      'mention-all',
      () => {},
      () => changeGroupRow(groupId, { range: group.range }),
      mentionAllAckKey(groupId),
    )
  }

  // ---- section D ----------------------------------------------------------

  function changeLeadAuto(next: boolean): void {
    if (!configured)
      return
    patchRules({ D8: next })
    if (next)
      announce(t('自动线索分析会增加这个账号的 AI 调用次数。'))
  }

  function changeLeadTiming(key: keyof SupportLeadTiming, next: boolean): void {
    if (!draft)
      return
    const timing: SupportLeadTiming = { ...draft.D9, [key]: next }
    if (next) {
      // 仅手动 excludes the automatic triggers, and either automatic trigger
      // rules out the manual-only mode.
      if (key === 'manual') {
        timing.first = false
        timing.every = false
      }
      else {
        timing.manual = false
      }
    }
    if (!timing.first && !timing.every && !timing.manual) {
      announce(t('至少保留一种自动分析时机。'))
      return
    }
    patchRules({ D9: timing })
  }

  function toggleLeadCategory(category: string, next: boolean): void {
    if (!draftLead)
      return
    const categories = next
      ? [...new Set([...draftLead.categories, category])]
      : draftLead.categories.filter(item => item !== category)
    patchLead({ categories })
  }

  function addCustomCategory(): void {
    if (!draftLead)
      return
    const value = categoryDraft.trim()
    if (!value)
      return
    if (draftLead.categories.includes(value)) {
      setCategoryGuard(t('该需求分类已存在。'))
      return
    }
    const custom = draftLead.categories.filter(item => !(item in LEAD_CATEGORY_TEXT))
    if (custom.length >= LEAD_CUSTOM_CATEGORY_LIMIT) {
      setCategoryGuard(t('最多添加 3 个自定义需求分类。'))
      return
    }
    setCategoryGuard('')
    patchLead({ categories: [...draftLead.categories, value] })
    setCategoryDraft('')
  }

  // ---- save / cancel / reset ----------------------------------------------

  function save(): void {
    if (!draft || saveBlocked)
      return
    // Take the newest stored document so the master switch, the acknowledgements
    // and the thread overrides written elsewhere survive, and only the rules come
    // from the draft. `everEnabled` is derived by the store, never here.
    const latest = loadSupportRules(accountId)
    setStored(saveSupportRules(accountId, { ...latest, rules: draft }))
    setStartedFromEmpty(false)
    if (selectedThreadId && draftLead && leadDirty) {
      const saved = saveSupportLead(accountId, selectedThreadId, {
        intent: draftLead.intent,
        categories: draftLead.categories,
        budget: draftLead.budget,
        summary: draftLead.summary,
        nextStep: draftLead.nextStep,
        status: draftLead.status,
      })
      setStoredLead(saved)
      setDraftLead(copyLead(saved))
    }
    setFriendGuard('')
    setCategoryGuard('')
    announce(t('已保存到本机浏览器，只作用于当前账号。'))
  }

  function requestClose(): void {
    // Unsaved edits are never dropped without asking first.
    if (dirty) {
      setDialog('cancel')
      return
    }
    closeRef.current()
  }

  requestCloseRef.current = requestClose

  function confirmReset(): void {
    setDialog(null)
    const reset = resetSupportRules(accountId)
    setStored(reset)
    setDraft(copyRules(reset.rules))
    setStartedFromEmpty(false)
    setFriendGuard('')
    setCategoryGuard('')
    setOpenPromptGroup('')
    // Lead cards are a separate document and a rules reset leaves them alone, so
    // only the unsaved edits in this drawer are discarded.
    if (storedLead)
      setDraftLead(copyLead(storedLead))
    announce(t('已恢复安全默认值，自动记录保持不变。'))
  }

  // ---- markup ---------------------------------------------------------------

  const hourChoices: Choice[] = SUPPORT_HOUR_OPTIONS.map(hour => ({ value: hour, label: hour }))

  const aiLockedNote = (
    <div className="support-rules-lock">
      <p>{t('未配置 AI 服务，这项自动发送无法开启。')}</p>
      <button type="button" className="support-rules-quiet" onClick={onOpenAiSettings}>
        {t('去 AI 设置')}
      </button>
    </div>
  )

  function welcomeChoices(presets: readonly string[]): Choice[] {
    return [
      ...presets.map(text => ({ value: text, label: t(text) })),
      { value: CUSTOM_TEXT, label: t('自定义') },
    ]
  }

  /** A3 / B5: an enable checkbox, the real sentences, and free text. */
  function renderTemplateRow(
    code: 'A3' | 'B5',
    label: string,
    hint: string,
    presets: readonly string[],
    onChange: (next: boolean) => void,
  ): ReactNode {
    if (!draft)
      return null
    const template = draft[code]
    const isPreset = presets.includes(template.text)
    const blank = blankTextRows.includes(code)
    return (
      <RuleRow
        code={code}
        item={code}
        label={label}
        hint={hint}
        error={blank ? t('话术为空，请填写内容或改用预设。') : undefined}
      >
        <div className="support-rules-compound">
          <CheckBox label={t('启用')} checked={template.enabled} onChange={onChange} />
          <ChoiceSelect
            label={label}
            value={isPreset ? template.text : CUSTOM_TEXT}
            choices={welcomeChoices(presets)}
            disabled={!template.enabled}
            onChange={value => writeTemplateText(code, value)}
          />
        </div>
        {!isPreset && (
          <textarea
            className="support-rules-textarea"
            aria-label={t('自定义话术')}
            rows={2}
            value={template.text}
            disabled={!template.enabled}
            placeholder={t('填写要自动发送的完整话术')}
            onChange={event => writeTemplateText(code, event.target.value)}
          />
        )}
      </RuleRow>
    )
  }

  /** A8 / A9: an enable checkbox plus two inclusive hour selects. */
  function renderWindowRow(
    code: 'A8' | 'A9',
    label: string,
    hint: string,
  ): ReactNode {
    if (!draft)
      return null
    const timeWindow = draft[code]
    return (
      <RuleRow code={code} item={code} label={label} hint={hint}>
        <div className="support-rules-compound">
          <CheckBox
            label={t('启用')}
            checked={timeWindow.enabled}
            onChange={next => changeTimeWindow(code, { enabled: next })}
          />
          <ChoiceSelect
            label={`${label}${t('开始时间')}`}
            value={timeWindow.start}
            choices={hourChoices}
            disabled={!timeWindow.enabled}
            onChange={value => changeTimeWindow(code, { start: value })}
          />
          <span className="support-rules-muted">{t('至')}</span>
          <ChoiceSelect
            label={`${label}${t('结束时间')}`}
            value={timeWindow.end}
            choices={hourChoices}
            disabled={!timeWindow.enabled}
            onChange={value => changeTimeWindow(code, { end: value })}
          />
        </div>
      </RuleRow>
    )
  }

  function renderLeadField(item: string, code: string, label: string, control: ReactNode, full = false): ReactNode {
    return (
      <div
        className={full ? 'support-rules-lead-field support-rules-lead-full' : 'support-rules-lead-field'}
        data-lead-item={item}
      >
        <span className="support-rules-field-label">
          <span className="support-rules-code" aria-hidden="true">{code}</span>
          {label}
        </span>
        {control}
      </div>
    )
  }

  function renderLeadEditor(lead: SupportLead | null, disabled: boolean): ReactNode {
    const customCategories = lead
      ? lead.categories.filter(category => !(category in LEAD_CATEGORY_TEXT))
      : []
    const summaryLength = lead ? Array.from(lead.summary).length : 0
    return (
      <>
        <div className="support-rules-lead">
          {renderLeadField('D1', 'D1', t('意向等级'), (
            <ChoiceSelect
              label={t('意向等级')}
              value={lead ? lead.intent : 'unknown'}
              choices={choicesFromTexts(LEAD_INTENT_TEXT, t)}
              disabled={disabled}
              onChange={value => patchLead({ intent: value as SupportLeadIntent })}
            />
          ))}

          {renderLeadField('D2', 'D2', t('需求分类'), (
            <>
              <div className="support-rules-checks">
                {Object.keys(LEAD_CATEGORY_TEXT).map(code => (
                  <CheckBox
                    key={code}
                    label={t(LEAD_CATEGORY_TEXT[code])}
                    checked={Boolean(lead?.categories.includes(code))}
                    disabled={disabled}
                    onChange={next => toggleLeadCategory(code, next)}
                  />
                ))}
                {customCategories.map(category => (
                  <CheckBox
                    key={category}
                    label={category}
                    checked
                    disabled={disabled}
                    onChange={next => toggleLeadCategory(category, next)}
                  />
                ))}
              </div>
              <div className="support-rules-add">
                <input
                  className="support-rules-input"
                  type="text"
                  aria-label={t('添加自定义需求分类')}
                  value={categoryDraft}
                  placeholder={t('自定义分类')}
                  disabled={disabled}
                  onChange={event => setCategoryDraft(event.target.value)}
                  onKeyDown={(event) => {
                    if (event.key !== 'Enter')
                      return
                    event.preventDefault()
                    addCustomCategory()
                  }}
                />
                <button
                  type="button"
                  className="support-rules-quiet"
                  aria-label={t('添加自定义需求分类')}
                  disabled={disabled}
                  onClick={addCustomCategory}
                >
                  <Icon name="plus" size={13} />
                </button>
              </div>
              {categoryGuard
                ? <p className="support-rules-error-text" role="alert">{categoryGuard}</p>
                : null}
              <p className="support-rules-muted">
                {t('预设分类以外的自定义分类最多添加 3 个。')}
              </p>
            </>
          ), true)}

          {renderLeadField('D3', 'D3', t('预算'), (
            <ChoiceSelect
              label={t('预算')}
              value={lead ? lead.budget : 'unknown'}
              choices={choicesFromTexts(LEAD_BUDGET_TEXT, t)}
              disabled={disabled}
              onChange={value => patchLead({ budget: value as SupportLeadBudget })}
            />
          ))}

          {renderLeadField('D4', 'D4', t('联系方式（脱敏）'), (
            <input
              className="support-rules-input"
              type="text"
              readOnly
              disabled={disabled}
              aria-label={t('脱敏联系方式')}
              value={lead ? lead.contact : ''}
              placeholder={t('识别不到时为空')}
            />
          ))}

          {renderLeadField('D5', 'D5', t('摘要'), (
            <>
              <textarea
                className="support-rules-textarea"
                aria-label={t('线索摘要')}
                rows={3}
                maxLength={SUPPORT_LEAD_SUMMARY_MAX_CHARS}
                value={lead ? lead.summary : ''}
                disabled={disabled}
                placeholder={t('AI 生成后仍可手动修改')}
                onChange={event => patchLead({ summary: event.target.value })}
              />
              <p className="support-rules-muted">
                <span className="support-rules-count">
                  {summaryLength}
                  {' / '}
                  {SUPPORT_LEAD_SUMMARY_MAX_CHARS}
                </span>
                {t('超出上限的部分在保存时会被截断。')}
              </p>
            </>
          ), true)}

          {renderLeadField('D6', 'D6', t('下一步建议'), (
            <ChoiceSelect
              label={t('下一步建议')}
              value={lead ? lead.nextStep : ''}
              choices={[{ value: '', label: t('未设置') }, ...choicesFromTexts(LEAD_NEXT_STEP_TEXT, t)]}
              disabled={disabled}
              onChange={value => patchLead({ nextStep: value as SupportLeadNextStep })}
            />
          ))}

          {renderLeadField('D7', 'D7', t('线索状态'), (
            <ChoiceSelect
              label={t('线索状态')}
              value={lead ? lead.status : 'new'}
              choices={choicesFromTexts(LEAD_STATUS_TEXT, t)}
              disabled={disabled}
              onChange={value => patchLead({ status: value as SupportLeadStatus })}
            />
          ))}
        </div>
        <p className="support-rules-note">
          {t('D1–D7 为当前会话的线索数据，按会话（threadId）单独保存，与账号规则文档分开。')}
        </p>
      </>
    )
  }

  function renderSections(): ReactNode {
    if (!draft)
      return null
    const leadDisabled = !selectedThreadId || !draftLead
    return (
      <>
        <RuleSection
          code="A"
          title={t('自动回复 · 单聊')}
          intro={t('只处理标记为客服、处于 AI 模式的单聊里开启之后到达的新文本消息；图片和语音一律留给人工。')}
        >
          <RuleRow
            code="A1"
            item="A1"
            label={t('自动回复')}
            hint={t('默认关闭；开启后按下面的时机与上限自动生成并发送。')}
          >
            <Toggle
              label={t('自动回复')}
              checked={draft.A1}
              disabled={!configured}
              onChange={changeAutoReply}
            />
            {!configured && aiLockedNote}
          </RuleRow>

          <RuleRow
            code="A2"
            item="A2"
            label={t('回复时机')}
            hint={t('静默模式每来一条新消息会重新计时，从第一条起最多等 60 秒；固定延迟 30 秒从第一条消息起算，后续消息并入同一次回复、不重新计时。')}
          >
            <ChoiceSelect
              label={t('回复时机')}
              value={draft.A2}
              choices={choicesFromTexts(REPLY_TIMING_TEXT, t)}
              onChange={value => patchRules({ A2: value as SupportReplyTiming })}
            />
          </RuleRow>

          {renderTemplateRow(
            'A3',
            t('首条欢迎语'),
            t('默认关闭；客户第一次联系时自动发送这条话术，发送的就是下面选中的完整句子。'),
            SUPPORT_A3_TEMPLATES,
            changeWelcomeReply,
          )}

          <RuleRow
            code="A4"
            item="A4"
            label={t('转人工关键词')}
            hint={t('客户消息命中即停止自动回复并转人工；内置关键词默认全部选中，可以删除或添加。')}
          >
            <div className="support-rules-chips">
              {draft.A4.map(word => (
                <span className="support-rules-chip" key={word}>
                  {t(word)}
                  <button
                    type="button"
                    aria-label={`${t('移除')} ${word}`}
                    onClick={() => patchRules({ A4: draft.A4.filter(item => item !== word) })}
                  >
                    <Icon name="close" size={10} />
                  </button>
                </span>
              ))}
            </div>
            {!draft.A4.length && (
              <p className="support-rules-warn">
                {t('关键词已全部删除，客户消息不会因为关键词转人工。')}
              </p>
            )}
            <div className="support-rules-add">
              <input
                className="support-rules-input"
                type="text"
                aria-label={t('添加转人工关键词')}
                value={keywordDraft}
                placeholder={t('输入关键词')}
                onChange={event => setKeywordDraft(event.target.value)}
                onKeyDown={(event) => {
                  if (event.key !== 'Enter')
                    return
                  event.preventDefault()
                  addKeyword()
                }}
              />
              <button
                type="button"
                className="support-rules-quiet"
                aria-label={t('添加转人工关键词')}
                onClick={addKeyword}
              >
                <Icon name="plus" size={13} />
              </button>
            </div>
          </RuleRow>

          <RuleRow
            code="A5"
            item="A5"
            label={t('生成失败处理')}
            hint={t('结果不确定时不会盲目重发；只有选择发送兜底话术才会发送下面这条文本。')}
          >
            <ChoiceSelect
              label={t('生成失败处理')}
              value={draft.A5}
              choices={choicesFromTexts(FAILOVER_TEXT, t)}
              onChange={value => patchRules({ A5: value as SupportFailoverAction })}
            />
          </RuleRow>

          <RuleRow
            code="A6"
            item="A6"
            label={t('兜底话术')}
            hint={t('仅在生成失败处理选择了发送兜底话术时使用，发送的是完整句子。')}
            error={blankTextRows.includes('A6') ? t('话术为空，请填写内容或改用预设。') : undefined}
          >
            <ChoiceSelect
              label={t('兜底话术')}
              value={SUPPORT_A6_TEMPLATES.includes(draft.A6) ? draft.A6 : CUSTOM_TEXT}
              choices={welcomeChoices(SUPPORT_A6_TEMPLATES)}
              onChange={writeFallbackText}
            />
            {!SUPPORT_A6_TEMPLATES.includes(draft.A6) && (
              <textarea
                className="support-rules-textarea"
                aria-label={t('自定义兜底话术')}
                rows={2}
                value={draft.A6}
                placeholder={t('填写要自动发送的完整话术')}
                onChange={event => patchRules({ A6: event.target.value })}
              />
            )}
          </RuleRow>

          <RuleRow
            code="A7"
            item="A7"
            label={t('回复长度上限')}
            hint={t('超过上限的回复不发送，转入待处理并写明原因。')}
          >
            <ChoiceSelect
              label={t('回复长度上限')}
              value={numberToChoice(draft.A7)}
              choices={limitChoices([200, 500, 1000], t, true)}
              onChange={value => patchRules({ A7: choiceToNumber(value) })}
            />
          </RuleRow>

          {renderWindowRow(
            'A8',
            t('仅工作时间自动回复'),
            t('关闭表示不限时段；时段之外的消息只排队，不自动发送。'),
          )}

          {renderWindowRow(
            'A9',
            t('免打扰时段'),
            t('该时段内不自动发送，消息只排队等人工处理。'),
          )}

          <RuleRow
            code="A10"
            item="A10"
            label={t('单会话最近 60 分钟上限')}
            hint={t('达到上限后这个会话停止自动回复并转入待处理。')}
          >
            <ChoiceSelect
              label={t('单会话最近 60 分钟上限')}
              value={numberToChoice(draft.A10)}
              choices={limitChoices([5, 10, 20], t, true)}
              onChange={value => patchRules({ A10: choiceToNumber(value) })}
            />
          </RuleRow>

          <RuleRow
            code="A11"
            item="A11"
            label={t('单客户最近 24 小时上限')}
            hint={t('同一客户在最近 24 小时内可以收到的自动回复条数。')}
          >
            <ChoiceSelect
              label={t('单客户最近 24 小时上限')}
              value={numberToChoice(draft.A11)}
              choices={limitChoices([10, 30, 50], t, true)}
              onChange={value => patchRules({ A11: choiceToNumber(value) })}
            />
          </RuleRow>

          <RuleRow
            code="A12"
            item="A12"
            label={t('人工发言后暂停')}
            hint={t('人工在这个会话发言后，自动回复暂停所选时长，避免和人工抢话。')}
          >
            <div className="support-rules-compound">
              <CheckBox
                label={t('启用')}
                checked={draft.A12.enabled}
                onChange={next => patchRules({ A12: { ...draft.A12, enabled: next } })}
              />
              <ChoiceSelect
                label={t('人工发言后暂停')}
                value={String(draft.A12.pause)}
                choices={choicesFromTexts(A12_PAUSE_TEXT, t)}
                disabled={!draft.A12.enabled}
                onChange={changeHumanPausePause}
              />
            </div>
          </RuleRow>
        </RuleSection>

        <RuleSection
          code="B"
          title={t('好友申请 · 自动通过')}
          intro={t('只处理开启之后到达的新申请；不符合条件的申请留在申请页等人工，不会自动拒绝或删除。')}
        >
          <RuleRow
            code="B1"
            item="B1"
            label={t('自动通过好友申请')}
            hint={t('默认关闭；开启需要先确认风险、接受当前来源范围，并先打开好友验证通道。')}
            error={friendGuard || undefined}
          >
            <Toggle
              label={t('自动通过好友申请')}
              checked={draft.B1}
              onChange={changeFriendAuto}
            />
          </RuleRow>

          <RuleRow
            code="B2"
            item="B2"
            label={t('允许的来源')}
            hint={t('勾选即代表接受全部来源；默认不勾选。')}
          >
            <div className="support-rules-scope">
              <CheckBox
                label={t('全部来源（来源识别待接口）')}
                checked={draft.B2}
                onChange={changeSourceScope}
              />
              <p className="support-rules-hint">
                {t('这个版本还无法识别好友申请的来源，不能按微信号、手机号、群聊、名片或二维码分别过滤；要么接受全部来源，要么暂不自动通过。')}
              </p>
            </div>
          </RuleRow>

          <RuleRow
            code="B3"
            item="B3"
            label={t('通过关键词')}
            hint={t('留空表示在允许范围内全部通过；多个关键词用逗号分隔。')}
          >
            <textarea
              className="support-rules-textarea"
              aria-label={t('通过关键词')}
              rows={2}
              value={draft.B3}
              placeholder={t('用逗号分隔')}
              onChange={event => patchRules({ B3: event.target.value })}
            />
          </RuleRow>

          <RuleRow
            code="B4"
            item="B4"
            label={t('黑名单关键词')}
            hint={t('命中即跳过该申请；下面的示例词只在你点选后才加入。')}
          >
            <textarea
              className="support-rules-textarea"
              aria-label={t('黑名单关键词')}
              rows={2}
              value={draft.B4}
              placeholder={t('用逗号分隔')}
              onChange={event => patchRules({ B4: event.target.value })}
            />
            <div className="support-rules-suggestions">
              {FRIEND_BLOCK_EXAMPLES.map(word => (
                <button type="button" key={word} onClick={() => appendBlockExample(word)}>
                  {word}
                </button>
              ))}
            </div>
          </RuleRow>

          {renderTemplateRow(
            'B5',
            t('通过后欢迎语'),
            t('默认关闭；通过申请后自动发送这条话术，发送的就是下面选中的完整句子。'),
            SUPPORT_B5_TEMPLATES,
            changeWelcomeFriend,
          )}

          <RuleRow code="B6" item="B6" label={t('最近 60 分钟上限')} hint={t('最近 60 分钟内最多自动通过的申请数。')}>
            <ChoiceSelect
              label={t('最近 60 分钟上限')}
              value={String(draft.B6)}
              choices={limitChoices([3, 5, 10, 20], t)}
              onChange={value => patchRules({ B6: Number(value) })}
            />
          </RuleRow>

          <RuleRow code="B7" item="B7" label={t('最近 24 小时上限')} hint={t('最近 24 小时内最多自动通过的申请数。')}>
            <ChoiceSelect
              label={t('最近 24 小时上限')}
              value={String(draft.B7)}
              choices={limitChoices([10, 20], t)}
              onChange={value => patchRules({ B7: Number(value) })}
            />
          </RuleRow>

          <RuleRow
            code="B8"
            item="B8"
            label={t('达到上限后')}
            hint={t('两种做法都会停止自动通过，申请仍留在申请页等人工。')}
          >
            <ChoiceSelect
              label={t('达到上限后')}
              value={draft.B8}
              choices={choicesFromTexts(FRIEND_LIMIT_TEXT, t)}
              onChange={value => patchRules({ B8: value as SupportFriendLimitAction })}
            />
          </RuleRow>

          <p className="support-rules-warn support-rules-section-warn">
            {t('自动化通过好友申请可能触发微信风控。每个申请只处理一次；欢迎语发送失败不会回滚已通过的结果。')}
          </p>
        </RuleSection>

        <RuleSection
          code="C"
          title={t('群聊 · @ 自动回复')}
          intro={t('只回复客服群里被 @ 的文本消息；群提示词沿用客服提示词的会话覆盖，不新增第三级。')}
        >
          <RuleRow
            code="C1"
            item="C1"
            label={t('群聊 @ 自动回复')}
            hint={t('默认关闭；只有加入下面客服群清单的群会触发。')}
          >
            <Toggle
              label={t('群聊 @ 自动回复')}
              checked={draft.C1}
              disabled={!configured}
              onChange={changeGroupReply}
            />
            {!configured && aiLockedNote}
          </RuleRow>

          <RuleRow
            code="C2"
            item="C2"
            label={t('客服群清单')}
            hint={t('每群可单独设置 @ 响应范围：跟随账号默认、仅 @我，或 @我或 @所有人。客服群从下面的只读清单里添加，这里不会建群、不会加人，也不会发消息。')}
          >
            <SupportGroupPicker
              accountId={accountId}
              savedRows={draft.C2.map(group => ({ id: group.id, name: group.name }))}
              details={groupDetails}
              unavailable={groupUnavailable}
              onReadProfiles={(groupIds, missingFromList) => void readGroupIds(groupIds, missingFromList)}
              onAddGroup={addSupportGroup}
              onRemoveRows={removeSupportGroups}
            />
            {draft.C2.length
              ? draft.C2.map(group => {
                  // One evaluation per row: the release entry and the reason
                  // line must never disagree about why the group is silent.
                  const groupPause = groupPauseState({ accountId, groupId: group.id })
                  return (
                    <div className="support-rules-group" key={group.id} data-group-row={group.id}>
                      <div className="support-rules-group-head">
                        <CheckBox
                          label={group.name || group.id}
                          checked={group.selected}
                          disabled={Boolean(groupUnavailable[group.id])}
                          onChange={next => changeGroupRow(group.id, { selected: next })}
                        />
                        <ChoiceSelect
                          label={`${group.name || group.id} ${t('自动回复覆盖')}`}
                          value={group.mode}
                          choices={choicesFromTexts(GROUP_MODE_TEXT, t)}
                          disabled={Boolean(groupUnavailable[group.id])}
                          onChange={value => changeGroupRow(group.id, { mode: value as SupportThreadOverride })}
                        />
                        <GroupRangeSelect
                          label={`${group.name || group.id} ${t('本群响应范围')}`}
                          value={group.range}
                          choices={groupRangeChoices(group.id)}
                          disabled={Boolean(groupUnavailable[group.id])}
                          onChange={value => changeGroupRange(group.id, value)}
                        />
                        <button
                          type="button"
                          className="support-rules-quiet"
                          data-group-read={group.id}
                          disabled={groupDetails[group.id]?.status === 'loading'}
                          onClick={() => void readGroupIds([group.id])}
                        >
                          {groupDetails[group.id]?.status === 'ready' ? t('重新读取群资料') : t('读取群资料')}
                        </button>
                      </div>
                      {/* R2d: the manual PRD C7 pause has no timer to expire, so the
                          row itself is the only way back to automatic replies. This
                          is live pause state, not a rule: clicking clears the human
                          anchor and never touches the draft or the saved document.
                          R2d3 adds the PRD A4 keyword hold, which also never expires
                          but is not gated by C7 at all. */}
                      {group.selected === true
                        && !groupUnavailable[group.id]
                        && groupPauseRevision >= 0
                        && (groupPause === 'human-hold'
                          || (groupPause === 'human-pause'
                            && stored.rules.C7.enabled === true
                            && stored.rules.C7.pause === 'manual')) && (
                        <GroupRestoreButton
                          group={group.id}
                          label={t('恢复自动回复')}
                          notice={groupPause === 'human-hold'
                            ? t('立即解除该群的转人工关键词暂停，并恢复自动回复。')
                            : t('立即解除该群的人工发言暂停，并恢复自动回复。')}
                          onClick={() => {
                            // `clearGroupHumanHold` drops the keyword hold and the
                            // human anchor together, so the hold branch must not
                            // clear the anchor a second time.
                            if (groupPause === 'human-hold')
                              clearGroupHumanHold(accountId, group.id)
                            else
                              clearHumanMessage(accountId, group.id)
                            setGroupPauseRevision(value => value + 1)
                          }}
                        />
                      )}
                      {/* R2d3: say why the row is silent even where no release is
                          offered, such as a timed C7 pause that expires on its own. */}
                      {groupPause !== 'live' && (
                        <p className="support-rules-muted" data-group-paused={group.id}>
                          {groupPause === 'human-hold'
                            ? t('已转人工 · 待手动恢复')
                            : t('已转人工 · 按时长暂停')}
                        </p>
                      )}
                      <p className="support-rules-muted">
                        {group.selected
                          ? t('已选入客服群清单，规则对这个群生效。')
                          : t('未选入客服群清单，这个群不会自动回复。')}
                      </p>
                      {/* §11.5: the permission evidence for this row, three states. */}
                      <p className="support-rules-muted" data-group-permission={group.id}>
                        {t(groupPermissionNote(group.id, group.range))}
                      </p>
                      {/* §11.3: what identifies this group once the profile is read. */}
                      <p className="support-rules-muted" data-group-tail={group.id}>
                        {`${t('ID 尾号')} ${groupIdSuffix(group.id)}`}
                        {' · '}
                        {groupOwnerSuffix(groupDetails[group.id]?.ownerId)
                          ? `${t('群主编号')} ${groupOwnerSuffix(groupDetails[group.id]?.ownerId)}`
                          : t('群主编号未知')}
                        {' · '}
                        {t(groupIdentityText(groupDetails[group.id]))}
                      </p>
                      {/* Display only: which range this group answers with once the
                          account default and the override are resolved, and the
                          §11.4 / §11.5 notes that change the effective answer. */}
                      <p className="support-rules-muted">
                        {t('这个群当前生效：')}
                        {groupEffectiveNote(group.id, group.range)}
                      </p>
                      {groupUnavailable[group.id] && (
                        <p className="support-rules-error-text" data-group-unavailable={group.id}>
                          {groupUnavailable[group.id] === 'left'
                            ? t('已退群 isInGroup=false：这个群不再自动回复，可以先重新读取群资料确认。')
                            : t('群已删除（墓碑）：这个群不再自动回复，删除该行需要二次确认。')}
                        </p>
                      )}
                      {group.range === 'mentions_self_or_all'
                        && groupDetails[group.id]?.canMentionAll === false && (
                        <p className="support-rules-error-text" data-group-downgraded={group.id}>
                          {t('历史存值保留了 @我或 @所有人，但群资料 canMentionAll=false，这里不会改写你的配置，实际只响应 @我。')}
                        </p>
                      )}
                      {groupDetails[group.id]?.status === 'error' && (
                        <p className="support-rules-error-text" role="alert">
                          {`${t('群资料读取失败')}：${groupDetails[group.id]?.error ?? ''}`}
                        </p>
                      )}
                    </div>
                  )
                })
              : (
                  <div className="support-rules-blank">
                    <p>{t('尚无客服群')}</p>
                    <p className="support-rules-muted">
                      {t('客服群清单与群聊自动回复一起管理；这里只保存已经记录的群，自动规则不会读取或改写群列表。')}
                    </p>
                  </div>
                )}
          </RuleRow>

          <RuleRow
            code="C3"
            item="C3"
            label={t('响应范围')}
            hint={t('@所有人 默认不响应，切换需要单独确认；这里是账号级设置，对所有客服群生效。')}
          >
            <ChoiceSelect
              label={t('响应范围')}
              value={draft.C3}
              choices={choicesFromTexts(GROUP_SCOPE_TEXT, t)}
              onChange={changeGroupScope}
            />
          </RuleRow>

          <RuleRow
            code="C4"
            item="C4"
            label={t('回复时 @ 提问者')}
            hint={t('默认开启；回复文本前面会 @ 回提问的群成员。')}
          >
            <Toggle
              label={t('回复时 @ 提问者')}
              checked={draft.C4}
              onChange={next => patchRules({ C4: next })}
            />
          </RuleRow>

          <RuleRow
            code="C5"
            item="C5"
            label={t('群提示词')}
            hint={t('按群覆盖提示词，沿用现有的会话覆盖，不是第三级提示词；留空时使用账号默认提示词。')}
          >
            {draft.C2.length
              ? draft.C2.map(group => (
                  <div className="support-rules-group" key={group.id} data-group-prompt={group.id}>
                    <div className="support-rules-group-head">
                      <button
                        type="button"
                        className="support-rules-quiet"
                        aria-expanded={openPromptGroup === group.id}
                        onClick={() => setOpenPromptGroup(openPromptGroup === group.id ? '' : group.id)}
                      >
                        {t('编辑提示词')}
                      </button>
                      <span className="support-rules-muted">{group.name || group.id}</span>
                    </div>
                    {openPromptGroup === group.id && (
                      <textarea
                        className="support-rules-textarea"
                        aria-label={`${group.name || group.id} ${t('群提示词')}`}
                        rows={3}
                        value={group.prompt}
                        placeholder={t('留空则使用账号默认提示词')}
                        onChange={event => changeGroupRow(group.id, { prompt: event.target.value })}
                      />
                    )}
                  </div>
                ))
              : <p className="support-rules-muted">{t('客服群清单为空，暂时没有可覆盖的群提示词。')}</p>}
          </RuleRow>

          <RuleRow
            code="C6"
            item="C6"
            label={t('同人去重')}
            hint={t('同一提问者在窗口内重复提问只回复一次。')}
          >
            <div className="support-rules-compound">
              <CheckBox
                label={t('启用')}
                checked={draft.C6.enabled}
                onChange={next => patchRules({ C6: { ...draft.C6, enabled: next } })}
              />
              <ChoiceSelect
                label={t('同人去重')}
                value={String(draft.C6.window)}
                choices={choicesFromTexts(C6_WINDOW_TEXT, t)}
                disabled={!draft.C6.enabled}
                onChange={value => patchRules({ C6: { ...draft.C6, window: Number(value) } })}
              />
            </div>
          </RuleRow>

          <RuleRow
            code="C7"
            item="C7"
            label={t('人工发言后暂停')}
            hint={t('群里有人发言后，自动回复暂停所选时长；选「直到手动恢复」则在该行点「恢复自动回复」前一直不发。')}
          >
            <div className="support-rules-compound">
              <CheckBox
                label={t('启用')}
                checked={draft.C7.enabled}
                onChange={next => patchRules({ C7: { ...draft.C7, enabled: next } })}
              />
              <ChoiceSelect
                label={t('人工发言后暂停')}
                value={String(draft.C7.pause)}
                choices={choicesFromTexts(C7_PAUSE_TEXT, t)}
                disabled={!draft.C7.enabled}
                onChange={changeGroupPausePause}
              />
            </div>
          </RuleRow>

          <RuleRow code="C8" item="C8" label={t('单群最近 60 分钟上限')} hint={t('单个群在最近 60 分钟内最多自动回复的条数。')}>
            <ChoiceSelect
              label={t('单群最近 60 分钟上限')}
              value={String(draft.C8)}
              choices={limitChoices([3, 6, 10, 20], t)}
              onChange={value => patchRules({ C8: Number(value) })}
            />
          </RuleRow>

          <RuleRow
            code="C9"
            item="C9"
            label={t('账号跨群最近 60 分钟上限')}
            hint={t('本账号在所有客服群里最近 60 分钟内最多自动回复的条数。')}
          >
            <ChoiceSelect
              label={t('账号跨群最近 60 分钟上限')}
              value={String(draft.C9)}
              choices={limitChoices([10, 20, 50], t)}
              onChange={value => patchRules({ C9: Number(value) })}
            />
          </RuleRow>

          <RuleRow
            code="C10"
            item="C10"
            label={t('免打扰 / 工作时间')}
            hint={t('与单聊共用同一套时段规则，不在这里重复设置。')}
          >
            <p className="support-rules-inherit">{t('继承 A8 / A9')}</p>
            <p className="support-rules-muted">
              {t('需要调整时段请回到「自动回复 · 单聊」分区修改 A8 与 A9。')}
            </p>
          </RuleRow>

          <p className="support-rules-warn support-rules-section-warn">
            {t('@所有人 多为群公告，自动回复容易刷屏；群里的非文本消息不自动回复。人工发言后的暂停优先于自动回复。')}
          </p>
        </RuleSection>

        <RuleSection
          code="D"
          title={t('线索分析 · 会话画像')}
          intro={t('每个客服会话一张线索卡，只看本会话最近的消息；线索不改变会话状态，也不会发送任何消息。')}
        >
          <RuleRow
            code="D1–D7"
            item="D1-D7"
            label={t('当前会话线索卡')}
            hint={t('AI 判定的结果都可以手动修改，联系方式只展示脱敏值。')}
          >
            {!selectedThreadId && <p className="support-rules-blank-hint">{t('先选择一个客服会话')}</p>}
            {selectedThreadId && (
              <p className="support-rules-muted">
                {t('当前会话：')}
                {selectedThreadName || selectedThreadId}
              </p>
            )}
            {renderLeadEditor(draftLead, leadDisabled)}
          </RuleRow>

          <RuleRow
            code="D8"
            item="D8"
            label={t('自动线索分析')}
            hint={t('默认关闭；开启后按下面的时机自动分析，会增加 AI 调用次数。')}
          >
            <Toggle
              label={t('自动线索分析')}
              checked={draft.D8}
              disabled={!configured}
              onChange={changeLeadAuto}
            />
            {!configured && aiLockedNote}
          </RuleRow>

          <RuleRow
            code="D9"
            item="D9"
            label={t('自动分析时机')}
            hint={t('单会话最近 60 分钟内最多自动分析 3 次；随时也可以在会话里手动重新分析。')}
          >
            <div className="support-rules-checks">
              <CheckBox
                label={t('首次对话后')}
                checked={draft.D9.first}
                onChange={next => changeLeadTiming('first', next)}
              />
              <CheckBox
                label={t('每 10 条客户消息')}
                checked={draft.D9.every}
                onChange={next => changeLeadTiming('every', next)}
              />
              <CheckBox
                label={t('仅手动')}
                checked={draft.D9.manual}
                onChange={next => changeLeadTiming('manual', next)}
              />
            </div>
            {draft.D9.manual && (
              <p className="support-rules-muted">{t('已选择仅手动，自动分析不会运行。')}</p>
            )}
          </RuleRow>

          <RuleRow
            code="D10"
            item="D10"
            label={t('会话线索卡')}
            hint={t('固定展示，不提供关闭开关。')}
          >
            <CheckBox label={t('固定展示在会话详情头部')} checked readOnly />
          </RuleRow>

          <p className="support-rules-note">
            {t('规则和线索都只保存在本机浏览器；清理浏览器数据会把它们一起清除。')}
          </p>
        </RuleSection>
      </>
    )
  }

  return createPortal(
    <div
      className="support-rules-backdrop"
      onMouseDown={(event) => {
        if (event.target !== event.currentTarget || overlayOpen)
          return
        requestClose()
      }}
    >
      <aside
        ref={drawerRef}
        className="support-rules-drawer"
        role="dialog"
        aria-modal="true"
        aria-labelledby="support-rules-title"
        tabIndex={-1}
      >
        <header className="support-rules-head">
          <div className="support-rules-head-text">
            <h2 id="support-rules-title">{t('自动规则')}</h2>
            <p>{t('设置只保存在本机浏览器，按账号隔离。模型与 Key 沿用统一 AI 设置。')}</p>
          </div>
          <button
            type="button"
            className="support-rules-close"
            aria-label={t('关闭')}
            onClick={requestClose}
          >
            <Icon name="close" size={15} />
          </button>
        </header>

        <div className="support-rules-master">
          <Toggle label={t('自动接管')} checked={masterOn} onChange={applyMaster} />
          <div className="support-rules-master-text">
            <p className="support-rules-master-title">
              <strong>{t('自动接管')}</strong>
              <span
                className="support-rules-badge"
                aria-live="polite"
                data-master={masterOn ? 'on' : 'off'}
              >
                {masterOn
                  ? t('已开启 · 只处理开启后的新消息')
                  : t('已暂停 · 规则只保存、不生效')}
              </span>
            </p>
            {/* The execution limit stays visible in both master states. */}
            <p className="support-rules-note">{t('关闭页面后自动回复暂停；后台标签最坏约 15 秒延迟')}</p>
          </div>
          <button type="button" className="support-rules-quiet" onClick={onOpenRecords}>
            {t('自动记录')}
            <span className="support-rules-count">
              {recordCount}
              {' / '}
              {AUTO_RECORD_LIMIT}
            </span>
          </button>
        </div>

        <div className="support-rules-tools">
          <span className="support-rules-dirty" role="status" data-dirty={dirty ? 'true' : 'false'}>
            {dirty ? t('有未保存更改') : t('已保存')}
          </span>
          <button type="button" className="support-rules-quiet" onClick={() => setDialog('reset')}>
            {t('恢复默认')}
          </button>
        </div>

        <div className="support-rules-body scrollbar-thin">
          {!configured && view === 'normal' && (
            <p className="support-rules-banner" role="status">
              {t('未配置 AI 服务：自动回复、群聊自动回复和自动线索分析暂时无法开启。')}
            </p>
          )}

          {view === 'loading' && (
            <div className="support-rules-loading">
              <span className="support-rules-skeleton" />
              <span className="support-rules-skeleton" />
              <span className="support-rules-skeleton" />
              <p>{t('正在读取本机保存的规则…')}</p>
            </div>
          )}

          {view === 'error' && (
            <div className="support-rules-state support-rules-state-error" role="alert">
              <strong>{t('规则读取失败')}</strong>
              <p>{t('无法读取本机保存的自动规则，浏览器存储可能已被禁用或用满。')}</p>
              {loadFailure && <p className="support-rules-muted">{loadFailure}</p>}
              <button
                type="button"
                className="support-rules-quiet"
                onClick={() => setReloadToken(token => token + 1)}
              >
                {t('重试')}
              </button>
            </div>
          )}

          {view === 'empty' && (
            <div className="support-rules-state">
              <Icon name="file" size={22} />
              <strong>{t('没有保存的规则')}</strong>
              <p>{t('总开关和所有自动发送都默认关闭；从安全默认值开始配置，保存前不会生效。')}</p>
              <button
                type="button"
                className="support-rules-quiet"
                onClick={() => {
                  setDraft(defaultSupportRules())
                  setStartedFromEmpty(true)
                  setView('normal')
                }}
              >
                {t('从安全默认值开始')}
              </button>
            </div>
          )}

          {view === 'normal' && renderSections()}
        </div>

        <footer className="support-rules-foot">
          <p className="support-rules-notice" role="status" aria-live="polite">{notice}</p>
          <div className="support-rules-foot-actions">
            <button type="button" className="support-rules-quiet" onClick={requestClose}>
              {t('取消')}
            </button>
            <button
              type="button"
              className="support-rules-save"
              disabled={!dirty || saveBlocked}
              onClick={save}
            >
              {t('保存')}
            </button>
          </div>
        </footer>

        <SupportRulesConfirm
          kind={confirmKind}
          rules={draft ?? defaultSupportRules()}
          onCancel={cancelAsk}
          onConfirm={acceptAsk}
        />

        <SupportConfirmDialog
          open={dialog === 'cancel'}
          title={t('放弃未保存的更改？')}
          description={t('抽屉里的规则改动还没有保存，放弃后这些改动会丢弃，已保存的规则不受影响。')}
          confirmLabel={t('放弃更改')}
          cancelLabel={t('继续编辑')}
          onCancel={() => setDialog(null)}
          onConfirm={() => {
            setDialog(null)
            // Discard the draft: the stored document is left exactly as it was.
            closeRef.current()
          }}
        />

        <SupportConfirmDialog
          open={dialog === 'reset'}
          title={t('恢复默认规则？')}
          description={t('本账号的自动规则将恢复为安全默认值：总开关关闭，自动发送类开关关闭，免打扰保持开启。已经存在的自动记录不会被删除，此操作无法撤销。')}
          confirmLabel={t('恢复默认')}
          danger
          onCancel={() => setDialog(null)}
          onConfirm={confirmReset}
        />
      </aside>
    </div>,
    document.body,
  )
}
