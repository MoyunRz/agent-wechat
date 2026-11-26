// AI service configuration for the support workbench. The draw reads and writes
// the daemon's per-account AI config (the key is never returned, an empty value
// keeps the stored one) and edits the account-level default prompt in the local
// support store. Prompt edits go through `updateSupportAccount`, so a later
// thread write cannot drop them (R2 verification D1).

import { useEffect, useRef, useState } from 'react'
import { wechatApi, type AiConfig } from '../api'
import { useT } from '../i18n/useT'
import { updateSupportAccount } from '../support'
import Icon from './Icon'

const FOCUSABLE = [
  'button:not([disabled])',
  '[href]',
  'input:not([disabled])',
  'select:not([disabled])',
  'textarea:not([disabled])',
  '[tabindex]:not([tabindex="-1"])',
].join(', ')

const REASONING_OPTIONS: Array<{ value: string, label: string }> = [
  { value: '', label: '默认' },
  { value: 'minimal', label: '极简' },
  { value: 'low', label: '低' },
  { value: 'medium', label: '中' },
  { value: 'high', label: '高' },
]

type SupportConfigDrawerProps = {
  accountId: string
  config: AiConfig | null
  defaultPrompt: string
  loadError: string
  loading: boolean
  onClose: () => void
  onReload: () => void | Promise<void>
  onSaved: () => void | Promise<void>
}

