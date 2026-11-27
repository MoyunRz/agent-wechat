import { afterEach, describe, expect, it, vi } from 'vitest'
import type { GroupMember } from './types'
import {
  buildMentionEntries,
  classifyMemberError,
  filterMembers,
  insertMentionToken,
  isSelfMember,
  MemberDirectoryController,
  memberMentionLabel,
  memberName,
  memberRequestKey,
  memberRowAction,
  memberRowShowsMention,
  memberSavedKey,
  memberSecondaryIdentity,
  memberTokenMatches,
  mergeMembers,
  mentionCaretAfterTrigger,
  mentionToken,
  shouldSelectMentionOnEnter,
  type MemberDirectoryState,
  type MemberPage,
  type MemberRequest,
} from './members'

function member(patch: Partial<GroupMember> = {}): GroupMember {
  return {
    id: 'wxid_a',
    username: 'wxid_a',
    displayName: 'Alice',
    ...patch,
  }
}

function page(items: GroupMember[], nextCursor: string | null = null): MemberPage {
  return { items, nextCursor }
}

function controllerFor(
  loadPage: (request: MemberRequest) => Promise<MemberPage>,
  options: {
    seed?: { items: GroupMember[], nextCursor: string | null } | null
    mergeSeedOnSearch?: boolean
    onChange?: (state: MemberDirectoryState) => void
  } = {},
): MemberDirectoryController {
  return new MemberDirectoryController({
    accountId: 'account-1',
    roomId: 'room@chatroom',
    loadPage,
    onChange: options.onChange ?? (() => undefined),
    seed: options.seed ?? null,
    mergeSeedOnSearch: options.mergeSeedOnSearch,
  })
}

describe('member display identity', () => {
  it('shows displayName with deduplicated, non-empty secondary fields', () => {
    expect(memberName(member({ displayName: '  Alice  ' }))).toBe('Alice')
    expect(memberSecondaryIdentity(member({
      displayName: 'Alice',
      roomDisplayName: 'Alice',
      nickname: 'Ally',
      alias: '  ',
    }))).toBe('Ally')
    expect(memberSecondaryIdentity(member({
      displayName: 'Alice',
      roomDisplayName: 'Hill Crew',
      nickname: 'Hill Crew',
      alias: 'ally',
    }))).toBe('Hill Crew · ally')
  })

  it('never prints the username and handles empty fields', () => {
    const identity = memberSecondaryIdentity(member({
      displayName: 'Alice',
      username: 'wxid_hidden_name',
      roomDisplayName: ' ',
      nickname: null,
      alias: '',
    }))
    expect(identity).toBe('')
    expect(identity).not.toContain('wxid_hidden_name')
  })

  it('falls back to the mention name and then the username for the main name', () => {
    expect(memberName(member({ displayName: ' ', mentionName: 'Mention', username: 'wxid_u' }))).toBe('Mention')
    expect(memberName(member({ displayName: null, mentionName: null, username: 'wxid_u' }))).toBe('wxid_u')
    expect(memberMentionLabel(member({ displayName: 'Alice', mentionName: 'Ally' }))).toBe('Ally')
  })
})

describe('self detection', () => {
  it('matches the username or the id against ownUsername', () => {
    expect(isSelfMember(member({ id: 'wxid_a', username: 'wxid_self' }), 'wxid_self')).toBe(true)
    expect(isSelfMember(member({ id: 'wxid_self', username: 'wxid_a' }), 'wxid_self')).toBe(true)
    expect(isSelfMember(member(), 'wxid_self')).toBe(false)
    expect(isSelfMember(member(), null)).toBe(false)
  })
})

describe('page merging', () => {
  it('appends unseen ids, keeps the existing order and counts loaded rows', () => {
    const merged = mergeMembers(
      [member({ id: 'a' }), member({ id: 'b' })],
      [member({ id: 'b' }), member({ id: 'c' })],
    )
    expect(merged.map(item => item.id)).toEqual(['a', 'b', 'c'])
    expect(merged).toHaveLength(3)
  })

  it('pages through the controller without duplicating rows', async () => {
    const loadPage = vi.fn()
      .mockResolvedValueOnce(page([member({ id: 'a' }), member({ id: 'b' })], 'next-1'))
      .mockResolvedValueOnce(page([member({ id: 'b' }), member({ id: 'c' })], null))
    const controller = controllerFor(loadPage)
    controller.open()
    await vi.waitFor(() => {
      expect(controller.getState().nextCursor).toBe('next-1')
    })
    expect(controller.getState().items.map(item => item.id)).toEqual(['a', 'b'])
    expect(controller.getState().nextCursor).toBe('next-1')

    controller.loadMore()
    await vi.waitFor(() => {
      expect(controller.getState().nextCursor).toBeNull()
    })
    expect(controller.getState().items.map(item => item.id)).toEqual(['a', 'b', 'c'])
    expect(controller.getState().items).toHaveLength(3)
    expect(controller.getState().nextCursor).toBeNull()
    expect(loadPage).toHaveBeenNthCalledWith(2, {
      accountId: 'account-1',
      roomId: 'room@chatroom',
      query: '',
      cursor: 'next-1',
    })
  })
})

