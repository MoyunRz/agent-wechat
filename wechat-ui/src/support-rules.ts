// AI support phase two — automatic-takeover rules. One local per-account
// document holds the whole rule matrix (PRD 6.2–6.5), the master switch, the
// safety acknowledgements and the per-thread A1 overrides.
//
// Storage shape (technical contract §4 W1; the key intentionally drops the
// prototype's demo-suffixed namespace, architect review §5.4):
//
//   wx-support-rules-${accountId} = {
//     version: 1,
//     updatedAt: number,
//     masterEnabled: boolean,
//     everEnabled: boolean,
//     acknowledged: { [confirmKey]: boolean },
//     rules: SupportRules,
//     threadOverrides: { [threadId]: 'follow' | 'on' | 'off' },
//   }
//
// Rules and leads never share a key; lead cards live in `support-leads.ts`
// under `wx-support-leads-${accountId}`. The document is one plain JSON
// object so a later daemon endpoint can PUT it unchanged (contract Q8).
//
// Only canonical ASCII codes, numbers and booleans are stored — never
// localized labels, and never the template dropdown labels: A3/A6/B5 persist
// the real message text, because storing '模板 1' would send those four
// characters to a customer (review F8).

export const SUPPORT_RULES_VERSION = 1

/** A2 回复时机: 立即 / 静默 8 秒 / 静默 20 秒 / 固定延迟 30 秒. */
export type SupportReplyTiming
  = | 'immediate'
    | 'silent8'
    | 'silent20'
    | 'fixed30'

/** A5 生成失败处理: 重试 1 次后转人工 / 直接转人工 / 发送兜底话术. */
export type SupportFailoverAction = 'retry_then_human' | 'human' | 'fallback'

/** B8 达到上限后: 停止并提示 / 仅记录不处理. */
export type SupportFriendLimitAction = 'stop' | 'record_only'

/** Account-level group scope; per-group ranges can follow or override this value. */
export type SupportGroupScope = 'mentions_self' | 'mentions_self_or_all'

/** 契约 C7 group-level range override; `follow` inherits the account's C3 scope. */
export type SupportGroupRange = 'follow' | 'mentions_self' | 'mentions_self_or_all'

/** A1 的逐会话覆盖: 跟随账号默认 / 强制开 / 强制关. */
export type SupportThreadOverride = 'follow' | 'on' | 'off'

/** A3 / B5: a send switch plus the message text that will actually be sent. */
export type SupportTemplate = {
  enabled: boolean
  text: string
}

/** A8 / A9: an enabled window plus inclusive-feeling hour bounds. */
export type SupportTimeWindow = {
  enabled: boolean
  start: string
  end: string
}

/** A12: pause the automatic reply after a human speaks. */
export type SupportHumanPause = {
  enabled: boolean
  pause: number | 'manual'
}

/** C6: same-question dedup window in minutes. */
export type SupportDedupWindow = {
  enabled: boolean
  window: number
}

/** PRD C7: group pause after a human speaks, minutes or 'manual' (until resumed). */
export type SupportGroupHumanPause = {
  enabled: boolean
  pause: number | 'manual'
}

/** C2 row: one support group with its takeover mode and prompt override (C5). */
export type SupportGroupRule = {
  id: string
  name: string
  selected: boolean
  mode: SupportThreadOverride
  prompt: string
  /** 契约 C7: per-group mention range, or `follow` to inherit C3. */
  range: SupportGroupRange
}

/** D9 自动分析时机: 首次对话后 / 每 10 条客户消息 / 仅手动. */
export type SupportLeadTiming = {
  first: boolean
  every: boolean
  manual: boolean
}

