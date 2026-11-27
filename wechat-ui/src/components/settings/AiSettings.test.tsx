// AI settings form: the single place that reads and writes the current
// account's model provider. These tests cover the save/pull request bodies,
// the current-model fallback, account switching, and the no-write close paths.

import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi, type Mock } from 'vitest'
import { subscribeAiConfigChanged } from '../../ai-config-events'
import { wechatApi, type AiConfig } from '../../api'
import { initialState, setSession, store } from '../../store/state'
import { holdAnimationFrames, type AnimationFrames } from '../../test/animation-frames'
import type { AccountSummary } from '../../types'
import AiSettings from './AiSettings'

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

const otherAccount: AccountSummary = {
  ...account,
  id: OTHER_ACCOUNT,
  ownUsername: 'wxid_other',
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

function resetStore(patch: { account?: AccountSummary, selfName?: string } = {}): void {
  store.setState(() => ({
    session: {
      ...initialState.session,
      account: patch.account === undefined ? account : patch.account,
      selfName: patch.selfName ?? '阿陶',
    },
    threads: { ...initialState.threads, contactNames: new Map(), friendNames: new Set(), readAt: {} },
    messages: { ...initialState.messages, mediaByMessage: {}, attachments: [], searchResults: [] },
    ui: { ...initialState.ui, toasts: [] },
  }))
}

/** Set a controlled input value the way a browser would. */
function setInputValue(element: HTMLInputElement, value: string): void {
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')?.set
  setter?.call(element, value)
  element.dispatchEvent(new Event('input', { bubbles: true }))
}

describe('AiSettings', () => {
  let root: Root | null = null
  let container: HTMLDivElement
  let onClose: Mock<() => void>
  let frames: AnimationFrames
  const disposers: Array<() => void> = []

  beforeEach(() => {
    resetStore()
    container = document.createElement('div')
    document.body.appendChild(container)
    // The form defers its mount-time focus by one animation frame; holding the
    // frames lets each test run that frame exactly when it asserts about it.
    frames = holdAnimationFrames()
    // Only the timer functions are faked, so `flush()` below can hand the event
    // loop over without burning wall clock. No test here waits on real time.
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] })
    onClose = vi.fn<() => void>()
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
    frames.restore()
    vi.useRealTimers()
    vi.restoreAllMocks()
    resetStore()
  })

  async function flush(): Promise<void> {
    // A single event-loop turn under the fake clock: the mocked reads' promise
    // chains settle without waiting on wall time, and it is not frame-related.
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0)
    })
  }

  async function mount(): Promise<void> {
    root = createRoot(container)
    await act(async () => {
      root?.render(
        <div role="dialog">
          <AiSettings onClose={onClose} />
        </div>,
      )
    })
    await flush()
  }

  function fieldInput(selector: string): HTMLInputElement {
    const element = container.querySelector<HTMLInputElement>(selector)
    if (!element)
      throw new Error(`missing input: ${selector}`)
    return element
  }

  function selects(): HTMLSelectElement[] {
    return Array.from(container.querySelectorAll<HTMLSelectElement>('.ai-field select'))
  }

  function buttonByText(text: string): HTMLButtonElement {
    const match = Array.from(container.querySelectorAll('button'))
      .find(button => (button.textContent ?? '').trim() === text)
    if (!match)
      throw new Error(`missing button: ${text}`)
    return match
  }

  function modelTags(): string[] {
    return Array.from(container.querySelectorAll('.ai-model-tag'))
      .map(tag => (tag.firstChild?.textContent ?? '').trim())
  }

  async function click(element: HTMLElement): Promise<void> {
    await act(async () => {
      element.click()
    })
    await flush()
  }

  it('loads the account config into the form and shows the account name', async () => {
    vi.mocked(wechatApi.getAiConfig).mockResolvedValue(config({
      baseUrl: 'https://api.example/v1',
      models: ['m1', 'm2'],
      model: 'm2',
      reasoning: 'high',
      keyConfigured: true,
    }))

    await mount()

    expect(container.textContent).toContain('只写入当前微信账号「阿陶」')
    expect(container.textContent).toContain('（已配置，留空保持不变）')
    expect(fieldInput('.ai-field input[type="text"]').value).toBe('https://api.example/v1')
    const apiKey = fieldInput('input[type="password"]')
    expect(apiKey.value).toBe('')
    expect(apiKey.placeholder).toBe('••••••••')
    expect(modelTags()).toEqual(['m1', 'm2'])
    expect(selects()[0].value).toBe('m2')
    expect(selects()[1].value).toBe('high')
    expect(wechatApi.getAiConfig).toHaveBeenCalledWith(ACCOUNT)
  })

  it('falls back to the WeChat label when the account has no nickname', async () => {
    resetStore({ selfName: '' })
    await mount()

    expect(container.textContent).toContain('只写入当前微信账号「微信」')
  })

  it('disables save while the address is blank and pulling needs an address', async () => {
    vi.mocked(wechatApi.getAiConfig).mockResolvedValue(config({
      baseUrl: '   ',
      models: ['m1'],
      model: 'm1',
    }))

    await mount()

    expect(buttonByText('保存').disabled).toBe(true)
    expect(buttonByText('从服务拉取').disabled).toBe(true)
  })

  it('disables save with an empty model list but still allows pulling', async () => {
    vi.mocked(wechatApi.getAiConfig).mockResolvedValue(config({
      baseUrl: 'https://api.example/v1',
      models: [],
    }))

    await mount()

    expect(buttonByText('保存').disabled).toBe(true)
    expect(buttonByText('从服务拉取').disabled).toBe(false)
    expect(container.textContent).toContain('（列表为空）')
  })

  it('omits apiKey from the request when the key field is left empty', async () => {
    vi.mocked(wechatApi.getAiConfig).mockResolvedValue(config({
      baseUrl: 'https://api.example/v1',
      models: ['m1', 'm2'],
      model: 'm2',
      keyConfigured: true,
    }))
    const changed = vi.fn()
    disposers.push(subscribeAiConfigChanged(changed))

    await mount()
    await click(buttonByText('保存'))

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
    // Saved values are re-read so the "configured" label is current.
    expect(wechatApi.getAiConfig).toHaveBeenCalledTimes(2)
    expect(changed).toHaveBeenCalledWith(ACCOUNT)
    expect(container.textContent).toContain('已保存。')
    expect(fieldInput('input[type="password"]').value).toBe('')
  })

  it('sends a typed key trimmed and never keeps it in the field afterwards', async () => {
    vi.mocked(wechatApi.getAiConfig).mockResolvedValue(config({
      baseUrl: 'https://api.example/v1',
      models: ['m1'],
      model: 'm1',
    }))

    await mount()
    const apiKey = fieldInput('input[type="password"]')
    await act(async () => {
      setInputValue(apiKey, '  sk-new  ')
    })
    await click(buttonByText('保存'))

    const [, payload] = vi.mocked(wechatApi.saveAiConfig).mock.calls[0]
    expect(payload.apiKey).toBe('sk-new')
    expect(fieldInput('input[type="password"]').value).toBe('')
  })

  it('keeps a current model that is not in the list when saving', async () => {
    vi.mocked(wechatApi.getAiConfig).mockResolvedValue(config({
      baseUrl: 'https://api.example/v1',
      models: ['m1'],
      model: 'outside',
    }))

    await mount()

    const current = selects()[0]
    expect(current.value).toBe('outside')
    expect(current.selectedOptions[0]?.textContent).toBe('outside（不在列表）')

    await click(buttonByText('保存'))

    const [, payload] = vi.mocked(wechatApi.saveAiConfig).mock.calls[0]
    expect(payload.model).toBe('outside')
  })

  it('falls back to the first model when the current one is removed', async () => {
    vi.mocked(wechatApi.getAiConfig).mockResolvedValue(config({
      baseUrl: 'https://api.example/v1',
      models: ['m1', 'm2'],
      model: 'm1',
    }))

    await mount()
    await click(container.querySelector<HTMLButtonElement>('.ai-model-tag button')!)

    expect(modelTags()).toEqual(['m2'])
    expect(selects()[0].value).toBe('m2')

    await click(container.querySelector<HTMLButtonElement>('.ai-model-tag button')!)

    expect(modelTags()).toEqual([])
    expect(selects()[0].value).toBe('')
    expect(container.textContent).toContain('（列表为空）')
    expect(buttonByText('保存').disabled).toBe(true)
  })

  it('pulls models by saving the form first and does not re-read the config', async () => {
    vi.mocked(wechatApi.getAiConfig).mockResolvedValue(config({
      baseUrl: 'https://api.example/v1',
      models: ['old'],
      model: 'old',
    }))
    vi.mocked(wechatApi.refreshAiModels).mockResolvedValue({ models: ['new1', 'new2'] })
    const changed = vi.fn()
    disposers.push(subscribeAiConfigChanged(changed))

    await mount()
    await click(buttonByText('从服务拉取'))

    expect(wechatApi.saveAiConfig).toHaveBeenCalledTimes(1)
    expect(wechatApi.refreshAiModels).toHaveBeenCalledTimes(1)
    expect(vi.mocked(wechatApi.saveAiConfig).mock.invocationCallOrder[0])
      .toBeLessThan(vi.mocked(wechatApi.refreshAiModels).mock.invocationCallOrder[0])
    const [, payload] = vi.mocked(wechatApi.saveAiConfig).mock.calls[0]
    expect(payload.model).toBe('old')
    // Pulling only fills the form; there is no config read afterwards.
    expect(wechatApi.getAiConfig).toHaveBeenCalledTimes(1)
    expect(modelTags()).toEqual(['new1', 'new2'])
    expect(selects()[0].value).toBe('new1')
    expect(container.textContent).toContain('已拉取 2 个模型。')
    expect(container.textContent)
      .toContain('拉取前已按当前表单保存一次；拉取到的新列表尚未保存，再点「保存」才写入。')
    expect(changed).toHaveBeenCalledWith(ACCOUNT)
  })

  it('disables save, pull and cancel for the whole pull', async () => {
    vi.mocked(wechatApi.getAiConfig).mockResolvedValue(config({
      baseUrl: 'https://api.example/v1',
      models: ['m1'],
      model: 'm1',
    }))
    let resolvePull: (value: { models: string[] }) => void = () => undefined
    vi.mocked(wechatApi.refreshAiModels).mockReturnValue(new Promise((resolve) => {
      resolvePull = resolve
    }))

    await mount()
    const save = buttonByText('保存')
    const pull = buttonByText('从服务拉取')
    const cancel = buttonByText('取消')

    await act(async () => {
      pull.click()
    })
    await flush()

    expect(save.disabled).toBe(true)
    expect(pull.disabled).toBe(true)
    expect(cancel.disabled).toBe(true)
    expect(container.textContent)
      .toContain('拉取前已按当前表单保存一次（地址、Key、当前模型、思考程度与当时的列表）。拉取结果只进表单，再点「保存」才把新列表写入。')

    await act(async () => {
      resolvePull({ models: ['n1'] })
    })
    await flush()

    expect(save.disabled).toBe(false)
    expect(cancel.disabled).toBe(false)
  })

  it('keeps the form list empty when the service returns no models', async () => {
    vi.mocked(wechatApi.getAiConfig).mockResolvedValue(config({
      baseUrl: 'https://api.example/v1',
      models: [],
    }))
    vi.mocked(wechatApi.refreshAiModels).mockResolvedValue({ models: [] })

    await mount()
    await click(buttonByText('从服务拉取'))

    expect(container.textContent).toContain('服务未返回模型列表，可手动添加。')
    expect(container.textContent).toContain('拉取前那次保存已生效；表单列表仍未保存。')
    expect(modelTags()).toEqual([])
    expect(buttonByText('保存').disabled).toBe(true)
  })

  it('discards unsaved edits and reloads when the account id changes', async () => {
    vi.mocked(wechatApi.getAiConfig).mockImplementation(async (accountId: string) => (
      accountId === ACCOUNT
        ? config({ baseUrl: 'https://a.example/v1', models: ['a'], model: 'a' })
        : config({ baseUrl: 'https://b.example/v1', models: ['b'], model: 'b' })
    ))

    await mount()
    const baseUrl = fieldInput('.ai-field input[type="text"]')
    await act(async () => {
      setInputValue(baseUrl, 'https://edited.example/v1')
    })

    await act(async () => {
      setSession({ account: otherAccount, selfName: '小周' })
    })
    await flush()

    expect(container.textContent).toContain('只写入当前微信账号「小周」')
    expect(fieldInput('.ai-field input[type="text"]').value).toBe('https://b.example/v1')
    expect(container.textContent).toContain('已切换微信账号，未保存的修改已丢弃。')
    expect(wechatApi.getAiConfig).toHaveBeenLastCalledWith(OTHER_ACCOUNT)
  })

  it('does not reset the form when only the nickname changes', async () => {
    vi.mocked(wechatApi.getAiConfig).mockResolvedValue(config({
      baseUrl: 'https://api.example/v1',
      models: ['m1'],
      model: 'm1',
    }))

    await mount()
    const baseUrl = fieldInput('.ai-field input[type="text"]')
    await act(async () => {
      setInputValue(baseUrl, 'https://edited.example/v1')
    })

    await act(async () => {
      setSession({ selfName: '新昵称' })
    })
    await flush()

    expect(container.textContent).toContain('只写入当前微信账号「新昵称」')
    expect(fieldInput('.ai-field input[type="text"]').value).toBe('https://edited.example/v1')
    expect(wechatApi.getAiConfig).toHaveBeenCalledTimes(1)
  })

  it('closes without a request from cancel and Escape', async () => {
    vi.mocked(wechatApi.getAiConfig).mockResolvedValue(config({
      baseUrl: 'https://api.example/v1',
      models: ['m1'],
      model: 'm1',
    }))

    await mount()
    const baseUrl = fieldInput('.ai-field input[type="text"]')
    await act(async () => {
      setInputValue(baseUrl, 'https://edited.example/v1')
    })
    await click(buttonByText('取消'))

    expect(onClose).toHaveBeenCalledTimes(1)
    expect(wechatApi.saveAiConfig).not.toHaveBeenCalled()

    await act(async () => {
      document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }))
    })
    expect(onClose).toHaveBeenCalledTimes(2)
    expect(wechatApi.saveAiConfig).not.toHaveBeenCalled()
  })

  it('does not write when unmounted after editing', async () => {
    await mount()
    const baseUrl = fieldInput('.ai-field input[type="text"]')
    await act(async () => {
      setInputValue(baseUrl, 'https://edited.example/v1')
    })

    await act(async () => {
      root?.unmount()
    })
    root = null

    expect(wechatApi.saveAiConfig).not.toHaveBeenCalled()
  })

  it('shows a load error and retries', async () => {
    vi.mocked(wechatApi.getAiConfig)
      .mockRejectedValueOnce(new Error('offline'))
      .mockResolvedValueOnce(config({
        baseUrl: 'https://api.example/v1',
        models: ['m1'],
        model: 'm1',
      }))

    await mount()

    expect(container.textContent).toContain('AI 配置读取失败。')
    await click(buttonByText('重试'))

    expect(fieldInput('.ai-field input[type="text"]').value).toBe('https://api.example/v1')
    expect(container.textContent).not.toContain('AI 配置读取失败。')
  })

  it('focuses the form container when it mounts', async () => {
    await mount()
    // Run the held mount-time focus frame instead of waiting for a real paint.
    await act(async () => {
      frames.drain()
    })

    expect(document.activeElement).toBe(container.querySelector('.ai-settings-form'))
  })

  it('wraps Tab focus inside the category dialog', async () => {
    vi.mocked(wechatApi.getAiConfig).mockResolvedValue(config({
      baseUrl: 'https://api.example/v1',
      models: ['m1'],
      model: 'm1',
    }))
    await mount()
    // Run the held mount-time focus frame so its focus lands before the test
    // moves focus itself.
    await act(async () => {
      frames.drain()
    })

    const focusable = Array.from(container.querySelectorAll<HTMLElement>(
      'button:not([disabled]), [href], input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])',
    ))
    const first = focusable[0]
    const last = focusable[focusable.length - 1]
    expect(last).toBe(buttonByText('保存'))

    last.focus()
    await act(async () => {
      document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Tab', bubbles: true }))
    })
    expect(document.activeElement).toBe(first)

    first.focus()
    await act(async () => {
      document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Tab', shiftKey: true, bubbles: true }))
    })
    expect(document.activeElement).toBe(last)
  })
})