describe('search debounce', () => {
  afterEach(() => {
    vi.useRealTimers()
  })

  it('waits 300ms and sends only the final query', async () => {
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] })
    const loadPage = vi.fn(async () => page([member()], null))
    const controller = controllerFor(loadPage, {
      seed: { items: [member()], nextCursor: null },
    })
    controller.open()
    expect(loadPage).not.toHaveBeenCalled()

    controller.setQuery('a')
    await vi.advanceTimersByTimeAsync(299)
    expect(loadPage).not.toHaveBeenCalled()
    await vi.advanceTimersByTimeAsync(1)
    expect(loadPage).toHaveBeenCalledTimes(1)
    expect(loadPage).toHaveBeenLastCalledWith(expect.objectContaining({ query: 'a', cursor: null }))

    loadPage.mockClear()
    controller.setQuery('ab')
    await vi.advanceTimersByTimeAsync(100)
    controller.setQuery('abc')
    await vi.advanceTimersByTimeAsync(299)
    expect(loadPage).not.toHaveBeenCalled()
    await vi.advanceTimersByTimeAsync(1)
    expect(loadPage).toHaveBeenCalledTimes(1)
    expect(loadPage).toHaveBeenLastCalledWith(expect.objectContaining({ query: 'abc' }))
  })
})

describe('cursor binding and stale responses', () => {
  afterEach(() => {
    vi.useRealTimers()
  })

  it('binds nextCursor to the account, room and query', () => {
    const token = { seq: 3, key: memberRequestKey('account-1', 'room@chatroom', 'Lin Hill') }
    expect(memberTokenMatches(token, 3, 'account-1', 'room@chatroom', 'Lin Hill')).toBe(true)
    expect(memberTokenMatches(token, 3, 'account-2', 'room@chatroom', 'Lin Hill')).toBe(false)
    expect(memberTokenMatches(token, 3, 'account-1', 'other@chatroom', 'Lin Hill')).toBe(false)
    expect(memberTokenMatches(token, 3, 'account-1', 'room@chatroom', 'Lin')).toBe(false)
    expect(memberTokenMatches(token, 4, 'account-1', 'room@chatroom', 'Lin Hill')).toBe(false)
  })

  it('never reuses the cursor of a different keyword and restores the no-word cursor', async () => {
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] })
    const requests: MemberRequest[] = []
    const loadPage = vi.fn(async (request: MemberRequest) => {
      requests.push(request)
      if (!request.query)
        return page([member({ id: 'no-word' })], 'no-word-next')
      if (request.query === 'A')
        return page([member({ id: 'a' })], 'a-next')
      return page([member({ id: 'b' })], null)
    })
    const controller = controllerFor(loadPage)
    controller.open()
    await vi.advanceTimersByTimeAsync(0)
    expect(controller.getState().nextCursor).toBe('no-word-next')

    controller.setQuery('A')
    await vi.advanceTimersByTimeAsync(300)
    expect(controller.getState().nextCursor).toBe('a-next')

    // B is typed but its debounce has not fired: loading more must not send
    // A's cursor with B.
    controller.setQuery('B')
    controller.loadMore()
    await vi.advanceTimersByTimeAsync(0)
    expect(requests.filter(request => request.query === 'B')).toHaveLength(0)

    await vi.advanceTimersByTimeAsync(300)
    expect(requests.at(-1)).toMatchObject({ query: 'B', cursor: null })

    controller.clearQuery()
    await vi.advanceTimersByTimeAsync(0)
    expect(controller.getState().appliedQuery).toBe('')
    expect(controller.getState().items.map(item => item.id)).toEqual(['no-word'])
    expect(controller.getState().nextCursor).toBe('no-word-next')
  })

  it('drops a late response and lets a same-key retry win', async () => {
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] })
    const pending: Array<(value: MemberPage) => void> = []
    let call = 0
    const loadPage = vi.fn(() => new Promise<MemberPage>((resolve) => {
      call += 1
      pending.push(resolve)
    }))
    const controller = controllerFor(loadPage, {
      seed: { items: [member({ id: 'seed' })], nextCursor: null },
    })
    controller.open()

    controller.setQuery('Lin')
    await vi.advanceTimersByTimeAsync(300)
    expect(call).toBe(1)

    // A same-key retry starts a newer request while the first is in flight.
    controller.retry()
    await vi.advanceTimersByTimeAsync(0)
    expect(call).toBe(2)

    pending[1](page([member({ id: 'fresh' })], null))
    await vi.advanceTimersByTimeAsync(0)
    expect(controller.getState().items.map(item => item.id)).toEqual(['fresh'])

    pending[0](page([member({ id: 'stale' })], null))
    await vi.advanceTimersByTimeAsync(0)
    expect(controller.getState().items.map(item => item.id)).toEqual(['fresh'])
  })

  it('drops a response whose query changed while it was in flight', async () => {
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] })
    const resolvers = new Map<string, (value: MemberPage) => void>()
    const loadPage = vi.fn((request: MemberRequest) => new Promise<MemberPage>((resolve) => {
      resolvers.set(request.query, resolve)
    }))
    const controller = controllerFor(loadPage, {
      seed: { items: [member({ id: 'seed' })], nextCursor: null },
    })
    controller.open()

    controller.setQuery('A')
    await vi.advanceTimersByTimeAsync(300)
    controller.setQuery('B')
    await vi.advanceTimersByTimeAsync(300)

    resolvers.get('B')?.(page([member({ id: 'b' })], null))
    await vi.advanceTimersByTimeAsync(0)
    resolvers.get('A')?.(page([member({ id: 'a' })], null))
    await vi.advanceTimersByTimeAsync(0)
    expect(controller.getState().items.map(item => item.id)).toEqual(['b'])
    expect(controller.getState().appliedQuery).toBe('B')
  })
})

