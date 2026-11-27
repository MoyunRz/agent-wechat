/**
 * Table tests for the W4 group mention decision core (`support-group-mention.ts`).
 *
 * `resolveGroupMentionHit` is pure, so the whole C1/C3/C7 inheritance and
 * acknowledgement policy is asserted as a decision table: stored range, account
 * scope, mention flags and operator confirmations in, hit plus reason code out.
 *
 * Nothing here reaches the engine seam, the rules document, the auto-reply
 * pipeline or the network; those layers are covered where they are built.
 */

import { describe, expect, it } from 'vitest'
import { resolveGroupMentionHit } from './support-group-mention'
import type { GroupMentionHit, GroupMentionHitInput } from './support-group-mention'

/** A stored range that is absent, exactly as a document without a C7 value arrives. */
const RANGE_ABSENT = undefined as unknown as string

/** The decision under test, with the narrowest safe value for every omission. */
function hit(input: Partial<GroupMentionHitInput> = {}): GroupMentionHit {
  return resolveGroupMentionHit({
    range: 'follow',
    accountScope: 'mentions_self',
    self: false,
    all: false,
    ack: { account: false, group: false },
    ...input,
  })
}

/** One row of the decision table. */
type Case = {
  name: string
  input: Partial<GroupMentionHitInput>
  expected: GroupMentionHit
}

/** Runs a table so every row fails with its own name. */
function runTable(cases: readonly Case[]): void {
  for (const entry of cases) {
    it(entry.name, () => {
      expect(hit(entry.input)).toEqual(entry.expected)
    })
  }
}

const NO_MENTION = { hit: false, reason: 'no_mention' } as const
const NEEDS_ACK = { hit: false, reason: 'needs_ack' } as const

describe('mentions_self group override', () => {
  runTable([
    {
      name: 'accepts a mention of this account',
      input: { range: 'mentions_self', self: true },
      expected: { hit: true, reason: 'mention_self' },
    },
    {
      // Requirement: an override cannot be widened by the account scope or by
      // any confirmation, so @everyone alone stays a miss.
      name: 'rejects @everyone even with both confirmations',
      input: {
        range: 'mentions_self',
        accountScope: 'mentions_self_or_all',
        all: true,
        ack: { account: true, group: true },
      },
      expected: NO_MENTION,
    },
    {
      name: 'rejects a self mention that is absent',
      input: { range: 'mentions_self', all: true },
      expected: NO_MENTION,
    },
  ])
})

describe('mentions_self_or_all group override', () => {
  runTable([
    {
      name: 'accepts a self mention once the group is acknowledged',
      input: { range: 'mentions_self_or_all', self: true, ack: { account: false, group: true } },
      expected: { hit: true, reason: 'mention_self_or_all' },
    },
    {
      name: 'accepts @everyone once the group is acknowledged',
      input: { range: 'mentions_self_or_all', all: true, ack: { account: false, group: true } },
      expected: { hit: true, reason: 'mention_self_or_all' },
    },
    {
      name: 'accepts both flags once the group is acknowledged',
      input: { range: 'mentions_self_or_all', self: true, all: true, ack: { account: false, group: true } },
      expected: { hit: true, reason: 'mention_self_or_all' },
    },
    {
      // The account-level confirmation never authorises a per-group override.
      name: 'blocks a self mention without the group confirmation',
      input: { range: 'mentions_self_or_all', self: true, ack: { account: true, group: false } },
      expected: NEEDS_ACK,
    },
    {
      name: 'blocks @everyone without the group confirmation',
      input: { range: 'mentions_self_or_all', all: true, ack: { account: true, group: false } },
      expected: NEEDS_ACK,
    },
    {
      // A missing confirmation blocks the whole range, self mentions included.
      name: 'blocks the entire range when nothing is acknowledged',
      input: { range: 'mentions_self_or_all', self: true, all: true },
      expected: NEEDS_ACK,
    },
  ])
})

