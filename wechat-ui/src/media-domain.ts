// Media-domain rules shared by the message bubbles, the Channels cards and the
// built-in media viewer. Everything here is plain data and injectable
// dependencies so it can be tested without rendering React or calling the
// daemon. Chinese strings are the translation source keys; components pass them
// through `t()`.

import type {
  LinkCard,
  LocalMessage,
  MediaAsset,
  MediaJob,
  MessageMedia,
} from './types'

export type MediaReasonKey =
  | 'retry'
  | 'missing'
  | 'permission'
  | 'unsupported'
  | 'expired'
  | 'integrity'
  | 'wecom_source'
  | 'wecom_address'
  | 'wecom_size'
  | 'wecom_encoding'

export type MediaReasonAction = 'retry' | 'refetch' | null

export type MediaReasonInfo = {
  key: MediaReasonKey
  title: string
  hint: string
  action: MediaReasonAction
}

export type MediaReasonInput = {
  /** Structured code from the asset or the lookup item. Never shown raw. */
  reason?: string | null
  /** HTTP status of the lookup failure, when there was one. */
  status?: number | null
  /** Whether the daemon says asking again can still succeed. */
  retryable?: boolean | null
  /** Asset or message media state. */
  state?: string | null
}

const WECOM_REASONS: Record<string, MediaReasonKey> = {
  tp_media_source_not_allowed: 'wecom_source',
  tp_media_dns_not_public: 'wecom_address',
  tp_media_size_limit: 'wecom_size',
  tp_media_encoding_refused: 'wecom_encoding',
}

const NETWORK_REASONS = new Set([
  'network_error',
  'network',
  'timeout',
  'request_timeout',
  'transport_unavailable',
  'media_disconnected',
  'connection_failed',
  'media_download_failed',
  'worker_interrupted',
  'media_worker_stopping',
])

const MISSING_REASONS = new Set([
  'media_asset_not_found',
  'media_not_found',
  'message_not_found',
  'file_not_found',
  'not_found',
])

const PERMISSION_REASONS = new Set([
  'permission_denied',
  'forbidden',
  'forbidden_media',
  'media_forbidden',
  'auth_required',
])

function actionFor(key: MediaReasonKey, retryable: boolean | null | undefined): MediaReasonAction {
  if (retryable !== true)
    return null
  return key === 'expired' ? 'refetch' : 'retry'
}

function reasonInfo(key: MediaReasonKey, retryable: boolean | null | undefined): MediaReasonInfo {
  const action = actionFor(key, retryable)
  switch (key) {
    case 'missing':
      return { key, title: '文件不存在或已删除', hint: '该文件已不可用，请在手机微信查看。', action }
    case 'permission':
      return { key, title: '权限不足', hint: '当前账号没有此媒体的读取权限。', action }
    case 'unsupported':
      return { key, title: '格式不支持', hint: '该文件格式暂不支持预览，请在手机微信查看。', action }
    case 'expired':
      return { key, title: '媒体已过期', hint: '该媒体已明确过期；允许重新获取时可再次尝试。', action }
    case 'integrity':
      return { key, title: '校验失败', hint: '文件校验未通过，可重试获取。', action }
    case 'wecom_source':
      return { key, title: '来源不可访问', hint: '请在手机微信查看。', action }
    case 'wecom_address':
      return { key, title: '媒体地址不可用', hint: retryable === true ? '请稍后再试。' : '请在手机微信查看。', action }
    case 'wecom_size':
      return { key, title: '文件超出大小限制', hint: '请在手机微信查看。', action }
    case 'wecom_encoding':
      return { key, title: '媒体编码不受支持', hint: '请在手机微信查看。', action }
    case 'retry':
    default:
      return { key: 'retry', title: '网络异常或请求超时', hint: '暂时无法读取该文件，可在网络恢复后重试。', action }
  }
}

/**
 * Turns a structured media failure into the one reusable failure card.
 *
 * Only structured evidence counts: an explicit reason, an HTTP status on the
 * lookup, or an explicit asset state. A 403 or 404 is never shown as expired,
 * and an unknown code without retry permission stays silent instead of leaking
 * a raw error.
 */
