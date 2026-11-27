// AI support phase two, W4 — the read-only 「添加 / 拉取客服群」 list inside the
// C2 row, following the UI designer's §11.
//
// Interface facts that shape this file, all read-only:
// - `GET /v1/accounts/{a}/groups` (`wechatApi.listGroups`, scope read) is the
//   only source of the list; `GroupSummary` carries no `canMentionAll`, no
//   `isInGroup` and no member count, so a list row can never prove a permission;
// - those two fields come only from `GET /v1/accounts/{a}/groups/{id}`
//   (`wechatApi.getGroup`), which is why identity and permission stay
//   「未读取」 until a per-group profile read is done (the two-stage read);
// - the whole chain reads the local profile snapshot, so every state discloses
//   「读本机 profile 缓存 · 非实时同步」;
// - `listGroups` already drops the `{ id, deleted: true }` tombstones and returns
//   `nextCursor: null` on the last page, so a saved group that is missing from a
//   complete unfiltered page is treated as a list-level tombstone only after its
//   own profile read;
// - red line: nothing here may reach `POST /v1/accounts/{a}/groups`
//   (`createGroup`), a member add/remove route, a group sync, or any send. The
//   picker only records a group into the locally stored C2 rule list.

import { useEffect, useRef, useState } from 'react'
import { wechatApi, WechatApiError, type GroupSummary } from '../api'
import { useT } from '../i18n/useT'
import SupportConfirmDialog from './SupportConfirmDialog'

/** Page sizes the picker offers; the daemon accepts a limit of 1 to 200. */
export const GROUP_LIST_LIMITS: readonly number[] = [20, 50, 100, 200]
/** The daemon's own default page size. */
export const GROUP_LIST_DEFAULT_LIMIT = 50
/** The daemon splits `search` on whitespace and matches at most 256 bytes. */
export const GROUP_SEARCH_MAX_BYTES = 256

/** What the list area is doing. `idle` means this panel never requested. */
type PickerPhase = 'idle' | 'loading' | 'ready' | 'error'

/** Why a saved C2 row can no longer take part in group replies. */
export type GroupUnavailableKind = 'tombstone' | 'left'

/**
 * Effective-value note for a saved row whose group is unusable (§11.4). The
 * picker's own warning block keeps the evidence wording, so the operator can see
 * which proof produced this: a list tombstone or `isInGroup === false`.
 */
export function groupUnavailableLabel(kind: GroupUnavailableKind): string {
  return kind === 'left' ? '已退群 · 不触发' : '群已删除 · 不触发'
}

/**
 * One group's profile read. Absence from the map means 未读取. A ready read
 * keeps `canMentionAll` three-valued: `true`, `false`, or `null` when the stored
 * profile did not record it.
 */
export type GroupReadState = {
  status: 'loading' | 'ready' | 'error'
  canMentionAll?: boolean | null
  isInGroup?: boolean | null
  displayName?: string | null
  ownerId?: string | null
  /** The account's own WeChat id, kept so a row can show its identity. */
  ownUsername?: string | null
  administratorIds?: string[] | null
  error?: string
}

/** Shared with the C2 rows, which is why the drawer owns both maps. */
export type GroupReadMap = Record<string, GroupReadState>
export type GroupUnavailableMap = Record<string, GroupUnavailableKind>

/** A stored C2 row, as far as the picker needs to see it. */
export type SupportGroupSavedRow = {
  id: string
  name: string
}

/** What the picker hands back when a group is ticked into the list. */
export type SupportGroupAddition = {
  id: string
  name: string
}

export type SupportGroupPickerProps = {
  accountId: string
  /** The C2 rows as currently drafted, so ticks and warnings match the list. */
  savedRows: SupportGroupSavedRow[]
  /** Profile reads and the derived unavailable reasons, owned by the drawer. */
  details: GroupReadMap
  unavailable: GroupUnavailableMap
  /** Ask the drawer to read one group's profile (`GET /groups/{id}`). */
  /**
   * `missingFromList` marks a read that is asked because a saved row is absent
   * from a complete, unfiltered page: the drawer may then treat a profile that
   * says nothing against membership as the list-level tombstone.
   */
  onReadProfiles: (groupIds: string[], missingFromList?: boolean) => void
  onAddGroup: (group: SupportGroupAddition) => void
  /** Called with the exact ids once the operator confirmed a removal. */
  onRemoveRows: (groupIds: string[]) => void
}

