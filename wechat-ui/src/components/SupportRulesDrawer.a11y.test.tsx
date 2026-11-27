/**
 * W2 case A-5: the rules drawer announces save, enable and pause outcomes
 * through a live region, so a screen reader reads them without the operator
 * moving focus. The region exists at `SupportRulesDrawer.tsx:1980`
 * (`role="status"` + `aria-live="polite"`) and the master badge at `:1896`,
 * but nothing asserted either of them.
 *
 * A separate file rather than additions to `SupportRulesDrawer.test.tsx`:
 * that one is being changed on the in-flight slice/w4-group branch, and an
 * edit there would collide with it and muddy the drawer gate evidence.
 */

import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { defaultSupportRulesDocument, saveSupportRules } from '../support-rules'
import { holdAnimationFrames, type AnimationFrames } from '../test/animation-frames'
import SupportRulesDrawer from './SupportRulesDrawer'

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

const ACCOUNT = 'rules-drawer-a11y'

function labeledInput(label: string): HTMLInputElement | undefined {
  return Array.from(document.querySelectorAll('input'))
    .find(input => input.getAttribute('aria-label') === label) as HTMLInputElement | undefined
}

function notice(): HTMLElement | null {
  return document.querySelector<HTMLElement>('.support-rules-notice')
}

/** Rounds the drawer is given to come to rest. */
const SETTLE_ROUNDS = 8

let root: Root | null = null
let container: HTMLDivElement
let shell: HTMLDivElement
let frames: AnimationFrames

async function settle(): Promise<void> {
  for (let round = 0; round < SETTLE_ROUNDS; round++) {
    await act(async () => {
      frames.drain()
    })
    if (frames.pending() === 0)
      return
  }
  throw new Error(`drawer never settled: ${frames.pending()} frames still queued`)
}

async function mount(): Promise<void> {
  root = createRoot(container)
  await act(async () => {
    root?.render(
      <SupportRulesDrawer
        accountId={ACCOUNT}
        configured
        selectedThreadId={null}
        selectedThreadName={null}
        onClose={vi.fn()}
        onOpenRecords={vi.fn()}
        onOpenAiSettings={vi.fn()}
      />,
    )
  })
  await settle()
}

beforeEach(() => {
  window.localStorage.clear()
  saveSupportRules(ACCOUNT, defaultSupportRulesDocument())
  shell = document.createElement('div')
  shell.className = 'app-shell'
  container = document.createElement('div')
  shell.appendChild(container)
  document.body.appendChild(shell)
  frames = holdAnimationFrames()
})

afterEach(() => {
  if (root)
    act(() => root?.unmount())
  root = null
  shell.remove()
  frames.restore()
  vi.restoreAllMocks()
  window.localStorage.clear()
})

describe('rules drawer live regions', () => {
  it('exposes the footer notice as a polite live region', async () => {
    await mount()
    const region = notice()
    expect(region).not.toBeNull()
    expect(region?.getAttribute('aria-live')).toBe('polite')
    expect(region?.getAttribute('role')).toBe('status')
    // Quiet until something happens: an always-full region would announce noise.
    expect(region?.textContent).toBe('')
  })

  it('announces the master switch outcome in that live region', async () => {
    await mount()

    await act(async () => labeledInput('自动接管')?.click())
    await settle()

    expect(notice()?.textContent).toContain('自动接管已开启')
    // The badge that states the same outcome is live too, and flips its label.
    const badge = document.querySelector<HTMLElement>('[data-master]')
    expect(badge?.getAttribute('aria-live')).toBe('polite')
    expect(badge?.getAttribute('data-master')).toBe('on')
  })

  it('clears the announcement instead of leaving it queued forever', async () => {
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] })
    await mount()

    await act(async () => labeledInput('自动接管')?.click())
    await settle()
    expect(notice()?.textContent).toContain('自动接管')

    // The notice expires on a timer; the fake clock hands it over rather than
    // the test waiting on wall time.
    await act(async () => {
      await vi.advanceTimersByTimeAsync(5_000)
    })
    await settle()
    expect(notice()?.textContent).toBe('')
  })
})
