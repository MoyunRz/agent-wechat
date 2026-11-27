// Typed clients for the friend-request routes and the read-only group list.
// These tests pin the route shapes the daemon actually serves:
//   * the per-applicant `{id}` segment is the applicant **username** — a list
//     item's own `id` is the stored type-37 message id and must never be sent;
//   * accept/decline answer 202 with a NativeOperation and require an
//     Idempotency-Key (the caller polls `getOperation`, the client does not);
//   * the contact-request gate is write-only — one POST, no GET to read it back;
//   * the groups area is read only — `POST /accounts/{a}/groups` is createGroup
//     and would create a visible group on WeChat, so no client may reach it.

import { afterEach, describe, expect, it } from 'vitest'
import { wechatApi } from './api'
import type { FriendRequestItem } from './api'
import { setFetchTransport } from './platform/transport'
import type { Operation } from './types'

type CapturedRequest = {
  url: string
  method: string
  headers: Record<string, string>
  body?: string
}

/** 记录每个请求（URL、方法、头、请求体），并返回给定的 JSON 状态码/正文。 */
function recordRequests(payload: unknown, status = 200): CapturedRequest[] {
  const calls: CapturedRequest[] = []
  setFetchTransport((input, init) => {
    calls.push({
      url: String(input),
      method: (init?.method ?? 'GET').toUpperCase(),
      headers: { ...((init?.headers ?? {}) as unknown as Record<string, string>) },
      body: init?.body == null ? undefined : String(init?.body),
    })
    return Promise.resolve(new Response(JSON.stringify(payload), {
      status,
      headers: { 'content-type': 'application/json' },
    }))
  })
  return calls
}

function queryOf(url: string): URLSearchParams {
  const index = url.indexOf('?')
  return new URLSearchParams(index >= 0 ? url.slice(index + 1) : '')
}

/** A list item whose `id` is the stored type-37 message id, not the applicant. */
const REQUEST_ITEM: FriendRequestItem = {
  id: 'msg-37-9001',
  username: 'wxid_applicant',
  nickname: '申请人',
  alias: null,
  greeting: '我是 let',
  avatar: null,
  hasScene: true,
  scene: 14,
  createdAt: '2026-11-20T09:00:00Z',
}

const OPERATION: Operation = {
  id: 'op-77',
  accountId: 'acc-1',
  kind: 'contact-request',
  state: 'pending',
  createdAt: '2026-11-27T01:00:00Z',
  updatedAt: '2026-11-27T01:00:00Z',
}

describe('friend-request clients', () => {
  afterEach(() => {
    setFetchTransport(null)
  })

  it('lists pending requests with a bare GET and no query parameters', async () => {
    const calls = recordRequests({ items: [REQUEST_ITEM] })

    const page = await wechatApi.listFriendRequests('acc-1')

    expect(calls).toHaveLength(1)
    expect(calls[0].method).toBe('GET')
    expect(calls[0].url).toContain('/accounts/acc-1/friend-requests')
    expect(calls[0].url).not.toContain('?')
    expect(page.items).toHaveLength(1)
    expect(page.items[0].username).toBe('wxid_applicant')
    // The list keeps carrying the message id; only `username` routes an action.
    expect(page.items[0].id).toBe('msg-37-9001')
  })

  it('returns an empty list when the daemon sends no items', async () => {
    recordRequests({ items: [] })

    await expect(wechatApi.listFriendRequests('acc-1')).resolves.toEqual({ items: [] })
  })

  it('preflights the applicant username, URL-encoded, never the message id', async () => {
    const calls = recordRequests({
      username: 'wxid+ab=cd',
      found: true,
      ready: false,
      dryRun: true,
      blocking: ['gate_closed'],
      scene: 14,
      nickname: '申请人',
      greeting: '我是 let',
      hasV3: true,
      hasV4: true,
    })

    const preflight = await wechatApi.preflightFriendRequest('acc-1', 'wxid+ab=cd')

    expect(calls).toHaveLength(1)
    expect(calls[0].method).toBe('GET')
    expect(calls[0].url).toContain('/accounts/acc-1/friend-requests/wxid%2Bab%3Dcd/preflight')
    expect(calls[0].url).not.toContain('wxid+ab=cd')
    expect(calls[0].url).not.toContain(REQUEST_ITEM.id)
    expect(preflight.found).toBe(true)
    expect(preflight.ready).toBe(false)
    expect(preflight.dryRun).toBe(true)
    expect(preflight.blocking).toEqual(['gate_closed'])
  })

  it('accepts with POST on the username path and returns the 202 operation', async () => {
    const calls = recordRequests(OPERATION, 202)

    const operation = await wechatApi.acceptFriendRequest('acc-1', 'wxid_applicant')

    expect(calls).toHaveLength(1)
    expect(calls[0].method).toBe('POST')
    expect(calls[0].url).toContain('/accounts/acc-1/friend-requests/wxid_applicant/accept')
    expect(calls[0].url).not.toContain(REQUEST_ITEM.id)
    // 202 is accepted-as-async, so the caller must poll the operation it returns.
    expect(operation.id).toBe('op-77')
    expect(operation.state).toBe('pending')
    expect(calls[0].headers['Idempotency-Key']).toMatch(/^friend-accept-.+/)
    expect(calls[0].headers['Content-Type']).toBe('application/json')
    expect(JSON.parse(calls[0].body ?? '')).toEqual({})
  })

  it('declines with POST on the username path and its own idempotency prefix', async () => {
    const calls = recordRequests(OPERATION, 202)

    const operation = await wechatApi.declineFriendRequest('acc-1', 'wxid_applicant')

    expect(calls).toHaveLength(1)
    expect(calls[0].method).toBe('POST')
    expect(calls[0].url).toContain('/accounts/acc-1/friend-requests/wxid_applicant/decline')
    expect(calls[0].url).not.toContain(REQUEST_ITEM.id)
    expect(operation.id).toBe('op-77')
    expect(calls[0].headers['Idempotency-Key']).toMatch(/^friend-decline-.+/)
  })

  it('stops at the accepted operation instead of polling for the caller', async () => {
    const calls = recordRequests(OPERATION, 202)

    await wechatApi.acceptFriendRequest('acc-1', 'wxid_applicant')

    // One request only: the client hands back the operation and stops, so the
    // caller owns `getOperation` polling and any retry uses the same key.
    expect(calls).toHaveLength(1)
  })
})

