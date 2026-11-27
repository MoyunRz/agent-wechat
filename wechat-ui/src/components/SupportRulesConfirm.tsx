// W1 risk confirmations for the automatic-takeover rules (PRD 6.1, 6.3, 6.4 and
// 6.7). The rules drawer owns the draft values; this modal only spells out what
// turning one automatic action on means, shows the limits that come with it and
// waits for the acknowledgement. It writes nothing: the caller applies the
// result. There are no demo or simulation actions here, unlike the prototype
// (architect review §5.3).

import { useEffect, useRef, useState } from 'react'
import { createPortal } from 'react-dom'
import type { RefObject } from 'react'
import { useT } from '../i18n/useT'
import type { SupportHumanPause, SupportRules } from '../support-rules'
import '../styles/components/support-records.css'

/** Which confirmation the drawer asked for; `null` renders nothing. */
export type SupportConfirmKind
  = | 'reply'
    | 'group-reply'
    | 'friend'
    | 'welcome-reply'
    | 'welcome-friend'
    | 'source-scope'
    | 'mention-all'

export type SupportRulesConfirmProps = {
  /** `null` closes the modal without unmounting the caller. */
  kind: SupportConfirmKind | null
  /** Draft rules, so the shown limits match what is about to be saved. */
  rules: SupportRules
  onCancel: () => void
  onConfirm: (result: { alsoMaster: boolean }) => void
}

type Translate = ReturnType<typeof useT>

const FOCUSABLE = [
  'button:not([disabled])',
  '[href]',
  'input:not([disabled])',
  'select:not([disabled])',
  'textarea:not([disabled])',
  '[tabindex]:not([tabindex="-1"])',
].join(', ')

/** Acknowledgement shared by the send-rule confirmations (PRD 6.1). */
const GENERIC_ACK = '我了解自动发送风险与频率上限，并同意启用此规则。'

/**
 * Everything behind an overlay: the app shell, plus any dialog already open
 * (the rules drawer may live in its own portal). Nodes that another owner
 * already hid are left alone so closing this overlay cannot reveal them early.
 */
function backgroundNodes(dialog: HTMLElement | null): HTMLElement[] {
  const nodes: HTMLElement[] = []
  if (!dialog)
    return nodes
  const consider = (candidate: Element | null): void => {
    if (!(candidate instanceof HTMLElement))
      return
    if (candidate === dialog || candidate.contains(dialog) || dialog.contains(candidate))
      return
    if (candidate.hasAttribute('inert') || candidate.getAttribute('aria-hidden') === 'true')
      return
    if (!nodes.includes(candidate))
      nodes.push(candidate)
  }
  consider(document.querySelector('.app-shell'))
  for (const other of Array.from(document.querySelectorAll('[role="dialog"]')))
    consider(other)
  return nodes
}

/**
 * Overlay machinery shared by the two W1 modals (architect review §5.4): focus
 * starts on the dialog, Tab wraps inside it, Escape closes it, the background
 * gets `inert` + `aria-hidden` and focus returns to the trigger on close.
 *
 * The key listener runs in the capture phase so a modal on top of a drawer
 * closes alone; a background drawer listening on `document` never sees the key.
 */
export function useSupportModal<T extends HTMLElement>(open: boolean, close: () => void): RefObject<T | null> {
  const dialogRef = useRef<T | null>(null)
  // A re-render of the caller must not re-run the effect or reset focus.
  const closeRef = useRef(close)
  closeRef.current = close

  useEffect(() => {
    if (!open)
      return undefined
    const node = dialogRef.current
    const trigger = document.activeElement instanceof HTMLElement ? document.activeElement : null
    const hidden = backgroundNodes(node).map(target => ({
      node: target,
      inert: target.getAttribute('inert'),
      ariaHidden: target.getAttribute('aria-hidden'),
    }))
    for (const target of hidden) {
      target.node.setAttribute('inert', '')
      target.node.setAttribute('aria-hidden', 'true')
    }
    const frame = window.requestAnimationFrame(() => node?.focus())

    function isTopmost(): boolean {
      if (!node)
        return false
      const dialogs = Array.from(document.querySelectorAll('[role="dialog"]'))
      return dialogs.length === 0 || dialogs[dialogs.length - 1] === node
    }

    function handleKeyDown(event: KeyboardEvent): void {
      if (!isTopmost())
        return
      if (event.key === 'Escape') {
        event.preventDefault()
        event.stopPropagation()
        closeRef.current()
        return
      }
      if (event.key !== 'Tab' || !node)
        return
      const focusable = Array.from(node.querySelectorAll<HTMLElement>(FOCUSABLE))
      if (!focusable.length) {
        event.preventDefault()
        event.stopPropagation()
        node.focus()
        return
      }
      const first = focusable[0]
      const last = focusable[focusable.length - 1]
      const active = document.activeElement
      if (event.shiftKey && (active === first || active === node)) {
        event.preventDefault()
        event.stopPropagation()
        last.focus()
      }
      else if (!event.shiftKey && active === last) {
        event.preventDefault()
        event.stopPropagation()
        first.focus()
      }
    }

    document.addEventListener('keydown', handleKeyDown, true)
    return () => {
      window.cancelAnimationFrame(frame)
      document.removeEventListener('keydown', handleKeyDown, true)
      // Restore the background and the trigger on close as well as on unmount,
      // so `inert` never outlives the overlay.
      for (const target of hidden) {
        if (target.inert === null)
          target.node.removeAttribute('inert')
        else
          target.node.setAttribute('inert', target.inert)
        if (target.ariaHidden === null)
          target.node.removeAttribute('aria-hidden')
        else
          target.node.setAttribute('aria-hidden', target.ariaHidden)
      }
      if (trigger?.isConnected)
        trigger.focus()
    }
  }, [open])

  return dialogRef
}

