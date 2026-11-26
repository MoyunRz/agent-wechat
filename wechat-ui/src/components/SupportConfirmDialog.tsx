// Accessible confirmation dialog for support marking. Focus starts on the
// dialog container, Tab wraps inside it and Escape closes it; the caller
// returns focus to the control that opened it.

import { useEffect, useRef } from 'react'
import { createPortal } from 'react-dom'
import { useT } from '../i18n/useT'

const FOCUSABLE = [
  'button:not([disabled])',
  '[href]',
  'input:not([disabled])',
  'select:not([disabled])',
  'textarea:not([disabled])',
  '[tabindex]:not([tabindex="-1"])',
].join(', ')

type SupportConfirmDialogProps = {
  open: boolean
  title: string
  description: string
  confirmLabel: string
  cancelLabel?: string
  danger?: boolean
  onCancel: () => void
  onConfirm: () => void
}

export default function SupportConfirmDialog({
  open,
  title,
  description,
  confirmLabel,
  cancelLabel,
  danger = false,
  onCancel,
  onConfirm,
}: SupportConfirmDialogProps) {
  const t = useT()
  const dialogRef = useRef<HTMLDivElement | null>(null)
  // Re-renders of the caller must not re-run the focus effect or reset focus.
  const cancelRef = useRef(onCancel)
  cancelRef.current = onCancel

  useEffect(() => {
    if (!open)
      return undefined
    const node = dialogRef.current
    const frame = window.requestAnimationFrame(() => node?.focus())

    function handleKeyDown(event: KeyboardEvent): void {
      if (event.key === 'Escape') {
        event.preventDefault()
        cancelRef.current()
        return
      }
      if (event.key !== 'Tab' || !node)
        return
      const focusable = Array.from(node.querySelectorAll<HTMLElement>(FOCUSABLE))
      if (!focusable.length) {
        event.preventDefault()
        node.focus()
        return
      }
      const first = focusable[0]
      const last = focusable[focusable.length - 1]
      const active = document.activeElement
      if (event.shiftKey && (active === first || active === node)) {
        event.preventDefault()
        last.focus()
      }
      else if (!event.shiftKey && active === last) {
        event.preventDefault()
        first.focus()
      }
    }

    document.addEventListener('keydown', handleKeyDown)
    return () => {
      window.cancelAnimationFrame(frame)
      document.removeEventListener('keydown', handleKeyDown)
    }
  }, [open])

  if (!open)
    return null

  return createPortal(
    <div
      className="support-dialog-backdrop"
      onMouseDown={(event) => {
        if (event.target === event.currentTarget)
          onCancel()
      }}
    >
      <div
        ref={dialogRef}
        className="support-dialog"
        role="dialog"
        aria-modal="true"
        aria-labelledby="support-dialog-title"
        aria-describedby="support-dialog-description"
        tabIndex={-1}
      >
        <h3 id="support-dialog-title">{title}</h3>
        <p id="support-dialog-description">{description}</p>
        <div className="support-dialog-actions">
          <button type="button" className="support-dialog-cancel" onClick={onCancel}>
            {cancelLabel ?? t('取消')}
          </button>
          <button
            type="button"
            className={danger ? 'support-dialog-confirm danger' : 'support-dialog-confirm'}
            onClick={onConfirm}
          >
            {confirmLabel}
          </button>
        </div>
      </div>
    </div>,
    document.body,
  )
}