// The engine: everything App.vue did in onMounted/onBeforeUnmount. The shell
// calls startEngine() once and the returned function on unmount.

import { invalidateAvatarCache } from '../api'
import { sendFailureMessage } from '../errors'
import { consumeEventStream } from '../events'
import { threadName } from '../format'
import { t } from '../i18n'
import type { SendIntent, WechatEvent } from '../types'
import {
  clearAllTimers,
  clearTimer,
  counters,
  flags,
  handles,
  recentMessages,
  threadMessagesCache,
  timers,
} from './caches'
import { getState, setMessages, setSession, store } from './state'
import { clearMessageMedia } from './actions/media'
import {
  clearStagedAttachments,
  revokeAllLocalMedia,
  scheduleMessageRefresh,
} from './actions/messages'
import {
  applySendRestrictions,
  bootstrap,
  clearSendRestrictions,
  pollAccount,
  setQrObjectUrl,
  sleep,
} from './actions/session'
import { sendRestriction } from '../send-restrictions'
import { emitSupportMessage, noteSupportIncoming } from '../support'
import {
  ensureSupportAuto,
  noteSupportAutoIncoming,
  noteSupportHumanSend,
  stopSupportAuto,
  wakeSupportAuto,
} from '../support-auto'
import { ensureFriendAuto, stopFriendAuto } from '../support-friend-auto'
import {
  loadContactDirectory,
  loadContactProfile,
  resetContactProfile,
  scheduleAutoRead,
  scheduleThreadRefresh,
  selectActiveThread,
  selectDetailsPeerId,
  setNarrow,
  touchThreads,
} from './actions/threads'
import {
  applyUiSettings,
  clearToastTimers,
  dismissToast,
  scheduleIncomingToast,
  setLightboxSrc,
} from './actions/ui'

/**
 * Events replayed after a reconnect or a reload carry an old timestamp; they
 * must not raise unread badges or notification cards.
 */
function isFreshEvent(createdAt: string): boolean {
  const time = Date.parse(createdAt)
  if (!Number.isFinite(time))
    return true
  return time >= flags.bootedAt - 60_000
}

/**
 * Registration seam for the automatic friend-accept module (W3).
 *
 * The engine owns only the account lifecycle position: `ensure` runs where the
 * stream opens, `stop` where it closes. W3 registers exactly one seam for that
 * lifecycle, and it must be idempotent for the same account and must not throw.
 * Passing `null` clears it, which is also the state when the module is not
 * built or loaded: the engine then behaves exactly as before.
 */
export type SupportFriendAutoSeam = {
  ensure(accountId: string): void
  stop(): void
}

let friendAutoSeam: SupportFriendAutoSeam | null = null

/** Installs the friend-automation seam; `null` removes it again. */
export function registerSupportFriendAuto(seam: SupportFriendAutoSeam | null): void {
  friendAutoSeam = seam
}

/** Hands the account lifecycle to the friend-automation seam. No-op when unset. */
export function ensureSupportFriendAuto(accountId: string): void {
  friendAutoSeam?.ensure(accountId)
}

/** Same for the teardown side; called from `stopStream()`. */
function stopSupportFriendAuto(): void {
  friendAutoSeam?.stop()
}

// W3 owns this implementation, so the engine registers it here and the friend
// module never imports the engine. The registration is unconditional: every seam
// entry point is a no-op while the module is not active, and the module itself
// only scans when its gates are on.
registerSupportFriendAuto({ ensure: ensureFriendAuto, stop: stopFriendAuto })

/**
 * One fresh incoming group message, as the engine sees it. `at` is the daemon
 * event time, so a replayed history frame can never reach a due timer. The
 * cached `messageType`/`text` pair is a best-effort prefilter only: the
 * implementation must re-read the message from the authoritative source before
 * it acts on either field.
 */
export type SupportGroupIncomingInput = {
  accountId: string
  threadId: string
  threadName: string
  messageId: string
  /** Event arrival time, epoch ms (NaN already replaced by Date.now()). */
  at: number
  accountName?: string
  /** Best-effort cache prefilter only; the implementation must re-read the message. */
  messageType?: number
  text?: string
}

