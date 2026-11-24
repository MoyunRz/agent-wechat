// Message composer. It takes no props: the draft, staged attachments, quoted
// message and mention list all come from the store, and every interaction calls
// an action. The textarea keeps the Vue component's auto-grow and its
// Enter/Shift+Enter contract.

import { useCallback, useEffect, useRef, useState } from 'react'
import type { ChangeEvent, ClipboardEvent, KeyboardEvent } from 'react'
import { EMOTICON_LIST } from '../emoticons'
import { threadName } from '../format'
import { useT } from '../i18n/useT'
import {
  insertMentionToken,
  isSelfMember,
  memberMentionLabel,
  MemberDirectoryController,
  mentionCaretAfterTrigger,
  shouldSelectMentionOnEnter,
  type MemberDirectoryState,
} from '../members'
import {
  cancelReply,
  clearRegisteredMentionOptions,
  loadGroupDetail,
  loadGroupMemberPage,
  markMembersReadDenied,
  registerComposerHandle,
  registerMentionOption,
  removeAttachment,
  selectActiveThread,
  selectActiveThreadIsGroup,
  selectCanMentionAll,
  selectConnectionState,
  selectGroupMemberSeed,
  selectMembersReadDenied,
  selectSendDenied,
  selectReplyToDisplay,
  sendMessage,
  setDraft,
  stageFiles,
} from '../store/actions'
import { useStore } from '../store/hooks'
import { registerComposerView } from '../store/viewRefs'
import type { GroupMember, MentionOption, StagedAttachment } from '../types'
import Icon from './Icon'
import LoadingDots from './LoadingDots'
import type { IconName } from './Icon'
import '../styles/components/composer.css'

const MAX_TEXTAREA_HEIGHT = 132
/** Grace period after blur so a click on a mention entry still lands. */
const MENTION_BLUR_DELAY = 150

function iconFor(kind: StagedAttachment['kind']): IconName {
  switch (kind) {
    case 'image':
      return 'image'
    case 'video':
      return 'video'
    case 'voice':
      return 'mic'
    default:
      return 'paperclip'
  }
}