// The daemon serves the contact-request gate on exactly one route:
// `POST /v1/accounts/{a}/contacts/verify-user/gate`. It is a plain state write
// under the `send` scope with no idempotency key, it answers 200, and there is no
// GET for it, so a client can never read the gate back — the only read signal is a
// preflight that reports `blocking: ['gate_closed']`.
describe('contact-request gate client', () => {
  afterEach(() => {
    setFetchTransport(null)
  })

  it('opens the gate with one POST on the verify-user gate route', async () => {
    const calls = recordRequests({ enabled: true })

    await expect(wechatApi.setContactRequestGate('acc-1', true)).resolves.toBeUndefined()

    expect(calls).toHaveLength(1)
    expect(calls[0].method).toBe('POST')
    expect(calls[0].url).toContain('/accounts/acc-1/contacts/verify-user/gate')
    expect(calls[0].url).not.toContain('?')
    expect(JSON.parse(calls[0].body ?? '')).toEqual({ enabled: true })
    expect(calls[0].headers['Content-Type']).toBe('application/json')
    // `Idempotency: No` in the route table: a gate toggle is not a submission, so
    // the client sends no key and the route needs none.
    expect(calls[0].headers['Idempotency-Key']).toBeUndefined()
  })

  it('closes the gate on the same route with enabled false', async () => {
    const calls = recordRequests({ enabled: false })

    await wechatApi.setContactRequestGate('acc-1', false)

    expect(calls).toHaveLength(1)
    expect(calls[0].method).toBe('POST')
    expect(calls[0].url).toContain('/accounts/acc-1/contacts/verify-user/gate')
    expect(JSON.parse(calls[0].body ?? '')).toEqual({ enabled: false })
  })

  it('encodes the account id and tolerates an empty response body', async () => {
    const calls: CapturedRequest[] = []
    setFetchTransport((input, init) => {
      calls.push({
        url: String(input),
        method: (init?.method ?? 'GET').toUpperCase(),
        headers: { ...((init?.headers ?? {}) as unknown as Record<string, string>) },
        body: init?.body == null ? undefined : String(init?.body),
      })
      return Promise.resolve(new Response('', { status: 200 }))
    })

    await expect(wechatApi.setContactRequestGate('acc+1/2', true)).resolves.toBeUndefined()

    expect(calls[0].url).toContain('/accounts/acc%2B1%2F2/contacts/verify-user/gate')
  })

  it('sends no gate read of any kind, because the route table has none', async () => {
    const calls = recordRequests({ enabled: true })

    await wechatApi.setContactRequestGate('acc-1', true)
    await wechatApi.setContactRequestGate('acc-1', false)

    // Every call is the write. A reader would be a second route the daemon does
    // not serve, so the state has to come from the preflight instead.
    expect(calls).toHaveLength(2)
    for (const call of calls) {
      expect(call.method).toBe('POST')
      expect(call.url).toMatch(/\/accounts\/acc-1\/contacts\/verify-user\/gate$/)
    }
    expect(Object.keys(wechatApi)).not.toContain('getContactRequestGate')
    expect(Object.keys(wechatApi)).toContain('setContactRequestGate')
  })

  it('surfaces a rejected gate write to the caller as an error', async () => {
    setFetchTransport(() => Promise.resolve(new Response(JSON.stringify({ error: 'forbidden' }), {
      status: 403,
      headers: { 'content-type': 'application/json' },
    })))

    // The client throws; `openFriendAcceptGate` is the helper that turns that into
    // a `false` for the rules drawer.
    await expect(wechatApi.setContactRequestGate('acc-1', true)).rejects.toThrow()
  })
})

