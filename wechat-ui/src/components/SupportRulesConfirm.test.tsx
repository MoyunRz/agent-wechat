// W1 rule confirmations: exact risk copy, acknowledgement gating, the draft
// limits shown, the 「同时开启总开关」 option and the overlay accessibility the
// architect review requires (§2.3, §5.4).

import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { defaultSupportRules, type SupportRules } from '../support-rules'
import { holdAnimationFrames, type AnimationFrames } from '../test/animation-frames'
import SupportRulesConfirm, { type SupportConfirmKind } from './SupportRulesConfirm'

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

const RISK_SENTENCE = '自动化通过好友申请可能触发微信风控。'
const GENERIC_ACK = '我了解自动发送风险与频率上限，并同意启用此规则。'

/** Title plus one sentence that must appear verbatim for every kind. */
const CRITICAL: Record<SupportConfirmKind, [string, string]> = {
  reply: ['开启单聊自动回复', '客户的新文本消息可能被自动发送回复；内容不一定适合每种情况。命中关键词、免打扰或上限会转人工。'],
  'group-reply': ['开启群聊 @ 自动回复', '自动回复会出现在群聊中。默认仅响应 @我；打开 @所有人需额外确认。'],
  friend: ['自动通过好友申请 · 风险确认', RISK_SENTENCE],
  'welcome-reply': ['开启自动欢迎语', '欢迎语会按模板自动发送，请核对称呼与内容。'],
  'welcome-friend': ['开启自动欢迎语', '失败或结果不确定时转人工，不会盲目重发。'],
  'source-scope': ['确认好友申请来源范围', '当前版本未暴露来源识别字段，暂时无法按来源过滤申请。'],
  'mention-all': ['开启 @所有人 响应？', '@所有人 通常是群公告或广播内容，自动回复容易刷屏。'],
}

const KINDS = Object.keys(CRITICAL) as SupportConfirmKind[]

let root: Root | null = null
let container: HTMLDivElement
let shell: HTMLDivElement
let drawer: HTMLElement
let trigger: HTMLButtonElement
let cancels = 0
let results: Array<{ alsoMaster: boolean }> = []
let frames: AnimationFrames

function dialog(): HTMLElement | null {
  return document.querySelector<HTMLElement>('.support-rules-confirm')
}

function dialogText(): string {
  return dialog()?.textContent ?? ''
}

function ackInputs(): HTMLInputElement[] {
  return Array.from(document.querySelectorAll<HTMLInputElement>('.support-rules-confirm-acks input'))
}

function masterInput(): HTMLInputElement | null {
  return document.querySelector<HTMLInputElement>('.support-rules-confirm-master input')
}

function confirmButton(): HTMLButtonElement {
  const button = document.querySelector<HTMLButtonElement>('.support-rules-confirm-ok')
  if (!button)
    throw new Error('confirm button did not render')
  return button
}

function render(kind: SupportConfirmKind | null, rules: SupportRules = defaultSupportRules()): void {
  act(() => {
    root?.render(
      <SupportRulesConfirm
        kind={kind}
        rules={rules}
        onCancel={() => {
          cancels += 1
        }}
        onConfirm={(result) => {
          results.push(result)
        }}
      />,
    )
  })
}

/** Open and let the dialog take its initial focus. */
async function open(kind: SupportConfirmKind, rules?: SupportRules): Promise<void> {
  render(kind, rules)
  // `useSupportModal` defers the dialog's initial focus by one animation frame,
  // so the fixture runs that frame at a chosen moment instead of the suite
  // sleeping 20 ms and hoping the callback landed.
  await act(async () => {
    frames.drain()
  })
  expect(dialog()).not.toBeNull()
  expect(frames.pending()).toBe(0)
}

async function close(): Promise<void> {
  render(null)
  await act(async () => {
    await Promise.resolve()
  })
}

function click(element: HTMLElement): void {
  act(() => {
    element.click()
  })
}

/** A keydown from inside the dialog, as a real browser would deliver it. */
function pressKey(key: string, init: KeyboardEventInit = {}): void {
  const node = dialog()
  if (!node)
    throw new Error('dialog is not open')
  act(() => {
    node.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...init }))
  })
}

beforeEach(() => {
  window.localStorage.clear()
  cancels = 0
  results = []
  // Hold the frames before the first render: the overlay queues its focus
  // callback the moment it mounts (architect C5).
  frames = holdAnimationFrames()
  // `createRoot` clears its container on the first render, so the background
  // nodes live next to it on `document.body` instead of inside it.
  container = document.createElement('div')
  document.body.appendChild(container)
  shell = document.createElement('div')
  shell.className = 'app-shell'
  trigger = document.createElement('button')
  trigger.type = 'button'
  shell.appendChild(trigger)
  document.body.appendChild(shell)
  // The rules drawer, rendered in its own portal the way a dialog may be.
  drawer = document.createElement('div')
  drawer.setAttribute('role', 'dialog')
  document.body.appendChild(drawer)
  root = createRoot(container)
})

