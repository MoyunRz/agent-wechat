import { describe, expect, it } from 'vitest'
import {
  VideoTaskController,
  VideoTaskHub,
  classifyChannelsCard,
  classifyMediaReason,
  formatDuration,
  loadFailureRetryable,
  mediaFailureFor,
  nextMediaLoadAttempt,
  videoTaskState,
} from './media-domain'
import type { LocalMessage, MediaAsset, MediaJob, MessageMedia } from './types'

function channelsMessage(patch: Partial<LocalMessage> = {}): LocalMessage {
  return {
    id: 'm-51',
    accountId: 'a',
    threadId: 't',
    serverId: 's-51',
    senderId: 'wxid_a',
    type: 49,
    appMessageType: 51,
    link: {
      title: null,
      description: '清晨走过北坡栈道。',
      url: null,
      sourceName: '北坡步道记',
      durationSeconds: 84,
    },
    direction: 'incoming',
    body: '[Channels video] 北坡步道记',
    createdAt: '2026-11-24T10:26:00Z',
    version: '1',
    ...patch,
  }
}

function asset(patch: Partial<MediaAsset> = {}): MediaAsset {
  return {
    id: 'asset-1',
    kind: 'video',
    variant: 'normal',
    state: 'pending',
    ...patch,
  }
}

function media(assets: MediaAsset[], patch: Partial<MessageMedia> = {}): MessageMedia {
  return {
    messageId: 'm-51',
    assets,
    state: 'pending',
    ...patch,
  }
}

function job(patch: Partial<MediaJob> = {}): MediaJob {
  return {
    id: 'job-1',
    accountId: 'a',
    kind: 'download',
    state: 'running',
    phase: 'downloading',
    reason: null,
    serverMessageId: null,
    sourceId: null,
    threadId: null,
    retryable: false,
    completedBytes: 0,
    totalBytes: null,
    attempts: 0,
    result: null,
    ...patch,
  }
}

type TimerHandle = ReturnType<typeof setTimeout>

function manualTimers() {
  const timers = new Map<number, () => void>()
  let next = 1
  return {
    setTimer(callback: () => void): TimerHandle {
      const id = next++
      timers.set(id, callback)
      return id as unknown as TimerHandle
    },
    clearTimer(handle: TimerHandle): void {
      timers.delete(handle as unknown as number)
    },
    fire(): void {
      const first = timers.entries().next()
      if (first.done)
        return
      const [id, callback] = first.value
      timers.delete(id)
      callback()
    },
    size(): number {
      return timers.size
    },
  }
}

async function flush(times = 12): Promise<void> {
  for (let index = 0; index < times; index += 1)
    await Promise.resolve()
}

/** Fires the next poll as soon as it is scheduled. */
function immediateTimers() {
  return {
    setTimer(callback: () => void): TimerHandle {
      queueMicrotask(callback)
      return 0 as unknown as TimerHandle
    },
    clearTimer(): void {
      // The queued microtask is already committed; clearing is a no-op here.
    },
  }
}

describe('V05 Channels card classification', () => {
  it('is unknown before a lookup, never an article', () => {
    const info = classifyChannelsCard(channelsMessage(), undefined)
    expect(info.kind).toBe('unknown')
    expect(info.videoAsset).toBeNull()
  })

  it('is a video only when the assets confirm video/normal', () => {
    const video = asset({ id: 'video', kind: 'video', variant: 'normal' })
    const cover = asset({ id: 'cover', kind: 'image', variant: 'thumbnail', state: 'available', contentUrl: '/v1/cover' })
    const info = classifyChannelsCard(channelsMessage(), media([cover, video]))
    expect(info.kind).toBe('video')
    expect(info.videoAsset?.id).toBe('video')
    expect(info.coverAsset?.id).toBe('cover')
    expect(info.durationSeconds).toBe(84)
    expect(formatDuration(info.durationSeconds)).toBe('01:24')
  })

  it('does not use the duration to decide the kind', () => {
    const video = asset({ kind: 'video', variant: 'normal' })
    const withoutDuration = channelsMessage({ link: { title: null, description: 'x', url: null, sourceName: 'p' } })
    const withDuration = channelsMessage()
    expect(classifyChannelsCard(withoutDuration, media([video])).kind).toBe('video')
    expect(classifyChannelsCard(withDuration, media([video])).kind).toBe('video')
    expect(classifyChannelsCard(withoutDuration, media([video])).durationSeconds).toBeNull()
  })

  it('is an article only after a successful lookup without video/normal', () => {
    const cover = asset({ kind: 'image', variant: 'thumbnail', state: 'available', contentUrl: '/v1/cover' })
    const article = classifyChannelsCard(channelsMessage(), media([cover], { state: 'available' }))
    expect(article.kind).toBe('article')
    expect(article.videoAsset).toBeNull()
    const empty = classifyChannelsCard(channelsMessage(), media([], { state: 'missing' }))
    expect(empty.kind).toBe('article')
    const onlyThumbnailVideo = classifyChannelsCard(
      channelsMessage(),
      media([asset({ kind: 'video', variant: 'thumbnail' })], { state: 'pending' }),
    )
    expect(onlyThumbnailVideo.kind).toBe('article')
  })

  it('reports a lookup failure instead of calling it an article', () => {
    const failed = classifyChannelsCard(
      channelsMessage(),
      media([], { state: 'missing', error: 'lookup_failed' }),
    )
    expect(failed.kind).toBe('lookupError')
    expect(failed.error).toBe('lookup_failed')
  })
})

