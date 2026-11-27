// W1 integration of the 「自动规则」 entry into the workbench shell: the two
// header buttons, the lazy drawer/records wiring with focus return, the
// automatic-takeover banner in both master states, the per-thread override in
// the conversation header, and the read-only AI-settings deep-link dialog.
// The drawer and the records panel are lazy chunks, so they are mocked with
// light stubs and only the workbench's own wiring is exercised here.

import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { wechatApi, type AiConfig } from '../api'
import { initialState, store } from '../store/state'
import { updateSupportThread } from '../support'
import {
  getSupportRulesSnapshot,
  setMasterEnabled,
  setThreadOverride,
  threadOverrideFor,
} from '../support-rules'
import { holdAnimationFrames, type AnimationFrames } from '../test/animation-frames'
import type { AccountSummary, Thread } from '../types'
import SupportWorkbench from './SupportWorkbench'

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

const ACCOUNT = 'account-1'
const THREAD = 'thread-1'

/** Rounds the workbench is given to come to rest before the test is told it hung. */
const SETTLE_ROUNDS = 8

/** Counts first-chunk imports: lazy means zero until the overlay opens. */
const stubLoad = vi.hoisted(() => ({ drawer: vi.fn(), records: vi.fn() }))

/** Spy for the unified AI settings action used by the help dialog. */
const actionsSpy = vi.hoisted(() => ({ openAiSettings: vi.fn() }))

const account: AccountSummary = {
  id: ACCOUNT,
  alias: null,
  authenticated: true,
  connection: 'connected',
  ownUsername: 'wxid_self',
}

const thread: Thread = {
  id: THREAD,
  accountId: ACCOUNT,
  peerId: 'peer-1',
  kind: 'direct',
  displayName: 'Peer One',
  unreadCount: 0,
  readStateVersion: 'v1',
  lastMessage: null,
  avatarMembers: [],
}

type DrawerStubProps = {
  accountId: string
  configured: boolean
  selectedThreadId: string | null
  onClose: () => void
  onOpenRecords: () => void
  onOpenAiSettings: () => void
}

vi.mock('../store/actions', async importOriginal => {
  const actual = await importOriginal<typeof import('../store/actions')>()
  return { ...actual, openAiSettings: actionsSpy.openAiSettings }
})

vi.mock('./SupportRulesDrawer', async () => {
  stubLoad.drawer()
  const { createElement: h } = await import('react')
  const Stub = (props: DrawerStubProps) => h(
    'section',
    {
      className: 'rules-drawer-stub',
      role: 'dialog',
      'data-account': props.accountId,
      'data-configured': String(props.configured),
      'data-thread': props.selectedThreadId ?? '',
    },
    h('h2', null, '自动规则抽屉'),
    h('button', { type: 'button', onClick: props.onOpenRecords }, '打开自动记录'),
    h('button', { type: 'button', onClick: props.onOpenAiSettings }, '统一 AI 设置帮助'),
    h('button', { type: 'button', onClick: props.onClose }, '关闭抽屉'),
  )
  return { default: Stub }
})

vi.mock('./SupportRecordsPanel', async () => {
  stubLoad.records()
  const { createElement: h } = await import('react')
  const Stub = (props: { accountId: string, onClose: () => void }) => h(
    'section',
    { className: 'records-panel-stub', role: 'dialog', 'data-account': props.accountId },
    h('h2', null, '自动记录面板'),
    h('button', { type: 'button', onClick: props.onClose }, '关闭自动记录'),
  )
  return { default: Stub }
})

function config(patch: Partial<AiConfig> = {}): AiConfig {
  return {
    baseUrl: '',
    models: [],
    model: '',
    reasoning: '',
    keyConfigured: false,
    updatedAt: null,
    ...patch,
  }
}

function configuredConfig(): AiConfig {
  return config({
    baseUrl: 'https://api.example.com/v1',
    models: ['m'],
    model: 'm',
    keyConfigured: true,
  })
}

