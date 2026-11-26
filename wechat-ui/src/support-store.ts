import { useCallback, useSyncExternalStore } from 'react'
import {
  getSupportSnapshot,
  subscribeSupport,
  type SupportAccountRecord,
} from './support'

/**
 * React binding for the support store. The snapshot keeps the same object
 * reference while the stored bytes are unchanged, which `useSyncExternalStore`
 * requires. Every write dispatches `wx-support-changed`, so mounted views
 * re-read the account they are showing.
 */
export function useSupport(accountId: string): SupportAccountRecord {
  const subscribe = useCallback((listener: () => void) => subscribeSupport(listener), [])
  const getSnapshot = useCallback(() => getSupportSnapshot(accountId), [accountId])
  return useSyncExternalStore(subscribe, getSnapshot, getSnapshot)
}