export function classifyMediaReason(input: MediaReasonInput): MediaReasonInfo | null {
  const reason = input.reason?.trim().toLowerCase() ?? ''
  const status = typeof input.status === 'number' ? input.status : null
  const state = input.state?.trim().toLowerCase() ?? ''
  const retryable = input.retryable === true

  const wecomKey = WECOM_REASONS[reason]
  if (wecomKey)
    return reasonInfo(wecomKey, retryable)

  // The HTTP status wins over a stale expiry hint: 403/404 are not expiration.
  if (status === 403)
    return reasonInfo('permission', retryable)
  if (status === 404)
    return reasonInfo('missing', retryable)

  if (MISSING_REASONS.has(reason))
    return reasonInfo('missing', retryable)

  if (PERMISSION_REASONS.has(reason))
    return reasonInfo('permission', retryable)

  if (reason === 'media_expired' || state === 'expired')
    return reasonInfo('expired', retryable)

  if (state === 'unsupported' || reason.startsWith('unsupported') || reason.includes('unsupported_media'))
    return reasonInfo('unsupported', retryable)

  if (reason.includes('integrity'))
    return reasonInfo('integrity', retryable)

  if (NETWORK_REASONS.has(reason) || status === 0 || status === 408 || status === 429 || (status !== null && status >= 500))
    return reasonInfo('retry', retryable)

  // An unknown code is only actionable when the daemon explicitly allows a
  // retry; otherwise no failure card is shown.
  if (reason && retryable)
    return reasonInfo('retry', retryable)

  return null
}

/**
 * Whether a failed byte read can be tried again.
 *
 * A network failure is retryable even when it carries no HTTP status. A
 * permission or missing response is not: asking again returns the same answer.
 * Any other structured reason keeps its own retry permission, and without one
 * it stays non-retryable so the card never claims a retry it cannot offer.
 */
export function loadFailureRetryable(input: MediaReasonInput): boolean {
  const reason = input.reason?.trim().toLowerCase() ?? ''
  const status = typeof input.status === 'number' ? input.status : null

  if (status === 403 || status === 404 || reason === 'auth_required')
    return false
  if (MISSING_REASONS.has(reason) || PERMISSION_REASONS.has(reason))
    return false
  if (status === 0 || status === 408 || status === 429 || (status !== null && status >= 500))
    return true
  if (NETWORK_REASONS.has(reason))
    return true
  if (status === null && !reason)
    return true
  return input.retryable === true
}

/**
 * A manual retry bumps the load attempt so the read effect runs again even when
 * every source URL stays the same.
 */
export function nextMediaLoadAttempt(current: number): number {
  return Number.isSafeInteger(current) && current >= 0 ? current + 1 : 1
}

/** Media kinds a chat bubble can render from the daemon's asset list. */
export type MediaRenderKind = 'image' | 'voice' | 'video' | 'file'

/** True when the asset's declared kind or content type serves a render kind. */
function assetMatchesKind(asset: MediaAsset, kind: MediaRenderKind): boolean {
  const text = `${asset.kind ?? ''} ${asset.contentType ?? ''}`.toLowerCase()
  switch (kind) {
    case 'image':
      return text.includes('image') || text.includes('sticker')
    case 'voice':
      return text.includes('audio') || text.includes('voice')
    case 'video':
      return text.includes('video')
    default:
      return text.includes('file') || text.includes('document') || Boolean(asset.filename?.trim())
  }
}

function assetRank(asset: MediaAsset): number {
  const variant = (asset.variant ?? '').toLowerCase()
  if (variant.includes('standard'))
    return 0
  if (variant.includes('best') || variant.includes('original') || variant.includes('source') || variant.includes('full'))
    return 1
  if (variant.includes('thumb') || variant.includes('preview') || variant.includes('small'))
    return 3
  return 2
}

