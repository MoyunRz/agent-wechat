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

  const parsed = message
    ? parseHistorySource(message, viewer?.source ?? 'message')
    : null
  const content = parsed ? historyBodyText(parsed) : ''
  const readable = parsed ? canOpenHistoryViewer(parsed) : false
  const title = parsed?.title || t('群聊的聊天记录')

  const titleRef = useRef<HTMLHeadingElement | null>(null)
  const bodyRef = useRef<HTMLDivElement | null>(null)
  /** Last offset the reader chose; layout-driven scroll events never write it. */
  const scrollTopRef = useRef(0)
  /** True from the commit that restores the anchor until the next frame. */
  const restoringRef = useRef(false)
  /** Identity and content of the previous render, used to capture the anchor. */
  const viewerKey = `${viewer?.messageId ?? ''}\u0000${viewer?.source ?? ''}`
  const previousKeyRef = useRef(viewerKey)
  const previousContentRef = useRef(content)

  // Read the reader's offset during render, before React commits the new body:
  // the DOM still holds the position from before the update. A same-id content
  // change keeps it; opening or switching records starts again at the top.
  const pendingTop = previousKeyRef.current === viewerKey
    && previousContentRef.current !== content
    && bodyRef.current
    ? bodyRef.current.scrollTop
    : null

  // Opening focuses the title once. A same-id body update re-renders this
  // component but does not take focus again.
  useEffect(() => {
    titleRef.current?.focus({ preventScroll: true })
  }, [viewer?.messageId, viewer?.source])

  // A newly opened record starts at its top; a same-id body update keeps the
  // reader's offset and clamps it when the text got shorter. The flag is set
  // before measuring so the scroll event the new layout emits is not recorded
  // as a user scroll.
  useLayoutEffect(() => {
    const element = bodyRef.current
    const reset = previousKeyRef.current !== viewerKey
    previousKeyRef.current = viewerKey
    previousContentRef.current = content
    if (!element)
      return
    restoringRef.current = true
    const top = reset ? 0 : pendingTop ?? scrollTopRef.current
    scrollTopRef.current = top
    const max = Math.max(0, element.scrollHeight - element.clientHeight)
    element.scrollTop = Math.min(top, max)
    const frame = requestAnimationFrame(() => {
      restoringRef.current = false
    })
    return () => cancelAnimationFrame(frame)
    // `pendingTop` belongs to the render that captured it; listing it would
    // apply the same measurement again.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [viewerKey, content])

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
            // Ignore the scroll event caused by the anchor restore itself.
            if (restoringRef.current)
              return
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
