// Single shared Channels video task hub for the open account. The hub lives
// outside React so closing the viewer stops observation while the daemon job
// and its saved job ID stay available for the next visit.

import { wechatApi } from './api'
import { VideoTaskHub, videoTaskKey } from './media-domain'

export const videoTaskHub = new VideoTaskHub({
  requestTransfer: (accountId, messageId, quality) =>
    wechatApi.requestMediaTransfer(accountId, messageId, quality),
  getJob: (accountId, jobId) => wechatApi.getJob(accountId, jobId),
})

/** Play and download both resolve to the same controller for this message. */
export function openVideoTask(accountId: string, messageId: string) {
  return videoTaskHub.open(accountId, messageId)
}

/** Stops observing without cancelling the daemon transfer. */
export function closeVideoTask(accountId: string, messageId: string): void {
  videoTaskHub.close(accountId, messageId)
}

export { videoTaskKey }