/**
 * One fresh send a person made in a group, as the engine sees it. Only the
 * identity of the conversation and the daemon event time are needed: the group
 * module records the human anchor from these and reads the pause authority back
 * when the next arrival is decided.
 */
export type SupportGroupHumanSendInput = {
  accountId: string
  threadId: string
  /** Event arrival time, epoch ms (NaN already replaced by Date.now()). */
  at: number
}

/** Registration seam for the automatic group @-reply module (W4). */
export type SupportGroupAutoSeam = {
  noteIncoming(input: SupportGroupIncomingInput): void
  /**
   * Optional: a seam that does not implement it leaves group human sends
   * unrecorded, exactly as before this entry point existed. Only a send a person
   * made outside this UI reaches it, never an automatic reply.
   */
  noteHumanSend?(input: SupportGroupHumanSendInput): void
  /** Whether the daemon identity belongs to a local send for this account and thread. */
  isOwnSend?(input: { accountId: string, threadId: string, messageId: string }): boolean
  /** Daemon send progress used to attach the eventual message id to a pending local send. */
  noteSendUpdate?(intent: SendIntent): void
}

let groupAutoSeam: SupportGroupAutoSeam | null = null

/**
 * Installs the group-automation seam; `null` removes it again. Registering
 * replaces the previous seam rather than stacking beside it.
 *
 * Counting contract for W4: when it records a group send it must call the send
 * ledger with `groupId`, so the stamp lands in `accountGroups` (C9). A direct
 * reply must omit `groupId` — after commit d4fc5bcc C9 counts group sends only,
 * so the full `account` bucket must never feed it.
 */
export function registerSupportGroupAuto(seam: SupportGroupAutoSeam | null): void {
  groupAutoSeam = seam
}

/**
 * Reports one fresh incoming group message to the group-automation seam.
 * Called only for a new `message.committed` with `direction: 'incoming'` on a
 * group thread; direct chats, outgoing sends, replayed frames and
 * `message.updated` never reach it. No-op when no seam is registered.
 */
export function noteSupportGroupIncoming(input: SupportGroupIncomingInput): void {
  groupAutoSeam?.noteIncoming(input)
}

/**
 * Reports one fresh human group send to the group-automation seam.
 * Called only for a new `message.committed` with `direction: 'outgoing'`,
 * `origin !== 'local_send'` and a group thread, so the AI's own sends never
 * reach it. Direct chats keep using `noteSupportHumanSend`, which requires the
 * workbench `marked` state that a group thread can never hold (contract C11.2-4).
 * No-op when no seam is registered or the seam has no `noteHumanSend`.
 */
export function noteSupportGroupHumanSend(input: SupportGroupHumanSendInput): void {
  groupAutoSeam?.noteHumanSend?.(input)
}

/**
 * Single group-thread test shared by both group seam call sites. When the
 * conversation is not in the thread list yet, the `@chatroom` id is the only
 * group evidence available.
 */
function isGroupThreadId(threadId: string): boolean {
  const thread = getState().threads.items.find(item => item.id === threadId)
  return thread ? thread.kind === 'group' : threadId.endsWith('@chatroom')
}

function onGlobalKeydown(event: KeyboardEvent): void {
  if (event.key === 'Escape' && getState().messages.lightboxSrc)
    setLightboxSrc(null)
}

function handleNarrowChange(event: MediaQueryListEvent): void {
  setNarrow(event.matches)
}

/** Keeps the document title in sync with the account and open conversation. */
export function syncDocumentTitle(): void {
  const state = getState()
  const account = state.session.account
  const active = selectActiveThread(state)
  // Show the WeChat nickname, never the local slot alias.
  const accountLabel = account?.authenticated ? (state.session.selfName || t('微信')) : t('微信登录')
  const threadLabel = active ? ` · ${threadName(active)}` : ''
  document.title = `${accountLabel}${threadLabel}`
}