/** `null` is a real rule value: it reads as unlimited instead of as zero. */
function formatLimit(value: number | null, t: Translate): string {
  return value === null ? t('不限') : String(value)
}

/** A12 wording: 'manual' pauses until a human resumes, otherwise minutes. */
function formatPause(value: SupportHumanPause, t: Translate): string {
  if (value.pause === 'manual')
    return t('直到手动恢复')
  return t('{n} 分钟', { n: value.pause })
}

type SupportConfirmCopy = {
  title: string
  /** Rendered inside `<strong>` as the first line when set (B1 risk). */
  risk: string
  paragraphs: string[]
  limits: string[]
  acks: string[]
  /** The also-master option belongs to the automatic-send rules only. */
  showMaster: boolean
}

/** Copy for one confirmation, with the draft rule limits interpolated. */
function buildSupportConfirmCopy(
  kind: SupportConfirmKind,
  rules: SupportRules,
  t: Translate,
): SupportConfirmCopy {
  const groupLimits = [
    t('单群最近 60 分钟上限：{n}', { n: formatLimit(rules.C8, t) }),
    t('账号跨群最近 60 分钟上限：{n}', { n: formatLimit(rules.C9, t) }),
  ]
  if (kind === 'reply') {
    return {
      title: t('开启单聊自动回复'),
      risk: '',
      paragraphs: [t('客户的新文本消息可能被自动发送回复；内容不一定适合每种情况。命中关键词、免打扰或上限会转人工。')],
      limits: [
        t('单会话最近 60 分钟上限：{n}', { n: formatLimit(rules.A10, t) }),
        t('单客户最近 24 小时上限：{n}', { n: formatLimit(rules.A11, t) }),
        t('人工发言后暂停：{pause}', { pause: formatPause(rules.A12, t) }),
      ],
      acks: [t(GENERIC_ACK)],
      showMaster: true,
    }
  }
  if (kind === 'group-reply') {
    return {
      title: t('开启群聊 @ 自动回复'),
      risk: '',
      paragraphs: [t('自动回复会出现在群聊中。默认仅响应 @我；打开 @所有人需额外确认。')],
      limits: [
        ...groupLimits,
        t('仅选定客服群的文本 @ 消息触发；人工发言后暂停。'),
      ],
      acks: [t(GENERIC_ACK)],
      showMaster: true,
    }
  }
  if (kind === 'friend') {
    return {
      title: t('自动通过好友申请 · 风险确认'),
      risk: t('自动化通过好友申请可能触发微信风控。'),
      paragraphs: [
        t('当前版本不能按来源过滤；允许范围只能是「全部来源」。'),
        t('仅处理开启后到达的申请，不自动拒绝或删除。'),
      ],
      limits: [
        t('最近 60 分钟上限：{n}', { n: formatLimit(rules.B6, t) }),
        t('最近 24 小时上限：{n}', { n: formatLimit(rules.B7, t) }),
      ],
      acks: [
        t('我了解自动通过可能触发微信风控。'),
        t('我了解目前无法按来源过滤，并明确允许全部来源。'),
      ],
      showMaster: true,
    }
  }
  if (kind === 'welcome-reply' || kind === 'welcome-friend') {
    return {
      title: t('开启自动欢迎语'),
      risk: '',
      paragraphs: [t('欢迎语会按模板自动发送，请核对称呼与内容。')],
      limits: [
        t('随所属自动规则的频率上限执行。'),
        t('失败或结果不确定时转人工，不会盲目重发。'),
      ],
      acks: [t(GENERIC_ACK)],
      showMaster: true,
    }
  }
  if (kind === 'source-scope') {
    return {
      title: t('确认好友申请来源范围'),
      risk: '',
      paragraphs: [
        t('当前版本未暴露来源识别字段，暂时无法按来源过滤申请。'),
        t('勾选后，自动通过规则会覆盖全部来源。此范围项默认为未选中。'),
      ],
      limits: [],
      acks: [t('我知悉无法按来源筛选，并同意将全部来源纳入规则范围。')],
      showMaster: false,
    }
  }
  return {
    title: t('开启 @所有人 响应？'),
    risk: '',
    paragraphs: [t('@所有人 通常是群公告或广播内容，自动回复容易刷屏。')],
    limits: groupLimits,
    acks: [t('我了解群聊刷屏风险，仍要响应 @所有人。')],
    showMaster: false,
  }
}

