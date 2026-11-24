// Group member domain logic: display identity, self detection, page merging,
// mention tokens and the paged/searchable member controller used by the member
// directory and the mention picker. Keeping it framework-free makes the debounce,
// cursor and stale-response rules testable without rendering.

import type { GroupMember, MentionOption } from './types'

/** Members requested per page. The daemon defaults to 50; never pull 200 at once. */
export const MEMBER_PAGE_SIZE = 50
/** Wait before a typed member query reaches the server. */
export const MEMBER_SEARCH_DEBOUNCE_MS = 300

export type MemberRequest = {
  accountId: string
  roomId: string
  query: string
  cursor: string | null
}

export type MemberPage = {
  items: GroupMember[]
  nextCursor: string | null
}

export type MemberSeed = {
  items: GroupMember[]
  nextCursor: string | null
}

export type MemberFailure = 'auth' | 'denied' | 'notFound' | 'error'

export type MemberPhase = 'loading' | 'searching' | 'ready' | 'offline' | MemberFailure

export type MemberDirectoryState = {
  /** Text currently in the search field. */
  query: string
  /** Trimmed query the loaded items belong to. */
  appliedQuery: string
  phase: MemberPhase
  items: GroupMember[]
  nextCursor: string | null
  /** `cache` while the list is only the local seed, `server` after a page arrived. */
  source: 'cache' | 'server'
  loadingMore: boolean
  pageError: boolean
}

/** Trim outer space but keep inner spaces: the server ANDs the words. */
export function normalizeMemberQuery(query: string): string {
  return query.trim()
}

export function memberRequestKey(accountId: string, roomId: string, query: string): string {
  return `${accountId}\u0000${roomId}\u0000${normalizeMemberQuery(query)}`
}

/** A response is current only when its sequence and account/room/query key match. */
export function memberTokenMatches(
  token: { seq: number, key: string },
  seq: number,
  accountId: string,
  roomId: string,
  query: string,
): boolean {
  return token.seq === seq && token.key === memberRequestKey(accountId, roomId, query)
}

/** Main name shown for a member. */
export function memberName(member: GroupMember): string {
  return member.displayName?.trim()
    || member.mentionName?.trim()
    || member.username?.trim()
    || ''
}

/** Name used in the inserted mention token. */
export function memberMentionLabel(member: GroupMember): string {
  return member.mentionName?.trim()
    || member.displayName?.trim()
    || member.username?.trim()
    || ''
}

/**
 * Secondary identity line: group name, nickname and alias when they are
 * non-empty, distinct from each other and different from the main name. The
 * username and a separate remark column are never shown.
 */
export function memberSecondaryIdentity(member: GroupMember, primary = memberName(member)): string {
  const primaryText = primary.trim()
  const seen = new Set<string>(primaryText ? [primaryText] : [])
  const parts: string[] = []
  for (const value of [member.roomDisplayName, member.nickname, member.alias]) {
    const text = value?.trim() ?? ''
    if (!text || seen.has(text))
      continue
    seen.add(text)
    parts.push(text)
  }
  return parts.join(' · ')
}

/** True when the member row is the signed-in account. */
export function isSelfMember(member: GroupMember, ownUsername: string | null | undefined): boolean {
  const own = ownUsername?.trim()
  if (!own)
    return false
  return member.username === own || member.id === own
}

/** Key used by the contact directory cache (`username || id`). */
export function memberSavedKey(member: GroupMember): string {
  return member.username || member.id || ''
}

export type MemberRowAction = 'profile' | 'mention' | 'static'

export type MemberRowFlags = {
  self: boolean
  /** Online and allowed to send; controls only the standalone @ button. */
  sendAllowed: boolean
  /** The member is in the saved contact directory. */
  saved: boolean
}

/**
 * What the row itself offers. A saved contact opens its profile card; the row
 * never inserts a mention. `mention` means the row stays static and only
 * carries the independent @ button; `static` means it has no action at all.
 */
export function memberRowAction(flags: MemberRowFlags): MemberRowAction {
  if (flags.self)
    return 'static'
  if (flags.saved)
    return 'profile'
  if (flags.sendAllowed)
    return 'mention'
  return 'static'
}

/** The standalone @ button: never for the signed-in member or without send. */
export function memberRowShowsMention(flags: MemberRowFlags): boolean {
  return !flags.self && flags.sendAllowed
}

export type MentionEntry = {
  option: MentionOption
  member: GroupMember | null
}

/**
 * Mention picker rows: @所有人 only without a query and only when permitted,
 * then the merged cache/server members. The signed-in member never appears.
 */
