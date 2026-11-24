// Send and mention restrictions learned from a refused send. A 403 on the send
// path proves the account is read-only; a mention-specific refusal hides only
// @所有人. Everything else leaves the current state alone.

export type SendRestrictionInput = {
  /** HTTP status of a refused POST, when there was one. */
  status?: number | null
  /** Daemon error code, from the POST or the failed send intent. */
  code?: string | null
  /** Send-intent state; a code only counts once the intent failed. */
  state?: string | null
}

export type SendRestrictions = {
  sendDenied: boolean
  mentionAllDenied: boolean
}

const NO_RESTRICTION: SendRestrictions = { sendDenied: false, mentionAllDenied: false }

/**
 * Maps one send failure to the restrictions it proves. `forbidden` is the
 * account-level refusal; `mention_all_forbidden` only removes @所有人. An
 * unknown or unavailable permission answer proves nothing, so no state moves.
 */
export function sendRestriction(input: SendRestrictionInput): SendRestrictions {
  const state = input.state?.trim().toLowerCase() ?? ''
  if (state && state !== 'failed')
    return NO_RESTRICTION
  const status = typeof input.status === 'number' ? input.status : null
  const code = input.code?.trim().toLowerCase() ?? ''

  if (code === 'mention_all_forbidden')
    return { sendDenied: false, mentionAllDenied: true }
  if (code === 'mention_all_permission_unavailable')
    return NO_RESTRICTION
  if (status === 403 && (code === 'forbidden' || !code))
    return { sendDenied: true, mentionAllDenied: false }
  if (status === null && code === 'forbidden')
    return { sendDenied: true, mentionAllDenied: false }
  return NO_RESTRICTION
}

export type MemberMentionInput = {
  /** `false` when the account is known to have left the group. */
  isInGroup?: boolean | null
  /** A refused send made the session read-only. */
  sendDenied?: boolean
  /** The connection is online; offline asks no member questions. */
  online?: boolean
}

/** Whether member rows and the picker may offer a mention. */
export function memberMentionAllowed(input: MemberMentionInput): boolean {
  if (input.online === false)
    return false
  if (input.sendDenied)
    return false
  return input.isInGroup !== false
}