describe('group list client', () => {
  afterEach(() => {
    setFetchTransport(null)
  })

  const liveRoomA = {
    id: 'room-a@chatroom',
    roomId: 'room-a@chatroom',
    displayName: '甲群',
    ownerId: 'wxid_owner',
    announcement: null,
  }
  const liveRoomB = {
    id: 'room-b@chatroom',
    roomId: 'room-b@chatroom',
    displayName: null,
    ownerId: null,
    isInGroup: true,
  }
  const tombstone = { id: 'room-gone@chatroom', deleted: true as const, version: 'gen-1' }

  it('reads the group page, filters tombstones and keeps order and nextCursor', async () => {
    const calls = recordRequests({
      items: [liveRoomA, tombstone, liveRoomB],
      nextCursor: 'cursor-page-2',
      sourceGeneration: 'gen-1',
    })

    const page = await wechatApi.listGroups('acc-1', { limit: 20, cursor: 'cursor-page-1', search: '甲群' })

    expect(calls).toHaveLength(1)
    expect(calls[0].method).toBe('GET')
    expect(calls[0].url).toContain('/accounts/acc-1/groups?')
    const query = queryOf(calls[0].url)
    expect(query.get('limit')).toBe('20')
    expect(query.get('cursor')).toBe('cursor-page-1')
    expect(query.get('search')).toBe('甲群')
    expect(page.items.map(item => item.id)).toEqual(['room-a@chatroom', 'room-b@chatroom'])
    expect(page.items.some(item => 'deleted' in item)).toBe(false)
    expect(page.nextCursor).toBe('cursor-page-2')
  })

  it('defaults the limit to 50 and clamps it into the 1 to 200 the daemon accepts', async () => {
    const calls = recordRequests({ items: [liveRoomA], nextCursor: null })

    await wechatApi.listGroups('acc-1')
    await wechatApi.listGroups('acc-1', {})
    await wechatApi.listGroups('acc-1', { limit: 5000 })
    await wechatApi.listGroups('acc-1', { limit: 0 })
    await wechatApi.listGroups('acc-1', { limit: -12 })
    await wechatApi.listGroups('acc-1', { limit: 137 })

    expect(calls.map(call => queryOf(call.url).get('limit')))
      .toEqual(['50', '50', '200', '1', '1', '137'])
  })

  it('omits blank cursor and search instead of sending empty parameters', async () => {
    const calls = recordRequests({ items: [liveRoomA] })

    await wechatApi.listGroups('acc-1', { cursor: '   ', search: '  ' })

    const query = queryOf(calls[0].url)
    expect(query.has('cursor')).toBe(false)
    expect(query.has('search')).toBe(false)
    expect(calls[0].url).not.toContain('cursor=')
    expect(calls[0].url).not.toContain('search=')
  })

  it('tolerates an empty or absent items array', async () => {
    recordRequests({ items: [], nextCursor: null })
    await expect(wechatApi.listGroups('acc-1')).resolves.toEqual({ items: [], nextCursor: null })

    recordRequests({})
    const page = await wechatApi.listGroups('acc-1', { search: 'nothing' })
    expect(page.items).toEqual([])
    expect(page.nextCursor ?? null).toBeNull()
  })

  it('issues only GET /groups and never a create-group or member-add route', async () => {
    const calls = recordRequests({ items: [liveRoomA, tombstone], nextCursor: null })

    await wechatApi.listGroups('acc-1')
    await wechatApi.listGroups('acc-1', { limit: 5, cursor: 'c1' })

    // Every recorded call is the read-only listing: no POST /accounts/{a}/groups
    // (createGroup, visible on WeChat) and no group member mutation path.
    expect(calls.length).toBeGreaterThan(0)
    for (const call of calls) {
      expect(call.method).toBe('GET')
      expect(call.url).toMatch(/\/accounts\/acc-1\/groups\?/)
      expect(call.url).not.toMatch(/\/groups\/[^/]+\/members$/)
      expect(call.body).toBeUndefined()
    }
    const clientNames = Object.keys(wechatApi)
    expect(clientNames).not.toContain('createGroup')
    expect(clientNames).not.toContain('addGroupMembers')
    expect(clientNames).not.toContain('inviteGroupMembers')
    expect(clientNames).not.toContain('removeGroupMember')
  })
})