describe('pagination failure', () => {
  it('keeps the loaded rows for a failed page and continues from the same cursor', async () => {
    const loadPage = vi.fn()
      .mockResolvedValueOnce(page([member({ id: 'a' })], 'next-1'))
      .mockRejectedValueOnce(new Error('network'))
      .mockResolvedValueOnce(page([member({ id: 'b' })], null))
    const controller = controllerFor(loadPage)
    controller.open()
    await vi.waitFor(() => {
      expect(controller.getState().items.map(item => item.id)).toEqual(['a'])
    })

    controller.loadMore()
    await vi.waitFor(() => {
      expect(controller.getState().pageError).toBe(true)
    })
    expect(controller.getState().items.map(item => item.id)).toEqual(['a'])
    expect(controller.getState().nextCursor).toBe('next-1')
    expect(controller.getState().pageError).toBe(true)

    controller.retryPage()
    await vi.waitFor(() => {
      expect(controller.getState().items).toHaveLength(2)
    })
    expect(loadPage).toHaveBeenLastCalledWith(expect.objectContaining({ cursor: 'next-1' }))
    expect(controller.getState().items.map(item => item.id)).toEqual(['a', 'b'])
    expect(controller.getState().pageError).toBe(false)
    expect(controller.getState().nextCursor).toBeNull()
  })

  it('maps request failures to distinct phases', () => {
    expect(classifyMemberError({ status: 401 })).toBe('auth')
    expect(classifyMemberError({ status: 403 })).toBe('denied')
    expect(classifyMemberError({ status: 404 })).toBe('notFound')
    expect(classifyMemberError({ code: 'not_found' })).toBe('notFound')
    expect(classifyMemberError(new Error('x'))).toBe('error')
  })
})

describe('member row actions', () => {
  it('opens the saved contact profile and keeps an independent mention button', () => {
    const flags = { self: false, sendAllowed: true, saved: true }
    expect(memberRowAction(flags)).toBe('profile')
    expect(memberRowShowsMention(flags)).toBe(true)
    expect(memberSavedKey(member({ username: 'wxid_alice', id: 'wxid_alice' }))).toBe('wxid_alice')
  })

  it('still opens the profile when sending is denied, without a mention button', () => {
    const flags = { self: false, sendAllowed: false, saved: true }
    expect(memberRowAction(flags)).toBe('profile')
    expect(memberRowShowsMention(flags)).toBe(false)
  })

  it('leaves an unsaved member static with only the mention button', () => {
    const flags = { self: false, sendAllowed: true, saved: false }
    expect(memberRowAction(flags)).toBe('mention')
    expect(memberRowShowsMention(flags)).toBe(true)
  })

  it('gives the signed-in member no profile and no mention action', () => {
    for (const sendAllowed of [true, false]) {
      for (const saved of [true, false]) {
        const flags = { self: true, sendAllowed, saved }
        expect(memberRowAction(flags)).toBe('static')
        expect(memberRowShowsMention(flags)).toBe(false)
      }
    }
  })
})

