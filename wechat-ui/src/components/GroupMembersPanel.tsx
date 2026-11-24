// Group member directory. Renders a right drawer on desktop and a full overlay
// on narrow screens; the member/search state machine lives in `members.ts`.

import { useEffect, useLayoutEffect, useRef, useState } from 'react'
import type { UIEvent } from 'react'
import { useT } from '../i18n/useT'
import {
  isSelfMember,
  memberMentionLabel,
  memberName,
  memberRowAction,
  memberRowShowsMention,
  memberSavedKey,
  memberSecondaryIdentity,
  MemberDirectoryController,
  type MemberDirectoryState,
  type MemberPhase,
} from '../members'
import {
  insertComposerMention,
  loadGroupDetail,
  loadGroupMemberPage,
  markMembersReadDenied,
  openContactEditor,
  selectGroupMemberSeed,
} from '../store/actions'
import { useStore } from '../store/hooks'
import { memberMentionAllowed } from '../send-restrictions'
import type { GroupMember, MentionOption } from '../types'
import Icon from './Icon'
import ThreadAvatar from './ThreadAvatar'
import '../styles/components/members.css'

type GroupMembersPanelProps = {
  accountId: string
  threadId: string
  groupName: string
  ownUsername: string | null
  online: boolean
  /** A refused send marked the session read-only; rows keep no write action. */
  sendDenied: boolean
  /** False when the account has left the group; null while it is unknown. */
  isInGroup?: boolean | null
  onClose: () => void
  /** Called after an inserted mention: the composer already owns the focus. */
  onInserted: () => void
}

/**
 * One directory row. A saved contact opens its profile card; the standalone @
 * button inserts a mention and never sends. Unsaved members are static.
 */
function MemberRow({
  accountId,
  member,
  self,
  saved,
  sendAllowed,
  onProfile,
  onMention,
}: {
  accountId: string
  member: GroupMember
  self: boolean
  saved: boolean
  sendAllowed: boolean
  onProfile: (contactId: string) => void
  onMention: (option: MentionOption) => void
}) {
  const t = useT()
  const name = memberName(member) || member.username
  const secondary = memberSecondaryIdentity(member, name)
  const label = memberMentionLabel(member)
  const action = memberRowAction({ self, sendAllowed, saved })
  const showMention = memberRowShowsMention({ self, sendAllowed, saved })
  const identity = (
    <>
      <ThreadAvatar
        accountId={accountId}
        name={name}
        username={member.username}
        kind="direct"
        size={30}
      />
      <span className="member-label">
        <span className="member-name">
          <strong>{name}</strong>
          {self ? <span className="member-badge">{t('我')}</span> : null}
        </span>
        {secondary ? <span className="member-secondary">{secondary}</span> : null}
      </span>
    </>
  )
  return (
    <div className={action === 'profile' ? 'member-row has-profile' : 'member-row is-static'}>
      {action === 'profile'
        ? (
          <button
            type="button"
            className="member-main"
            title={t('联系人资料')}
            aria-label={t('联系人资料')}
            onClick={() => onProfile(memberSavedKey(member))}
          >
            {identity}
          </button>
        )
        : <div className="member-main">{identity}</div>}
      {showMention
        ? (
          <button
            type="button"
            className="member-action"
            title={t('提及 {name}', { name })}
            aria-label={t('提及 {name}', { name })}
            onClick={() => onMention({ id: member.id, label })}
          >
            @
          </button>
        )
        : null}
    </div>
  )
}

function MemberSkeleton() {
  return (
    <div className="member-skeleton" aria-hidden="true">
      {Array.from({ length: 5 }, (_, index) => (
        <div key={index} className="member-skeleton-row">
          <span className="member-skeleton-avatar" />
          <span className="member-skeleton-line" />
        </div>
      ))}
    </div>
  )
}

function PanelStatus({
  icon,
  title,
  copy,
  tone = 'neutral',
  action,
}: {
  icon: 'alert' | 'lock' | 'wifi-off'
  title: string
  copy: string
  tone?: 'neutral' | 'warn' | 'bad'
  action?: { label: string, onClick: () => void }
}) {
  return (
    <div className={`members-status ${tone}`} role="status">
      <Icon name={icon} size={16} />
      <div className="members-status-main">
        <strong>{title}</strong>
        <p>{copy}</p>
        {action
          ? (
            <button type="button" className="members-retry" onClick={action.onClick}>
              <Icon name="refresh" size={13} />
              {action.label}
            </button>
          )
          : null}
      </div>
    </div>
  )
}

function failurePhase(phase: MemberPhase): boolean {
  return phase === 'auth' || phase === 'denied' || phase === 'notFound' || phase === 'error' || phase === 'offline'
}

