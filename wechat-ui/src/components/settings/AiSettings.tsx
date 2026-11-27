// "AI settings" category: the single place to edit the current WeChat
// account's model provider. AI Chat and AI Support both read this daemon
// configuration; the API key is never shown and an empty key keeps the stored
// one. The category modal shell (close button, overlay, Esc handling) belongs
// to SettingsPanel, so this component only owns the form and its focus trap.

import { useEffect, useRef, useState } from 'react'
import { emitAiConfigChanged } from '../../ai-config-events'
import { wechatApi, type AiConfig, type AiConfigInput } from '../../api'
import { useT } from '../../i18n/useT'
import { useStore } from '../../store/hooks'
import Icon from '../Icon'
import '../../styles/components/ai-chat.css'

const FOCUSABLE = [
  'button:not([disabled])',
  '[href]',
  'input:not([disabled])',
  'select:not([disabled])',
  'textarea:not([disabled])',
  '[tabindex]:not([tabindex="-1"])',
].join(', ')

/** Reasoning-effort choices; the empty value sends no reasoning_effort. */
const REASONING_OPTIONS: Array<{ value: string, label: string }> = [
  { value: '', label: '默认（不发送）' },
  { value: 'minimal', label: 'minimal — 极简' },
  { value: 'low', label: 'low — 低' },
  { value: 'medium', label: 'medium — 中' },
  { value: 'high', label: 'high — 高' },
]

type AiSettingsProps = {
  /** Closes the category modal; the settings directory stays open. */
  onClose: () => void
}