/** The rule matrix with exactly the PRD item ids as keys. */
export type SupportRules = {
  A1: boolean
  A2: SupportReplyTiming
  A3: SupportTemplate
  A4: string[]
  A5: SupportFailoverAction
  A6: string
  /** null means unlimited. */
  A7: number | null
  A8: SupportTimeWindow
  A9: SupportTimeWindow
  /** null means unlimited. */
  A10: number | null
  /** null means unlimited. */
  A11: number | null
  A12: SupportHumanPause
  B1: boolean
  /** MVP single "all sources" checkbox; source filtering waits on the daemon. */
  B2: boolean
  B3: string
  B4: string
  B5: SupportTemplate
  B6: number
  B7: number
  B8: SupportFriendLimitAction
  C1: boolean
  C2: SupportGroupRule[]
  C3: SupportGroupScope
  C4: boolean
  C6: SupportDedupWindow
  C7: SupportGroupHumanPause
  C8: number
  C9: number
  D8: boolean
  D9: SupportLeadTiming
  /** D10 is fixed display behaviour; stored for the PUT shape, not editable. */
  D10: boolean
}

export type SupportRulesDocument = {
  version: 1
  updatedAt: number
  masterEnabled: boolean
  everEnabled: boolean
  acknowledged: Record<string, boolean>
  rules: SupportRules
  threadOverrides: Record<string, SupportThreadOverride>
}

/** All 24 hour marks for the A8/A9 window dropdowns (review F4). */
export const SUPPORT_HOUR_OPTIONS: readonly string[] = Array.from(
  { length: 24 },
  (_, hour) => `${String(hour).padStart(2, '0')}:00`,
)

/** PRD 6.2 A3 首条欢迎语 presets; the dropdown maps to these real texts. */
export const SUPPORT_A3_TEMPLATES: readonly string[] = [
  '您好，{客户昵称}，我是{账号昵称}的客服助手，请问有什么可以帮您？',
  '您好，已收到您的消息，我会尽快为您解答。',
  '您好，请问您咨询的产品或服务是？',
]

/** PRD 6.2 A6 兜底话术 presets. */
export const SUPPORT_A6_TEMPLATES: readonly string[] = [
  '您的问题我已记录，稍后由人工客服为您详细解答。',
  '抱歉，我需要确认一下，稍后回复您。',
]

/** PRD 6.3 B5 通过后欢迎语 presets. */
export const SUPPORT_B5_TEMPLATES: readonly string[] = [
  '您好，很高兴认识您，请问有什么可以帮您？',
  '您好，已通过您的好友申请，请说说您的需求。',
]

/** PRD 6.2 A4 built-in hand-to-human keywords; all selected by default. */
export const SUPPORT_TRANSFER_KEYWORDS: readonly string[] = [
  '退款',
  '投诉',
  '转人工',
  '人工客服',
  '律师',
  '报警',
]

const REPLY_TIMINGS: readonly SupportReplyTiming[] = ['immediate', 'silent8', 'silent20', 'fixed30']
const FAILOVER_ACTIONS: readonly SupportFailoverAction[] = ['retry_then_human', 'human', 'fallback']
const FRIEND_LIMIT_ACTIONS: readonly SupportFriendLimitAction[] = ['stop', 'record_only']
const GROUP_SCOPES: readonly SupportGroupScope[] = ['mentions_self', 'mentions_self_or_all']
const GROUP_RANGES: readonly SupportGroupRange[] = ['follow', 'mentions_self', 'mentions_self_or_all']
const THREAD_OVERRIDES: readonly SupportThreadOverride[] = ['follow', 'on', 'off']
const A7_LIMITS: readonly number[] = [200, 500, 1000]
const A10_LIMITS: readonly number[] = [5, 10, 20]
const A11_LIMITS: readonly number[] = [10, 30, 50]
const B6_LIMITS: readonly number[] = [3, 5, 10, 20]
/** B7 daily ceiling; 50 is retired because the daemon already hard-caps contact-request acceptance at 20/day
 * (wechat-core/src/verify_user.rs:14-22), so it silently ran as 20 and an archive holding 50 folds back to the default through pickNumber. */
const B7_LIMITS: readonly number[] = [10, 20]
const C6_WINDOWS: readonly number[] = [10, 30]
/** PRD C7 pause choices; 5 | 15 | 30 minutes or 'manual' (until resumed). */
const C7_PAUSES: readonly number[] = [5, 15, 30]
const C8_LIMITS: readonly number[] = [3, 6, 10, 20]
const C9_LIMITS: readonly number[] = [10, 20, 50]
/** A12 pause choices; 5 | 15 | 30 minutes or 'manual' (until resumed). */
const A12_PAUSES: readonly number[] = [5, 15, 30]

