// W4 commit 3: the read-only 「添加 / 拉取客服群」 list (UI designer §11).
//
// Every case here drives the real `wechatApi` seam, so a request that is not a
// read would be visible in the recorded calls. The red line (§11.0) is asserted
// twice: once at the HTTP transport, and once over the source text of the two
// files that own this area.

import { act, useState } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import fs from 'node:fs'
import { fileURLToPath } from 'node:url'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { wechatApi, WechatApiError, type GroupSummary } from '../api'
import type { ListResponse } from '../types'
import { setFetchTransport } from '../platform/transport'
import SupportGroupPicker, {
  GROUP_LIST_DEFAULT_LIMIT,
  GROUP_LIST_LIMITS,
  GROUP_SEARCH_MAX_BYTES,
  clampGroupSearch,
  deriveUnavailable,
  groupUnavailableLabel,
  groupIdSuffix,
  groupOwnerSuffix,
  readGroupProfile,
  utf8Length,
} from './SupportGroupPicker'
import type {
  GroupReadMap,
  GroupUnavailableKind,
  GroupUnavailableMap,
  SupportGroupAddition,
  SupportGroupSavedRow,
} from './SupportGroupPicker'

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

const ACCOUNT = 'group-picker-test'
const OWN = 'wxid_self01'

function account(authenticated: boolean | 'throw') {
  if (authenticated === 'throw') {
    vi.spyOn(wechatApi, 'getAccount').mockRejectedValue(new Error('account unreadable'))
    return
  }
  vi.spyOn(wechatApi, 'getAccount').mockResolvedValue({
    id: ACCOUNT,
    alias: null,
    authenticated,
    connection: authenticated ? 'connected' : 'disconnected',
    ownUsername: authenticated ? OWN : null,
  })
}

/** A listed group, as `GroupSummary` really looks: no permission fields. */
function group(id: string, displayName: string | null, ownerId: string | null = null): GroupSummary {
  return { id, roomId: id, displayName, ownerId, announcement: null, version: 'v1' }
}

const GROUP_A = '15832098765@chatroom'
const GROUP_B = '77123450011@chatroom'

type PageFixture = {
  items: GroupSummary[]
  nextCursor?: string | null
  coverage?: string
}

function pull(...pages: PageFixture[]) {
  const spy = vi.spyOn(wechatApi, 'listGroups')
  let call = 0
  spy.mockImplementation(async (): Promise<ListResponse<GroupSummary>> => {
    const page = pages[Math.min(call, pages.length - 1)]
    call += 1
    // The daemon may attach page metadata; the picker only reads `coverage`.
    const result: Record<string, unknown> = { items: page.items, nextCursor: page.nextCursor ?? null }
    if (page.coverage)
      result.coverage = page.coverage
    return result as unknown as ListResponse<GroupSummary>
  })
  return spy
}

function details(canMentionAll: boolean | null, isInGroup: boolean | null = true) {
  return vi.spyOn(wechatApi, 'getGroup').mockResolvedValue({
    id: GROUP_A,
    roomId: GROUP_A,
    displayName: '售后服务群',
    ownerId: 'wxid_owner88',
    administratorIds: [OWN],
    canMentionAll,
    isInGroup,
  })
}

let root: Root | null = null
let container: HTMLDivElement
let added: SupportGroupAddition[]
let removed: string[][]
let readRequests: Array<{ ids: string[], missingFromList: boolean }>

function element(selector: string): HTMLElement | null {
  return document.querySelector<HTMLElement>(selector)
}

function action(name: string): HTMLButtonElement | undefined {
  return element(`[data-picker-action="${name}"]`) as HTMLButtonElement | undefined
}

function row(groupId: string): HTMLElement {
  const node = document.querySelector<HTMLElement>(`[data-picker-row="${groupId}"]`)
  if (!node)
    throw new Error(`Missing picker row ${groupId}`)
  return node
}

function searchBox(): HTMLInputElement {
  const input = Array.from(document.querySelectorAll<HTMLInputElement>('input[type="search"]'))
    .find(node => node.getAttribute('aria-label') === '搜索群')
  if (!input)
    throw new Error('Missing the group search input')
  return input
}

function limitSelect(): HTMLSelectElement {
  const select = Array.from(document.querySelectorAll<HTMLSelectElement>('select'))
    .find(node => node.getAttribute('aria-label') === '每页条数')
  if (!select)
    throw new Error('Missing the page size select')
  return select
}

function setInput(input: HTMLInputElement, value: string): void {
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')?.set
  setter?.call(input, value)
  input.dispatchEvent(new Event('input', { bubbles: true }))
}

