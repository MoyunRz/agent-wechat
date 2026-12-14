import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { readdirSync, readFileSync } from 'node:fs'
import { dirname, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { wechatApi } from '../api'
import type { AccountSummary, GroupDetail } from '../types'
import {
  SUPPORT_A3_TEMPLATES,
  defaultSupportRulesDocument,
  loadSupportRules,
  mentionAllAckKey,
  saveSupportRules,
  supportRulesStorageKey,
} from '../support-rules'
import type { SupportGroupRule } from '../support-rules'
import { lastHumanAt, recordHumanMessage } from '../support-human-at'
import { loadSupportLead } from '../support-leads'
import { appendActionRecord, loadAutoRecords } from '../support-records'
import {
  clearGroupHumanHold,
  decideGroupArrival,
  groupHumanHoldKeyword,
  groupPauseState,
  isGroupHumanHoldActive,
} from '../support-group-auto'
import type { GroupArrivalInput } from '../support-group-auto'
import { holdAnimationFrames, type AnimationFrames } from '../test/animation-frames'
import SupportRulesDrawer from './SupportRulesDrawer'

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

vi.mock('./SupportRulesConfirm', async () => {
  const React = await import('react')
  type Props = {
    kind: string | null
    onCancel: () => void
    onConfirm: (result: { alsoMaster: boolean }) => void
  }
  return {
    default: ({ kind, onCancel, onConfirm }: Props) => {
      if (!kind)
        return null
      return React.createElement(
        'div',
        { role: 'dialog', 'data-rules-confirm': kind },
        React.createElement('p', null, kind),
        React.createElement('button', { type: 'button', onClick: onCancel }, 'Cancel risk'),
        React.createElement('button', {
          type: 'button',
          onClick: () => onConfirm({
            alsoMaster: ['reply', 'group-reply', 'friend', 'welcome-reply', 'welcome-friend'].includes(kind),
          }),
        }, 'Accept risk'),
      )
    },
  }
})

const ACCOUNT = 'rules-drawer-test'
const THREAD = 'thread-one'
const OWN = 'wxid_self01'

/** The account summary the group picker reads for its login disclosure. */
function accountSummary(authenticated: boolean): AccountSummary {
  return {
    id: ACCOUNT,
    alias: null,
    authenticated,
    connection: authenticated ? 'connected' : 'disconnected',
    ownUsername: authenticated ? OWN : null,
  }
}

/** A `GroupDetail`, the only place `canMentionAll` and `isInGroup` come from. */
function groupDetail(patch: Partial<GroupDetail> = {}): GroupDetail {
  return {
    id: '111115832@chatroom',
    roomId: '111115832@chatroom',
    displayName: '售后服务群',
    ownerId: 'wxid_owner01',
    administratorIds: [],
    canMentionAll: true,
    isInGroup: true,
    ...patch,
  }
}

function buttonByText(text: string, scope: ParentNode = document.body): HTMLButtonElement | undefined {
  return Array.from(scope.querySelectorAll('button'))
    .find(button => (button.textContent ?? '').includes(text)) as HTMLButtonElement | undefined
}

function row(item: string): HTMLElement {
  const element = document.querySelector<HTMLElement>(`[data-item="${item}"]`)
  if (!element)
    throw new Error(`Missing rule row ${item}`)
  return element
}

function labeledInput(label: string, scope: ParentNode = document): HTMLInputElement | undefined {
  return Array.from(scope.querySelectorAll('input'))
    .find(input => input.getAttribute('aria-label') === label)
}

function labeledSelect(label: string, scope: ParentNode = document): HTMLSelectElement | undefined {
  return Array.from(scope.querySelectorAll('select'))
    .find(select => select.getAttribute('aria-label') === label)
}

function setSelect(select: HTMLSelectElement, value: string): void {
  const setter = Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, 'value')?.set
  setter?.call(select, value)
  select.dispatchEvent(new Event('change', { bubbles: true }))
}

function setTextarea(textarea: HTMLTextAreaElement, value: string): void {
  const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')?.set
  setter?.call(textarea, value)
  textarea.dispatchEvent(new Event('input', { bubbles: true }))
}

function getDialog(title: string): HTMLElement {
  const dialog = Array.from(document.querySelectorAll<HTMLElement>('[role="dialog"]'))
    .find(element => (element.textContent ?? '').includes(title))
  if (!dialog)
    throw new Error(`Missing dialog containing: ${title}`)
  return dialog
}

function drawerNode(): HTMLElement {
  const drawer = document.querySelector<HTMLElement>('.support-rules-drawer')
  if (!drawer)
    throw new Error('Missing drawer panel')
  return drawer
}

/** One C2 row for the seeded documents below. */
function groupRow(id: string, name: string, range: SupportGroupRule['range'] = 'follow'): SupportGroupRule {
  return { id, name, selected: true, mode: 'follow', prompt: '', range }
}

/** The shape the raw-JSON helpers need, without the whole document type. */
type SupportRulesDocumentShape = {
  acknowledged: Record<string, boolean | undefined>
  rules: { C2: { id: string, range?: string }[], C3?: string }
}

/** The stored document as raw JSON, so key absence is checked in localStorage. */
function rawRulesDocument(accountId: string): SupportRulesDocumentShape {
  return JSON.parse(window.localStorage.getItem(supportRulesStorageKey(accountId)) ?? '{}') as SupportRulesDocumentShape
}

/** Writes a document verbatim, without the store's acknowledgement invalidation. */
function storeRawRules(document: object): void {
  window.localStorage.setItem(supportRulesStorageKey(ACCOUNT), JSON.stringify(document))
}

/** Seeds C2 rows and returns the stored document they were merged into. */
function seedGroups(rows: SupportGroupRule[]): ReturnType<typeof loadSupportRules> {
  const current = loadSupportRules(ACCOUNT)
  return saveSupportRules(ACCOUNT, { ...current, rules: { ...current.rules, C2: rows } })
}

function groupRangeSelect(name: string): HTMLSelectElement | undefined {
  return labeledSelect(`${name} 本群响应范围`, row('C2'))
}

/** The PRD C7 pause selector, scoped to its own rule row (A12 shares the label). */
function groupPauseSelect(): HTMLSelectElement | undefined {
  return labeledSelect('人工发言后暂停', row('C7'))
}

function groupNode(groupId: string): HTMLElement | undefined {
  return document.querySelector<HTMLElement>(`[data-group-row="${groupId}"]`) ?? undefined
}

function headButton(): HTMLElement {
  const button = drawerNode().querySelector<HTMLElement>('.support-rules-close')
  if (!button)
    throw new Error('Missing drawer close button')
  return button
}

/** Rounds the drawer is given to come to rest before the test is told it hung. */
const SETTLE_ROUNDS = 8

