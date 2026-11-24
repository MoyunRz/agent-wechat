// Read-only viewer for a forwarded chat history. The text comes from the
// message already loaded in the store: the server sends one plain-text body,
// so there is no local loading step and no per-entry reconstruction.

import { useEffect, useLayoutEffect, useRef } from 'react'
import {
  canOpenHistoryViewer,
  historyBodyText,
  parseHistorySource,
} from '../history'
import { useT } from '../i18n/useT'
import { useStore } from '../store/hooks'
import Icon from './Icon'
import '../styles/components/history.css'

export type HistoryViewerProps = {
  onClose: () => void
}

export default function HistoryViewer({ onClose }: HistoryViewerProps) {
  const t = useT()
  const viewer = useStore(state => state.messages.historyViewer)
  const message = useStore((state) => {
    const open = state.messages.historyViewer
    if (!open)
      return null
    return state.messages.items.find(item => item.id === open.messageId) ?? null
  })

  const titleRef = useRef<HTMLHeadingElement | null>(null)
  const bodyRef = useRef<HTMLDivElement | null>(null)
  /** Scroll offset to keep while the same message updates its body. */
  const scrollTopRef = useRef(0)

  const parsed = message
    ? parseHistorySource(message, viewer?.source ?? 'message')
    : null
  const content = parsed ? historyBodyText(parsed) : ''
  const readable = parsed ? canOpenHistoryViewer(parsed) : false
  const title = parsed?.title || t('群聊的聊天记录')

  // Opening focuses the title once. A same-id body update re-renders this
  // component but does not take focus again.
  useEffect(() => {
    titleRef.current?.focus({ preventScroll: true })
  }, [viewer?.messageId, viewer?.source])

  // A newly opened record starts at its top; a same-id body update keeps the
  // reader's current offset.
  useLayoutEffect(() => {
    scrollTopRef.current = 0
  }, [viewer?.messageId, viewer?.source])

  // The body grows or shrinks in place while the viewer stays open; keep the
  // reader's scroll position and clamp it when the text got shorter.
  useLayoutEffect(() => {
    const element = bodyRef.current
    if (!element)
      return
    const max = Math.max(0, element.scrollHeight - element.clientHeight)
    element.scrollTop = Math.min(scrollTopRef.current, max)
  }, [content])

  if (!viewer)
    return null

  return (
    <>
      <div className="media-viewer-scrim" aria-hidden="true" onClick={onClose} />
      <section
        className="media-viewer history-viewer"
        role="dialog"
        aria-modal="true"
        aria-labelledby="history-viewer-title"
      >
        <header className="media-viewer-head">
          <button type="button" className="media-viewer-back" onClick={onClose} aria-label={t('返回会话')}>
            <Icon name="chevron-left" size={18} />
            <span>{t('返回会话')}</span>
          </button>
          <div className="media-viewer-title">
            <strong id="history-viewer-title" ref={titleRef} tabIndex={-1}>{t('聊天记录')}</strong>
            <span>{t('转发来源')} · {title}</span>
          </div>
          <button type="button" className="media-viewer-close" title={t('关闭查看器')} aria-label={t('关闭查看器')} onClick={onClose}>
            <Icon name="close" size={16} />
          </button>
        </header>

        <div
          ref={bodyRef}
          className="media-viewer-body history-viewer-body"
          tabIndex={0}
          aria-label={t('聊天记录正文')}
          onScroll={(event) => {
            scrollTopRef.current = event.currentTarget.scrollTop
          }}
        >
          {!message
            ? (
              <div className="media-viewer-status" role="status">
                <Icon name="alert" size={18} />
                <strong tabIndex={-1}>{t('无法读取聊天记录')}</strong>
                <p>{t('请返回消息后重新打开。')}</p>
                <button type="button" className="media-viewer-action" onClick={onClose}>
                  <Icon name="chevron-left" size={13} />
                  {t('返回会话')}
                </button>
              </div>
            )
            : !readable
              ? (
                <div className="media-viewer-status" role="status">
                  <Icon name="file" size={18} />
                  <strong tabIndex={-1}>{t('聊天记录暂不可用')}</strong>
                </div>
              )
              : (
                <>
                  <pre className="history-text">{content}</pre>
                  {parsed?.truncated
                    ? (
                      <div className="history-partial" role="status">
                        <Icon name="alert" size={15} />
                        <div>
                          <strong>{t('部分记录未显示')}</strong>
                          <p>{t('此处仅展示当前收到的聊天记录。')}</p>
                        </div>
                      </div>
                    )
                    : null}
                </>
              )}
        </div>
      </section>
    </>
  )
}
