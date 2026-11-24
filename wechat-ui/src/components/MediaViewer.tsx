// Built-in viewer for a Channels cover or video. One component serves both
// kinds so the layer, focus return and responsive shell are identical; only the
// video kind starts and observes the shared media task.

import { useEffect, useRef, useState } from 'react'
import { WechatApiError, wechatApi } from '../api'
import { useT } from '../i18n/useT'
import {
  classifyChannelsCard,
  formatByteSize,
  type VideoTaskSnapshot,
} from '../media-domain'
import { openVideoTask } from '../media-tasks'
import { saveFile } from '../platform/files'
import { selectConnectionState } from '../store/actions'
import { useStore } from '../store/hooks'
import Icon from './Icon'
import MediaFailure from './MediaFailure'
import '../styles/components/media.css'

const VIDEO_REASON_REFRESH = new Set(['retry', 'integrity', 'expired', 'route', 'oversize', 'unsupported', 'auth', 'rejected'])

function isVideoAsset(asset: { kind?: string | null, variant?: string | null }): boolean {
  return (asset.kind ?? '').toLowerCase() === 'video'
    && (asset.variant ?? '').toLowerCase() === 'normal'
}

function sleep(ms: number): Promise<void> {
  return new Promise(resolve => window.setTimeout(resolve, ms))
}

export type MediaViewerProps = {
  onClose: () => void
}