describe('V06 video task state and sharing', () => {
  it('shares one transfer for the same account, message and normal quality', async () => {
    let requests = 0
    const timers = immediateTimers()
    const hub = new VideoTaskHub({
      requestTransfer: async () => {
        requests += 1
        return job({ state: 'queued', id: 'job-shared' })
      },
      getJob: async () => job({ state: 'available', id: 'job-shared' }),
      setTimer: timers.setTimer,
      clearTimer: timers.clearTimer,
      pollIntervalMs: 1,
      waitWindowMs: 60_000,
    })
    const first = hub.open('a', 'm-51')
    const second = hub.open('a', 'm-51')
    expect(second).toBe(first)
    const [left, right] = await Promise.all([first.open(), second.open()])
    expect(requests).toBe(1)
    expect(left.status).toBe('ready')
    expect(right.status).toBe('ready')
  })

  it('reports progress only when totalBytes is known and reasonable', () => {
    expect(videoTaskState(job({ totalBytes: 30_000_000, completedBytes: 18_200_000 })).progress).toBe(61)
    expect(videoTaskState(job({ totalBytes: null, completedBytes: 18_200_000 })).progress).toBeNull()
    expect(videoTaskState(job({ totalBytes: 0, completedBytes: 10 })).progress).toBeNull()
    expect(videoTaskState(job({ totalBytes: 10, completedBytes: 11 })).progress).toBeNull()
    expect(videoTaskState(job({ totalBytes: 10, completedBytes: Number.NaN })).progress).toBeNull()
    expect(videoTaskState(job({ totalBytes: 10, completedBytes: -1 })).progress).toBeNull()
  })

  it.each([
    ['channels_route_unsupported', 'route'],
    ['channels_unsupported_media', 'unsupported'],
    ['channels_rejected', 'rejected'],
    ['channels_media_too_large', 'oversize'],
    ['channels_download_failed', 'retry'],
    ['channels_integrity_failed', 'integrity'],
    ['channels_post_unavailable', 'terminal'],
    ['auth_required', 'auth'],
    ['forbidden', 'permission'],
    ['media_expired', 'expired'],
  ])('maps %s separately as %s', (reason, key) => {
    const view = videoTaskState(job({ state: 'failed', reason, retryable: false }))
    expect(view.key).toBe(key)
    expect(view.action).toBeNull()
  })

  it('keeps a job ID when closed before the creation response arrives', async () => {
    let finish!: (result: MediaJob) => void
    let requests = 0
    const queried: string[] = []
    const controller = new VideoTaskController({
      requestTransfer: () => {
        requests += 1
        return new Promise(resolve => { finish = resolve })
      },
      getJob: async (_account, id) => {
        queried.push(id)
        return job({ id, state: 'available' })
      },
    }, 'a:m-51:normal', 'a', 'm-51')
    const opening = controller.open()
    controller.close()
    finish(job({ id: 'job-late' }))
    await opening
    expect(queried).toEqual([])
    await controller.open()
    expect(queried).toEqual(['job-late'])
    expect(requests).toBe(1)
  })

  it('turns an exhausted wait window into waiting, not failed', async () => {
    let clock = 0
    const timers = manualTimers()
    let requests = 0
    const controller = new VideoTaskController({
      requestTransfer: async () => {
        requests += 1
        return job({ state: 'queued', id: 'job-wait' })
      },
      getJob: async () => job({ state: 'running', id: 'job-wait' }),
      now: () => clock,
      setTimer: timers.setTimer,
      clearTimer: timers.clearTimer,
      pollIntervalMs: 400,
      waitWindowMs: 1_000,
    }, 'a:m-51:normal', 'a', 'm-51')

    const opening = controller.open()
    await flush()
    // Each fired poll timer advances the injected clock.
    for (let index = 0; index < 6 && timers.size() > 0; index += 1) {
      clock += 400
      timers.fire()
      await flush()
    }
    const result = await opening
    expect(result.status).toBe('waiting')
    expect(result.view.title).toBe('暂未获取，稍后查看')
    expect(result.view.action).toBe('status')
    expect(requests).toBe(1)
  })

  it('reopens with the saved job ID and does not request another transfer', async () => {
    const timer = immediateTimers()
    let requests = 0
    const jobIds: string[] = []
    const controller = new VideoTaskController({
      requestTransfer: async () => {
        requests += 1
        return job({ state: 'queued', id: 'job-saved' })
      },
      getJob: async (_account, jobId) => {
        jobIds.push(jobId)
        return job({ state: 'available', id: jobId })
      },
      setTimer: timer.setTimer,
      clearTimer: timer.clearTimer,
      pollIntervalMs: 1,
      waitWindowMs: 60_000,
    }, 'a:m-51:normal', 'a', 'm-51')

    expect((await controller.open()).status).toBe('ready')
    controller.close()
    expect((await controller.open()).status).toBe('ready')
    expect(requests).toBe(1)
    expect(jobIds).toEqual(['job-saved', 'job-saved'])
  })

  it('offers no retry when the daemon says the failure is not retryable', () => {
    const failed = job({ state: 'failed', reason: 'channels_download_failed', retryable: false })
    expect(videoTaskState(failed).action).toBeNull()
    const retryable = job({ state: 'failed', reason: 'channels_download_failed', retryable: true })
    expect(videoTaskState(retryable).action).toBe('retry')
    const expired = job({ state: 'expired', reason: 'media_expired', retryable: true })
    expect(videoTaskState(expired).action).toBe('refetch')
  })

  it('stops polling on close but does not cancel the job', async () => {
    const timers = manualTimers()
    let requests = 0
    let polls = 0
    const controller = new VideoTaskController({
      requestTransfer: async () => {
        requests += 1
        return job({ state: 'running', id: 'job-close' })
      },
      getJob: async () => {
        polls += 1
        return job({ state: 'running', id: 'job-close' })
      },
      setTimer: timers.setTimer,
      clearTimer: timers.clearTimer,
      pollIntervalMs: 1,
      waitWindowMs: 60_000,
    }, 'a:m-51:normal', 'a', 'm-51')

    void controller.open()
    await flush()
    timers.fire()
    await flush()
    const pollsBeforeClose = polls
    controller.close()
    expect(timers.size()).toBe(0)
    expect(polls).toBe(pollsBeforeClose)
    expect(requests).toBe(1)
    await flush()
    expect(polls).toBe(pollsBeforeClose)
  })
})

