// The settings directory and the AI deep-link contract: the sixth row, the
// category modal opened from the store, cleanup when another category or the
// close button is used, focus returning to the AI row, and the fact that both
// layers are rendered at document.body so that hiding the rail on a phone
// cannot hide them with it.

import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi, type Mock } from 'vitest'
import { wechatApi, type AiConfig } from '../../api'
import { openAiSettings } from '../../store/actions'
import { initialState, store } from '../../store/state'
import type { AccountSummary, AccountSettings } from '../../types'
import SettingsPanel from './SettingsPanel'

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

const ACCOUNT = 'account-1'

const account: AccountSummary = {
  id: ACCOUNT,
  alias: null,
  authenticated: true,
  connection: 'connected',
  ownUsername: 'wxid_self',
}

const settings: AccountSettings = {
  autoDownloadMaxBytes: 0,
  proactiveCache: { image: true, sticker: true, file: true, video: true, voice: true },
}

const aiConfig: AiConfig = {
  baseUrl: 'https://api.example/v1',
  models: ['m1'],
  model: 'm1',
  reasoning: '',
  keyConfigured: true,
  updatedAt: null,
}

function resetStore(settingsCategory: 'ai' | null = null, isNarrow = false): void {
  store.setState(() => ({
    session: { ...initialState.session, account, selfName: '阿陶' },
    threads: { ...initialState.threads, isNarrow, contactNames: new Map(), friendNames: new Set(), readAt: {} },
    messages: { ...initialState.messages, mediaByMessage: {}, attachments: [], searchResults: [] },
    ui: { ...initialState.ui, toasts: [], settingsOpen: true, settingsCategory },
  }))
}

function setInputValue(element: HTMLInputElement, value: string): void {
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')?.set
  setter?.call(element, value)
  element.dispatchEvent(new Event('input', { bubbles: true }))
}