export default function SupportRulesConfirm({
  kind,
  rules,
  onCancel,
  onConfirm,
}: SupportRulesConfirmProps) {
  const t = useT()
  const dialogRef = useSupportModal<HTMLElement>(kind !== null, onCancel)
  // A different kind is a different risk, so an answer never carries over from
  // one rule to the next. The reset happens during render: no intermediate
  // frame can show a new confirmation that already looks acknowledged.
  const [draft, setDraft] = useState<{
    kind: SupportConfirmKind | null
    acked: boolean[]
    // PRD 6.1: turning a sub-rule on opens the master switch unless the user
    // clears the option, so it starts checked.
    alsoMaster: boolean
  }>({ kind: null, acked: [], alsoMaster: true })
  if (draft.kind !== kind)
    setDraft({ kind, acked: [], alsoMaster: true })
  const { acked, alsoMaster } = draft

  if (!kind)
    return null

  const copy = buildSupportConfirmCopy(kind, rules, t)
  const allAcknowledged = copy.acks.every((_, index) => acked[index] === true)

  function handleConfirm(): void {
    // Click fallback in parallel with `disabled`: an unacknowledged
    // confirmation never reaches the caller (review §2.3).
    if (!allAcknowledged)
      return
    onConfirm({ alsoMaster: copy.showMaster && alsoMaster })
  }

  return createPortal(
    <div
      className="support-rules-confirm-backdrop"
      onMouseDown={(event) => {
        if (event.target === event.currentTarget)
          onCancel()
      }}
    >
      <section
        ref={dialogRef}
        className="support-rules-confirm"
        role="dialog"
        aria-modal="true"
        aria-labelledby="support-rules-confirm-title"
        aria-describedby="support-rules-confirm-description"
        tabIndex={-1}
      >
        <h3 id="support-rules-confirm-title" className="support-rules-confirm-title">
          {copy.title}
        </h3>

        <div className="support-rules-confirm-body" id="support-rules-confirm-description">
          {copy.risk ? (
            <p className="support-rules-confirm-risk"><strong>{copy.risk}</strong></p>
          ) : null}
          {copy.paragraphs.map(paragraph => <p key={paragraph}>{paragraph}</p>)}
          {copy.limits.length ? (
            <ul className="support-rules-confirm-limits">
              {copy.limits.map(limit => <li key={limit}>{limit}</li>)}
            </ul>
          ) : null}
        </div>

        {copy.showMaster ? (
          <div className="support-rules-confirm-master">
            <label className="support-rules-confirm-check">
              <input
                type="checkbox"
                checked={alsoMaster}
                onChange={event => setDraft(previous => ({ ...previous, alsoMaster: event.target.checked }))}
              />
              <span>{t('同时开启总开关「自动接管」')}</span>
            </label>
            <small>{t('不勾选则规则只保存、暂不生效，可稍后在抽屉顶部开启。')}</small>
          </div>
        ) : null}

        <div className="support-rules-confirm-acks">
          {copy.acks.map((ack, index) => (
            <label key={ack} className="support-rules-confirm-check">
              <input
                type="checkbox"
                checked={acked[index] === true}
                onChange={event => setDraft((previous) => {
                  const next = [...previous.acked]
                  next[index] = event.target.checked
                  return { ...previous, acked: next }
                })}
              />
              <span>{ack}</span>
            </label>
          ))}
        </div>

        <footer className="support-rules-confirm-actions">
          <button type="button" className="support-rules-confirm-cancel" onClick={onCancel}>
            {t('取消')}
          </button>
          <button
            type="button"
            className="support-rules-confirm-ok"
            disabled={!allAcknowledged}
            onClick={handleConfirm}
          >
            {t('确认')}
          </button>
        </footer>
      </section>
    </div>,
    document.body,
  )
}
