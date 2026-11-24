// Escape order and focus restoration for the overlays stacked in the chat
// shell. Keeping the decision here makes the priority testable without a DOM.

export type EscapeLayer = 'viewer' | 'history' | 'contact' | 'members' | 'details' | null

export type EscapeLayerInput = {
  mediaViewer: boolean
  /** The forwarded chat history viewer, when one is open. */
  historyViewer?: boolean
  contactEditor: boolean
  members: boolean
  details: boolean
}

/**
 * The layer Escape closes: the media viewer first, then the chat history
 * viewer, then the contact card, then the member directory, then the
 * conversation details. Only the topmost one is affected.
 */
export function escapeLayer(input: EscapeLayerInput): EscapeLayer {
  if (input.mediaViewer)
    return 'viewer'
  if (input.historyViewer)
    return 'history'
  if (input.contactEditor)
    return 'contact'
  if (input.members)
    return 'members'
  if (input.details)
    return 'details'
  return null
}

export type ContactCloseFocusTarget = 'trigger' | 'members-title' | 'chat-title'

/**
 * Where focus goes after the contact card closes. The control that opened it
 * wins while it is still in the page; otherwise the still-open member directory
 * title, and finally the conversation title.
 */
export function contactCloseFocusTarget(input: {
  triggerConnected: boolean
  membersOpen: boolean
}): ContactCloseFocusTarget {
  if (input.triggerConnected)
    return 'trigger'
  return input.membersOpen ? 'members-title' : 'chat-title'
}

export type HistoryCloseFocusTarget = 'trigger' | 'chat-title'

/**
 * Where focus goes after the chat history viewer closes: the control that
 * opened it while that control is still in the page (the card button or the
 * quote's button), otherwise the conversation title.
 */
export function historyCloseFocusTarget(input: {
  triggerConnected: boolean
}): HistoryCloseFocusTarget {
  return input.triggerConnected ? 'trigger' : 'chat-title'
}