/** Picks the best available asset of one render kind, like the Vue computed. */
export function pickMediaAsset(assets: MediaAsset[], kind: MediaRenderKind): MediaAsset | null {
  const available = assets
    .filter(asset => asset.state === 'available' && Boolean(asset.contentUrl?.trim()))
    .slice()
    .sort((a, b) => assetRank(a) - assetRank(b))
  if (available.length === 0)
    return null

  const matched = available.filter(asset => assetMatchesKind(asset, kind))
  if (matched.length > 0)
    return matched[0]

  // The upstream may omit kind/contentType; a single generic asset still works.
  const generic = available.filter(asset => !asset.kind && !asset.contentType)
  return generic[0] ?? null
}

export type MediaFailureLookup = {
  kind: MediaRenderKind
  assets: MediaAsset[]
  media: MessageMedia | null | undefined
  /** Connection is online; offline cards offer no network action. */
  online: boolean
  /** Message type; a sticker (47) stays readable from cache while offline. */
  messageType: number
  /** Failure already observed while reading the chosen copy in this bubble. */
  readFailure?: MediaReasonInfo | null
}

/**
 * Structured failure of the copy a bubble renders, or null when there is
 * nothing to report. A matching available asset always wins so valid cached
 * bytes never show a failure card. Every render kind, voice included, goes
 * through the same mapping and its retryable gate.
 */
export function mediaFailureFor(input: MediaFailureLookup): MediaReasonInfo | null {
  const matching = input.assets.filter(asset => assetMatchesKind(asset, input.kind))
  if (pickMediaAsset(input.assets, input.kind))
    return input.readFailure ?? null
  if (!input.online && input.messageType !== 47)
    return { key: 'retry', title: '暂无法获取媒体', hint: '账号离线。', action: null }
  const asset = matching.find(asset => Boolean(asset.reason)
    || asset.state === 'expired'
    || asset.state === 'unsupported'
    || asset.state === 'failed') ?? null
  const reason = input.media?.error ?? asset?.reason ?? null
  const state = asset?.state ?? input.media?.state ?? null
  const status = input.media?.errorStatus ?? null
  if (!reason && status === null && state !== 'unsupported' && state !== 'expired' && state !== 'failed')
    return null
  return classifyMediaReason({ reason, status, state, retryable: asset?.retryable })
}

/** True for a Channels (视频号) message: subtype 51 with its card payload. */
export function isChannelsMessage(message: Pick<LocalMessage, 'appMessageType' | 'link'>): boolean {
  return message.appMessageType === 51 && Boolean(message.link)
}

export type ChannelsCardKind = 'video' | 'article' | 'unknown' | 'lookupError'

export type ChannelsCardInfo = {
  kind: ChannelsCardKind
  videoAsset: MediaAsset | null
  coverAsset: MediaAsset | null
  durationSeconds: number | null
  /** Structured lookup error code, when the lookup failed. */
  error: string | null
}

function normalized(value: string | null | undefined): string {
  return (value ?? '').trim().toLowerCase()
}

/** True for the confirmed, downloadable copy of a Channels video. */
export function isChannelsVideoAsset(asset: MediaAsset): boolean {
  return normalized(asset.kind) === 'video' && normalized(asset.variant) === 'normal'
}

/** True for the Channels cover copy. */
export function isChannelsCoverAsset(asset: MediaAsset): boolean {
  return normalized(asset.kind) === 'image' && normalized(asset.variant) === 'thumbnail'
}

/**
 * Decides which card a subtype-51 message shows.
 *
 * Only an asset list that confirms `video/normal` makes a video card; a lookup
 * that has not happened yet or failed must not be treated as "no video".
 * `durationSeconds` is display-only and never decides the kind.
 */
export function classifyChannelsCard(
  message: Pick<LocalMessage, 'type' | 'appMessageType' | 'link'>,
  media: MessageMedia | null | undefined,
): ChannelsCardInfo {
  const card: LinkCard | undefined = message.link ?? undefined
  const duration = card?.durationSeconds
  const durationSeconds = typeof duration === 'number' && Number.isFinite(duration) && duration > 0
    ? Math.floor(duration)
    : null
  const empty: ChannelsCardInfo = {
    kind: 'unknown',
    videoAsset: null,
    coverAsset: null,
    durationSeconds,
    error: null,
  }
  if (!isChannelsMessage(message))
    return empty
  if (!media)
    return empty
  const assets = media.assets ?? []
  const coverAsset = assets.find(isChannelsCoverAsset) ?? null
  if (media.error)
    return { ...empty, kind: 'lookupError', coverAsset, error: media.error }
  const videoAsset = assets.find(isChannelsVideoAsset) ?? null
  return {
    kind: videoAsset ? 'video' : 'article',
    videoAsset,
    coverAsset,
    durationSeconds,
    error: null,
  }
}

