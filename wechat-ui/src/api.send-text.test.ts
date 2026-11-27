import { afterEach, describe, expect, it } from 'vitest'
import { wechatApi } from './api'
import { setFetchTransport } from './platform/transport'

describe('sendText idempotency key', () => {
  afterEach(() => {
    setFetchTransport(null)
  })

  it('uses a caller-owned stable key while preserving the request body', async () => {
    let requestInit: RequestInit | undefined
    setFetchTransport((_input, init) => {
      requestInit = init
      return Promise.resolve(new Response(JSON.stringify({
        id: 'send-1', state: 'queued', accountId: 'account-1', destination: 'thread-1',
      }), { status: 200, headers: { 'content-type': 'application/json' } }))
    })

    await wechatApi.sendText('account-1', 'thread-1', 'hello', {
      idempotencyKey: 'auto-reply:thread-1:message-1',
    })

    expect((requestInit?.headers as Record<string, string>)['Idempotency-Key'])
      .toBe('auto-reply:thread-1:message-1')
    expect(JSON.parse(String(requestInit?.body))).toEqual({ threadId: 'thread-1', text: 'hello' })
  })
})