describe('SettingsPanel AI category', () => {
  let root: Root | null = null
  let container: HTMLDivElement
  let onClose: Mock<() => void>

  beforeEach(() => {
    resetStore()
    container = document.createElement('div')
    document.body.appendChild(container)
    onClose = vi.fn<() => void>()
    vi.spyOn(wechatApi, 'getAccountSettings').mockResolvedValue(settings)
    vi.spyOn(wechatApi, 'getAiConfig').mockResolvedValue(aiConfig)
    vi.spyOn(wechatApi, 'saveAiConfig').mockResolvedValue({ updatedAt: 1 })
    vi.spyOn(wechatApi, 'refreshAiModels').mockResolvedValue({ models: [] })
  })

  afterEach(() => {
    if (root)
      act(() => root?.unmount())
    root = null
    container.remove()
    // Portaled layers must go with the panel; a leftover node would let a later
    // test match two directories.
    document.querySelectorAll('.settings-popover, .settings-overlay').forEach(node => node.remove())
    vi.restoreAllMocks()
    resetStore()
  })

  async function flush(): Promise<void> {
    await act(async () => {
      await new Promise(resolve => setTimeout(resolve, 0))
    })
  }

  /** Waits past the leave transition so a closed layer is really gone. */
  async function settle(): Promise<void> {
    await act(async () => {
      await new Promise(resolve => setTimeout(resolve, 200))
    })
  }

  async function mount(): Promise<void> {
    root = createRoot(container)
    await act(async () => {
      root?.render(<SettingsPanel open onClose={onClose} />)
    })
    await flush()
  }

  /**
   * Mounts the panel the way AppRail does on a phone with an open conversation:
   * inside `.app-rail`, which the stylesheet hides (`display: none`) at that
   * width. Anything rendered as a rail child is invisible there.
   */
  async function mountInHiddenRail(): Promise<void> {
    container.className = 'app-rail'
    container.style.display = 'none'
    await mount()
  }

  /** The panel portals its layers, so they are looked up from the body. */
  function inBody<T extends Element>(selector: string): T | null {
    return document.body.querySelector<T>(selector)
  }

  function directoryRow(text: string): HTMLButtonElement {
    const row = Array.from(document.body.querySelectorAll<HTMLButtonElement>('.directory-row'))
      .find(button => (button.textContent ?? '').includes(text))
    if (!row)
      throw new Error(`missing directory row: ${text}`)
    return row
  }

  it('adds AI settings as the sixth directory category', async () => {
    await mount()

    const rows = Array.from(document.body.querySelectorAll('.directory-row'))
    expect(rows).toHaveLength(6)
    const aiRow = rows[rows.length - 1]
    expect(aiRow.textContent).toContain('AI 设置')
    expect(aiRow.textContent).toContain('当前微信账号的模型供应商')
  })

  it('opens the AI modal directly from the deep-link state', async () => {
    resetStore('ai')
    await mount()

    expect(inBody('.ai-settings-form')).toBeTruthy()
    expect(wechatApi.getAiConfig).toHaveBeenCalledWith(ACCOUNT)
    // The directory stays visible behind the modal.
    expect(inBody('.settings-directory')).toBeTruthy()
  })

  it('renders both layers at the document body, not inside the rail', async () => {
    resetStore('ai')
    await mountInHiddenRail()

    for (const selector of ['.settings-popover', '.settings-overlay', '.settings-modal', '.settings-modal .ai-settings-form']) {
      const node = inBody(selector)
      expect(node).toBeTruthy()
      expect(node!.closest('.app-rail')).toBeNull()
      expect(document.body.contains(node)).toBe(true)
    }
  })

  it('keeps the directory open on Escape when a phone conversation hides the rail', async () => {
    resetStore(null, true)
    await mountInHiddenRail()

    act(() => openAiSettings())
    await flush()

    expect(inBody('.settings-modal .ai-settings-form')).toBeTruthy()
    expect(inBody<HTMLDivElement>('.settings-modal .ai-settings-form')!.closest('.app-rail')).toBeNull()

    await act(async () => {
      inBody<HTMLElement>('.ai-settings-form')!
        .dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }))
    })
    await settle()

    // Escape closed only the modal: the deep link is cleared, the directory is
    // still on screen and focus sits on its AI row.
    expect(store.getState().ui.settingsCategory).toBeNull()
    expect(store.getState().ui.settingsOpen).toBe(true)
    expect(inBody('.settings-overlay')).toBeNull()
    const popover = inBody('.settings-popover')
    expect(popover).toBeTruthy()
    expect(popover!.closest('.app-rail')).toBeNull()
    expect(document.activeElement).toBe(directoryRow('AI 设置'))
    expect(wechatApi.saveAiConfig).not.toHaveBeenCalled()
  })

  it('removes the portaled layers when the panel unmounts', async () => {
    resetStore('ai')
    await mount()
    expect(inBody('.settings-overlay')).toBeTruthy()

    act(() => {
      root?.unmount()
      root = null
    })

    expect(inBody('.settings-popover')).toBeNull()
    expect(inBody('.settings-overlay')).toBeNull()
  })

  it('clears the deep link when another category is chosen', async () => {
    resetStore('ai')
    await mount()
    expect(inBody('.ai-settings-form')).toBeTruthy()

    await act(async () => {
      directoryRow('外观主题').click()
    })
    await flush()

    expect(store.getState().ui.settingsCategory).toBeNull()
    expect(inBody('.ai-settings-form')).toBeNull()
    expect(document.body.textContent).toContain('主题模式')
  })

  it('closes only the AI modal and returns focus to its directory row', async () => {
    resetStore('ai')
    await mount()

    const close = inBody<HTMLButtonElement>('.settings-modal .popover-close')
    expect(close).toBeTruthy()
    await act(async () => {
      close?.click()
    })
    await flush()
    await act(async () => {
      await new Promise(resolve => window.requestAnimationFrame(() => resolve(null)))
    })

    expect(store.getState().ui.settingsCategory).toBeNull()
    // The directory remains open so the reader can find the setting again.
    expect(inBody('.settings-directory')).toBeTruthy()
    expect(document.activeElement).toBe(directoryRow('AI 设置'))
    expect(wechatApi.saveAiConfig).not.toHaveBeenCalled()
  })

  it('closes on an overlay click without writing the edited form', async () => {
    resetStore('ai')
    await mount()

    const baseUrl = inBody<HTMLInputElement>('.ai-settings-form input[type="text"]')
    expect(baseUrl).toBeTruthy()
    await act(async () => {
      setInputValue(baseUrl!, 'https://edited.example/v1')
    })

    const overlay = inBody<HTMLDivElement>('.settings-overlay')
    expect(overlay).toBeTruthy()
    await act(async () => {
      overlay?.click()
    })
    await flush()

    expect(store.getState().ui.settingsCategory).toBeNull()
    expect(wechatApi.saveAiConfig).not.toHaveBeenCalled()
  })
})