export default function Composer() {
  const t = useT()
  const draft = useStore(state => state.messages.draft)
  const attachments = useStore(state => state.messages.attachments)
  const account = useStore(state => state.session.account)
  const activeThread = useStore(selectActiveThread)
  const activeThreadId = useStore(state => state.threads.activeThreadId)
  const mentionAvailable = useStore(selectActiveThreadIsGroup)
  const canMentionAll = useStore(selectCanMentionAll)
  const sendDenied = useStore(selectSendDenied)
  const membersReadDenied = useStore(selectMembersReadDenied)
  const replyTo = useStore(selectReplyToDisplay)
  const connectionState = useStore(selectConnectionState)
  // Subscribe to group detail updates so a late canMentionAll=false hides @所有人.
  useStore(state => state.messages.groupDetailVersion)

  const disabled = connectionState === 'offline'
  const mentionsBlocked = sendDenied || membersReadDenied
  // The shell has no sending flag (the Vue shell never passed one either):
  // queued sends are shown on the optimistic bubble instead. The branch is kept
  // so the send button markup stays identical to the Vue component.
  const sending = false
  const canSend = Boolean(draft.trim()) || attachments.length > 0
  const placeholder = activeThread
    ? t('发消息给 {name}', { name: t(threadName(activeThread)) })
    : t('输入消息')

  const textareaRef = useRef<HTMLTextAreaElement | null>(null)
  const fileInputRef = useRef<HTMLInputElement | null>(null)
  /** Caret position requested by an insertion, applied after the draft renders. */
  const pendingSelectionRef = useRef<number | null>(null)
  const composingRef = useRef(false)
  const mentionBlurTimer = useRef<number | null>(null)

  const [showEmoticons, setShowEmoticons] = useState(false)
  const [mentionOpen, setMentionOpen] = useState(false)
  const [mentionQuery, setMentionQuery] = useState('')
  const [mentionTriggerStart, setMentionTriggerStart] = useState(-1)
  const [mentionActive, setMentionActive] = useState(0)
  const [mentionState, setMentionState] = useState<MemberDirectoryState | null>(null)
  const mentionControllerRef = useRef<MemberDirectoryController | null>(null)
  const mentionControllerKeyRef = useRef('')

  const closeMention = useCallback((): void => {
    mentionControllerRef.current?.close()
    setMentionOpen(false)
    setMentionQuery('')
    setMentionTriggerStart(-1)
    setMentionActive(0)
  }, [])

  function mentionController(threadId: string): MemberDirectoryController | null {
    if (!account || !threadId)
      return null
    const key = `${account.id}:${threadId}`
    if (mentionControllerRef.current && mentionControllerKeyRef.current === key)
      return mentionControllerRef.current
    mentionControllerRef.current?.close()
    const controller = new MemberDirectoryController({
      accountId: account.id,
      roomId: threadId,
      loadPage: request => loadGroupMemberPage(
        request.accountId,
        request.roomId,
        request.query,
        request.cursor,
      ),
      seed: selectGroupMemberSeed(threadId),
      mergeSeedOnSearch: true,
      onChange: (next) => {
        if (next.phase === 'denied')
          markMembersReadDenied()
        setMentionState(next)
      },
    })
    mentionControllerRef.current = controller
    mentionControllerKeyRef.current = key
    setMentionState(controller.getState())
    return controller
  }

  // A conversation switch closes the picker and invalidates its requests.
  useEffect(() => {
    closeMention()
    clearRegisteredMentionOptions()
    return () => {
      mentionControllerRef.current?.close()
      mentionControllerRef.current = null
      mentionControllerKeyRef.current = ''
    }
  }, [account?.id, activeThreadId, closeMention])

  // Going offline stops the picker's requests; reconnecting resumes them.
  useEffect(() => {
    if (!mentionOpen)
      return
    mentionControllerRef.current?.setOffline(connectionState !== 'online')
  }, [connectionState, mentionOpen])

  // Stable insertion API for the member directory (registered handle).
  const insertStateRef = useRef({ draft, disabled, mentionAvailable, sendDenied, membersReadDenied, canMentionAll })
  insertStateRef.current = { draft, disabled, mentionAvailable, sendDenied, membersReadDenied, canMentionAll }
  const insertMention = useCallback((option: MentionOption): void => {
    const current = insertStateRef.current
    if (current.disabled || !current.mentionAvailable || current.sendDenied || current.membersReadDenied)
      return
    if (option.all && !current.canMentionAll)
      return
    const el = textareaRef.current
    const caret = el?.selectionStart ?? current.draft.length
    const result = insertMentionToken(current.draft, caret, option)
    registerMentionOption(option)
    pendingSelectionRef.current = result.caret
    setDraft(result.text)
    closeMention()
    el?.focus()
  }, [closeMention])

  function cancelMentionBlur(): void {
    if (mentionBlurTimer.current !== null) {
      window.clearTimeout(mentionBlurTimer.current)
      mentionBlurTimer.current = null
    }
  }

  function closeMentionSoon(): void {
    cancelMentionBlur()
    mentionBlurTimer.current = window.setTimeout(() => {
      mentionBlurTimer.current = null
      closeMention()
    }, MENTION_BLUR_DELAY)
  }

  function resize(): void {
    const el = textareaRef.current
    if (!el)
      return
    el.style.height = 'auto'
    const contentHeight = el.scrollHeight
    el.style.height = `${Math.min(contentHeight, MAX_TEXTAREA_HEIGHT)}px`
    el.style.overflowY = contentHeight > MAX_TEXTAREA_HEIGHT ? 'auto' : 'hidden'
  }

  const focus = useCallback((): void => {
    textareaRef.current?.focus()
  }, [])

  function toggleEmoticons(): void {
    if (disabled)
      return
    setShowEmoticons(!showEmoticons)
  }

  function closeEmoticons(): void {
    setShowEmoticons(false)
  }

  /** Inserts the emoticon token at the caret and moves the caret after it. */
  function insertEmoticon(name: string): void {
    if (disabled)
      return
    const el = textareaRef.current
    const token = `[${name}]`
    const value = draft
    if (el) {
      const start = el.selectionStart ?? value.length
      const end = el.selectionEnd ?? value.length
      pendingSelectionRef.current = start + token.length
      setDraft(value.slice(0, start) + token + value.slice(end))
    }
    else {
      setDraft(value + token)
    }
  }

  /** Opens the controller for this group and seeds it from the local cache. */
  function openMention(query: string, triggerStart: number): void {
    const threadId = activeThreadId ?? ''
    const controller = mentionController(threadId)
    if (!controller)
      return
    controller.setSeed(selectGroupMemberSeed(threadId))
    controller.open()
    setMentionOpen(true)
    setMentionQuery(query)
    setMentionTriggerStart(triggerStart)
    setMentionActive(0)
    if (query)
      controller.setQuery(query)
    void loadGroupDetail(threadId)
  }

  /**
   * Detects an '@keyword' fragment before the caret: it must follow the start
   * of the text or whitespace and must not contain the mention separator
   * U+2005. With no arguments the value and caret come from the textarea.
   */
  function detectMention(value?: string, caret?: number): void {
    cancelMentionBlur()
    if (!mentionAvailable || disabled || mentionsBlocked) {
      if (mentionOpen)
        closeMention()
      return
    }
    const el = textareaRef.current
    const text = value ?? draft
    const at = caret ?? el?.selectionStart ?? text.length
    const match = /(?:^|\s)@([^\u2005]*)$/u.exec(text.slice(0, at))
    if (!match) {
      closeMention()
      return
    }
    const triggerStart = at - match[1].length - 1
    if (!mentionOpen) {
      openMention(match[1], triggerStart)
      return
    }
    setMentionQuery(match[1])
    setMentionTriggerStart(triggerStart)
    mentionControllerRef.current?.setQuery(match[1])
  }

  function selectMention(option: MentionOption): void {
    cancelMentionBlur()
    const el = textareaRef.current
    const value = draft
    const caret = el?.selectionStart ?? value.length
    const start = mentionTriggerStart
    if (start < 0 || start > caret) {
      closeMention()
      return
    }
    // Mention spans end with U+2005 (four-per-em space); sending scans for it.
    const token = `@${option.label}\u{2005}`
    pendingSelectionRef.current = start + token.length
    setDraft(value.slice(0, start) + token + value.slice(caret))
    registerMentionOption(option)
    closeMention()
  }

  /** Toolbar @ button: inserts '@' at the caret and opens the picker. */
  function triggerMentionPicker(): void {
    if (disabled || !mentionAvailable || mentionsBlocked)
      return
    cancelMentionBlur()
    const el = textareaRef.current
    const value = draft
    const caret = el?.selectionStart ?? value.length
    const previous = value[caret - 1] ?? ''
    const prefix = caret > 0 && !/\s/u.test(previous) ? ' ' : ''
    const triggerStart = caret + prefix.length
    pendingSelectionRef.current = triggerStart + 1
    setDraft(value.slice(0, caret) + prefix + '@' + value.slice(caret))
    openMention('', triggerStart)
  }

  function openFilePicker(): void {
    if (disabled)
      return
    fileInputRef.current?.click()
  }

  function onFilesPicked(event: ChangeEvent<HTMLInputElement>): void {
    const input = event.currentTarget
    const files = Array.from(input.files ?? [])
    if (files.length > 0)
      stageFiles(files)
    input.value = ''
  }

  /** Pasted images and files are staged; plain text keeps the default paste. */
  function onPaste(event: ClipboardEvent<HTMLTextAreaElement>): void {
    if (disabled)
      return
    const files = Array.from(event.clipboardData?.files ?? [])
    if (files.length === 0)
      return
    event.preventDefault()
    stageFiles(files)
  }

  function submit(): void {
    if (disabled || sending)
      return
    if (!canSend)
      return
    void sendMessage()
  }

  function onInput(event: ChangeEvent<HTMLTextAreaElement>): void {
    const target = event.target
    setDraft(target.value)
    resize()
    detectMention(target.value, target.selectionStart ?? undefined)
  }

  const mentionEntries = buildMentionEntries(
    mentionState?.items ?? [],
    mentionQuery,
    canMentionAll ? { id: 'notify@all', label: t('所有人'), all: true } : null,
    account?.ownUsername ?? null,
  )

  useEffect(() => {
    if (!mentionOpen)
      return
    setMentionActive((current) => {
      if (mentionEntries.length === 0)
        return 0
      if (mentionEntries[current]?.selectable)
        return current
      const first = mentionEntries.findIndex(entry => entry.selectable)
      return first >= 0 ? first : 0
    })
  }, [mentionOpen, mentionState, mentionQuery, canMentionAll, account?.ownUsername])

  function moveMentionActive(delta: number): void {
    if (mentionEntries.length === 0)
      return
    let index = mentionActive
    for (let step = 0; step < mentionEntries.length; step++) {
      index = (index + delta + mentionEntries.length) % mentionEntries.length
      if (mentionEntries[index]?.selectable) {
        setMentionActive(index)
        return
      }
    }
  }

  /** Closing without inserting puts the caret back after the typed '@'. */
  function closeMentionRestoringCaret(): void {
    const caret = mentionCaretAfterTrigger(mentionTriggerStart)
    closeMention()
    const el = textareaRef.current
    if (el) {
      el.focus()
      el.selectionStart = caret
      el.selectionEnd = caret
    }
  }

  function onKeydown(event: KeyboardEvent<HTMLTextAreaElement>): void {
    if (mentionOpen) {
      if (event.key === 'Escape') {
        event.preventDefault()
        // The picker is the topmost layer; the shell must not close details.
        event.stopPropagation()
        closeMentionRestoringCaret()
        return
      }
      if (event.key === 'ArrowDown' && mentionEntries.length > 0) {
        event.preventDefault()
        moveMentionActive(1)
        return
      }
      if (event.key === 'ArrowUp' && mentionEntries.length > 0) {
        event.preventDefault()
        moveMentionActive(-1)
        return
      }
      if (shouldSelectMentionOnEnter({
        key: event.key,
        shiftKey: event.shiftKey,
        isComposing: event.nativeEvent.isComposing,
        composing: composingRef.current,
      })) {
        // Enter only inserts a mention while the picker is open; it never sends.
        event.preventDefault()
        const entry = mentionEntries[mentionActive]
        if (entry?.selectable)
          selectMention(entry.option)
        else
          closeMention()
        return
      }
    }
    if (event.key === 'Escape' && showEmoticons) {
      event.preventDefault()
      event.stopPropagation()
      closeEmoticons()
      return
    }
    if (event.key !== 'Enter' || event.shiftKey || event.nativeEvent.isComposing || composingRef.current)
      return
    event.preventDefault()
    submit()
  }

  // The Vue watcher on the model value: refit the textarea after every change,
  // collapse the mention picker when the draft was cleared (for example after a
  // send), and place the caret an insertion asked for.
  useEffect(() => {
    resize()
    if (!draft)
      closeMention()
    if (pendingSelectionRef.current !== null) {
      const caret = pendingSelectionRef.current
      pendingSelectionRef.current = null
      focus()
      const el = textareaRef.current
      if (el) {
        el.selectionStart = caret
        el.selectionEnd = caret
      }
    }
  }, [draft])

  useEffect(() => {
    resize()
  }, [])

  useEffect(() => {
    const handle = { focus, insertMention }
    // Two registries exist: the view registry and the action handle that
    // startReply, sendMessage and the member directory read.
    registerComposerView(handle)
    registerComposerHandle(handle)
    return () => {
      registerComposerHandle(null)
      registerComposerView(null)
      if (mentionBlurTimer.current !== null) {
        window.clearTimeout(mentionBlurTimer.current)
        mentionBlurTimer.current = null
      }
    }
  }, [focus, insertMention])

  const pickerPhase = mentionState?.phase ?? 'loading'
  const pickerSearching = pickerPhase === 'loading' || pickerPhase === 'searching'
  const pickerQueryActive = Boolean(mentionQuery.trim())
  const pickerRetryable = pickerPhase === 'error' || pickerPhase === 'auth'
  let pickerFailureView: {
    icon: 'alert' | 'lock' | 'wifi-off'
    tone: 'warn' | 'bad'
    title: string
    copy: string
  } | null = null
  if (pickerPhase === 'offline') {
    pickerFailureView = {
      icon: 'wifi-off',
      tone: 'warn',
      title: t('暂无法读取成员'),
      copy: t('重新连接后再查看群成员。'),
    }
  }
  else if (pickerPhase === 'denied') {
    pickerFailureView = {
      icon: 'lock',
      tone: 'warn',
      title: t('无法搜索群成员'),
      copy: t('当前账号没有群成员读取权限。'),
    }
  }
  else if (pickerPhase === 'notFound') {
    pickerFailureView = {
      icon: 'lock',
      tone: 'warn',
      title: t('无法查看该群成员'),
      copy: t('群会话已不可访问。'),
    }
  }
  else if (pickerPhase === 'auth') {
    pickerFailureView = {
      icon: 'alert',
      tone: 'bad',
      title: t('无法搜索群成员'),
      copy: t('登录状态已失效，请重新登录。'),
    }
  }
  else if (pickerPhase === 'error') {
    pickerFailureView = {
      icon: 'alert',
      tone: 'bad',
      title: t('群成员搜索失败'),
      copy: t('请稍后重试。'),
    }
  }

  return (
    <footer className="composer">
      <div className={disabled ? 'composer-box disabled' : 'composer-box'}>
        <input
          className="file-input"
          ref={fileInputRef}
          type="file"
          multiple
          accept="image/*,video/*,audio/*"
          onChange={onFilesPicked}
        />

        {replyTo
          ? (
            <div className="reply-bar">
              <Icon name="reply" size={13} className="reply-bar-icon" />
              <span className="reply-bar-text">
                <strong>{replyTo.sender}</strong>{replyTo.preview}
              </span>
              <button
                className="reply-bar-close"
                type="button"
                title={t('取消引用')}
                onClick={cancelReply}
              >
                <Icon name="close" size={12} />
              </button>
            </div>
          )
          : null}

        {attachments.length > 0
          ? (
            <div className="staged-list">
              {attachments.map(item => (
                <div key={item.id} className="staged-item">
                  {item.kind === 'image' && item.previewUrl
                    ? <img src={item.previewUrl} alt="" className="staged-preview" />
                    : (
                      <span className="staged-icon">
                        <Icon name={iconFor(item.kind)} size={15} />
                      </span>
                    )}
                  <span className="staged-name">{item.name}</span>
                  <button
                    className="staged-remove"
                    type="button"
                    title={t('移除附件')}
                    onClick={() => removeAttachment(item.id)}
                  >
                    <Icon name="close" size={12} />
                  </button>
                </div>
              ))}
            </div>
          )
          : null}

        {showEmoticons
          ? (
            <div className="emoticon-panel">
              <div className="emoticon-head">
                <span>{t('黄豆表情')}</span>
                <button className="emoticon-close" type="button" title={t('收起')} onClick={closeEmoticons}>
                  <Icon name="close" size={12} />
                </button>
              </div>
              <div className="emoticon-grid">
                {EMOTICON_LIST.map(item => (
                  <button
                    key={item.name}
                    className="emoticon-cell"
                    type="button"
                    title={`[${item.name}]`}
                    onClick={() => insertEmoticon(item.name)}
                  >
                    {item.emoji}
                  </button>
                ))}
              </div>
            </div>
          )
          : null}

        {mentionOpen
          ? (
            <div className="mention-panel" role="dialog" aria-label={t('提及成员')}>
              <div className="mention-head">
                <strong>{t('提及成员')}</strong>
                <button
                  className="mention-close"
                  type="button"
                  title={t('关闭提及选择器')}
                  aria-label={t('关闭提及选择器')}
                  onMouseDown={event => event.preventDefault()}
                  onClick={closeMentionRestoringCaret}
                >
                  <Icon name="close" size={12} />
                </button>
              </div>
              <div className="mention-body">
                {membersReadDenied
                  ? (
                    <MentionStatus
                      icon="lock"
                      tone="warn"
                      title={t('无法搜索群成员')}
                      copy={t('当前账号没有群成员读取权限。')}
                    />
                  )
                  : sendDenied
                    ? (
                      <MentionStatus
                        icon="lock"
                        tone="warn"
                        title={t('当前账号没有发送权限')}
                        copy={t('不能插入提及。')}
                      />
                    )
                    : connectionState !== 'online'
                      ? (
                        <MentionStatus
                          icon="wifi-off"
                          tone="warn"
                          title={t('暂无法读取成员')}
                          copy={t('重新连接后再查看群成员。')}
                        />
                      )
                      : pickerFailureView
                        ? (
                          <MentionStatus
                            icon={pickerFailureView.icon}
                            tone={pickerFailureView.tone}
                            title={pickerFailureView.title}
                            copy={pickerFailureView.copy}
                            action={pickerRetryable
                              ? { label: t('重试'), onClick: () => mentionControllerRef.current?.retry() }
                              : undefined}
                          />
                        )
                        : (
                          <>
                            {pickerSearching
                              ? (
                                <p className="mention-status-text" role="status">
                                  {pickerQueryActive ? t('正在搜索群成员…') : t('正在读取群成员…')}
                                </p>
                              )
                              : null}

                            {!pickerQueryActive && mentionEntries.length > 0
                              ? <p className="mention-meta"><span>{t('缓存成员')}</span></p>
                              : null}

                            {mentionEntries.length > 0
                              ? (
                                <div className="mention-list scrollbar-thin" role="listbox" aria-label={t('可提及的成员')}>
                                  {mentionEntries.map((entry, index) => entry.self
                                    ? (
                                      <div key={entry.option.id} className="mention-item is-static">
                                        <span className="mention-at">@</span>
                                        <span className="mention-label">{entry.option.label}</span>
                                        <span className="mention-self">{t('我')}</span>
                                      </div>
                                    )
                                    : (
                                      <button
                                        key={entry.option.id}
                                        className={index === mentionActive ? 'mention-item active' : 'mention-item'}
                                        type="button"
                                        role="option"
                                        aria-selected={index === mentionActive}
                                        title={entry.option.all ? t('所有人') : entry.option.label}
                                        onMouseDown={event => event.preventDefault()}
                                        onClick={() => selectMention(entry.option)}
                                      >
                                        <span className="mention-at">@</span>
                                        <span className="mention-label">{entry.option.label}</span>
                                        {entry.option.all ? <span className="mention-tag">{t('全体成员')}</span> : null}
                                      </button>
                                    ))}
                                </div>
                              )
                              : pickerSearching
                                ? (
                                  <div className="mention-skeleton" aria-hidden="true">
                                    {Array.from({ length: 2 }, (_, index) => (
                                      <div key={index} className="mention-skeleton-row">
                                        <span className="mention-skeleton-at" />
                                        <span className="mention-skeleton-line" />
                                      </div>
                                    ))}
                                  </div>
                                )
                                : (
                                  <div className="mention-empty">
                                    {pickerQueryActive ? t('未找到匹配成员') : t('暂无可显示的群成员')}
                                  </div>
                                )}

                            {mentionState?.pageError
                              ? (
                                <MentionStatus
                                  icon="alert"
                                  tone="bad"
                                  title={t('未能加载更多')}
                                  copy={t('已显示的成员仍可查看。')}
                                  action={{ label: t('重试'), onClick: () => mentionControllerRef.current?.retryPage() }}
                                />
                              )
                              : mentionState?.loadingMore
                                ? (
                                  <div className="mention-page-more" role="status">
                                    <p className="mention-status-text">{t('正在读取更多成员…')}</p>
                                    <div
                                      className="mention-progress"
                                      role="progressbar"
                                      aria-label={t('成员加载进度')}
                                    >
                                      <span className="indeterminate" />
                                    </div>
                                  </div>
                                )
                                : mentionState?.nextCursor && mentionEntries.length > 0
                                  ? (
                                    <button
                                      type="button"
                                      className="mention-load-more"
                                      onMouseDown={event => event.preventDefault()}
                                      onClick={() => mentionControllerRef.current?.loadMore()}
                                    >
                                      {t('加载更多')}
                                    </button>
                                  )
                                  : mentionEntries.length > 0
                                    ? <p className="mention-last">{t('已显示所有可用结果')}</p>
                                    : null}
                          </>
                        )}
              </div>
            </div>
          )
          : null}

        <textarea
          ref={textareaRef}
          value={draft}
          rows={1}
          placeholder={placeholder}
          disabled={disabled}
          spellCheck={false}
          onChange={onInput}
          onKeyDown={onKeydown}
          onPaste={onPaste}
          onClick={() => detectMention()}
          onBlur={closeMentionSoon}
          onCompositionStart={() => { composingRef.current = true }}
          onCompositionEnd={() => { composingRef.current = false }}
        />

        <div className="composer-toolbar">
          <div className="composer-tools">
            <button
              className={showEmoticons ? 'tool-button active' : 'tool-button'}
              type="button"
              title={t('黄豆表情')}
              disabled={disabled}
              onClick={toggleEmoticons}
            >
              <Icon name="smile" size={16} />
            </button>
            <button
              className="tool-button"
              type="button"
              title={t('发送图片、视频或语音')}
              disabled={disabled}
              onClick={openFilePicker}
            >
              <Icon name="paperclip" size={16} />
            </button>
            <button
              className="tool-button"
              type="button"
              title={mentionsBlocked
                ? t('当前账号没有发送权限')
                : mentionAvailable ? t('提及群成员') : t('群聊中可提及成员')}
              disabled={disabled || !mentionAvailable || mentionsBlocked}
              onClick={triggerMentionPicker}
            >
              <Icon name="at" size={16} />
            </button>
          </div>

          <div className="composer-actions">
            <span className="composer-hint">{t('Enter 发送 · Shift + Enter 换行')}</span>
            <button
              className="send-button"
              type="button"
              disabled={disabled || sending || !canSend}
              title={sending ? t('发送中') : t('发送 (Enter)')}
              onClick={submit}
            >
              <span>{t('发送')}</span>
              {sending
                ? <LoadingDots />
                : <Icon name="send" size={14} />}
            </button>
          </div>
        </div>
      </div>
    </footer>
  )
}