function errorText(error: unknown): string {
  return error instanceof Error ? error.message : String(error)
}

/** UTF-8 byte length: the unit the daemon writes its `search` limit in. */
export function utf8Length(value: string): number {
  return new TextEncoder().encode(value).length
}

/** Trim a search term to the daemon's byte limit instead of rejecting the input. */
export function clampGroupSearch(value: string): string {
  const trimmed = value.trim()
  if (utf8Length(trimmed) <= GROUP_SEARCH_MAX_BYTES)
    return trimmed
  let kept = trimmed
  while (kept && utf8Length(kept) > GROUP_SEARCH_MAX_BYTES)
    kept = kept.slice(0, -1)
  return kept
}

/**
 * The last five characters of the id without its `@chatroom` suffix. The route
 * returns no member count, so this is how two groups with the same display name
 * are told apart at the list stage.
 */
export function groupIdSuffix(groupId: string): string {
  const core = groupId.replace(/@chatroom$/i, '')
  return core.slice(-5) || groupId.slice(-5)
}

/** The owner's last two id characters, or an empty string when unknown. */
export function groupOwnerSuffix(ownerId: string | null | undefined): string {
  const core = String(ownerId ?? '').replace(/@chatroom$/i, '')
  return core.slice(-2)
}

/**
 * Whether a finished profile read proves the group is unusable. Nothing is
 * decided while the profile is unread, still loading, or failed: `isInGroup`
 * must actually be `false`, so an unread detail is never a "left the group".
 */
export function deriveUnavailable(state: GroupReadState): GroupUnavailableKind | null {
  if (state.status !== 'ready')
    return null
  if (state.isInGroup === false)
    return 'left'
  return null
}

/**
 * Stage two for one group: `GET /v1/accounts/{a}/groups/{id}`. `ownUsername`
 * only labels the identity, never a permission.
 */
export async function readGroupProfile(
  accountId: string,
  groupId: string,
  ownUsername: string | null,
): Promise<GroupReadState> {
  try {
    const detail = await wechatApi.getGroup(accountId, groupId)
    return {
      status: 'ready',
      canMentionAll: detail.canMentionAll ?? null,
      isInGroup: detail.isInGroup ?? null,
      displayName: detail.displayName ?? null,
      ownerId: detail.ownerId ?? null,
      ownUsername: ownUsername || null,
      administratorIds: detail.administratorIds ?? null,
    }
  }
  catch (error) {
    return { status: 'error', error: errorText(error) }
  }
}

/** Identity wording; the unread stage never claims owner or admin. */
export function groupIdentityText(state: GroupReadState | undefined): string {
  if (!state || state.status !== 'ready')
    return '身份未读取'
  const own = String(state.ownUsername ?? '')
  if (!own)
    return '登录账号未知，身份未确认'
  if (state.ownerId && state.ownerId === own)
    return '我是群主'
  if (Array.isArray(state.administratorIds) && state.administratorIds.includes(own))
    return '我是管理员'
  return '普通成员'
}

function twoDigits(value: number): string {
  return String(value).padStart(2, '0')
}

function formatFetchedAt(moment: Date): string {
  return `${moment.getFullYear()}-${twoDigits(moment.getMonth() + 1)}-${twoDigits(moment.getDate())} ${twoDigits(moment.getHours())}:${twoDigits(moment.getMinutes())}`
}

/** A failed page-2 read whose code proves the sealed cursor is unusable. */
function isCursorRejected(error: unknown): boolean {
  return error instanceof WechatApiError && error.code === 'invalid_request'
}

/**
 * Page metadata the daemon may attach. `wechatApi.listGroups` currently returns
 * `{ items, nextCursor }` only, so an incomplete catalog cannot be read today;
 * the shape is checked rather than assumed, and nothing is invented.
 */
function readPageCoverage(page: unknown): string {
  if (!page || typeof page !== 'object')
    return ''
  const value = (page as { coverage?: unknown }).coverage
  return typeof value === 'string' ? value : ''
}