/** `01:24` for 84 seconds; null when the card has no usable duration. */
export function formatDuration(seconds: number | null | undefined): string | null {
  if (typeof seconds !== 'number' || !Number.isFinite(seconds) || seconds <= 0)
    return null
  const total = Math.floor(seconds)
  const minutes = Math.floor(total / 60)
  return `${String(minutes).padStart(2, '0')}:${String(total % 60).padStart(2, '0')}`
}

/** Compact byte size used by progress and file cards. */
export function formatByteSize(bytes: number | null | undefined): string {
  if (typeof bytes !== 'number' || !Number.isFinite(bytes) || bytes < 0)
    return '0 B'
  if (bytes >= 1024 * 1024) {
    const value = bytes / 1024 / 1024
    return `${Number.isInteger(value) ? value : value.toFixed(1)} MB`
  }
  if (bytes >= 1024)
    return `${Math.round(bytes / 1024)} KB`
  return `${bytes} B`
}

export type VideoTaskReasonKey =
  | 'retry'
  | 'terminal'
  | 'expired'
  | 'oversize'
  | 'unsupported'
  | 'route'
  | 'rejected'
  | 'integrity'
  | 'auth'
  | 'permission'

export type VideoTaskStatus = 'idle' | 'starting' | 'active' | 'ready' | 'waiting' | 'failed'

export type VideoTaskAction = 'retry' | 'refetch' | 'status' | null

export type VideoTaskView = {
  status: VideoTaskStatus
  key: VideoTaskReasonKey | null
  title: string
  hint: string
  progress: number | null
  completedBytes: number
  totalBytes: number | null
  retryable: boolean
  action: VideoTaskAction
  phase: string | null
}

function taskProgress(job: MediaJob): { progress: number | null, completed: number, total: number | null } {
  const total = typeof job.totalBytes === 'number' && Number.isFinite(job.totalBytes) && job.totalBytes > 0
    ? job.totalBytes
    : null
  const completed = typeof job.completedBytes === 'number' && Number.isFinite(job.completedBytes) && job.completedBytes >= 0
    ? job.completedBytes
    : null
  if (total === null || completed === null || completed > total)
    return { progress: null, completed: completed ?? 0, total: null }
  return { progress: Math.min(100, Math.round((completed / total) * 100)), completed, total }
}

function channelsFailure(reason: string, retryable: boolean): { key: VideoTaskReasonKey, title: string, hint: string } {
  const code = reason.trim().toLowerCase()
  if (code === 'media_expired')
    return { key: 'expired', title: '视频已过期', hint: '可尝试重新获取视频。' }
  if (code === 'channels_media_too_large' || code.includes('too_large') || code.includes('size_limit'))
    return { key: 'oversize', title: '文件过大', hint: '请在手机微信查看。' }
  if (code.includes('integrity'))
    return { key: 'integrity', title: '视频号视频校验失败', hint: '可重试获取。' }
  if (code === 'channels_route_unsupported'
    || code === 'transport_unavailable'
    || code === 'media_disconnected'
    || code === 'worker_interrupted'
    || code === 'media_worker_stopping'
    || code === 'network_error'
    || code === 'timeout'
    || code === 'request_timeout')
    return { key: 'route', title: '当前网络无法获取视频号内容', hint: '连接恢复后可重试。' }
  if (code.includes('unsupported'))
    return { key: 'unsupported', title: '该视频号内容不支持预览', hint: '请在手机微信查看。' }
  if (code === 'forbidden' || code === 'permission_denied')
    return { key: 'permission', title: '无权获取媒体', hint: '当前账号没有此消息的媒体读取权限。' }
  if (code === 'channels_rejected')
    return { key: 'rejected', title: '视频号内容获取被拒绝', hint: '请在手机微信查看。' }
  if (code === 'auth_required')
    return { key: 'auth', title: '当前认证无法获取视频号内容', hint: '请在手机微信查看。' }
  if (code === 'channels_post_unavailable')
    return { key: 'terminal', title: '视频号内容暂不可用', hint: '请在手机微信查看。' }
  if (code === 'channels_download_failed' || NETWORK_REASONS.has(code))
    return { key: 'retry', title: '视频号视频下载失败', hint: retryable ? '可重试获取。' : '请在手机微信查看。' }
  return { key: 'terminal', title: '视频号内容暂不可用', hint: '请在手机微信查看。' }
}

