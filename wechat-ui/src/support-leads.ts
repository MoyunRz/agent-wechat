// AI support phase two — lead cards. One lead card per support conversation
// (PRD 6.5 D1–D7), stored per threadId under its own account key, separate
// from the rule document (prototype review F3: the demo persisted the lead
// inside the rules key; the real store must not).
//
//   wx-support-leads-${accountId} = {
//     version: 1,
//     updatedAt: number,
//     leads: { [threadId]: SupportLead },
//   }
//
// Only canonical ASCII codes are stored, never localized labels; the summary
// keeps the PRD's 80-character ceiling and is truncated on save.

export const SUPPORT_LEADS_VERSION = 1

/** D1 意向等级. */
export type SupportLeadIntent = 'high' | 'medium' | 'low' | 'unknown'

/** D3 预算. */
export type SupportLeadBudget
  = | 'not_mentioned'
    | 'under_1000'
    | '1000_5000'
    | '5000_20000'
    | 'over_20000'
    | 'unknown'

/** D6 下一步建议; '' means nothing was set (the UI's 未设置 entry). */
export type SupportLeadNextStep = '' | 'quote' | 'materials' | 'call' | 'human' | 'follow_up'

/** D7 线索状态. */
export type SupportLeadStatus = 'new' | 'following' | 'won' | 'invalid'

export type SupportLead = {
  /** D1 */
  intent: SupportLeadIntent
  /** D2: canonical category codes, AI-filled and human-editable. */
  categories: string[]
  /** D3 */
  budget: SupportLeadBudget
  /** D4: already-masked display text; empty means nothing was recognized. */
  contact: string
  /** D5: AI summary, at most SUPPORT_LEAD_SUMMARY_MAX_CHARS characters. */
  summary: string
  /** D6 */
  nextStep: SupportLeadNextStep
  /** D7 */
  status: SupportLeadStatus
  updatedAt: number
}

export type SupportLeadsDocument = {
  version: 1
  updatedAt: number
  leads: Record<string, SupportLead>
}

/** D5 ceiling from the PRD matrix. */
export const SUPPORT_LEAD_SUMMARY_MAX_CHARS = 80

const LEADS_STORAGE_PREFIX = 'wx-support-leads-'
const LEADS_CHANGED_EVENT = 'wx-support-leads-changed'

const LEAD_INTENTS: readonly SupportLeadIntent[] = ['high', 'medium', 'low', 'unknown']
const LEAD_BUDGETS: readonly SupportLeadBudget[] = [
  'not_mentioned',
  'under_1000',
  '1000_5000',
  '5000_20000',
  'over_20000',
  'unknown',
]
const LEAD_NEXT_STEPS: readonly SupportLeadNextStep[] = [
  '',
  'quote',
  'materials',
  'call',
  'human',
  'follow_up',
]
const LEAD_STATUSES: readonly SupportLeadStatus[] = ['new', 'following', 'won', 'invalid']

/** Storage key for one account's lead cards. */
export function supportLeadsStorageKey(accountId: string): string {
  return `${LEADS_STORAGE_PREFIX}${accountId}`
}

