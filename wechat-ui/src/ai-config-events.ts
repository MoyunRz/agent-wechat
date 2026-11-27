// Account-level notification that the AI configuration was written. AI Chat
// and AI Support subscribe so a save in one place is picked up by the other
// without a full page reload. This is deliberately separate from the support
// message bus, which means "a conversation has a new message".

type Listener = (accountId: string) => void

const listeners = new Set<Listener>()

/** Adds a listener; returns the disposer. */
export function subscribeAiConfigChanged(listener: Listener): () => void {
  listeners.add(listener)
  return () => { listeners.delete(listener) }
}

/** Notifies every listener about one account's configuration write. */
export function emitAiConfigChanged(accountId: string): void {
  if (!accountId)
    return
  for (const listener of listeners)
    listener(accountId)
}