function failedView(key: VideoTaskReasonKey, title: string, hint: string, retryable: boolean, job: MediaJob | null): VideoTaskView {
  const progress = job ? taskProgress(job) : { progress: null, completed: 0, total: null }
  return {
    status: 'failed',
    key,
    title,
    hint,
    progress: progress.progress,
    completedBytes: progress.completed,
    totalBytes: progress.total,
    retryable,
    action: retryable ? (key === 'expired' ? 'refetch' : 'retry') : null,
    phase: job?.phase ?? null,
  }
}

function jobStatus(state: string): VideoTaskStatus {
  if (state === 'queued' || state === 'running')
    return 'active'
  if (state === 'available' || state === 'accepted')
    return 'ready'
  return 'failed'
}

export type VideoTaskStateOptions = {
  /** The observation window ran out; this is not a failure. */
  waiting?: boolean
  /** The transfer request has not returned yet. */
  starting?: boolean
  /** Request failure that happened before a job existed. */
  failureReason?: string | null
}

/** Maps a daemon job (or the absence of one) to the viewer's state. */
export function videoTaskState(job: MediaJob | null, options: VideoTaskStateOptions = {}): VideoTaskView {
  if (!job) {
    if (options.failureReason) {
      const view = channelsFailure(options.failureReason, false)
      return failedView(view.key, view.title, view.hint, false, null)
    }
    if (options.starting)
      return { ...idleView(), status: 'starting', title: '正在获取视频' }
    return idleView()
  }

  const retryable = job.retryable === true
  const progress = taskProgress(job)
  const status = jobStatus(job.state)

  if (status === 'ready') {
    return {
      status: 'ready',
      key: null,
      title: '',
      hint: '',
      progress: progress.progress,
      completedBytes: progress.completed,
      totalBytes: progress.total,
      retryable,
      action: null,
      phase: job.phase,
    }
  }

  if (status === 'active') {
    if (options.waiting) {
      return {
        status: 'waiting',
        key: null,
        title: '暂未获取，稍后查看',
        hint: '尚未确认任务结果。',
        progress: progress.progress,
        completedBytes: progress.completed,
        totalBytes: progress.total,
        retryable,
        action: 'status',
        phase: job.phase,
      }
    }
    return {
      status: 'active',
      key: null,
      title: '正在获取视频',
      hint: '',
      progress: progress.progress,
      completedBytes: progress.completed,
      totalBytes: progress.total,
      retryable,
      action: null,
      phase: job.phase,
    }
  }

  if (job.state === 'expired') {
    return failedView('expired', '视频已过期', '可尝试重新获取视频。', retryable, job)
  }
  if (job.state === 'unsupported' && !job.reason) {
    return failedView('unsupported', '该视频号内容不支持预览', '请在手机微信查看。', retryable, job)
  }

  const failure = channelsFailure(job.reason ?? '', retryable)
  return failedView(failure.key, failure.title, failure.hint, retryable, job)
}

function idleView(): VideoTaskView {
  return {
    status: 'idle',
    key: null,
    title: '',
    hint: '',
    progress: null,
    completedBytes: 0,
    totalBytes: null,
    retryable: false,
    action: null,
    phase: null,
  }
}

export type VideoTaskSnapshot = {
  key: string
  accountId: string
  messageId: string
  status: VideoTaskStatus
  jobId: string | null
  job: MediaJob | null
  view: VideoTaskView
  closed: boolean
}