/** A fresh card with the PRD defaults: unknown / [] / unknown / '' / '' / '' / new. */
export function defaultSupportLead(): SupportLead {
  return {
    intent: 'unknown',
    categories: [],
    budget: 'unknown',
    contact: '',
    summary: '',
    nextStep: '',
    status: 'new',
    updatedAt: 0,
  }
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function pickCode<T extends string>(value: unknown, allowed: readonly T[], fallback: T): T {
  return typeof value === 'string' && (allowed as readonly string[]).includes(value)
    ? value as T
    : fallback
}

function pickText(value: unknown): string {
  return typeof value === 'string' ? value : ''
}

function pickFiniteNumber(value: unknown, fallback: number): number {
  return typeof value === 'number' && Number.isFinite(value) ? value : fallback
}

/** Counted by code points so one emoji never eats two of the 80 slots. */
function truncateSummary(value: string): string {
  const characters = Array.from(value)
  return characters.length > SUPPORT_LEAD_SUMMARY_MAX_CHARS
    ? characters.slice(0, SUPPORT_LEAD_SUMMARY_MAX_CHARS).join('')
    : value
}

function normalizeCategories(value: unknown): string[] {
  if (!Array.isArray(value))
    return []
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

/** One lead; unknown codes fall back to the PRD defaults. */
function normalizeLead(raw: unknown): SupportLead {
  const source = isRecord(raw) ? raw : {}
  return {
    intent: pickCode(source.intent, LEAD_INTENTS, 'unknown'),
    categories: normalizeCategories(source.categories),
    budget: pickCode(source.budget, LEAD_BUDGETS, 'unknown'),
    contact: pickText(source.contact),
    summary: truncateSummary(pickText(source.summary)),
    nextStep: pickCode(source.nextStep, LEAD_NEXT_STEPS, ''),
    status: pickCode(source.status, LEAD_STATUSES, 'new'),
    updatedAt: pickFiniteNumber(source.updatedAt, 0),
  }
}

function normalizeLeadsDocument(raw: unknown): SupportLeadsDocument {
  if (!isRecord(raw) || raw.version !== SUPPORT_LEADS_VERSION)
    return { version: SUPPORT_LEADS_VERSION, updatedAt: 0, leads: {} }
  const leads: Record<string, SupportLead> = {}
  if (isRecord(raw.leads)) {
    for (const [threadId, value] of Object.entries(raw.leads)) {
      if (!threadId)
        continue
      leads[threadId] = normalizeLead(value)
    }
  }
  return {
    version: SUPPORT_LEADS_VERSION,
    updatedAt: pickFiniteNumber(raw.updatedAt, 0),
    leads,
  }
}

// ---- storage plumbing ---------------------------------------------------------

type LeadsCacheEntry = { raw: string, document: SupportLeadsDocument }
type LeadSnapshotEntry = { raw: string, lead: SupportLead }

const leadsListeners = new Map<string, Set<() => void>>()
const leadsCache = new Map<string, LeadsCacheEntry>()
const leadSnapshots = new Map<string, LeadSnapshotEntry>()

function leadSnapshotKey(accountId: string, threadId: string): string {
  // Length-prefixed so an id containing the separator cannot forge a key.
  return `${accountId.length}:${accountId}:${threadId}`
}

function readLeadsRaw(accountId: string): string {
  if (typeof window === 'undefined')
    return ''
  try {
    return window.localStorage.getItem(supportLeadsStorageKey(accountId)) ?? ''
  }
  catch {
    return ''
  }
}

function parseLeadsDocument(raw: string): SupportLeadsDocument {
  if (!raw)
    return { version: SUPPORT_LEADS_VERSION, updatedAt: 0, leads: {} }
  try {
    return normalizeLeadsDocument(JSON.parse(raw) as unknown)
  }
  catch {
    // Corrupt storage yields empty cards, never an exception.
    return { version: SUPPORT_LEADS_VERSION, updatedAt: 0, leads: {} }
  }
}

function leadsDocumentFromRaw(accountId: string, raw: string): SupportLeadsDocument {
  const cached = leadsCache.get(accountId)
  if (cached && cached.raw === raw)
    return cached.document
  const document = parseLeadsDocument(raw)
  leadsCache.set(accountId, { raw, document })
  return document
}

function notifyLeadsChanged(accountId: string): void {
  const bucket = leadsListeners.get(accountId)
  if (bucket) {
    for (const listener of bucket)
      listener()
  }
  if (typeof window === 'undefined')
    return
  try {
    window.dispatchEvent(new CustomEvent(LEADS_CHANGED_EVENT, { detail: { accountId } }))
  }
  catch {
    // A missing CustomEvent implementation must not break a write.
  }
}

function writeLeadsDocument(accountId: string, document: SupportLeadsDocument): SupportLeadsDocument {
  const next = normalizeLeadsDocument(document)
  next.updatedAt = Date.now()
  const raw = JSON.stringify(next)
  if (typeof window !== 'undefined') {
    try {
      window.localStorage.setItem(supportLeadsStorageKey(accountId), raw)
      leadsCache.set(accountId, { raw, document: next })
    }
    catch {
      // Storage can be unavailable or full; mounted views still re-read below.
    }
  }
  notifyLeadsChanged(accountId)
  return next
}

// ---- reads ------------------------------------------------------------------

/**
 * A stable snapshot for `useSyncExternalStore`: the same stored bytes always
 * return the same object reference, including the default card of a thread
 * that has none. No React import here on purpose.
 */
export function getSupportLeadSnapshot(accountId: string, threadId: string): SupportLead {
  const raw = readLeadsRaw(accountId)
  const document = leadsDocumentFromRaw(accountId, raw)
  const key = leadSnapshotKey(accountId, threadId)
  const cached = leadSnapshots.get(key)
  if (cached && cached.raw === raw)
    return cached.lead
  const lead = threadId
    ? document.leads[threadId] ?? defaultSupportLead()
    : defaultSupportLead()
  leadSnapshots.set(key, { raw, lead })
  return lead
}

/** Read one conversation's lead card; missing or corrupt data yields defaults. */
export function loadSupportLead(accountId: string, threadId: string): SupportLead {
  return getSupportLeadSnapshot(accountId, threadId)
}

/** Subscribe to same-page lead writes for one account. */
export function subscribeSupportLeads(accountId: string, listener: () => void): () => void {
  let bucket = leadsListeners.get(accountId)
  if (!bucket) {
    bucket = new Set<() => void>()
    leadsListeners.set(accountId, bucket)
  }
  const target = bucket
  target.add(listener)
  return () => {
    target.delete(listener)
  }
}

// ---- writes -----------------------------------------------------------------

/**
 * Merge a patch into the latest stored card and persist it. The D5 summary is
 * truncated to 80 characters here, so every writer shares one ceiling;
 * `updatedAt` defaults to now unless the patch pins it.
 */
export function saveSupportLead(
  accountId: string,
  threadId: string,
  patch: Partial<SupportLead>,
): SupportLead {
  if (!threadId)
    return defaultSupportLead()
  const document = leadsDocumentFromRaw(accountId, readLeadsRaw(accountId))
  const base = document.leads[threadId] ?? defaultSupportLead()
  const merged: SupportLead = {
    intent: patch.intent ?? base.intent,
    categories: patch.categories ?? base.categories,
    budget: patch.budget ?? base.budget,
    contact: patch.contact ?? base.contact,
    summary: patch.summary ?? base.summary,
    nextStep: patch.nextStep ?? base.nextStep,
    status: patch.status ?? base.status,
    updatedAt: patch.updatedAt ?? base.updatedAt,
  }
  if (patch.updatedAt === undefined)
    merged.updatedAt = Date.now()
  const lead = normalizeLead(merged)
  writeLeadsDocument(accountId, { ...document, leads: { ...document.leads, [threadId]: lead } })
  return lead
}

/** Remove one conversation's card; other threads and the rules key are untouched. */
export function clearSupportLead(accountId: string, threadId: string): SupportLeadsDocument {
  const document = leadsDocumentFromRaw(accountId, readLeadsRaw(accountId))
  if (!threadId || !(threadId in document.leads))
    return document
  const leads = { ...document.leads }
  delete leads[threadId]
  return writeLeadsDocument(accountId, { ...document, leads })
}
