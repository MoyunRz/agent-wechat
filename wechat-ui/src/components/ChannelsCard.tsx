// Dedicated Channels (微信视频号) card. A subtype-51 message never falls back to
// the generic link card: it shows a video card only when the asset list confirms
// a `video/normal` copy, and an article card only after a successful lookup.

import { useEffect, useState } from 'react'
import { wechatApi } from '../api'
import { useT } from '../i18n/useT'
import { classifyChannelsCard, formatDuration } from '../media-domain'
import type { LocalMessage, MessageMedia } from '../types'
import Icon from './Icon'
import MediaFailure from './MediaFailure'
import '../styles/components/media.css'

export type ChannelsCardProps = {
  message: LocalMessage
  media?: MessageMedia | null
  /** Connection is online; offline cards offer no network action. */
  online: boolean
  onOpenVideo: (trigger: 'play' | 'download') => void
  onOpenCover: (trigger: 'cover' | 'cover-action') => void
  onRetryLookup: () => void
  retrying: boolean
}

type CoverStatus = 'idle' | 'loading' | 'ready' | 'missing' | 'failed'

export default function ChannelsCard({
  message,
  media = null,
  online,
  onOpenVideo,
  onOpenCover,
  onRetryLookup,
  retrying,
}: ChannelsCardProps) {
  const t = useT()
  const info = classifyChannelsCard(message, media)
  const confirmed = info.kind === 'video' || info.kind === 'article'
  const duration = info.kind === 'video' ? formatDuration(info.durationSeconds) : null
  const coverContentUrl = confirmed ? info.coverAsset?.contentUrl?.trim() : null
  const [coverStatus, setCoverStatus] = useState<CoverStatus>('idle')
  const [coverUrl, setCoverUrl] = useState<string | null>(null)

  useEffect(() => {
    let active = true
    setCoverUrl(null)
    if (!coverContentUrl) {
      const state = info.coverAsset?.state
      setCoverStatus(!info.coverAsset
        ? 'missing'
        : state === 'pending'
          ? 'loading'
          : info.coverAsset.reason || state === 'expired' || state === 'unsupported' || state === 'failed'
            ? 'failed'
            : 'missing')
      return () => {
        active = false
      }
    }
    if (!online) {
      setCoverStatus('idle')
      return () => {
        active = false
      }
    }
    setCoverStatus('loading')
    void wechatApi.loadMediaCached(coverContentUrl)
      .then((url) => {
        if (!active)
          return
        setCoverUrl(url)
        setCoverStatus(url ? 'ready' : 'missing')
      })
      .catch(() => {
        if (active)
          setCoverStatus('failed')
      })
    return () => {
      active = false
    }
  }, [coverContentUrl, info.coverAsset, online])

  const lookupError = info.kind === 'lookupError'
  const denied = lookupError
    && (media?.errorStatus === 403
      || media?.error === 'auth_required'
      || media?.error === 'forbidden'
      || media?.error === 'permission_denied')
  const coverReady = online && confirmed && coverStatus === 'ready' && Boolean(coverUrl)
  const coverLabel = coverStatus === 'loading'
    ? t('封面加载中')
    : coverStatus === 'failed'
      ? t('未能读取封面')
      : t('封面不可用')

  const coverVisual = (
    <span className={coverReady ? 'channels-cover' : 'channels-cover boundary'}>
      {coverReady
        ? <img src={coverUrl ?? undefined} alt="" onError={() => setCoverStatus('failed')} />
        : (
          <span className="channels-cover-placeholder">
            <Icon name={coverStatus === 'loading' ? 'image' : 'alert'} size={16} />
            {coverLabel}
          </span>
        )}
      {duration ? <span className="channels-duration">{duration}</span> : null}
    </span>
  )

  return (
    <div className="channels-card">
      {coverReady
        ? (
          <button
            type="button"
            className="channels-cover-button"
            data-media-trigger={`${message.id}:cover`}
            aria-label={t('视频号封面')}
            title={t('查看封面')}
            onClick={() => onOpenCover('cover')}
          >
            {coverVisual}
          </button>
        )
        : online && (info.kind === 'video' || (confirmed && coverStatus === 'loading')) ? coverVisual : null}

      <div className="channels-body">
        <span className="channels-brand">
          <Icon name={info.kind === 'video' ? 'video' : 'image'} size={14} />
          {t('微信视频号')}
        </span>

        {message.link?.description?.trim()
          ? <p className="channels-summary">{message.link.description.trim()}</p>
          : null}

        {message.link?.sourceName?.trim()
          ? <p className="channels-publisher">{message.link.sourceName.trim()}</p>
          : null}

        {!online
          ? <p className="channels-note" role="status">{t('账号离线，暂无法获取媒体。')}</p>
          : denied
            ? (
              <MediaFailure
                info={{
                  key: 'permission',
                  title: '无权获取媒体',
                  hint: '当前账号没有此消息的媒体读取权限。',
                  action: null,
                }}
              />
            )
            : lookupError
              ? (
                <div className="channels-note" role="status">
                  <strong>{t('暂时无法确认媒体')}</strong>
                  <p>{t('请重试读取媒体信息。')}</p>
                  <button type="button" className="channels-inline-action" disabled={retrying} onClick={onRetryLookup}>
                    <Icon name="refresh" size={13} />
                    {t('重试')}
                  </button>
                </div>
              )
              : info.kind === 'unknown'
                ? <p className="channels-note" role="status">{t('正在读取媒体信息…')}</p>
                : info.kind === 'article' && coverStatus === 'failed'
                  ? <p className="channels-note" role="status">{t('未能读取封面')}</p>
                  : null}

        {online && confirmed && (info.kind === 'video' || coverReady)
          ? (
            <div className="channels-actions">
              {info.kind === 'video'
                ? (
                  <>
                    <button
                      type="button"
                      className="channels-action primary"
                      data-media-trigger={`${message.id}:play`}
                      onClick={() => onOpenVideo('play')}
                    >
                      <Icon name="video" size={14} />
                      {t('播放')}
                    </button>
                    <button
                      type="button"
                      className="channels-action"
                      data-media-trigger={`${message.id}:download`}
                      onClick={() => onOpenVideo('download')}
                    >
                      <Icon name="archive-restore" size={14} />
                      {t('下载')}
                    </button>
                  </>
                )
                : null}
              {coverReady
                ? (
                  <button
                    type="button"
                    className="channels-action ghost"
                    data-media-trigger={`${message.id}:cover-action`}
                    onClick={() => onOpenCover('cover-action')}
                  >
                    <Icon name="image" size={14} />
                    {t('查看封面')}
                  </button>
                )
                : null}
            </div>
          )
          : null}
      </div>
    </div>
  )
}