function buttonByText(scope: HTMLElement, text: string): HTMLButtonElement | undefined {
  return Array.from(scope.querySelectorAll('button'))
    .find(button => (button.textContent ?? '').includes(text)) as HTMLButtonElement | undefined
}

function setSelectValue(element: HTMLSelectElement, value: string): void {
  const setter = Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, 'value')?.set
  setter?.call(element, value)
  element.dispatchEvent(new Event('change', { bubbles: true }))
}

describe('SupportWorkbench automatic rules integration', () => {
  let root: Root | null = null
  let container: HTMLDivElement
  let frames: AnimationFrames

  beforeEach(() => {
    window.localStorage.clear()
    // The overlays hand focus moves to the next animation frame and the lazy
    // chunks resolve on promise chains, so the frames are held by the shared
    // fixture and only `setTimeout`/`clearTimeout` are faked — never
    // `requestAnimationFrame`, which belongs to the fixture. Nothing here
    // waits on wall time.
    frames = holdAnimationFrames()
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] })
    stubLoad.drawer.mockClear()
    stubLoad.records.mockClear()
    actionsSpy.openAiSettings.mockClear()
    store.setState(() => ({
      session: { ...initialState.session, account },
      threads: { ...initialState.threads, items: [thread], isNarrow: false },
      messages: { ...initialState.messages, mediaByMessage: {}, attachments: [], searchResults: [] },
      ui: { ...initialState.ui, toasts: [] },
    }))
    vi.spyOn(wechatApi, 'getAiConfig').mockResolvedValue(configuredConfig())
    vi.spyOn(wechatApi, 'listMessages').mockResolvedValue({ items: [] })
    vi.spyOn(wechatApi, 'loadAvatarCached').mockResolvedValue(null)
    vi.spyOn(wechatApi, 'refreshAvatar').mockRejectedValue(new Error('offline'))
    container = document.createElement('div')
    document.body.appendChild(container)
  })

  afterEach(() => {
    if (root)
      act(() => root?.unmount())
    root = null
    container.remove()
    frames.restore()
    vi.useRealTimers()
    vi.restoreAllMocks()
  })

  /**
   * Runs the deferred work to completion: the held animation frames (focus
   * moves) and one real event-loop turn of the fake clock per round, so
   * promise chains — the mocked reads and the lazy chunk imports — settle.
   * A committed update can queue more frames, hence the rounds.
   */
  async function settle(): Promise<void> {
    for (let round = 0; round < SETTLE_ROUNDS; round++) {
      await act(async () => {
        frames.drain()
        await vi.advanceTimersByTimeAsync(0)
      })
      if (frames.pending() === 0)
        return
    }
    throw new Error(`workbench never settled: ${frames.pending()} frames still queued`)
  }

  async function mount(): Promise<void> {
    root = createRoot(container)
    await act(async () => {
      root?.render(<SupportWorkbench account={account} />)
    })
    await settle()
  }

  async function selectThread(): Promise<void> {
    const row = container.querySelector<HTMLButtonElement>('.support-row')
    if (!row)
      throw new Error('support row did not render')
    await act(async () => {
      row.click()
    })
    await settle()
  }

  function rulesButton(): HTMLButtonElement {
    const button = Array.from(
      container.querySelectorAll<HTMLButtonElement>('.support-head-actions .support-config-button'),
    ).find(item => (item.textContent ?? '').includes('自动规则'))
    if (!button)
      throw new Error('rules trigger did not render')
    return button
  }

  async function openRulesDrawer(): Promise<void> {
    await act(async () => {
      rulesButton().click()
    })
    await settle()
  }

  it('keeps both header entries and mounts the lazy drawer with workbench props', async () => {
    updateSupportThread(ACCOUNT, THREAD, { marked: true, mode: 'ai' })
    await mount()
    await selectThread()

    const head = container.querySelector<HTMLElement>('.support-head-actions')
    const labels = Array.from(head?.querySelectorAll('button') ?? [])
      .map(button => button.textContent ?? '')
    expect(labels.some(label => label.includes('提示词'))).toBe(true)
    expect(labels.some(label => label.includes('自动规则'))).toBe(true)
    // Opening has not happened yet, so neither lazy chunk may be imported.
    expect(stubLoad.drawer).not.toHaveBeenCalled()
    expect(stubLoad.records).not.toHaveBeenCalled()

    const trigger = rulesButton()
    expect(trigger.getAttribute('aria-expanded')).toBe('false')
    await openRulesDrawer()

    expect(stubLoad.drawer).toHaveBeenCalledTimes(1)
    const drawer = container.querySelector<HTMLElement>('.rules-drawer-stub')
    expect(drawer).toBeTruthy()
    expect(drawer?.dataset.account).toBe(ACCOUNT)
    expect(drawer?.dataset.configured).toBe('true')
    expect(drawer?.dataset.thread).toBe(THREAD)
    expect(rulesButton().getAttribute('aria-expanded')).toBe('true')
  })

  it('returns focus to the 自动规则 button when the drawer closes', async () => {
    updateSupportThread(ACCOUNT, THREAD, { marked: true, mode: 'ai' })
    await mount()
    await selectThread()
    const trigger = rulesButton()
    await openRulesDrawer()

    const close = buttonByText(container, '关闭抽屉')
    if (!close)
      throw new Error('drawer stub close did not render')
    await act(async () => {
      close.click()
    })
    await settle()

    expect(container.querySelector('.rules-drawer-stub')).toBeNull()
    expect(trigger.getAttribute('aria-expanded')).toBe('false')
    expect(document.activeElement).toBe(trigger)
  })

  it('opens the records panel above the drawer and leaves the drawer open on close', async () => {
    updateSupportThread(ACCOUNT, THREAD, { marked: true, mode: 'ai' })
    await mount()
    await openRulesDrawer()
    expect(stubLoad.records).not.toHaveBeenCalled()

    const openRecords = buttonByText(container, '打开自动记录')
    if (!openRecords)
      throw new Error('records entry did not render')
    await act(async () => {
      openRecords.click()
    })
    await settle()

    const records = container.querySelector<HTMLElement>('.records-panel-stub')
    expect(records).toBeTruthy()
    expect(records?.dataset.account).toBe(ACCOUNT)
    expect(stubLoad.records).toHaveBeenCalledTimes(1)
    // The drawer stays mounted underneath the panel.
    expect(container.querySelector('.rules-drawer-stub')).toBeTruthy()

    const closeRecords = buttonByText(container, '关闭自动记录')
    if (!closeRecords)
      throw new Error('records close did not render')
    await act(async () => {
      closeRecords.click()
    })
    await settle()

    expect(container.querySelector('.records-panel-stub')).toBeNull()
    expect(container.querySelector('.rules-drawer-stub')).toBeTruthy()
  })

  it('shows the takeover banner with both P0 phrases in each master state', async () => {
    await mount()

    const banner = container.querySelector<HTMLElement>('.support-auto-banner')
    if (!banner)
      throw new Error('auto banner did not render')
    expect(banner.getAttribute('role')).toBe('status')
    expect(banner.getAttribute('aria-live')).toBe('polite')
    expect(banner.dataset.autoMaster).toBe('off')
    expect(banner.textContent).toContain('自动接管已暂停')
    expect(banner.textContent).toContain('规则只保存、不生效')
    expect(banner.textContent).toContain('关闭页面后自动回复暂停')
    expect(banner.textContent).toContain('后台标签最坏约 15 秒延迟')

    await act(async () => {
      setMasterEnabled(ACCOUNT, true)
    })
    await settle()

    expect(banner.dataset.autoMaster).toBe('on')
    expect(banner.textContent).toContain('自动接管已开启')
    expect(banner.textContent).toContain('关闭页面后自动回复暂停')
    expect(banner.textContent).toContain('后台标签最坏约 15 秒延迟')
    expect(banner.textContent).not.toContain('规则只保存、不生效')

    // The stored switch is what drives the banner, not local component state.
    expect(getSupportRulesSnapshot(ACCOUNT).masterEnabled).toBe(true)
  })

  it('reads, shows and persists the per-thread override in the chat header', async () => {
    updateSupportThread(ACCOUNT, THREAD, { marked: true, mode: 'ai' })
    await mount()
    await selectThread()

    const select = container.querySelector<HTMLSelectElement>('.support-override-select')
    if (!select)
      throw new Error('override select did not render')
    expect(select.getAttribute('aria-label')).toBe('本会话自动回复覆盖')
    expect(select.value).toBe('follow')
    expect(container.querySelector('.support-override-badge')).toBeNull()

    // A seeded forced-off override shows up on the next render (review F5).
    await act(async () => {
      setThreadOverride(ACCOUNT, THREAD, 'off')
    })
    await settle()

    expect(select.value).toBe('off')
    const offBadge = container.querySelector<HTMLElement>('.support-override-badge[data-override="off"]')
    expect(offBadge?.textContent).toContain('自动回复已强制关闭')

    // Changing the select persists immediately and swaps the badge.
    await act(async () => {
      setSelectValue(select, 'on')
    })
    await settle()

    expect(threadOverrideFor(getSupportRulesSnapshot(ACCOUNT), THREAD)).toBe('on')
    const onBadge = container.querySelector<HTMLElement>('.support-override-badge[data-override="on"]')
    expect(onBadge?.textContent).toContain('自动回复强制开启')
    expect(container.querySelector('[data-override="off"]')).toBeNull()

    // 'follow' removes the entry again and hides the badge.
    await act(async () => {
      setSelectValue(select, 'follow')
    })
    await settle()

    expect(threadOverrideFor(getSupportRulesSnapshot(ACCOUNT), THREAD)).toBe('follow')
    expect(getSupportRulesSnapshot(ACCOUNT).threadOverrides[THREAD]).toBeUndefined()
    expect(container.querySelector('.support-override-badge')).toBeNull()
  })

  it('opens a read-only AI help dialog that deep-links to the store action', async () => {
    updateSupportThread(ACCOUNT, THREAD, { marked: true, mode: 'ai' })
    await mount()
    await openRulesDrawer()

    const help = buttonByText(container, '统一 AI 设置帮助')
    if (!help)
      throw new Error('AI settings link did not render')
    await act(async () => {
      help.click()
    })
    await settle()

    const dialog = document.querySelector<HTMLElement>('.support-ai-help')
    if (!dialog)
      throw new Error('AI help dialog did not render')
    expect(dialog.getAttribute('role')).toBe('dialog')
    expect(dialog.textContent).toContain('统一 AI 设置')
    expect(dialog.textContent).toContain('设置 → AI 设置')
    expect(dialog.textContent).toContain('模型服务地址')
    expect(dialog.textContent).toContain('模型列表')
    expect(dialog.textContent).toContain('推理强度')
    expect(dialog.textContent).toContain('自动回复、群聊自动回复和线索分析共用这个账号的同一份 AI 配置')
    // Read-only: the dialog owns no form control at all.
    expect(dialog.querySelectorAll('input, select, textarea')).toHaveLength(0)

    const cancel = buttonByText(dialog, '取消')
    if (!cancel)
      throw new Error('cancel action did not render')
    await act(async () => {
      cancel.click()
    })
    await settle()
    expect(document.querySelector('.support-ai-help')).toBeNull()
    expect(actionsSpy.openAiSettings).not.toHaveBeenCalled()

    await act(async () => {
      help.click()
    })
    await settle()
    const openSettings = buttonByText(document.body, '打开 AI 设置')
    if (!openSettings)
      throw new Error('open settings action did not render')
    await act(async () => {
      openSettings.click()
    })
    await settle()

    expect(actionsSpy.openAiSettings).toHaveBeenCalledTimes(1)
    expect(document.querySelector('.support-ai-help')).toBeNull()
    // Only the dialog closes; the drawer keeps its unsaved draft.
    expect(container.querySelector('.rules-drawer-stub')).toBeTruthy()
  })
})
