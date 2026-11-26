// Workbench shell behaviour that depends on the AI configuration and on an
// uncertain send: an unconfigured account can still browse, but cannot draft,
// and a needs_review conversation offers no send or hand-back action.

import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { wechatApi, type AiConfig } from '../api'
import { initialState, store } from '../store/state'
import { loadSupport, updateSupportThread } from '../support'
import type { AccountSummary, Thread } from '../types'
import SupportWorkbench from './SupportWorkbench'

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

const ACCOUNT = 'account-1'
const THREAD = 'thread-1'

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

function buttonByText(container: HTMLElement, text: string): HTMLButtonElement | undefined {
  return Array.from(container.querySelectorAll('button'))
    .find(button => (button.textContent ?? '').includes(text)) as HTMLButtonElement | undefined
}

describe('SupportWorkbench AI gating', () => {
  let root: Root | null = null
  let container: HTMLDivElement

  beforeEach(() => {
    window.localStorage.clear()
    store.setState(() => ({
      session: { ...initialState.session },
      threads: { ...initialState.threads, items: [thread], isNarrow: false },
      messages: { ...initialState.messages, mediaByMessage: {}, attachments: [], searchResults: [] },
      ui: { ...initialState.ui, toasts: [] },
    }))
    vi.spyOn(wechatApi, 'getAiConfig').mockResolvedValue(config())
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
    vi.restoreAllMocks()
  })

  async function mount(): Promise<void> {
    root = createRoot(container)
    await act(async () => {
      root?.render(<SupportWorkbench account={account} />)
    })
    await act(async () => {
      await Promise.resolve()
    })
  }

  async function selectThread(): Promise<void> {
    const row = container.querySelector<HTMLButtonElement>('.support-row')
    if (!row)
      throw new Error('support row did not render')
    await act(async () => {
      row.click()
    })
    await act(async () => {
      await Promise.resolve()
    })
  }

  it('shows the unconfigured banner and disables draft generation', async () => {
    updateSupportThread(ACCOUNT, THREAD, { marked: true, mode: 'ai' })
    await mount()
    await selectThread()

    expect(container.textContent).toContain('未配置 AI 服务')
    expect(buttonByText(container, '去配置')).toBeTruthy()

    const generate = buttonByText(container, '生成草稿')
    expect(generate).toBeTruthy()
    expect(generate?.disabled).toBe(true)
  })

  it('needs_review hides send, keeps the record action and blocks handing back', async () => {
    vi.mocked(wechatApi.getAiConfig).mockResolvedValue(config({
      baseUrl: 'https://api.example.com/v1',
      models: ['m'],
      model: 'm',
      keyConfigured: true,
    }))
    updateSupportThread(ACCOUNT, THREAD, {
      marked: true,
      mode: 'human',
      draft: '待确认的回复',
      draftState: 'needs_review',
      draftError: '发送结果待确认，请检查聊天记录',
    })
    await mount()
    await selectThread()

    expect(buttonByText(container, '查看聊天记录')).toBeTruthy()
    expect(buttonByText(container, '发送')).toBeUndefined()

    // The stored record alone still renders the amber send bubble, so the
    // record action has a real target after a reload.
    const bubble = container.querySelector<HTMLElement>('.support-send-bubble[data-msgstate="needs-review"]')
    expect(bubble).toBeTruthy()
    expect(bubble?.textContent).toContain('待确认的回复')

    const handBack = buttonByText(container, '交还 AI')
    expect(handBack).toBeTruthy()
    expect(handBack?.disabled).toBe(true)
    expect(handBack?.getAttribute('title')).toContain('发送结果待确认')
  })

  it('recovers an abandoned generation instead of leaving streaming locked', async () => {
    vi.mocked(wechatApi.getAiConfig).mockResolvedValue(config({
      baseUrl: 'https://api.example.com/v1',
      models: ['m'],
      model: 'm',
      keyConfigured: true,
    }))
    updateSupportThread(ACCOUNT, THREAD, {
      marked: true,
      mode: 'ai',
      draft: '部分文本',
      draftState: 'streaming',
      pendingSince: null,
    })
    await mount()
    await selectThread()

    const record = loadSupport(ACCOUNT).threads[THREAD]
    expect(record.draftState).toBe('stopped')
    expect(record.draft).toBe('部分文本')
    expect(record.pendingSince).not.toBeNull()

    expect(buttonByText(container, '停止')).toBeUndefined()
    const regenerate = buttonByText(container, '重新生成')
    expect(regenerate).toBeTruthy()
    expect(regenerate?.disabled).toBe(false)
  })
})