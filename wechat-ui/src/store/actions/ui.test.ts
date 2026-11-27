// Deep-link actions for the settings directory: opening AI settings from a
// guide button, and the cleanup rules around closing the popover or modal.

import { beforeEach, describe, expect, it, vi } from 'vitest'
import type { AccountSummary } from '../../types'
import { getState, initialState, setSession, setUi, store } from '../state'
import { clearSettingsCategory, openAiSettings, setSettingsOpen } from './ui'

const account: AccountSummary = {
  id: 'account-1',
  alias: null,
  authenticated: true,
  connection: 'connected',
  ownUsername: 'wxid_self',
}

function resetStore(): void {
  store.setState(() => ({
    session: { ...initialState.session },
    threads: { ...initialState.threads, contactNames: new Map(), friendNames: new Set(), readAt: {} },
    messages: { ...initialState.messages, mediaByMessage: {}, attachments: [], searchResults: [] },
    ui: { ...initialState.ui, toasts: [] },
  }))
}

beforeEach(resetStore)

describe('settings deep-link actions', () => {
  it('clears the category when the settings popover closes', () => {
    setUi({ settingsOpen: true, settingsCategory: 'ai' })
    setSettingsOpen(false)

    expect(getState().ui.settingsOpen).toBe(false)
    expect(getState().ui.settingsCategory).toBeNull()
  })

  it('opening the directory does not start a deep link', () => {
    setUi({ settingsOpen: false, settingsCategory: 'ai' })
    setSettingsOpen(true)

    expect(getState().ui.settingsOpen).toBe(true)
    expect(getState().ui.settingsCategory).toBe('ai')
  })

  it('openAiSettings does nothing without an account', () => {
    openAiSettings()

    expect(getState().ui.settingsOpen).toBe(false)
    expect(getState().ui.settingsCategory).toBeNull()
  })

  it('openAiSettings opens the directory and the AI modal together', () => {
    setSession({ account })
    openAiSettings()

    expect(getState().ui.settingsOpen).toBe(true)
    expect(getState().ui.settingsCategory).toBe('ai')
  })

  it('clearSettingsCategory is a no-op when there is nothing to clear', () => {
    const listener = vi.fn()
    const unsubscribe = store.subscribe(listener)
    clearSettingsCategory()
    expect(listener).not.toHaveBeenCalled()
    unsubscribe()

    setUi({ settingsCategory: 'ai' })
    clearSettingsCategory()
    expect(getState().ui.settingsCategory).toBeNull()
  })
})