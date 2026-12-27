//! AI assistant chat and per-account AI configuration settings.

use super::*;
use std::{
    path::PathBuf,
    sync::atomic::AtomicU64,
    time::{SystemTime, UNIX_EPOCH},
};
use wechat_hub_client::support::store::local_clock;

const NEW_SESSION_TITLE: &str = "New chat";
const AI_SIDEBAR_WIDTH: f32 = 256.0;
fn new_session_title() -> String {
    i18n::t(NEW_SESSION_TITLE)
}
const AI_SESSION_STORE_PREFIX: &str = "gpui-ai-chats-";
const REASONING_OPTIONS: [(&str, &str); 5] = [
    ("", "Default"),
    ("minimal", "Minimal"),
    ("low", "Low"),
    ("medium", "Medium"),
    ("high", "High"),
];

/// Model list shown in the composer popover anchored to the model picker.
fn ai_model_menu_panel(
    models: Vec<String>,
    current: String,
    view: WeakEntity<ChatView>,
) -> impl IntoElement + use<> {
    const ROW_HEIGHT: f32 = 30.0;
    const ROW_GAP: f32 = 2.0;
    const MAX_VISIBLE_ROWS: usize = 8;

    let visible_rows = models.len().min(MAX_VISIBLE_ROWS);
    let list_height = if visible_rows == 0 {
        36.0
    } else {
        visible_rows as f32 * ROW_HEIGHT + (visible_rows.saturating_sub(1)) as f32 * ROW_GAP
    };
    let mut list = v_flex()
        .id("ai-model-menu")
        .w_full()
        .h(px(list_height))
        .overflow_y_scrollbar()
        .gap(px(ROW_GAP))
        .pr(px(4.));
    if models.is_empty() {
        list = list.child(
            div()
                .px(px(8.))
                .py(px(6.))
                .text_size(px(12.))
                .text_color(theme::muted())
                .child(i18n::t(
                    "No models yet. Configure them in Settings → AI settings.",
                )),
        );
    }
    list = list.children(models.into_iter().map(|model| {
        let selected = model == current;
        let model_owned = model.clone();
        let view = view.clone();
        h_flex()
            .id(SharedString::from(format!("ai-model-option-{model}")))
            .h(px(ROW_HEIGHT))
            .flex_none()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .px(px(8.))
            .rounded(px(9.))
            .cursor_pointer()
            .text_size(px(12.))
            .when(selected, |this| {
                this.bg(theme::accent_soft()).text_color(theme::accent())
            })
            .when(!selected, |this| {
                this.text_color(theme::text_soft())
                    .hover(|style| style.bg(theme::panel_hover()).text_color(theme::text()))
            })
            .child(div().min_w(px(0.)).flex_1().truncate().child(model))
            .when(selected, |this| {
                this.child(
                    Icon::new(IconName::Check)
                        .size(px(13.))
                        .text_color(theme::accent()),
                )
            })
            .on_click(move |_, _, cx| {
                let _ = view.update(cx, |this, cx| {
                    this.select_ai_model(&model_owned, cx);
                });
            })
    }));

    v_flex()
        .occlude()
        .w(px(300.))
        .p(px(6.))
        .gap(px(2.))
        .rounded(px(14.))
        .border_1()
        .border_color(theme::border_strong())
        .bg(theme::panel_elevated())
        .shadow_lg()
        .child(
            div()
                .px(px(8.))
                .pt(px(4.))
                .pb(px(5.))
                .text_size(px(10.5))
                .text_color(theme::muted())
                .child(i18n::t("Select model")),
        )
        .child(list)
}

fn ai_config_load_error_message(error: &anyhow::Error) -> &'static str {
    let api_error = error
        .chain()
        .find_map(|cause| cause.downcast_ref::<HubApiError>());

    match api_error {
        Some(api) if api.status == 404 && api.code.as_deref() == Some("not_found") => {
            "The connected service may not support AI settings. Update and restart it, then try again."
        }
        _ => "Could not load AI settings. Check the service connection and try again.",
    }
}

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
        title: new_session_title(),
        created_at: now,
        updated_at: now,
        messages: Vec::new(),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum AiSessionGroup {
    Today,
    Yesterday,
    Previous7Days,
    Previous30Days,
    Older,
}