describe('follow inherits the C3 account scope', () => {
  runTable([
    {
      // The narrow account scope needs no confirmation at all.
      name: 'with mentions_self accepts a self mention unacknowledged',
      input: { range: 'follow', accountScope: 'mentions_self', self: true },
      expected: { hit: true, reason: 'mention_self' },
    },
    {
      name: 'with mentions_self rejects @everyone even when acknowledged',
      input: {
        range: 'follow',
        accountScope: 'mentions_self',
        all: true,
        ack: { account: true, group: true },
      },
      expected: NO_MENTION,
    },
    {
      name: 'with mentions_self_or_all accepts a self mention on the account confirmation',
      input: {
        range: 'follow',
        accountScope: 'mentions_self_or_all',
        self: true,
        ack: { account: true, group: false },
      },
      expected: { hit: true, reason: 'mention_self_or_all' },
    },
    {
      name: 'with mentions_self_or_all accepts @everyone on the account confirmation',
      input: {
        range: 'follow',
        accountScope: 'mentions_self_or_all',
        all: true,
        ack: { account: true, group: false },
      },
      expected: { hit: true, reason: 'mention_self_or_all' },
    },
    {
      // Following C3 reads the account confirmation, not the per-group one.
      name: 'with mentions_self_or_all the group confirmation does not stand in',
      input: {
        range: 'follow',
        accountScope: 'mentions_self_or_all',
        self: true,
        ack: { account: false, group: true },
      },
      expected: NEEDS_ACK,
    },
    {
      name: 'with mentions_self_or_all blocks the range when unacknowledged',
      input: { range: 'follow', accountScope: 'mentions_self_or_all', self: true, all: true },
      expected: NEEDS_ACK,
    },
  ])
})

describe('an invalid range falls back to follow', () => {
  // The rows that pass on the account confirmation are the discriminator: a
  // broken range treated as an override would have demanded the per-group
  // confirmation instead, and blocked.
  runTable([
    {
      name: 'follows C3 for an unknown range name',
      input: {
        range: 'bogus',
        accountScope: 'mentions_self_or_all',
        all: true,
        ack: { account: true, group: false },
      },
      expected: { hit: true, reason: 'mention_self_or_all' },
    },
    {
      name: 'follows C3 for an empty range',
      input: {
        range: '',
        accountScope: 'mentions_self_or_all',
        all: true,
        ack: { account: true, group: false },
      },
      expected: { hit: true, reason: 'mention_self_or_all' },
    },
    {
      name: 'follows C3 for an absent range',
      input: {
        range: RANGE_ABSENT,
        accountScope: 'mentions_self_or_all',
        all: true,
        ack: { account: true, group: false },
      },
      expected: { hit: true, reason: 'mention_self_or_all' },
    },
    {
      // Following C3 also inherits its confirmation requirement.
      name: 'inherits the confirmation requirement of C3',
      input: { range: 'bogus', accountScope: 'mentions_self_or_all', self: true, all: true },
      expected: NEEDS_ACK,
    },
    {
      name: 'narrows to a self mention behind a narrow C3',
      input: { range: 'mentions_everyone', accountScope: 'mentions_self', self: true },
      expected: { hit: true, reason: 'mention_self' },
    },
  ])
})

describe('an invalid C3 scope fails closed to mentions_self', () => {
  const brokenScopes = ['bogus', '', 'everyone', 'MENTIONS_SELF', 'mentions_self_or_all ', RANGE_ABSENT]

  for (const accountScope of brokenScopes) {
    const label = JSON.stringify(accountScope)
    it(`narrows ${label} to self mentions without demanding an acknowledgement`, () => {
      // Bad data must not widen the scope, and must not invent a gate either.
      expect(hit({ range: 'follow', accountScope, self: true })).toEqual({
        hit: true, reason: 'mention_self',
      })
      expect(hit({
        range: 'follow', accountScope, all: true, ack: { account: true, group: true },
      })).toEqual(NO_MENTION)
      expect(hit({ range: 'follow', accountScope })).toEqual(NO_MENTION)
    })
  }
})

describe('an unaddressed message never hits', () => {
  runTable([
    {
      name: 'mentions_self without any mention misses',
      input: { range: 'mentions_self', self: false, all: false },
      expected: NO_MENTION,
    },
    {
      name: 'mentions_self_or_all without any mention misses',
      input: { range: 'mentions_self_or_all', self: false, all: false, ack: { account: false, group: true } },
      expected: NO_MENTION,
    },
    {
      name: 'follow with a wide C3 without any mention misses',
      input: {
        range: 'follow',
        accountScope: 'mentions_self_or_all',
        self: false,
        all: false,
        ack: { account: true, group: false },
      },
      expected: NO_MENTION,
    },
  ])
})