type MentionEntry = {
  option: MentionOption
  member: GroupMember | null
  self: boolean
  selectable: boolean
}

/**
 * Picker rows: @所有人 only without a query and only when permitted, then the
 * merged cache/server members. The signed-in member is shown with a badge but
 * cannot be mentioned.
 */
function buildMentionEntries(
  members: GroupMember[],
  query: string,
  all: MentionOption | null,
  ownUsername: string | null,
): MentionEntry[] {
  const entries: MentionEntry[] = []
  if (!query.trim() && all)
    entries.push({ option: all, member: null, self: false, selectable: true })
  for (const member of members) {
    const self = isSelfMember(member, ownUsername)
    entries.push({
      option: { id: member.id, label: memberMentionLabel(member) },
      member,
      self,
      selectable: !self,
    })
  }
  return entries
}

function MentionStatus({
  icon,
  tone,
  title,
  copy,
  action,
}: {
  icon: 'alert' | 'lock' | 'wifi-off'
  tone: 'warn' | 'bad'
  title: string
  copy: string
  action?: { label: string, onClick: () => void }
}) {
  return (
    <div className={`mention-status ${tone}`} role="status">
      <Icon name={icon} size={15} />
      <div className="mention-status-main">
        <strong>{title}</strong>
        <p>{copy}</p>
        {action
          ? (
            <button
              type="button"
              className="mention-retry"
              onMouseDown={event => event.preventDefault()}
              onClick={action.onClick}
            >
              <Icon name="refresh" size={12} />
              {action.label}
            </button>
          )
          : null}
      </div>
    </div>
  )
}