// One failure card shared by ordinary image/video/file bubbles and by WeCom
// media. It renders only the structured reason, the hint and an action the
// contract allows; raw errors are never shown here.

import { useT } from '../i18n/useT'
import type { MediaReasonInfo } from '../media-domain'
import type { RefObject } from 'react'
import Icon from './Icon'
import '../styles/components/media.css'

export type MediaFailureProps = {
  info: MediaReasonInfo
  onRetry?: () => void
  /** True while a manual retry is being looked up again. */
  retrying?: boolean
  /** Focus lands here after a retry removes the action button. */
  titleRef?: { current: HTMLElement | null }
}

export default function MediaFailure({ info, onRetry, retrying = false, titleRef }: MediaFailureProps) {
  const t = useT()
  const locked = info.key === 'permission' || info.key === 'wecom_source' || info.key === 'wecom_address'
  return (
    <div className={locked ? 'media-failure warn' : 'media-failure'} role="status">
      <span className="media-failure-icon"><Icon name={locked ? 'lock' : 'alert'} size={15} /></span>
      <div className="media-failure-body">
        <strong ref={titleRef as RefObject<HTMLElement | null>} tabIndex={-1}>{t(info.title)}</strong>
        <p>{t(info.hint)}</p>
        {info.action && onRetry
          ? (
            <button
              type="button"
              className="media-failure-action"
              disabled={retrying}
              onClick={onRetry}
            >
              {t(info.action === 'refetch' ? '重新获取' : '重试')}
            </button>
          )
          : null}
      </div>
    </div>
  )
}
