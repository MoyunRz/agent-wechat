// A send status poll must use the account-scoped route. The account segment is
// not optional: the daemon only exposes /v1/accounts/{accountId}/sends/{id}.

import { afterEach, describe, expect, it } from 'vitest'
import { wechatApi } from './api'
import { setFetchTransport } from './platform/transport'

describe('getSend routing', () => {
  afterEach(() => {
    setFetchTransport(null)
  })

  it('requests the account-scoped send route and returns the state', async () => {
    const requested: string[] = []
    setFetchTransport((input) => {
      requested.push(String(input))
      return Promise.resolve(new Response(
        JSON.stringify({ id: 'send-9', state: 'accepted' }),
        { status: 200, headers: { 'content-type': 'application/json' } },
      ))
    })

    const intent = await wechatApi.getSend('acc-42', 'send-9')

    expect(requested).toHaveLength(1)
    const url = requested[0]
    expect(url).toContain('/accounts/acc-42/sends/send-9')
    // The old bare route (/v1/sends/{id}) returns 404; it must not come back.
    expect(url).not.toMatch(/\/v1\/sends\/send-9$/)
    expect(intent.id).toBe('send-9')
    expect(intent.state).toBe('accepted')
  })
})