export default function AiSettings({ onClose }: AiSettingsProps) {
  const t = useT()
  const account = useStore(state => state.session.account)
  const selfName = useStore(state => state.session.selfName)

  const [config, setConfig] = useState<AiConfig | null>(null)
  const [loading, setLoading] = useState(false)
  const [loadError, setLoadError] = useState('')
  const [formBaseUrl, setFormBaseUrl] = useState('')
  /** The key is write-only: it is cleared after every read and write. */
  const [formApiKey, setFormApiKey] = useState('')
  const [formModels, setFormModels] = useState<string[]>([])
  const [newModel, setNewModel] = useState('')
  const [formModel, setFormModel] = useState('')
  const [formReasoning, setFormReasoning] = useState('')
  const [saving, setSaving] = useState(false)
  const [pulling, setPulling] = useState(false)
  const [pullNote, setPullNote] = useState('')
  const [notice, setNotice] = useState('')
  const [error, setError] = useState('')

  const formRef = useRef<HTMLDivElement | null>(null)
  // The modal can stay open across an account switch; keep the last account id
  // so we can tell a real switch from a nickname or connection update.
  const loadedAccountRef = useRef<string | null>(null)
  const loadGenerationRef = useRef(0)
  // Re-renders must not re-run the focus effect or pull focus back to the top.
  const closeRef = useRef(onClose)
  closeRef.current = onClose

  function applyConfig(next: AiConfig): void {
    setConfig(next)
    setFormBaseUrl(next.baseUrl ?? '')
    setFormApiKey('')
    setFormModels([...(next.models ?? [])])
    setFormModel(next.model || next.models?.[0] || '')
    setFormReasoning(next.reasoning ?? '')
    setNewModel('')
  }

  /** Reads the config for one account; stale responses are ignored. */
  async function requestConfig(accountId: string): Promise<AiConfig | null> {
    const generation = ++loadGenerationRef.current
    setLoading(true)
    setLoadError('')
    try {
      const next = await wechatApi.getAiConfig(accountId)
      if (generation !== loadGenerationRef.current)
        return null
      return next
    }
    catch {
      if (generation === loadGenerationRef.current)
        setLoadError(t('AI 配置读取失败。'))
      return null
    }
    finally {
      if (generation === loadGenerationRef.current)
        setLoading(false)
    }
  }

  useEffect(() => {
    const id = account?.id
    if (!id) {
      loadedAccountRef.current = null
      setConfig(null)
      setLoading(false)
      setLoadError('')
      return
    }
    const switched = loadedAccountRef.current !== null && loadedAccountRef.current !== id
    loadedAccountRef.current = id
    setNotice('')
    setError('')
    setPullNote('')
    if (switched) {
      // The account changed while the form was open: drop the edits made for
      // the previous account before showing the new account's values.
      setFormBaseUrl('')
      setFormApiKey('')
      setFormModels([])
      setNewModel('')
      setFormModel('')
      setFormReasoning('')
    }
    void requestConfig(id).then((next) => {
      if (!next)
        return
      applyConfig(next)
      if (switched)
        setNotice(t('已切换微信账号，未保存的修改已丢弃。'))
    })
    return () => {
      // Invalidate an in-flight read for the account that just went away.
      loadGenerationRef.current += 1
    }
  }, [account?.id])

  useEffect(() => {
    // Focus starts on the form, Tab stays inside the category modal (including
    // its header close button) and Escape closes only this modal.
    const node = formRef.current
    const frame = window.requestAnimationFrame(() => node?.focus())

    function handleKeyDown(event: KeyboardEvent): void {
      if (event.key === 'Escape') {
        event.preventDefault()
        closeRef.current()
        return
      }
      if (event.key !== 'Tab' || !node)
        return
      const scope = node.closest<HTMLElement>('[role="dialog"]') ?? node
      const focusable = Array.from(scope.querySelectorAll<HTMLElement>(FOCUSABLE))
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
    if (!formModels.includes(name))
      setFormModels(list => [...list, name])
    setFormModel(current => current || name)
    setNewModel('')
  }

  function removeModel(name: string): void {
    const next = formModels.filter(model => model !== name)
    setFormModels(next)
    if (formModel === name)
      setFormModel(next[0] ?? '')
  }

  function buildInput(): AiConfigInput {
    const input: AiConfigInput = {
      baseUrl: formBaseUrl.trim(),
      models: formModels,
      // Keep a current model that is not in the list; the fallback option
      // exists precisely so saving does not silently switch it.
      model: formModel || formModels[0] || '',
      reasoning: formReasoning,
    }
    const apiKey = formApiKey.trim()
    // An empty key leaves the daemon's stored key untouched.
    if (apiKey)
      input.apiKey = apiKey
    return input
  }

  async function saveSettings(): Promise<void> {
    if (!account)
      return
    setSaving(true)
    setError('')
    setNotice('')
    setPullNote('')
    try {
      await wechatApi.saveAiConfig(account.id, buildInput())
      setFormApiKey('')
      setNotice(t('已保存。'))
      // Re-read so the "configured" key label reflects the write.
      const next = await requestConfig(account.id)
      if (next)
        applyConfig(next)
      emitAiConfigChanged(account.id)
    }
    catch (failure) {
      setError((failure as Error).message || String(failure))
    }
    finally {
      setSaving(false)
    }
  }

  async function pullModels(): Promise<void> {
    if (!account)
      return
    // Pulling saves the form first: the provider request needs the stored
    // address and key. The pulled list itself only fills the form and is
    // written only when the reader presses Save.
    setSaving(true)
    setPulling(true)
    setError('')
    setNotice('')
    setPullNote(t('拉取前已按当前表单保存一次（地址、Key、当前模型、思考程度与当时的列表）。拉取结果只进表单，再点「保存」才把新列表写入。'))
    try {
      await wechatApi.saveAiConfig(account.id, buildInput())
      // The first saved step already changed the daemon, even if the provider
      // request that follows fails.
      setFormApiKey('')
      emitAiConfigChanged(account.id)
      const { models } = await wechatApi.refreshAiModels(account.id)
      if (models.length) {
        setFormModels(models)
        if (!formModel || !models.includes(formModel))
          setFormModel(models[0])
        setNotice(t('已拉取 {count} 个模型。', { count: models.length }))
        setPullNote(t('拉取前已按当前表单保存一次；拉取到的新列表尚未保存，再点「保存」才写入。'))
      }
      else {
        setNotice(t('服务未返回模型列表，可手动添加。'))
        setPullNote(t('拉取前那次保存已生效；表单列表仍未保存。'))
      }
    }
    catch (failure) {
      setError((failure as Error).message || String(failure))
      setPullNote('')
    }
    finally {
      setSaving(false)
      setPulling(false)
    }
  }

  function retryLoad(): void {
    if (!account)
      return
    void requestConfig(account.id).then((next) => {
      if (next)
        applyConfig(next)
    })
  }

  const modelOptions = formModel && !formModels.includes(formModel)
    ? [formModel, ...formModels]
    : formModels
  const selectedModel = formModel || formModels[0] || ''

  return (
    <div
      ref={formRef}
      className="ai-settings-form"
      tabIndex={-1}
      aria-label={t('AI 设置')}
    >
      <p className="ai-settings-sub">
        {t('只写入当前微信账号「{name}」', { name: selfName.trim() || t('微信') })}
      </p>

      {loading && <p className="ai-settings-muted">{t('正在读取配置…')}</p>}
      {loadError && (
        <div className="ai-error">
          <Icon name="alert" size={13} />
          <span>{loadError}</span>
          <button type="button" className="ai-settings-link" onClick={retryLoad}>
            {t('重试')}
          </button>
        </div>
      )}

      <label className="ai-field">
        <span>{t('服务地址（OpenAI 兼容 base URL）')}</span>
        <input
          type="text"
          value={formBaseUrl}
          onChange={event => setFormBaseUrl(event.target.value)}
          placeholder="https://api.openai.com/v1"
          autoComplete="off"
          spellCheck={false}
        />
      </label>

      <label className="ai-field">
        <span>
          {'API Key '}
          {config?.keyConfigured ? t('（已配置，留空保持不变）') : ''}
        </span>
        <input
          type="password"
          value={formApiKey}
          onChange={event => setFormApiKey(event.target.value)}
          placeholder={config?.keyConfigured ? '••••••••' : 'sk-…'}
          autoComplete="new-password"
        />
      </label>

      <div className="ai-field">
        <span>{t('模型列表')}</span>
        <div className="ai-model-tags">
          {formModels.map(model => (
            <span key={model} className="ai-model-tag">
              {model}
              <button
                type="button"
                title={t('移除 {name}', { name: model })}
                aria-label={t('移除 {name}', { name: model })}
                onClick={() => removeModel(model)}
              >
                <Icon name="close" size={11} />
              </button>
            </span>
          ))}
          {!formModels.length && (
            <span className="ai-model-empty">{t('暂无模型，可手动添加或从服务拉取')}</span>
          )}
        </div>
        <div className="ai-model-add">
          <input
            type="text"
            value={newModel}
            onChange={event => setNewModel(event.target.value)}
            placeholder={t('添加模型 id，如 gpt-4o-mini')}
            autoComplete="off"
            spellCheck={false}
            onKeyDown={(event) => {
              if (event.key !== 'Enter')
                return
              event.preventDefault()
              addModel()
            }}
          />
          <button type="button" disabled={!newModel.trim()} onClick={addModel}>{t('添加')}</button>
          <button type="button" disabled={saving || !formBaseUrl.trim()} onClick={() => void pullModels()}>
            {pulling ? t('拉取中…') : t('从服务拉取')}
          </button>
        </div>
      </div>

      <label className="ai-field">
        <span>{t('当前模型')}</span>
        <select value={selectedModel} onChange={event => setFormModel(event.target.value)}>
          {modelOptions.length === 0
            ? <option value="">{t('（列表为空）')}</option>
            : modelOptions.map(model => (
              <option key={model} value={model}>
                {formModels.includes(model) ? model : `${model}${t('（不在列表）')}`}
              </option>
            ))}
        </select>
      </label>

      <label className="ai-field">
        <span>{t('思考程度（发送 reasoning_effort；「默认」不发送）')}</span>
        <select value={formReasoning} onChange={event => setFormReasoning(event.target.value)}>
          {REASONING_OPTIONS.map(option => (
            <option key={option.value || 'default'} value={option.value}>{t(option.label)}</option>
          ))}
        </select>
        <em className="ai-settings-muted">{t('AI 对话和 AI 客服共用这个模型，也共用思考程度。')}</em>
      </label>

      {error
        ? (
          <div className="ai-error">
            <Icon name="alert" size={13} />
            <span>{error}</span>
          </div>
        )
        : notice ? <div className="ai-notice">{notice}</div> : null}
      {pullNote && <p className="ai-settings-pull-note">{pullNote}</p>}

      <footer className="ai-settings-foot">
        <button type="button" disabled={saving} onClick={onClose}>{t('取消')}</button>
        <button
          type="button"
          className="ai-primary"
          disabled={saving || !formBaseUrl.trim() || !formModels.length}
          onClick={() => void saveSettings()}
        >
          {saving ? t('保存中…') : t('保存')}
        </button>
      </footer>
    </div>
  )
}