// One timeline bubble. The Vue component's props become props and its emits
// become callbacks; every type it rendered is kept: text with emoticons, images,
// video, voice, files, quote blocks, link and location cards, friend request
// cards, group sender labels, send state and the media placeholder states.

import { Fragment, useEffect, useRef, useState } from 'react'
import { WechatApiError, wechatApi } from '../api'
import { splitEmoticonSegments } from '../emoticons'
import { isNetworkError } from '../errors'
import { formatClock, isOwnMessage, messageText, messageTypeLabel, threadName } from '../format'
import {
  clampHistoryQuote,
  historyBodyText,
  historyCardTitle,
  parseChannelsQuote,
  parseHistoryBody,
  parseHistoryQuote,
  quoteKind,
} from '../history'
import { useT } from '../i18n/useT'
import {
  classifyMediaReason,
  isChannelsMessage,
  loadFailureRetryable,
  mediaFailureFor,
  nextMediaLoadAttempt,
  pickMediaAsset,
  type MediaReasonInfo,
  type MediaRenderKind,
  type VideoTaskController,
} from '../media-domain'
import { openVideoTask } from '../media-tasks'
import { isTerminalOperation, operationOutcomeMessage } from '../operations'
import { openHistoryViewer, openMediaViewer, retryMessageMedia } from '../store/actions'
import type {
  AccountSummary,
  LinkCard,
  LocalMessage,
  MessageMedia,
  Thread,
} from '../types'
import ChannelsCard from './ChannelsCard'
import Icon from './Icon'
import LoadingDots from './LoadingDots'
import MediaFailure from './MediaFailure'
import ThreadAvatar from './ThreadAvatar'
import VoiceBubble from './VoiceBubble'
import '../styles/components/history.css'
import '../styles/components/messages.css'

// Version placeholder WeChat puts in some forwarded card titles; the real title
// then lives in the description field.
const LINK_TITLE_PLACEHOLDER = '当前微信版本不支持展示该内容，请升级至最新版本。'

/** Object-URL slots of one bubble: image, voice, file, video poster and video. */
type MediaSlot = 'image' | 'voice' | 'file' | 'poster' | 'video'

type GroupPosition = 'single' | 'first' | 'middle' | 'last'

export type MessageBubbleProps = {
  message: LocalMessage
  thread: Thread
  account: AccountSummary
  media?: MessageMedia | null
  groupPosition?: GroupPosition
  /** Connection is online; offline media cards offer no network action. */
  online?: boolean
  /** Flash class applied by the list after a jump to this message. */
  className?: string
  /** Target of the list's jump-to-message lookup (the Vue fallthrough attribute). */
  dataMid?: string
  onReply?: () => void
  onPreview?: (src: string) => void
}

function sizeLabel(bytes: number): string {
  if (bytes >= 1024 * 1024)
    return `${(bytes / 1024 / 1024).toFixed(1)} MB`
  if (bytes >= 1024)
    return `${Math.round(bytes / 1024)} KB`
  return `${bytes} B`
}

function sleep(ms: number): Promise<void> {
  return new Promise(resolve => window.setTimeout(resolve, ms))
}