let lastTitleKey = ''
let lastProfileKey = ''

/** Mirrors the App.vue watchers that react to derived state changes. */
function syncWatchers(): void {
  const state = getState()
  const titleKey = [
    state.session.account?.ownUsername,
    state.session.account?.authenticated,
    state.session.selfName,
    selectActiveThread(state)?.displayName,
  ].join('|')
  if (titleKey !== lastTitleKey) {
    lastTitleKey = titleKey
    syncDocumentTitle()
  }
  const profileKey = [
    state.threads.detailsOpen,
    selectDetailsPeerId(state),
    state.session.account?.id,
  ].join('|')
  if (profileKey !== lastProfileKey) {
    lastProfileKey = profileKey
    if (state.threads.detailsOpen && selectDetailsPeerId(state))
      void loadContactProfile()
    else
      resetContactProfile()
  }
}

let unsubscribeWatchers: (() => void) | null = null

/** Starts the interface: bootstrap, stream, layout detection and watchers. */
export function startEngine(): () => void {
  flags.disposed = false
  // The reference fixes this at module load. Keep the first value so an engine
  // restart does not reclassify replayed events as fresh.
  if (!flags.bootedAt)
    flags.bootedAt = Date.now()
  applyUiSettings()
  void bootstrap()
  window.addEventListener('keydown', onGlobalKeydown)
  try {
    flags.narrowQuery = window.matchMedia('(max-width: 768px)')
    setNarrow(flags.narrowQuery.matches)
    flags.narrowQuery.addEventListener('change', handleNarrowChange)
  }
  catch {
    setNarrow(false)
  }
  unsubscribeWatchers = store.subscribe(syncWatchers)
  lastTitleKey = ''
  lastProfileKey = ''
  syncWatchers()
  return disposeEngine
}

/** Stops every timer, stream and listener; called when the shell unmounts. */
export function disposeEngine(): void {
  flags.disposed = true
  window.removeEventListener('keydown', onGlobalKeydown)
  flags.narrowQuery?.removeEventListener('change', handleNarrowChange)
  flags.narrowQuery = null
  setQrObjectUrl(null)
  clearAllTimers()
  clearMessageMedia()
  clearStagedAttachments()
  revokeAllLocalMedia()
  clearToastTimers()
  stopStream()
  unsubscribeWatchers?.()
  unsubscribeWatchers = null
}

/** Opens the event stream and reconnects with the last cursor. */
export function startStream(): void {
  const account = getState().session.account
  if (flags.streamActive || !account?.authenticated)
    return
  stopStream()
  // Start the automatic takeover for this account before the stream opens, so no
  // event can arrive without its executor. Idempotent for the same account.
  ensureSupportAuto(account.id)
  // The friend-accept module (W3) gets the same lifecycle position. It is
  // registered at module load above, and stays idle until its own gates are on.
  ensureSupportFriendAuto(account.id)
  flags.streamActive = true
  flags.lastCursor = null
  const token = ++counters.streamToken
  const currentAccountId = account.id
  // After a daemon restart the snapshot can briefly map another contact's
  // avatar bytes to a username, and the old bytes are cached: drop them all.
  let streamOpenedOnce = false

  void (async () => {
    while (!flags.disposed && token === counters.streamToken && getState().session.account?.authenticated) {
      const controller = new AbortController()
      flags.streamAbort = controller
      try {
        setSession({ streamStatus: 'reconnecting' })
        await consumeEventStream({
          accountId: currentAccountId,
          after: flags.lastCursor,
          signal: controller.signal,
          onOpen: () => {
            if (token !== counters.streamToken)
              return
            setSession({ streamStatus: 'live' })
            // A successful connection starts from no refusal evidence.
            clearSendRestrictions()
            if (streamOpenedOnce) {
              invalidateAvatarCache()
              window.dispatchEvent(new Event('wx-avatars-invalidated'))
            }
            streamOpenedOnce = true
          },
          onEvent: event => handleStreamEvent(event),
          // Every frame, keep-alive comments included, is a wake source for the
          // automatic rules: background timers are throttled, network arrivals
          // are not, so this is how a hidden tab still checks its deadlines.
          onActivity: () => wakeSupportAuto(),
        })
      }
      catch (error) {
        // An expired cursor (410) drops the cursor so the next connection starts
        // at the daemon's current event head; other failures keep it.
        if (error instanceof Error && error.message.includes('410'))
          flags.lastCursor = null
      }
      if (token !== counters.streamToken || flags.disposed)
        return
      setSession({ streamStatus: 'reconnecting' })
      await sleep(1_600)
    }
  })()
}

