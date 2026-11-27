// The AI chat page is a reader and a model picker only: provider editing lives
// in Settings → AI settings. These tests cover the four deep-link entries, the
// absence of the old provider form, the structured unconfigured error, the
// model write-back body and the refresh subscription.

import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { emitAiConfigChanged, subscribeAiConfigChanged } from '../ai-config-events'
import { wechatApi, type AiConfig } from '../api'
import { initialState, store } from '../store/state'
import type { AccountSummary } from '../types'
import AiChatPanel from './AiChatPanel'

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

const ACCOUNT = 'account-1'
const OTHER_ACCOUNT = 'account-2'

const account: AccountSummary = {
  id: ACCOUNT,
  alias: null,
  authenticated: true,
  connection: 'connected',
  ownUsername: 'wxid_self',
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

function resetStore(): void {
  store.setState(() => ({
    session: { ...initialState.session, account, selfName: '阿陶' },
    threads: { ...initialState.threads, contactNames: new Map(), friendNames: new Set(), readAt: {}, isNarrow: false },
    messages: { ...initialState.messages, mediaByMessage: {}, attachments: [], searchResults: [] },
    ui: { ...initialState.ui, toasts: [], settingsOpen: false, settingsCategory: null },
  }))
}

function setTextareaValue(element: HTMLTextAreaElement, value: string): void {
  const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')?.set
  setter?.call(element, value)
  element.dispatchEvent(new Event('input', { bubbles: true }))
}

describe('AiChatPanel provider entries', () => {
  let root: Root | null = null
  let container: HTMLDivElement
  const disposers: Array<() => void> = []

  beforeEach(() => {
    window.localStorage.clear()
    resetStore()
    container = document.createElement('div')
    document.body.appendChild(container)
    vi.spyOn(wechatApi, 'getAiConfig').mockResolvedValue(config())
    vi.spyOn(wechatApi, 'saveAiConfig').mockResolvedValue({ updatedAt: 1 })
    vi.spyOn(wechatApi, 'refreshAiModels').mockResolvedValue({ models: [] })
  })

  afterEach(() => {
    if (root)
      act(() => root?.unmount())
    root = null
    for (const dispose of disposers.splice(0))
      dispose()
    container.remove()
    vi.restoreAllMocks()
    window.localStorage.clear()
    resetStore()
  })

  async function flush(): Promise<void> {
    // The deferred work here is the mocked API promise chain and the React
    // effects it schedules; draining microtasks under `act` settles both
    // without yielding to the wall clock.
    await act(async () => {
      await Promise.resolve()
    })
  }

  async function mount(): Promise<void> {
    root = createRoot(container)
    await act(async () => {
      root?.render(<AiChatPanel account={account} />)
    })
    await flush()
  }

  async function click(element: HTMLElement | null): Promise<void> {
    if (!element)
      throw new Error('click target missing')
    await act(async () => {
      element.click()
    })
    await flush()
  }

  function buttonByText(text: string, scope: ParentNode = container): HTMLButtonElement {
    const match = Array.from(scope.querySelectorAll('button'))
      .find(button => (button.textContent ?? '').trim() === text)
    if (!match)
      throw new Error(`missing button: ${text}`)
    return match
  }

  function expectDeepLink(): void {
    expect(store.getState().ui.settingsOpen).toBe(true)
    expect(store.getState().ui.settingsCategory).toBe('ai')
  }

  it('opens AI settings from the header gear', async () => {
    await mount()
    const gear = container.querySelector<HTMLButtonElement>('button[title="AI 设置"]')
    expect(gear).toBeTruthy()

    await click(gear)

    expectDeepLink()
  })

  it('opens AI settings from the model picker entry', async () => {
    vi.mocked(wechatApi.getAiConfig).mockResolvedValue(config({
      baseUrl: 'https://api.example/v1',
      models: ['m1'],
      model: 'm1',
      keyConfigured: true,
    }))
    await mount()

    await click(container.querySelector<HTMLButtonElement>('.ai-model-pill'))
    expect(container.querySelector('.ai-picker')).toBeTruthy()

    await click(container.querySelector<HTMLButtonElement>('.ai-picker-add'))

    expectDeepLink()
    expect(container.querySelector('.ai-picker')).toBeNull()
  })

  it('opens AI settings from the empty-state button', async () => {
    await mount()
    expect(container.textContent).toContain('发送前请先配置 OpenAI 兼容的服务地址、API Key 与模型。')

    const empty = container.querySelector<HTMLElement>('.ai-empty')
    expect(empty).toBeTruthy()
    await click(buttonByText('去 AI 设置', empty!))

    expectDeepLink()
  })

  it('opens AI settings from the unconfigured send error row', async () => {
    await mount()
    const input = container.querySelector<HTMLTextAreaElement>('.ai-input')
    expect(input).toBeTruthy()
    await act(async () => {
      setTextareaValue(input!, 'hello')
    })
    await flush()

    await click(container.querySelector<HTMLButtonElement>('.ai-send'))

    const errorRow = container.querySelector<HTMLElement>('.ai-error')
    expect(errorRow).toBeTruthy()
    expect(errorRow?.textContent).toContain('请先到左下角 设置 → AI 设置，配置服务地址、API Key 和模型。')
    const go = buttonByText('去 AI 设置', errorRow!)
    expect(go).toBeTruthy()

    await click(go)

    expectDeepLink()
  })

  it('does not render the old provider form anywhere on the page', async () => {
    await mount()

    expect(container.querySelector('input')).toBeNull()
    expect(container.querySelector('.ai-settings')).toBeNull()
    expect(container.querySelector('.ai-settings-backdrop')).toBeNull()
    expect(container.textContent).not.toContain('服务地址（OpenAI 兼容 base URL）')
    expect(container.textContent).not.toContain('模型列表')
    expect(container.textContent).not.toContain('从服务拉取')
    expect(container.textContent).not.toContain('当前模型')
  })

  it('shows no go-to-settings button for an unrelated load error', async () => {
    // Only the structured configError flag renders the entry; error text alone
    // must never be classified.
    vi.mocked(wechatApi.getAiConfig).mockRejectedValue(new Error('offline'))
    await mount()

    const errorRow = container.querySelector<HTMLElement>('.ai-error')
    expect(errorRow).toBeTruthy()
    expect(errorRow?.textContent).toContain('offline')
    expect(Array.from(errorRow!.querySelectorAll('button'))).toHaveLength(0)
  })

  it('writes the selected model with the existing request body', async () => {
    vi.mocked(wechatApi.getAiConfig).mockResolvedValue(config({
      baseUrl: 'https://api.example/v1',
      models: ['m1', 'm2'],
      model: 'm1',
      reasoning: '',
      keyConfigured: true,
    }))
    const changed = vi.fn()
    disposers.push(subscribeAiConfigChanged(changed))
    await mount()

    await click(container.querySelector<HTMLButtonElement>('.ai-model-pill'))
    const m2 = Array.from(container.querySelectorAll<HTMLButtonElement>('.ai-picker-model'))
      .find(button => (button.textContent ?? '').includes('m2'))
    await click(m2 ?? null)

    expect(wechatApi.saveAiConfig).toHaveBeenCalledTimes(1)
    const [accountId, payload] = vi.mocked(wechatApi.saveAiConfig).mock.calls[0]
    expect(accountId).toBe(ACCOUNT)
    expect(payload).toEqual({
      baseUrl: 'https://api.example/v1',
      models: ['m1', 'm2'],
      model: 'm2',
      reasoning: '',
    })
    expect('apiKey' in payload).toBe(false)
    expect(changed).toHaveBeenCalledWith(ACCOUNT)
  })

  it('re-reads the config only when the event names the current account', async () => {
    vi.mocked(wechatApi.getAiConfig)
      .mockResolvedValueOnce(config({
        baseUrl: 'https://api.example/v1',
        models: ['m1'],
        model: 'm1',
        keyConfigured: true,
      }))
      .mockResolvedValue(config({
        baseUrl: 'https://api.example/v1',
        models: ['m2'],
        model: 'm2',
        keyConfigured: true,
      }))
    await mount()
    expect(wechatApi.getAiConfig).toHaveBeenCalledTimes(1)

    await act(async () => {
      emitAiConfigChanged(ACCOUNT)
    })
    await flush()

    expect(wechatApi.getAiConfig).toHaveBeenCalledTimes(2)
    expect(wechatApi.getAiConfig).toHaveBeenLastCalledWith(ACCOUNT)
    expect(container.textContent).toContain('m2')

    await act(async () => {
      emitAiConfigChanged(OTHER_ACCOUNT)
    })
    await flush()

    expect(wechatApi.getAiConfig).toHaveBeenCalledTimes(2)
  })
})