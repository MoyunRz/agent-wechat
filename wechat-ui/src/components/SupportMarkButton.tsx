// Chat-header entry that adds or removes a conversation from the AI support
// workbench. The button is hidden for groups, system chats and the account
// itself; both directions ask for confirmation first.

import { useRef, useState } from 'react'
import type { AccountSummary, Thread } from '../types'
import { useT } from '../i18n/useT'
import {
  markThread,
  removeSupportThread,
  supportEligible,
  updateSupportThread,
} from '../support'
import { useSupport } from '../support-store'
import { clearHumanMessage } from '../support-human-at'
import Icon from './Icon'
import SupportConfirmDialog from './SupportConfirmDialog'

type SupportMarkButtonProps = {
  account: AccountSummary
  thread: Thread
}

export default function SupportMarkButton({ account, thread }: SupportMarkButtonProps) {
  const t = useT()
  const support = useSupport(account.id)
  const [open, setOpen] = useState(false)
  const buttonRef = useRef<HTMLButtonElement | null>(null)

  const eligible = supportEligible(thread, account)
  const record = support.threads[thread.id]
  const marked = record?.marked === true

  if (!eligible)
    return null

  function closeDialog(): void {
    setOpen(false)
    window.requestAnimationFrame(() => buttonRef.current?.focus())
  }

  function confirm(): void {
    if (marked) {
      clearHumanMessage(account.id, thread.id)
      removeSupportThread(account.id, thread.id)
    }
    else
      updateSupportThread(account.id, thread.id, markThread(record ?? null, thread.id))
    closeDialog()
  }

  return (
    <>
      <button
        ref={buttonRef}
        type="button"
        className={`support-mark-button${marked ? ' danger' : ''}`}
        title={marked ? t('取消客服标记') : t('标记为客服')}
        aria-haspopup="dialog"
        onClick={() => setOpen(true)}
      >
        <Icon name="headset" size={14} />
        <span>{marked ? t('取消标记') : t('标记为客服')}</span>
      </button>

      <SupportConfirmDialog
        open={open}
        title={marked ? t('取消客服标记？') : t('标记为客服会话？')}
        description={marked
          ? t('该会话将移出 AI 客服工作台，模式、草稿和提示词覆盖会被清空。聊天记录不受影响。')
          : t('该会话会加入 AI 客服工作台，标记仅保存在本机，不影响聊天记录。')}
        confirmLabel={marked ? t('取消标记') : t('标记为客服')}
        danger={marked}
        onCancel={closeDialog}
        onConfirm={confirm}
      />
    </>
  )
}