export default function SupportConfigDrawer({
  accountId,
  config,
  defaultPrompt,
  loadError,
  loading,
  onClose,
  onReload,
  onSaved,
}: SupportConfigDrawerProps) {
  const t = useT()
  const dialogRef = useRef<HTMLElement | null>(null)
  // Re-renders must not re-run the focus effect or pull focus back to the top.
  const closeRef = useRef(onClose)
  closeRef.current = onClose
  const [baseUrl, setBaseUrl] = useState(config?.baseUrl ?? '')
  const [apiKey, setApiKey] = useState('')
  const [models, setModels] = useState<string[]>([...(config?.models ?? [])])
  const [newModel, setNewModel] = useState('')
  const [model, setModel] = useState(config?.model || config?.models?.[0] || '')
  const [reasoning, setReasoning] = useState(config?.reasoning ?? '')
  const [prompt, setPrompt] = useState(defaultPrompt)
  const [saving, setSaving] = useState(false)
  const [pulling, setPulling] = useState(false)
  const [error, setError] = useState('')
  const [notice, setNotice] = useState('')

  useEffect(() => {
    // The drawer may mount before the daemon's config read resolves; fill the
    // form when it arrives (and after a save/pull reload).
    if (!config)
      return
    setBaseUrl(config.baseUrl ?? '')
    setModels([...(config.models ?? [])])
    setModel(config.model || config.models?.[0] || '')
    setReasoning(config.reasoning ?? '')
  }, [config])

  useEffect(() => {
    // Focus starts on the drawer itself, Tab wraps inside it and Escape closes
    // it; the caller returns focus to the button that opened the drawer.
    const node = dialogRef.current
    const frame = window.requestAnimationFrame(() => node?.focus())

    function handleKeyDown(event: KeyboardEvent): void {
      if (event.key === 'Escape') {
        event.preventDefault()
        closeRef.current()
        return
      }
      if (event.key !== 'Tab' || !node)
        return
      const focusable = Array.from(node.querySelectorAll<HTMLElement>(FOCUSABLE))
      if (!focusable.length) {
        event.preventDefault()
        node.focus()
        return
      }
      const first = focusable[0]
      const last = focusable[focusable.length - 1]
      const active = document.activeElement
      if (event.shiftKey && (active === first || active === node)) {
        event.preventDefault()
        last.focus()
      }
      else if (!event.shiftKey && active === last) {
        event.preventDefault()
        first.focus()
      }
    }

    document.addEventListener('keydown', handleKeyDown)
    return () => {
      window.cancelAnimationFrame(frame)
      document.removeEventListener('keydown', handleKeyDown)
    }
  }, [])

  function addModel(): void {
    const name = newModel.trim()
    if (!name)
      return
    if (!models.includes(name))
      setModels(list => [...list, name])
    setModel(current => current || name)
    setNewModel('')
  }

  function removeModel(name: string): void {
    const next = models.filter(item => item !== name)
    setModels(next)
    if (model === name)
      setModel(next[0] ?? '')
  }

  function changePrompt(value: string): void {
    setPrompt(value)
    // The account-level prompt is local support state, not daemon AI config.
    updateSupportAccount(accountId, { defaultPrompt: value })
  }

  async function persist(): Promise<boolean> {
    setSaving(true)
    setError('')
    setNotice('')
    try {
      await wechatApi.saveAiConfig(accountId, {
        baseUrl: baseUrl.trim(),
        // An empty key keeps the stored one; the real key is never displayed.
        apiKey: apiKey.trim() || undefined,
        models,
        model: model || models[0] || '',
        reasoning,
      })
      setApiKey('')
      setNotice(t('已保存。'))
      await onSaved()
      return true
    }
    catch (failure) {
      setError((failure as Error).message || t('保存失败，请稍后重试。'))
      return false
    }
    finally {
      setSaving(false)
    }
  }

  async function pullModels(): Promise<void> {
    if (!(await persist()))
      return
    setPulling(true)
    setError('')
    try {
      const { models: pulled } = await wechatApi.refreshAiModels(accountId)
      if (pulled.length) {
        setModels(pulled)
        setModel(current => (current && pulled.includes(current) ? current : pulled[0]))
        setNotice(t('已拉取 {count} 个模型。', { count: pulled.length }))
      }
      else {
        setNotice(t('服务没有返回任何模型。'))
      }
      // Do not reload the daemon config here: pulling only fills the form, and
      // a reload would replace the freshly pulled list with the saved one.
    }
    catch (failure) {
      setError((failure as Error).message || t('拉取模型失败，请稍后重试。'))
    }
    finally {
      setPulling(false)
    }
  }

  const modelOptions = model && !models.includes(model) ? [model, ...models] : models

  return (
    <div
      className="support-drawer-backdrop"
      onMouseDown={(event) => {
        if (event.target === event.currentTarget)
          onClose()
      }}
    >
      <aside
        ref={dialogRef}
        className="support-drawer"
        role="dialog"
        aria-modal="true"
        aria-label={t('AI 服务配置')}
        tabIndex={-1}
      >
        <header className="support-drawer-head">
          <div>
            <strong>{t('AI 服务配置')}</strong>
            <p>{t('配置仅保存在本机，API Key 不会回显。')}</p>
          </div>
          <button type="button" title={t('关闭')} aria-label={t('关闭')} onClick={onClose}>
            <Icon name="close" size={15} />
          </button>
        </header>

        <div className="support-drawer-body scrollbar-thin">
          {loading && <p className="support-config-muted">{t('正在读取配置…')}</p>}
          {loadError && (
            <div className="support-error">
              <Icon name="alert" size={13} />
              <span>{loadError}</span>
              <button type="button" className="support-link-button" onClick={() => void onReload()}>
                {t('重试')}
              </button>
            </div>
          )}

          <label className="support-field">
            <span>{t('服务地址 baseUrl')}</span>
            <input
              type="url"
              value={baseUrl}
              placeholder="https://api.example.com/v1"
              onChange={event => setBaseUrl(event.target.value)}
            />
          </label>

          <label className="support-field">
            <span>{t('API Key')}</span>
            <input
              type="password"
              value={apiKey}
              placeholder={t('留空则保留已保存的 Key')}
              autoComplete="off"
              onChange={event => setApiKey(event.target.value)}
            />
          </label>

          <div className="support-field">
            <span>{t('模型')}</span>
            <div className="support-model-row">
              <select
                value={model}
                aria-label={t('选择模型')}
                onChange={event => setModel(event.target.value)}
              >
                {modelOptions.length === 0 && <option value="">{t('尚未添加模型')}</option>}
                {modelOptions.map(name => <option key={name} value={name}>{name}</option>)}
              </select>
              <button type="button" disabled={pulling || saving} onClick={() => void pullModels()}>
                {pulling ? t('拉取中…') : t('拉取模型')}
              </button>
            </div>
            <div className="support-model-add">
              <input
                type="text"
                value={newModel}
                placeholder={t('手动添加模型名')}
                onChange={event => setNewModel(event.target.value)}
                onKeyDown={(event) => {
                  if (event.key === 'Enter') {
                    event.preventDefault()
                    addModel()
                  }
                }}
              />
              <button type="button" onClick={addModel}>{t('添加')}</button>
            </div>
            {models.length > 0 && (
              <ul className="support-model-list">
                {models.map(name => (
                  <li key={name}>
                    <span>{name}</span>
                    <button type="button" title={t('移除模型')} aria-label={t('移除模型')} onClick={() => removeModel(name)}>
                      <Icon name="close" size={12} />
                    </button>
                  </li>
                ))}
              </ul>
            )}
          </div>

          <label className="support-field">
            <span>{t('思考程度 reasoning')}</span>
            <select value={reasoning} onChange={event => setReasoning(event.target.value)}>
              {REASONING_OPTIONS.map(option => (
                <option key={option.value || 'default'} value={option.value}>{t(option.label)}</option>
              ))}
            </select>
          </label>

          <label className="support-field">
            <span>{t('账号默认提示词')}</span>
            <textarea
              rows={5}
              value={prompt}
              placeholder={t('留空则使用内置提示词')}
              onChange={event => changePrompt(event.target.value)}
            />
            <em className="support-config-muted">{t('所有客服会话共用；会话可在草稿区单独覆盖。')}</em>
          </label>

          {error && (
            <div className="support-error">
              <Icon name="alert" size={13} />
              <span>{error}</span>
            </div>
          )}
          {notice && <p className="support-notice">{notice}</p>}
        </div>

        <footer className="support-drawer-actions">
          <button type="button" className="support-action" onClick={onClose}>{t('关闭')}</button>
          <button
            type="button"
            className="support-action primary"
            disabled={saving}
            onClick={() => void persist()}
          >
            {saving ? t('保存中…') : t('保存配置')}
          </button>
        </footer>
      </aside>
    </div>
  )
}