describe('V10 shared media failure reasons', () => {
  it('maps explicit reasons and statuses to the shared keys', () => {
    expect(classifyMediaReason({ reason: 'media_expired' })?.key).toBe('expired')
    expect(classifyMediaReason({ status: 403 })?.key).toBe('permission')
    expect(classifyMediaReason({ status: 404 })?.key).toBe('missing')
    expect(classifyMediaReason({ reason: 'media_asset_not_found' })?.key).toBe('missing')
    expect(classifyMediaReason({ reason: 'network_error' })?.key).toBe('retry')
    expect(classifyMediaReason({ reason: 'timeout' })?.key).toBe('retry')
    expect(classifyMediaReason({ reason: 'unsupported_media' })?.key).toBe('unsupported')
    expect(classifyMediaReason({ reason: 'media_integrity_failed' })?.key).toBe('integrity')
    expect(classifyMediaReason({ state: 'unsupported' })?.key).toBe('unsupported')
  })

  it('never turns 403 or 404 into expiration', () => {
    expect(classifyMediaReason({ reason: 'media_expired', status: 404 })?.key).toBe('missing')
    expect(classifyMediaReason({ reason: 'media_expired', status: 403 })?.key).toBe('permission')
  })

  it('treats an explicit expired state as expired without a reason', () => {
    expect(classifyMediaReason({ state: 'expired', reason: null })?.key).toBe('expired')
    expect(classifyMediaReason({ state: 'expired', status: 404 })?.key).toBe('missing')
    expect(classifyMediaReason({ state: 'expired', status: 403 })?.key).toBe('permission')
  })

  it('offers an action only when retryable is true', () => {
    expect(classifyMediaReason({ reason: 'network_error', retryable: true })?.action).toBe('retry')
    expect(classifyMediaReason({ reason: 'network_error', retryable: false })?.action).toBeNull()
    expect(classifyMediaReason({ reason: 'media_expired', retryable: true })?.action).toBe('refetch')
    expect(classifyMediaReason({ reason: 'media_expired', retryable: false })?.action).toBeNull()
    expect(classifyMediaReason({ status: 403, retryable: false })?.action).toBeNull()
  })

  it('uses the exact product copy', () => {
    expect(classifyMediaReason({ reason: 'network_error' })).toMatchObject({
      title: '网络异常或请求超时',
      hint: '暂时无法读取该文件，可在网络恢复后重试。',
    })
    expect(classifyMediaReason({ status: 404 })).toMatchObject({
      title: '文件不存在或已删除',
      hint: '该文件已不可用，请在手机微信查看。',
    })
    expect(classifyMediaReason({ status: 403 })).toMatchObject({
      title: '权限不足',
      hint: '当前账号没有此媒体的读取权限。',
    })
    expect(classifyMediaReason({ reason: 'unsupported_media' })).toMatchObject({
      title: '格式不支持',
      hint: '该文件格式暂不支持预览，请在手机微信查看。',
    })
    expect(classifyMediaReason({ reason: 'media_expired' })).toMatchObject({
      title: '媒体已过期',
      hint: '该媒体已明确过期；允许重新获取时可再次尝试。',
    })
    expect(classifyMediaReason({ reason: 'media_integrity_failed' })).toMatchObject({
      title: '校验失败',
      hint: '文件校验未通过，可重试获取。',
    })
  })

  it('renders a failed voice copy through the same mapping as other media', () => {
    const voice = asset({
      id: 'voice-1',
      kind: 'voice',
      contentType: 'audio/silk',
      state: 'expired',
      reason: 'media_expired',
      retryable: true,
    })
    const image = asset({
      id: 'image-1',
      kind: 'image',
      contentType: 'image/jpeg',
      state: 'expired',
      reason: 'media_expired',
      retryable: true,
    })
    const voiceFailure = mediaFailureFor({
      kind: 'voice',
      assets: [voice],
      media: media([voice], { state: 'expired' }),
      online: true,
      messageType: 34,
    })
    const imageFailure = mediaFailureFor({
      kind: 'image',
      assets: [image],
      media: media([image], { state: 'expired' }),
      online: true,
      messageType: 3,
    })
    expect(voiceFailure?.key).toBe('expired')
    expect(voiceFailure?.action).toBe('refetch')
    expect(voiceFailure).toEqual(imageFailure)
  })

  it('keeps a playable voice copy ahead of a failed one', () => {
    const playable = asset({
      id: 'voice-ok',
      kind: 'voice',
      contentType: 'audio/silk',
      state: 'available',
      contentUrl: '/v1/media/voice-ok',
    })
    const failed = asset({
      id: 'voice-bad',
      kind: 'voice',
      state: 'pending',
      reason: 'media_download_failed',
      retryable: true,
    })
    expect(mediaFailureFor({
      kind: 'voice',
      assets: [failed, playable],
      media: media([failed, playable], { state: 'available' }),
      online: true,
      messageType: 34,
    })).toBeNull()
  })

  it('keeps the retryable gate on voice failures', () => {
    const locked = mediaFailureFor({
      kind: 'voice',
      assets: [asset({ id: 'voice-locked', kind: 'voice', state: 'pending', reason: 'media_download_failed', retryable: false })],
      media: null,
      online: true,
      messageType: 34,
    })
    const allowed = mediaFailureFor({
      kind: 'voice',
      assets: [asset({ id: 'voice-allowed', kind: 'voice', state: 'pending', reason: 'media_download_failed', retryable: true })],
      media: null,
      online: true,
      messageType: 34,
    })
    expect(locked?.key).toBe('retry')
    expect(locked?.action).toBeNull()
    expect(allowed?.action).toBe('retry')
  })
})