impl AiSessionGroup {
    fn label(self) -> String {
        match self {
            Self::Today => i18n::t("Today"),
            Self::Yesterday => i18n::t("Yesterday"),
            Self::Previous7Days => i18n::t("Previous 7 days"),
            Self::Previous30Days => i18n::t("Previous 30 days"),
            Self::Older => i18n::t("Older"),
        }
    }

    fn for_timestamp(updated_at: i64, now_ms: i64) -> Self {
        if updated_at <= 0 {
            return Self::Older;
        }
        let (year, month, day, _, _) = local_clock(updated_at);
        let (now_year, now_month, now_day, _, _) = local_clock(now_ms);
        if (year, month, day) == (now_year, now_month, now_day) {
            return Self::Today;
        }
        let (yesterday_year, yesterday_month, yesterday_day, _, _) =
            local_clock(now_ms.saturating_sub(86_400_000));
        if (year, month, day) == (yesterday_year, yesterday_month, yesterday_day) {
            return Self::Yesterday;
        }
        let age = now_ms.saturating_sub(updated_at);
        if age < 7 * 86_400_000 {
            Self::Previous7Days
        } else if age < 30 * 86_400_000 {
            Self::Previous30Days
        } else {
            Self::Older
        }
    }
}

fn format_ai_session_time(updated_at: i64, now_ms: i64) -> String {
    if updated_at <= 0 {
        return String::new();
    }
    let (year, month, day, hour, minute) = local_clock(updated_at);
    let (now_year, now_month, now_day, _, _) = local_clock(now_ms);
    if (year, month, day) == (now_year, now_month, now_day) {
        return format!("{hour:02}:{minute:02}");
    }
    let (yesterday_year, yesterday_month, yesterday_day, _, _) =
        local_clock(now_ms.saturating_sub(86_400_000));
    if (year, month, day) == (yesterday_year, yesterday_month, yesterday_day) {
        return format!("{hour:02}:{minute:02}");
    }
    if year == now_year {
        format!("{month}/{day}")
    } else {
        format!("{year}/{month}/{day}")
    }
}

fn ai_session_matches_query(session: &AiSession, query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    session.title.to_lowercase().contains(query)
        || session
            .messages
            .iter()
            .any(|message| message.content.to_lowercase().contains(query))
}