const RULES_STORAGE_PREFIX = 'wx-support-rules-'
const RULES_CHANGED_EVENT = 'wx-support-rules-changed'

/** Storage key for one account's rule document. */
export function supportRulesStorageKey(accountId: string): string {
  return `${RULES_STORAGE_PREFIX}${accountId}`
}

/** Shared acknowledgement key for account scope or one group (契约 C7). */
export function mentionAllAckKey(groupId?: string): string {
  return groupId ? `mention-all:${groupId}` : 'mention-all'
}

/** PRD defaults: every auto-send switch off, every guard on. */
export function defaultSupportRules(): SupportRules {
  return {
    A1: false,
    A2: 'silent8',
    // F8: the default stores the full template-1 sentence, never the label.
    A3: { enabled: false, text: SUPPORT_A3_TEMPLATES[0] },
    A4: [...SUPPORT_TRANSFER_KEYWORDS],
    A5: 'retry_then_human',
    A6: SUPPORT_A6_TEMPLATES[0],
    A7: 500,
    A8: { enabled: false, start: '09:00', end: '18:00' },
    A9: { enabled: true, start: '22:00', end: '08:00' },
    A10: 10,
    A11: 30,
    A12: { enabled: true, pause: 5 },
    B1: false,
    B2: false,
    B3: '',
    B4: '',
    B5: { enabled: false, text: SUPPORT_B5_TEMPLATES[0] },
    B6: 5,
    B7: 20,
    B8: 'stop',
    C1: false,
    C2: [],
    C3: 'mentions_self',
    C4: true,
    C6: { enabled: true, window: 10 },
    C7: { enabled: true, pause: 5 },
    C8: 6,
    C9: 20,
    D8: false,
    D9: { first: true, every: true, manual: false },
    D10: true,
  }
}