describe('F2 retryable media reads', () => {
  it('treats network failures as retryable and permission or missing answers as final', () => {
    expect(loadFailureRetryable({ status: 0 })).toBe(true)
    expect(loadFailureRetryable({ status: 500 })).toBe(true)
    expect(loadFailureRetryable({ status: 408 })).toBe(true)
    expect(loadFailureRetryable({ status: 429 })).toBe(true)
    expect(loadFailureRetryable({ reason: 'network_error' })).toBe(true)
    expect(loadFailureRetryable({ status: 403 })).toBe(false)
    expect(loadFailureRetryable({ status: 404 })).toBe(false)
    expect(loadFailureRetryable({ status: 401, reason: 'auth_required' })).toBe(false)
    expect(loadFailureRetryable({ reason: 'forbidden' })).toBe(false)
  })

  it('treats an unknown failure without a status as retryable', () => {
    expect(loadFailureRetryable({ status: null })).toBe(true)
  })

  it('keeps an explicit retry permission for other structured reasons', () => {
    expect(loadFailureRetryable({ reason: 'worker_interrupted', retryable: true })).toBe(true)
    expect(loadFailureRetryable({ reason: 'media_integrity_failed', retryable: false })).toBe(false)
  })

  it('gives a retryable read failure a card with a retry action', () => {
    const failure = classifyMediaReason({ reason: 'network_error', status: 0, retryable: true })
    expect(failure).toMatchObject({ key: 'retry', action: 'retry' })
    expect(classifyMediaReason({ status: 403, retryable: false })?.action).toBeNull()
  })

  it('advances the load attempt so a manual retry reads the same URL again', () => {
    expect(nextMediaLoadAttempt(0)).toBe(1)
    expect(nextMediaLoadAttempt(4)).toBe(5)
    expect(nextMediaLoadAttempt(-1)).toBe(1)
  })
})