export function buildMentionEntries(
  members: GroupMember[],
  query: string,
  all: MentionOption | null,
  ownUsername: string | null,
): MentionEntry[] {
  const entries: MentionEntry[] = []
  if (!query.trim() && all)
    entries.push({ option: all, member: null })
  for (const member of members) {
    if (!member?.id || isSelfMember(member, ownUsername))
      continue
    entries.push({
      option: { id: member.id, label: memberMentionLabel(member) },
      member,
    })
  }
  return entries
}

/** Appends unseen members by id, keeping the existing order. */
export function mergeMembers(existing: GroupMember[], incoming: GroupMember[]): GroupMember[] {
  const merged = existing.slice()
  const seen = new Set(existing.map(member => member.id))
  for (const member of incoming) {
    if (!member?.id || seen.has(member.id))
      continue
    seen.add(member.id)
    merged.push(member)
  }
  return merged
}

function memberHaystack(member: GroupMember): string {
  return [
    memberName(member),
    member.roomDisplayName,
    member.nickname,
    member.alias,
    member.mentionName,
    member.username,
  ]
    .map(value => value?.trim() ?? '')
    .filter(Boolean)
    .join(' ')
    .toLowerCase()
}

/** Local preview of the server's multi-word AND search. */
export function memberMatchesQuery(member: GroupMember, query: string): boolean {
  const terms = normalizeMemberQuery(query).toLowerCase().split(/\s+/).filter(Boolean)
  if (terms.length === 0)
    return true
  const haystack = memberHaystack(member)
  return terms.every(term => haystack.includes(term))
}

export function filterMembers(members: GroupMember[], query: string): GroupMember[] {
  if (!normalizeMemberQuery(query))
    return members
  return members.filter(member => memberMatchesQuery(member, query))
}

/** Mention text ends with U+2005, which the send path scans for. */
export function mentionToken(label: string): string {
  return `@${label} `
}

export type MentionInsertion = {
  text: string
  caret: number
}

/**
 * Inserts a mention token at the caret. A space is added when the token would
 * otherwise touch the preceding word. This only edits the draft; it never sends.
 */
export function insertMentionToken(
  value: string,
  caret: number,
  option: Pick<MentionOption, 'label'>,
): MentionInsertion {
  const position = Math.max(0, Math.min(caret, value.length))
  const label = option.label.trim()
  const token = mentionToken(label)
  const prefix = position > 0 && !/\s/u.test(value[position - 1] ?? '') ? ' ' : ''
  return {
    text: value.slice(0, position) + prefix + token + value.slice(position),
    caret: position + prefix.length + token.length,
  }
}

/** Enter inserts the active mention; IME composition must finish first. */
export function shouldSelectMentionOnEnter(event: {
  key: string
  shiftKey: boolean
  isComposing: boolean
  composing: boolean
}): boolean {
  return event.key === 'Enter' && !event.shiftKey && !event.isComposing && !event.composing
}

/** Caret left after `@` when the picker closes with Escape. */
export function mentionCaretAfterTrigger(triggerStart: number): number {
  return Math.max(0, triggerStart + 1)
}

/** Maps a member request failure onto the state the panel shows. */
export function classifyMemberError(error: unknown): MemberFailure {
  const status = typeof (error as { status?: unknown } | null)?.status === 'number'
    ? (error as { status: number }).status
    : 0
  const code = typeof (error as { code?: unknown } | null)?.code === 'string'
    ? (error as { code: string }).code
    : ''
  if (status === 401)
    return 'auth'
  if (status === 403)
    return 'denied'
  if (status === 404 || code === 'not_found')
    return 'notFound'
  return 'error'
}

export type MemberLoadPage = (request: MemberRequest) => Promise<MemberPage>

export type MemberDirectoryOptions = {
  accountId: string
  roomId: string
  loadPage: MemberLoadPage
  onChange: (state: MemberDirectoryState) => void
  debounceMs?: number
  /** Local members shown before a server page, e.g. the mention picker cache. */
  seed?: MemberSeed | null
  /** Keep the filtered local matches in front of server search results. */
  mergeSeedOnSearch?: boolean
}

/**
 * One member list for one account/room. Handles the search debounce, cursor
 * binding, page merging and dropping responses whose account, room or query no
 * longer match. Closing it invalidates every request in flight.
 */
export class MemberDirectoryController {
  private readonly accountId: string
  private readonly roomId: string
  private readonly loadPage: MemberLoadPage
  private readonly onChange: (state: MemberDirectoryState) => void
  private readonly debounceMs: number
  private readonly mergeSeedOnSearch: boolean