describe('SupportRulesDrawer', () => {
  let root: Root | null = null
  let container: HTMLDivElement
  let shell: HTMLDivElement
  let frames: AnimationFrames
  let onClose: () => void
  let onOpenRecords: () => void
  let onOpenAiSettings: () => void

  beforeEach(() => {
    window.localStorage.clear()
    saveSupportRules(ACCOUNT, defaultSupportRulesDocument())
    shell = document.createElement('div')
    shell.className = 'app-shell'
    container = document.createElement('div')
    shell.appendChild(container)
    document.body.appendChild(shell)
    // The drawer defers its local read and its initial focus by one frame, so
    // the frames are held for the whole file: a test runs them when it wants
    // the work done, and can look at the screen while they are still queued.
    frames = holdAnimationFrames()
    onClose = vi.fn()
    onOpenRecords = vi.fn()
    onOpenAiSettings = vi.fn()
    // B1 is a composite action that opens the daemon gate before setting the
    // rule; the existing B1 cases exercise the success path.
    vi.spyOn(wechatApi, 'setContactRequestGate').mockResolvedValue(undefined)
  })

  afterEach(() => {
    if (root)
      act(() => root?.unmount())
    root = null
    shell.remove()
    frames.restore()
    vi.restoreAllMocks()
  })

  /**
   * Runs the queued frames, then lets React commit what they queued, until
   * neither has anything left. A frame can queue an effect that queues another
   * frame, so one pass is not enough — and none of this waits on the clock.
   */
  async function settleFrames(): Promise<void> {
    for (let round = 0; round < SETTLE_ROUNDS; round++) {
      await act(async () => {
        frames.drain()
      })
      if (frames.pending() === 0)
        return
    }
    throw new Error(`drawer never settled: ${frames.pending()} frames still queued`)
  }

  async function mount(options: {
    configured?: boolean
    threadId?: string | null
    threadName?: string | null
    /** Leave the queued frames alone, so the test can inspect or run them. */
    settle?: boolean
  } = {}): Promise<void> {
    root = createRoot(container)
    await act(async () => {
      root?.render(
        <SupportRulesDrawer
          accountId={ACCOUNT}
          configured={options.configured ?? true}
          selectedThreadId={options.threadId ?? null}
          selectedThreadName={options.threadName ?? null}
          onClose={onClose}
          onOpenRecords={onOpenRecords}
          onOpenAiSettings={onOpenAiSettings}
        />,
      )
    })
    if (options.settle !== false)
      await settleFrames()
  }

  it('renders the four sections and exactly 34 rule rows', async () => {
    await mount()
    expect(document.querySelectorAll('[data-item]')).toHaveLength(34)
    expect(document.querySelectorAll('[data-section]')).toHaveLength(4)
    expect(Array.from(document.querySelectorAll('[data-section]')).map(section => section.getAttribute('data-section')))
      .toEqual(['A', 'B', 'C', 'D'])
  })

  it('starts with safe defaults and keeps the page-delay note visible', async () => {
    await mount()
    expect(labeledInput('自动接管')?.checked).toBe(false)
    expect(labeledInput('自动回复', row('A1'))?.checked).toBe(false)
    expect(labeledInput('自动通过好友申请', row('B1'))?.checked).toBe(false)
    expect(labeledInput('群聊 @ 自动回复', row('C1'))?.checked).toBe(false)
    expect(labeledInput('自动线索分析', row('D8'))?.checked).toBe(false)
    expect(document.body.textContent).toContain('关闭页面后自动回复暂停；后台标签最坏约 15 秒延迟')
    expect(document.querySelector('[data-master="off"]')).toBeTruthy()
  })

  it('offers all 24 hour marks for both A8 and A9', async () => {
    await mount()
    expect(row('A8').querySelectorAll('option')).toHaveLength(48)
    expect(row('A9').querySelectorAll('option')).toHaveLength(48)
    expect(Array.from(row('A8').querySelectorAll('option')).slice(0, 24).map(option => option.value))
      .toEqual(Array.from({ length: 24 }, (_, hour) => `${String(hour).padStart(2, '0')}:00`))
  })

  it('persists the master switch immediately without making the draft dirty', async () => {
    await mount()
    await act(async () => labeledInput('自动接管')?.click())
    expect(loadSupportRules(ACCOUNT).masterEnabled).toBe(true)
    expect(buttonByText('保存')?.disabled).toBe(true)
    expect(document.querySelector('[data-dirty="false"]')).toBeTruthy()
    await act(async () => labeledInput('自动接管')?.click())
    expect(loadSupportRules(ACCOUNT).masterEnabled).toBe(false)
  })

  it('shows the safe-empty state and opens defaults only after the operator asks', async () => {
    window.localStorage.removeItem(supportRulesStorageKey(ACCOUNT))
    await mount()
    expect(document.body.textContent).toContain('没有保存的规则')
    expect(buttonByText('从安全默认值开始')).toBeTruthy()
    await act(async () => buttonByText('从安全默认值开始')?.click())
    expect(document.querySelectorAll('[data-item]')).toHaveLength(34)
    expect(buttonByText('保存')?.disabled).toBe(false)
  })

  it('shows a retryable error if localStorage cannot be read', async () => {
    vi.spyOn(Storage.prototype, 'getItem').mockImplementation(() => {
      throw new Error('storage blocked')
    })
    await mount()
    expect(document.body.textContent).toContain('规则读取失败')
    expect(document.body.textContent).toContain('storage blocked')
    expect(buttonByText('重试')).toBeTruthy()
  })

  it('shows a loading skeleton before the deferred local read completes', async () => {
    await mount({ settle: false })
    expect(frames.pending()).toBeGreaterThan(0)
    expect(document.querySelector('.support-rules-skeleton')).toBeTruthy()
    await act(async () => {
      frames.flushOnce()
    })
    expect(document.querySelector('.support-rules-skeleton')).toBeNull()
    expect(document.querySelectorAll('[data-item]')).toHaveLength(34)
  })

  it('keeps save disabled until a rule changes, then persists A2 and A10', async () => {
    await mount()
    const save = buttonByText('保存')
    expect(save?.disabled).toBe(true)
    const timing = labeledSelect('回复时机', row('A2'))
    const hourly = labeledSelect('单会话最近 60 分钟上限', row('A10'))
    expect(timing).toBeTruthy()
    expect(hourly).toBeTruthy()
    await act(async () => {
      if (timing)
        setSelect(timing, 'immediate')
      if (hourly)
        setSelect(hourly, '20')
    })
    expect(buttonByText('保存')?.disabled).toBe(false)
    expect(document.querySelector('[data-dirty="true"]')).toBeTruthy()
    await act(async () => buttonByText('保存')?.click())
    expect(loadSupportRules(ACCOUNT).rules.A2).toBe('immediate')
    expect(loadSupportRules(ACCOUNT).rules.A10).toBe(20)
    expect(document.querySelector('[data-dirty="false"]')).toBeTruthy()
  })

  it('discards a dirty draft only after cancellation is confirmed', async () => {
    await mount()
    const timing = labeledSelect('回复时机', row('A2'))
    await act(async () => {
      if (timing)
        setSelect(timing, 'fixed30')
    })
    await act(async () => buttonByText('取消')?.click())
    expect(getDialog('放弃未保存的更改？')).toBeTruthy()
    await act(async () => buttonByText('放弃更改', getDialog('放弃未保存的更改？'))?.click())
    expect(onClose).toHaveBeenCalledOnce()
    expect(loadSupportRules(ACCOUNT).rules.A2).toBe('silent8')
  })

  it('requires confirmation before reset and restores defaults without clearing records', async () => {
    const before = loadSupportRules(ACCOUNT)
    saveSupportRules(ACCOUNT, { ...before, rules: { ...before.rules, A2: 'immediate' } })
    appendActionRecord({
      accountId: ACCOUNT,
      masterEnabled: true,
      record: {
        type: 'auto_reply',
        objectId: THREAD,
        objectName: '会话一',
        action: 'auto_send',
        result: 'success',
        reason: '',
      },
    })
    await mount()
    await act(async () => buttonByText('恢复默认')?.click())
    expect(getDialog('恢复默认规则？')).toBeTruthy()
    await act(async () => buttonByText('恢复默认', getDialog('恢复默认规则？'))?.click())
    expect(loadSupportRules(ACCOUNT).rules.A2).toBe('silent8')
    expect(loadSupportRules(ACCOUNT).masterEnabled).toBe(false)
    expect(loadAutoRecords(ACCOUNT)).toHaveLength(1)
    expect(document.body.textContent).toContain('自动记录保持不变')
  })

  it('stores complete A3 sentences and A3/B5 custom text, never a template label', async () => {
    await mount()
    await act(async () => labeledInput('启用', row('A3'))?.click())
    await act(async () => buttonByText('Accept risk')?.click())

    const a3 = labeledSelect('首条欢迎语', row('A3'))
    expect(a3?.disabled).toBe(false)
    await act(async () => {
      if (a3)
        setSelect(a3, SUPPORT_A3_TEMPLATES[1])
    })
    expect(labeledSelect('首条欢迎语', row('A3'))?.value).toBe(SUPPORT_A3_TEMPLATES[1])
    await act(async () => {
      const select = labeledSelect('首条欢迎语', row('A3'))
      if (select)
        setSelect(select, '__custom__')
    })
    await act(async () => {
      const textarea = row('A3').querySelector<HTMLTextAreaElement>('[aria-label="自定义话术"]')
      if (textarea)
        setTextarea(textarea, 'A3 自定义欢迎语')
    })

    await act(async () => labeledInput('启用', row('B5'))?.click())
    await act(async () => buttonByText('Accept risk')?.click())
    await act(async () => {
      const select = labeledSelect('通过后欢迎语', row('B5'))
      if (select)
        setSelect(select, '__custom__')
    })
    await act(async () => {
      const textarea = row('B5').querySelector<HTMLTextAreaElement>('[aria-label="自定义话术"]')
      if (textarea)
        setTextarea(textarea, 'B5 自定义欢迎语')
    })

    await act(async () => buttonByText('保存')?.click())
    expect(loadSupportRules(ACCOUNT).rules.A3.text).toBe('A3 自定义欢迎语')
    expect(loadSupportRules(ACCOUNT).rules.B5.text).toBe('B5 自定义欢迎语')
    expect(document.body.textContent).not.toContain('模板 1')
  })

  it('cancels A1 confirmation without enabling it and accepts also-master when confirmed', async () => {
    await mount()
    const toggle = labeledInput('自动回复', row('A1'))
    await act(async () => toggle?.click())
    expect(document.querySelector('[data-rules-confirm="reply"]')).toBeTruthy()
    await act(async () => buttonByText('Cancel risk')?.click())
    expect(labeledInput('自动回复', row('A1'))?.checked).toBe(false)

    await act(async () => labeledInput('自动回复', row('A1'))?.click())
    await act(async () => buttonByText('Accept risk')?.click())
    expect(labeledInput('自动回复', row('A1'))?.checked).toBe(true)
    expect(labeledInput('自动接管')?.checked).toBe(true)
  })

  it('locks AI-dependent switches without configuration but leaves friend rules available', async () => {
    await mount({ configured: false })
    expect(labeledInput('自动回复', row('A1'))?.disabled).toBe(true)
    expect(labeledInput('群聊 @ 自动回复', row('C1'))?.disabled).toBe(true)
    expect(labeledInput('自动线索分析', row('D8'))?.disabled).toBe(true)
    expect(labeledInput('自动通过好友申请', row('B1'))?.disabled).toBe(false)
    const go = buttonByText('去 AI 设置')
    await act(async () => go?.click())
    expect(onOpenAiSettings).toHaveBeenCalledOnce()
  })

  it('turns on the all-sources scope when friend approval is confirmed', async () => {
    await mount()
    await act(async () => labeledInput('自动通过好友申请', row('B1'))?.click())
    expect(document.querySelector('[data-rules-confirm="friend"]')).toBeTruthy()
    await act(async () => buttonByText('Accept risk')?.click())
    expect(labeledInput('自动通过好友申请', row('B1'))?.checked).toBe(true)
    expect(labeledInput('全部来源（来源识别待接口）', row('B2'))?.checked).toBe(true)
  })

  it('blocks friend approval until all sources are acknowledged and selected', async () => {
    const current = loadSupportRules(ACCOUNT)
    saveSupportRules(ACCOUNT, {
      ...current,
      acknowledged: { ...current.acknowledged, friend: true },
      rules: { ...current.rules, B2: false },
    })
    await mount()
    await act(async () => labeledInput('自动通过好友申请', row('B1'))?.click())
    expect(row('B1').textContent).toContain('先确认并勾选「全部来源（来源识别待接口）」。')
    expect(labeledInput('自动通过好友申请', row('B1'))?.checked).toBe(false)

    await act(async () => labeledInput('全部来源（来源识别待接口）', row('B2'))?.click())
    await act(async () => buttonByText('Accept risk')?.click())
    expect(labeledInput('全部来源（来源识别待接口）', row('B2'))?.checked).toBe(true)
    await act(async () => labeledInput('自动通过好友申请', row('B1'))?.click())
    expect(labeledInput('自动通过好友申请', row('B1'))?.checked).toBe(true)
  })

  it('opens the friend-request gate before turning on B1', async () => {
    const current = loadSupportRules(ACCOUNT)
    saveSupportRules(ACCOUNT, {
      ...current,
      acknowledged: { ...current.acknowledged, friend: true },
      rules: { ...current.rules, B2: true },
    })
    const gate = vi.spyOn(wechatApi, 'setContactRequestGate').mockResolvedValue(undefined)
    await mount()

    await act(async () => labeledInput('自动通过好友申请', row('B1'))?.click())
    await act(async () => {})

    expect(gate).toHaveBeenCalledOnce()
    expect(gate).toHaveBeenCalledWith(ACCOUNT, true)
    expect(labeledInput('自动通过好友申请', row('B1'))?.checked).toBe(true)
    expect(labeledInput('全部来源（来源识别待接口）', row('B2'))?.checked).toBe(true)
  })

  it('keeps B1 off and the stored document byte-identical when the gate fails', async () => {
    const current = loadSupportRules(ACCOUNT)
    saveSupportRules(ACCOUNT, {
      ...current,
      acknowledged: { ...current.acknowledged, friend: true },
      rules: { ...current.rules, B2: true },
    })
    vi.spyOn(wechatApi, 'setContactRequestGate').mockRejectedValue(new Error('403'))
    await mount()
    const before = window.localStorage.getItem(supportRulesStorageKey(ACCOUNT))

    await act(async () => labeledInput('自动通过好友申请', row('B1'))?.click())
    await act(async () => {})

    expect(labeledInput('自动通过好友申请', row('B1'))?.checked).toBe(false)
    expect(row('B1').textContent).toContain('未能开启好友验证通道')
    expect(window.localStorage.getItem(supportRulesStorageKey(ACCOUNT))).toBe(before)
  })

  it('turns B1 off without calling the friend-request gate', async () => {
    const current = loadSupportRules(ACCOUNT)
    saveSupportRules(ACCOUNT, {
      ...current,
      acknowledged: { ...current.acknowledged, friend: true },
      rules: { ...current.rules, B1: true, B2: true },
    })
    const gate = vi.spyOn(wechatApi, 'setContactRequestGate')
    await mount()
    expect(labeledInput('自动通过好友申请', row('B1'))?.checked).toBe(true)

    await act(async () => labeledInput('自动通过好友申请', row('B1'))?.click())

    expect(gate).not.toHaveBeenCalled()
    expect(labeledInput('自动通过好友申请', row('B1'))?.checked).toBe(false)
  })

  it('opens the gate before the rules document is written on save', async () => {
    const current = loadSupportRules(ACCOUNT)
    saveSupportRules(ACCOUNT, {
      ...current,
      acknowledged: { ...current.acknowledged, friend: true },
      rules: { ...current.rules, B2: true },
    })
    const gate = vi.spyOn(wechatApi, 'setContactRequestGate').mockResolvedValue(undefined)
    const setItem = vi.spyOn(Storage.prototype, 'setItem')
    await mount()

    await act(async () => labeledInput('自动通过好友申请', row('B1'))?.click())
    await act(async () => {})
    await act(async () => buttonByText('保存')?.click())

    const key = supportRulesStorageKey(ACCOUNT)
    const ruleWriteOrders = setItem.mock.calls
      .map((call, index) => ({ key: call[0], order: setItem.mock.invocationCallOrder[index] }))
      .filter(entry => entry.key === key)
      .map(entry => entry.order)
    expect(ruleWriteOrders).toHaveLength(1)
    expect(gate.mock.invocationCallOrder[0]).toBeLessThan(ruleWriteOrders[0])
    expect(loadSupportRules(ACCOUNT).rules.B1).toBe(true)
  })

  it('reverts C3 to only-mention-me when its broader scope is cancelled', async () => {
    await mount()
    const scope = labeledSelect('响应范围', row('C3'))
    expect(scope?.value).toBe('mentions_self')
    await act(async () => {
      if (scope)
        setSelect(scope, 'mentions_self_or_all')
    })
    expect(document.querySelector('[data-rules-confirm="mention-all"]')).toBeTruthy()
    await act(async () => buttonByText('Cancel risk')?.click())
    expect(labeledSelect('响应范围', row('C3'))?.value).toBe('mentions_self')
  })

  it('renders a per-group range selector and the effective scope note', async () => {
    seedGroups([groupRow('group-a', '产品咨询群', 'mentions_self')])
    await mount()

    const range = groupRangeSelect('产品咨询群')
    expect(range).toBeTruthy()
    expect(Array.from(range?.querySelectorAll('option') ?? []).map(option => option.value))
      .toEqual(['follow', 'mentions_self', 'mentions_self_or_all'])
    expect(range?.value).toBe('mentions_self')
    // A follow range shows the account's C3 value instead of its own.
    expect(groupNode('group-a')?.textContent).toContain('这个群当前生效：仅 @我')

    await act(async () => {
      if (range)
        setSelect(range, 'follow')
    })
    expect(groupNode('group-a')?.textContent).toContain('这个群当前生效：跟随账号默认 · 仅 @我')
  })

  it('falls back to the account default when a stored row has no range', async () => {
    const stored = seedGroups([groupRow('group-a', '产品咨询群')])
    // Rewrite the same document the way an older build left it: no `range`.
    const legacy = JSON.parse(JSON.stringify(stored))
    delete legacy.rules.C2[0].range
    storeRawRules(legacy)
    await mount()

    expect(groupRangeSelect('产品咨询群')?.value).toBe('follow')
  })

  it('reverts a group range when the @everyone risk is cancelled', async () => {
    seedGroups([groupRow('group-a', '产品咨询群')])
    await mount()

    const range = groupRangeSelect('产品咨询群')
    expect(range?.value).toBe('follow')
    await act(async () => {
      if (range)
        setSelect(range, 'mentions_self_or_all')
    })
    expect(document.querySelector('[data-rules-confirm="mention-all"]')).toBeTruthy()
    await act(async () => buttonByText('Cancel risk')?.click())

    expect(groupRangeSelect('产品咨询群')?.value).toBe('follow')
    expect(rawRulesDocument(ACCOUNT).acknowledged[mentionAllAckKey('group-a')]).toBeUndefined()
    expect(rawRulesDocument(ACCOUNT).rules.C2[0].range).toBe('follow')
  })

  it('stores a group @everyone acknowledgement on accept without saving rules', async () => {
    seedGroups([groupRow('group-a', '产品咨询群')])
    await mount()

    const range = groupRangeSelect('产品咨询群')
    await act(async () => {
      if (range)
        setSelect(range, 'mentions_self_or_all')
    })
    await act(async () => buttonByText('Accept risk')?.click())

    // The risk is evidence and persists at once; the rule itself still waits
    // for the save action.
    expect(loadSupportRules(ACCOUNT).acknowledged[mentionAllAckKey('group-a')]).toBe(true)
    expect(loadSupportRules(ACCOUNT).rules.C2[0].range).toBe('follow')
    expect(document.querySelector('[data-dirty="true"]')).toBeTruthy()
  })

  it('changes an already acknowledged group range without asking again', async () => {
    const stored = seedGroups([groupRow('group-a', '产品咨询群')])
    storeRawRules({
      ...stored,
      acknowledged: { ...stored.acknowledged, [mentionAllAckKey('group-a')]: true },
    })
    await mount()

    const range = groupRangeSelect('产品咨询群')
    await act(async () => {
      if (range)
        setSelect(range, 'mentions_self_or_all')
    })
    expect(document.querySelector('[data-rules-confirm="mention-all"]')).toBeNull()
    expect(groupRangeSelect('产品咨询群')?.value).toBe('mentions_self_or_all')
  })

  it('keeps a group range and its acknowledgement after one save and a remount', async () => {
    seedGroups([groupRow('group-a', '产品咨询群')])
    await mount()

    const range = groupRangeSelect('产品咨询群')
    await act(async () => {
      if (range)
        setSelect(range, 'mentions_self_or_all')
    })
    await act(async () => buttonByText('Accept risk')?.click())
    await act(async () => buttonByText('保存')?.click())

    // W2-D3: the save that carries the new range must not erase the
    // acknowledgement the operator gave a moment earlier.
    const saved = loadSupportRules(ACCOUNT)
    expect(saved.rules.C2[0].range).toBe('mentions_self_or_all')
    expect(saved.acknowledged[mentionAllAckKey('group-a')]).toBe(true)

    await act(async () => root?.unmount())
    root = null
    await mount()
    expect(groupRangeSelect('产品咨询群')?.value).toBe('mentions_self_or_all')
    expect(groupNode('group-a')?.textContent).toContain('这个群当前生效：@我或 @所有人')
  })

  it('clears a group acknowledgement when its range drops below @everyone', async () => {
    const stored = seedGroups([
      groupRow('group-a', '产品咨询群', 'mentions_self_or_all'),
      groupRow('group-b', '售后服务群', 'mentions_self_or_all'),
    ])
    storeRawRules({
      ...stored,
      acknowledged: {
        ...stored.acknowledged,
        [mentionAllAckKey('group-a')]: true,
        [mentionAllAckKey('group-b')]: true,
      },
    })
    await mount()

    const range = groupRangeSelect('产品咨询群')
    expect(range?.value).toBe('mentions_self_or_all')
    await act(async () => {
      if (range)
        setSelect(range, 'mentions_self')
    })
    expect(document.querySelector('[data-rules-confirm="mention-all"]')).toBeNull()
    await act(async () => buttonByText('保存')?.click())

    const saved = loadSupportRules(ACCOUNT)
    expect(saved.rules.C2[0].range).toBe('mentions_self')
    expect(saved.acknowledged[mentionAllAckKey('group-a')]).toBeUndefined()
    expect(saved.acknowledged[mentionAllAckKey('group-b')]).toBe(true)
  })

  it('keeps the account and the group @everyone acknowledgements independent', async () => {
    const stored = seedGroups([groupRow('group-a', '产品咨询群', 'mentions_self_or_all')])
    storeRawRules({
      ...stored,
      rules: { ...stored.rules, C3: 'mentions_self_or_all' },
      acknowledged: {
        ...stored.acknowledged,
        [mentionAllAckKey()]: true,
        [mentionAllAckKey('group-a')]: true,
      },
    })
    await mount()

    expect(labeledSelect('响应范围', row('C3'))?.value).toBe('mentions_self_or_all')
    expect(groupRangeSelect('产品咨询群')?.value).toBe('mentions_self_or_all')

    // Narrowing the account scope retires only the account key.
    await act(async () => {
      const scope = labeledSelect('响应范围', row('C3'))
      if (scope)
        setSelect(scope, 'mentions_self')
    })
    await act(async () => buttonByText('保存')?.click())
    expect(loadSupportRules(ACCOUNT).acknowledged[mentionAllAckKey()]).toBeUndefined()
    expect(loadSupportRules(ACCOUNT).acknowledged[mentionAllAckKey('group-a')]).toBe(true)

    // Narrowing the group range retires only the group key.
    await act(async () => {
      const range = groupRangeSelect('产品咨询群')
      if (range)
        setSelect(range, 'mentions_self')
    })
    await act(async () => buttonByText('保存')?.click())
    expect(loadSupportRules(ACCOUNT).acknowledged[mentionAllAckKey('group-a')]).toBeUndefined()
  })

  it('stores the PRD C7 manual pause as manual across a save and a remount', async () => {
    await mount()
    const pause = groupPauseSelect()
    expect(pause).toBeTruthy()
    expect(Array.from(pause?.querySelectorAll('option') ?? []).map(option => option.value))
      .toEqual(['5', '15', '30', 'manual'])
    expect(Array.from(pause?.querySelectorAll('option') ?? []).map(option => option.textContent))
      .toContain('直到手动恢复')
    expect(pause?.value).toBe('5')

    await act(async () => {
      if (pause)
        setSelect(pause, 'manual')
    })
    await act(async () => buttonByText('保存')?.click())

    // The old inline `Number(value)` turned this choice into NaN, which the
    // store then downgraded to a numeric pause.
    const saved = loadSupportRules(ACCOUNT).rules.C7
    expect(saved.pause).toBe('manual')
    expect(Number.isNaN(saved.pause)).toBe(false)

    await act(async () => root?.unmount())
    root = null
    await mount()
    expect(groupPauseSelect()?.value).toBe('manual')
  })

  it('returns the PRD C7 pause from manual to a number of minutes', async () => {
    const current = loadSupportRules(ACCOUNT)
    storeRawRules({
      ...current,
      rules: { ...current.rules, C7: { enabled: true, pause: 'manual' } },
    })
    await mount()
    expect(groupPauseSelect()?.value).toBe('manual')

    await act(async () => {
      const pause = groupPauseSelect()
      if (pause)
        setSelect(pause, '5')
    })
    await act(async () => buttonByText('保存')?.click())

    const saved = loadSupportRules(ACCOUNT).rules.C7
    expect(saved.pause).toBe(5)
    expect(typeof saved.pause).toBe('number')

    await act(async () => root?.unmount())
    root = null
    await mount()
    expect(groupPauseSelect()?.value).toBe('5')
  })

  it('disables the PRD C7 pause selector when the rule is off', async () => {
    await mount()
    expect(groupPauseSelect()?.disabled).toBe(false)
    await act(async () => labeledInput('启用', row('C7'))?.click())
    expect(row('C7').querySelector<HTMLInputElement>('[aria-label="启用"]')?.checked).toBe(false)
    expect(groupPauseSelect()?.disabled).toBe(true)
  })

  /** Seed one selected C2 group whose stored C7 is enabled with a chosen pause. */
  function seedManualPauseGroup(groupId: string, pause: unknown): void {
    const stored = seedGroups([groupRow(groupId, '售后服务群')])
    storeRawRules({
      ...stored,
      rules: { ...stored.rules, C7: { enabled: true, pause } },
    })
  }

  it('releases the manual C7 pause from the group row without touching the rules', async () => {
    seedManualPauseGroup('group-a', 'manual')
    recordHumanMessage({ accountId: ACCOUNT, threadId: 'group-a', at: Date.now() })
    await mount()

    const restore = document.querySelector<HTMLElement>('[data-group-restore="group-a"]')
    expect(restore?.textContent).toBe('恢复自动回复')
    expect(lastHumanAt(ACCOUNT, 'group-a')).not.toBeNull()
    // The restore is live pause state, not a rule edit: nothing here is dirty.
    expect(document.querySelector('[data-dirty="true"]')).toBeNull()
    const before = window.localStorage.getItem(supportRulesStorageKey(ACCOUNT))

    await act(async () => restore?.click())

    // The anchor is gone, so the row no longer offers a release.
    expect(lastHumanAt(ACCOUNT, 'group-a')).toBeNull()
    expect(document.querySelector('[data-group-restore="group-a"]')).toBeNull()
    // Clicking never rewrites or saves the rule document.
    expect(window.localStorage.getItem(supportRulesStorageKey(ACCOUNT))).toBe(before)
    expect(loadSupportRules(ACCOUNT).rules.C7.pause).toBe('manual')
    expect(document.querySelector('[data-dirty="true"]')).toBeNull()
  })

  it('offers no restore control for a timed C7 pause that is still holding', async () => {
    seedManualPauseGroup('group-a', 5)
    recordHumanMessage({ accountId: ACCOUNT, threadId: 'group-a', at: Date.now() })
    // The group really is paused; only the manual choice is resumable by hand.
    expect(lastHumanAt(ACCOUNT, 'group-a')).not.toBeNull()
    await mount()

    expect(document.querySelector('[data-group-restore="group-a"]')).toBeNull()
  })

  /**
   * The manual C7 release seen end to end from the decision side: one group
   * arrival is held by the human anchor before the row's restore control is
   * clicked, and the same arrival is eligible after it, with no rule change and
   * the engine never started.
   */
  it('resumes group decisions once the manual C7 restore is clicked', async () => {
    const stored = seedGroups([groupRow('group-a', '产品咨询群', 'mentions_self')])
    saveSupportRules(ACCOUNT, {
      ...stored,
      masterEnabled: true,
      rules: { ...stored.rules, C1: true, C7: { enabled: true, pause: 'manual' } },
    })
    const doc = loadSupportRules(ACCOUNT)
    expect(doc.masterEnabled).toBe(true)
    expect(doc.rules.C1).toBe(true)
    expect(doc.rules.C7).toEqual({ enabled: true, pause: 'manual' })

    // A person spoke in the group, so the manual pause holds it until resumed.
    recordHumanMessage({ accountId: ACCOUNT, threadId: 'group-a', at: Date.now() })

    const now = Date.now()
    const arrival: GroupArrivalInput = {
      doc,
      accountId: ACCOUNT,
      groupId: 'group-a',
      message: {
        id: 'msg-group-1',
        accountId: ACCOUNT,
        threadId: 'group-a',
        serverId: 'srv-group-1',
        senderId: 'wxid_visitor',
        type: 1,
        direction: 'incoming',
        body: '这个功能怎么开通？',
        createdAt: new Date(now).toISOString(),
        version: 'v1',
        mentions: { state: 'known', userIds: [], self: true, all: false },
      },
      now,
      scopes: { groupSentAt: [], accountGroupSentAt: [], dedup: {} },
    }
    expect(decideGroupArrival(arrival)).toEqual({ allow: false, reason: 'human_pause' })

    await mount()
    const restore = document.querySelector<HTMLElement>('[data-group-restore="group-a"]')
    expect(restore?.textContent).toBe('恢复自动回复')
    const before = window.localStorage.getItem(supportRulesStorageKey(ACCOUNT))

    await act(async () => restore?.click())

    expect(lastHumanAt(ACCOUNT, 'group-a')).toBeNull()
    expect(decideGroupArrival(arrival)).toEqual({ allow: true, reason: 'eligible' })
    // The release is pause state only: the saved document is byte-identical.
    expect(window.localStorage.getItem(supportRulesStorageKey(ACCOUNT))).toBe(before)
  })

  /**
   * Every non-test TypeScript source under `dir`, as paths relative to it. The
   * source-scanning sentinels read the shipped code rather than behaviour, so a
   * missing or moved production caller fails here instead of in production.
   */
  function nonTestSourceFiles(dir: string, prefix = ''): string[] {
    const found: string[] = []
    for (const entry of readdirSync(resolve(dir, prefix), { withFileTypes: true })) {
      const relative = prefix === '' ? entry.name : `${prefix}/${entry.name}`
      if (entry.isDirectory())
        found.push(...nonTestSourceFiles(dir, relative))
      else if (/\.tsx?$/.test(entry.name) && !entry.name.includes('.test.'))
        found.push(relative)
    }
    return found
  }

  /** Seed one selected C2 group with the A4 keyword list and one C7 row shape. */
  function seedKeywordGroup(c7: { enabled: boolean, pause: unknown }): ReturnType<typeof loadSupportRules> {
    const stored = seedGroups([groupRow('group-a', '产品咨询群', 'mentions_self')])
    const saved = saveSupportRules(ACCOUNT, {
      ...stored,
      masterEnabled: true,
      rules: { ...stored.rules, C1: true, A4: ['退款'] },
    })
    // The C7 row goes in verbatim, so an illegal pause value reaches the reader
    // as stored bytes instead of being normalized away before the mount.
    storeRawRules({ ...saved, rules: { ...saved.rules, C7: c7 } })
    return loadSupportRules(ACCOUNT)
  }

  /** One incoming group message, the shape the manual restore case builds. */
  function groupArrival(doc: ReturnType<typeof loadSupportRules>, body: string, now: number): GroupArrivalInput {
    return {
      doc,
      accountId: ACCOUNT,
      groupId: 'group-a',
      message: {
        id: `msg-${body}`,
        accountId: ACCOUNT,
        threadId: 'group-a',
        serverId: `srv-${body}`,
        senderId: 'wxid_visitor',
        type: 1,
        direction: 'incoming',
        body,
        createdAt: new Date(now).toISOString(),
        version: 'v1',
        mentions: { state: 'known', userIds: [], self: true, all: false },
      },
      now,
      scopes: { groupSentAt: [], accountGroupSentAt: [], dedup: {} },
    }
  }

  /** Cause the PRD A4 keyword hold through the gate, its only production path. */
  function armKeywordHold(doc: ReturnType<typeof loadSupportRules>, now: number): GroupArrivalInput {
    const arrival = groupArrival(doc, '我要退款', now)
    expect(decideGroupArrival(arrival)).toEqual({ allow: false, reason: 'human_hold' })
    expect(isGroupHumanHoldActive(ACCOUNT, 'group-a')).toBe(true)
    return arrival
  }

  // ---- W4 R2d3: the keyword hold gets its release in the C2 row --------------

  it('offers the row restore for an A4 keyword hold and releases it without a rule change', async () => {
    // C7 disabled on purpose: a keyword hold is not gated by the pause rule.
    const doc = seedKeywordGroup({ enabled: false, pause: 5 })
    const arrival = armKeywordHold(doc, Date.now())

    await mount()
    const restore = document.querySelector<HTMLElement>('[data-group-restore="group-a"]')
    expect(restore?.textContent).toBe('恢复自动回复')
    // The row also says why it is silent, in the hold wording.
    expect(document.querySelector<HTMLElement>('[data-group-paused="group-a"]')?.textContent)
      .toBe('已转人工 · 待手动恢复')
    // Live pause state, not a rule edit: nothing here is dirty.
    expect(document.querySelector('[data-dirty="true"]')).toBeNull()
    const before = window.localStorage.getItem(supportRulesStorageKey(ACCOUNT))

    await act(async () => restore?.click())

    // The row is live again: both controls retire, nothing is dirty, and no rule
    // bytes were written by the click.
    expect(isGroupHumanHoldActive(ACCOUNT, 'group-a')).toBe(false)
    expect(groupHumanHoldKeyword(ACCOUNT, 'group-a')).toBeNull()
    expect(groupPauseState({ accountId: ACCOUNT, groupId: 'group-a' })).toBe('live')
    expect(document.querySelector('[data-group-restore="group-a"]')).toBeNull()
    expect(document.querySelector('[data-group-paused="group-a"]')).toBeNull()
    expect(window.localStorage.getItem(supportRulesStorageKey(ACCOUNT))).toBe(before)
    expect(document.querySelector('[data-dirty="true"]')).toBeNull()

    // Re-judging the arrival that caused the hold re-arms it: `decideGroupArrival`
    // reads the keyword again (contract C12.2 / C7-c), so a release resumes
    // automatic answers rather than waiving the keyword for one old message. The
    // resume is therefore proven with the keyword-free form of a new question.
    expect(decideGroupArrival(arrival)).toEqual({ allow: false, reason: 'human_hold' })
    clearGroupHumanHold(ACCOUNT, 'group-a')
    expect(decideGroupArrival(groupArrival(doc, '这个功能怎么开通？', Date.now())))
      .toEqual({ allow: true, reason: 'eligible' })
  })

  it('releases a keyword hold and a manual anchor with one click', async () => {
    const doc = seedKeywordGroup({ enabled: true, pause: 'manual' })
    // A person spoke, then a customer asked for a refund: both authorities hold.
    recordHumanMessage({ accountId: ACCOUNT, threadId: 'group-a', at: Date.now() })
    armKeywordHold(doc, Date.now())
    expect(lastHumanAt(ACCOUNT, 'group-a')).not.toBeNull()

    await mount()
    const restore = document.querySelector<HTMLElement>('[data-group-restore="group-a"]')
    expect(restore).toBeTruthy()

    await act(async () => restore?.click())

    // One release path drops the hold and the anchor together, so the row is
    // live at once instead of needing a second click.
    expect(lastHumanAt(ACCOUNT, 'group-a')).toBeNull()
    expect(isGroupHumanHoldActive(ACCOUNT, 'group-a')).toBe(false)
    expect(groupPauseState({ accountId: ACCOUNT, groupId: 'group-a' })).toBe('live')
    expect(document.querySelector('[data-group-restore="group-a"]')).toBeNull()
    expect(document.querySelector('[data-group-paused="group-a"]')).toBeNull()
  })

  it('explains a timed C7 pause in the row even though it offers no restore', async () => {
    seedManualPauseGroup('group-a', 5)
    recordHumanMessage({ accountId: ACCOUNT, threadId: 'group-a', at: Date.now() })
    await mount()

    // The timer resumes this group by itself, so no control is offered.
    expect(document.querySelector('[data-group-restore="group-a"]')).toBeNull()
    expect(document.querySelector<HTMLElement>('[data-group-paused="group-a"]')?.textContent)
      .toBe('已转人工 · 按时长暂停')
  })

  it('shows no pause line and no restore for a group that is answering', async () => {
    seedGroups([groupRow('group-a', '产品咨询群')])
    await mount()

    expect(groupPauseState({ accountId: ACCOUNT, groupId: 'group-a' })).toBe('live')
    expect(document.querySelector('[data-group-restore="group-a"]')).toBeNull()
    expect(document.querySelector('[data-group-paused="group-a"]')).toBeNull()
  })

  it('offers the keyword hold restore for every C7 shape', async () => {
    // The hold entry must never be narrowed or widened by C7. Both halves of the
    // stored row vary here, including an illegal pause value.
    for (const c7 of [
      { enabled: false, pause: 5 },
      { enabled: true, pause: 5 },
      { enabled: true, pause: 'manual' },
      { enabled: true, pause: 999 },
    ]) {
      const doc = seedKeywordGroup(c7)
      armKeywordHold(doc, Date.now())
      await mount()
      expect({ c7, restore: document.querySelector('[data-group-restore="group-a"]')?.textContent })
        .toEqual({ c7, restore: '恢复自动回复' })
      expect(document.querySelector<HTMLElement>('[data-group-paused="group-a"]')?.textContent)
        .toBe('已转人工 · 待手动恢复')
      await act(async () => root?.unmount())
      root = null
      // Leave no runtime state for the next combination.
      clearGroupHumanHold(ACCOUNT, 'group-a')
      expect(isGroupHumanHoldActive(ACCOUNT, 'group-a')).toBe(false)
    }
  })

  it('keeps a production caller for the keyword hold release', () => {
    // The defect shape this phase had to avoid: a row that offers a release for
    // a state it cannot clear. Pin the caller in the shipped source.
    const srcDir = resolve(dirname(fileURLToPath(import.meta.url)), '..')
    const callers = nonTestSourceFiles(srcDir)
      .filter(file => readFileSync(resolve(srcDir, file), 'utf8').includes('clearGroupHumanHold('))
      .sort()
    expect(callers.length).toBeGreaterThanOrEqual(1)
    expect(callers).toContain('components/SupportRulesDrawer.tsx')
    // The drawer wires the release in itself, not only through an unused import.
    const drawer = readFileSync(resolve(srcDir, 'components/SupportRulesDrawer.tsx'), 'utf8')
    expect(drawer).toMatch(/import\s*\{[^}]*\bclearGroupHumanHold\b[^}]*\}\s*from\s*['"]\.\.\/support-group-auto['"]/)
    const releaseCalls = drawer
      .split('\n')
      .filter(line => /\bclearGroupHumanHold\s*\(/.test(line) && !line.trimStart().startsWith('//'))
    // Exactly one call site: the row's own release, so a second unsupervised
    // caller (or a dropped one) fails here instead of silently changing the gate.
    expect(releaseCalls).toHaveLength(1)
    expect(releaseCalls[0]).toContain('clearGroupHumanHold(accountId, group.id)')
  })

  it('announces the save in the footer status region', async () => {
    await mount()
    const notice = document.querySelector<HTMLElement>('.support-rules-notice')
    expect(notice?.getAttribute('role')).toBe('status')
    expect(notice?.getAttribute('aria-live')).toBe('polite')
    expect(document.querySelector<HTMLElement>('[data-master]')?.getAttribute('aria-live')).toBe('polite')

    const timing = labeledSelect('回复时机', row('A2'))
    await act(async () => {
      if (timing)
        setSelect(timing, 'immediate')
    })
    await act(async () => buttonByText('保存')?.click())
    expect(notice?.textContent).toContain('已保存到本机浏览器，只作用于当前账号。')
  })

  it('loads and saves the lead card for the selected thread only', async () => {
    await mount({ threadId: THREAD, threadName: '会话一' })
    expect(row('D1-D7').textContent).toContain('会话一')
    const summary = row('D1-D7').querySelector<HTMLTextAreaElement>('[aria-label="线索摘要"]')
    expect(summary).toBeTruthy()
    await act(async () => {
      if (summary)
        setTextarea(summary, '客户希望了解产品报价')
    })
    await act(async () => buttonByText('保存')?.click())
    expect(loadSupportLead(ACCOUNT, THREAD).summary).toBe('客户希望了解产品报价')
  })

  it('shows the no-thread hint and disables lead editing fields', async () => {
    await mount()
    expect(row('D1-D7').textContent).toContain('先选择一个客服会话')
    const editable = row('D1-D7').querySelectorAll<HTMLInputElement | HTMLSelectElement | HTMLTextAreaElement>(
      'input, select, textarea',
    )
    expect(editable.length).toBeGreaterThan(0)
    expect(Array.from(editable).every(field => field.disabled)).toBe(true)
  })

  it('does not invent a demo group or display template labels as message text', async () => {
    await mount()
    expect(row('C2').textContent).toContain('尚无客服群')
    expect(row('C5').textContent).toContain('客服群清单为空')
    expect(document.body.textContent).not.toContain('模板 1')
  })

  it('focuses the drawer, wraps Tab and closes on Escape when clean', async () => {
    await mount()
    const drawer = document.querySelector<HTMLElement>('.support-rules-drawer')
    expect(drawer).toBeTruthy()
    expect(document.activeElement).toBe(drawer)
    const focusable = Array.from(drawer?.querySelectorAll<HTMLElement>(
      'button:not([disabled]), [href], input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])',
    ) ?? []).filter(element => !element.closest('details:not([open])'))
    expect(focusable.length).toBeGreaterThan(1)
    focusable[focusable.length - 1].focus()
    await act(async () => {
      document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Tab', bubbles: true, cancelable: true }))
    })
    expect(document.activeElement).toBe(focusable[0])
    await act(async () => {
      document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }))
    })
    expect(onClose).toHaveBeenCalledOnce()
  })

  it('keeps focus on the control inside the drawer when the view changes', async () => {
    window.localStorage.removeItem(supportRulesStorageKey(ACCOUNT))
    await mount()
    expect(document.activeElement).toBe(drawerNode())

    const head = headButton()
    await act(async () => {
      head.focus()
    })
    await act(async () => {
      buttonByText('从安全默认值开始')?.click()
    })

    // The empty view has just become the normal one and the frame that follows
    // the change has not run yet: focus stays on the control the operator is
    // using instead of being pulled back to the panel body.
    expect(frames.pending()).toBeGreaterThan(0)
    expect(document.activeElement).toBe(head)
    await settleFrames()
    expect(document.activeElement).toBe(head)
  })

  it('keeps focus on the control inside the drawer while a failed read is retried', async () => {
    vi.spyOn(Storage.prototype, 'getItem').mockImplementation(() => {
      throw new Error('storage blocked')
    })
    await mount()
    expect(document.body.textContent).toContain('规则读取失败')

    const head = headButton()
    await act(async () => {
      head.focus()
    })
    await act(async () => {
      buttonByText('重试')?.click()
    })

    // Error -> loading -> error again: the panel never takes focus back.
    expect(frames.pending()).toBeGreaterThan(0)
    expect(document.activeElement).toBe(head)
    await settleFrames()
    expect(document.activeElement).toBe(head)
    expect(document.body.textContent).toContain('规则读取失败')
  })

  // ---- W4 commit 3: the read-only group list inside C2 (§11) ----------------

  it('renders the group picker entry without touching the api', async () => {
    const list = vi.spyOn(wechatApi, 'listGroups')
    const getGroup = vi.spyOn(wechatApi, 'getGroup')
    const getAccount = vi.spyOn(wechatApi, 'getAccount')
    await mount()
    expect(list).not.toHaveBeenCalled()
    expect(getGroup).not.toHaveBeenCalled()
    expect(getAccount).not.toHaveBeenCalled()
    expect(row('C2').querySelector('[data-group-picker="true"]')).toBeTruthy()
    expect(buttonByText('添加 / 拉取客服群', row('C2'))).toBeTruthy()
    // The empty list keeps its original wording.
    expect(row('C2').textContent).toContain('尚无客服群')
  })

  it('adds a pulled group to the drafted C2 rows without saving or sending', async () => {
    vi.spyOn(wechatApi, 'getAccount').mockResolvedValue(accountSummary(true))
    vi.spyOn(wechatApi, 'listGroups').mockResolvedValue({
      items: [{ id: '111115832@chatroom', roomId: '111115832@chatroom', displayName: '售后服务群', ownerId: 'wxid_owner01' }],
      nextCursor: null,
    })
    await mount()
    await act(async () => {
      buttonByText('添加 / 拉取客服群', row('C2'))?.click()
    })
    await act(async () => {
      row('C2').querySelector<HTMLElement>('[data-picker-action="pull"]')?.click()
    })
    await settleFrames()
    expect(document.querySelector('[data-picker-row="111115832@chatroom"]')).toBeTruthy()
    await act(async () => {
      document
        .querySelector<HTMLInputElement>('[data-picker-row="111115832@chatroom"] input[type="checkbox"]')
        ?.click()
    })
    // A new C2 row appears, the draft is dirty and nothing has been persisted.
    expect(document.querySelector('[data-group-row="111115832@chatroom"]')).toBeTruthy()
    expect(document.querySelectorAll('[data-item]')).toHaveLength(34)
    expect(loadSupportRules(ACCOUNT).rules.C2).toEqual([])
    expect(document.querySelector('[data-dirty="true"]')).toBeTruthy()
    await act(async () => buttonByText('保存')?.click())
    expect(loadSupportRules(ACCOUNT).rules.C2).toEqual([
      { id: '111115832@chatroom', name: '售后服务群', selected: true, mode: 'follow', prompt: '', range: 'follow' },
    ])
  })

  it('reads a C2 row profile with one getGroup call and shows the identity', async () => {
    seedGroups([groupRow('111115832@chatroom', '售后服务群')])
    vi.spyOn(wechatApi, 'getAccount').mockResolvedValue(accountSummary(true))
    const getGroup = vi.spyOn(wechatApi, 'getGroup').mockResolvedValue({
      id: '111115832@chatroom',
      roomId: '111115832@chatroom',
      displayName: '售后服务群',
      ownerId: OWN,
      administratorIds: [],
      canMentionAll: true,
      isInGroup: true,
    })
    await mount()
    const node = groupNode('111115832@chatroom')
    expect(node?.textContent).toContain('群资料未读取：listGroups 不返回 canMentionAll')
    expect(node?.textContent).toContain('这个群当前生效：跟随账号默认 · 仅 @我')
    expect(node?.textContent).toContain('ID 尾号 15832')
    expect(node?.querySelector('[data-group-unavailable="111115832@chatroom"]')).toBeNull()
    await act(async () => {
      node?.querySelector<HTMLElement>('[data-group-read="111115832@chatroom"]')?.click()
    })
    await settleFrames()
    expect(getGroup).toHaveBeenCalledTimes(1)
    expect(getGroup).toHaveBeenCalledWith(ACCOUNT, '111115832@chatroom')
    expect(groupNode('111115832@chatroom')?.textContent).toContain('我是群主')
    expect(groupNode('111115832@chatroom')?.textContent).toContain('群资料 canMentionAll=true：可以 @所有人。')
    // A read that confirms the group never marks the row unusable.
    expect(groupNode('111115832@chatroom')?.querySelector('[data-group-unavailable="111115832@chatroom"]')).toBeNull()
  })

  it('disables the @everyone option when the profile says canMentionAll=false', async () => {
    seedGroups([groupRow('111115832@chatroom', '售后服务群')])
    vi.spyOn(wechatApi, 'getAccount').mockResolvedValue(accountSummary(true))
    vi.spyOn(wechatApi, 'getGroup').mockResolvedValue({
      id: '111115832@chatroom',
      roomId: '111115832@chatroom',
      displayName: '售后服务群',
      ownerId: 'wxid_owner01',
      administratorIds: [],
      canMentionAll: false,
      isInGroup: true,
    })
    await mount()
    await act(async () => {
      groupNode('111115832@chatroom')?.querySelector<HTMLElement>('[data-group-read="111115832@chatroom"]')?.click()
    })
    await settleFrames()

    const range = groupRangeSelect('售后服务群')
    const options = Array.from(range?.querySelectorAll('option') ?? [])
    expect(options.map(option => option.value)).toEqual(['follow', 'mentions_self', 'mentions_self_or_all'])
    const all = options.find(option => option.value === 'mentions_self_or_all')
    expect(all?.disabled).toBe(true)
    expect(all?.textContent).toContain('@我或 @所有人（无权限 · 不可选）')
    expect(groupNode('111115832@chatroom')?.textContent)
      .toContain('群资料 canMentionAll=false：你在该群不是群主/管理员，@所有人 选项已禁用；需要时请让群主提升权限后重新读取群资料。')
    // Choosing the forbidden value is refused and leaves the stored value alone.
    await act(async () => {
      if (range)
        setSelect(range, 'mentions_self_or_all')
    })
    expect(groupRangeSelect('售后服务群')?.value).toBe('follow')
    expect(document.querySelector('[data-rules-confirm="mention-all"]')).toBeNull()
    expect(rawRulesDocument(ACCOUNT).rules.C2[0].range).toBe('follow')
  })

  it('keeps an illegal stored @everyone value and downgrades the effective note', async () => {
    seedGroups([groupRow('111115832@chatroom', '售后服务群', 'mentions_self_or_all')])
    vi.spyOn(wechatApi, 'getAccount').mockResolvedValue(accountSummary(true))
    vi.spyOn(wechatApi, 'getGroup').mockResolvedValue({
      id: '111115832@chatroom',
      roomId: '111115832@chatroom',
      displayName: '售后服务群',
      ownerId: 'wxid_owner01',
      administratorIds: [],
      canMentionAll: false,
      isInGroup: true,
    })
    await mount()
    await act(async () => {
      groupNode('111115832@chatroom')?.querySelector<HTMLElement>('[data-group-read="111115832@chatroom"]')?.click()
    })
    await settleFrames()

    // The stored value is neither rewritten nor dropped.
    expect(groupRangeSelect('售后服务群')?.value).toBe('mentions_self_or_all')
    expect(loadSupportRules(ACCOUNT).rules.C2[0].range).toBe('mentions_self_or_all')
    expect(groupNode('111115832@chatroom')?.textContent).toContain('这个群当前生效：仅 @我 · 无 @所有人 权限 · 实际只响应 @我')
    expect(groupNode('111115832@chatroom')?.querySelector('[data-group-downgraded="111115832@chatroom"]')).toBeTruthy()
  })

  it('leaves @everyone selectable when the profile recorded no permission', async () => {
    seedGroups([groupRow('111115832@chatroom', '售后服务群')])
    vi.spyOn(wechatApi, 'getAccount').mockResolvedValue(accountSummary(true))
    vi.spyOn(wechatApi, 'getGroup').mockResolvedValue({
      id: '111115832@chatroom',
      roomId: '111115832@chatroom',
      displayName: '售后服务群',
      ownerId: 'wxid_owner01',
      canMentionAll: null,
      isInGroup: true,
    })
    await mount()
    await act(async () => {
      groupNode('111115832@chatroom')?.querySelector<HTMLElement>('[data-group-read="111115832@chatroom"]')?.click()
    })
    await settleFrames()

    const option = Array.from(groupRangeSelect('售后服务群')?.querySelectorAll('option') ?? [])
      .find(item => item.value === 'mentions_self_or_all')
    expect(option?.disabled).toBe(false)
    expect(groupNode('111115832@chatroom')?.textContent)
      .toContain('canMentionAll=null：群资料未记录该权限（旧服务端省略字段），可选但微信侧可能拒绝，发送失败会转人工。')
  })

  it('disables an unusable row and clears it only after a confirmation', async () => {
    const stored = seedGroups([
      groupRow('111115832@chatroom', '售后服务群', 'mentions_self_or_all'),
      groupRow('2222215907@chatroom', '产品咨询群', 'mentions_self'),
    ])
    saveSupportRules(ACCOUNT, {
      ...stored,
      acknowledged: {
        ...stored.acknowledged,
        [mentionAllAckKey('111115832@chatroom')]: true,
        [mentionAllAckKey('2222215907@chatroom')]: true,
      },
    })
    vi.spyOn(wechatApi, 'getAccount').mockResolvedValue(accountSummary(true))
    // The complete, unfiltered page still lists the second group, so only the
    // first row can be probed for deletion.
    vi.spyOn(wechatApi, 'listGroups').mockResolvedValue({
      items: [{ id: '2222215907@chatroom', roomId: '2222215907@chatroom', displayName: '产品咨询群', ownerId: 'wxid_owner02' }],
      nextCursor: null,
    })
    vi.spyOn(wechatApi, 'getGroup').mockImplementation(async (_account, roomId) => groupDetail({
      id: roomId,
      roomId,
      isInGroup: roomId !== '111115832@chatroom',
    }))
    await mount()
    await act(async () => {
      buttonByText('添加 / 拉取客服群', row('C2'))?.click()
    })
    await act(async () => {
      row('C2').querySelector<HTMLElement>('[data-picker-action="pull"]')?.click()
    })
    await settleFrames()
    // A complete unfiltered page that omits the row asks for a profile read.
    expect(document.querySelector('[data-picker-missing="true"]')).toBeTruthy()
    await act(async () => {
      row('C2').querySelector<HTMLElement>('[data-picker-action="confirm-missing"]')?.click()
    })
    await settleFrames()
    expect(vi.mocked(wechatApi.getGroup)).toHaveBeenCalledWith(ACCOUNT, '111115832@chatroom')

    const dead = groupNode('111115832@chatroom')
    expect(dead?.querySelector('[data-group-unavailable="111115832@chatroom"]')?.textContent)
      .toContain('已退群 isInGroup=false')
    expect(dead?.textContent).toContain('这个群当前生效：已退群 · 不触发')
    const editable = dead?.querySelectorAll<HTMLInputElement | HTMLSelectElement>('input, select') ?? []
    expect(editable.length).toBe(3)
    expect(Array.from(editable).every(field => field.disabled)).toBe(true)
    // The other row is untouched: an unread profile proves nothing.
    const alive = groupNode('2222215907@chatroom')
    expect(alive?.querySelector('[data-group-unavailable="2222215907@chatroom"]')).toBeNull()
    expect(Array.from(alive?.querySelectorAll<HTMLInputElement | HTMLSelectElement>('input, select') ?? [])
      .every(field => !field.disabled)).toBe(true)

    // Only the probed row is unusable, so it gets a single removal.
    expect(document.querySelectorAll('[data-picker-unavailable-row]')).toHaveLength(1)
    await act(async () => {
      row('C2').querySelector<HTMLElement>('[data-picker-remove="111115832@chatroom"]')?.click()
    })
    expect(loadSupportRules(ACCOUNT).rules.C2).toHaveLength(2)
    expect(rawRulesDocument(ACCOUNT).acknowledged[mentionAllAckKey('111115832@chatroom')]).toBeUndefined()
    expect(groupNode('111115832@chatroom')).toBeUndefined()
    // The other group's key is untouched, and the rows wait for the save.
    expect(rawRulesDocument(ACCOUNT).acknowledged[mentionAllAckKey('2222215907@chatroom')]).toBe(true)
    expect(document.querySelector('[data-dirty="true"]')).toBeTruthy()
  })

  it('does not move focus that reached the drawer before the queued frame ran', async () => {
    await mount({ settle: false })
    // The frame that carries the initial focus is still queued, and the
    // operator has already reached a control inside the drawer.
    const head = headButton()
    await act(async () => {
      head.focus()
    })
    expect(frames.pending()).toBeGreaterThan(0)
    expect(document.activeElement).toBe(head)
    await settleFrames()
    expect(document.activeElement).toBe(head)
  })

  it('marks the app shell inert while open and restores its previous attributes on unmount', async () => {
    shell.setAttribute('aria-hidden', 'false')
    await mount()
    expect(shell.hasAttribute('inert')).toBe(true)
    expect(shell.getAttribute('aria-hidden')).toBe('true')
    await act(async () => root?.unmount())
    root = null
    expect(shell.hasAttribute('inert')).toBe(false)
    expect(shell.getAttribute('aria-hidden')).toBe('false')
  })
})