describe('V11 WeCom media failure reasons', () => {
  it('maps the four codes to the shared component keys and exact titles', () => {
    expect(classifyMediaReason({ reason: 'tp_media_source_not_allowed' })).toMatchObject({
      key: 'wecom_source',
      title: '来源不可访问',
    })
    expect(classifyMediaReason({ reason: 'tp_media_dns_not_public' })).toMatchObject({
      key: 'wecom_address',
      title: '媒体地址不可用',
    })
    expect(classifyMediaReason({ reason: 'tp_media_size_limit' })).toMatchObject({
      key: 'wecom_size',
      title: '文件超出大小限制',
    })
    expect(classifyMediaReason({ reason: 'tp_media_encoding_refused' })).toMatchObject({
      key: 'wecom_encoding',
      title: '媒体编码不受支持',
    })
  })

  it('maps an explicit unsupported asset with a WeCom reason to the address state', () => {
    expect(classifyMediaReason({
      state: 'unsupported',
      reason: 'tp_media_dns_not_public',
      retryable: false,
    })).toMatchObject({
      key: 'wecom_address',
      title: '媒体地址不可用',
      action: null,
    })
  })

  it('decides the address action only by retryable', () => {
    const noRetry = classifyMediaReason({ reason: 'tp_media_dns_not_public', retryable: false })
    const canRetry = classifyMediaReason({ reason: 'tp_media_dns_not_public', retryable: true })
    expect(noRetry?.action).toBeNull()
    expect(canRetry?.action).toBe('retry')
    expect(noRetry?.hint).toBe('请在手机微信查看。')
    expect(canRetry?.hint).toBe('请稍后再试。')
  })

  it('keeps every WeCom reason on the same mapping entry', () => {
    const codes = [
      'tp_media_source_not_allowed',
      'tp_media_dns_not_public',
      'tp_media_size_limit',
      'tp_media_encoding_refused',
    ]
    const results = codes.map(reason => classifyMediaReason({ reason }))
    expect(results.every(result => result?.key.startsWith('wecom_'))).toBe(true)
    expect(results.map(result => result?.title)).toEqual([
      '来源不可访问',
      '媒体地址不可用',
      '文件超出大小限制',
      '媒体编码不受支持',
    ])
  })
})
