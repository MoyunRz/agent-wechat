/**
 * The AI-configuration gate for automatic takeover (architect supplement C1).
 *
 * Every automatic execution path must ask the same question — is this account's
 * AI usable? — through `aiConfigured()` in `support.ts`, whose single definition
 * is: a base URL, a stored key and at least one model. This module does not
 * restate that rule; it caches the daemon's answer so the automation, which runs
 * synchronously when a message lands, can consult it without awaiting a fetch,
 * and keeps that answer fresh.
 *
 * Why a cache: reading the configuration is an HTTP round trip, while a reply is
 * scheduled the moment its `message.committed` event arrives. The cache is
 * primed when the automation starts, refreshed whenever the AI settings write
 * (via `subscribeAiConfigChanged`) or this module is asked to re-read, and reads
 * as **not configured** while unknown — fail closed (C1.2).
 *
 * Failure semantics: an unreadable configuration is "not configured", never
 * "configured". A key the upstream rejects (HTTP 401) still reads as configured
 * here — that case is a generation failure and belongs to the A5 failover path,
 * which must not guess daemon error codes (C1.5).
 */

import { subscribeAiConfigChanged } from './ai-config-events'
import { wechatApi, type AiConfig } from './api'
import { aiConfigured } from './support'

/** What the automation needs about an account's AI, after one cached read. */
export type SupportAiGate = {
  /** Whether an answer has arrived; false means "unknown, treat as closed". */
  loaded: boolean
  /** The single gate: true only when `aiConfigured` accepts the daemon's config. */
  configured: boolean
  /** The model the automation asks for; `''` while unknown or unconfigured. */
  model: string
  /** Reasoning effort to pass through; `''` when unset. */
  reasoning: string
  /** The stored configuration, null while unknown or unreadable. */
  config: AiConfig | null
}

const UNKNOWN: SupportAiGate = {
  loaded: false,
  configured: false,
  model: '',
  reasoning: '',
  config: null,
}

const gates = new Map<string, SupportAiGate>()
const inFlight = new Map<string, Promise<SupportAiGate>>()
const watchers = new Set<string>()
const listeners = new Map<string, Set<(gate: SupportAiGate) => void>>()
let configSubscription: (() => void) | null = null

function describe(config: AiConfig): SupportAiGate {
  return {
    loaded: true,
    configured: aiConfigured(config),
    model: config.model || config.models?.[0] || '',
    reasoning: config.reasoning ?? '',
    config,
  }
}

/**
 * The synchronous answer every gate call site uses. Unknown and unreadable both
 * read as false, so no automation path sends on an unverified configuration.
 */
export function supportAiConfigured(accountId: string): boolean {
  return gates.get(accountId)?.configured === true
}

/** The cached gate for one account; the unknown gate when nothing was read yet. */
export function supportAiGate(accountId: string): SupportAiGate {
  return gates.get(accountId) ?? UNKNOWN
}

function notify(accountId: string, gate: SupportAiGate): void {
  for (const listener of [...(listeners.get(accountId) ?? [])])
    listener(gate)
}

/**
 * Read one account's AI configuration into the cache. Concurrent calls share one
 * request, so a burst of arrivals costs a single round trip. A failed read stores
 * the unknown gate: the automation stays closed rather than guessing (C1.2).
 */
export async function refreshSupportAiConfig(accountId: string): Promise<SupportAiGate> {
  if (!accountId)
    return UNKNOWN
  const running = inFlight.get(accountId)
  if (running)
    return running
  const job = (async (): Promise<SupportAiGate> => {
    try {
      return describe(await wechatApi.getAiConfig(accountId))
    }
    catch {
      // A daemon that cannot answer proves no configuration.
      return UNKNOWN
    }
  })()
    .then((gate) => {
      inFlight.delete(accountId)
      gates.set(accountId, gate)
      notify(accountId, gate)
      return gate
    })
  inFlight.set(accountId, job)
  return job
}

/**
 * Watch one account's configuration: prime the cache now and refresh on every
 * AI-settings write. Returns the disposer; `support-auto` calls it when the
 * account's instance stops.
 */
export function watchSupportAiConfig(accountId: string): () => void {
  if (!accountId)
    return () => {}
  watchers.add(accountId)
  if (!configSubscription) {
    configSubscription = subscribeAiConfigChanged((changed) => {
      if (changed && watchers.has(changed))
        void refreshSupportAiConfig(changed)
    })
  }
  void refreshSupportAiConfig(accountId)
  let released = false
  return () => {
    if (released)
      return
    released = true
    watchers.delete(accountId)
    gates.delete(accountId)
    if (!watchers.size) {
      configSubscription?.()
      configSubscription = null
    }
  }
}

/** Listen for gate changes on one account; used to re-judge waiting messages. */
export function subscribeSupportAiGate(accountId: string, listener: (gate: SupportAiGate) => void): () => void {
  if (!accountId)
    return () => {}
  let bucket = listeners.get(accountId)
  if (!bucket) {
    bucket = new Set<(gate: SupportAiGate) => void>()
    listeners.set(accountId, bucket)
  }
  const target = bucket
  target.add(listener)
  return () => {
    target.delete(listener)
  }
}

/** Forget every cached answer and subscription. Used by tests and teardowns. */
export function resetSupportAiConfig(): void {
  gates.clear()
  inFlight.clear()
  watchers.clear()
  listeners.clear()
  configSubscription?.()
  configSubscription = null
}