export default function SupportGroupPicker({
  accountId,
  savedRows,
  details,
  unavailable,
  onReadProfiles,
  onAddGroup,
  onRemoveRows,
}: SupportGroupPickerProps) {
  const t = useT()

  const [open, setOpen] = useState(false)
  const [phase, setPhase] = useState<PickerPhase>('idle')
  const [items, setItems] = useState<GroupSummary[]>([])
  const [cursor, setCursor] = useState<string | null>(null)
  const [fetchedAt, setFetchedAt] = useState('')
  const [limit, setLimit] = useState(String(GROUP_LIST_DEFAULT_LIMIT))
  const [search, setSearch] = useState('')
  const [appliedSearch, setAppliedSearch] = useState('')
  const [truncatedSearch, setTruncatedSearch] = useState(false)
  const [loggedIn, setLoggedIn] = useState<boolean | null>(null)
  const [failure, setFailure] = useState('')
  const [failureHidden, setFailureHidden] = useState(false)
  const [cursorExpired, setCursorExpired] = useState(false)
  const [coverage, setCoverage] = useState('')
  const [pendingClear, setPendingClear] = useState<string[] | null>(null)

  // The list is fetched asynchronously, so the live values are mirrored outside
  // the closure that started the request.
  const itemsRef = useRef<GroupSummary[]>([])
  const listToken = useRef(0)
  const mounted = useRef(true)
  // The flag is raised in setup as well, so a StrictMode remount does not leave
  // a mounted panel that refuses to apply its own read results.
  useEffect(() => {
    mounted.current = true
    return () => {
      mounted.current = false
    }
  }, [])
  itemsRef.current = items

  const savedIds = new Set(savedRows.map(row => row.id))
  const namesById = new Map(savedRows.map(row => [row.id, row.name]))

  // ---- stage one: the list ------------------------------------------------

  /** Fetch one page. `append` keeps what is already on screen. */
  function fetchList(mode: 'replace' | 'append', pageCursor: string | null, term: string): void {
    const token = ++listToken.current
    setPhase('loading')
    setFailure('')
    setFailureHidden(false)
    void (async () => {
      // The login state is read so an empty list can say why it is empty; the
      // route itself does not require a logged-in account.
      let state: boolean | null = null
      try {
        const account = await wechatApi.getAccount(accountId)
        state = account.authenticated === true
      }
      catch {
        state = null
      }
      try {
        const page = await wechatApi.listGroups(accountId, {
          limit: Number(limit),
          cursor: pageCursor,
          search: term,
        })
        if (!mounted.current || token !== listToken.current)
          return
        const fresh = page.items ?? []
        setItems(mode === 'append' ? [...itemsRef.current, ...fresh] : fresh)
        setCursor(page.nextCursor ?? null)
        setAppliedSearch(term)
        setLoggedIn(state)
        setFetchedAt(formatFetchedAt(new Date()))
        setCoverage(readPageCoverage(page))
        setCursorExpired(false)
        setPhase('ready')
      }
      catch (error) {
        if (!mounted.current || token !== listToken.current)
          return
        // The previous list, the previous login state and every profile read
        // stay on screen: a failed round only means nothing new arrived.
        setLoggedIn(current => current ?? state)
        if (mode === 'append')
          setCursorExpired(isCursorRejected(error))
        setFailure(errorText(error))
        setPhase('error')
      }
    })()
  }

  /** The entry action: page one with the current page size and search term. */
  function pull(): void {
    const term = clampGroupSearch(search)
    setTruncatedSearch(utf8Length(search.trim()) > GROUP_SEARCH_MAX_BYTES)
    fetchList('replace', null, term)
  }

  function loadNextPage(): void {
    if (!cursor)
      return
    fetchList('append', cursor, appliedSearch)
  }

  function clearSearch(): void {
    setSearch('')
    fetchList('replace', null, '')
  }

  // ---- stage two ----------------------------------------------------------

  const pendingReads = items.filter(group => details[group.id]?.status === 'loading').length
  const unreadRows = items.filter(group => details[group.id]?.status !== 'ready')

  /** Duplicate display names: only the trailing ids can tell the rows apart. */
  const duplicateNames = new Set<string>()
  {
    const seen = new Map<string, number>()
    for (const group of items) {
      const name = group.displayName || group.id
      seen.set(name, (seen.get(name) ?? 0) + 1)
    }
    for (const [name, count] of seen) {
      if (count > 1)
        duplicateNames.add(name)
    }
  }

  // ---- saved rows that are no longer usable -------------------------------

  // Only a complete, unfiltered list can prove a saved row is gone; a page that
  // still has a cursor, or a search, says nothing about the other rows.
  const listIsComplete = phase === 'ready' && cursor === null && appliedSearch === ''
  const missingRows = listIsComplete
    ? savedRows.filter(row => row.id && !items.some(group => group.id === row.id))
    : []
  const unavailableRows = savedRows.filter(row => Boolean(unavailable[row.id]))
  const clearNames = (pendingClear ?? []).map(id => namesById.get(id) || id)

  function removeRows(groupIds: string[]): void {
    if (!groupIds.length)
      return
    onRemoveRows(groupIds)
    setPendingClear(null)
  }

  // ---- markup -------------------------------------------------------------

  function renderListState() {
    if (phase === 'idle') {
      return (
        <div className="support-rules-state" data-picker-state="never">
          <strong>{t('还没拉取过群列表')}</strong>
          <p>{t('点「拉取客服群」只读第一页；这里不会建群、不会加人，也不会发消息。')}</p>
        </div>
      )
    }
    if (phase === 'loading') {
      return (
        <div className="support-rules-loading" data-picker-state="loading">
          <span className="support-rules-skeleton" />
          <span className="support-rules-skeleton" />
          <span className="support-rules-skeleton" />
          <p>{t('正在读取本机群列表…（只读，不建群、不加人）')}</p>
        </div>
      )
    }
    if (items.length)
      return null
    // A failed first round is explained by the error block, not by an empty
    // state that would claim the account has no groups.
    if (phase === 'error')
      return null
    if (loggedIn === null) {
      return (
        <div className="support-rules-state" data-picker-state="unknown">
          <strong>{t('账号状态未知，本机也没有可读的群缓存')}</strong>
          <p>{t('账号信息读取失败，所以登录状态按未知处理。可以重新拉取再确认。')}</p>
        </div>
      )
    }
    if (loggedIn) {
      return (
        <div className="support-rules-state" data-picker-state="logged-in-empty">
          <strong>{t('已登录，但该账号本机没有任何群')}</strong>
          <p>{t('群资料还没有落盘到本机 profile 时，列表就是空的。清单为空时群聊自动回复不会触发。')}</p>
        </div>
      )
    }
    return (
      <div className="support-rules-state" data-picker-state="logged-out-empty">
        <strong>{t('未登录，且本机没有群缓存')}</strong>
        <p>{t('请先在该账号登录微信，再重新拉取群列表。')}</p>
      </div>
    )
  }

  function renderRow(group: GroupSummary) {
    const name = group.displayName || group.id
    const read = details[group.id]
    const reason = unavailable[group.id]
    const added = savedIds.has(group.id)
    const owner = groupOwnerSuffix(group.ownerId ?? read?.ownerId ?? null)
    return (
      <div className="support-rules-group" key={group.id} data-picker-row={group.id}>
        <div className="support-rules-group-head">
          <label className="support-rules-check">
            <input
              type="checkbox"
              aria-label={`${name} ${t('加入客服群清单')}`}
              checked={added}
              disabled={added || Boolean(reason)}
              onChange={() => onAddGroup({ id: group.id, name })}
            />
            <span>{added ? t('已加入客服群清单') : t('加入客服群清单')}</span>
          </label>
          <button
            type="button"
            className="support-rules-quiet"
            data-picker-read={group.id}
            disabled={read?.status === 'loading'}
            onClick={() => onReadProfiles([group.id])}
          >
            {read?.status === 'ready' ? t('重新读取群资料') : t('读取群资料')}
          </button>
        </div>
        <p className="support-rules-muted" data-picker-identity={group.id}>
          {t('显示名')}
          「{name}」
          {read?.status === 'ready' && read.displayName && read.displayName !== name
            ? ` · ${t('群资料显示名')}「${read.displayName}」`
            : ''}
          {`（${t('列表合并备注/群名/群 ID，不分列')}）`}
          {' · '}
          {`${t('ID 尾号')} ${groupIdSuffix(group.id)}`}
          {' · '}
          {owner ? `${t('群主编号')} ${owner}` : t('群主编号未知')}
          {' · '}
          {t(groupIdentityText(read))}
        </p>
        {duplicateNames.has(name) && (
          <>
            <p className="support-rules-warn" data-picker-duplicate={group.id}>
              {t('与另一个群同名')}
            </p>
            <p className="support-rules-error-text">
              {t('接口不返回成员数，请用 ID 尾号或群主编号确认是哪一个；勾错会直接对外发消息。')}
            </p>
          </>
        )}
        {read?.status === 'error' && (
          <p className="support-rules-error-text" role="alert">
            {`${t('群资料读取失败')}：${read.error ?? ''}`}
          </p>
        )}
        {read?.status === 'ready' && (
          <p className="support-rules-muted" data-picker-permission={group.id}>
            {read.canMentionAll === true
              ? t('canMentionAll=true：可以 @所有人')
              : read.canMentionAll === false
                ? t('canMentionAll=false：你在该群不是群主/管理员')
                : t('canMentionAll=null：群资料未记录该权限')}
          </p>
        )}
        {reason && (
          <p className="support-rules-error-text" data-picker-row-unavailable={group.id}>
            {reason === 'left' ? t('已退群 isInGroup=false') : t('群已删除（墓碑）')}
          </p>
        )}
      </div>
    )
  }

  return (
    <div className="support-rules-group-picker" data-group-picker="true">
      <button
        type="button"
        className="support-rules-quiet"
        data-picker-entry={open ? 'close' : 'open'}
        onClick={() => setOpen(current => !current)}
      >
        {open ? t('收起客服群清单') : t('添加 / 拉取客服群')}
      </button>

      {open && (
        <div data-picker-panel="true">
          <div className="support-rules-compound">
            <input
              className="support-rules-input"
              type="search"
              aria-label={t('搜索群')}
              placeholder={t('显示名 / 群 ID（多词 AND）')}
              value={search}
              onChange={event => setSearch(event.target.value)}
              onKeyDown={event => {
                if (event.key === 'Enter') {
                  event.preventDefault()
                  pull()
                }
              }}
            />
            <select
              className="support-rules-select"
              aria-label={t('每页条数')}
              value={limit}
              onChange={event => setLimit(event.target.value)}
            >
              {GROUP_LIST_LIMITS.map(value => (
                <option key={value} value={String(value)}>{value}</option>
              ))}
            </select>
            <button
              type="button"
              className="support-rules-quiet"
              data-picker-action="pull"
              disabled={phase === 'loading'}
              onClick={pull}
            >
              {phase === 'idle' ? t('拉取客服群') : t('重新拉取')}
            </button>
            {appliedSearch && (
              <button
                type="button"
                className="support-rules-quiet"
                data-picker-action="clear-search"
                disabled={phase === 'loading'}
                onClick={clearSearch}
              >
                {t('清空搜索')}
              </button>
            )}
          </div>

          <p className="support-rules-note" data-picker-source="true">
            {loggedIn === null ? t('登录状态未知') : loggedIn ? t('已登录') : t('未登录')}
            {' · '}
            {t('读本机 profile 缓存 · 非实时同步')}
            {fetchedAt ? ` · ${t('列表拉取于')} ${fetchedAt}` : ''}
          </p>
          {loggedIn === false && (
            <p className="support-rules-note">{t('不是实时同步，请先登录微信再重新拉取。')}</p>
          )}
          {appliedSearch && (
            <p className="support-rules-note" data-picker-search="true">
              {`${t('当前搜索词')}「${appliedSearch}」`}
              {' · '}
              {t('多词按空白分词，命中显示名与群 ID')}
            </p>
          )}
          {truncatedSearch && (
            <p className="support-rules-note">{t('搜索词超过 256 字节，已按字节截断。')}</p>
          )}
          {coverage === 'partial' && (
            <p className="support-rules-warn" data-picker-coverage="partial" role="status">
              {t('列表可能不完整，已勾选的客服群不受影响。')}
            </p>
          )}

          {unavailableRows.length > 0 && (
            <div className="support-rules-warn" data-picker-unavailable="true">
              <p>
                {`${unavailableRows.length} ${t('个已保存的客服群当前不可用')}`}
              </p>
              {unavailableRows.map(row => (
                <p key={row.id} data-picker-unavailable-row={row.id}>
                  {row.name || row.id}
                  {' · '}
                  {unavailable[row.id] === 'left' ? t('已退群 isInGroup=false') : t('群已删除（墓碑）')}
                  {' · '}
                  {`${t('ID 尾号')} ${groupIdSuffix(row.id)}`}
                  {' '}
                  <button
                    type="button"
                    className="support-rules-quiet"
                    data-picker-remove={row.id}
                    onClick={() => removeRows([row.id])}
                  >
                    {t('移除该行')}
                  </button>
                </p>
              ))}
              <p>{t('默认保留这些行：自动删行会连带清掉该群的提示词覆盖与 @所有人 确认。')}</p>
              {unavailableRows.length > 1 && (
                <button
                  type="button"
                  className="support-rules-quiet"
                  data-picker-action="clear-all"
                  onClick={() => setPendingClear(unavailableRows.map(row => row.id))}
                >
                  {`${t('一键清除全部')} ${unavailableRows.length} ${t('行')}`}
                </button>
              )}
            </div>
          )}

          {phase === 'error' && !failureHidden && (
            <div className="support-rules-state support-rules-state-error" role="alert" data-picker-state="error">
              <strong>{t('群列表读取失败')}</strong>
              <p className="support-rules-muted">{failure}</p>
              <p>{t('无法区分限速与故障，这里不会自动重试。已读取的群资料仍然可用，本轮只是无法新增群。')}</p>
              {cursorExpired && <p>{t('分页游标已过期，请整轮重新拉取。')}</p>}
              <div className="support-rules-compound">
                <button
                  type="button"
                  className="support-rules-quiet"
                  data-picker-action="retry"
                  onClick={pull}
                >
                  {t('重新拉取')}
                </button>
                {items.length > 0 && (
                  <button
                    type="button"
                    className="support-rules-quiet"
                    data-picker-action="dismiss-failure"
                    onClick={() => setFailureHidden(true)}
                  >
                    {t('保留上次列表，收起失败提示')}
                  </button>
                )}
              </div>
            </div>
          )}

          {missingRows.length > 0 && (
            <div data-picker-missing="true">
              <p className="support-rules-warn">
                {`${missingRows.length} ${t('个已保存的客服群不在当前列表里，读取群资料后才能确认是否已删除或已退群。')}`}
              </p>
              <button
                type="button"
                className="support-rules-quiet"
                data-picker-action="confirm-missing"
                disabled={pendingReads > 0}
            onClick={() => onReadProfiles(missingRows.map(row => row.id), true)}
              >
                {t('确认这些群的状态')}
              </button>
            </div>
          )}

          {items.map(renderRow)}
          {renderListState()}

          {items.length > 0 && (
            <div className="support-rules-note" data-picker-foot="true">
              <p>
                {`${items.length} ${t('个在册群')} · ${unreadRows.length} ${t('个群资料未读取')}`}
              </p>
              <p>{t('接口已过滤 deleted=true 的墓碑项，它们不会出现在上面的清单里。')}</p>
              <div className="support-rules-compound">
                <button
                  type="button"
                  className="support-rules-quiet"
                  data-picker-action="read-page"
                  disabled={phase === 'loading' || pendingReads > 0 || unreadRows.length === 0}
                  onClick={() => onReadProfiles(unreadRows.map(group => group.id))}
                >
                  {`${t('读取本页群资料')}（${unreadRows.length}）`}
                </button>
                {cursor !== null && (
                  <button
                    type="button"
                    className="support-rules-quiet"
                    data-picker-action="next-page"
                    disabled={phase === 'loading' || cursorExpired}
                    onClick={loadNextPage}
                  >
                    {t('继续加载下一页（游标）')}
                  </button>
                )}
              </div>
              {cursorExpired && (
                <p data-picker-cursor="expired">{t('游标已过期，「继续加载」不可用，请整轮重新拉取。')}</p>
              )}
            </div>
          )}
        </div>
      )}

      <SupportConfirmDialog
        open={pendingClear !== null}
        title={t('清除这些不可用的客服群？')}
        description={`${t('将删除这些行：')}${clearNames.join('、')}${t('。这会一并删除该群的提示词覆盖与')} mention-all:{groupId} ${t('确认，且无法恢复。')}`}
        confirmLabel={t('清除')}
        danger
        onCancel={() => setPendingClear(null)}
        onConfirm={() => removeRows(pendingClear ?? [])}
      />
    </div>
  )
}