  private seed: MemberSeed | null
  private state: MemberDirectoryState
  private requestSeq = 0
  private debounceTimer: number | null = null
  private closed = false
  private noQueryPage: { items: GroupMember[], nextCursor: string | null } | null = null

  constructor(options: MemberDirectoryOptions) {
    this.accountId = options.accountId
    this.roomId = options.roomId
    this.loadPage = options.loadPage
    this.onChange = options.onChange
    this.debounceMs = options.debounceMs ?? MEMBER_SEARCH_DEBOUNCE_MS
    this.mergeSeedOnSearch = options.mergeSeedOnSearch === true
    this.seed = options.seed ?? null
    const seeded = this.seed !== null && this.seed.items.length > 0
    this.state = {
      query: '',
      appliedQuery: '',
      phase: 'loading',
      items: seeded ? this.seed!.items.slice() : [],
      nextCursor: seeded ? this.seed!.nextCursor : null,
      source: seeded ? 'cache' : 'server',
      loadingMore: false,
      pageError: false,
    }
  }

  /** Current snapshot for the render pass. */
  getState(): MemberDirectoryState {
    return this.state
  }

  /** Updates the local cache shown before the first server page arrives. */
  setSeed(seed: MemberSeed | null): void {
    this.seed = seed
    const current = this.state
    if (current.appliedQuery || (current.phase !== 'ready' && current.phase !== 'error'))
      return
    if (current.source !== 'cache')
      return
    this.patch({
      items: seed?.items.slice() ?? [],
      nextCursor: seed?.nextCursor ?? null,
      phase: 'ready',
    })
  }

  /** Shows the seed or loads the first no-query page. */
  open(): void {
    this.closed = false
    this.cancelDebounce()
    this.state = { ...this.state, query: '', appliedQuery: '' }
    if (this.state.phase === 'offline') {
      this.emit()
      return
    }
    const seeded = this.seed !== null && this.seed.items.length > 0
    if (seeded) {
      this.patch({
        phase: 'ready',
        items: this.seed!.items.slice(),
        nextCursor: this.seed!.nextCursor,
        source: 'cache',
        pageError: false,
        loadingMore: false,
      })
      return
    }
    void this.loadFirst()
  }

  /** Stops timers and makes every in-flight response stale. */
  close(): void {
    this.closed = true
    this.requestSeq += 1
    this.cancelDebounce()
  }

  setOffline(offline: boolean): void {
    if (offline) {
      this.requestSeq += 1
      this.cancelDebounce()
      this.patch({ phase: 'offline', loadingMore: false, pageError: false })
      return
    }
    if (this.state.phase !== 'offline')
      return
    const seeded = this.seed !== null && this.seed.items.length > 0
    if (this.state.appliedQuery) {
      const query = this.state.appliedQuery
      this.patch({ phase: 'loading' })
      this.applyQuery(query)
      return
    }
    if (seeded) {
      this.patch({
        phase: 'ready',
        items: this.seed!.items.slice(),
        nextCursor: this.seed!.nextCursor,
        source: 'cache',
      })
      return
    }
    void this.loadFirst()
  }

  /** Replaces the query and debounces the server request. */
  setQuery(query: string): void {
    if (query === this.state.query)
      return
    this.state = { ...this.state, query }
    this.emit()
    if (this.state.phase === 'offline')
      return
    this.cancelDebounce()
    const normalized = normalizeMemberQuery(query)
    if (!normalized) {
      // Clearing restores the no-word list at once; no round trip is needed
      // when the local seed or the previous first page is available.
      this.applyQuery('')
      return
    }
    if (normalized === this.state.appliedQuery && this.state.phase === 'ready' && !this.state.pageError)
      return
    // The mention picker shows matching cached members immediately; the server
    // request follows after the debounce and merges into this preview.
    if (this.mergeSeedOnSearch) {
      const localMatches = filterMembers(this.seed?.items ?? [], normalized)
      this.patch({
        items: localMatches,
        phase: 'searching',
        source: localMatches.length > 0 ? 'cache' : 'server',
        pageError: false,
        loadingMore: false,
      })
    }
    this.debounceTimer = window.setTimeout(() => {
      this.debounceTimer = null
      this.applyQuery(normalized)
    }, this.debounceMs)
  }

  /** Clears the search and restores the no-word cursor. */
  clearQuery(): void {
    this.cancelDebounce()
    this.state = { ...this.state, query: '' }
    this.emit()
    this.applyQuery('')
  }