describe('mention picker entries', () => {
  const all = { id: 'notify@all', label: '所有人', all: true }
  const members = [
    member({ id: 'wxid_me', username: 'wxid_me', displayName: 'Me' }),
    member({ id: 'wxid_alice', username: 'wxid_alice', displayName: 'Alice' }),
    member({ id: 'wxid_bob', username: 'wxid_bob', displayName: 'Bob' }),
  ]

  it('excludes the signed-in member from the candidates', () => {
    const entries = buildMentionEntries(members, '', all, 'wxid_me')
    expect(entries.map(entry => entry.option.id)).toEqual(['notify@all', 'wxid_alice', 'wxid_bob'])
    expect(entries.some(entry => entry.option.label === 'Me')).toBe(false)
  })

  it('keeps @所有人 first without a query and drops it once a query is typed', () => {
    expect(buildMentionEntries(members, '   ', all, null)[0]?.option.all).toBe(true)
    expect(buildMentionEntries(members, 'Ali', all, null).some(entry => entry.option.all)).toBe(false)
    expect(buildMentionEntries(members, '', null, null).some(entry => entry.option.all)).toBe(false)
  })

  it('keeps every other member in order', () => {
    expect(buildMentionEntries(members, '', null, 'wxid_me').map(entry => entry.option.label))
      .toEqual(['Alice', 'Bob'])
  })
})

describe('mention tokens', () => {
  it('uses mentionName, ends with U+2005 and builds the all token', () => {
    const label = memberMentionLabel(member({ displayName: 'Alice', mentionName: 'Ally' }))
    expect(label).toBe('Ally')
    expect(mentionToken(label)).toBe('@Ally ')
    expect(mentionToken(label).endsWith(' ')).toBe(true)
    expect(mentionToken('所有人')).toBe('@所有人 ')
  })

  it('inserts at the caret without sending and places the caret after the token', () => {
    const middle = insertMentionToken('hello world', 5, { label: 'Alice' })
    expect(middle.text).toBe('hello @Alice  world')
    expect(middle.caret).toBe(5 + ' @Alice '.length)

    const withSpace = insertMentionToken('hello ', 6, { label: 'Bob' })
    expect(withSpace.text).toBe('hello @Bob ')
    expect(withSpace.caret).toBe(withSpace.text.length)
  })

  it('treats Enter as insert-only and waits for IME composition to finish', () => {
    expect(shouldSelectMentionOnEnter({ key: 'Enter', shiftKey: false, isComposing: false, composing: false })).toBe(true)
    expect(shouldSelectMentionOnEnter({ key: 'Enter', shiftKey: false, isComposing: true, composing: false })).toBe(false)
    expect(shouldSelectMentionOnEnter({ key: 'Enter', shiftKey: false, isComposing: false, composing: true })).toBe(false)
    expect(shouldSelectMentionOnEnter({ key: 'Enter', shiftKey: true, isComposing: false, composing: false })).toBe(false)
    expect(shouldSelectMentionOnEnter({ key: 'a', shiftKey: false, isComposing: false, composing: false })).toBe(false)
  })

  it('restores the caret after the typed @ when the picker closes', () => {
    expect(mentionCaretAfterTrigger(0)).toBe(1)
    expect(mentionCaretAfterTrigger(7)).toBe(8)
  })
})

describe('mention picker local-first search', () => {
  afterEach(() => {
    vi.useRealTimers()
  })

  it('shows cached matches immediately, then merges server results by id', async () => {
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] })
    const seed = {
      items: [
        member({ id: 'cache-a', displayName: 'Alice' }),
        member({ id: 'cache-b', displayName: 'Bob' }),
      ],
      nextCursor: null,
    }
    const loadPage = vi.fn(async () => page([
      member({ id: 'server-a', displayName: 'Alicia' }),
      member({ id: 'cache-a', displayName: 'Alice' }),
    ], 'more'))
    const controller = controllerFor(loadPage, { seed, mergeSeedOnSearch: true })
    controller.open()

    controller.setQuery('Ali')
    // Local cache is visible before the debounce fires.
    expect(controller.getState().items.map(item => item.id)).toEqual(['cache-a'])
    expect(controller.getState().phase).toBe('searching')

    await vi.advanceTimersByTimeAsync(300)
    expect(loadPage).toHaveBeenCalledWith(expect.objectContaining({ query: 'Ali', cursor: null }))
    expect(controller.getState().items.map(item => item.id)).toEqual(['cache-a', 'server-a'])
    expect(controller.getState().nextCursor).toBe('more')
  })

  it('filters local matches with multi-word AND without touching the server', () => {
    const members = [
      member({ id: 'a', displayName: 'Lin Hill', roomDisplayName: '山路组' }),
      member({ id: 'b', displayName: 'Lin Lake' }),
      member({ id: 'c', displayName: 'Sam Hill' }),
    ]
    expect(filterMembers(members, 'Lin Hill').map(item => item.id)).toEqual(['a'])
    expect(filterMembers(members, '山路 Hill').map(item => item.id)).toEqual(['a'])
    expect(filterMembers(members, '   ').map(item => item.id)).toEqual(['a', 'b', 'c'])
  })
})
