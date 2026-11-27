// W1 automatic-action records viewer (PRD 6.7, technical contract §3 ruling 1).
// The panel is read-only over the local record store for one account: it shows
// the newest 200 records, translates the stored canonical codes and clears the
// log behind a confirmation. It never sends, never replays and offers no demo
// action — a record can only come from the store (architect review §5.3).

import { useCallback, useMemo, useState, useSyncExternalStore } from 'react'
import { createPortal } from 'react-dom'
import {
  AUTO_RECORD_LIMIT,
  clearAutoRecords,
  getAutoRecordsSnapshot,
  subscribeAutoRecords,
  type AutoRecord,
} from '../support-records'
import { useT } from '../i18n/useT'
import Icon from './Icon'
import SupportConfirmDialog from './SupportConfirmDialog'
import { useSupportModal } from './SupportRulesConfirm'
import '../styles/components/support-records.css'

type Translate = ReturnType<typeof useT>

/** Placeholder for a value the record does not carry. */
const DASH = '—'

/** Display copy for the stored canonical codes; an unknown code shows as-is. */
const TYPE_LABELS: Record<string, string> = {
  auto_reply: '自动回复',
  friend_request: '好友申请',
  group_reply: '群聊回复',
  lead_analysis: '线索分析',
}

const RESULT_LABELS: Record<string, string> = {
  success: '成功',
  skipped: '跳过',
  failed: '失败',
  paused: '暂停跳过',
}

const ACTION_LABELS: Record<string, string> = {
  pause_skip: '暂停跳过',
  auto_send: '自动发送',
}

const REASON_LABELS: Record<string, string> = {
  master_paused: '总开关暂停',
  ai_not_configured: 'AI 未配置',
  not_text: '非文本消息需人工',
  no_customer_message: '无可处理的客户消息',
  already_answered: '客户消息已有回复',
  human_pause: '人工暂停期内',
  human_keyword: '命中转人工关键词',
  quiet_hours: '安静时段，等待人工处理',
  outside_work_hours: '非工作时段',
  over_frequency: '达到发送频次上限',
  send_pacing: '发送间隔限制',
  context_changed: '会话内容已变化',
  empty: 'AI 回复为空',
  too_long: 'AI 回复超过字数限制',
  has_link: 'AI 回复包含链接',
  has_contact: 'AI 回复包含联系方式',
  generation_failed: 'AI 生成失败',
  send_failed: '发送失败',
  needs_review: '发送结果待确认',
  duplicate_intent: '重复发送意图',
  sent: '已发送',
}

const RESULT_TONES: Record<string, AutoRecordTone> = {
  paused: 'paused',
  success: 'success',
  failed: 'failed',
  skipped: 'skipped',
}

export type AutoRecordTone = 'paused' | 'success' | 'failed' | 'skipped' | 'other'

/** One record as displayed: translated codes plus the badge tone. */
export type AutoRecordView = {
  time: string
  type: string
  object: string
  action: string
  result: string
  reason: string
  tone: AutoRecordTone
}

const TIME_FORMAT = new Intl.DateTimeFormat(undefined, {
  hour: '2-digit',
  minute: '2-digit',
  second: '2-digit',
  hour12: false,
})

/** Local HH:MM:SS from the stored numeric stamp; 0 or a bad stamp reads as '—'. */
function formatRecordTime(at: number): string {
  if (typeof at !== 'number' || !Number.isFinite(at) || at <= 0)
    return DASH
  const date = new Date(at)
  if (Number.isNaN(date.getTime()))
    return DASH
  try {
    return TIME_FORMAT.format(date)
  }
  catch {
    // A runtime without the requested units still shows the log.
    return DASH
  }
}

/** A known code becomes its label; anything else keeps the stored value. */
function labelFor(labels: Record<string, string>, code: string, t: Translate): string {
  const label = labels[code]
  if (label)
    return t(label)
  return code || DASH
}

export function describeAutoRecord(record: AutoRecord, t: Translate): AutoRecordView {
  return {
    time: formatRecordTime(record.at),
    type: labelFor(TYPE_LABELS, record.type, t),
    object: record.objectName || record.objectId || DASH,
    action: labelFor(ACTION_LABELS, record.action, t),
    result: labelFor(RESULT_LABELS, record.result, t),
    reason: record.reason ? labelFor(REASON_LABELS, record.reason, t) : DASH,
    tone: RESULT_TONES[record.result] ?? 'other',
  }
}

export type SupportRecordsPanelProps = {
  accountId: string
  onClose: () => void
}