afterEach(() => {
  act(() => root?.unmount())
  root = null
  container.remove()
  shell.remove()
  drawer.remove()
  frames.restore()
  vi.restoreAllMocks()
})

describe('SupportRulesConfirm', () => {
  it('renders nothing while no confirmation is asked for', () => {
    render(null)
    expect(dialog()).toBeNull()
  })

  it('shows the title and the critical sentence of every kind', async () => {
    for (const kind of KINDS) {
      await open(kind)
      const node = dialog()
      const [title, sentence] = CRITICAL[kind]
      expect(node?.querySelector('h3')?.textContent).toBe(title)
      expect(dialogText()).toContain(sentence)
      expect(node?.getAttribute('role')).toBe('dialog')
      expect(node?.getAttribute('aria-modal')).toBe('true')
      const labelled = node?.getAttribute('aria-labelledby')
      const described = node?.getAttribute('aria-describedby')
      expect(node?.querySelector(`#${labelled}`)?.textContent).toBe(title)
      expect(node?.querySelector(`#${described}`)).not.toBeNull()
      expect(node?.getAttribute('tabindex')).toBe('-1')
      await close()
    }
  })

  it('hides the master option for the two non-send confirmations', async () => {
    for (const kind of KINDS) {
      await open(kind)
      const shows = kind === 'reply'
        || kind === 'group-reply'
        || kind === 'friend'
        || kind === 'welcome-reply'
        || kind === 'welcome-friend'
      expect(Boolean(masterInput())).toBe(shows)
      await close()
    }
  })

  it('carries the risk sentence in bold and two acknowledgements for B1', async () => {
    await open('friend')
    expect(dialog()?.querySelector('.support-rules-confirm-risk strong')?.textContent).toBe(RISK_SENTENCE)
    const acks = ackInputs().map(input => input.parentElement?.textContent)
    expect(acks).toEqual([
      '我了解自动通过可能触发微信风控。',
      '我了解目前无法按来源过滤，并明确允许全部来源。',
    ])
    expect(dialogText()).toContain('当前版本不能按来源过滤；允许范围只能是「全部来源」。')
    expect(dialogText()).toContain('仅处理开启后到达的申请，不自动拒绝或删除。')
    await close()
  })

  it('keeps 确认 disabled until every acknowledgement is checked', async () => {
    await open('friend')
    expect(confirmButton().disabled).toBe(true)
    click(ackInputs()[0])
    expect(confirmButton().disabled).toBe(true)
    expect(results).toEqual([])
    click(ackInputs()[1])
    expect(confirmButton().disabled).toBe(false)
    click(confirmButton())
    expect(results).toEqual([{ alsoMaster: true }])
    await close()
  })

  it('drops a direct click while an acknowledgement is still unchecked', async () => {
    await open('friend')
    click(ackInputs()[0])
    // The control assertion first: the same dispatch does reach the handler.
    act(() => {
      confirmButton().dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true }))
    })
    expect(results).toEqual([])
    await close()
    await open('friend')
    click(ackInputs()[0])
    click(ackInputs()[1])
    act(() => {
      confirmButton().dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true }))
    })
    expect(results).toEqual([{ alsoMaster: true }])
    await close()
  })

  it('reports the generic acknowledgement for the send rules', async () => {
    for (const kind of ['reply', 'group-reply', 'welcome-reply', 'welcome-friend'] as SupportConfirmKind[]) {
      await open(kind)
      expect(ackInputs().map(input => input.parentElement?.textContent)).toEqual([GENERIC_ACK])
      await close()
    }
  })

  it('defaults alsoMaster to checked and reports false when cleared', async () => {
    await open('reply')
    expect(masterInput()?.checked).toBe(true)
    expect(dialogText()).toContain('同时开启总开关「自动接管」')
    expect(dialogText()).toContain('不勾选则规则只保存、暂不生效，可稍后在抽屉顶部开启。')
    click(masterInput() as HTMLInputElement)
    click(ackInputs()[0])
    click(confirmButton())
    expect(results).toEqual([{ alsoMaster: false }])
    await close()
  })

  it('reports alsoMaster false for kinds without the option', async () => {
    for (const kind of ['source-scope', 'mention-all'] as SupportConfirmKind[]) {
      await open(kind)
      click(ackInputs()[0])
      click(confirmButton())
      expect(results.at(-1)).toEqual({ alsoMaster: false })
      await close()
    }
  })

  it('shows the limits of the draft rules it was given', async () => {
    const rules: SupportRules = {
      ...defaultSupportRules(),
      A10: 5,
      A11: null,
      A12: { enabled: true, pause: 'manual' },
      B6: 10,
      B7: 20,
      C8: 3,
      C9: 20,
    }
    await open('reply', rules)
    expect(dialogText()).toContain('单会话最近 60 分钟上限：5')
    expect(dialogText()).toContain('单客户最近 24 小时上限：不限')
    expect(dialogText()).toContain('人工发言后暂停：直到手动恢复')
    await close()

    await open('group-reply', rules)
    expect(dialogText()).toContain('单群最近 60 分钟上限：3')
    expect(dialogText()).toContain('账号跨群最近 60 分钟上限：20')
    expect(dialogText()).toContain('仅选定客服群的文本 @ 消息触发；人工发言后暂停。')
    await close()

    await open('friend', rules)
    expect(dialogText()).toContain('最近 60 分钟上限：10')
    expect(dialogText()).toContain('最近 24 小时上限：20')
    await close()

    await open('mention-all', rules)
    expect(dialogText()).toContain('单群最近 60 分钟上限：3')
    expect(dialogText()).toContain('账号跨群最近 60 分钟上限：20')
    expect(dialogText()).toContain('我了解群聊刷屏风险，仍要响应 @所有人。')
    await close()
  })

  it('starts a fresh confirmation with nothing acknowledged', async () => {
    await open('reply')
    click(ackInputs()[0])
    expect(confirmButton().disabled).toBe(false)
    await open('friend')
    expect(ackInputs().every(input => !input.checked)).toBe(true)
    expect(confirmButton().disabled).toBe(true)
    await close()
  })

  it('cancels on Escape and returns focus to the trigger', async () => {
    trigger.focus()
    await open('reply')
    expect(dialog()?.contains(document.activeElement)).toBe(true)
    pressKey('Escape')
    expect(cancels).toBe(1)
    // The caller answers the cancel by clearing `kind`, which closes the modal.
    await close()
    expect(dialog()).toBeNull()
    expect(document.activeElement).toBe(trigger)
  })

  it('cancels on a backdrop click and ignores clicks inside the dialog', async () => {
    await open('reply')
    const backdrop = dialog()?.parentElement
    if (!backdrop)
      throw new Error('backdrop did not render')
    act(() => {
      dialog()?.dispatchEvent(new MouseEvent('mousedown', { bubbles: true }))
    })
    expect(cancels).toBe(0)
    act(() => {
      backdrop.dispatchEvent(new MouseEvent('mousedown', { bubbles: true }))
    })
    expect(cancels).toBe(1)
  })

  it('wraps Tab focus inside the dialog', async () => {
    await open('source-scope')
    const focusable = Array.from(dialog()?.querySelectorAll<HTMLElement>(
      'input:not([disabled]), button:not([disabled])',
    ) ?? [])
    expect(focusable.length).toBeGreaterThan(1)
    focusable[focusable.length - 1].focus()
    pressKey('Tab')
    expect(document.activeElement).toBe(focusable[0])
    pressKey('Tab', { shiftKey: true })
    expect(document.activeElement).toBe(focusable[focusable.length - 1])
  })

  it('marks the drawer and the app shell inert while open and restores them', async () => {
    trigger.focus()
    await open('reply')
    expect(shell.getAttribute('inert')).toBe('')
    expect(shell.getAttribute('aria-hidden')).toBe('true')
    expect(drawer.getAttribute('inert')).toBe('')
    expect(drawer.getAttribute('aria-hidden')).toBe('true')
    render(null)
    await act(async () => {
      await Promise.resolve()
    })
    expect(shell.hasAttribute('inert')).toBe(false)
    expect(shell.hasAttribute('aria-hidden')).toBe(false)
    expect(drawer.hasAttribute('inert')).toBe(false)
    expect(drawer.hasAttribute('aria-hidden')).toBe(false)
  })

  it('removes inert when the confirmation unmounts while still open', async () => {
    await open('reply')
    expect(shell.getAttribute('inert')).toBe('')
    act(() => root?.unmount())
    root = createRoot(container)
    expect(shell.hasAttribute('inert')).toBe(false)
    expect(shell.hasAttribute('aria-hidden')).toBe(false)
    expect(drawer.hasAttribute('inert')).toBe(false)
  })

  it('leaves a background drawer listener untouched by Escape', async () => {
    // The drawer closes on its own document-level Escape handler; the modal on
    // top must consume the key first (review §5.4, prototype Escape order).
    const drawerEscape = vi.fn()
    document.addEventListener('keydown', drawerEscape)
    await open('reply')
    pressKey('Escape')
    document.removeEventListener('keydown', drawerEscape)
    expect(cancels).toBe(1)
    expect(drawerEscape).not.toHaveBeenCalled()
  })
})
