// The AI configuration change bus: one account-level event, filtered by the
// subscriber, with listeners removed on unsubscribe.

import { afterEach, describe, expect, it, vi } from 'vitest'
import { emitAiConfigChanged, subscribeAiConfigChanged } from './ai-config-events'

const disposers: Array<() => void> = []

function subscribe(listener: (accountId: string) => void): void {
  disposers.push(subscribeAiConfigChanged(listener))
}

afterEach(() => {
  for (const dispose of disposers.splice(0))
    dispose()
})

describe('ai config change events', () => {
  it('notifies listeners with the account id', () => {
    const listener = vi.fn()
    subscribe(listener)

    emitAiConfigChanged('account-1')

    expect(listener).toHaveBeenCalledTimes(1)
    expect(listener).toHaveBeenCalledWith('account-1')
  })

  it('lets subscribers ignore other accounts', () => {
    const seen: string[] = []
    subscribe(id => {
      if (id === 'account-1')
        seen.push(id)
    })

    emitAiConfigChanged('account-2')
    emitAiConfigChanged('account-1')

    expect(seen).toEqual(['account-1'])
  })

  it('ignores an empty account id', () => {
    const listener = vi.fn()
    subscribe(listener)

    emitAiConfigChanged('')

    expect(listener).not.toHaveBeenCalled()
  })

  it('stops notifying after unsubscribe', () => {
    const listener = vi.fn()
    const unsubscribe = subscribeAiConfigChanged(listener)
    unsubscribe()

    emitAiConfigChanged('account-1')

    expect(listener).not.toHaveBeenCalled()
  })
})