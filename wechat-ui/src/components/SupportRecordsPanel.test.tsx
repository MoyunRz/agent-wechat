// W1 automatic-records panel: stored codes, newest-first display, the clear
// confirmation, account isolation and the overlay behaviour (PRD 6.7,
// technical contract §3 ruling 1, architect review §2.4 and §5.4).

import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { setLocale } from '../i18n'
import { holdAnimationFrames, type AnimationFrames } from '../test/animation-frames'
import {
  appendActionRecord,
  autoRecordsStorageKey,
  type AutoRecord,
} from '../support-records'
import SupportRecordsPanel, { describeAutoRecord } from './SupportRecordsPanel'

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

const ACCOUNT = 'account-a'
const OTHER = 'account-b'
const MORNING = Date.UTC(2026, 10, 27, 9, 8, 7)
const LATER = Date.UTC(2026, 10, 27, 11, 30, 45)

let root: Root | null = null
let container: HTMLDivElement
let shell: HTMLDivElement
let trigger: HTMLButtonElement
let closes = 0
let frames: AnimationFrames

function panel(): HTMLElement | null {
  return document.querySelector<HTMLElement>('.support-records')
}

function panelText(): string {
  return panel()?.textContent ?? ''
}

function rows(): HTMLTableRowElement[] {
  return Array.from(document.querySelectorAll<HTMLTableRowElement>('.support-records-table tbody tr'))
}

function rowCells(index: number): string[] {
  const cells = rows()[index]?.querySelectorAll('td')
  return Array.from(cells ?? []).map(cell => cell.textContent ?? '')
}

function buttonByText(text: string): HTMLButtonElement | undefined {
  return Array.from(document.querySelectorAll<HTMLButtonElement>('button'))
    .find(button => (button.textContent ?? '').includes(text))
}

function clearButton(): HTMLButtonElement {
  const button = buttonByText('清空记录')
  if (!button)
    throw new Error('clear button did not render')
  return button
}

function record(patch: Partial<AutoRecord> & { id: string }): AutoRecord {
  return {
    at: MORNING,
    type: 'auto_reply',
    objectId: 'thread-1',
    objectName: '客户甲',
    action: 'auto_send',
    result: 'success',
    reason: '',
    ...patch,
  }
}

/** Write a record document straight to the account's storage key. */
function seed(accountId: string, entries: AutoRecord[]): void {
  window.localStorage.setItem(
    autoRecordsStorageKey(accountId),
    JSON.stringify({ version: 1, records: entries }),
  )
}

function render(accountId = ACCOUNT): void {
  act(() => {
    root?.render(<SupportRecordsPanel accountId={accountId} onClose={() => { closes += 1 }} />)
  })
}

async function mount(accountId?: string): Promise<void> {
  render(accountId)
  // The render is synchronous inside act; the only deferred work is the
  // overlay's one-frame initial focus, which drain() runs at a chosen moment.
  await act(async () => {
    frames.drain()
  })
  expect(panel()).not.toBeNull()
  expect(frames.pending()).toBe(0)
}

function click(element: HTMLElement): void {
  act(() => {
    element.click()
  })
}

beforeEach(() => {
  window.localStorage.clear()
  setLocale('zh')
  closes = 0
  // The overlay defers its initial focus by one animation frame (`useSupportModal`),
  // so the test — not the wall clock — decides when that frame lands (architect C5).
  frames = holdAnimationFrames()
  // `createRoot` clears its container on the first render, so the background
  // nodes live next to it on `document.body`.
  container = document.createElement('div')
  document.body.appendChild(container)
  shell = document.createElement('div')
  shell.className = 'app-shell'
  trigger = document.createElement('button')
  trigger.type = 'button'
  shell.appendChild(trigger)
  document.body.appendChild(shell)
  root = createRoot(container)
})

afterEach(() => {
  act(() => root?.unmount())
  root = null
  container.remove()
  shell.remove()
  frames.restore()
  vi.restoreAllMocks()
})