export default function SupportRecordsPanel({ accountId, onClose }: SupportRecordsPanelProps) {
  const t = useT()
  const dialogRef = useSupportModal<HTMLElement>(true, onClose)
  const [clearOpen, setClearOpen] = useState(false)
  const [announcement, setAnnouncement] = useState('')

  // Account isolation (PRD scenario 13): both the subscription and the read
  // follow the prop, so switching the account re-reads that account's log.
  const subscribe = useCallback(
    (onChange: () => void) => subscribeAutoRecords(accountId, onChange),
    [accountId],
  )
  const readSnapshot = useCallback(() => getAutoRecordsSnapshot(accountId), [accountId])
  const stored = useSyncExternalStore(subscribe, readSnapshot, readSnapshot)
  // The store already keeps records newest first; the sort is a guard for a
  // document written by another tab or an older build.
  const rows = useMemo(() => [...stored].sort((a, b) => b.at - a.at), [stored])
  const hasRecords = rows.length > 0

  function requestClear(): void {
    if (!hasRecords)
      return
    setAnnouncement('')
    setClearOpen(true)
  }

  function cancelClear(): void {
    setClearOpen(false)
    // The nested dialog took focus; give it back to the log.
    dialogRef.current?.focus()
  }

  function confirmClear(): void {
    clearAutoRecords(accountId)
    setClearOpen(false)
    setAnnouncement(t('自动记录已清空。'))
    dialogRef.current?.focus()
  }

  return createPortal(
    <div
      className="support-records-backdrop"
      onMouseDown={(event) => {
        if (event.target === event.currentTarget)
          onClose()
      }}
    >
      <section
        ref={dialogRef}
        className="support-records"
        role="dialog"
        aria-modal="true"
        aria-labelledby="support-records-title"
        aria-describedby="support-records-subtitle"
        tabIndex={-1}
      >
        <header className="support-records-head">
          <div className="support-records-heading">
            <h2 id="support-records-title">{t('自动记录')}</h2>
            <p id="support-records-subtitle">
              {t('最近 {limit} 条 · 时间、类型、对象、动作、结果与原因', { limit: AUTO_RECORD_LIMIT })}
            </p>
          </div>
          <button
            type="button"
            className="support-records-close"
            title={t('关闭')}
            aria-label={t('关闭')}
            onClick={onClose}
          >
            <Icon name="close" size={15} />
          </button>
        </header>

        <div className="support-records-body scrollbar-thin">
          <div className="support-records-table-wrap">
            <table className="support-records-table">
              <thead>
                <tr>
                  <th scope="col">{t('时间')}</th>
                  <th scope="col">{t('类型')}</th>
                  <th scope="col">{t('对象')}</th>
                  <th scope="col">{t('动作')}</th>
                  <th scope="col">{t('结果')}</th>
                  <th scope="col">{t('原因')}</th>
                </tr>
              </thead>
              <tbody>
                {rows.map((record, index) => {
                  const view = describeAutoRecord(record, t)
                  return (
                    <tr key={record.id || `row-${index}`}>
                      <td className="support-records-time">{view.time}</td>
                      <td>{view.type}</td>
                      <td className="support-records-object">{view.object}</td>
                      <td>{view.action}</td>
                      <td>
                        <span className={`support-records-badge ${view.tone}`}>{view.result}</span>
                      </td>
                      <td className="support-records-reason">{view.reason}</td>
                    </tr>
                  )
                })}
              </tbody>
            </table>
          </div>

          {hasRecords ? null : (
            <div className="support-records-empty" role="status" aria-live="polite">
              <Icon name="file" size={22} />
              <strong>{t('还没有自动记录')}</strong>
              <p>
                {t('默认全部关闭时不生成自动记录。开启任一自动规则并保存后，成功、跳过和异常都会留在这里。')}
              </p>
            </div>
          )}

          <p className="support-records-help">
            {t('暂停跳过记录只在总开关关闭、且该账号曾开启并保存过任一自动子开关时写入。清空需二次确认。')}
          </p>
          <span className="support-records-status" role="status">{announcement}</span>
        </div>

        <footer className="support-records-foot">
          <span className="support-records-count" aria-live="polite">
            {t('当前显示 {count} 条 · 自动保留最近 {limit} 条', { count: rows.length, limit: AUTO_RECORD_LIMIT })}
          </span>
          <button
            type="button"
            className="support-records-clear danger"
            disabled={!hasRecords}
            onClick={requestClear}
          >
            {t('清空记录')}
          </button>
        </footer>
      </section>

      <SupportConfirmDialog
        open={clearOpen}
        title={t('清空自动记录？')}
        description={t('将删除当前账号本机保存的最近自动记录，无法恢复。规则配置与会话线索卡不受影响。')}
        confirmLabel={t('清空记录')}
        danger
        onCancel={cancelClear}
        onConfirm={confirmClear}
      />
    </div>,
    document.body,
  )
}
