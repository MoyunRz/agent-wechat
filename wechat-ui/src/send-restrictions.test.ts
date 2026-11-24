import { beforeEach, describe, expect, it } from 'vitest'
import { memberMentionAllowed, sendRestriction } from './send-restrictions'
import { getState, initialState, setSession, store } from './store/state'
import { clearSendRestrictions } from './store/actions/session'

describe('F4 send restriction mapping', () => {
  it('treats an account-level 403 as read-only', () => {
    expect(sendRestriction({ status: 403, code: 'forbidden' })).toEqual({
      sendDenied: true,
      mentionAllDenied: false,
    })
    expect(sendRestriction({ status: 403 })).toEqual({
      sendDenied: true,
      mentionAllDenied: false,
    })
  })

  it('only hides @所有人 for a mention_all_forbidden refusal', () => {
    expect(sendRestriction({ status: 403, code: 'mention_all_forbidden' })).toEqual({
      sendDenied: false,
      mentionAllDenied: true,
    })
    expect(sendRestriction({ state: 'failed', code: 'mention_all_forbidden' })).toEqual({
      sendDenied: false,
      mentionAllDenied: true,
    })
  })

  it('does not move a restriction when the permission is merely unavailable', () => {
    expect(sendRestriction({ status: 409, code: 'mention_all_permission_unavailable' })).toEqual({
      sendDenied: false,
      mentionAllDenied: false,
    })
  })

  it('ignores unrelated 4xx and 5xx answers', () => {
    expect(sendRestriction({ status: 400, code: 'invalid_request' })).toEqual({
      sendDenied: false,
      mentionAllDenied: false,
    })
    expect(sendRestriction({ status: 500 })).toEqual({
      sendDenied: false,
      mentionAllDenied: false,
    })
  })

  it('reads the error code of a failed send intent without an HTTP status', () => {
    expect(sendRestriction({ state: 'failed', code: 'forbidden' })).toEqual({
      sendDenied: true,
      mentionAllDenied: false,
    })
    expect(sendRestriction({ state: 'accepted', code: 'forbidden' })).toEqual({
      sendDenied: false,
      mentionAllDenied: false,
    })
  })
})

describe('F4 member mention availability', () => {
  it('blocks only a known absence from the group', () => {
    expect(memberMentionAllowed({ isInGroup: false })).toBe(false)
    expect(memberMentionAllowed({ isInGroup: true })).toBe(true)
    expect(memberMentionAllowed({ isInGroup: null })).toBe(true)
    expect(memberMentionAllowed({})).toBe(true)
  })

  it('also blocks a read-only or offline session', () => {
    expect(memberMentionAllowed({ isInGroup: true, sendDenied: true })).toBe(false)
    expect(memberMentionAllowed({ isInGroup: true, online: false })).toBe(false)
  })
})

describe('F4 clearing send restrictions on account switch and reconnect', () => {
  beforeEach(() => {
    store.setState(initialState)
  })

  it('resets the send, member-read and @所有人 restrictions', () => {
    setSession({ sendDenied: true, membersReadDenied: true, mentionAllDenied: true })
    clearSendRestrictions()
    const session = getState().session
    expect(session.sendDenied).toBe(false)
    expect(session.membersReadDenied).toBe(false)
    expect(session.mentionAllDenied).toBe(false)
  })
})