export default function MediaViewer({ onClose }: MediaViewerProps) {
  const t = useT()
  const viewer = useStore(state => state.messages.mediaViewer)
  const message = useStore(state => {
    if (!state.messages.mediaViewer)
      return null
    return state.messages.items.find(item => item.id === state.messages.mediaViewer?.messageId) ?? null
  })
  const media = useStore(state => {
    if (!state.messages.mediaViewer)
      return null
    return state.messages.mediaByMessage[state.messages.mediaViewer.messageId] ?? null
  })
  const account = useStore(state => state.session.account)
  const online = useStore(selectConnectionState) === 'online'

  const titleRef = useRef<HTMLHeadingElement | null>(null)
  const [coverUrl, setCoverUrl] = useState<string | null>(null)
  const [coverFailed, setCoverFailed] = useState(false)
  const [snapshot, setSnapshot] = useState<VideoTaskSnapshot | null>(null)
  const [videoUrl, setVideoUrl] = useState<string | null>(null)
  const [videoError, setVideoError] = useState<string | null>(null)
  const controllerRef = useRef<ReturnType<typeof openVideoTask> | null>(null)
  const videoUrlRef = useRef<string | null>(null)

  const kind = viewer?.kind ?? 'cover'
  const info = message ? classifyChannelsCard(message, media) : null
  const coverContentUrl = info?.coverAsset?.contentUrl?.trim() || null
  const description = message?.link?.description?.trim() || ''
  const publisher = message?.link?.sourceName?.trim() || ''
  const title = kind === 'video' ? t('视频号视频') : t('视频号封面')

  useEffect(() => {
    titleRef.current?.focus({ preventScroll: true })
  }, [viewer?.messageId, viewer?.kind])

  // Cover viewer: only reads the confirmed cover asset; it never starts a
  // video transfer.
  useEffect(() => {
    let active = true
    setCoverUrl(null)
    setCoverFailed(false)
    if (!viewer || viewer.kind !== 'cover')
      return () => {
        active = false
      }
    if (!coverContentUrl || !online) {
      setCoverFailed(!coverContentUrl)
      return () => {
        active = false
      }
    }
    void wechatApi.loadMediaCached(coverContentUrl)
      .then((url) => {
        if (!active)
          return
        setCoverUrl(url)
        setCoverFailed(!url)
      })
      .catch(() => {
        if (active)
          setCoverFailed(true)
      })
    return () => {
      active = false
    }
    // The effect deliberately follows the opened asset and connection only.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [viewer?.messageId, viewer?.kind, coverContentUrl, online])

  // Video viewer: play and download share this controller. Closing it stops
  // observation; the daemon job and its ID stay saved for the next visit.
  useEffect(() => {
    if (!viewer || viewer.kind !== 'video' || !account || !message || !online)
      return () => {
        setSnapshot(null)
      }
    const controller = openVideoTask(account.id, message.id)
    controllerRef.current = controller
    const unsubscribe = controller.subscribe(setSnapshot)
    setSnapshot(null)
    void controller.open().then((result) => {
      if (controllerRef.current === controller && !result.closed)
        setSnapshot(result)
    })
    return () => {
      unsubscribe()
      controller.close()
      controllerRef.current = null
      setSnapshot(null)
    }
  }, [viewer?.messageId, viewer?.kind, account?.id, message?.id, online])

  const ready = online && snapshot?.status === 'ready'

  // Once the job is available, resolve the video copy and fetch its bytes. A
  // bounded retry bridges the short gap between the job and the asset row.
  useEffect(() => {
    if (!ready || !account || !message)
      return
    let active = true
    let created: string | null = null
    setVideoError(null)
    void (async () => {
      let contentUrl: string | null = null
      for (let attempt = 0; attempt < 4 && active; attempt++) {
        try {
          const items = await wechatApi.lookupMedia(account.id, [message.id])
          const assets = items[0]?.assets ?? []
          const normal = assets.find(asset => asset.state === 'available'
            && Boolean(asset.contentUrl?.trim())
            && isVideoAsset(asset))
          contentUrl = normal?.contentUrl?.trim() || null
          if (contentUrl)
            break
        }
        catch {
          // Keep the bounded retry; the viewer can also be reopened.
        }
        await sleep(400)
      }
      if (!active)
        return
      if (!contentUrl) {
        setVideoError(t('视频号内容暂不可用'))
        return
      }
      try {
        const url = await wechatApi.loadMedia(contentUrl)
        if (!active) {
          if (url?.startsWith('blob:'))
            URL.revokeObjectURL(url)
          return
        }
        if (!url) {
          setVideoError(t('视频号内容暂不可用'))
          return
        }
        created = url
        videoUrlRef.current = url
        setVideoUrl(url)
      }
      catch (error) {
        if (!active)
          return
        const failed = error instanceof WechatApiError && error.status === 403
          ? t('无权获取媒体')
          : t('视频号内容暂不可用')
        setVideoError(failed)
      }
    })()
    return () => {
      active = false
      if (created?.startsWith('blob:')) {
        URL.revokeObjectURL(created)
        if (videoUrlRef.current === created) {
          videoUrlRef.current = null
          setVideoUrl(null)
        }
      }
    }
  }, [ready, account?.id, message?.id, t])

  if (!viewer || !message || !account)
    return null

  const view = snapshot?.view
  const progress = view?.progress ?? null
  const bytesLabel = view && view.totalBytes !== null
    ? `${formatByteSize(view.completedBytes)} / ${formatByteSize(view.totalBytes)}`
    : ''

  async function downloadVideo(): Promise<void> {
    if (!videoUrl)
      return
    try {
      const response = await fetch(videoUrl)
      const blob = await response.blob()
      await saveFile(blob, 'channels-video.mp4')
    }
    catch {
      setVideoError(t('视频号内容暂不可用'))
    }
  }

  function runTaskAction(): void {
    const controller = controllerRef.current
    if (!controller)
      return
    if (view?.action === 'status')
      void controller.refresh()
    else if (view?.action === 'retry' || view?.action === 'refetch')
      void controller.retry()
  }

  const actionLabel = view?.action === 'status'
    ? t('查看状态')
    : view?.action === 'refetch'
      ? t('重新获取')
      : t('重试')

  const videoBody = (() => {
    if (videoUrl && !videoError && online) {
      return (
        <div className="media-video-stage">
          <video className="media-video" src={videoUrl} controls autoPlay={viewer.trigger === 'play'} playsInline />
          <div className="media-video-meta">
            <span>{bytesLabel}</span>
            <button type="button" className="media-viewer-action primary" onClick={() => void downloadVideo()}>
              <Icon name="archive-restore" size={14} />
              {t('下载')}
            </button>
          </div>
        </div>
      )
    }
    if (!online) {
      return (
        <div className="media-viewer-status warn" role="status">
          <Icon name="alert" size={18} />
          <strong>{t('暂无法获取视频')}</strong>
          <p>{t('重新连接后可查看。')}</p>
        </div>
      )
    }
    if (videoError) {
      return (
        <div className="media-viewer-status" role="status">
          <Icon name="alert" size={18} />
          <strong tabIndex={-1}>{videoError}</strong>
          <p>{t('请在手机微信查看。')}</p>
        </div>
      )
    }
    if (ready) {
      return (
        <div className="media-viewer-status" role="status">
          <Icon name="video" size={18} />
          <strong tabIndex={-1}>{t('正在获取视频')}</strong>
          <div className="media-progress indeterminate" role="progressbar" aria-label={t('获取进度')}>
            <span />
          </div>
        </div>
      )
    }
    if (snapshot?.status === 'waiting') {
      return (
        <div className="media-viewer-status warn" role="status">
          <Icon name="clock" size={18} />
          <strong tabIndex={-1}>{t('暂未获取，稍后查看')}</strong>
          <p>{t('尚未确认任务结果。')}</p>
          <button type="button" className="media-viewer-action" onClick={runTaskAction}>
            <Icon name="refresh" size={13} />
            {actionLabel}
          </button>
        </div>
      )
    }
    if (snapshot?.status === 'failed' && view) {
      const showFailureCard = VIDEO_REASON_REFRESH.has(view.key ?? '') && view.action !== null
      if (showFailureCard) {
        return (
          <MediaFailure
            info={{
              key: view.key === 'expired' ? 'expired' : view.key === 'integrity' ? 'integrity' : view.key === 'unsupported' ? 'unsupported' : 'retry',
              title: view.title,
              hint: view.hint,
              action: view.action === 'refetch' ? 'refetch' : 'retry',
            }}
            onRetry={runTaskAction}
          />
        )
      }
      return (
        <div className="media-viewer-status" role="status">
          <Icon name="alert" size={18} />
          <strong tabIndex={-1}>{t(view.title)}</strong>
          <p>{t(view.hint)}</p>
          {view.action
            ? (
              <button type="button" className="media-viewer-action" onClick={runTaskAction}>
                <Icon name="refresh" size={13} />
                {actionLabel}
              </button>
            )
            : null}
        </div>
      )
    }
    return (
      <div className="media-viewer-status" role="status">
        <Icon name="video" size={18} />
        <strong tabIndex={-1}>{t('正在获取视频')}</strong>
        {progress !== null
          ? (
            <div
              className="media-progress"
              role="progressbar"
              aria-label={t('获取进度')}
              aria-valuemin={0}
              aria-valuemax={100}
              aria-valuenow={progress}
            >
              <span style={{ width: `${progress}%` }} />
            </div>
          )
          : (
            <div className="media-progress indeterminate" role="progressbar" aria-label={t('获取进度')}>
              <span />
            </div>
          )}
        {bytesLabel ? <p className="media-progress-label">{bytesLabel}</p> : null}
      </div>
    )
  })()

  const coverBody = (
    <div className="media-cover-body">
      {!online
        ? <p className="media-viewer-status" role="status">{t('账号离线，暂无法获取媒体。')}</p>
        : coverUrl
          ? <img className="media-cover-image" src={coverUrl} alt="" onError={() => { setCoverUrl(null); setCoverFailed(true) }} />
          : (
            <div className="media-viewer-status" role="status">
              <Icon name={coverFailed ? 'alert' : 'image'} size={18} />
              <strong tabIndex={-1}>{coverFailed ? t('未能读取封面') : t('封面加载中')}</strong>
            </div>
          )}
      {description ? <p className="media-caption">{description}</p> : null}
      {publisher ? <p className="media-caption-publisher">{publisher}</p> : null}
    </div>
  )

  return (
    <>
      <div className="media-viewer-scrim" aria-hidden="true" onClick={onClose} />
      <section
        className="media-viewer"
        role="dialog"
        aria-modal="true"
        aria-labelledby="media-viewer-title"
      >
        <header className="media-viewer-head">
          <button type="button" className="media-viewer-back" onClick={onClose} aria-label={t('返回会话')}>
            <Icon name="chevron-left" size={18} />
            <span>{t('返回会话')}</span>
          </button>
          <div className="media-viewer-title">
            <strong id="media-viewer-title" ref={titleRef} tabIndex={-1}>{title}</strong>
            {publisher ? <span>{publisher}</span> : null}
          </div>
          <button type="button" className="media-viewer-close" title={t('关闭查看器')} aria-label={t('关闭查看器')} onClick={onClose}>
            <Icon name="close" size={16} />
          </button>
        </header>
        <div className="media-viewer-body">
          {kind === 'video'
            ? (
              <>
                {videoBody}
                {description ? <p className="media-caption media-video-caption">{description}</p> : null}
              </>
            )
            : coverBody}
        </div>
        <span className="visually-hidden" aria-live="polite">
          {snapshot?.status === 'waiting' ? t('暂未获取，稍后查看') : ''}
        </span>
      </section>
    </>
  )
}