export default function GroupMembersPanel({
  accountId,
  threadId,
  groupName,
  ownUsername,
  online,
  sendDenied,
  isInGroup = null,
  onClose,
  onInserted,
}: GroupMembersPanelProps) {
  const t = useT()
  const friendNames = useStore(state => state.threads.friendNames)
  const [state, setState] = useState<MemberDirectoryState | null>(null)
  const setStateRef = useRef<(next: MemberDirectoryState) => void>(() => undefined)
  const [controller] = useState(() => new MemberDirectoryController({
    accountId,
    roomId: threadId,
    loadPage: request => loadGroupMemberPage(
      request.accountId,
      request.roomId,
      request.query,
      request.cursor,
    ),
    seed: selectGroupMemberSeed(threadId),
    onChange: (next) => {
      if (next.phase === 'denied')
        markMembersReadDenied()
      setStateRef.current(next)
    },
  }))
  setStateRef.current = setState

  const searchRef = useRef<HTMLInputElement | null>(null)
  const bodyRef = useRef<HTMLDivElement | null>(null)
  const scrollTopRef = useRef(0)

  const view = state ?? controller.getState()

  useEffect(() => {
    controller.setOffline(!online)
    controller.open()
    return () => controller.close()
  }, [controller])

  // Opening the directory is the first moment the group profile is needed:
  // the cached copy answers immediately, otherwise one read fills it in.
  useEffect(() => {
    void loadGroupDetail(threadId)
  }, [threadId])

  useEffect(() => {
    controller.setOffline(!online)
  }, [controller, online])

  useEffect(() => {
    searchRef.current?.focus()
  }, [])

  // Paging appends at the bottom, so the browser keeps the current anchor.
  // A replaced search result can shrink the list; restore the closest position
  // instead of jumping to the top.
  useLayoutEffect(() => {
    const body = bodyRef.current
    if (!body || view.phase !== 'ready')
      return
    const max = Math.max(0, body.scrollHeight - body.clientHeight)
    const target = Math.min(scrollTopRef.current, max)
    if (target > 0 && Math.abs(body.scrollTop - target) > 1)
      body.scrollTop = target
  }, [view.items, view.phase])

  function onScroll(event: UIEvent<HTMLDivElement>): void {
    // Ignore the skeleton/results swap so the saved anchor survives it.
    if (view.phase === 'ready')
      scrollTopRef.current = event.currentTarget.scrollTop
  }

  function handleMention(option: MentionOption): void {
    insertComposerMention(option)
    onInserted()
  }

  function handleProfile(contactId: string): void {
    if (contactId)
      openContactEditor(contactId)
  }

  const query = view.query
  const searching = view.phase === 'loading' || view.phase === 'searching'
  const queryActive = Boolean(query.trim())
  const failure = failurePhase(view.phase)
  const searchDisabled = !online
    || view.phase === 'denied'
    || view.phase === 'notFound'
    || view.phase === 'auth'
  const canMention = memberMentionAllowed({ online, sendDenied, isInGroup })
  const items = view.items

  let failureView: { title: string, copy: string, icon: 'alert' | 'lock' | 'wifi-off', tone: 'warn' | 'bad', retry: boolean } | null = null
  if (view.phase === 'offline') {
    failureView = {
      title: t('暂无法读取成员'),
      copy: t('重新连接后再查看群成员。'),
      icon: 'wifi-off',
      tone: 'warn',
      retry: false,
    }
  }
  else if (view.phase === 'denied') {
    failureView = {
      title: t('无法查看该群成员'),
      copy: t('当前账号没有群成员读取权限。'),
      icon: 'lock',
      tone: 'warn',
      retry: false,
    }
  }
  else if (view.phase === 'notFound') {
    failureView = {
      title: t('无法查看该群成员'),
      copy: t('群会话已不可访问。'),
      icon: 'lock',
      tone: 'warn',
      retry: false,
    }
  }
  else if (view.phase === 'auth') {
    failureView = {
      title: queryActive ? t('无法搜索群成员') : t('无法读取群成员'),
      copy: t('登录状态已失效，请重新登录。'),
      icon: 'alert',
      tone: 'bad',
      retry: true,
    }
  }
  else if (view.phase === 'error') {
    failureView = {
      title: queryActive ? t('群成员搜索失败') : t('群成员读取失败'),
      copy: t('请稍后重试。'),
      icon: 'alert',
      tone: 'bad',
      retry: true,
    }
  }

  return (
    <>
      <div className="members-scrim" onClick={onClose} aria-hidden="true" />
      <section
        className="members-panel"
        role="dialog"
        aria-modal="true"
        aria-labelledby="members-dialog-title"
      >
        <header className="members-head">
          <button type="button" className="members-back" title={t('返回会话详情')} aria-label={t('返回会话详情')} onClick={onClose}>
            <Icon name="chevron-left" size={18} />
          </button>
          <div className="members-title">
            <strong id="members-dialog-title" tabIndex={-1}>{t('群成员', undefined, 'members')}</strong>
            <span>{groupName}</span>
          </div>
          <button type="button" className="members-close" title={t('关闭')} aria-label={t('关闭')} onClick={onClose}>
            <Icon name="close" size={14} />
          </button>
        </header>

        <div
          className="members-body scrollbar-thin"
          ref={bodyRef}
          onScroll={onScroll}
        >
          <div className="members-search">
            <Icon name="search" size={14} />
            <input
              ref={searchRef}
              type="search"
              role="searchbox"
              inputMode="search"
              aria-label={t('搜索群成员')}
              placeholder={t('搜索群成员')}
              value={query}
              disabled={searchDisabled}
              onChange={event => controller.setQuery(event.target.value)}
            />
            {query && !searchDisabled
              ? (
                <button
                  type="button"
                  className="members-search-clear"
                  title={t('清空搜索')}
                  aria-label={t('清空搜索')}
                  onClick={() => {
                    controller.clearQuery()
                    searchRef.current?.focus()
                  }}
                >
                  <Icon name="close" size={12} />
                </button>
              )
              : null}
          </div>

          {isInGroup === false && online && !failure && view.phase !== 'loading' && view.phase !== 'searching'
            ? (
              <PanelStatus
                icon="lock"
                tone="warn"
                title={t('已不在该群')}
                copy={t('仍可查看成员资料，但不能插入提及。')}
              />
            )
            : sendDenied && online && !failure && view.phase !== 'loading' && view.phase !== 'searching'
              ? (
                <PanelStatus
                  icon="lock"
                  tone="warn"
                  title={t('仅可查看群成员')}
                  copy={t('当前账号没有发送权限，不能插入提及。')}
                />
              )
              : null}

          {!online
            ? (
              <PanelStatus
                icon="wifi-off"
                tone="warn"
                title={t('暂无法读取成员')}
                copy={t('重新连接后再查看群成员。')}
              />
            )
            : failureView
              ? (
                <PanelStatus
                  icon={failureView.icon}
                  tone={failureView.tone}
                  title={failureView.title}
                  copy={failureView.copy}
                  action={failureView.retry ? { label: t('重试'), onClick: () => controller.retry() } : undefined}
                />
              )
              : searching
                ? (
                  <>
                    <p className="members-loading" role="status">
                      {view.phase === 'searching' ? t('正在搜索群成员…') : t('正在读取群成员…')}
                    </p>
                    <MemberSkeleton />
                  </>
                )
                : items.length === 0
                  ? (
                    <div className="members-empty" role="status">
                      <Icon name={queryActive ? 'search' : 'users'} size={22} />
                      <strong>{queryActive ? t('未找到匹配成员') : t('暂无可显示的群成员')}</strong>
                      {queryActive ? <p>{t('可调整搜索词或清空搜索。')}</p> : null}
                    </div>
                  )
                  : (
                    <>
                      <p className="members-meta">
                        <span>{queryActive ? t('搜索结果') : t('已加载 {n} 位成员', { n: items.length })}</span>
                      </p>
                      <div className="members-list">
                        {items.map((member) => {
                          const self = isSelfMember(member, ownUsername)
                          return (
                            <MemberRow
                              key={member.id}
                              accountId={accountId}
                              member={member}
                              self={self}
                              saved={!self && friendNames.has(memberSavedKey(member))}
                              sendAllowed={canMention}
                              onProfile={handleProfile}
                              onMention={handleMention}
                            />
                          )
                        })}
                      </div>
                      {view.pageError
                        ? (
                          <div className="members-page-more">
                            <PanelStatus
                              icon="alert"
                              tone="bad"
                              title={t('未能加载更多')}
                              copy={t('已显示的成员仍可查看。')}
                              action={{ label: t('重试'), onClick: () => controller.retryPage() }}
                            />
                          </div>
                        )
                        : view.loadingMore
                          ? (
                            <div className="members-page-more" role="status">
                              <p className="members-loading">{t('正在读取更多成员…')}</p>
                              <div
                                className="members-progress"
                                role="progressbar"
                                aria-label={t('成员加载进度')}
                              >
                                <span className="indeterminate" />
                              </div>
                            </div>
                          )
                          : view.nextCursor
                            ? (
                              <div className="members-page-more">
                                <button type="button" className="members-more" onClick={() => controller.loadMore()}>
                                  {t('加载更多')}
                                </button>
                              </div>
                            )
                            : <p className="members-last">{t('已显示所有可用结果')}</p>}
                    </>
                  )}
        </div>
      </section>
    </>
  )
}
