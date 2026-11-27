/**
 * Group mention decision core (W4).
 *
 * `resolveGroupMentionHit` answers one question for one fresh incoming group
 * message: is it addressed to this account, given the C7 range of its group
 * row, the C3 account scope it may inherit, the authoritative mention flags of
 * the stored message and the operator confirmations on file? It returns a hit
 * plus a stable reason code.
 *
 * The module is pure by construction: no storage reads, no API calls, no
 * timers. Every input the decision needs is passed in, so the whole C1/C3/C7
 * inheritance and acknowledgement policy is table-testable.
 *
 * Deliberately out of scope here: the engine seam, the rules read, forwarding a
 * hit into the shared auto-reply pipeline and any sending. Those belong to the
 * group module that consumes this decision.
 *
 * Every "no" is fail-closed: an unreadable range follows C3, an unknown C3
 * narrows to the tightest scope, and a missing confirmation blocks the whole
 * `mentions_self_or_all` range rather than partially answering.
 */

import type { SupportGroupRange, SupportGroupScope } from './support-rules'

const GROUP_RANGES: readonly SupportGroupRange[] = ['follow', 'mentions_self', 'mentions_self_or_all']
const GROUP_SCOPES: readonly SupportGroupScope[] = ['mentions_self', 'mentions_self_or_all']

/** Stable outcome codes for the mention decision. */
export type GroupMentionReason = 'mention_self' | 'mention_self_or_all' | 'no_mention' | 'needs_ack'

/** Everything the pure decision needs; it reads no storage and calls no API. */
export type GroupMentionHitInput = {
  /** C7 range of the group row. Anything unrecognised behaves as `'follow'`. */
  range: string
  /** C3 account scope, inherited when `range` resolves to `'follow'`. */
  accountScope: string
  /** Authoritative mention flags of the stored message. */
  self: boolean
  all: boolean
  /** Operator confirmations that let an @everyone-bearing range reply. */
  ack: { account: boolean, group: boolean }
}

export type GroupMentionHit = {
  hit: boolean
  /** Why the message counted or did not; a code, never user-facing text. */
  reason: GroupMentionReason
}

/** A stored range, or `'follow'` when the value is missing or unknown. */
function normalizeGroupRange(value: unknown): SupportGroupRange {
  return GROUP_RANGES.includes(value as SupportGroupRange)
    ? value as SupportGroupRange
    : 'follow'
}

/**
 * A stored account scope. An unknown value falls back to the narrowest range,
 * `mentions_self`, which is also the PRD default: bad data must never widen
 * the scope on its own.
 */
function normalizeGroupScope(value: unknown): SupportGroupScope {
  return GROUP_SCOPES.includes(value as SupportGroupScope)
    ? value as SupportGroupScope
    : 'mentions_self'
}

/**
 * Table-testable mention decision.
 *
 * - `mentions_self` (group override, or C3 behind `follow`): only a mention of
 *   this account hits.
 * - `mentions_self_or_all`: a mention of this account or an @everyone hits, but
 *   only while the operator has confirmed that range. The confirmation is the
 *   shared `mention-all` key for C3 behind `follow`, and
 *   `mention-all:<groupId>` for a group-level override; a missing confirmation
 *   blocks the whole range, including plain self mentions.
 * - An invalid `range` follows C3; an invalid C3 fails closed to
 *   `mentions_self`.
 */
export function resolveGroupMentionHit(input: GroupMentionHitInput): GroupMentionHit {
  const range = normalizeGroupRange(input.range)
  const effective = range === 'follow' ? normalizeGroupScope(input.accountScope) : range
  const includesEveryone = effective === 'mentions_self_or_all'
  if (includesEveryone) {
    const acknowledged = range === 'follow' ? input.ack.account : input.ack.group
    if (acknowledged !== true)
      return { hit: false, reason: 'needs_ack' }
  }
  if (input.self === true)
    return { hit: true, reason: includesEveryone ? 'mention_self_or_all' : 'mention_self' }
  if (includesEveryone && input.all === true)
    return { hit: true, reason: 'mention_self_or_all' }
  return { hit: false, reason: 'no_mention' }
}