function setSelect(select: HTMLSelectElement, value: string): void {
  const setter = Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, 'value')?.set
  setter?.call(select, value)
  select.dispatchEvent(new Event('change', { bubbles: true }))
}

/** Let every queued promise of a mocked call land, with React committing. */
async function flush(rounds = 8): Promise<void> {
  for (let round = 0; round < rounds; round++) {
    // eslint-disable-next-line no-await-in-loop
    await act(async () => {
      await Promise.resolve()
    })
  }
}

type HarnessProps = {
  savedRows?: SupportGroupSavedRow[]
  details?: GroupReadMap
  unavailable?: GroupUnavailableMap
}

/**
 * The picker is stateless about profiles: the drawer owns both maps. The harness
 * mirrors that ownership and performs the stage-two read the drawer performs.
 */
function Harness(props: HarnessProps) {
  const [detailMap, setDetailMap] = useState<GroupReadMap>(props.details ?? {})
  const [unavailableMap, setUnavailableMap] = useState<GroupUnavailableMap>(props.unavailable ?? {})
  return (
    <SupportGroupPicker
      accountId={ACCOUNT}
      savedRows={props.savedRows ?? []}
      details={detailMap}
      unavailable={unavailableMap}
      onReadProfiles={(ids, missingFromList) => {
        readRequests.push({ ids, missingFromList: missingFromList === true })
        void (async () => {
          for (const id of ids) {
            const state = await readGroupProfile(ACCOUNT, id, OWN)
            setDetailMap(previous => ({ ...previous, [id]: state }))
            const reason: GroupUnavailableKind | null = state.status === 'ready'
              ? (deriveUnavailable(state) ?? (missingFromList ? 'tombstone' : null))
              : null
            if (reason)
              setUnavailableMap(previous => ({ ...previous, [id]: reason }))
          }
        })()
      }}
      onAddGroup={group => added.push(group)}
      onRemoveRows={ids => removed.push(ids)}
    />
  )
}

async function mount(props: HarnessProps = {}): Promise<void> {
  root = createRoot(container)
  await act(async () => {
    root?.render(<Harness {...props} />)
  })
}

async function openPanel(): Promise<void> {
  await act(async () => {
    element('[data-picker-entry="open"]')?.click()
  })
}

async function pullOnce(): Promise<void> {
  await act(async () => {
    action('pull')?.click()
  })
  await flush()
}

beforeEach(() => {
  window.localStorage.clear()
  added = []
  removed = []
  readRequests = []
  container = document.createElement('div')
  document.body.appendChild(container)
})

afterEach(() => {
  if (root)
    act(() => root?.unmount())
  root = null
  container.remove()
  setFetchTransport(null)
  vi.restoreAllMocks()
})