fn ai_session_group_header(label: String, first: bool) -> AnyElement {
    div()
        .w_full()
        .when(!first, |this| this.mt(px(6.)))
        .px(px(8.))
        .pt(px(8.))
        .pb(px(4.))
        .text_size(px(11.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme::muted())
        .child(label)
        .into_any_element()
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

    /// Renames sessions still using the default "New chat" title so they
    /// follow the current interface language after a language switch.
    pub(super) fn ai_localize_session_titles(&mut self) {
        // Titles saved by earlier locales still carry the old default label.
        const PREVIOUS_DEFAULT_TITLES: [&str; 2] = [NEW_SESSION_TITLE, "新建聊天"];
        let default = i18n::t(NEW_SESSION_TITLE);
        for session in self
            .ai_sessions
            .iter_mut()
            .chain(self.ai_archived.iter_mut())
        {
            if PREVIOUS_DEFAULT_TITLES.contains(&session.title.as_str()) {
                session.title = default.clone();
            }
        }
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
            self.ai_config_error = Some(i18n::t("No account selected"));
            return;
        };
        if !self.state.is_signed_in() {
            self.ai_config_error = Some(i18n::t("Sign in before configuring AI"));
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
                        this.ai_config_error = Some(i18n::t(ai_config_load_error_message(&error)));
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
            self.ai_form_error = Some(i18n::t("No account selected"));
            cx.notify();
            return;
        };
        if !self.state.is_signed_in() {
            self.ai_form_error = Some(i18n::t("Sign in before saving AI settings"));
            cx.notify();
            return;
        }
        let input = self.ai_build_input(cx);
        if input.base_url.is_empty() {
            self.ai_form_error = Some(i18n::t("Service base URL is required"));
            cx.notify();
            return;
        }
        if input.models.is_empty() {
            self.ai_form_error = Some(i18n::t("Add at least one model ID"));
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
                        this.ai_notice = Some(i18n::t("Saved."));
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
                        this.ai_form_error =
                            Some(trf!("Save failed: {}", user_error_detail(&error)));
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
            self.ai_form_error = Some(i18n::t("No account selected"));
            cx.notify();
            return;
        };
        let input = self.ai_build_input(cx);
        if input.base_url.is_empty() {
            self.ai_form_error = Some(i18n::t("Service base URL is required"));
            cx.notify();
            return;
        }
        self.ai_saving = true;
        self.ai_pulling = true;
        self.ai_form_error = None;
        self.ai_notice = None;
        self.ai_pull_note = Some(i18n::t(
            "Saved the current form once before fetching; pulled models are only written when you press Save.",
        ));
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
                            this.ai_notice = Some(trf!("Pulled {} models. Press Save to store the new list.", response.models.len()));
                            this.ai_pull_note = Some(i18n::t(
                                "The save before fetching took effect; the pulled list is not stored until you press Save.",
                            ));
                        } else {
                            this.ai_notice =
                                Some(i18n::t("The service returned no models; add one manually."));
                            this.ai_pull_note = Some(i18n::t(
                                "The save before fetching took effect; the form list is still unsaved.",
                            ));
                        }
                    }
                    Err(error) => {
                        self_clear_input(&this.ai_api_key_input, window, cx);
                        this.ai_pull_note = None;
                        this.trace(serde_json::json!({
                            "event": "ai.models.refresh.error",
                            "error": format!("{error:#}"),
                        }));
                        this.ai_form_error =
                            Some(trf!("Pull failed: {}", user_error_detail(&error)));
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
        self.ai_model_menu_open = false;
        let Some(config) = self.ai_config.as_mut() else {
            cx.notify();
            return;
        };
        config.model = model.to_owned();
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

    fn clear_ai_session_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.ai_session_query.is_empty() {
            return;
        }
        self.ai_session_query.clear();
        self.ai_session_search_input.update(cx, |state, cx| {
            state.set_value("", window, cx);
        });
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
        if self.ai_archived.is_empty() {
            self.ai_archived_open = false;
        }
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
            if self.ai_archived.is_empty() {
                self.ai_archived_open = false;
            }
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
            session.title = new_session_title();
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
                    message.content = i18n::t("(stopped)");
                } else {
                    message.content.push_str(&i18n::t("\n(stopped)"));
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
            self.ai_error = Some(i18n::t("Sign in to chat with AI"));
            cx.notify();
            return;
        };
        let model = self.ai_selected_model();
        if !self.ai_configured() {
            self.ai_error = Some(i18n::t(
                "Configure the AI service address, API key and model in Settings → AI settings first.",
            ));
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
        if session.title == NEW_SESSION_TITLE || session.title == new_session_title() {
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
                                    let message = user_error_detail(error);
                                    this.ai_error = Some(message.clone());
                                    this.finish_ai_reply(
                                        &session_id,
                                        reply_index,
                                        Err(message),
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

    fn render_ai_session_row(
        &self,
        session: &AiSession,
        selected: bool,
        can_delete: bool,
        archived: bool,
        now_ms: i64,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = session.id.clone();
        let select_id = id.clone();
        let archive_id = id.clone();
        let restore_id = id.clone();
        let delete_id = id.clone();
        let group_name = SharedString::from(format!("ai-session-row-{id}"));
        let time = format_ai_session_time(session.updated_at, now_ms);
        let delete_button_id = if archived {
            format!("ai-archived-delete-{id}")
        } else {
            format!("ai-session-delete-{id}")
        };
        let mut row = div()
            .id(SharedString::from(format!("ai-session-{id}")))
            .group(group_name.clone())
            .w_full()
            .h(px(36.))
            .px(px(9.))
            .rounded(px(8.))
            .flex()
            .items_center()
            .gap(px(8.))
            .cursor_pointer()
            .when(selected, |this| {
                this.bg(theme::selected_background())
                    .text_color(theme::text())
            })
            .when(!selected, |this| {
                this.text_color(theme::text_soft())
                    .hover(|style| style.bg(theme::panel_hover()).text_color(theme::text()))
            })
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .truncate()
                    .text_size(px(13.))
                    .when(selected, |this| this.font_weight(FontWeight::MEDIUM))
                    .child(session.title.clone()),
            )
            .child(
                div()
                    .relative()
                    .w(px(60.))
                    .h_full()
                    .flex_shrink_0()
                    .child(
                        div()
                            .absolute()
                            .right(px(4.))
                            .top_0()
                            .bottom_0()
                            .flex()
                            .items_center()
                            .text_size(px(11.))
                            .text_color(theme::muted_soft())
                            .group_hover(group_name.clone(), |this| this.invisible())
                            .child(time),
                    )
                    .child(
                        h_flex()
                            .absolute()
                            .right(px(0.))
                            .top_0()
                            .bottom_0()
                            .items_center()
                            .gap(px(2.))
                            .invisible()
                            .group_hover(group_name.clone(), |this| this.visible())
                            .when(archived, |this| {
                                this.child(
                                    Button::new(SharedString::from(format!(
                                        "ai-archived-restore-{id}"
                                    )))
                                    .icon(IconName::ArchiveRestore)
                                    .ghost()
                                    .size(px(24.))
                                    .rounded(px(6.))
                                    .cursor_pointer()
                                    .text_color(theme::muted())
                                    .tooltip(i18n::t("Restore"))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.clear_ai_session_search(window, cx);
                                        this.restore_ai_session(&restore_id, cx)
                                    })),
                                )
                            })
                            .when(!archived, |this| {
                                this.child(
                                    Button::new(SharedString::from(format!(
                                        "ai-session-archive-{id}"
                                    )))
                                    .icon(IconName::Archive)
                                    .ghost()
                                    .size(px(24.))
                                    .rounded(px(6.))
                                    .cursor_pointer()
                                    .text_color(theme::muted())
                                    .tooltip(i18n::t("Archive"))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.archive_ai_session(&archive_id, cx)
                                    })),
                                )
                            })
                            .when(can_delete, |this| {
                                this.child(
                                    Button::new(SharedString::from(delete_button_id))
                                        .icon(IconName::Trash)
                                        .ghost()
                                        .size(px(24.))
                                        .rounded(px(6.))
                                        .cursor_pointer()
                                        .text_color(theme::danger_text())
                                        .tooltip(i18n::t("Delete"))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.delete_ai_session(&delete_id, cx)
                                        })),
                                )
                            }),
                    ),
            );
        if archived {
            row = row.on_click(cx.listener(move |this, _, window, cx| {
                this.clear_ai_session_search(window, cx);
                this.restore_ai_session(&select_id, cx);
            }));
        } else {
            row = row.on_click(cx.listener(move |this, _, window, cx| {
                this.clear_ai_session_search(window, cx);
                this.select_ai_session(&select_id, cx);
            }));
        }
        row.into_any_element()
    }

    pub(super) fn render_ai(&mut self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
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

        let now_ms = now_millis();
        let query = self.ai_session_query.trim().to_lowercase();
        let mut grouped: Vec<(AiSessionGroup, Vec<AiSession>)> = Vec::new();
        for session in sessions
            .iter()
            .filter(|session| ai_session_matches_query(session, &query))
        {
            let group = AiSessionGroup::for_timestamp(session.updated_at, now_ms);
            if let Some((_, items)) = grouped
                .iter_mut()
                .find(|(item_group, _)| *item_group == group)
            {
                items.push(session.clone());
            } else {
                grouped.push((group, vec![session.clone()]));
            }
        }
        grouped.sort_by_key(|(group, _)| *group);
        for (_, items) in &mut grouped {
            items.sort_by_key(|session| std::cmp::Reverse(session.updated_at));
        }
        let archived: Vec<AiSession> = archived
            .into_iter()
            .filter(|session| ai_session_matches_query(session, &query))
            .collect();
        let archived_open = self.ai_archived_open;

        let mut sidebar_list = v_flex()
            .id("ai-session-list")
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scrollbar()
            .px(px(8.))
            .pb(px(10.))
            .gap(px(1.));
        if grouped.is_empty() && archived.is_empty() {
            sidebar_list = sidebar_list.child(
                v_flex()
                    .items_center()
                    .gap(px(6.))
                    .px(px(12.))
                    .py(px(36.))
                    .child(
                        Icon::new(if query.is_empty() {
                            IconName::MessageSquare
                        } else {
                            IconName::Search
                        })
                        .size(px(18.))
                        .text_color(theme::muted_soft()),
                    )
                    .child(div().text_size(px(12.)).text_color(theme::muted()).child(
                        if query.is_empty() {
                            i18n::t("No conversations yet")
                        } else {
                            i18n::t("No matching chats")
                        },
                    )),
            );
        }
        let mut first_group = true;
        for (group, items) in grouped {
            sidebar_list = sidebar_list.child(ai_session_group_header(group.label(), first_group));
            first_group = false;
            for session in items {
                let selected = active_id.as_deref() == Some(session.id.as_str());
                sidebar_list = sidebar_list.child(self.render_ai_session_row(
                    &session,
                    selected,
                    sessions.len() > 1,
                    false,
                    now_ms,
                    cx,
                ));
            }
        }
        if !archived.is_empty() {
            sidebar_list = sidebar_list.child(
                h_flex()
                    .id("ai-archived-toggle")
                    .w_full()
                    .px(px(8.))
                    .py(px(6.))
                    .rounded(px(8.))
                    .when(!first_group, |this| {
                        this.mt(px(8.))
                            .pt(px(8.))
                            .border_t_1()
                            .border_color(theme::border())
                    })
                    .gap(px(6.))
                    .items_center()
                    .cursor_pointer()
                    .hover(|style| style.bg(theme::panel_hover()))
                    .child(
                        Icon::new(if archived_open {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronRight
                        })
                        .size(px(13.))
                        .text_color(theme::muted_soft()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme::muted())
                            .child(i18n::t("Archived")),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(theme::muted_soft())
                            .child(archived.len().to_string()),
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.ai_archived_open = !this.ai_archived_open;
                        cx.notify();
                    })),
            );
            if archived_open {
                for session in archived {
                    sidebar_list = sidebar_list
                        .child(self.render_ai_session_row(&session, false, true, true, now_ms, cx));
                }
            }
        }

        let sidebar = v_flex()
            .w(px(AI_SIDEBAR_WIDTH))
            .h_full()
            .min_h(px(0.))
            .flex_shrink_0()
            .border_r_1()
            .border_color(theme::border())
            .bg(theme::panel())
            .child(
                v_flex()
                    .flex_shrink_0()
                    .gap(px(8.))
                    .px(px(10.))
                    .pt(px(12.))
                    .pb(px(4.))
                    .child(
                        Button::new("ai-new-session")
                            .secondary()
                            .w_full()
                            .h(px(36.))
                            .px(px(10.))
                            .rounded(px(10.))
                            .border_1()
                            .border_color(theme::border())
                            .bg(theme::panel_elevated())
                            .cursor_pointer()
                            .child(
                                h_flex()
                                    .w_full()
                                    .items_center()
                                    .gap(px(8.))
                                    .child(
                                        Icon::new(IconName::SquarePen)
                                            .size(px(15.))
                                            .text_color(theme::text_soft()),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w(px(0.))
                                            .truncate()
                                            .text_size(px(13.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(theme::text())
                                            .child(i18n::t("New chat")),
                                    ),
                            )
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.clear_ai_session_search(window, cx);
                                this.new_ai_session(cx);
                            })),
                    )
                    .child(
                        h_flex()
                            .h(px(34.))
                            .w_full()
                            .px(px(9.))
                            .gap(px(7.))
                            .rounded(px(9.))
                            .bg(theme::search_background())
                            .items_center()
                            .child(
                                Icon::new(IconName::Search)
                                    .size(px(14.))
                                    .text_color(theme::muted_soft()),
                            )
                            .child(
                                Input::new(&self.ai_session_search_input)
                                    .appearance(false)
                                    .bordered(false)
                                    .flex_1(),
                            )
                            .when(!self.ai_session_query.is_empty(), |this| {
                                this.child(
                                    Button::new("ai-session-search-clear")
                                        .icon(IconName::X)
                                        .ghost()
                                        .size(px(22.))
                                        .rounded(px(6.))
                                        .cursor_pointer()
                                        .text_color(theme::muted())
                                        .tooltip(i18n::t("Clear search"))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.clear_ai_session_search(window, cx);
                                            cx.notify();
                                        })),
                                )
                            }),
                    ),
            )
            .child(sidebar_list);

        let header_status = (!ready).then(|| i18n::t("AI service is not configured"));
        let has_messages = !active_messages.is_empty();
        let mut list = v_flex()
            .id("ai-message-list")
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scrollbar()
            .px(px(26.))
            .py(px(18.))
            .gap(px(8.));
        for (index, message) in active_messages.into_iter().enumerate() {
            let assistant = message.role == "assistant";
            let content = if message.pending && message.content.is_empty() {
                i18n::t("Thinking…")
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
                        v_flex()
                            .max_w(px(680.))
                            .px(px(13.))
                            .py(px(9.))
                            .gap(px(4.))
                            .text_size(px(theme::bubble_font_size()))
                            .line_height(relative(1.65))
                            .when(assistant, |this| {
                                this.bg(theme::bubble_in())
                                    .text_color(theme::bubble_text(false))
                                    .rounded(px(14.))
                                    .rounded_bl(px(6.))
                            })
                            .when(!assistant, |this| {
                                this.bg(theme::bubble_out())
                                    .text_color(theme::bubble_text(true))
                                    .rounded(px(14.))
                                    .rounded_br(px(6.))
                            })
                            .when(message.failed, |this| {
                                this.border_1().border_color(theme::danger())
                            })
                            .child(
                                div()
                                    .text_size(px(10.5))
                                    .text_color(theme::bubble_meta(!assistant))
                                    .child(if assistant {
                                        if message.pending {
                                            i18n::t("AI · streaming")
                                        } else {
                                            i18n::t("AI")
                                        }
                                    } else {
                                        i18n::t("You")
                                    }),
                            )
                            .child(content)
                            .when(message.failed, |this| {
                                this.child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(theme::danger_text())
                                        .child(i18n::t("Request failed")),
                                )
                            }),
                    ),
            );
        }
        let message_area: AnyElement = if has_messages {
            list.into_any_element()
        } else {
            div()
                .id("ai-empty-state")
                .flex()
                .flex_1()
                .min_h(px(0.))
                .w_full()
                .items_center()
                .justify_center()
                .child(
                    v_flex()
                        .items_center()
                        .gap(px(10.))
                        .px(px(26.))
                        .child(
                            div()
                                .size(px(46.))
                                .rounded(px(14.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .bg(theme::accent_soft())
                                .child(
                                    Icon::new(IconName::Sparkles)
                                        .size(px(22.))
                                        .text_color(theme::accent()),
                                ),
                        )
                        .child(
                            div()
                                .text_size(px(13.))
                                .text_color(theme::muted())
                                .child(i18n::t("Start a new conversation with the AI assistant.")),
                        ),
                )
                .into_any_element()
        };

        let models: Vec<String> = config
            .as_ref()
            .map(|config| config.models.clone())
            .unwrap_or_default();
        let picker_label = if model.trim().is_empty() {
            i18n::t("Select model")
        } else {
            model.clone()
        };
        let picker_tooltip = if model.trim().is_empty() {
            i18n::t("Select model")
        } else {
            trf!("Model: {}", model)
        };
        let view_for_model_menu = cx.entity().downgrade();
        let view_for_model_open = view_for_model_menu.clone();
        let model_trigger = Button::new("ai-model-picker")
            .icon(IconName::Cpu)
            .label(picker_label)
            .ghost()
            .small()
            .rounded(px(9.))
            .flex_shrink(1.0)
            .text_color(if self.ai_model_menu_open {
                theme::accent()
            } else {
                theme::muted()
            })
            .tooltip(picker_tooltip);
        let model_picker = Popover::new("ai-model-picker-popover")
            .appearance(false)
            .overlay_closable(true)
            .anchor(Anchor::BottomRight)
            .offset(px(6.))
            .flex_shrink_0()
            .open(self.ai_model_menu_open)
            .trigger(model_trigger)
            .on_open_change(move |open, _, cx| {
                let view = view_for_model_open.clone();
                let _ = view.update(cx, |this, cx| {
                    if this.ai_model_menu_open != *open {
                        this.ai_model_menu_open = *open;
                        cx.notify();
                    }
                });
            })
            .content(move |_, _, _| {
                ai_model_menu_panel(models.clone(), model.clone(), view_for_model_menu.clone())
            });

        let composer = v_flex().flex_shrink_0().px(px(26.)).pb(px(16.)).child(
            v_flex()
                .w_full()
                .max_w(px(860.))
                .mx_auto()
                .px(px(14.))
                .pt(px(10.))
                .pb(px(8.))
                .gap(px(6.))
                .rounded(px(18.))
                .border_1()
                .border_color(theme::border())
                .bg(theme::panel_soft())
                .child(Input::new(&self.ai_draft).appearance(false).w_full())
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .truncate()
                                .text_size(px(10.5))
                                .text_color(theme::muted_soft())
                                .child(i18n::t("Enter to send · Shift + Enter for a new line")),
                        )
                        .child(model_picker)
                        .when(streaming, |this| {
                            this.child(
                                Button::new("ai-stop")
                                    .label(i18n::t("Stop"))
                                    .ghost()
                                    .rounded(px(11.))
                                    .text_color(theme::danger_text())
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.stop_ai_stream(cx)),
                                    ),
                            )
                        })
                        .when(!streaming, |this| {
                            this.child(
                                Button::new("ai-send")
                                    .icon(IconName::Send)
                                    .primary()
                                    .rounded(px(11.))
                                    .size(px(34.))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.send_ai_chat(window, cx)
                                    })),
                            )
                        }),
                ),
        );

        v_flex()
            .flex_1()
            .min_h(px(0.))
            .bg(theme::background())
            .child(
                h_flex()
                    .h(px(60.))
                    .flex_shrink_0()
                    .px(px(26.))
                    .gap(px(12.))
                    .border_b_1()
                    .border_color(theme::border())
                    .bg(theme::panel_glass())
                    .child(
                        v_flex()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(px(20.))
                                    .font_weight(FontWeight::BOLD)
                                    .child(i18n::t("AI chat")),
                            )
                            .when_some(header_status, |this, subtitle| {
                                this.child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(theme::muted())
                                        .child(subtitle),
                                )
                            }),
                    )
                    .child(div().flex_1())
                    .when(active_id.is_some(), |this| {
                        this.child(
                            Button::new("ai-clear-session")
                                .icon(IconName::Trash)
                                .ghost()
                                .size(px(32.))
                                .rounded(px(10.))
                                .text_color(theme::muted())
                                .tooltip(i18n::t("Clear conversation"))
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
                            .child(message_area)
                            .when_some(error, |this, error| {
                                this.child(
                                    div()
                                        .px_3()
                                        .py_2()
                                        .text_sm()
                                        .text_color(theme::danger_text())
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
                    Label::new(i18n::t(
                        "No models yet; add one manually or pull from the service.",
                    )),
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
                            .label(i18n::t("Remove"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.remove_ai_model(&model_owned, window, cx)
                            })),
                    ),
            );
        }
        let mut reasoning_row = div().flex().flex_wrap().gap_1();
        for (value, label) in REASONING_OPTIONS {
            let value_owned = value.to_owned();
            let label = i18n::t(label);
            reasoning_row = reasoning_row.child(
                Button::new(SharedString::from(format!("ai-settings-reasoning-{value}")))
                    .label(if reasoning == value {
                        trf!("✓ {}", label)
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
            .child(div().text_xl().child(Label::new(i18n::t("AI settings"))))
            .child(
                div()
                    .text_sm()
                    .text_color(colors.muted_foreground)
                    .child(Label::new(
                        i18n::t("Configuration is stored per WeChat account. The API key is never shown after saving."),
                    )),
            )
            .when(self.ai_config_loading, |this| {
                this.child(Label::new(i18n::t("Loading AI configuration…")))
            })
            .when_some(self.ai_config_error.clone(), |this, error| {
                this.child(
                    h_flex()
                        .gap_2()
                        .child(
                            div()
                                .text_sm()
                                .text_color(theme::danger_text())
                                .child(Label::new(error)),
                        )
                        .child(
                            Button::new("ai-config-retry")
                                .label(i18n::t("Retry"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.ensure_ai_config(true, cx)
                                })),
                        ),
                )
            })
            .child(
                div()
                    .text_sm()
                    .child(Label::new(i18n::t("Service address (OpenAI-compatible base URL)"))),
            )
            .child(Input::new(&self.ai_base_url_input))
            .child(
                div().text_sm().child(Label::new(if key_configured {
                    i18n::t("API Key (configured; leave blank to keep it)")
                } else {
                    i18n::t("API Key")
                })),
            )
            .child(Input::new(&self.ai_api_key_input))
            .child(div().text_sm().child(Label::new(i18n::t("Models"))))
            .child(model_list)
            .child(
                h_flex().gap_2()
                    .child(Input::new(&self.ai_new_model_input).flex_1())
                    .child(
                        Button::new("ai-config-add-model")
                            .label(i18n::t("Add"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.add_ai_model(window, cx)
                            })),
                    )
                    .child(
                        Button::new("ai-config-pull-models")
                            .label(if self.ai_pulling {
                                i18n::t("Pulling…")
                            } else {
                                i18n::t("Pull from service")
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.pull_ai_models(cx)
                            })),
                    ),
            )
            .child(div().text_sm().child(Label::new(i18n::t("Current model"))))
            .child(Input::new(&self.ai_model_input))
            .child(
                div()
                    .text_sm()
                    .child(Label::new(i18n::t("Reasoning effort (sent as reasoning_effort; Default sends none)"))),
            )
            .child(reasoning_row)
            .when_some(self.ai_form_error.clone(), |this, error| {
                this.child(
                    div()
                        .text_sm()
                        .text_color(theme::danger_text())
                        .child(Label::new(error)),
                )
            })
            .when_some(self.ai_notice.clone(), |this, notice| {
                this.child(
                    div()
                        .text_sm()
                        .text_color(theme::success_text())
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
                            i18n::t("Saving…")
                        } else {
                            i18n::t("Save AI settings")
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
