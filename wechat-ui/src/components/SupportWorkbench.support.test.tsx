// Workbench shell behaviour that depends on the AI configuration and on an
// uncertain send: an unconfigured account can still browse, but cannot draft,
// and a needs_review conversation offers no send or hand-back action.

import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { emitAiConfigChanged } from '../ai-config-events'
import { wechatApi, type AiConfig } from '../api'
import { initialState, store } from '../store/state'
import { emitSupportMessage, loadSupport, supportStorageKey, updateSupportThread } from '../support'
import en from '../i18n/dict/en/index'
import zh from '../i18n/dict/zh/index'
import { installDictionaries, setLocale } from '../i18n'
import { holdAnimationFrames, type AnimationFrames } from '../test/animation-frames'
import type { AccountSummary, Message, Thread } from '../types'
import SupportWorkbench from './SupportWorkbench'

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

const ACCOUNT = 'account-1'
const THREAD = 'thread-1'

/** Rounds the workbench is given to come to rest before the test is told it hung. */
const SETTLE_ROUNDS = 8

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

function setTextareaValue(element: HTMLTextAreaElement, value: string): void {
  const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')?.set
  setter?.call(element, value)
  element.dispatchEvent(new Event('input', { bubbles: true }))
}

describe('SupportWorkbench AI gating', () => {
  let root: Root | null = null
  let container: HTMLDivElement
  let frames: AnimationFrames

  beforeEach(() => {
    window.localStorage.clear()
    // The overlays hand focus moves to the next animation frame, so the frames
    // are held by the shared fixture and only `setTimeout`/`clearTimeout` are
    // faked — never `requestAnimationFrame`, which belongs to the fixture.
    // Nothing here waits on wall time.
    frames = holdAnimationFrames()
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] })
    store.setState(() => ({
      session: { ...initialState.session, account },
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
    frames.restore()
    vi.useRealTimers()
    vi.restoreAllMocks()
    setLocale('zh')
  })

  /**
   * Runs the deferred work to completion: the held animation frames (focus
   * moves, chat autoscroll) and one real event-loop turn of the fake clock per
   * round, so the mocked reads' promise chains settle. A committed update can
   * queue more frames, hence the rounds.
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

  it('refreshes the selected chat when a support message is committed', async () => {
    updateSupportThread(ACCOUNT, THREAD, { marked: true, mode: 'ai' })
    await mount()
    await selectThread()

    vi.mocked(wechatApi.listMessages).mockClear()
    const incoming: Message = {
      id: 'msg-new',
      accountId: ACCOUNT,
      threadId: THREAD,
      serverId: null,
      senderId: 'peer-1',
      type: 1,
      direction: 'incoming',
      body: '新消息内容',
      createdAt: '2026-01-01T00:00:00.000Z',
      version: 'v2',
    }
    vi.mocked(wechatApi.listMessages).mockResolvedValue({ items: [incoming] })

    await act(async () => {
      emitSupportMessage(ACCOUNT, THREAD)
    })
    await settle()

    expect(wechatApi.listMessages).toHaveBeenCalledWith(ACCOUNT, THREAD, 50)
    expect(container.textContent).toContain('新消息内容')

    // A message for another account or conversation does not refresh this one.
    vi.mocked(wechatApi.listMessages).mockClear()
    await act(async () => {
      emitSupportMessage('other-account', THREAD)
      emitSupportMessage(ACCOUNT, 'other-thread')
    })
    await settle()
    expect(wechatApi.listMessages).not.toHaveBeenCalled()
  })

  it('drives the failure summary from the structured kind in English', async () => {
    installDictionaries({ en, zh })
    setLocale('en')
    vi.mocked(wechatApi.getAiConfig).mockResolvedValue(config({
      baseUrl: 'https://api.example.com/v1',
      models: ['m'],
      model: 'm',
      keyConfigured: true,
    }))
    updateSupportThread(ACCOUNT, THREAD, {
      marked: true,
      mode: 'ai',
      draftState: 'failed',
      draftError: 'AI response timed out',
      draftFailure: 'timeout',
      pendingSince: Date.now(),
    })
    await mount()
    await selectThread()

    expect(container.textContent).toContain('AI response timed out · moved to an agent')
    expect(container.textContent).not.toContain('AI 生成失败 · 已转待人工')
    // Switching language does not change the structured decision.
    expect(loadSupport(ACCOUNT).threads[THREAD].draftFailure).toBe('timeout')
  })

  it('focuses the config drawer and returns focus to the config button on Escape', async () => {
    await mount()
    const configButton = container.querySelector<HTMLButtonElement>('.support-config-button')
    if (!configButton)
      throw new Error('config button did not render')

    await act(async () => {
      configButton.click()
    })
    await settle()

    const dialog = container.querySelector<HTMLElement>('[role="dialog"]')
    expect(dialog).toBeTruthy()
    expect(dialog?.contains(document.activeElement)).toBe(true)

    await act(async () => {
      document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }))
    })
    await settle()

    expect(container.querySelector('[role="dialog"]')).toBeNull()
    expect(document.activeElement).toBe(configButton)
  })

  it('deep-links the unconfigured banner to AI settings', async () => {
    await mount()

    const setup = buttonByText(container, '去配置')
    if (!setup)
      throw new Error('setup button did not render')

    await act(async () => {
      setup.click()
    })

    expect(store.getState().ui.settingsOpen).toBe(true)
    expect(store.getState().ui.settingsCategory).toBe('ai')
    // The banner opens the settings modal, not the prompt drawer.
    expect(container.querySelector('[role="dialog"]')).toBeNull()
  })

  it('edits only the local prompt in the drawer and links to AI settings', async () => {
    const saveConfig = vi.spyOn(wechatApi, 'saveAiConfig')
    await mount()
    const configButton = container.querySelector<HTMLButtonElement>('.support-config-button')
    if (!configButton)
      throw new Error('config button did not render')

    await act(async () => {
      configButton.click()
    })
    await settle()

    const dialog = container.querySelector<HTMLElement>('[role="dialog"]')
    if (!dialog)
      throw new Error('prompt drawer did not render')
    expect(dialog.textContent).toContain('客服提示词')
    expect(dialog.textContent).toContain('提示词只存在本机这个浏览器。')
    // Provider fields and the old save action are gone; only the prompt is editable.
    expect(dialog.querySelector('input')).toBeNull()
    expect(dialog.textContent).not.toContain('服务地址')
    expect(dialog.textContent).not.toContain('API Key')
    expect(dialog.textContent).not.toContain('模型')
    expect(dialog.textContent).not.toContain('拉取')
    expect(dialog.textContent).not.toContain('保存配置')

    const textarea = dialog.querySelector<HTMLTextAreaElement>('textarea')
    if (!textarea)
      throw new Error('prompt field did not render')
    await act(async () => {
      setTextareaValue(textarea, '新的客服提示词')
    })

    // Typing writes the local support store immediately, never the daemon.
    expect(saveConfig).not.toHaveBeenCalled()
    expect(loadSupport(ACCOUNT).defaultPrompt).toBe('新的客服提示词')
    expect(window.localStorage.getItem(supportStorageKey(ACCOUNT))).toContain('新的客服提示词')

    const aiSettings = buttonByText(dialog, '去 AI 设置')
    if (!aiSettings)
      throw new Error('AI settings link did not render')
    await act(async () => {
      aiSettings.click()
    })
    await settle()

    expect(container.querySelector('[role="dialog"]')).toBeNull()
    expect(store.getState().ui.settingsOpen).toBe(true)
    expect(store.getState().ui.settingsCategory).toBe('ai')
    // Closing the drawer returns focus before the settings modal takes over.
    expect(document.activeElement).toBe(configButton)
  })

  it('reloads this account configuration when another panel saves it', async () => {
    await mount()

    vi.mocked(wechatApi.getAiConfig).mockClear()
    await act(async () => {
      emitAiConfigChanged(ACCOUNT)
    })
    await settle()
    expect(wechatApi.getAiConfig).toHaveBeenCalledWith(ACCOUNT)

    vi.mocked(wechatApi.getAiConfig).mockClear()
    await act(async () => {
      emitAiConfigChanged('other-account')
    })
    await settle()
    expect(wechatApi.getAiConfig).not.toHaveBeenCalled()
  })
})