// Account-level default prompt for the support workbench. The drawer edits the
// prompt in the local support store only: every keystroke goes through
// `updateSupportAccount`, so a later thread write cannot drop it (R2
// verification D1). Provider settings live in the AI settings modal.

import { useEffect, useRef, useState } from 'react'
import { useT } from '../i18n/useT'
import { updateSupportAccount } from '../support'
import Icon from './Icon'

const FOCUSABLE = [
  'button:not([disabled])',
  '[href]',
  'input:not([disabled])',
  'select:not([disabled])',
  'textarea:not([disabled])',
  '[tabindex]:not([tabindex="-1"])',
].join(', ')

type SupportConfigDrawerProps = {
  accountId: string
  defaultPrompt: string
  onClose: () => void
  onOpenAiSettings: () => void
}

export default function SupportConfigDrawer({
  accountId,
  defaultPrompt,
  onClose,
  onOpenAiSettings,
}: SupportConfigDrawerProps) {
  const t = useT()
  const dialogRef = useRef<HTMLElement | null>(null)
  // Re-renders must not re-run the focus effect or pull focus back to the top.
  const closeRef = useRef(onClose)
  closeRef.current = onClose
  const [prompt, setPrompt] = useState(defaultPrompt)

  useEffect(() => {
    // Focus starts on the drawer itself, Tab wraps inside it and Escape closes
    // it; the caller returns focus to the button that opened the drawer.
    const node = dialogRef.current
    const frame = window.requestAnimationFrame(() => node?.focus())

    function handleKeyDown(event: KeyboardEvent): void {
      if (event.key === 'Escape') {
        event.preventDefault()
        closeRef.current()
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
  }, [])

  function changePrompt(value: string): void {
    setPrompt(value)
    // The account-level prompt is local support state, not daemon AI config.
    updateSupportAccount(accountId, { defaultPrompt: value })
  }

  return (
    <div
      className="support-drawer-backdrop"
      onMouseDown={(event) => {
        if (event.target === event.currentTarget)
          onClose()
      }}
    >
      <aside
        ref={dialogRef}
        className="support-drawer"
        role="dialog"
        aria-modal="true"
        aria-label={t('客服提示词')}
        tabIndex={-1}
      >
        <header className="support-drawer-head">
          <div>
            <strong>{t('客服提示词')}</strong>
            <p>{t('提示词只存在本机这个浏览器。')}</p>
          </div>
          <button type="button" title={t('关闭')} aria-label={t('关闭')} onClick={onClose}>
            <Icon name="close" size={15} />
          </button>
        </header>

        <div className="support-drawer-body scrollbar-thin">
          <label className="support-field">
            <span>{t('账号默认提示词')}</span>
            <textarea
              rows={5}
              value={prompt}
              placeholder={t('留空则使用内置提示词')}
              onChange={event => changePrompt(event.target.value)}
            />
            <em className="support-config-muted">{t('所有客服会话共用；会话可在草稿区单独覆盖。')}</em>
          </label>

          <button type="button" className="support-link-button" onClick={onOpenAiSettings}>
            {t('去 AI 设置')}
          </button>
        </div>

        <footer className="support-drawer-actions">
          <button type="button" className="support-action" onClick={onClose}>{t('关闭')}</button>
        </footer>
      </aside>
    </div>
  )
}