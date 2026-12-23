//! AI assistant chat and per-account AI configuration settings.

use super::*;
use gpui_kit::component::label::Label;
use std::{
    path::PathBuf,
    sync::atomic::AtomicU64,
    time::{SystemTime, UNIX_EPOCH},
};

const NEW_SESSION_TITLE: &str = "New chat";
const AI_SESSION_STORE_PREFIX: &str = "gpui-ai-chats-";
const REASONING_OPTIONS: [(&str, &str); 5] = [
    ("", "Default"),
    ("minimal", "Minimal"),
    ("low", "Low"),
    ("medium", "Medium"),
    ("high", "High"),
];

enum AiStreamMsg {
    Delta(String),
    Done(anyhow::Result<String>),
}

static SESSION_COUNTER: AtomicU64 = AtomicU64::new(0);

fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or_default()
}

fn safe_account_name(account: &str) -> String {
    let mut out = String::new();
    for byte in account.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("_{byte:02x}"));
        }
    }
    if out.is_empty() {
        "default".into()
    } else {
        out
    }
}

fn ai_store_path(account: &str) -> Option<PathBuf> {
    let base = dirs::data_local_dir()?.join("io.github.thisnick.agent-wechat");
    Some(base.join(format!(
        "{AI_SESSION_STORE_PREFIX}{}.json",
        safe_account_name(account)
    )))
}

pub(super) fn read_ai_store(account: &str) -> AiStore {
    let Some(path) = ai_store_path(account) else {
        return AiStore::default();
    };
    let Ok(bytes) = std::fs::read(&path) else {
        return AiStore::default();
    };
    serde_json::from_slice(&bytes).unwrap_or_default()
}

fn write_ai_store(account: &str, store: &AiStore) {
    let Some(path) = ai_store_path(account) else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(bytes) = serde_json::to_vec_pretty(store) {
        let _ = std::fs::write(path, bytes);
    }
}

pub(super) fn new_session() -> AiSession {
    let now = now_millis();
    let counter = SESSION_COUNTER.fetch_add(1, Ordering::Relaxed);
    AiSession {
        id: format!("s-{now:x}-{counter:x}"),
        title: NEW_SESSION_TITLE.to_owned(),
        created_at: now,
        updated_at: now,
        messages: Vec::new(),
    }
}