describe('SupportGroupPicker', () => {
  // ---- §11.1 the list is only fetched from the entry action ----------------

  it('requests nothing until the entry button opens the list', async () => {
    const list = pull({ items: [] })
    account(true)
    await mount()
    expect(element('[data-group-picker="true"]')).toBeTruthy()
    expect(element('[data-picker-panel="true"]')).toBeNull()
    expect(element('[data-picker-entry="open"]')?.textContent).toContain('添加 / 拉取客服群')
    await flush()
    expect(list).not.toHaveBeenCalled()
  })

  it('still does not pull when the panel is merely opened', async () => {
    const list = pull({ items: [] })
    account(true)
    await mount()
    await openPanel()
    expect(element('[data-picker-panel="true"]')).toBeTruthy()
    expect(element('[data-picker-state="never"]')?.textContent).toContain('还没拉取过群列表')
    await flush()
    expect(list).not.toHaveBeenCalled()
  })

  it('pulls the first page with the daemon default limit', async () => {
    const list = pull({ items: [group(GROUP_A, '产品咨询群', 'wxid_owner88')] })
    account(true)
    await mount()
    await openPanel()
    expect(limitSelect().value).toBe(String(GROUP_LIST_DEFAULT_LIMIT))
    await pullOnce()
    expect(list).toHaveBeenCalledTimes(1)
    expect(list).toHaveBeenCalledWith(ACCOUNT, { limit: 50, cursor: null, search: '' })
    expect(element('[data-picker-action="pull"]')?.textContent).toContain('重新拉取')
  })

  it('offers only the four page sizes the daemon accepts', async () => {
    pull({ items: [] })
    account(true)
    await mount()
    await openPanel()
    expect(limitSelect().querySelectorAll('option')).toHaveLength(4)
    expect(Array.from(limitSelect().querySelectorAll('option')).map(option => option.value))
      .toEqual(GROUP_LIST_LIMITS.map(String))
    expect(GROUP_LIST_LIMITS.every(value => value >= 1 && value <= 200)).toBe(true)
  })

  it('sends the chosen page size with the next pull', async () => {
    const list = pull({ items: [] })
    account(true)
    await mount()
    await openPanel()
    setSelect(limitSelect(), '200')
    await act(async () => {
      action('pull')?.click()
    })
    await flush()
    expect(list).toHaveBeenCalledWith(ACCOUNT, { limit: 200, cursor: null, search: '' })
  })

  it('searches with the trimmed multi-word term and shows the applied one', async () => {
    const list = pull({ items: [group(GROUP_A, '售后服务群', 'wxid_owner88')] })
    account(true)
    await mount()
    await openPanel()
    setInput(searchBox(), '  售后 主群  ')
    await act(async () => {
      action('pull')?.click()
    })
    await flush()
    expect(list).toHaveBeenCalledWith(ACCOUNT, { limit: 50, cursor: null, search: '售后 主群' })
    expect(element('[data-picker-search="true"]')?.textContent).toContain('售后 主群')
    expect(element('[data-picker-search="true"]')?.textContent).toContain('多词按空白分词')
  })

  it('clearing the search re-reads the whole list without a term', async () => {
    const list = pull({ items: [] })
    account(true)
    await mount()
    await openPanel()
    setInput(searchBox(), '售后')
    await act(async () => {
      action('pull')?.click()
    })
    await flush()
    await act(async () => {
      action('clear-search')?.click()
    })
    await flush()
    expect(list).toHaveBeenLastCalledWith(ACCOUNT, { limit: 50, cursor: null, search: '' })
    expect(searchBox().value).toBe('')
  })

  it('clamps a search term to the 256 byte limit instead of rejecting it', async () => {
    const list = pull({ items: [] })
    account(true)
    // Three bytes per Han character, so this crosses the byte limit.
    const long = '售'.repeat(100)
    expect(utf8Length(long)).toBe(300)
    await mount()
    await openPanel()
    setInput(searchBox(), long)
    await act(async () => {
      action('pull')?.click()
    })
    await flush()
    const sent = String(list.mock.calls[0][1]?.search ?? '')
    expect(utf8Length(sent)).toBeLessThanOrEqual(GROUP_SEARCH_MAX_BYTES)
    expect(sent.length).toBeLessThan(long.length)
    expect(clampGroupSearch(long)).toBe(sent)
    expect(document.body.textContent).toContain('搜索词超过 256 字节，已按字节截断。')
  })

  it('appends a page only while the list has a cursor', async () => {
    const list = pull(
      { items: [group(GROUP_A, '产品咨询群')], nextCursor: 'CURSOR-1' },
      { items: [group(GROUP_B, '售后群')], nextCursor: null },
    )
    account(true)
    await mount()
    await openPanel()
    await pullOnce()
    expect(document.querySelectorAll('[data-picker-row]')).toHaveLength(1)
    await act(async () => {
      action('next-page')?.click()
    })
    await flush()
    expect(list).toHaveBeenLastCalledWith(ACCOUNT, { limit: 50, cursor: 'CURSOR-1', search: '' })
    expect(document.querySelectorAll('[data-picker-row]')).toHaveLength(2)
    // The last page returns no cursor, so the control is gone rather than idle.
    expect(action('next-page')).toBeNull()
  })

  it('shows the source disclosure with the pull time', async () => {
    pull({ items: [group(GROUP_A, '产品咨询群')] })
    account(true)
    await mount()
    await openPanel()
    await pullOnce()
    const source = element('[data-picker-source="true"]')?.textContent ?? ''
    expect(source).toContain('已登录')
    expect(source).toContain('读本机 profile 缓存 · 非实时同步')
    expect(source).toContain('列表拉取于')
  })

  // ---- §11.2 loading, failure and the three empty branches ------------------

  it('shows skeleton rows and blocks the pull button while loading', async () => {
    let release: ((page: { items: GroupSummary[], nextCursor: string | null }) => void) | null = null
    vi.spyOn(wechatApi, 'getAccount').mockResolvedValue({
      id: ACCOUNT,
      alias: null,
      authenticated: true,
      connection: 'connected',
      ownUsername: OWN,
    })
    vi.spyOn(wechatApi, 'listGroups').mockImplementation(
      () => new Promise(resolve => {
        release = resolve
      }),
    )
    await mount()
    await openPanel()
    await act(async () => {
      action('pull')?.click()
    })
    expect(element('[data-picker-state="loading"]')).toBeTruthy()
    expect(document.querySelectorAll('[data-picker-state="loading"] .support-rules-skeleton')).toHaveLength(3)
    expect(element('[data-picker-state="loading"]')?.textContent).toContain('正在读取本机群列表…（只读，不建群、不加人）')
    expect(action('pull')?.disabled).toBe(true)
    await act(async () => {
      release?.({ items: [group(GROUP_A, '产品咨询群')], nextCursor: null })
    })
    await flush()
    expect(element('[data-picker-row]')).toBeTruthy()
  })

  it('explains an empty list for a signed-in account', async () => {
    pull({ items: [] })
    account(true)
    await mount()
    await openPanel()
    await pullOnce()
    const state = element('[data-picker-state="logged-in-empty"]')
    expect(state?.textContent).toContain('已登录，但该账号本机没有任何群')
    expect(state?.textContent).toContain('群资料还没有落盘到本机 profile 时，列表就是空的')
    expect(action('pull')?.textContent).toContain('重新拉取')
  })

  it('explains an empty list for a signed-out account', async () => {
    pull({ items: [] })
    account(false)
    await mount()
    await openPanel()
    await pullOnce()
    expect(element('[data-picker-state="logged-out-empty"]')?.textContent)
      .toContain('未登录，且本机没有群缓存')
    expect(element('[data-picker-source="true"]')?.textContent).toContain('未登录')
    expect(document.body.textContent).toContain('不是实时同步，请先登录微信再重新拉取。')
  })

  it('treats an unreadable account as an unknown sign-in state', async () => {
    pull({ items: [] })
    account('throw')
    await mount()
    await openPanel()
    await pullOnce()
    expect(element('[data-picker-state="unknown"]')?.textContent)
      .toContain('账号状态未知，本机也没有可读的群缓存')
    expect(element('[data-picker-source="true"]')?.textContent).toContain('登录状态未知')
  })

  it('keeps the last list and its profiles when a pull fails, without retrying', async () => {
    const list = vi.spyOn(wechatApi, 'listGroups')
      .mockResolvedValueOnce({ items: [group(GROUP_A, '产品咨询群', 'wxid_owner88')], nextCursor: null })
      .mockRejectedValueOnce(new WechatApiError('服务暂时不可用，请稍后重试。', 503, 'operation_failed'))
    account(true)
    details(true)
    await mount()
    await openPanel()
    await pullOnce()
    // A profile read before the failure must survive it.
    await act(async () => {
      element(`[data-picker-read="${GROUP_A}"]`)?.click()
    })
    await flush()
    expect(row(GROUP_A).textContent).toContain('我是管理员')
    const before = list.mock.calls.length
    setInput(searchBox(), '售后')
    await act(async () => {
      action('pull')?.click()
    })
    await flush()
    expect(element('[data-picker-state="error"]')?.textContent).toContain('群列表读取失败')
    expect(element('[data-picker-state="error"]')?.textContent).toContain('服务暂时不可用，请稍后重试。')
    expect(element('[data-picker-state="error"]')?.textContent)
      .toContain('无法区分限速与故障，这里不会自动重试')
    // The failed round keeps the previous list and its read profile.
    expect(document.querySelectorAll('[data-picker-row]')).toHaveLength(1)
    expect(row(GROUP_A).textContent).toContain('我是管理员')
    // Nothing retries by itself.
    await flush()
    expect(list.mock.calls.length).toBe(before + 1)
  })

  it('keeps the list when the failure note is dismissed and re-pulls on demand', async () => {
    const list = vi.spyOn(wechatApi, 'listGroups')
      .mockResolvedValueOnce({ items: [group(GROUP_A, '产品咨询群')], nextCursor: null })
      .mockRejectedValueOnce(new Error('connection reset'))
    account(true)
    await mount()
    await openPanel()
    await pullOnce()
    await act(async () => {
      action('pull')?.click()
    })
    await flush()
    await act(async () => {
      action('dismiss-failure')?.click()
    })
    expect(element('[data-picker-state="error"]')).toBeNull()
    expect(document.querySelectorAll('[data-picker-row]')).toHaveLength(1)
    // The retry button lived inside the dismissed note, so the panel's own pull
    // button is the only way back to a request: nothing retries on its own.
    expect(list.mock.calls.length).toBe(2)
    await act(async () => {
      action('pull')?.click()
    })
    await flush()
    expect(list.mock.calls.length).toBe(3)
  })

  it('refuses to continue an expired cursor and recovers after a full pull', async () => {
    const list = vi.spyOn(wechatApi, 'listGroups')
      .mockResolvedValueOnce({ items: [group(GROUP_A, '产品咨询群')], nextCursor: 'CURSOR-1' })
      .mockRejectedValueOnce(new WechatApiError('请求内容有误，请检查后重试。', 400, 'invalid_request'))
      .mockResolvedValueOnce({ items: [group(GROUP_B, '售后群')], nextCursor: null })
    account(true)
    await mount()
    await openPanel()
    await pullOnce()
    await act(async () => {
      action('next-page')?.click()
    })
    await flush()
    expect(element('[data-picker-state="error"]')?.textContent).toContain('分页游标已过期，请整轮重新拉取。')
    await act(async () => {
      action('retry')?.click()
    })
    await flush()
    expect(list).toHaveBeenLastCalledWith(ACCOUNT, { limit: 50, cursor: null, search: '' })
    expect(element('[data-picker-cursor="expired"]')).toBeNull()
    expect(document.querySelectorAll('[data-picker-row]')).toHaveLength(1)
    expect(row(GROUP_B)).toBeTruthy()
  })

  it('warns when the page reports incomplete coverage', async () => {
    pull({ items: [group(GROUP_A, '产品咨询群')], coverage: 'partial' })
    account(true)
    await mount()
    await openPanel()
    await pullOnce()
    expect(element('[data-picker-coverage="partial"]')?.textContent)
      .toContain('列表可能不完整，已勾选的客服群不受影响。')
  })

  // ---- §11.3 two-stage reading and distinguishing same-name groups ---------

  it('shows only list-stage fields before a profile is read', async () => {
    pull({ items: [group(GROUP_A, '售后服务群', 'wxid_owner88')] })
    account(true)
    await mount()
    await openPanel()
    await pullOnce()
    const identity = element(`[data-picker-identity="${GROUP_A}"]`)?.textContent ?? ''
    expect(identity).toContain('显示名「售后服务群」')
    expect(identity).toContain(`ID 尾号 ${groupIdSuffix(GROUP_A)}`)
    expect(groupIdSuffix(GROUP_A)).toBe('98765')
    expect(identity).toContain('群主编号 88')
    expect(identity).toContain('身份未读取')
    // The unread stage never claims an identity, and no member count is invented.
    expect(identity).not.toContain('我是群主')
    expect(identity).not.toContain('我是管理员')
    expect(identity).not.toContain('普通成员')
    expect(row(GROUP_A).textContent).not.toMatch(/成员数|\d+ 人/)
    expect(element(`[data-picker-permission="${GROUP_A}"]`)).toBeNull()
  })

  it('distinguishes two groups with the same display name by their id tails', async () => {
    pull({
      items: [
        group('111115832@chatroom', '售后服务群', 'wxid_owner01'),
        group('2222215907@chatroom', '售后服务群', 'wxid_owner02'),
      ],
    })
    account(true)
    await mount()
    await openPanel()
    await pullOnce()
    const tails = Array.from(document.querySelectorAll('[data-picker-identity]'))
      .map(node => node.textContent ?? '')
    expect(tails).toHaveLength(2)
    expect(tails.every(text => text.includes('ID 尾号'))).toBe(true)
    const suffixes = tails.map(text => /ID 尾号 (\S+)/.exec(text)?.[1])
    expect(new Set(suffixes).size).toBe(2)
    expect(tails.every(text => text.includes('群主编号'))).toBe(true)
    expect(document.querySelectorAll('[data-picker-duplicate]')).toHaveLength(2)
    expect(document.body.textContent).toContain('与另一个群同名')
    expect(document.body.textContent)
      .toContain('接口不返回成员数，请用 ID 尾号或群主编号确认是哪一个；勾错会直接对外发消息。')
  })

  it('reads one group profile per row and upgrades the identity', async () => {
    pull({ items: [group(GROUP_A, '售后服务群', 'wxid_owner88'), group(GROUP_B, '产品咨询群')] })
    account(true)
    const getGroup = details(true)
    await mount()
    await openPanel()
    await pullOnce()
    await act(async () => {
      element(`[data-picker-read="${GROUP_A}"]`)?.click()
    })
    await flush()
    expect(getGroup).toHaveBeenCalledTimes(1)
    expect(getGroup).toHaveBeenCalledWith(ACCOUNT, GROUP_A)
    expect(element(`[data-picker-identity="${GROUP_A}"]`)?.textContent).toContain('我是管理员')
    expect(element(`[data-picker-permission="${GROUP_A}"]`)?.textContent).toContain('canMentionAll=true')
    expect(element(`[data-picker-read="${GROUP_A}"]`)?.textContent).toContain('重新读取群资料')
    // The other row is still unread.
    expect(element(`[data-picker-identity="${GROUP_B}"]`)?.textContent).toContain('身份未读取')
  })

  it('reads every unread row of the page with one call each', async () => {
    pull({ items: [group(GROUP_A, '售后服务群'), group(GROUP_B, '产品咨询群')] })
    account(true)
    const getGroup = details(true)
    await mount()
    await openPanel()
    await pullOnce()
    expect(element('[data-picker-foot="true"]')?.textContent).toContain('2 个在册群 · 2 个群资料未读取')
    expect(element('[data-picker-action="read-page"]')?.textContent).toContain('读取本页群资料（2）')
    await act(async () => {
      action('read-page')?.click()
    })
    await flush()
    expect(readRequests).toEqual([{ ids: [GROUP_A, GROUP_B], missingFromList: false }])
    // One profile request per group, in list order, and nothing else.
    expect(getGroup).toHaveBeenCalledTimes(2)
    expect(getGroup.mock.calls.map(call => call[1])).toEqual([GROUP_A, GROUP_B])
  })

  it('keeps a failed profile read as unread instead of guessing', async () => {
    pull({ items: [group(GROUP_A, '售后服务群')] })
    account(true)
    vi.spyOn(wechatApi, 'getGroup').mockRejectedValue(
      new WechatApiError('群资料暂时不可用。', 503, 'group_contact_unavailable'),
    )
    await mount()
    await openPanel()
    await pullOnce()
    await act(async () => {
      element(`[data-picker-read="${GROUP_A}"]`)?.click()
    })
    await flush()
    expect(row(GROUP_A).textContent).toContain('群资料读取失败')
    expect(element(`[data-picker-identity="${GROUP_A}"]`)?.textContent).toContain('身份未读取')
    expect(element(`[data-picker-row-unavailable="${GROUP_A}"]`)).toBeNull()
  })

  // ---- §11.4 tombstones and saved rows that are no longer usable -----------

  it('keeps an unavailable saved row and offers a single removal', async () => {
    pull({ items: [group(GROUP_B, '产品咨询群')] })
    account(true)
    await mount({
      savedRows: [{ id: GROUP_A, name: '售后服务群' }],
      unavailable: { [GROUP_A]: 'tombstone' },
    })
    await openPanel()
    await pullOnce()
    const block = element('[data-picker-unavailable="true"]')
    expect(block?.textContent).toContain('1 个已保存的客服群当前不可用')
    expect(element('[data-picker-unavailable-row="15832098765@chatroom"]')?.textContent)
      .toContain('群已删除（墓碑）')
    expect(element('[data-picker-unavailable-row="15832098765@chatroom"]')?.textContent)
      .toContain('ID 尾号 98765')
    expect(block?.textContent).toContain('默认保留这些行：自动删行会连带清掉该群的提示词覆盖与 @所有人 确认。')
    // One row only gets its own removal, never a bulk action.
    expect(element('[data-picker-remove="15832098765@chatroom"]')).toBeTruthy()
    // One row only: the bulk action never appears.
    expect(action('clear-all')).toBeNull()
    expect(removed).toEqual([])
  })

  it('clears every unavailable row only after a confirmation that names them', async () => {
    pull({ items: [] })
    account(true)
    await mount({
      savedRows: [
        { id: GROUP_A, name: '售后服务群' },
        { id: GROUP_B, name: '产品咨询群' },
      ],
      unavailable: { [GROUP_A]: 'tombstone', [GROUP_B]: 'left' },
    })
    await openPanel()
    await pullOnce()
    expect(action('clear-all')?.textContent).toContain('一键清除全部 2 行')
    await act(async () => {
      action('clear-all')?.click()
    })
    const dialog = Array.from(document.querySelectorAll<HTMLElement>('[role="dialog"]'))
      .find(node => (node.textContent ?? '').includes('清除这些不可用的客服群？'))
    expect(dialog).toBeTruthy()
    expect(dialog?.textContent).toContain('售后服务群')
    expect(dialog?.textContent).toContain('产品咨询群')
    expect(dialog?.textContent).toContain('mention-all:{groupId}')
    expect(dialog?.textContent).toContain('确认，且无法恢复。')
    expect(removed).toEqual([])
    await act(async () => {
      Array.from(dialog?.querySelectorAll('button') ?? [])
        .find(button => (button.textContent ?? '').includes('清除'))
        ?.click()
    })
    expect(removed).toEqual([[GROUP_A, GROUP_B]])
  })

  it('removes nothing when the bulk confirmation is cancelled', async () => {
    pull({ items: [] })
    account(true)
    await mount({
      savedRows: [
        { id: GROUP_A, name: '售后服务群' },
        { id: GROUP_B, name: '产品咨询群' },
      ],
      unavailable: { [GROUP_A]: 'tombstone', [GROUP_B]: 'tombstone' },
    })
    await openPanel()
    await pullOnce()
    await act(async () => {
      action('clear-all')?.click()
    })
    const dialog = Array.from(document.querySelectorAll<HTMLElement>('[role="dialog"]'))
      .find(node => (node.textContent ?? '').includes('清除这些不可用的客服群？'))
    await act(async () => {
      Array.from(dialog?.querySelectorAll('button') ?? [])
        .find(button => (button.textContent ?? '').includes('取消'))
        ?.click()
    })
    expect(removed).toEqual([])
    expect(document.querySelectorAll('[data-picker-unavailable-row]')).toHaveLength(2)
  })

  it('does not call a missing saved row "left" before its profile is read', async () => {
    pull({ items: [group(GROUP_B, '产品咨询群')], nextCursor: null })
    account(true)
    details(true, true)
    await mount({ savedRows: [{ id: GROUP_A, name: '售后服务群' }] })
    await openPanel()
    await pullOnce()
    // The list is complete and unfiltered, so the row is flagged as a question.
    expect(element('[data-picker-missing="true"]')?.textContent)
      .toContain('个已保存的客服群不在当前列表里，读取群资料后才能确认是否已删除或已退群。')
    expect(element('[data-picker-unavailable="true"]')).toBeNull()
    await act(async () => {
      action('confirm-missing')?.click()
    })
    await flush()
    expect(readRequests).toEqual([{ ids: [GROUP_A], missingFromList: true }])
    expect(element('[data-picker-unavailable="true"]')?.textContent).toContain('群已删除（墓碑）')
  })

  it('does not flag saved rows from a partial or searched page', async () => {
    pull({ items: [group(GROUP_B, '产品咨询群')], nextCursor: 'CURSOR-1' })
    account(true)
    await mount({ savedRows: [{ id: GROUP_A, name: '售后服务群' }] })
    await openPanel()
    await pullOnce()
    expect(element('[data-picker-missing="true"]')).toBeNull()
    // A search that matches nothing is equally unable to prove a deletion.
    const list = vi.spyOn(wechatApi, 'listGroups').mockResolvedValue({ items: [], nextCursor: null })
    setInput(searchBox(), '售后')
    await act(async () => {
      action('pull')?.click()
    })
    await flush()
    expect(list).toHaveBeenLastCalledWith(ACCOUNT, { limit: 50, cursor: null, search: '售后' })
    expect(element('[data-picker-missing="true"]')).toBeNull()
  })

  it('marks a listed group unavailable once its profile says it left', async () => {
    pull({ items: [group(GROUP_A, '售后服务群', 'wxid_owner88')] })
    account(true)
    details(false, false)
    await mount({ savedRows: [{ id: GROUP_A, name: '售后服务群' }] })
    await openPanel()
    await pullOnce()
    await act(async () => {
      element(`[data-picker-read="${GROUP_A}"]`)?.click()
    })
    await flush()
    expect(element(`[data-picker-row-unavailable="${GROUP_A}"]`)?.textContent).toContain('已退群 isInGroup=false')
    expect(element('[data-picker-unavailable="true"]')?.textContent).toContain('已退群 isInGroup=false')
    const checkbox = element(`[data-picker-row="${GROUP_A}"] input[type="checkbox"]`) as HTMLInputElement
    expect(checkbox.disabled).toBe(true)
  })

  // ---- helpers and §11.0 facts ---------------------------------------------

  it('trims the id tail and the owner number without inventing data', () => {
    expect(groupIdSuffix('111115832@chatroom')).toBe('15832')
    expect(groupIdSuffix('2222215907@chatroom')).toBe('215907'.slice(-5))
    expect(groupOwnerSuffix('wxid_owner01')).toBe('01')
    expect(groupOwnerSuffix(null)).toBe('')
    expect(deriveUnavailable({ status: 'loading' })).toBeNull()
    expect(deriveUnavailable({ status: 'error', error: 'x' })).toBeNull()
    expect(deriveUnavailable({ status: 'ready', isInGroup: null })).toBeNull()
    expect(deriveUnavailable({ status: 'ready', isInGroup: true })).toBeNull()
    expect(deriveUnavailable({ status: 'ready', isInGroup: false })).toBe('left')
  })

  it('labels both unusable kinds as a range that never triggers', () => {
    // §11.4: the effective value of a dead row must not read like an answer.
    expect(groupUnavailableLabel('tombstone')).toBe('群已删除 · 不触发')
    expect(groupUnavailableLabel('left')).toBe('已退群 · 不触发')
  })

  it('adds a group only through the callback, with no stored permission claim', async () => {
    pull({ items: [group(GROUP_A, '售后服务群', 'wxid_owner88')] })
    account(true)
    await mount()
    await openPanel()
    await pullOnce()
    const checkbox = element(`[data-picker-row="${GROUP_A}"] input[type="checkbox"]`) as HTMLInputElement
    expect(checkbox.disabled).toBe(false)
    await act(async () => {
      checkbox.click()
    })
    expect(added).toEqual([{ id: GROUP_A, name: '售后服务群' }])
  })

  it('disables the tick for a group that is already saved', async () => {
    pull({ items: [group(GROUP_A, '售后服务群', 'wxid_owner88')] })
    account(true)
    await mount({ savedRows: [{ id: GROUP_A, name: '售后服务群' }] })
    await openPanel()
    await pullOnce()
    const checkbox = element(`[data-picker-row="${GROUP_A}"] input[type="checkbox"]`) as HTMLInputElement
    expect(checkbox.checked).toBe(true)
    expect(checkbox.disabled).toBe(true)
    expect(row(GROUP_A).textContent).toContain('已加入客服群清单')
  })

  // ---- §11.0 red line -------------------------------------------------------

  it('only ever issues reads against the group routes', async () => {
    const calls: Array<{ url: string, method: string }> = []
    account(true)
    setFetchTransport(async (input, init) => {
      const url = String(input)
      const method = String(init?.method ?? 'GET').toUpperCase()
      calls.push({ url, method })
      let body: unknown = { items: [], nextCursor: null }
      if (/\/accounts\/[^/]+$/.test(url))
        body = { id: ACCOUNT, alias: null, authenticated: true, connection: 'connected', ownUsername: OWN }
      else if (/\/groups\?/.test(url))
        body = { items: [{ id: GROUP_A, roomId: GROUP_A, displayName: '售后服务群', ownerId: 'wxid_owner88' }], nextCursor: null }
      else if (/\/groups\/[^/]+$/.test(url))
        body = { id: GROUP_A, roomId: GROUP_A, displayName: '售后服务群', ownerId: 'wxid_owner88', canMentionAll: true, isInGroup: true }
      return new Response(JSON.stringify(body), {
        status: 200,
        headers: { 'Content-Type': 'application/json' },
      })
    })
    await mount()
    await openPanel()
    await act(async () => {
      action('pull')?.click()
    })
    await flush()
    await act(async () => {
      element(`[data-picker-read="${GROUP_A}"]`)?.click()
    })
    await flush()
    expect(calls.length).toBeGreaterThan(1)
    expect(calls.filter(call => call.method !== 'GET')).toEqual([])
    expect(calls.filter(call => /\/members|\/send|\/messages|\/group-sync|\/media/.test(call.url))).toEqual([])
    // `createGroup` would be the write route; it must not exist on this SDK at all.
    expect(wechatApi).not.toHaveProperty('createGroup')
    expect(calls.some(call => /\/groups\?/.test(call.url))).toBe(true)
    expect(calls.some(call => /\/groups\/[^/]+$/.test(call.url))).toBe(true)
  })

  it('touches no write API from the picker or the rules drawer source', () => {
    const allowed = new Set(['listGroups', 'getGroup', 'getAccount'])
    const files = ['./SupportGroupPicker.tsx', './SupportRulesDrawer.tsx']
    for (const relative of files) {
      const text = fs.readFileSync(fileURLToPath(new URL(relative, import.meta.url)), 'utf8')
      const used = new Set<string>()
      for (const match of text.matchAll(/wechatApi\.([A-Za-z_$][\w$]*)/g))
        used.add(match[1])
      for (const name of used)
        expect(allowed.has(name)).toBe(true)
      // No hand-written request could smuggle a write past the SDK.
      expect(text).not.toMatch(/method\s*:\s*['"](?:POST|PUT|PATCH|DELETE)['"]/)
      expect(text).not.toMatch(/\bfetch\s*\(/)
      // The HTTP seam is only reachable through `wechatApi`, so bypassing it
      // would need one of these imports.
      expect(text).not.toMatch(/platform\/transport|fetchWithTransport|jsonRequest/)
      expect(text).not.toMatch(/wechatApi\s*\.\s*(?:createGroup|add\w*Member|remove\w*Member|kick\w*|send\w*|syncGroups|syncContacts)/)
    }
  })
})