export function defaultSupportRulesDocument(): SupportRulesDocument {
  return {
    version: SUPPORT_RULES_VERSION,
    updatedAt: 0,
    masterEnabled: false,
    everEnabled: false,
    acknowledged: {},
    rules: defaultSupportRules(),
    threadOverrides: {},
  }
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function pickBoolean(value: unknown, fallback: boolean): boolean {
  return value === true || value === false ? value : fallback
}

function pickCode<T extends string>(value: unknown, allowed: readonly T[], fallback: T): T {
  return typeof value === 'string' && (allowed as readonly string[]).includes(value)
    ? value as T
    : fallback
}

function pickNumber(value: unknown, allowed: readonly number[], fallback: number): number {
  return typeof value === 'number' && Number.isFinite(value) && allowed.includes(value)
    ? value
    : fallback
}

/** Frequency ceilings where the stored `null` legitimately means unlimited. */
function pickNullableNumber(
  value: unknown,
  allowed: readonly number[],
  fallback: number | null,
): number | null {
  if (value === null)
    return null
  return typeof value === 'number' && Number.isFinite(value) && allowed.includes(value)
    ? value
    : fallback
}

function pickFiniteNumber(value: unknown, fallback: number): number {
  return typeof value === 'number' && Number.isFinite(value) ? value : fallback
}

/** Drop non-strings, blank entries and duplicates; a cleared list stays empty. */
function pickTextList(value: unknown, fallback: string[]): string[] {
  if (!Array.isArray(value))
    return fallback
  const out: string[] = []
  for (const item of value) {
    if (typeof item !== 'string')
      continue
    const trimmed = item.trim()
    if (trimmed && !out.includes(trimmed))
      out.push(trimmed)
  }
  return out
}

function normalizeTemplate(raw: unknown, fallback: SupportTemplate): SupportTemplate {
  const source = isRecord(raw) ? raw : {}
  return {
    enabled: pickBoolean(source.enabled, fallback.enabled),
    text: typeof source.text === 'string' ? source.text : fallback.text,
  }
}

function normalizeTimeWindow(raw: unknown, fallback: SupportTimeWindow): SupportTimeWindow {
  const source = isRecord(raw) ? raw : {}
  return {
    enabled: pickBoolean(source.enabled, fallback.enabled),
    start: pickCode(source.start, SUPPORT_HOUR_OPTIONS, fallback.start),
    end: pickCode(source.end, SUPPORT_HOUR_OPTIONS, fallback.end),
  }
}

function normalizeHumanPause(raw: unknown, fallback: SupportHumanPause): SupportHumanPause {
  const source = isRecord(raw) ? raw : {}
  const pause = source.pause === 'manual'
    ? 'manual' as const
    : pickNumber(source.pause, A12_PAUSES, fallback.pause === 'manual' ? 5 : fallback.pause)
  return { enabled: pickBoolean(source.enabled, fallback.enabled), pause }
}

function normalizeDedupWindow(raw: unknown, fallback: SupportDedupWindow): SupportDedupWindow {
  const source = isRecord(raw) ? raw : {}
  return {
    enabled: pickBoolean(source.enabled, fallback.enabled),
    window: pickNumber(source.window, C6_WINDOWS, fallback.window),
  }
}

function normalizeGroupHumanPause(raw: unknown, fallback: SupportGroupHumanPause): SupportGroupHumanPause {
  const source = isRecord(raw) ? raw : {}
  // Same shape as normalizeHumanPause: 'manual' is matched exactly, so any other
  // non-numeric value ('manual ' with a space, 'MANUAL', null, an object) falls
  // back through pickNumber instead of being read as manual. Worsening a pause
  // by mistake silences the group permanently, so the bias is always toward the
  // shorter, numeric answer.
  const pause = source.pause === 'manual'
    ? 'manual' as const
    : pickNumber(source.pause, C7_PAUSES, fallback.pause === 'manual' ? 5 : fallback.pause)
  return { enabled: pickBoolean(source.enabled, fallback.enabled), pause }
}

function normalizeGroupRule(raw: unknown): SupportGroupRule | null {
  if (!isRecord(raw))
    return null
  const id = typeof raw.id === 'string' ? raw.id.trim() : ''
  if (!id)
    return null
  return {
    id,
    name: typeof raw.name === 'string' ? raw.name : '',
    selected: raw.selected === true,
    mode: pickCode(raw.mode, THREAD_OVERRIDES, 'follow'),
    prompt: typeof raw.prompt === 'string' ? raw.prompt : '',
    range: pickCode(raw.range, GROUP_RANGES, 'follow'),
  }
}

/** Merge stored rules over the PRD defaults, field by field. */
function normalizeRules(raw: unknown): SupportRules {
  const d = defaultSupportRules()
  const source = isRecord(raw) ? raw : {}
  return {
    A1: pickBoolean(source.A1, d.A1),
    A2: pickCode(source.A2, REPLY_TIMINGS, d.A2),
    A3: normalizeTemplate(source.A3, d.A3),
    A4: pickTextList(source.A4, d.A4),
    A5: pickCode(source.A5, FAILOVER_ACTIONS, d.A5),
    A6: typeof source.A6 === 'string' ? source.A6 : d.A6,
    A7: pickNullableNumber(source.A7, A7_LIMITS, d.A7),
    A8: normalizeTimeWindow(source.A8, d.A8),
    A9: normalizeTimeWindow(source.A9, d.A9),
    A10: pickNullableNumber(source.A10, A10_LIMITS, d.A10),
    A11: pickNullableNumber(source.A11, A11_LIMITS, d.A11),
    A12: normalizeHumanPause(source.A12, d.A12),
    B1: pickBoolean(source.B1, d.B1),
    B2: pickBoolean(source.B2, d.B2),
    B3: typeof source.B3 === 'string' ? source.B3 : d.B3,
    B4: typeof source.B4 === 'string' ? source.B4 : d.B4,
    B5: normalizeTemplate(source.B5, d.B5),
    B6: pickNumber(source.B6, B6_LIMITS, d.B6),
    B7: pickNumber(source.B7, B7_LIMITS, d.B7),
    B8: pickCode(source.B8, FRIEND_LIMIT_ACTIONS, d.B8),
    C1: pickBoolean(source.C1, d.C1),
    C2: Array.isArray(source.C2)
      ? (source.C2.map(normalizeGroupRule).filter(Boolean) as SupportGroupRule[])
      : [],
    C3: pickCode(source.C3, GROUP_SCOPES, d.C3),
    C4: pickBoolean(source.C4, d.C4),
    C6: normalizeDedupWindow(source.C6, d.C6),
    C7: normalizeGroupHumanPause(source.C7, d.C7),
    C8: pickNumber(source.C8, C8_LIMITS, d.C8),
    C9: pickNumber(source.C9, C9_LIMITS, d.C9),
    D8: pickBoolean(source.D8, d.D8),
    D9: (() => {
      const timing = isRecord(source.D9) ? source.D9 : {}
      return {
        first: pickBoolean(timing.first, d.D9.first),
        every: pickBoolean(timing.every, d.D9.every),
        manual: pickBoolean(timing.manual, d.D9.manual),
      }
    })(),
    D10: pickBoolean(source.D10, d.D10),
  }
}

function normalizeAcknowledged(raw: unknown): Record<string, boolean> {
  const out: Record<string, boolean> = {}
  if (!isRecord(raw))
    return out
  for (const [key, value] of Object.entries(raw)) {
    if (key && (value === true || value === false))
      out[key] = value
  }
  return out
}

function normalizeThreadOverrides(raw: unknown): Record<string, SupportThreadOverride> {
  const out: Record<string, SupportThreadOverride> = {}
  if (!isRecord(raw))
    return out
  for (const [threadId, value] of Object.entries(raw)) {
    if (!threadId)
      continue
    const override = value === 'on' || value === 'off' ? value : value === 'follow' ? 'follow' : null
    if (override)
      out[threadId] = override
  }
  return out
}

/**
 * Rebuild a stored document from scratch so the result is always a plain JSON
 * value: unknown keys, functions and class instances cannot survive into the
 * document. Anything unusable (bad JSON is handled by the caller, wrong
 * version, wrong types) yields the safe defaults instead of throwing.
 */
function normalizeRulesDocument(raw: unknown): SupportRulesDocument {
  if (!isRecord(raw) || raw.version !== SUPPORT_RULES_VERSION)
    return defaultSupportRulesDocument()
  return {
    version: SUPPORT_RULES_VERSION,
    updatedAt: pickFiniteNumber(raw.updatedAt, 0),
    masterEnabled: pickBoolean(raw.masterEnabled, false),
    everEnabled: raw.everEnabled === true,
    acknowledged: normalizeAcknowledged(raw.acknowledged),
    rules: normalizeRules(raw.rules),
    threadOverrides: normalizeThreadOverrides(raw.threadOverrides),
  }
}

// ---- storage plumbing -------------------------------------------------------

type RulesCacheEntry = { raw: string, document: SupportRulesDocument }

const rulesListeners = new Map<string, Set<() => void>>()
const rulesCache = new Map<string, RulesCacheEntry>()

function readRulesRaw(accountId: string): string {
  if (typeof window === 'undefined')
    return ''
  try {
    return window.localStorage.getItem(supportRulesStorageKey(accountId)) ?? ''
  }
  catch {
    return ''
  }
}

function parseRulesDocument(raw: string): SupportRulesDocument {
  if (!raw)
    return defaultSupportRulesDocument()
  try {
    return normalizeRulesDocument(JSON.parse(raw) as unknown)
  }
  catch {
    // Corrupt storage must never reach the interface.
    return defaultSupportRulesDocument()
  }
}

function notifyRulesChanged(accountId: string): void {
  const bucket = rulesListeners.get(accountId)
  if (bucket) {
    for (const listener of bucket)
      listener()
  }
  if (typeof window === 'undefined')
    return
  try {
    window.dispatchEvent(new CustomEvent(RULES_CHANGED_EVENT, { detail: { accountId } }))
  }
  catch {
    // A missing CustomEvent implementation must not break a write.
  }
}

/** Write path shared by every mutation: normalize, bump updatedAt, notify. */
function writeRulesDocument(accountId: string, document: SupportRulesDocument): SupportRulesDocument {
  const next = normalizeRulesDocument(document)
  next.updatedAt = Date.now()
  const raw = JSON.stringify(next)
  if (typeof window !== 'undefined') {
    try {
      window.localStorage.setItem(supportRulesStorageKey(accountId), raw)
      rulesCache.set(accountId, { raw, document: next })
    }
    catch {
      // Storage can be unavailable or full; mounted views still re-read below.
    }
  }
  notifyRulesChanged(accountId)
  return next
}

// ---- reads ------------------------------------------------------------------

/** True once this account has any stored rule document, valid or not. */
export function hasStoredSupportRules(accountId: string): boolean {
  return readRulesRaw(accountId) !== ''
}

/**
 * A stable snapshot for `useSyncExternalStore`: identical stored bytes return
 * the same object reference until the next write. No React import here on
 * purpose — this module stays usable outside components.
 */
export function getSupportRulesSnapshot(accountId: string): SupportRulesDocument {
  const raw = readRulesRaw(accountId)
  const cached = rulesCache.get(accountId)
  if (cached && cached.raw === raw)
    return cached.document
  const document = parseRulesDocument(raw)
  rulesCache.set(accountId, { raw, document })
  return document
}

/** Read one account's rules; stored values merge over the PRD defaults. */
export function loadSupportRules(accountId: string): SupportRulesDocument {
  return getSupportRulesSnapshot(accountId)
}

/** Subscribe to same-page rule writes for one account. */
export function subscribeSupportRules(accountId: string, listener: () => void): () => void {
  let bucket = rulesListeners.get(accountId)
  if (!bucket) {
    bucket = new Set<() => void>()
    rulesListeners.set(accountId, bucket)
  }
  const target = bucket
  target.add(listener)
  return () => {
    target.delete(listener)
  }
}

// ---- rule semantics ---------------------------------------------------------

/**
 * Whether any automatic switch is on, i.e. whether the account has real
 * takeover behaviour that the pause-skip audit log must cover (contract §3
 * ruling one). The default-on restriction items A9, A12, C6 and PRD C7 are
 * deliberately excluded: they shape sends but never send on their own, and
 * counting them would make the untouched default state "configured",
 * breaking PRD scenario 1. D8 (lead analysis) is included as a deliberately
 * broad reading of "any automatic sub-switch" — an extra audit record is the
 * safe direction compared with a missing one (review §5.2).
 */
export function hasEnabledAutoSwitch(rules: SupportRules): boolean {
  return rules.A1
    || rules.B1
    || rules.C1
    || rules.D8
    || rules.A3.enabled
    || rules.B5.enabled
}

/** The stored override for a thread; absence means "follow the account". */
export function threadOverrideFor(
  document: SupportRulesDocument,
  threadId: string,
): SupportThreadOverride {
  const value = document.threadOverrides[threadId]
  return value === 'on' || value === 'off' ? value : 'follow'
}

/**
 * Whether automatic single-chat replies may run for one thread (PRD 6.2
 * trigger condition 2). The master switch gates everything, so even a forced
 * "on" override is inert while takeover is paused.
 */
export function effectiveAutoReplyEnabled(
  document: SupportRulesDocument,
  threadId: string,
): boolean {
  if (!document.masterEnabled)
    return false
  const override = threadOverrideFor(document, threadId)
  if (override === 'on')
    return true
  return override !== 'off' && document.rules.A1
}

// ---- writes -----------------------------------------------------------------

/**
 * Persist the complete document and bump updatedAt. `everEnabled` is derived
 * here and sticky: it turns on only when a saved document actually enables an
 * automatic switch, and a later all-off save never clears it (contract §3
 * ruling one; review §5.2 boundary ① — "saved", not merely toggled). The
 * incoming document's own `everEnabled` field is therefore advisory only.
 *
 * Acknowledgement invalidation here is directional (architect ruling C8.12):
 * a mention-all key is cleared only when its scope stops carrying
 * `mentions_self_or_all`, never when it starts carrying it. The rules drawer
 * persists the acknowledgement first — `acceptAsk` writes it on top of the
 * latest stored document, whose rules still hold the old scope — and saves the
 * rule change afterwards, so a symmetric before/after diff would delete the
 * confirmation the operator just gave and leave @everyone active with no ack
 * record (PRD 6.4).
 *
 * Recorded boundary, intentional and not a bug: when an acknowledgement is on
 * disk but its rule was never saved — the key is present while the stored
 * scope is still `mentions_self` — no invalidation fires, because that scope
 * never carried @everyone in persisted state. Going back off @everyone still
 * retires the key, and re-enabling it asks for confirmation again through the
 * drawer's own gate.
 */
export function saveSupportRules(
  accountId: string,
  document: SupportRulesDocument,
): SupportRulesDocument {
  const stored = getSupportRulesSnapshot(accountId)
  const next = normalizeRulesDocument(document)
  next.everEnabled = stored.everEnabled || hasEnabledAutoSwitch(next.rules)
  // Acknowledgements are evidence for a specific scope configuration, not a
  // permanent waiver, so the scope that drops @everyone retires its key. A
  // scope that only gains @everyone keeps the acknowledgement the operator
  // just gave, and writes that never touch a range (the master switch, thread
  // overrides) leave every acknowledgement in place (契约 C7).
  if (stored.rules.C3 === 'mentions_self_or_all'
    && next.rules.C3 !== 'mentions_self_or_all')
    delete next.acknowledged[mentionAllAckKey()]
  const beforeGroups = new Map(stored.rules.C2.map(group => [group.id, group.range]))
  const afterGroups = new Map(next.rules.C2.map(group => [group.id, group.range]))
  for (const groupId of new Set([...beforeGroups.keys(), ...afterGroups.keys()])) {
    // A row that disappears counts as "the new value does not include
    // @everyone"; a row that appears or changes within the safe ranges keeps
    // its acknowledgement, so a leftover key for a deleted safe row is not
    // worth extra invalidation.
    if (beforeGroups.get(groupId) === 'mentions_self_or_all'
      && afterGroups.get(groupId) !== 'mentions_self_or_all')
      delete next.acknowledged[mentionAllAckKey(groupId)]
  }
  return writeRulesDocument(accountId, next)
}

/** Functional edit of the latest stored document; the updater gets a copy. */
export function updateSupportRules(
  accountId: string,
  updater: (document: SupportRulesDocument) => SupportRulesDocument,
): SupportRulesDocument {
  const editable = normalizeRulesDocument(getSupportRulesSnapshot(accountId))
  return saveSupportRules(accountId, updater(editable))
}

/**
 * Flip the master switch (一键暂停). This alone never sets `everEnabled`:
 * pausing and unpausing an all-default account must not start the audit log.
 */
export function setMasterEnabled(accountId: string, enabled: boolean): SupportRulesDocument {
  const current = getSupportRulesSnapshot(accountId)
  return saveSupportRules(accountId, { ...current, masterEnabled: enabled === true })
}

/**
 * Record one thread's A1 override; `null` (or 'follow', which means the same)
 * removes the entry so the thread follows the account default again.
 */
export function setThreadOverride(
  accountId: string,
  threadId: string,
  override: SupportThreadOverride | null,
): SupportRulesDocument {
  const current = getSupportRulesSnapshot(accountId)
  if (!threadId)
    return current
  const threadOverrides = { ...current.threadOverrides }
  if (override === 'on' || override === 'off')
    threadOverrides[threadId] = override
  else
    delete threadOverrides[threadId]
  return saveSupportRules(accountId, { ...current, threadOverrides })
}

/**
 * Restore the safe defaults for this account: master off, all auto switches
 * off, acknowledgements and thread overrides cleared, and `everEnabled` reset
 * to false (review §5.2 boundary ② — after a reset the account behaves like
 * a new one, so the pause period writes no audit records again). Leads are a
 * separate key and survive a rules reset untouched.
 */
export function resetSupportRules(accountId: string): SupportRulesDocument {
  return writeRulesDocument(accountId, defaultSupportRulesDocument())
}