type TimerHandle = ReturnType<typeof setTimeout>

export type VideoTaskDeps = {
  requestTransfer: (accountId: string, messageId: string, quality: 'normal') => Promise<MediaJob>
  getJob: (accountId: string, jobId: string) => Promise<MediaJob>
  now?: () => number
  setTimer?: (callback: () => void, ms: number) => TimerHandle
  clearTimer?: (handle: TimerHandle) => void
  pollIntervalMs?: number
  /** How long one visit observes a job before it becomes `waiting`. */
  waitWindowMs?: number
}

/** One shared key per account, message and `normal` video copy. */
export function videoTaskKey(accountId: string, messageId: string, quality: 'normal' = 'normal'): string {
  return `${accountId}:${messageId}:${quality}`
}

function isTerminalState(state: string): boolean {
  return state === 'available'
    || state === 'accepted'
    || state === 'expired'
    || state === 'unsupported'
    || state === 'failed'
    || state === 'cancelled'
    || state === 'needs_review'
}

function errorReason(error: unknown): string {
  if (error && typeof error === 'object') {
    const record = error as { code?: unknown, status?: unknown }
    if (record.status === 403 && record.code !== 'auth_required')
      return 'forbidden'
    if (record.status === 404)
      return 'media_asset_not_found'
    if (typeof record.code === 'string' && record.code.trim())
      return record.code
  }
  return 'network_error'
}

/**
 * Observes one Channels video download. Play and download share the same
 * controller, a reopened viewer queries the saved job before requesting a new
 * one, and closing stops observation without cancelling the daemon job.
 */
export class VideoTaskController {
  readonly key: string
  readonly accountId: string
  readonly messageId: string

  private readonly deps: VideoTaskDeps
  private jobId: string | null = null
  private job: MediaJob | null = null
  private status: VideoTaskStatus = 'idle'
  private failureReason: string | null = null
  private closed = false
  private inFlight: Promise<VideoTaskSnapshot> | null = null
  private deadline = 0
  private sleepResolve: (() => void) | null = null
  private listeners = new Set<(snapshot: VideoTaskSnapshot) => void>()

  constructor(deps: VideoTaskDeps, key: string, accountId: string, messageId: string) {
    this.deps = deps
    this.key = key
    this.accountId = accountId
    this.messageId = messageId
  }

  snapshot(): VideoTaskSnapshot {
    const view = videoTaskState(this.job, {
      waiting: this.status === 'waiting',
      starting: this.status === 'starting',
      failureReason: this.failureReason,
    })
    return {
      key: this.key,
      accountId: this.accountId,
      messageId: this.messageId,
      status: view.status,
      jobId: this.jobId,
      job: this.job,
      view,
      closed: this.closed,
    }
  }

  subscribe(listener: (snapshot: VideoTaskSnapshot) => void): () => void {
    this.listeners.add(listener)
    return () => {
      this.listeners.delete(listener)
    }
  }

  /** Starts observing, reusing the saved job and never POSTing it twice. */
  open(): Promise<VideoTaskSnapshot> {
    this.closed = false
    if (this.inFlight)
      return this.inFlight
    const run = this.run().finally(() => {
      this.inFlight = null
    })
    this.inFlight = run
    return run
  }

  /** Manual retry of a retryable failure: starts a new transfer on purpose. */
  retry(): Promise<VideoTaskSnapshot> {
    if (this.inFlight)
      return this.inFlight
    if (this.snapshot().view.action !== 'retry' && this.snapshot().view.action !== 'refetch')
      return Promise.resolve(this.snapshot())
    this.jobId = null
    this.job = null
    this.failureReason = null
    this.status = 'starting'
    this.emit()
    return this.open()
  }

  /** 查看状态: queries the original job instead of creating a new task. */
  refresh(): Promise<VideoTaskSnapshot> {
    if (!this.jobId)
      return this.open()
    if (this.inFlight)
      return this.inFlight
    const run = this.run().finally(() => {
      this.inFlight = null
    })
    this.inFlight = run
    return run
  }