impl ChatView {
    /// Applies config/form values queued by background loads to `InputState`s
    /// (which need a window) during the next render.
    pub(super) fn sync_pending_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.ai_inputs_sync_pending {
            return;
        }
        self.ai_inputs_sync_pending = false;
        let base_url = self
            .ai_config
            .as_ref()
            .map(|config| config.base_url.clone())
            .unwrap_or_default();
        let model = self
            .ai_config
            .as_ref()
            .map(|config| config.model.clone())
            .unwrap_or_default();
        self.ai_base_url_input.update(cx, |state, cx| {
            state.set_value(base_url, window, cx);
        });
        self.ai_api_key_input.update(cx, |state, cx| {
            state.set_value("", window, cx);
        });
        self.ai_model_input.update(cx, |state, cx| {
            state.set_value(model, window, cx);
        });
        self.ai_new_model_input.update(cx, |state, cx| {
            state.set_value("", window, cx);
        });
    }

    fn persist_ai_sessions(&self) {
        let Some(account) = self.ai_loaded_account.as_deref() else {
            return;
        };
        write_ai_store(
            account,
            &AiStore {
                sessions: self.ai_sessions.clone(),
                archived: self.ai_archived.clone(),
                active_id: self.ai_active_id.clone(),
            },
        );
    }

    fn apply_ai_config(&mut self, mut config: AiConfig) {
        if config.model.trim().is_empty() {
            config.model = config.models.first().cloned().unwrap_or_default();
        }
        self.ai_form_models = config.models.clone();
        self.ai_form_reasoning = config.reasoning.clone();
        self.ai_config = Some(config.clone());
        self.ai_config_error = None;
        self.ai_inputs_sync_pending = true;
        // Keep the support automation's cached AI gate in step with settings.
        if let Some(account) = self.state.account.clone() {
            self.support.ai_config = Some(config.clone());
            self.support.ai_config_status = super::support_ui::AiConfigStatus::Ready;
            self.support.gates.refresh(&account, Some(&config));
            if let Some(automation) = &self.support.automation {
                automation
                    .send(wechat_hub_client::support::lifecycle::SupportCommand::AiConfigChanged);
            }
        }
    }

    pub(super) fn ensure_ai_config(&mut self, force: bool, cx: &mut Context<Self>) {
        if !force && (self.ai_config.is_some() || self.ai_config_loading) {
            return;
        }
        let (Some(hub), Some(account)) = (self.hub.clone(), self.state.account.clone()) else {
            self.ai_config_error = Some("No account selected".into());
            return;
        };
        if !self.state.is_signed_in() {
            self.ai_config_error = Some("Sign in before configuring AI".into());
            return;
        }
        self.ai_config_seq = self.ai_config_seq.wrapping_add(1);
        let seq = self.ai_config_seq;
        self.ai_config_loading = true;
        self.ai_config_error = None;
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { hub.get_ai_config(&account) })
                .await;
            let _ = this.update_in(cx, |this, _window, cx| {
                if seq != this.ai_config_seq {
                    return;
                }
                this.ai_config_loading = false;
                match result {
                    Ok(config) => {
                        this.trace(serde_json::json!({
                            "event": "ai.config.load",
                            "baseUrl": config.base_url,
                            "models": config.models.len(),
                            "model": config.model,
                            "reasoning": config.reasoning,
                            "keyConfigured": config.key_configured,
                        }));
                        this.apply_ai_config(config);
                    }
                    Err(error) => {
                        this.trace(serde_json::json!({
                            "event": "ai.config.error",
                            "error": format!("{error:#}"),
                        }));
                        this.ai_config_error = Some(format!("Could not read AI config: {error:#}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn ai_build_input(&self, cx: &App) -> AiConfigInput {
        let base_url = self.ai_base_url_input.read(cx).value().trim().to_owned();
        let api_key = self.ai_api_key_input.read(cx).value().trim().to_owned();
        let model = self.ai_model_input.read(cx).value().trim().to_owned();
        let model = if model.is_empty() {
            self.ai_form_models.first().cloned().unwrap_or_default()
        } else {
            model
        };
        AiConfigInput {
            base_url,
            api_key: (!api_key.is_empty()).then_some(api_key),
            models: self.ai_form_models.clone(),
            model,
            reasoning: Some(self.ai_form_reasoning.clone()),
        }
    }

    fn save_ai_settings(&mut self, cx: &mut Context<Self>) {
        if self.ai_saving {
            return;
        }
        let (Some(hub), Some(account)) = (self.hub.clone(), self.state.account.clone()) else {
            self.ai_form_error = Some("No account selected".into());
            cx.notify();
            return;
        };
        if !self.state.is_signed_in() {
            self.ai_form_error = Some("Sign in before saving AI settings".into());
            cx.notify();
            return;
        }
        let input = self.ai_build_input(cx);
        if input.base_url.is_empty() {
            self.ai_form_error = Some("Service base URL is required".into());
            cx.notify();
            return;
        }
        if input.models.is_empty() {
            self.ai_form_error = Some("Add at least one model ID".into());
            cx.notify();
            return;
        }
        self.ai_saving = true;
        self.ai_form_error = None;
        self.ai_notice = None;
        self.ai_pull_note = None;
        self.trace(serde_json::json!({
            "event": "ai.config.save.request",
            "baseUrl": input.base_url,
            "models": input.models.len(),
            "model": input.model,
            "reasoning": input.reasoning,
            "hasApiKey": input.api_key.is_some(),
        }));
        cx.spawn(async move |this, cx| {
            let input_for_bg = input.clone();
            let result = cx
                .background_spawn(async move { hub.save_ai_config(&account, &input_for_bg) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.ai_saving = false;
                match result {
                    Ok(_) => {
                        self_clear_input(&this.ai_api_key_input, window, cx);
                        this.ai_form_error = None;
                        this.ai_notice = Some("Saved.".into());
                        this.trace(serde_json::json!({
                            "event": "ai.config.save",
                            "baseUrl": input.base_url,
                            "models": input.models.len(),
                            "model": input.model,
                            "reasoning": input.reasoning,
                            "hasApiKey": input.api_key.is_some(),
                        }));
                        this.ensure_ai_config(true, cx);
                    }
                    Err(error) => {
                        this.trace(serde_json::json!({
                            "event": "ai.config.save.error",
                            "error": format!("{error:#}"),
                        }));
                        this.ai_form_error = Some(format!("Save failed: {error:#}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn pull_ai_models(&mut self, cx: &mut Context<Self>) {
        if self.ai_saving || self.ai_pulling {
            return;
        }
        let (Some(hub), Some(account)) = (self.hub.clone(), self.state.account.clone()) else {
            self.ai_form_error = Some("No account selected".into());
            cx.notify();
            return;
        };
        let input = self.ai_build_input(cx);
        if input.base_url.is_empty() {
            self.ai_form_error = Some("Service base URL is required".into());
            cx.notify();
            return;
        }
        self.ai_saving = true;
        self.ai_pulling = true;
        self.ai_form_error = None;
        self.ai_notice = None;
        self.ai_pull_note = Some(
            "Saved the current form once before fetching; pulled models are only written when you press Save."
                .into(),
        );
        cx.spawn(async move |this, cx| {
            let hub_bg = hub.clone();
            let account_bg = account.clone();
            let input_bg = input.clone();
            let result = cx
                .background_spawn(async move {
                    hub_bg.save_ai_config(&account_bg, &input_bg)?;
                    hub.refresh_ai_models(&account)
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.ai_saving = false;
                this.ai_pulling = false;
                match result {
                    Ok(response) => {
                        self_clear_input(&this.ai_api_key_input, window, cx);
                        if let Some(config) = this.ai_config.as_mut() {
                            config.base_url = input.base_url.clone();
                            config.key_configured = true;
                            config.models = input.models.clone();
                            config.model = input.model.clone();
                            config.reasoning = input.reasoning.clone().unwrap_or_default();
                        }
                        this.trace(serde_json::json!({
                            "event": "ai.models.refresh",
                            "models": response.models.len(),
                        }));
                        if !response.models.is_empty() {
                            this.ai_form_models = response.models.clone();
                            let current = this.ai_model_input.read(cx).value().trim().to_owned();
                            if current.is_empty() || !response.models.contains(&current) {
                                let first = response.models[0].clone();
                                this.ai_model_input.update(cx, |state, cx| {
                                    state.set_value(first, window, cx);
                                });
                            }
                            this.ai_notice = Some(format!(
                                "Pulled {} models. Press Save to store the new list.",
                                response.models.len()
                            ));
                            this.ai_pull_note = Some(
                                "The save before fetching took effect; the pulled list is not stored until you press Save."
                                    .into(),
                            );
                        } else {
                            this.ai_notice =
                                Some("The service returned no models; add one manually.".into());
                            this.ai_pull_note = Some(
                                "The save before fetching took effect; the form list is still unsaved."
                                    .into(),
                            );
                        }
                    }
                    Err(error) => {
                        self_clear_input(&this.ai_api_key_input, window, cx);
                        this.ai_pull_note = None;
                        this.trace(serde_json::json!({
                            "event": "ai.models.refresh.error",
                            "error": format!("{error:#}"),
                        }));
                        this.ai_form_error = Some(format!("Pull failed: {error:#}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn add_ai_model(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.ai_new_model_input.read(cx).value().trim().to_owned();
        if name.is_empty() {
            return;
        }
        if !self.ai_form_models.contains(&name) {
            self.ai_form_models.push(name.clone());
        }
        if self.ai_model_input.read(cx).value().trim().is_empty() {
            self.ai_model_input.update(cx, |state, cx| {
                state.set_value(name, window, cx);
            });
        }
        self.ai_new_model_input.update(cx, |state, cx| {
            state.set_value("", window, cx);
        });
        cx.notify();
    }

    fn remove_ai_model(&mut self, model: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.ai_form_models.retain(|item| item != model);
        if self.ai_model_input.read(cx).value().trim() == model {
            let next = self.ai_form_models.first().cloned().unwrap_or_default();
            self.ai_model_input.update(cx, |state, cx| {
                state.set_value(next, window, cx);
            });
        }
        cx.notify();
    }

    fn set_ai_form_reasoning(&mut self, reasoning: &str, cx: &mut Context<Self>) {
        self.ai_form_reasoning = reasoning.to_owned();
        cx.notify();
    }

    fn ai_selected_model(&self) -> String {
        self.ai_config
            .as_ref()
            .map(|config| config.model.clone())
            .filter(|model| !model.trim().is_empty())
            .unwrap_or_else(|| self.ai_form_models.first().cloned().unwrap_or_default())
    }

    fn ai_configured(&self) -> bool {
        let Some(config) = self.ai_config.as_ref() else {
            return false;
        };
        !config.base_url.trim().is_empty()
            && config.key_configured
            && !self.ai_selected_model().trim().is_empty()
    }

    fn persist_ai_choice(&mut self, cx: &mut Context<Self>) {
        let (Some(hub), Some(account), Some(config)) = (
            self.hub.clone(),
            self.state.account.clone(),
            self.ai_config.clone(),
        ) else {
            return;
        };
        if config.base_url.trim().is_empty() || !config.key_configured {
            return;
        }
        let input = AiConfigInput {
            base_url: config.base_url.clone(),
            api_key: None,
            models: config.models.clone(),
            model: config.model.clone(),
            reasoning: Some(config.reasoning.clone()),
        };
        cx.spawn(async move |this, cx| {
            let input_bg = input.clone();
            let result = cx
                .background_spawn(async move { hub.save_ai_config(&account, &input_bg) })
                .await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(_) => {
                        this.trace(serde_json::json!({
                            "event": "ai.config.select",
                            "model": input.model,
                            "reasoning": input.reasoning,
                        }));
                    }
                    Err(error) => {
                        this.trace(serde_json::json!({
                            "event": "ai.config.select.error",
                            "error": format!("{error:#}"),
                        }));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn select_ai_model(&mut self, model: &str, cx: &mut Context<Self>) {
        let Some(config) = self.ai_config.as_mut() else {
            return;
        };
        config.model = model.to_owned();
        self.persist_ai_choice(cx);
        cx.notify();
    }

    fn select_ai_reasoning(&mut self, reasoning: &str, cx: &mut Context<Self>) {
        let Some(config) = self.ai_config.as_mut() else {
            return;
        };
        config.reasoning = reasoning.to_owned();
        self.persist_ai_choice(cx);
        cx.notify();
    }

    fn new_ai_session(&mut self, cx: &mut Context<Self>) {
        if self.ai_streaming {
            return;
        }
        if self
            .ai_active_id
            .as_deref()
            .and_then(|id| self.ai_sessions.iter().find(|session| session.id == id))
            .is_some_and(|session| session.messages.is_empty())
        {
            return;
        }
        let session = new_session();
        let id = session.id.clone();
        self.ai_sessions.insert(0, session);
        self.ai_active_id = Some(id);
        self.ai_error = None;
        self.persist_ai_sessions();
        self.trace(serde_json::json!({ "event": "ai.session.new" }));
        cx.notify();
    }

    fn select_ai_session(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.ai_streaming {
            return;
        }
        self.ai_active_id = Some(id.to_owned());
        self.ai_error = None;
        cx.notify();
    }

    fn archive_ai_session(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.ai_streaming {
            return;
        }
        let Some(index) = self.ai_sessions.iter().position(|session| session.id == id) else {
            return;
        };
        let session = self.ai_sessions.remove(index);
        let was_active = self.ai_active_id.as_deref() == Some(id);
        self.ai_archived.insert(0, session);
        if was_active {
            if self.ai_sessions.is_empty() {
                self.ai_sessions.push(new_session());
            }
            self.ai_active_id = self.ai_sessions.first().map(|session| session.id.clone());
        }
        self.persist_ai_sessions();
        self.trace(serde_json::json!({ "event": "ai.session.archive", "id": id }));
        cx.notify();
    }

    fn restore_ai_session(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.ai_streaming {
            return;
        }
        let Some(index) = self.ai_archived.iter().position(|session| session.id == id) else {
            return;
        };
        let session = self.ai_archived.remove(index);
        self.ai_active_id = Some(session.id.clone());
        self.ai_sessions.insert(0, session);
        self.persist_ai_sessions();
        self.trace(serde_json::json!({ "event": "ai.session.restore", "id": id }));
        cx.notify();
    }

    fn delete_ai_session(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.ai_streaming {
            return;
        }
        if let Some(index) = self.ai_sessions.iter().position(|session| session.id == id) {
            self.ai_sessions.remove(index);
            if self.ai_sessions.is_empty() {
                self.ai_sessions.push(new_session());
            }
            if self.ai_active_id.as_deref() == Some(id) {
                self.ai_active_id = self.ai_sessions.first().map(|session| session.id.clone());
            }
        } else {
            self.ai_archived.retain(|session| session.id != id);
        }
        self.persist_ai_sessions();
        self.trace(serde_json::json!({ "event": "ai.session.delete", "id": id }));
        cx.notify();
    }

    fn clear_ai_active_session(&mut self, cx: &mut Context<Self>) {
        if self.ai_streaming {
            return;
        }
        let Some(id) = self.ai_active_id.clone() else {
            return;
        };
        if let Some(session) = self.ai_sessions.iter_mut().find(|session| session.id == id) {
            session.messages.clear();
            session.title = NEW_SESSION_TITLE.to_owned();
            session.updated_at = now_millis();
        }
        self.ai_error = None;
        self.persist_ai_sessions();
        self.trace(serde_json::json!({ "event": "ai.session.clear", "id": id }));
        cx.notify();
    }

    fn stop_ai_stream(&mut self, cx: &mut Context<Self>) {
        if !self.ai_streaming {
            return;
        }
        self.ai_stream_stop.store(true, Ordering::Relaxed);
        self.ai_seq = self.ai_seq.wrapping_add(1);
        self.ai_streaming = false;
        let Some(session_id) = self.ai_active_id.clone() else {
            cx.notify();
            return;
        };
        let mut stopped_content = None;
        if let Some(session) = self
            .ai_sessions
            .iter_mut()
            .find(|session| session.id == session_id)
        {
            if let Some(message) = session.messages.last_mut()
                && message.role == "assistant"
                && message.pending
            {
                if message.content.is_empty() {
                    message.content = "(stopped)".into();
                } else {
                    message.content.push_str("\n(stopped)");
                }
                message.pending = false;
                message.failed = false;
                stopped_content = Some(message.content.clone());
            }
            session.updated_at = now_millis();
        }
        self.persist_ai_sessions();
        self.trace(serde_json::json!({
            "event": "ai.chat.stopped",
            "id": session_id,
            "content": stopped_content,
        }));
        cx.notify();
    }

    fn update_ai_reply(&mut self, session_id: &str, reply_index: usize, content: &str) {
        if let Some(session) = self
            .ai_sessions
            .iter_mut()
            .find(|session| session.id == session_id)
        {
            if let Some(message) = session.messages.get_mut(reply_index) {
                message.content = content.to_owned();
                message.pending = true;
                message.failed = false;
            }
            session.updated_at = now_millis();
        }
    }

    fn finish_ai_reply(
        &mut self,
        session_id: &str,
        reply_index: usize,
        result: Result<String, String>,
        partial: &str,
    ) {
        let Some(session) = self
            .ai_sessions
            .iter_mut()
            .find(|session| session.id == session_id)
        else {
            return;
        };
        session.updated_at = now_millis();
        match result {
            Ok(_) => {
                let mut remove = false;
                if let Some(message) = session.messages.get_mut(reply_index) {
                    message.content = partial.to_owned();
                    message.pending = false;
                    message.failed = false;
                    remove = partial.is_empty();
                }
                if remove && reply_index < session.messages.len() {
                    session.messages.remove(reply_index);
                }
            }
            Err(error) => {
                if let Some(message) = session.messages.get_mut(reply_index) {
                    if message.content.is_empty() {
                        message.content = error.clone();
                    }
                    message.pending = false;
                    message.failed = true;
                }
            }
        }
    }

    pub(super) fn send_ai_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.ai_streaming {
            return;
        }
        let text = self.ai_draft.read(cx).value().trim().to_owned();
        if text.is_empty() {
            return;
        }
        let (Some(hub), Some(account)) = (self.hub.clone(), self.state.account.clone()) else {
            self.ai_error = Some("Sign in to chat with AI".into());
            cx.notify();
            return;
        };
        let model = self.ai_selected_model();
        if !self.ai_configured() {
            self.ai_error = Some(
                "Configure the AI service address, API key and model in Settings → AI settings first."
                    .into(),
            );
            self.trace(serde_json::json!({
                "event": "ai.chat.blocked",
                "reason": "not_configured",
            }));
            cx.notify();
            return;
        }
        if self.ai_active_id.is_none() {
            let session = new_session();
            self.ai_active_id = Some(session.id.clone());
            self.ai_sessions.insert(0, session);
        }
        let session_id = self.ai_active_id.clone().expect("session selected");
        let session_index = self
            .ai_sessions
            .iter()
            .position(|session| session.id == session_id)
            .unwrap_or(0);
        let session = &mut self.ai_sessions[session_index];
        if session.title == NEW_SESSION_TITLE {
            session.title = text.chars().take(24).collect();
        }
        session.messages.push(AiMessage {
            role: "user".into(),
            content: text.clone(),
            pending: false,
            failed: false,
        });
        session.messages.push(AiMessage {
            role: "assistant".into(),
            content: String::new(),
            pending: true,
            failed: false,
        });
        let reply_index = session.messages.len() - 1;
        session.updated_at = now_millis();
        let history: Vec<serde_json::Value> = session
            .messages
            .iter()
            .filter(|message| !message.pending && !message.content.trim().is_empty())
            .map(|message| {
                serde_json::json!({
                    "role": message.role,
                    "content": message.content,
                })
            })
            .collect();
        let session = self.ai_sessions.remove(session_index);
        self.ai_sessions.insert(0, session);
        self.ai_draft.update(cx, |state, cx| {
            state.set_value("", window, cx);
        });
        self.ai_streaming = true;
        self.ai_stream_stop.store(false, Ordering::Relaxed);
        self.ai_seq = self.ai_seq.wrapping_add(1);
        let seq = self.ai_seq;
        let stop = self.ai_stream_stop.clone();
        self.ai_error = None;
        self.persist_ai_sessions();
        let reasoning = self
            .ai_config
            .as_ref()
            .map(|config| config.reasoning.clone())
            .unwrap_or_default();
        let mut body = serde_json::json!({
            "model": model,
            "messages": history,
            "stream": true,
        });
        if !reasoning.is_empty() {
            body["reasoning_effort"] = serde_json::Value::String(reasoning.clone());
        }
        self.trace(serde_json::json!({
            "event": "ai.chat.request",
            "session": session_id,
            "model": model,
            "reasoning": reasoning,
            "messages": history.len(),
        }));

        let (sender, receiver) = channel::unbounded::<AiStreamMsg>();
        let hub_bg = hub.clone();
        let account_bg = account.clone();
        let body_bg = body.clone();
        std::thread::spawn(move || {
            let result = hub_bg.stream_ai_chat(&account_bg, &body_bg, |delta| {
                let _ = sender.try_send(AiStreamMsg::Delta(delta.to_owned()));
            });
            let _ = sender.send_blocking(AiStreamMsg::Done(result));
        });

        cx.spawn(async move |this, cx| {
            let mut partial = String::new();
            loop {
                let Ok(message) = receiver.recv().await else {
                    break;
                };
                let stop_now = stop.load(Ordering::Relaxed);
                if stop_now {
                    break;
                }
                let mut finished = false;
                let alive = this.update(cx, |this, cx| {
                    if seq != this.ai_seq {
                        return false;
                    }
                    match message {
                        AiStreamMsg::Delta(delta) => {
                            partial.push_str(&delta);
                            this.update_ai_reply(&session_id, reply_index, &partial);
                            cx.notify();
                            true
                        }
                        AiStreamMsg::Done(result) => {
                            finished = true;
                            this.ai_streaming = false;
                            match &result {
                                Ok(_) => {
                                    this.trace(serde_json::json!({
                                        "event": "ai.chat.result",
                                        "session": session_id,
                                        "model": model,
                                        "content": partial,
                                    }));
                                    this.finish_ai_reply(
                                        &session_id,
                                        reply_index,
                                        Ok(partial.clone()),
                                        &partial,
                                    );
                                }
                                Err(error) => {
                                    let detail = format!("{error:#}");
                                    this.trace(serde_json::json!({
                                        "event": "ai.chat.error",
                                        "session": session_id,
                                        "model": model,
                                        "error": detail,
                                        "partial": partial,
                                    }));
                                    this.ai_error = Some(detail.clone());
                                    this.finish_ai_reply(
                                        &session_id,
                                        reply_index,
                                        Err(detail),
                                        &partial,
                                    );
                                }
                            }
                            this.persist_ai_sessions();
                            cx.notify();
                            false
                        }
                    }
                });
                if !alive.unwrap_or(false) || finished {
                    break;
                }
            }
        })
        .detach();
    }

    pub(super) fn render_ai(&mut self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = cx.theme().colors;
        let ready = self.ai_configured();
        let model = self.ai_selected_model();
        let streaming = self.ai_streaming;
        let sessions = self.ai_sessions.clone();
        let archived = self.ai_archived.clone();
        let active_id = self.ai_active_id.clone();
        let active_messages = active_id
            .as_deref()
            .and_then(|id| sessions.iter().find(|session| session.id == id))
            .map(|session| session.messages.clone())
            .unwrap_or_default();
        let error = self.ai_error.clone();
        let config = self.ai_config.clone();
        let reasoning = config
            .as_ref()
            .map(|config| config.reasoning.clone())
            .unwrap_or_default();

        let sidebar = div()
            .w(px(240.))
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .border_r_1()
            .border_color(colors.border)
            .overflow_y_scrollbar()
            .child(
                Button::new("ai-new-session")
                    .label("New chat")
                    .on_click(cx.listener(|this, _, _, cx| this.new_ai_session(cx))),
            )
            .children(sessions.iter().map(|session| {
                let id = session.id.clone();
                let selected = active_id.as_deref() == Some(id.as_str());
                let select_id = id.clone();
                let archive_id = id.clone();
                let delete_id = id.clone();
                div()
                    .id(SharedString::from(format!("ai-session-{id}")))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .p_2()
                    .rounded_md()
                    .when(selected, |this| this.bg(colors.muted))
                    .child(
                        Button::new(SharedString::from(format!("ai-session-open-{id}")))
                            .label(session.title.clone())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.select_ai_session(&select_id, cx)
                            })),
                    )
                    .child(
                        h_flex()
                            .gap_1()
                            .child(
                                Button::new(SharedString::from(format!("ai-session-archive-{id}")))
                                    .label("Archive")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.archive_ai_session(&archive_id, cx)
                                    })),
                            )
                            .when(sessions.len() > 1, |this| {
                                this.child(
                                    Button::new(SharedString::from(format!(
                                        "ai-session-delete-{id}"
                                    )))
                                    .label("Delete")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.delete_ai_session(&delete_id, cx)
                                    })),
                                )
                            }),
                    )
            }))
            .when(!archived.is_empty(), |this| {
                this.child(
                    div()
                        .mt_2()
                        .text_xs()
                        .text_color(colors.muted_foreground)
                        .child(Label::new(format!("Archived · {}", archived.len()))),
                )
                .children(archived.into_iter().map(|session| {
                    let id = session.id.clone();
                    let restore_id = id.clone();
                    let delete_id = id.clone();
                    h_flex()
                        .justify_between()
                        .gap_2()
                        .child(div().text_sm().child(Label::new(session.title.clone())))
                        .child(
                            h_flex()
                                .gap_1()
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "ai-archived-restore-{id}"
                                    )))
                                    .label("Restore")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.restore_ai_session(&restore_id, cx)
                                    })),
                                )
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "ai-archived-delete-{id}"
                                    )))
                                    .label("Delete")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.delete_ai_session(&delete_id, cx)
                                    })),
                                ),
                        )
                }))
            });

        let mut model_buttons = div().flex().flex_wrap().gap_1();
        let mut reasoning_buttons = div().flex().flex_wrap().gap_1();
        if let Some(config) = config.as_ref() {
            for item in config.models.clone() {
                let item_bg = item.clone();
                model_buttons = model_buttons.child(
                    Button::new(SharedString::from(format!("ai-model-{item}")))
                        .label(if item == model {
                            format!("✓ {item}")
                        } else {
                            item.clone()
                        })
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.select_ai_model(&item_bg, cx)),
                        ),
                );
            }
        }
        for (value, label) in REASONING_OPTIONS {
            let value_owned = value.to_owned();
            reasoning_buttons = reasoning_buttons.child(
                Button::new(SharedString::from(format!("ai-reasoning-{value}")))
                    .label(if reasoning == value {
                        format!("✓ {label}")
                    } else {
                        label.to_owned()
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.select_ai_reasoning(&value_owned, cx)
                    })),
            );
        }

        let header_status = if !ready {
            "AI service is not configured".to_owned()
        } else {
            format!("Model: {model}")
        };
        let mut list = div()
            .id("ai-message-list")
            .flex_1()
            .min_h(px(0.))
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .overflow_y_scrollbar();
        if active_messages.is_empty() {
            list = list.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_3()
                    .text_color(colors.muted_foreground)
                    .child(Label::new("Start a new conversation with the AI assistant."))
                    .child(Label::new(
                        "Configure an OpenAI-compatible base URL, API key and model in Settings → AI settings first.",
                    ))
                    .child(
                        Button::new("ai-open-settings-empty")
                            .label("Open AI settings")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.open_ai_settings(cx)
                            })),
                    ),
            );
        }
        for (index, message) in active_messages.into_iter().enumerate() {
            let assistant = message.role == "assistant";
            let content = if message.pending && message.content.is_empty() {
                "Thinking…".to_owned()
            } else {
                message.content.clone()
            };
            list = list.child(
                div()
                    .id(SharedString::from(format!("ai-message-{index}")))
                    .w_full()
                    .flex()
                    .when(!assistant, |this| this.justify_end())
                    .child(
                        div()
                            .max_w(px(620.))
                            .p_2()
                            .rounded_md()
                            .bg(if assistant {
                                colors.muted
                            } else {
                                colors.accent.opacity(0.16)
                            })
                            .border_1()
                            .border_color(if message.failed {
                                Hsla::from(rgb(0xdc2626))
                            } else {
                                colors.border
                            })
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(div().text_xs().text_color(colors.muted_foreground).child(
                                Label::new(if assistant {
                                    if message.pending {
                                        "AI · streaming"
                                    } else {
                                        "AI"
                                    }
                                } else {
                                    "You"
                                }),
                            ))
                            .child(Label::new(content))
                            .when(message.failed, |this| {
                                this.child(
                                    div()
                                        .text_xs()
                                        .text_color(rgb(0xdc2626))
                                        .child(Label::new("Request failed")),
                                )
                            }),
                    ),
            );
        }
        let composer =
            div()
                .flex()
                .flex_col()
                .gap_2()
                .p_3()
                .border_t_1()
                .border_color(colors.border)
                .child(
                    h_flex()
                        .gap_2()
                        .flex_wrap()
                        .child(div().text_xs().text_color(colors.muted_foreground).child(
                            Label::new(format!(
                                "Model: {}",
                                if model.is_empty() { "—" } else { &model }
                            )),
                        ))
                        .child(div().text_xs().text_color(colors.muted_foreground).child(
                            Label::new(format!(
                                "Reasoning: {}",
                                REASONING_OPTIONS
                                    .iter()
                                    .find(|(value, _)| *value == reasoning)
                                    .map(|(_, label)| *label)
                                    .unwrap_or("Default")
                            )),
                        ))
                        .child(
                            Button::new("ai-open-settings")
                                .label("AI settings")
                                .on_click(cx.listener(|this, _, _, cx| this.open_ai_settings(cx))),
                        ),
                )
                .child(model_buttons)
                .child(reasoning_buttons)
                .child(
                    h_flex()
                        .gap_2()
                        .child(Input::new(&self.ai_draft).flex_1())
                        .when(streaming, |this| {
                            this.child(
                                Button::new("ai-stop").label("Stop").on_click(
                                    cx.listener(|this, _, _, cx| this.stop_ai_stream(cx)),
                                ),
                            )
                        })
                        .when(!streaming, |this| {
                            this.child(Button::new("ai-send").label("Send").on_click(
                                cx.listener(|this, _, window, cx| this.send_ai_chat(window, cx)),
                            ))
                        }),
                );

        div()
            .flex_1()
            .min_h(px(0.))
            .flex()
            .flex_col()
            .child(
                h_flex()
                    .p_3()
                    .gap_3()
                    .border_b_1()
                    .border_color(colors.border)
                    .child(div().text_xl().child(Label::new("AI chat")))
                    .child(
                        div()
                            .text_sm()
                            .text_color(colors.muted_foreground)
                            .child(Label::new(header_status)),
                    )
                    .when(active_id.is_some(), |this| {
                        this.child(
                            Button::new("ai-clear-session")
                                .label("Clear conversation")
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.clear_ai_active_session(cx)),
                                ),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_1()
                    .min_h(px(0.))
                    .child(sidebar)
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .flex()
                            .flex_col()
                            .child(list)
                            .when_some(error, |this, error| {
                                this.child(
                                    div()
                                        .px_3()
                                        .py_2()
                                        .text_sm()
                                        .text_color(rgb(0xdc2626))
                                        .child(Label::new(error)),
                                )
                            })
                            .child(composer),
                    ),
            )
    }

    pub(super) fn render_ai_settings(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = cx.theme().colors;
        let models = self.ai_form_models.clone();
        let reasoning = self.ai_form_reasoning.clone();
        let key_configured = self
            .ai_config
            .as_ref()
            .is_some_and(|config| config.key_configured);
        let mut model_list = div().flex().flex_wrap().gap_2();
        if models.is_empty() {
            model_list =
                model_list.child(div().text_sm().text_color(colors.muted_foreground).child(
                    Label::new("No models yet; add one manually or pull from the service."),
                ));
        }
        for model in &models {
            let model_owned = model.clone();
            let remove_id = format!("ai-config-remove-{model}");
            model_list = model_list.child(
                h_flex()
                    .gap_1()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .bg(colors.muted)
                    .child(Label::new(model.clone()))
                    .child(
                        Button::new(SharedString::from(remove_id))
                            .label("Remove")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.remove_ai_model(&model_owned, window, cx)
                            })),
                    ),
            );
        }
        let mut reasoning_row = div().flex().flex_wrap().gap_1();
        for (value, label) in REASONING_OPTIONS {
            let value_owned = value.to_owned();
            reasoning_row = reasoning_row.child(
                Button::new(SharedString::from(format!("ai-settings-reasoning-{value}")))
                    .label(if reasoning == value {
                        format!("✓ {label}")
                    } else {
                        label.to_owned()
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_ai_form_reasoning(&value_owned, cx)
                    })),
            );
        }
        div()
            .flex()
            .flex_col()
            .gap_2()
            .max_w(px(760.))
            .child(div().text_xl().child(Label::new("AI settings")))
            .child(
                div()
                    .text_sm()
                    .text_color(colors.muted_foreground)
                    .child(Label::new(
                        "Configuration is stored per WeChat account. The API key is never shown after saving.",
                    )),
            )
            .when(self.ai_config_loading, |this| {
                this.child(Label::new("Loading AI configuration…"))
            })
            .when_some(self.ai_config_error.clone(), |this, error| {
                this.child(
                    h_flex()
                        .gap_2()
                        .child(
                            div()
                                .text_sm()
                                .text_color(rgb(0xdc2626))
                                .child(Label::new(error)),
                        )
                        .child(
                            Button::new("ai-config-retry")
                                .label("Retry")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.ensure_ai_config(true, cx)
                                })),
                        ),
                )
            })
            .child(
                div()
                    .text_sm()
                    .child(Label::new("Service address (OpenAI-compatible base URL)")),
            )
            .child(Input::new(&self.ai_base_url_input))
            .child(
                div().text_sm().child(Label::new(if key_configured {
                    "API Key (configured; leave blank to keep it)"
                } else {
                    "API Key"
                })),
            )
            .child(Input::new(&self.ai_api_key_input))
            .child(div().text_sm().child(Label::new("Models")))
            .child(model_list)
            .child(
                h_flex().gap_2()
                    .child(Input::new(&self.ai_new_model_input).flex_1())
                    .child(
                        Button::new("ai-config-add-model")
                            .label("Add")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.add_ai_model(window, cx)
                            })),
                    )
                    .child(
                        Button::new("ai-config-pull-models")
                            .label(if self.ai_pulling {
                                "Pulling…"
                            } else {
                                "Pull from service"
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.pull_ai_models(cx)
                            })),
                    ),
            )
            .child(div().text_sm().child(Label::new("Current model")))
            .child(Input::new(&self.ai_model_input))
            .child(
                div()
                    .text_sm()
                    .child(Label::new("Reasoning effort (sent as reasoning_effort; Default sends none)")),
            )
            .child(reasoning_row)
            .when_some(self.ai_form_error.clone(), |this, error| {
                this.child(
                    div()
                        .text_sm()
                        .text_color(rgb(0xdc2626))
                        .child(Label::new(error)),
                )
            })
            .when_some(self.ai_notice.clone(), |this, notice| {
                this.child(
                    div()
                        .text_sm()
                        .text_color(rgb(0x16a34a))
                        .child(Label::new(notice)),
                )
            })
            .when_some(self.ai_pull_note.clone(), |this, note| {
                this.child(
                    div()
                        .text_xs()
                        .text_color(colors.muted_foreground)
                        .child(Label::new(note)),
                )
            })
            .child(
                h_flex().gap_2().pt_2().child(
                    Button::new("ai-config-save")
                        .label(if self.ai_saving {
                            "Saving…"
                        } else {
                            "Save AI settings"
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.save_ai_settings(cx)
                        })),
                ),
            )
    }
}

fn self_clear_input(input: &Entity<InputState>, window: &mut Window, cx: &mut Context<ChatView>) {
    input.update(cx, |state, cx| {
        state.set_value("", window, cx);
    });
}
