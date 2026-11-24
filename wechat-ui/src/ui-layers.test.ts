import { describe, expect, it } from 'vitest'
import { contactCloseFocusTarget, escapeLayer } from './ui-layers'

describe('F1 stacked overlay Escape priority', () => {
  it('closes only the topmost layer, viewer before contact before members before details', () => {
    expect(escapeLayer({ mediaViewer: true, contactEditor: true, members: true, details: true })).toBe('viewer')
    expect(escapeLayer({ mediaViewer: false, contactEditor: true, members: true, details: true })).toBe('contact')
    expect(escapeLayer({ mediaViewer: false, contactEditor: false, members: true, details: true })).toBe('members')
    expect(escapeLayer({ mediaViewer: false, contactEditor: false, members: false, details: true })).toBe('details')
  })

  it('does nothing when no layer is open', () => {
    expect(escapeLayer({ mediaViewer: false, contactEditor: false, members: false, details: false })).toBeNull()
  })

  it('closes the contact card without touching a closed or open directory', () => {
    expect(escapeLayer({ mediaViewer: false, contactEditor: true, members: false, details: true })).toBe('contact')
    expect(escapeLayer({ mediaViewer: false, contactEditor: true, members: true, details: true })).toBe('contact')
  })
})

describe('F1 contact close focus target', () => {
  it('returns to the trigger while it is still in the page', () => {
    expect(contactCloseFocusTarget({ triggerConnected: true, membersOpen: true })).toBe('trigger')
    expect(contactCloseFocusTarget({ triggerConnected: true, membersOpen: false })).toBe('trigger')
  })

  it('falls back to the open member directory title, then the chat title', () => {
    expect(contactCloseFocusTarget({ triggerConnected: false, membersOpen: true })).toBe('members-title')
    expect(contactCloseFocusTarget({ triggerConnected: false, membersOpen: false })).toBe('chat-title')
  })
})