/** Closes the event stream. */
export function stopStream(): void {
  counters.streamToken += 1
  flags.streamActive = false
  setSession({ streamStatus: 'idle' })
  flags.streamAbort?.abort()
  flags.streamAbort = null
  // No stream means no incoming events and no wake source, so the executor and
  // its leadership go with it. Safe when nothing was ever started.
  stopSupportAuto()
  stopSupportFriendAuto()
}

/** Applies one event from the stream. */
export function handleStreamEvent(event: WechatEvent): void {
  if (event.cursor)
    flags.lastCursor = event.cursor

  const kind = event.kind
  if (kind === 'message.committed' || kind === 'message.updated') {
    const threadId = String(event.data.threadId ?? '')
    const messageId = String(event.data.messageId ?? '')
    // Only a genuinely new, fresh message counts as unread. message.updated
    // covers media completion, edits and read receipts on old messages and is
    // replayed when a page reloads or a conversation opens.
    const isNewMessage = kind === 'message.committed' && isFreshEvent(event.createdAt)
    // A fresh incoming message in a marked support thread starts waiting for a
    // human. This runs beside the unread logic and never changes it.
    if (isNewMessage && threadId) {
      const accountId = getState().session.account?.id
      let own = false
      if (accountId && event.data.direction === 'outgoing' && event.data.origin !== 'local_send') {
        try {
          own = accountId !== ''
            && messageId !== ''
            && groupAutoSeam?.isOwnSend?.({ accountId, threadId, messageId }) === true
        }
        catch {
          own = false
        }
      }
      if (accountId && event.data.direction === 'outgoing' && event.data.origin !== 'local_send' && !own) {
        const createdAt = Date.parse(event.createdAt)
        const at = Number.isFinite(createdAt) ? createdAt : Date.now()
        // A group thread is never workbench-marked (contract C11.2-4), so the
        // direct path's marked guard would drop every human group send. The group
        // seam records the same anchor from the authoritative `lastHumanAt` store
        // instead. A local-send origin and a persisted send identity are excluded above,
        // while an unknown identity still writes the anchor (C7-b).
        if (isGroupThreadId(threadId))
          noteSupportGroupHumanSend({ accountId, threadId, at })
        else
          noteSupportHumanSend(accountId, threadId, at)
      }
      if (accountId && event.data.direction === 'incoming') {
        noteSupportIncoming(accountId, threadId, messageId)
        // The phase-two executor sees this fresh message using the daemon event
        // timestamp; a history replay can never start an automatic reply.
        const thread = getState().threads.items.find(item => item.id === threadId)
        const createdAt = Date.parse(event.createdAt)
        // The event may not carry a reliable kind/body. Use the message cache as
        // a best-effort prefilter; the due-time history read remains authoritative.
        const cachedMessages = threadMessagesCache.get(threadId)?.items
          ?? recentMessages.get(threadId)?.items
          ?? []
        const cachedMessage = cachedMessages.find(message => message.id === messageId)
        // Both automation seams read the same view of this message; computing it
        // once keeps the prefilter the executor sees identical to the one W4 gets.
        const at = Number.isFinite(createdAt) ? createdAt : Date.now()
        const resolvedName = thread ? threadName(thread) : threadId
        const accountName = getState().session.selfName
        const cachedFields: { messageType?: number, text?: string } = cachedMessage
          ? { messageType: cachedMessage.type, text: cachedMessage.body ?? '' }
          : {}
        noteSupportAutoIncoming({
          accountId,
          threadId,
          threadName: resolvedName,
          messageId,
          at,
          ...cachedFields,
          ...(thread ? { threadKind: thread.kind } : {}),
          accountName,
        })
        // Group threads only, using the same predicate as the human-send branch.
        if (isGroupThreadId(threadId)) {
          noteSupportGroupIncoming({
            accountId,
            threadId,
            threadName: resolvedName,
            messageId,
            at,
            accountName,
            ...cachedFields,
          })
        }
      }
    }
    // The support workbench keeps its own read-only list; tell it about every
    // committed message so an open conversation can refresh itself. This is
    // independent of the unread and badge logic below.
    if (isNewMessage && threadId) {
      const accountId = getState().session.account?.id
      if (accountId)
        emitSupportMessage(accountId, threadId)
    }
    const state = getState()
    if (threadId && threadId !== state.threads.activeThreadId) {
      const thread = state.threads.items.find(item => item.id === threadId)
      if (thread && isNewMessage) {
        thread.unreadCount = (thread.unreadCount ?? 0) + 1
        touchThreads()
        scheduleIncomingToast(threadId)
      }
    }
    if (threadId && threadId === state.threads.activeThreadId) {
      if (!handles.messageList?.isAtBottom())
        setMessages(current => ({ unseenBelow: current.unseenBelow + 1 }))
      scheduleMessageRefresh(threadId)
      // A new message in the open conversation is reported read immediately,
      // matching the official client; otherwise the daemon counts it unread.
      if (isNewMessage) {
        const thread = getState().threads.items.find(item => item.id === threadId)
        if (thread) {
          thread.unreadCount = 0
          touchThreads()
          scheduleAutoRead(thread)
        }
      }
    }
    scheduleThreadRefresh()
    return
  }

  if (kind === 'thread.read-state') {
    // Another device read the conversation: clear the badge, drop its cards and
    // refresh for the authoritative partial-read counts.
    const threadId = String(event.data.threadId ?? '')
    if (threadId) {
      const state = getState()
      const thread = state.threads.items.find(item => item.id === threadId)
      if (thread && (thread.unreadCount ?? 0) > 0) {
        thread.unreadCount = 0
        touchThreads()
      }
      for (const toast of [...state.ui.toasts]) {
        if (toast.threadId === threadId)
          dismissToast(toast.id)
      }
    }
    scheduleThreadRefresh()
    return
  }

  if (kind === 'thread.updated' || kind === 'contacts.updated' || kind === 'group.updated') {
    scheduleThreadRefresh()
    if (kind === 'contacts.updated')
      void loadContactDirectory()
    return
  }

  if (kind === 'send.updated') {
    const sendId = String(event.data.id ?? '')
    const sendState = String(event.data.state ?? '')
    try {
      groupAutoSeam?.noteSendUpdate?.(event.data as unknown as SendIntent)
    }
    catch {
      // Send bookkeeping must not change the optimistic-message update.
    }
    if (sendId) {
      const local = getState().messages.items.find(item => item.local && item.sendId === sendId)
      if (local && sendState) {
        local.sendState = sendState
        if (sendState === 'accepted') {
          local.pending = false
          if (getState().threads.activeThreadId === local.threadId)
            scheduleMessageRefresh(local.threadId, 200)
        }
        else if (sendState === 'failed' || sendState === 'needs_review') {
          local.pending = false
          local.sendError = sendState === 'failed'
            ? sendFailureMessage(event.data.errorCode)
            : t('发送结果待确认，请检查聊天记录')
          if (sendState === 'failed')
            applySendRestrictions(sendRestriction({ code: String(event.data.errorCode ?? ''), state: sendState }))
        }
        setMessages(current => ({ items: [...current.items] }))
      }
    }
    return
  }

  if (kind === 'account.updated' || kind === 'login.updated') {
    timers.accountRefresh = clearTimer(timers.accountRefresh)
    timers.accountRefresh = window.setTimeout(() => {
      void pollAccount()
    }, 800)
  }
}