  /** Stops polling. The daemon job keeps running; nothing is cancelled. */
  close(): void {
    this.closed = true
    this.sleepResolve?.()
  }

  private async run(): Promise<VideoTaskSnapshot> {
    this.closed = false
    if (!this.jobId) {
      this.status = 'starting'
      this.failureReason = null
      this.emit()
      try {
        const created = await this.deps.requestTransfer(this.accountId, this.messageId, 'normal')
        this.job = created
        this.jobId = created.id?.trim() || null
        this.status = jobStatus(created.state)
        if (this.closed)
          return this.snapshot()
        this.emit()
        if (isTerminalState(created.state))
          return this.snapshot()
      }
      catch (error) {
        if (this.closed)
          return this.snapshot()
        this.failureReason = errorReason(error)
        this.status = 'failed'
        this.emit()
        return this.snapshot()
      }
    }
    else {
      // Reopening a viewer must read the saved job before asking for another.
      try {
        const job = await this.deps.getJob(this.accountId, this.jobId)
        if (this.closed)
          return this.snapshot()
        this.job = job
        this.status = jobStatus(job.state)
        this.emit()
        if (isTerminalState(job.state))
          return this.snapshot()
      }
      catch {
        if (this.closed)
          return this.snapshot()
      }
    }
    this.deadline = this.now() + (this.deps.waitWindowMs ?? 60_000)
    return this.poll()
  }

  private async poll(): Promise<VideoTaskSnapshot> {
    while (true) {
      if (this.closed)
        return this.snapshot()
      if (this.job && isTerminalState(this.job.state))
        return this.snapshot()
      if (this.now() >= this.deadline) {
        this.status = 'waiting'
        this.emit()
        return this.snapshot()
      }
      await this.sleep(this.deps.pollIntervalMs ?? 800)
      if (this.closed)
        return this.snapshot()
      if (!this.jobId)
        return this.snapshot()
      try {
        const job = await this.deps.getJob(this.accountId, this.jobId)
        if (this.closed)
          return this.snapshot()
        this.job = job
        this.status = jobStatus(job.state)
        this.emit()
        if (isTerminalState(job.state))
          return this.snapshot()
      }
      catch {
        // A transient poll failure keeps the observation alive until the window
        // ends; the viewer then offers 查看状态 instead of claiming failure.
        if (this.closed)
          return this.snapshot()
      }
    }
  }

  private now(): number {
    return this.deps.now ? this.deps.now() : Date.now()
  }

  private sleep(ms: number): Promise<void> {
    const setTimer = this.deps.setTimer ?? ((callback, delay) => setTimeout(callback, delay))
    const clearTimer = this.deps.clearTimer ?? ((handle) => clearTimeout(handle))
    return new Promise((resolve) => {
      let handle: TimerHandle | null = null
      const done = (): void => {
        if (handle !== null)
          clearTimer(handle)
        handle = null
        if (this.sleepResolve === done)
          this.sleepResolve = null
        resolve()
      }
      this.sleepResolve = done
      handle = setTimer(done, ms)
    })
  }

  private emit(): void {
    const snapshot = this.snapshot()
    for (const listener of this.listeners)
      listener(snapshot)
  }
}

/** Keeps one controller per video task key so play and download share it. */
export class VideoTaskHub {
  private readonly deps: VideoTaskDeps
  private readonly tasks = new Map<string, VideoTaskController>()

  constructor(deps: VideoTaskDeps) {
    this.deps = deps
  }

  open(accountId: string, messageId: string): VideoTaskController {
    const key = videoTaskKey(accountId, messageId)
    const existing = this.tasks.get(key)
    if (existing)
      return existing
    const controller = new VideoTaskController(this.deps, key, accountId, messageId)
    this.tasks.set(key, controller)
    return controller
  }

  get(accountId: string, messageId: string): VideoTaskController | null {
    return this.tasks.get(videoTaskKey(accountId, messageId)) ?? null
  }

  close(accountId: string, messageId: string): void {
    this.tasks.get(videoTaskKey(accountId, messageId))?.close()
  }

  reset(): void {
    for (const task of this.tasks.values())
      task.close()
    this.tasks.clear()
  }
}