describe('SupportRecordsPanel', () => {
  it('shows the empty state with no records and no demo action', async () => {
    await mount()
    expect(panelText()).toContain('还没有自动记录')
    expect(panelText()).toContain('默认全部关闭时不生成自动记录。')
    expect(panelText()).toContain('开启任一自动规则并保存后')
    expect(rows()).toHaveLength(0)
    expect(clearButton().disabled).toBe(true)
    expect(panelText()).toContain('当前显示 0 条 · 自动保留最近 200 条')
    expect(panel()?.querySelector('[aria-live="polite"]')).not.toBeNull()
    // Nothing here can fabricate a record the way the prototype's buttons did.
    const labels = Array.from(panel()?.querySelectorAll('button') ?? [])
      .map(button => button.textContent ?? '')
    expect(labels.join('|')).not.toContain('模拟')
    expect(labels.join('|')).not.toContain('演示')
  })

  it('titles the log with the stored ring cap', async () => {
    await mount()
    expect(panel()?.querySelector('h2')?.textContent).toBe('自动记录')
    expect(panelText()).toContain('最近 200 条 · 时间、类型、对象、动作、结果与原因')
  })

  it('lists records newest first with translated codes and the pause badge', async () => {
    seed(ACCOUNT, [
      record({ id: 'r-new', at: LATER, type: 'friend_request', action: 'pause_skip', result: 'paused', reason: 'master_paused', objectName: '申请人乙' }),
      record({ id: 'r-old', at: MORNING, type: 'auto_reply', action: 'auto_send', result: 'success' }),
      record({ id: 'r-mid', at: MORNING + 1000, type: 'group_reply', action: 'stop_and_handoff', result: 'failed', reason: 'ai_timeout', objectName: '产品咨询群' }),
    ])
    await mount()
    expect(rows()).toHaveLength(3)
    expect(rowCells(0)[1]).toBe('好友申请')
    expect(rowCells(0)[2]).toBe('申请人乙')
    expect(rowCells(0)[3]).toBe('暂停跳过')
    expect(rowCells(0)[4]).toBe('暂停跳过')
    expect(rowCells(0)[5]).toBe('总开关暂停')
    const badge = rows()[0].querySelector('.support-records-badge')
    expect(badge?.className).toContain('paused')
    expect(rowCells(1)[1]).toBe('群聊回复')
    // An unknown action and reason must show up, not turn into a blank cell.
    expect(rowCells(1)[3]).toBe('stop_and_handoff')
    expect(rowCells(1)[5]).toBe('ai_timeout')
    expect(rows()[1].querySelector('.support-records-badge')?.className).toContain('failed')
    expect(rowCells(2)[1]).toBe('自动回复')
    expect(rowCells(2)[3]).toBe('自动发送')
    expect(rowCells(2)[4]).toBe('成功')
    // No reason recorded reads as a dash.
    expect(rowCells(2)[5]).toBe('—')
    expect(panelText()).toContain('当前显示 3 条 · 自动保留最近 200 条')
  })

  it('formats the stored timestamp as local time to the second', async () => {
    seed(ACCOUNT, [
      record({ id: 'r-time', at: MORNING }),
      record({ id: 'r-zero', at: 0 }),
    ])
    await mount()
    const expected = new Intl.DateTimeFormat(undefined, {
      hour: '2-digit',
      minute: '2-digit',
      second: '2-digit',
      hour12: false,
    }).format(new Date(MORNING))
    expect(rowCells(0)[0]).toBe(expected)
    expect(rowCells(1)[0]).toBe('—')
  })

  it('renders an unknown type or result code instead of dropping the row', () => {
    const unknown = record({
      id: 'r-unknown',
      type: 'future_type' as AutoRecord['type'],
      result: 'needs_review' as AutoRecord['result'],
    })
    const view = describeAutoRecord(unknown, source => source)
    expect(view.type).toBe('future_type')
    expect(view.result).toBe('needs_review')
    expect(view.tone).toBe('other')
    expect(view.object).toBe('客户甲')
    const empty = record({ id: 'r-empty', objectName: '', objectId: null, action: '', reason: '' })
    const emptyView = describeAutoRecord(empty, source => source)
    expect(emptyView.object).toBe('—')
    expect(emptyView.action).toBe('—')
    expect(emptyView.reason).toBe('—')
  })

  it('clears only behind the confirmation, then empties and announces', async () => {
    seed(ACCOUNT, [record({ id: 'r-1' }), record({ id: 'r-2', at: LATER })])
    await mount()
    expect(rows()).toHaveLength(2)
    expect(clearButton().disabled).toBe(false)
    click(clearButton())
    const confirm = document.querySelector<HTMLElement>('.support-dialog')
    expect(confirm?.textContent).toContain('清空自动记录？')
    expect(confirm?.textContent).toContain('将删除当前账号本机保存的最近自动记录，无法恢复。规则配置与会话线索卡不受影响。')
    // Cancelling keeps the log.
    click(buttonByText('取消') as HTMLButtonElement)
    expect(window.localStorage.getItem(autoRecordsStorageKey(ACCOUNT))).toContain('r-1')
    expect(rows()).toHaveLength(2)
    click(clearButton())
    const dialog = document.querySelector('.support-dialog')
    const ok = Array.from(document.querySelectorAll<HTMLButtonElement>('.support-dialog-actions button'))
      .find(button => (button.textContent ?? '').includes('清空记录'))
    if (!ok || !dialog)
      throw new Error('clear confirmation did not render')
    click(ok)
    expect(window.localStorage.getItem(autoRecordsStorageKey(ACCOUNT))).toBeNull()
    expect(rows()).toHaveLength(0)
    expect(panelText()).toContain('还没有自动记录')
    expect(panel()?.querySelector('.support-records-status')?.textContent).toBe('自动记录已清空。')
    expect(document.activeElement).toBe(panel())
  })

  it('reads only the given account and re-reads when the account changes', async () => {
    seed(ACCOUNT, [record({ id: 'r-a' })])
    seed(OTHER, [])
    await mount(OTHER)
    expect(rows()).toHaveLength(0)
    expect(panelText()).toContain('当前显示 0 条')
    await mount(ACCOUNT)
    expect(rows()).toHaveLength(1)
    expect(panelText()).toContain('当前显示 1 条')
    await mount(OTHER)
    expect(rows()).toHaveLength(0)
  })

  it('updates the announced count when a record arrives while open', async () => {
    await mount()
    expect(panelText()).toContain('当前显示 0 条')
    await act(async () => {
      appendActionRecord({
        accountId: ACCOUNT,
        masterEnabled: true,
        record: {
          type: 'lead_analysis',
          objectId: 'thread-1',
          objectName: '客户甲',
          action: 'auto_analyze',
          result: 'success',
          reason: '',
        },
      })
    })
    expect(rows()).toHaveLength(1)
    expect(rowCells(0)[1]).toBe('线索分析')
    expect(panelText()).toContain('当前显示 1 条 · 自动保留最近 200 条')
    const count = panel()?.querySelector('.support-records-count')
    expect(count?.getAttribute('aria-live')).toBe('polite')
    // The other account's log is untouched.
    expect(window.localStorage.getItem(autoRecordsStorageKey('account-c'))).toBeNull()
  })

  it('closes on Escape and on a backdrop click, returning focus to the trigger', async () => {
    trigger.focus()
    await mount()
    expect(panel()?.contains(document.activeElement)).toBe(true)
    act(() => {
      panel()?.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }))
    })
    expect(closes).toBe(1)
    const backdrop = panel()?.parentElement
    if (!backdrop)
      throw new Error('backdrop did not render')
    act(() => {
      backdrop.dispatchEvent(new MouseEvent('mousedown', { bubbles: true }))
    })
    expect(closes).toBe(2)
  })

  it('marks the app shell inert while open and clears it on close', async () => {
    seed(ACCOUNT, [record({ id: 'r-1' })])
    trigger.focus()
    await mount()
    expect(shell.getAttribute('inert')).toBe('')
    expect(shell.getAttribute('aria-hidden')).toBe('true')
    // Tab stays inside the log instead of reaching the inert background.
    const focusable = Array.from(panel()?.querySelectorAll<HTMLElement>(
      'button:not([disabled]), input:not([disabled])',
    ) ?? [])
    expect(focusable.length).toBeGreaterThan(0)
    focusable[focusable.length - 1].focus()
    act(() => {
      panel()?.dispatchEvent(new KeyboardEvent('keydown', { key: 'Tab', bubbles: true, cancelable: true }))
    })
    expect(document.activeElement).toBe(focusable[0])
    act(() => root?.unmount())
    root = createRoot(container)
    expect(shell.hasAttribute('inert')).toBe(false)
    expect(shell.hasAttribute('aria-hidden')).toBe(false)
    expect(document.activeElement).toBe(trigger)
  })
})