export default function MessageBubble({
  message,
  thread,
  account,
  media = null,
  groupPosition = 'single',
  online = true,
  className,
  dataMid,
  onReply,
  onPreview,
}: MessageBubbleProps) {
  const t = useT()

  const own = isOwnMessage(message)
  const isGroup = thread.kind === 'group'
  const isGroupStart = groupPosition === 'single' || groupPosition === 'first'
  const groupedBubble = groupPosition === 'first' || groupPosition === 'middle'
  const friendRequestCard = message.friendRequest ?? null

  // A type 37 copy without the request XML (the outgoing direction) has nothing
  // to parse, so it renders as a system notice.
  const system = message.type === 10000
    || (message.type === 37 && !message.friendRequest)
    || (!message.senderId && !message.direction)

  const baseText = messageText(message)
  // The body is content; only the type label fallback is translated.
  const displayText = message.body?.trim()
    ? baseText
    : t(messageTypeLabel(message.type, message.appMessageType))
  const systemText = message.type === 37 && !message.friendRequest
    ? t('已发出好友申请，等待对方通过')
    : displayText

  const senderName = (() => {
    if (!isGroup)
      return t(threadName(thread))
    const senderId = message.senderId
    if (!senderId)
      return t('群成员', undefined, 'sender')
    const member = thread.avatarMembers?.find(item => item.id === senderId)
    return member?.displayName || senderId
  })()
  const senderUsername = isGroup ? message.senderId : thread.peerId
  const ownAvatarName = account.ownUsername?.trim() || t('我')

  const quoteSender = message.quote?.senderName?.trim() ?? ''
  const quote = message.quote
  const quoteType = quoteKind(quote)
  /** Channels quote: publisher plus title/description only, never media. */
  const channelsQuote = quoteType === 'channels' ? parseChannelsQuote(quote) : null
  /** Forwarded chat history quote: readable server text, clamped for the bubble. */
  const historyQuote = quoteType === 'history' ? parseHistoryQuote(quote) : null
  const historyQuotePreview = historyQuote?.readable
    ? clampHistoryQuote(historyBodyText(historyQuote), { maxChars: 280, maxLines: 3 })
    : ''
  const channelsPublisher = channelsQuote?.publisher || t('微信视频号')
  const channelsText = channelsQuote
    ? (channelsQuote.description || channelsQuote.title || channelsQuote.body)
    : ''

  // A forwarded chat history arrives as one server-rendered body. The card
  // replaces that raw text only for the agreed subtypes.
  const history = parseHistoryBody(message.body)
  const historyCard = history.marker
    && (message.appMessageType === 19 || message.appMessageType === 40)

  /** Quoted content preview: a link quote shows its title, the rest a label. */
  const quotePreview = (() => {
    const quote = message.quote
    if (!quote)
      return ''
    const linkTitle = quote.embeddedLink?.title?.trim() ?? ''
    if (linkTitle)
      return linkTitle
    const raw = quote.embeddedText?.trim() ?? ''
    if (raw.startsWith('[Link]')) {
      // No embeddedLink metadata: strip the daemon's [Link] prefix and keep the
      // first line, which is the title.
      return raw.replace(/^\[Link\]\s*/, '').split('\n')[0]?.trim() || raw
    }
    if (raw)
      return raw
    if (quote.embeddedImage)
      return t('[图片]')
    switch (quote.type) {
      case 34:
        return t('[语音]')
      case 43:
        return t('[视频]')
      case 47:
        return t('[表情]')
      case 49:
        return quote.embeddedLink?.url ? t('[链接]') : t('[卡片]')
      default:
        return ''
    }
  })()

  const quoteLinkUrl = message.quote?.embeddedLink?.url?.trim() ?? ''

  async function openExternalLink(url: string): Promise<void> {
    try {
      await wechatApi.openExternalUrl(url)
    }
    catch {
      // Fall back to the embedded browser when the backend is unavailable.
      window.open(url, '_blank', 'noopener')
    }
  }

  function openQuoteLink(): void {
    if (quoteType !== 'plain' || !quoteLinkUrl)
      return
    void openExternalLink(quoteLinkUrl)
  }

  // Official accounts (gh_) and OpenIM customer service need no friendship.
  const isOfficialPeer = (() => {
    const peer = (thread.peerId || thread.id).trim()
    return peer.startsWith('gh_') || peer.endsWith('@openim')
  })()

  const linkCard = (() => {
    const link = message.link
    if (!link || isChannelsMessage(message))
      return null
    const title = link.title?.trim() ?? ''
    const description = link.description?.trim() ?? ''
    if (!title && !description && !link.url?.trim())
      return null
    // Some forwarded cards put the real title in the description and a version
    // placeholder in the title: show them swapped.
    let card = link
    if (title === LINK_TITLE_PLACEHOLDER && description)
      card = { ...link, title: description, description: '' }
    // Article cards without a source name borrow the conversation title so the
    // card looks like the WeChat original.
    const sourceName = card.sourceName?.trim()
      || (isOfficialPeer ? t(threadName(thread)) : '')
    if (sourceName && sourceName !== (card.sourceName ?? ''))
      card = { ...card, sourceName }
    return card
  })()

  async function openLinkCard(link: LinkCard): Promise<void> {
    const url = link.url?.trim()
    if (!url)
      return
    await openExternalLink(url)
  }

  const locationText = (() => {
    const location = message.location
    if (!location)
      return ''
    return [location.name, location.address].filter(Boolean).join(' · ')
      || `${location.latitude.toFixed(5)}, ${location.longitude.toFixed(5)}`
  })()

  const mediaKind: MediaRenderKind | null = (() => {
    if (message.localMedia)
      return null
    switch (message.type) {
      case 3:
      case 47:
        return 'image'
      case 34:
        return 'voice'
      case 43:
        return 'video'
      case 49:
        return message.appMessageType === 6 ? 'file' : null
      default:
        return null
    }
  })()

  const mediaAssets = media?.assets ?? []
  const imageAsset = mediaKind === 'image' ? pickMediaAsset(mediaAssets, 'image') : null
  const voiceAsset = mediaKind === 'voice' ? pickMediaAsset(mediaAssets, 'voice') : null
  const videoAsset = mediaKind === 'video' ? pickMediaAsset(mediaAssets, 'video') : null
  const fileAsset = mediaKind === 'file' ? pickMediaAsset(mediaAssets, 'file') : null

  const videoAttachment = mediaKind === 'video'
    ? (mediaAssets.find(asset =>
      (asset.kind ?? '').toLowerCase().includes('video')
      || (asset.contentType ?? '').toLowerCase().includes('video'),
    ) ?? null)
    : null

  const videoPosterAsset = (() => {
    if (mediaKind !== 'video')
      return null
    const available = mediaAssets.filter(asset =>
      asset.state === 'available' && Boolean(asset.contentUrl?.trim()),
    )
    const poster = available.find(asset => asset.variant === 'thumbnail')
      ?? available.find(asset => (asset.contentType ?? '').toLowerCase().startsWith('image/'))
    if (!poster)
      return null
    return { url: poster.contentUrl ?? poster.preview?.contentUrl ?? null }
  })()

  // A fully cached video loads its bytes without a network cost; an uncached one
  // waits for the play button.
  const videoReadyAsset = (() => {
    if (mediaKind !== 'video')
      return null
    return videoAsset && videoAsset.state === 'available' && Boolean(videoAsset.contentUrl?.trim())
      ? videoAsset
      : null
  })()

  const channels = isChannelsMessage(message)
  const [mediaReadFailure, setMediaReadFailure] = useState<Partial<Record<MediaRenderKind, MediaReasonInfo | null>>>({})

  /**
   * Structured failure of the copy this bubble renders. A matching available
   * asset always wins so valid cached bytes never show a failure card.
   */
  function failureFor(renderKind: MediaRenderKind): MediaReasonInfo | null {
    return mediaFailureFor({
      kind: renderKind,
      assets: mediaAssets,
      media,
      online,
      messageType: message.type,
      readFailure: mediaReadFailure[renderKind] ?? null,
    })
  }

  const imageFailure = mediaKind === 'image' ? failureFor('image') : null
  const videoFailure = mediaKind === 'video' ? failureFor('video') : null
  const fileFailure = mediaKind === 'file' ? failureFor('file') : null

  const ownedObjectUrls = useRef<Set<string>>(new Set())
  const mediaLoadSeq = useRef(0)
  const videoPlaySeq = useRef(0)
  const videoControllerRef = useRef<VideoTaskController | null>(null)
  const failureTitleRef = useRef<HTMLElement | null>(null)
  const rowRef = useRef<HTMLDivElement | null>(null)
  const slotsRef = useRef<Record<MediaSlot, string | null>>({
    image: null,
    voice: null,
    file: null,
    poster: null,
    video: null,
  })
  const [slots, setSlots] = useState<Record<MediaSlot, string | null>>(slotsRef.current)
  const [videoPlayState, setVideoPlayState] = useState<'idle' | 'loading' | 'ready' | 'failed' | 'waiting'>('idle')
  const [mediaRetrying, setMediaRetrying] = useState(false)
  const [mediaRetryFocus, setMediaRetryFocus] = useState(false)
  // Bumped by a manual retry so the read effect runs again even when the
  // content URL did not change.
  const [mediaLoadAttempt, setMediaLoadAttempt] = useState(0)

  useEffect(() => {
    if (!mediaRetryFocus)
      return
    const target = rowRef.current?.querySelector<HTMLElement>('.media-failure-action:not(:disabled)')
      ?? failureTitleRef.current ?? rowRef.current
    target?.focus({ preventScroll: true })
    setMediaRetryFocus(false)
  }, [mediaRetryFocus])

  async function retryMedia(quality?: 'normal' | 'best'): Promise<void> {
    if (mediaRetrying)
      return
    setMediaRetrying(true)
    try {
      await retryMessageMedia(account.id, message.id, quality)
    }
    finally {
      setMediaRetrying(false)
      setMediaLoadAttempt(current => nextMediaLoadAttempt(current))
      setMediaRetryFocus(true)
    }
  }

  /**
   * Blob URLs this component created itself are revoked when replaced or
   * unmounted. Shared-cache URLs (loadMediaCached) belong to the cache and must
   * never be revoked here.
   */
  function setSlotUrl(slot: MediaSlot, next: string | null, owned: boolean): void {
    const previous = slotsRef.current[slot]
    if (previous && previous !== next && previous.startsWith('blob:') && ownedObjectUrls.current.has(previous)) {
      ownedObjectUrls.current.delete(previous)
      URL.revokeObjectURL(previous)
    }
    if (next && next.startsWith('blob:') && owned)
      ownedObjectUrls.current.add(next)
    if (previous === next)
      return
    const updated = { ...slotsRef.current, [slot]: next }
    slotsRef.current = updated
    setSlots(updated)
  }

  async function loadMediaObjectUrl(
    slot: MediaSlot,
    contentUrl: string | null | undefined,
    seq: number,
    cached = true,
  ): Promise<void> {
    try {
      // Regular media go through the memory cache; full video bytes are large
      // and load directly.
      const url = await (cached ? wechatApi.loadMediaCached(contentUrl) : wechatApi.loadMedia(contentUrl))
      if (seq !== mediaLoadSeq.current) {
        if (url && url.startsWith('blob:') && !cached)
          URL.revokeObjectURL(url)
        return
      }
      setSlotUrl(slot, url, !cached)
    }
    catch (error) {
      if (seq !== mediaLoadSeq.current)
        return
      setSlotUrl(slot, null, false)
      if (slot === 'image' || slot === 'voice' || slot === 'video' || slot === 'file') {
        const status = error instanceof WechatApiError ? error.status : null
        const reason = error instanceof WechatApiError
          ? error.code
          : (isNetworkError(error) ? 'network_error' : '')
        // The card claims a retry only when this read can actually be retried.
        const retryable = loadFailureRetryable({ status, reason })
        const failure = classifyMediaReason({ reason, status, retryable })
        if (failure)
          setMediaReadFailure(previous => ({ ...previous, [slot]: failure }))
      }
    }
  }

  const imageContentUrl = imageAsset?.contentUrl
  const voiceContentUrl = voiceAsset?.contentUrl
  const fileContentUrl = fileAsset?.contentUrl
  const posterContentUrl = videoPosterAsset?.url
  const readyVideoContentUrl = videoReadyAsset?.contentUrl

  useEffect(() => {
    const seq = ++mediaLoadSeq.current
    setMediaReadFailure({})
    void loadMediaObjectUrl('image', imageContentUrl, seq)
    void loadMediaObjectUrl('voice', voiceContentUrl, seq)
    void loadMediaObjectUrl('file', fileContentUrl, seq)
    void loadMediaObjectUrl('poster', posterContentUrl, seq)
    void loadMediaObjectUrl('video', readyVideoContentUrl, seq, false)
    // The Vue watcher tracked exactly these five source URLs. A manual retry
    // also bumps `mediaLoadAttempt` so unchanged URLs are read again.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [imageContentUrl, voiceContentUrl, fileContentUrl, posterContentUrl, readyVideoContentUrl, mediaLoadAttempt])

  useEffect(() => () => {
    mediaLoadSeq.current += 1
    videoPlaySeq.current += 1
    // Stop observing an inline video transfer; the daemon job keeps running.
    videoControllerRef.current?.close()
    videoControllerRef.current = null
    // Only this component's own blob URLs are released; shared-cache URLs stay
    // valid for the next visit (the cache LRU manages its memory).
    for (const url of ownedObjectUrls.current)
      URL.revokeObjectURL(url)
    ownedObjectUrls.current.clear()
  }, [])

  /** Plays the full video after a click through the shared normal-quality task. */
  async function playVideo(): Promise<void> {
    if (videoPlayState === 'loading')
      return
    const accountId = account.id
    const messageId = message.id
    const seq = ++videoPlaySeq.current
    setVideoPlayState('loading')
    try {
      let contentUrl = videoReadyAsset?.contentUrl?.trim() || null
      if (!contentUrl) {
        const controller = openVideoTask(accountId, messageId)
        videoControllerRef.current = controller
        const result = await controller.open()
        if (seq !== videoPlaySeq.current)
          return
        if (result.status === 'waiting') {
          setVideoPlayState('waiting')
          return
        }
        if (result.status !== 'ready')
          throw new Error('video_unavailable')
        const fresh = await wechatApi.lookupMedia(accountId, [messageId])
        const assets = fresh[0]?.assets ?? []
        const normal = assets.find(asset =>
          asset.state === 'available'
          && Boolean(asset.contentUrl?.trim())
          && (asset.contentType ?? '').toLowerCase().includes('video'),
        ) ?? assets.find(asset =>
          asset.state === 'available'
          && Boolean(asset.contentUrl?.trim())
          && asset.variant !== 'thumbnail',
        )
        contentUrl = normal?.contentUrl?.trim() || null
      }
      if (!contentUrl)
        throw new Error('video_unavailable')
      const url = await wechatApi.loadMedia(contentUrl)
      if (seq !== videoPlaySeq.current) {
        if (url && url.startsWith('blob:'))
          URL.revokeObjectURL(url)
        return
      }
      setSlotUrl('video', url, true)
      setVideoPlayState('ready')
    }
    catch {
      if (seq === videoPlaySeq.current)
        setVideoPlayState('failed')
    }
  }

  const imageObjectUrl = slots.image
  const voiceObjectUrl = slots.voice
  const videoObjectUrl = slots.video
  const fileObjectUrl = slots.file
  const videoPosterUrl = slots.poster

  const fileName = fileAsset?.filename?.trim() || t('文件')
  const fileSize = fileAsset?.byteLength ?? 0

  const mediaPlaceholder = (() => {
    switch (mediaKind) {
      case 'image':
        return message.type === 47 ? t('[表情]') : t('[图片]')
      case 'voice':
        return t('[语音]')
      case 'video':
        return t('[视频]')
      case 'file':
        return t('[文件]')
      default:
        return ''
    }
  })()

  const mediaStateLabel = (() => {
    switch (media?.state) {
      case 'pending':
        return mediaKind === 'voice' || message.type === 47 ? t('加载中') : t('正在获取媒体…')
      case 'expired':
        return mediaKind === 'voice' || message.type === 47 ? t('已过期') : ''
      case 'unsupported':
        return t('不支持')
      case 'missing':
        return media?.error ? t('获取失败') : ''
      default:
        return ''
    }
  })()

  const isVoice = message.localMedia?.kind === 'voice' || mediaKind === 'voice'
  const voiceSrc = message.localMedia?.kind === 'voice'
    ? message.localMedia.url
    : voiceObjectUrl
  const voiceStateLabel = voiceSrc
    ? ''
    : message.localMedia
      ? t('无法读取语音')
      : mediaStateLabel || t('语音暂不可用')
  // A playable voice copy always wins; the shared card only replaces the
  // waveform when the copy this bubble renders has a structured failure.
  const voiceFailure = mediaKind === 'voice' && !voiceSrc ? failureFor('voice') : null

  const isImage = message.localMedia?.kind === 'image' || mediaKind === 'image'
  const imageSrc = message.localMedia?.kind === 'image'
    ? message.localMedia.url
    : imageObjectUrl
  const imageStateLabel = imageSrc
    ? ''
    : message.localMedia
      ? t('无法读取图片')
      : mediaStateLabel || t('图片暂不可用')

  // A pure image message uses the image as the bubble; a quote, link or
  // location keeps the regular bubble structure. A failed image uses the
  // shared bubble failure card plus its timestamps.
  const isImageOnly = isImage && !imageFailure && !quotePreview && !linkCard && !locationText

  // While the media is in flight the placeholder square shows a spinner.
  const isImageLoading = !imageSrc && media?.state === 'pending'

  const canReply = Boolean(message.serverId?.trim())

  function previewImage(src: string | null | undefined): void {
    if (message.type !== 47 && src)
      onPreview?.(src)
  }

  const friendRequestName = friendRequestCard
    ? (friendRequestCard.fromNickname?.trim() || friendRequestCard.fromUsername?.trim() || '')
    : ''
  // The server status wins; accepting or declining updates the card immediately
  // so the whole list does not have to reload.
  const friendRequestStatus = friendRequestCard?.status ?? 'pending'
  const [friendRequestLocalStatus, setFriendRequestLocalStatus] = useState<'pending' | 'accepted' | 'declined' | null>(null)
  const friendRequestEffectiveStatus = friendRequestLocalStatus ?? friendRequestStatus
  const [friendRequestProcessing, setFriendRequestProcessing] = useState(false)
  const [friendRequestError, setFriendRequestError] = useState('')

  async function actOnCard(action: 'accept' | 'decline'): Promise<void> {
    if (!friendRequestCard?.fromUsername?.trim() || friendRequestProcessing)
      return
    setFriendRequestProcessing(true)
    setFriendRequestError('')
    const failing = action === 'accept'
      ? t('未成功，请稍后在通讯录里重试。')
      : t('拒绝失败，请稍后重试。')
    try {
      // Resolve the canonical request row so the verified accept path can check
      // its current version; the message card itself carries no request ID.
      const page = await wechatApi.listContactRequests(account.id, { direction: 'incoming', limit: 200 })
      const request = page.items.find(item => item.peerId === friendRequestCard.fromUsername)
      if (!request)
        throw new Error('contact_request_not_found')
      let operation = action === 'accept'
        ? await wechatApi.acceptContactRequest(account.id, request.id, request.version)
        : await wechatApi.deleteContactRequest(account.id, request.id, request.version)
      for (let attempt = 0; attempt < 20 && !isTerminalOperation(operation.state); attempt++) {
        await sleep(1000)
        operation = await wechatApi.getOperation(account.id, operation.id)
      }
      if (operation.state === 'succeeded')
        setFriendRequestLocalStatus(action === 'accept' ? 'accepted' : 'declined')
      else if (operation.state === 'needs_review')
        setFriendRequestError(t(operationOutcomeMessage(operation.state)))
      else
        setFriendRequestError(failing)
    }
    catch {
      setFriendRequestError(t('操作失败，请稍后重试。'))
    }
    finally {
      setFriendRequestProcessing(false)
    }
  }

  const showText = (() => {
    if (message.localMedia)
      return false
    if (mediaKind)
      return false
    if (channels)
      return false
    if (friendRequestCard)
      return false
    // The link card already shows title/description/address, so the raw body
    // ([Link] title + URL) is not repeated.
    if (linkCard)
      return false
    if (historyCard)
      return false
    const text = baseText.trim()
    if (!text)
      return false
    if (locationText && text === locationText)
      return false
    return true
  })()

  // The body splits into text runs and emoji runs ([emoticon name] -> emoji).
  const bubbleSegments = splitEmoticonSegments(displayText)

  const sendStatus = (() => {
    if (!message.local && !message.pending && !message.sendState)
      return ''
    if (message.sendError)
      return message.sendError
    switch (message.sendState) {
      case 'accepted':
        return ''
      case 'failed':
        return t('发送失败')
      case 'needs_review':
        return t('发送结果待确认')
      case 'cancelled':
        return t('已取消')
      default:
        return t('发送中')
    }
  })()

  const rowClassName = [
    'message-row',
    own ? 'own' : '',
    isGroupStart ? 'group-start' : 'grouped',
    className,
  ].filter(Boolean).join(' ')

  if (system) {
    return (
      <div className={className ? `system-row ${className}` : 'system-row'} data-mid={dataMid}>
        <span className="system-text">{systemText}</span>
      </div>
    )
  }

  const bubbleClassName = [
    'bubble',
    own ? 'own' : '',
    channels ? 'channels-bubble' : '',
    message.pending ? 'pending' : '',
    message.sendError ? 'error' : '',
    groupedBubble ? 'grouped-bubble' : '',
  ].filter(Boolean).join(' ')

  const meta = (
    <div className="bubble-meta">
      {sendStatus ? <span className="send-status">{sendStatus}</span> : null}
      <span className="bubble-time">{formatClock(message.createdAt)}</span>
      {own && !sendStatus ? <Icon name="check" size={12} className="read-check" /> : null}
    </div>
  )

  const mediaPlaceholderTitle = `${mediaPlaceholder}${mediaStateLabel ? ` · ${mediaStateLabel}` : ''}`

  return (
    <div
      ref={rowRef}
      className={rowClassName}
      data-mid={dataMid}
      tabIndex={-1}
    >
      {!own && (
        <ThreadAvatar
          className="message-avatar"
          accountId={account.id}
          name={senderName || '?'}
          username={senderUsername}
          size={34}
        />
      )}

      <div className="message-stack">
        {isImageOnly
          ? (
            <div className={own ? 'image-line own' : 'image-line'}>
              {imageSrc
                ? (
                  <img
                    className={[
                      'image-content',
                      message.pending ? 'pending' : '',
                      message.sendError ? 'error' : '',
                      message.type !== 47 ? 'clickable' : '',
                    ].filter(Boolean).join(' ')}
                    src={imageSrc}
                    alt=""
                    onClick={() => previewImage(imageSrc)}
                  />
                )
                : isImageLoading
                  ? (
                    <span className="image-loading-box">
                      <LoadingDots />
                    </span>
                  )
                  : (
                    <span
                      className="image-placeholder"
                      title={`${mediaPlaceholder}${imageStateLabel ? ` · ${imageStateLabel}` : ''}`}
                    >
                      <Icon name="image" size={20} />
                    </span>
                  )}
              <div className={message.sendError ? 'image-meta error' : 'image-meta'}>
                {sendStatus ? <span className="send-status">{sendStatus}</span> : null}
                <span>{formatClock(message.createdAt)}</span>
                {own && !sendStatus ? <Icon name="check" size={12} className="read-check" /> : null}
              </div>
            </div>
          )
          : isVoice
            ? (
              <div className={own ? 'voice-line own' : 'voice-line'}>
                <div className={['bubble', 'voice-bubble', own ? 'own' : '', message.pending ? 'pending' : '', message.sendError ? 'error' : '', groupedBubble ? 'grouped-bubble' : ''].filter(Boolean).join(' ')}>
                  <div className="voice-row">
                    {voiceFailure
                      ? (
                        <MediaFailure
                          info={voiceFailure}
                          titleRef={failureTitleRef}
                          retrying={mediaRetrying}
                          onRetry={() => void retryMedia('best')}
                        />
                      )
                      : (
                        <VoiceBubble
                          src={voiceSrc}
                          own={own}
                          stateLabel={voiceStateLabel}
                        />
                      )}
                  </div>
                  {meta}
                </div>
              </div>
            )
            : (
              <div className={bubbleClassName}>
                {message.localMedia
                  ? (
                    <div className="local-media">
                      {message.localMedia.kind === 'image' && message.localMedia.url
                        ? <img src={message.localMedia.url} alt="" />
                        : message.localMedia.kind === 'video' && message.localMedia.url
                          ? <video src={message.localMedia.url} controls preload="metadata" />
                          : (
                            <div className="local-file">
                              <span className="local-file-icon"><Icon name="paperclip" size={16} /></span>
                              <span className="local-file-meta">
                                <span className="local-file-name">{message.localMedia.name}</span>
                                <span className="local-file-size">{sizeLabel(message.localMedia.size)}</span>
                              </span>
                            </div>
                          )}
                    </div>
                  )
                  : null}

                {!message.localMedia && mediaKind
                  ? (
                    <div className="local-media server-media">
                      {mediaKind === 'image'
                        ? (
                          imageFailure
                            ? (
                              <MediaFailure
                                info={imageFailure}
                                titleRef={failureTitleRef}
                                retrying={mediaRetrying}
                                onRetry={() => void retryMedia('best')}
                              />
                            )
                            : (
                              <>
                                {imageObjectUrl
                                  ? (
                                    <img
                                      src={imageObjectUrl}
                                      alt=""
                                      className="image-content clickable"
                                      onClick={() => previewImage(imageObjectUrl)}
                                    />
                                  )
                                  : isImageLoading
                                    ? (
                                      <span className="image-loading-box" role="status" aria-label={t('正在获取媒体…')}>
                                        <LoadingDots />
                                      </span>
                                    )
                                    : (
                                      <span className="image-placeholder" title={mediaPlaceholderTitle}>
                                        <Icon name="image" size={20} />
                                      </span>
                                    )}
                              </>
                            )
                        )
                        : mediaKind === 'video'
                          ? (
                            videoFailure
                              ? (
                                <MediaFailure
                                  info={videoFailure}
                                  titleRef={failureTitleRef}
                                  retrying={mediaRetrying}
                                  onRetry={() => void retryMedia('normal')}
                                />
                              )
                              : (
                                <>
                                  {videoObjectUrl
                                    ? <video src={videoObjectUrl} controls autoPlay preload="metadata" />
                                    : videoPosterUrl || videoAttachment
                                      ? (
                                        <button
                                          type="button"
                                          className="video-poster"
                                          disabled={videoPlayState === 'loading'}
                                          title={videoPlayState === 'failed' ? t('加载失败，点击重试') : t('点击播放视频')}
                                          onClick={() => void playVideo()}
                                        >
                                          {videoPosterUrl ? <img src={videoPosterUrl} alt="" /> : null}
                                          <span className="video-poster-mask">
                                            <Icon name="video" size={20} />
                                            <span className="video-poster-label">
                                              {videoPlayState === 'loading'
                                                ? t('视频加载中…')
                                                : videoPlayState === 'failed'
                                                  ? t('加载失败，点击重试')
                                                  : videoPlayState === 'waiting'
                                                    ? t('暂未获取，稍后查看')
                                                    : t('点击播放视频')}
                                            </span>
                                          </span>
                                        </button>
                                      )
                                      : (
                                        <span className="media-placeholder">
                                          <Icon name="video" size={14} />
                                          {mediaPlaceholder}
                                          {mediaStateLabel ? ` · ${mediaStateLabel}` : ''}
                                        </span>
                                      )}
                                </>
                              )
                          )
                          : (
                            fileFailure
                              ? (
                                <MediaFailure
                                  info={fileFailure}
                                  titleRef={failureTitleRef}
                                  retrying={mediaRetrying}
                                  onRetry={() => void retryMedia('best')}
                                />
                              )
                              : (
                                <>
                                  {fileObjectUrl
                                    ? (
                                      <a className="local-file server-file" href={fileObjectUrl} download={fileName}>
                                        <span className="local-file-icon"><Icon name="paperclip" size={16} /></span>
                                        <span className="local-file-meta">
                                          <span className="local-file-name">{fileName}</span>
                                          {fileSize > 0
                                            ? <span className="local-file-size">{sizeLabel(fileSize)}</span>
                                            : null}
                                        </span>
                                      </a>
                                    )
                                    : (
                                      <span className="media-placeholder">
                                        <Icon name="paperclip" size={14} />
                                        {mediaPlaceholder}
                                        {mediaStateLabel ? ` · ${mediaStateLabel}` : ''}
                                      </span>
                                    )}
                                </>
                              )
                          )}
                    </div>
                  )
                  : null}

                {channels
                  ? (
                    <ChannelsCard
                      message={message}
                      media={media}
                      online={online}
                      onOpenVideo={(trigger) => openMediaViewer({ messageId: message.id, kind: 'video', trigger })}
                      onOpenCover={trigger => openMediaViewer({ messageId: message.id, kind: 'cover', trigger })}
                      onRetryLookup={() => void retryMedia()}
                      retrying={mediaRetrying}
                    />
                  )
                  : null}

                {historyCard
                  ? (
                    <div className="history-card">
                      <div className="history-card-head">
                        <span className="history-card-icon"><Icon name="file" size={15} /></span>
                        <span className="history-card-title">{historyCardTitle(history.title, t('群聊的聊天记录'))}</span>
                      </div>
                      {history.preview
                        ? <p className="history-card-preview">{history.preview}</p>
                        : null}
                      <div className="history-card-foot">
                        {history.readable
                          ? (
                            <button
                              type="button"
                              className="history-card-open"
                              data-history-trigger={`${message.id}:card`}
                              onClick={() => openHistoryViewer({ messageId: message.id, source: 'message' })}
                            >
                              {t('查看聊天记录')}
                            </button>
                          )
                          : <span className="history-card-unavailable">{t('聊天记录暂不可用')}</span>}
                      </div>
                    </div>
                  )
                  : null}

                {quoteType === 'plain' && (quotePreview || quoteSender)
                  ? (
                    <div
                      className={quoteLinkUrl ? 'quote-block clickable' : 'quote-block'}
                      title={quoteLinkUrl ? t('打开引用的链接') : undefined}
                      onClick={openQuoteLink}
                    >
                      <span className="quote-bar" />
                      <span className="quote-main">
                        {quoteSender ? <span className="quote-sender">{quoteSender}</span> : null}
                        <span className="quote-text">
                          {quoteLinkUrl ? <Icon name="link" size={11} className="quote-link-icon" /> : null}
                          {quotePreview}
                        </span>
                      </span>
                    </div>
                  )
                  : null}

                {quoteType === 'channels'
                  ? (
                    <div className="quote-block channels-quote">
                      <span className="quote-bar" />
                      <span className="quote-main">
                        <span className="quote-sender">
                          {quoteSender ? `${quoteSender} · ${channelsPublisher}` : channelsPublisher}
                        </span>
                        {channelsText
                          ? <span className="quote-text">{channelsText}</span>
                          : null}
                      </span>
                    </div>
                  )
                  : null}

                {quoteType === 'history'
                  ? (
                    <div className="quote-block history-quote">
                      <span className="quote-bar" />
                      <span className="quote-main">
                        {quoteSender ? <span className="quote-sender">{quoteSender}</span> : null}
                        <span className="quote-text">
                          {historyQuotePreview || t('聊天记录暂不可用')}
                        </span>
                        {historyQuote?.readable
                          ? (
                            <button
                              type="button"
                              className="history-quote-open"
                              data-history-trigger={`${message.id}:quote`}
                              onClick={() => openHistoryViewer({ messageId: message.id, source: 'quote' })}
                            >
                              {t('查看聊天记录')}
                            </button>
                          )
                          : null}
                      </span>
                    </div>
                  )
                  : null}

                {locationText
                  ? (
                    <div className="location-card">
                      <span className="card-icon"><Icon name="pin" size={15} /></span>
                      <span className="card-body">
                        <span className="card-title">{locationText}</span>
                        <span className="card-meta">{t('位置')}</span>
                      </span>
                    </div>
                  )
                  : null}

                {friendRequestCard
                  ? (
                    <div className="friend-request-card">
                      <div className="fr-avatar">
                        <ThreadAvatar
                          accountId={account.id}
                          name={friendRequestName || t('新的朋友')}
                          username={friendRequestCard.fromUsername || friendRequestName || 'new-friend'}
                          imageUrl={friendRequestCard.avatar ?? null}
                          size={42}
                        />
                        <span className="fr-badge"><Icon name="plus" size={10} strokeWidth={2.4} /></span>
                      </div>
                      <div className="fr-body">
                        <span className="fr-name">{friendRequestName || t('新的朋友')}</span>
                        <span className="fr-greeting">{friendRequestCard.greeting?.trim() || t('请求添加你为朋友')}</span>
                      </div>
                      <div className={[
                        'fr-foot',
                        friendRequestEffectiveStatus === 'accepted' ? 'fr-state-ok' : '',
                        friendRequestEffectiveStatus === 'declined' ? 'fr-state-no' : '',
                      ].filter(Boolean).join(' ')}>
                        {friendRequestEffectiveStatus === 'accepted'
                          ? (
                            <>
                              <Icon name="check" size={12} />
                              <span>{t('已添加')}</span>
                            </>
                          )
                          : friendRequestEffectiveStatus === 'declined'
                            ? <span>{t('已拒绝')}</span>
                            : friendRequestCard.scene == null
                              ? <span className="fr-note">{t('缺少来源信息，请在手机上处理')}</span>
                              : (
                                <>
                                  <button
                                    type="button"
                                    className="fr-accept"
                                    disabled={friendRequestProcessing}
                                    onClick={() => void actOnCard('accept')}
                                  >
                                    {friendRequestProcessing ? t('处理中') : t('同意')}
                                  </button>
                                  <button
                                    type="button"
                                    className="fr-decline"
                                    disabled={friendRequestProcessing}
                                    onClick={() => void actOnCard('decline')}
                                  >
                                    {t('拒绝')}
                                  </button>
                                  {friendRequestError ? <span className="fr-error">{friendRequestError}</span> : null}
                                </>
                              )}
                      </div>
                    </div>
                  )
                  : null}

                {linkCard
                  ? (
                    <a
                      className="link-card"
                      href={linkCard.url ?? undefined}
                      target="_blank"
                      rel="noreferrer"
                      onClick={(event) => {
                        event.preventDefault()
                        void openLinkCard(linkCard)
                      }}
                    >
                      <span className="card-body">
                        <span className="card-title">{linkCard.title || linkCard.url}</span>
                        {linkCard.description ? <span className="card-meta">{linkCard.description}</span> : null}
                        {linkCard.sourceName ? <span className="card-source">{linkCard.sourceName}</span> : null}
                      </span>
                      <span className="card-icon"><Icon name="link" size={15} /></span>
                    </a>
                  )
                  : null}

                {showText
                  ? (
                    <p className="bubble-text">
                      {bubbleSegments.map((segment, index) => segment.kind === 'emoticon'
                        ? <span key={index} className="emoticon">{segment.value}</span>
                        : <Fragment key={index}>{segment.value}</Fragment>)}
                    </p>
                  )
                  : null}

                {meta}
              </div>
            )}

        {canReply
          ? (
            <button
              type="button"
              className="reply-action"
              title={t('引用回复')}
              onClick={() => onReply?.()}
            >
              <Icon name="reply" size={13} />
            </button>
          )
          : null}
      </div>

      {own && (
        <ThreadAvatar
          className="message-avatar"
          accountId={account.id}
          name={ownAvatarName}
          username={account.ownUsername}
          size={34}
        />
      )}
    </div>
  )
}