  /** Retries the failed first/search page, bypassing the debounce. */
  retry(): void {
    if (this.state.phase === 'offline')
      return
    this.cancelDebounce()
    this.applyQuery(normalizeMemberQuery(this.state.query))
  }

  /** Appends the next page. The loaded rows stay visible on failure. */
  loadMore(): void {
    const current = this.state
    if (current.phase !== 'ready' || !current.nextCursor || current.loadingMore || current.pageError)
      return
    if (normalizeMemberQuery(current.query) !== current.appliedQuery)
      return
    const seq = ++this.requestSeq
    const key = memberRequestKey(this.accountId, this.roomId, current.appliedQuery)
    this.patch({ loadingMore: true })
    void this.fetchPage(current.appliedQuery, current.nextCursor, { seq, key }, [])
  }

  /** Retries the failed next page from the same cursor. */
  retryPage(): void {
    if (!this.state.pageError || !this.state.nextCursor)
      return
    this.patch({ pageError: false })
    this.loadMore()
  }

  private async loadFirst(): Promise<void> {
    const seq = ++this.requestSeq
    const key = memberRequestKey(this.accountId, this.roomId, '')
    this.patch({
      phase: 'loading',
      appliedQuery: '',
      items: [],
      nextCursor: null,
      source: 'server',
      pageError: false,
      loadingMore: false,
    })
    await this.fetchPage('', null, { seq, key }, [])
  }

  private applyQuery(normalized: string): void {
    if (this.state.phase === 'offline')
      return
    if (normalized === this.state.appliedQuery && this.state.phase !== 'error' && this.state.phase !== 'searching')
      return

    if (!normalized) {
      const restore = this.noQueryPage
        ?? (this.seed !== null && this.seed.items.length > 0 ? this.seed : null)
      this.requestSeq += 1
      if (restore) {
        this.patch({
          appliedQuery: '',
          phase: 'ready',
          items: restore.items.slice(),
          nextCursor: restore.nextCursor,
          source: this.noQueryPage ? 'server' : 'cache',
          pageError: false,
          loadingMore: false,
        })
        return
      }
      void this.loadFirst()
      return
    }

    const localMatches = this.mergeSeedOnSearch
      ? filterMembers(this.seed?.items ?? [], normalized)
      : []
    const seq = ++this.requestSeq
    const key = memberRequestKey(this.accountId, this.roomId, normalized)
    this.patch({
      appliedQuery: normalized,
      phase: 'searching',
      items: localMatches,
      nextCursor: null,
      source: localMatches.length > 0 ? 'cache' : 'server',
      pageError: false,
      loadingMore: false,
    })
    void this.fetchPage(normalized, null, { seq, key }, localMatches)
  }

  private async fetchPage(
    query: string,
    cursor: string | null,
    token: { seq: number, key: string },
    localMatches: GroupMember[],
  ): Promise<void> {
    try {
      const page = await this.loadPage({
        accountId: this.accountId,
        roomId: this.roomId,
        query,
        cursor,
      })
      if (!this.isCurrent(token, query))
        return
      const items = cursor === null
        ? (this.mergeSeedOnSearch ? mergeMembers(localMatches, page.items) : page.items)
        : mergeMembers(this.state.items, page.items)
      this.patch({
        phase: 'ready',
        items,
        nextCursor: page.nextCursor,
        source: 'server',
        pageError: false,
        loadingMore: false,
      })
      if (cursor === null && !query)
        this.noQueryPage = { items: page.items, nextCursor: page.nextCursor }
      else if (!query)
        this.noQueryPage = { items, nextCursor: page.nextCursor }
    }
    catch (error) {
      if (!this.isCurrent(token, query))
        return
      if (cursor === null) {
        this.patch({
          phase: classifyMemberError(error),
          items: localMatches,
          nextCursor: null,
          source: localMatches.length > 0 ? 'cache' : 'server',
          pageError: false,
          loadingMore: false,
        })
        return
      }
      // Never drop already shown rows: keep the cursor so retry continues here.
      this.patch({ loadingMore: false, pageError: true })
    }
  }

  private isCurrent(token: { seq: number, key: string }, query: string): boolean {
    return !this.closed
      && memberTokenMatches(token, this.requestSeq, this.accountId, this.roomId, query)
      && query === this.state.appliedQuery
  }

  private patch(patch: Partial<MemberDirectoryState>): void {
    this.state = { ...this.state, ...patch }
    this.emit()
  }

  private emit(): void {
    this.onChange(this.state)
  }

  private cancelDebounce(): void {
    if (this.debounceTimer !== null) {
      window.clearTimeout(this.debounceTimer)
      this.debounceTimer = null
    }
  }
}
