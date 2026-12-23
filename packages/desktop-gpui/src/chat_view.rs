//! Phase 2 chat UI: account/auth state, QR login lifecycle, cursor-aware SSE,
//! thread/message lists and the Composer.
//!
//! Text is rendered directly from hub data. Color emoji and CJK IME composition
//! are exercised through `InputState`, which uses GPUI Kit's native text input.

mod ai_ui;
mod contacts_ui;
mod groups_ui;
mod requests_ui;
mod search_ui;
mod settings_ui;
mod support_ui;

use crate::{media_ui, video, voice::VoicePlayer};
use gpui_kit::{
    component::{
        ActiveTheme as _,
        button::Button,
        h_flex,
        input::{Input, InputEvent, InputState},
        label::Label,
        scroll::ScrollableElement as _,
        v_flex,
    },
    prelude::*,
    *,
};
use serde::{Deserialize, Serialize};
use smol::channel::{self, Receiver, Sender};
use std::{
    collections::{HashMap, HashSet},
    io::Write as _,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tempfile::NamedTempFile;
use wechat_hub_client::{
    AccountSettings, AccountSummary, AiConfig, AiConfigInput, ChatState, EventEffect, HubClient,
    LoginAttempt, LoginStage, LoginUpdate, MediaAsset, ProactiveCacheKinds, PurgedMediaCache,
    SendTextOptions, Thread, WechatEvent,
    config::CONFIG_OVERRIDE,
    media::{self, MediaProblem, MediaProblemKind, MediaViewKind, OutboundMediaKind},
    state::stream_error_detail,
    support::leads::SUPPORT_LEAD_SUMMARY_MAX_CHARS,
    tasks::{self, MediaFetchOutcome},
};

/// Prevent the PoC from sending to a real account unless explicitly enabled.
const SEND_OPT_IN: &str = "GPUI_POC_SEND";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RailView {
    Chats,
    Contacts,
    Requests,
    Ai,
    Support,
    Settings,
}

impl RailView {
    fn as_str(self) -> &'static str {
        match self {
            Self::Chats => "chats",
            Self::Contacts => "contacts",
            Self::Requests => "requests",
            Self::Ai => "ai",
            Self::Support => "support",
            Self::Settings => "settings",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SettingsCategory {
    Account,
    Cache,
    Ai,
}

#[derive(Clone, Debug)]
struct PurgeConfirm {
    seconds: Option<u64>,
    label: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct AiMessage {
    role: String,
    content: String,
    #[serde(default)]
    pending: bool,
    #[serde(default)]
    failed: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct AiSession {
    id: String,
    title: String,
    created_at: i64,
    updated_at: i64,
    #[serde(default)]
    messages: Vec<AiMessage>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct AiStore {
    #[serde(default)]
    sessions: Vec<AiSession>,
    #[serde(default)]
    archived: Vec<AiSession>,
    #[serde(default)]
    active_id: Option<String>,
}

enum LoginMsg {
    Started(LoginAttempt),
    Update(LoginUpdate),
    Error(String),
}

enum StreamMsg {
    Connected,
    Event(WechatEvent),
    Error(String),
}

#[derive(Clone)]
struct StagedAttachment {
    id: String,
    path: PathBuf,
    name: String,
    size: u64,
    kind: OutboundMediaKind,
}

struct VideoPlayback {
    message_id: Option<String>,
    frames: Vec<Arc<RenderImage>>,
    frame: usize,
    label: String,
}

fn format_bytes(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

pub struct ChatView {
    hub: Option<Arc<HubClient>>,
    state: ChatState,
    status: String,
    accounts_seq: u64,
    login_attempt: Option<LoginAttempt>,
    login_stage: Option<LoginStage>,
    login_detail: Option<String>,
    login_busy: bool,
    login_seq: u64,
    login_stop: Option<Arc<AtomicBool>>,
    qr_file: Option<NamedTempFile>,
    qr_generation: Option<u64>,
    refresh_seq: u64,
    stream_seq: u64,
    stream_stop: Option<Arc<AtomicBool>>,
    stream_status: String,
    stream_connected_before: bool,
    voice_player: VoicePlayer,
    media_images: HashMap<String, Arc<RenderImage>>,
    media_fetching: HashSet<String>,
    media_stop: Arc<AtomicBool>,
    media_seq: u64,
    video_playback: Option<VideoPlayback>,
    video_anim_seq: u64,
    auto_voice_played: HashSet<String>,
    attachments: Vec<StagedAttachment>,
    attach_seq: u64,
    outbound_stop: Arc<AtomicBool>,
    active_view: RailView,
    settings_category: SettingsCategory,
    settings_account: Option<AccountSummary>,
    account_refreshing: bool,
    logging_out: bool,
    offline_toggling: bool,
    account_settings: Option<AccountSettings>,
    settings_loading: bool,
    settings_error: Option<String>,
    settings_saving_kind: Option<String>,
    settings_seq: u64,
    cache_purging: bool,
    cache_purge_result: Option<PurgedMediaCache>,
    purge_confirm: Option<PurgeConfirm>,
    ai_config: Option<AiConfig>,
    ai_config_loading: bool,
    ai_config_error: Option<String>,
    ai_form_models: Vec<String>,
    ai_form_reasoning: String,
    ai_saving: bool,
    ai_pulling: bool,
    ai_notice: Option<String>,
    ai_pull_note: Option<String>,
    ai_form_error: Option<String>,
    ai_base_url_input: Entity<InputState>,
    ai_api_key_input: Entity<InputState>,
    ai_model_input: Entity<InputState>,
    ai_new_model_input: Entity<InputState>,
    ai_sessions: Vec<AiSession>,
    ai_archived: Vec<AiSession>,
    ai_active_id: Option<String>,
    ai_loaded_account: Option<String>,
    ai_draft: Entity<InputState>,
    ai_streaming: bool,
    ai_stream_stop: Arc<AtomicBool>,
    ai_error: Option<String>,
    ai_seq: u64,
    ai_config_seq: u64,
    ai_inputs_sync_pending: bool,
    draft_threads: Vec<Thread>,
    contacts: contacts_ui::ContactsState,
    requests: requests_ui::RequestsState,
    groups: groups_ui::GroupsState,
    search: search_ui::GlobalSearchState,
    support: support_ui::SupportState,
    support_default_prompt_input: Entity<InputState>,
    support_draft_input: Entity<InputState>,
    support_prompt_override_input: Entity<InputState>,
    support_rules_text_input: Entity<InputState>,
    support_b3_input: Entity<InputState>,
    support_b4_input: Entity<InputState>,
    support_lead_summary_input: Entity<InputState>,
    support_lead_contact_input: Entity<InputState>,
    support_rules_category_input: Entity<InputState>,
    support_group_search_input: Entity<InputState>,
    support_group_prompt_target: String,
    support_rules_category_sync: bool,
    support_group_search_sync: bool,
    contacts_search_input: Entity<InputState>,
    contact_remark_input: Entity<InputState>,
    contact_request_input: Entity<InputState>,
    requests_search_input: Entity<InputState>,
    thread_search_input: Entity<InputState>,
    global_search_input: Entity<InputState>,
    group_member_search_input: Entity<InputState>,
    mention_search_input: Entity<InputState>,
    input_state: Entity<InputState>,
    trace_enabled: bool,
    _subscriptions: Vec<Subscription>,
}

impl Drop for ChatView {
    fn drop(&mut self) {
        if let Some(stop) = &self.login_stop {
            stop.store(true, Ordering::Relaxed);
        }
        if let Some(stop) = &self.stream_stop {
            stop.store(true, Ordering::Relaxed);
        }
        self.media_stop.store(true, Ordering::Relaxed);
        self.outbound_stop.store(true, Ordering::Relaxed);
        self.ai_stream_stop.store(true, Ordering::Relaxed);
        self.support.stop_automation();
        self.video_anim_seq = self.video_anim_seq.wrapping_add(1);
        self.voice_player.stop();
    }
}

impl ChatView {
    pub fn new(
        hub: Option<Arc<HubClient>>,
        initial_status: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        window.set_window_title("Agent WeChat — GPUI Phase 3");
        let input_state = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Type a message (Enter to send; CJK IME and color emoji enabled)")
        });
        let ai_base_url_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("https://api.openai.com/v1"));
        let ai_api_key_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("API key (leave blank to keep the stored key)")
                .masked(true)
        });
        let ai_model_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Current model id"));
        let ai_new_model_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Add model id, e.g. gpt-4o-mini"));
        let ai_draft = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Ask the configured AI model (Enter to send)")
        });
        let contacts_search_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Search contacts or enter a WeChat ID")
        });
        let contact_remark_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Add a remark"));
        let contact_request_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Say hello (optional)"));
        let requests_search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search friend requests"));
        let thread_search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search in this conversation"));
        let global_search_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Search contacts, groups or messages")
        });
        let group_member_search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search group members"));
        let mention_search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search members to mention"));
        let support_default_prompt_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Leave empty to use the built-in prompt")
        });
        let support_draft_input = cx
            .new(|cx| InputState::new(window, cx).placeholder("Generate a draft or type a reply"));
        let support_prompt_override_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Leave empty to use the account default")
        });
        let support_rules_text_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Write the full message that will be sent")
        });
        let support_b3_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Comma separated; empty accepts all")
        });
        let support_b4_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Comma separated blocklist keywords")
        });
        let support_lead_summary_input = cx
            .new(|cx| InputState::new(window, cx).placeholder("Lead summary (max 80 characters)"));
        let support_lead_contact_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Masked contact"));
        let support_rules_category_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Custom category"));
        let support_group_search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search support groups"));
        let mut subscriptions = Vec::new();
        subscriptions.push(cx.subscribe_in(
            &input_state,
            window,
            move |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    this.maybe_open_mention_picker(cx);
                    cx.notify();
                }
                InputEvent::PressEnter {
                    secondary: false,
                    shift: false,
                } => this.send(window, cx),
                _ => {}
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &contacts_search_input,
            window,
            move |this, _, event: &InputEvent, _, cx| match event {
                InputEvent::Change => cx.notify(),
                InputEvent::PressEnter {
                    secondary: false,
                    shift: false,
                } => this.start_chat_with_query(cx),
                _ => {}
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &contact_remark_input,
            window,
            move |this, _, event: &InputEvent, _, cx| match event {
                InputEvent::Change => this.contact_remark_changed(cx),
                InputEvent::PressEnter {
                    secondary: false,
                    shift: false,
                } => this.save_contact_remark_now(cx),
                _ => {}
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &contact_request_input,
            window,
            move |_this, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &requests_search_input,
            window,
            move |this, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    this.requests_search_changed(cx);
                    cx.notify();
                }
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &thread_search_input,
            window,
            move |this, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    this.thread_search_changed(cx);
                    cx.notify();
                }
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &global_search_input,
            window,
            move |this, _, event: &InputEvent, _, cx| match event {
                InputEvent::Change => {
                    this.global_search_changed(cx);
                    cx.notify();
                }
                InputEvent::PressEnter {
                    secondary: false,
                    shift: false,
                } => this.activate_global_search_first(cx),
                _ => {}
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &group_member_search_input,
            window,
            move |this, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    this.member_search_changed(cx);
                    cx.notify();
                }
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &mention_search_input,
            window,
            move |this, _, event: &InputEvent, _, cx| match event {
                InputEvent::Change => {
                    this.mention_search_changed(cx);
                    cx.notify();
                }
                InputEvent::PressEnter {
                    secondary: false,
                    shift: false,
                } => this.search_mentions(cx),
                _ => {}
            },
        ));
        for input in [
            &ai_base_url_input,
            &ai_api_key_input,
            &ai_model_input,
            &ai_new_model_input,
        ] {
            subscriptions.push(cx.subscribe_in(
                input,
                window,
                move |_this, _, event: &InputEvent, _, cx| {
                    if matches!(event, InputEvent::Change) {
                        cx.notify();
                    }
                },
            ));
        }
        subscriptions.push(cx.subscribe_in(
            &ai_draft,
            window,
            move |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => cx.notify(),
                InputEvent::PressEnter {
                    secondary: false,
                    shift: false,
                } => this.send_ai_chat(window, cx),
                _ => {}
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &support_default_prompt_input,
            window,
            move |this, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    let value = this
                        .support_default_prompt_input
                        .read(cx)
                        .value()
                        .to_string();
                    this.support_change_default_prompt(value, cx);
                }
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &support_draft_input,
            window,
            move |this, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    let value = this.support_draft_input.read(cx).value().to_string();
                    this.support_change_draft(value, cx);
                }
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &support_prompt_override_input,
            window,
            move |this, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    let value = this
                        .support_prompt_override_input
                        .read(cx)
                        .value()
                        .to_string();
                    this.support_change_prompt_override(value, cx);
                }
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &support_rules_text_input,
            window,
            move |this, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    let value = this.support_rules_text_input.read(cx).value().to_string();
                    this.support_apply_rules_text(value);
                    cx.notify();
                }
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &support_b3_input,
            window,
            move |this, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    let value = this.support_b3_input.read(cx).value().to_string();
                    this.support_patch_rules(|rules| rules.b3 = value);
                    cx.notify();
                }
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &support_b4_input,
            window,
            move |this, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    let value = this.support_b4_input.read(cx).value().to_string();
                    this.support_patch_rules(|rules| rules.b4 = value);
                    cx.notify();
                }
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &support_lead_summary_input,
            window,
            move |this, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    let value: String = this
                        .support_lead_summary_input
                        .read(cx)
                        .value()
                        .chars()
                        .take(SUPPORT_LEAD_SUMMARY_MAX_CHARS)
                        .collect();
                    if let Some(lead) = this.support.draft_lead.as_mut() {
                        lead.summary = value;
                    }
                    cx.notify();
                }
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &support_lead_contact_input,
            window,
            move |this, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    let value = this.support_lead_contact_input.read(cx).value().to_string();
                    if let Some(lead) = this.support.draft_lead.as_mut() {
                        lead.contact = value;
                    }
                    cx.notify();
                }
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &support_rules_category_input,
            window,
            move |this, _, event: &InputEvent, _, cx| {
                if matches!(
                    event,
                    InputEvent::PressEnter {
                        secondary: false,
                        shift: false
                    }
                ) {
                    let value = this
                        .support_rules_category_input
                        .read(cx)
                        .value()
                        .trim()
                        .to_owned();
                    this.support_add_custom_category(value, cx);
                }
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &support_group_search_input,
            window,
            move |this, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    this.support_group_search_changed(cx);
                }
            },
        ));

        let mut this = Self {
            hub,
            state: ChatState::default(),
            status: initial_status,
            accounts_seq: 0,
            login_attempt: None,
            login_stage: None,
            login_detail: None,
            login_busy: false,
            login_seq: 0,
            login_stop: None,
            qr_file: None,
            qr_generation: None,
            refresh_seq: 0,
            stream_seq: 0,
            stream_stop: None,
            stream_status: "idle".into(),
            stream_connected_before: false,
            voice_player: VoicePlayer::new(),
            media_images: HashMap::new(),
            media_fetching: HashSet::new(),
            media_stop: Arc::new(AtomicBool::new(false)),
            media_seq: 0,
            video_playback: None,
            video_anim_seq: 0,
            auto_voice_played: HashSet::new(),
            attachments: Vec::new(),
            attach_seq: 0,
            outbound_stop: Arc::new(AtomicBool::new(false)),
            active_view: RailView::Chats,
            settings_category: SettingsCategory::Account,
            settings_account: None,
            account_refreshing: false,
            logging_out: false,
            offline_toggling: false,
            account_settings: None,
            settings_loading: false,
            settings_error: None,
            settings_saving_kind: None,
            settings_seq: 0,
            cache_purging: false,
            cache_purge_result: None,
            purge_confirm: None,
            ai_config: None,
            ai_config_loading: false,
            ai_config_error: None,
            ai_form_models: Vec::new(),
            ai_form_reasoning: String::new(),
            ai_saving: false,
            ai_pulling: false,
            ai_notice: None,
            ai_pull_note: None,
            ai_form_error: None,
            ai_base_url_input,
            ai_api_key_input,
            ai_model_input,
            ai_new_model_input,
            ai_sessions: Vec::new(),
            ai_archived: Vec::new(),
            ai_active_id: None,
            ai_loaded_account: None,
            ai_draft,
            ai_streaming: false,
            ai_stream_stop: Arc::new(AtomicBool::new(false)),
            ai_error: None,
            ai_seq: 0,
            ai_config_seq: 0,
            ai_inputs_sync_pending: false,
            draft_threads: Vec::new(),
            contacts: contacts_ui::ContactsState::default(),
            requests: requests_ui::RequestsState::default(),
            groups: groups_ui::GroupsState::default(),
            search: search_ui::GlobalSearchState::default(),
            support: support_ui::SupportState::new(),
            support_default_prompt_input,
            support_draft_input,
            support_prompt_override_input,
            support_rules_text_input,
            support_b3_input,
            support_b4_input,
            support_lead_summary_input,
            support_lead_contact_input,
            support_rules_category_input,
            support_group_search_input,
            support_group_prompt_target: String::new(),
            support_rules_category_sync: false,
            support_group_search_sync: false,
            contacts_search_input,
            contact_remark_input,
            contact_request_input,
            requests_search_input,
            thread_search_input,
            global_search_input,
            group_member_search_input,
            mention_search_input,
            input_state,
            trace_enabled: std::env::var_os("GPUI_POC_TRACE").is_some(),
            _subscriptions: subscriptions,
        };
        if this.hub.is_some() {
            this.load_accounts(cx);
        }
        if let Some(path) = std::env::var_os("GPUI_POC_VIDEO") {
            this.load_video(PathBuf::from(path), cx);
        }
        this
    }

    fn set_active_view(&mut self, view: RailView, cx: &mut Context<Self>) {
        self.active_view = view;
        match view {
            RailView::Contacts => self.contacts_view_activated(cx),
            RailView::Requests => self.requests_view_activated(cx),
            RailView::Settings => {
                if self.settings_category == SettingsCategory::Ai {
                    self.ensure_ai_config(false, cx);
                } else {
                    self.load_settings_account(cx);
                    if self.settings_category == SettingsCategory::Cache {
                        self.load_account_settings(false, cx);
                    }
                }
            }
            RailView::Ai => self.ensure_ai_config(false, cx),
            RailView::Support => self.support_view_activated(cx),
            _ => {}
        }
        self.trace(serde_json::json!({
            "event": "view.select",
            "view": view.as_str(),
        }));
        cx.notify();
    }

    fn open_ai_settings(&mut self, cx: &mut Context<Self>) {
        self.active_view = RailView::Settings;
        self.settings_category = SettingsCategory::Ai;
        self.ensure_ai_config(false, cx);
        self.trace(serde_json::json!({
            "event": "view.select",
            "view": "settings.ai",
        }));
        cx.notify();
    }

    fn trace(&self, value: serde_json::Value) {
        if self.trace_enabled {
            eprintln!("[gpui-trace] {value}");
        }
    }

    fn status(&mut self, message: impl Into<String>, cx: &mut Context<Self>) {
        self.status = message.into();
        cx.notify();
    }

    fn invalidate_refreshes(&mut self) {
        self.refresh_seq = self.refresh_seq.wrapping_add(1);
    }

    fn load_accounts(&mut self, cx: &mut Context<Self>) {
        let Some(hub) = self.hub.clone() else { return };
        self.accounts_seq = self.accounts_seq.wrapping_add(1);
        let seq = self.accounts_seq;
        self.status("Loading accounts…", cx);
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { hub.list_accounts() })
                .await;
            let _ = this.update(cx, |this, cx| {
                if seq != this.accounts_seq {
                    return;
                }
                match result {
                    Ok(accounts) => this.apply_accounts(&accounts, cx),
                    Err(error) => {
                        this.trace(serde_json::json!({
                            "event": "accounts.error",
                            "error": format!("{error:#}"),
                        }));
                        this.status(format!("Hub request failed: {error:#}"), cx);
                    }
                }
            });
        })
        .detach();
    }

    fn apply_accounts(&mut self, accounts: &[AccountSummary], cx: &mut Context<Self>) {
        let previous = self.state.account.clone();
        for account in accounts {
            self.trace(serde_json::json!({
                "event": "account",
                "id": account.id,
                "authenticated": account.authenticated,
                "savedLogin": account.saved_login,
                "alias": account.alias,
                "connection": account.connection,
            }));
        }
        let selected = self.state.set_accounts(accounts);
        self.reset_account_panels(selected.as_deref(), cx);
        match selected {
            Some(id) => {
                if previous.as_deref() != Some(id.as_str()) || !self.state.is_signed_in() {
                    self.state.clear_chat();
                    self.reset_media_view();
                    self.stop_events();
                    self.invalidate_refreshes();
                }
                if self.state.is_signed_in() {
                    self.status(format!("Hub account: {id} (signed in)"), cx);
                    self.trace(serde_json::json!({
                        "event": "account.selected",
                        "id": id,
                        "signedIn": true,
                    }));
                    self.refresh(cx);
                    self.start_events(cx);
                } else {
                    self.stop_events();
                    self.status(format!("Hub account: {id} (signed out)"), cx);
                    self.trace(serde_json::json!({
                        "event": "account.selected",
                        "id": id,
                        "signedIn": false,
                    }));
                    self.maybe_auto_login(cx);
                }
            }
            None => {
                self.state.clear_chat();
                self.reset_media_view();
                self.stop_events();
                self.stop_login();
                self.invalidate_refreshes();
                self.trace(serde_json::json!({ "event": "accounts.empty" }));
                self.status("No accounts on this hub", cx);
            }
        }
    }

    fn maybe_auto_login(&mut self, cx: &mut Context<Self>) {
        let active = self
            .login_attempt
            .as_ref()
            .is_some_and(|attempt| !attempt.stage().is_terminal());
        if std::env::var_os("GPUI_POC_QR").is_some()
            && std::env::var_os(CONFIG_OVERRIDE).is_some()
            && !self.login_busy
            && !active
        {
            self.start_login(cx);
        }
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        if !self.state.is_signed_in() {
            return;
        }
        let (Some(hub), Some(account)) = (self.hub.clone(), self.state.account.clone()) else {
            return;
        };
        let thread = self.state.selected_thread.clone();
        let trace_account = account.clone();
        self.refresh_seq = self.refresh_seq.wrapping_add(1);
        let seq = self.refresh_seq;
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    tasks::fetch_snapshot(&hub, &account, thread.as_deref())
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if seq != this.refresh_seq {
                    return;
                }
                match result {
                    Ok(snapshot) => {
                        this.trace_snapshot(&trace_account, &snapshot);
                        let selected_before = this.state.selected_thread.clone();
                        let hub_ids: HashSet<String> = snapshot
                            .threads
                            .iter()
                            .map(|thread| thread.id.clone())
                            .collect();
                        this.draft_threads
                            .retain(|draft| !hub_ids.contains(&draft.id));
                        let draft_ids: HashSet<String> = this
                            .draft_threads
                            .iter()
                            .map(|draft| draft.id.clone())
                            .collect();
                        let selected_draft = selected_before
                            .as_ref()
                            .filter(|id| draft_ids.contains(*id))
                            .cloned();
                        let selected_was_same = snapshot.selected_thread == selected_draft;
                        let keep_messages = selected_draft.is_some() && !selected_was_same;
                        let mut threads = snapshot.threads;
                        for draft in this.draft_threads.iter().rev() {
                            threads.insert(0, draft.clone());
                        }
                        let selected = selected_draft.or(snapshot.selected_thread);
                        let messages = if keep_messages {
                            this.state.messages.clone()
                        } else {
                            snapshot.messages
                        };
                        this.state.apply_snapshot(threads, selected, messages);
                        this.apply_contact_names();
                        if let Some(thread) = this.active_thread().cloned() {
                            if thread.kind == "group" {
                                this.ensure_group_context(&thread.id, cx);
                            }
                            if thread.unread_count.unwrap_or(0) > 0 {
                                this.mark_thread_read(thread, cx);
                            }
                        }
                        this.load_visible_media(cx);
                        if std::env::var_os("GPUI_POC_VOICE").is_some()
                            && std::env::var_os(CONFIG_OVERRIDE).is_some()
                            && let Some(id) = this
                                .state
                                .messages
                                .iter()
                                .find(|message| message.kind == 34)
                                .map(|message| message.id.clone())
                            && this.auto_voice_played.insert(id.clone())
                        {
                            this.play_voice(id, cx);
                        }
                        cx.notify();
                    }
                    Err(error) => {
                        this.trace(serde_json::json!({
                            "event": "snapshot.error",
                            "error": format!("{error:#}"),
                        }));
                        this.status(format!("Refresh failed: {error:#}"), cx);
                    }
                }
            });
        })
        .detach();
    }

    fn trace_snapshot(&self, account: &str, snapshot: &tasks::ChatSnapshot) {
        if !self.trace_enabled {
            return;
        }
        let threads = snapshot
            .threads
            .iter()
            .map(|thread| {
                serde_json::json!({
                    "id": thread.id,
                    "kind": thread.kind,
                    "displayName": thread.display_name,
                    "peerId": thread.peer_id,
                    "unreadCount": thread.unread_count,
                    "muted": thread.muted,
                    "pinned": thread.pinned,
                    "preview": thread.last_message.as_ref().map(|preview| preview.text.clone()),
                })
            })
            .collect::<Vec<_>>();
        let messages = snapshot
            .messages
            .iter()
            .map(|message| {
                serde_json::json!({
                    "id": message.id,
                    "direction": message.direction,
                    "type": message.kind,
                    "senderId": message.sender_id,
                    "body": message.body,
                    "quote": message.quote.as_ref().and_then(|quote| quote.embedded_text.clone()),
                    "recalled": message.recall.is_some(),
                    "createdAt": message.created_at,
                })
            })
            .collect::<Vec<_>>();
        self.trace(serde_json::json!({
            "event": "snapshot",
            "account": account,
            "selected": snapshot.selected_thread,
            "threads": threads,
            "messages": messages,
        }));
    }

    fn select_thread(&mut self, id: String, cx: &mut Context<Self>) {
        let thread = self
            .state
            .threads
            .iter()
            .find(|thread| thread.id == id)
            .cloned();
        if !self.state.select_thread(id) {
            if let Some(thread) = thread
                && thread.unread_count.unwrap_or(0) > 0
            {
                self.mark_thread_read(thread, cx);
            }
            return;
        }
        self.reset_media_view();
        self.groups.clear_conversation_state();
        if let Some(thread) = thread {
            if thread.kind == "group" {
                self.ensure_group_context(&thread.id, cx);
            }
            self.mark_thread_read(thread, cx);
        }
        cx.notify();
        self.refresh(cx);
    }

    fn pick_attachments(&mut self, cx: &mut Context<Self>) {
        if !self.state.is_signed_in() {
            self.status("Sign in before attaching files", cx);
            return;
        }
        let receiver = cx.prompt_for_paths(gpui_kit::PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Attach files".into()),
        });
        cx.spawn(async move |this, cx| {
            let chosen = receiver.await;
            let _ = this.update(cx, |this, cx| {
                let paths = match chosen {
                    Ok(Ok(Some(paths))) => paths,
                    Ok(Ok(None)) | Err(_) => {
                        this.status("Attachment selection cancelled", cx);
                        return;
                    }
                    Ok(Err(error)) => {
                        this.status(format!("Attachment dialog failed: {error:#}"), cx);
                        return;
                    }
                };
                let mut staged = 0usize;
                for path in paths {
                    let Some(name) = path
                        .file_name()
                        .and_then(|name| name.to_str())
                        .filter(|name| !name.trim().is_empty())
                        .map(str::to_owned)
                    else {
                        continue;
                    };
                    let size = std::fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0);
                    let kind = media::outbound_kind_for_file(
                        &name,
                        Some(media::content_type_for_filename(&name)),
                    );
                    if size == 0 || size > kind.max_source_bytes() {
                        this.status(format!("Attachment skipped: {} (size limit)", name), cx);
                        continue;
                    }
                    this.attach_seq = this.attach_seq.wrapping_add(1);
                    let id = format!("att-{}", this.attach_seq);
                    this.attachments.push(StagedAttachment {
                        id,
                        path,
                        name: name.clone(),
                        size,
                        kind,
                    });
                    staged += 1;
                    this.trace(serde_json::json!({
                        "event": "media.attach.staged",
                        "name": name,
                        "kind": kind.as_str(),
                        "bytes": size,
                    }));
                }
                if staged > 0 {
                    this.status(
                        format!("Staged {staged} attachment(s); press Send to upload",),
                        cx,
                    );
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn remove_attachment(&mut self, id: &str) {
        self.attachments.retain(|attachment| attachment.id != id);
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.input_state.read(cx).value().trim().to_owned();
        let staged = self.attachments.len();
        if text.is_empty() && staged == 0 {
            return;
        }
        if std::env::var_os(SEND_OPT_IN).is_none() {
            self.status(
                format!("Send not enabled (set {SEND_OPT_IN}=1 for an isolated test hub)"),
                cx,
            );
            return;
        }
        if !self.state.is_signed_in() {
            self.status("Sign in before sending messages", cx);
            return;
        }
        if self.groups.send_denied {
            self.status("Sending is disabled after a permission refusal", cx);
            return;
        }
        let (Some(hub), Some(account), Some(thread)) = (
            self.hub.clone(),
            self.state.account.clone(),
            self.state.selected_thread.clone(),
        ) else {
            self.status("Select an account and a thread before sending", cx);
            return;
        };
        let mentions = if !text.is_empty() {
            self.build_mentions_for_send(&text)
        } else {
            None
        };
        let quote = self.quote_target();
        let options = SendTextOptions {
            quote: quote.clone(),
            mentions: mentions.clone(),
            idempotency_key: None,
        };
        self.groups.reply_to = None;
        self.groups.mention_picker_open = false;
        self.groups.registered_mentions.clear();
        let attachments = std::mem::take(&mut self.attachments);
        self.input_state
            .update(cx, |state, cx| state.set_value("", window, cx));
        if !text.is_empty() {
            self.status("Sending…", cx);
            self.trace(serde_json::json!({
                "event": "send.request",
                "account": account,
                "thread": thread,
                "text": text,
                "quoted": quote.is_some(),
                "mentions": mentions.as_ref().map(|mentions| serde_json::json!({
                    "all": mentions.all,
                    "userIds": mentions.user_ids,
                    "positions": mentions.positions.len(),
                })),
            }));
            let thread_for_bg = thread.clone();
            let thread_for_record = thread.clone();
            let text_for_bg = text.clone();
            let account_for_bg = account.clone();
            cx.spawn(async move |this, cx| {
                let result = cx
                    .background_spawn(async move {
                        hub.send_text_with(&account_for_bg, &thread_for_bg, &text_for_bg, options)
                    })
                    .await;
                let _ = this.update(cx, |this, cx| match result {
                    Ok(intent) => {
                        this.trace(serde_json::json!({
                            "event": "send.result",
                            "thread": thread_for_record,
                            "text": text,
                            "intent": intent.id,
                            "state": intent.state,
                            "localMessageId": intent.local_message_id,
                        }));
                        this.status(format!("Send intent {} ({})", intent.id, intent.state), cx);
                        // A person-authored accepted send updates the human-priority
                        // anchor and cancels any queued automatic reply.
                        if matches!(intent.state.as_str(), "accepted" | "queued" | "submitting")
                            && !this.support.account.is_empty()
                        {
                            wechat_hub_client::support::human_at::record_human_message(
                                &this.support.store,
                                &this.support.account,
                                &thread_for_record,
                                Some(wechat_hub_client::support::store::now_millis()),
                            );
                            if let Some(automation) = &this.support.automation {
                                automation.send(
                                    wechat_hub_client::support::lifecycle::SupportCommand::Wake,
                                );
                            }
                        }
                        if let Some(thread) = this
                            .state
                            .threads
                            .iter()
                            .find(|thread| thread.id == thread_for_record)
                            .cloned()
                        {
                            this.mark_thread_read(thread, cx);
                        }
                        this.refresh(cx);
                    }
                    Err(error) => {
                        this.apply_send_error(&error);
                        this.trace(serde_json::json!({
                            "event": "send.error",
                            "thread": thread_for_record,
                            "text": text,
                            "error": format!("{error:#}"),
                        }));
                        this.status(format!("Send failed: {error:#}"), cx);
                    }
                });
            })
            .detach();
        }
        for attachment in attachments {
            self.send_attachment(account.clone(), thread.clone(), attachment, cx);
        }
    }

    fn send_attachment(
        &mut self,
        account: String,
        thread: String,
        attachment: StagedAttachment,
        cx: &mut Context<Self>,
    ) {
        let Some(hub) = self.hub.clone() else {
            return;
        };
        let stop = self.outbound_stop.clone();
        self.status(
            format!(
                "Uploading {} ({})",
                attachment.name,
                attachment.kind.label()
            ),
            cx,
        );
        self.trace(serde_json::json!({
            "event": "media.send.request",
            "account": account,
            "thread": thread,
            "name": attachment.name,
            "kind": attachment.kind.as_str(),
            "bytes": attachment.size,
        }));
        cx.spawn(async move |this, cx| {
            let trace_account = account.clone();
            let trace_thread = thread.clone();
            let name = attachment.name.clone();
            let kind = attachment.kind;
            let result = cx
                .background_spawn(async move {
                    tasks::send_outbound_media(
                        &hub,
                        &account,
                        &thread,
                        tasks::OutboundAttachment {
                            path: &attachment.path,
                            filename: &attachment.name,
                            kind: attachment.kind,
                        },
                        tasks::OutboundMediaOptions::new(
                            Duration::from_millis(500),
                            Duration::from_secs(300),
                        ),
                        || stop.load(Ordering::Relaxed),
                    )
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(sent) => {
                        this.trace(serde_json::json!({
                            "event": "media.send.result",
                            "account": trace_account,
                            "thread": trace_thread,
                            "name": name,
                            "kind": kind.as_str(),
                            "sourceId": sent.source.id,
                            "jobId": sent.job.id,
                            "state": sent.job.state,
                            "serverMessageId": sent.job.server_message_id,
                        }));
                        this.status(
                            format!("Attachment sent: {} ({})", name, sent.job.state),
                            cx,
                        );
                        this.refresh(cx);
                    }
                    Err(error) => {
                        this.trace(serde_json::json!({
                            "event": "media.send.error",
                            "account": trace_account,
                            "thread": trace_thread,
                            "name": name,
                            "kind": kind.as_str(),
                            "problem": error.problem.kind.as_str(),
                            "retryable": error.problem.retryable,
                            "code": error.problem.code,
                            "sourceId": error.source.as_ref().map(|source| source.id.clone()),
                            "jobId": error.job.as_ref().map(|job| job.id.clone()),
                            "jobState": error.job.as_ref().map(|job| job.state.clone()),
                            "detail": error.detail,
                        }));
                        this.status(
                            format!("Attachment send failed: {}", error.problem.kind.title()),
                            cx,
                        );
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn stop_login(&mut self) {
        if let Some(stop) = self.login_stop.take() {
            stop.store(true, Ordering::Relaxed);
        }
        self.login_seq = self.login_seq.wrapping_add(1);
        self.login_busy = false;
    }

    fn start_login(&mut self, cx: &mut Context<Self>) {
        let (Some(hub), Some(account)) = (self.hub.clone(), self.state.account.clone()) else {
            self.status("Select an account before starting QR login", cx);
            return;
        };
        if self.state.is_signed_in() {
            self.status("Account is already signed in", cx);
            return;
        }
        if self.login_busy {
            self.status("QR login is already in progress", cx);
            return;
        }
        self.stop_login();
        self.login_seq = self.login_seq.wrapping_add(1);
        let seq = self.login_seq;
        let stop = Arc::new(AtomicBool::new(false));
        self.login_stop = Some(stop.clone());
        self.login_busy = true;
        self.login_attempt = None;
        self.login_stage = Some(LoginStage::Pending);
        self.login_detail = None;
        self.qr_file = None;
        self.qr_generation = None;
        self.status("Starting QR login…", cx);
        self.trace(serde_json::json!({
            "event": "login.start",
            "account": account,
        }));

        let (sender, receiver): (Sender<LoginMsg>, Receiver<LoginMsg>) = channel::unbounded();
        std::thread::spawn(move || {
            let result = (|| -> anyhow::Result<()> {
                let started = hub.start_login(&account)?;
                if sender
                    .send_blocking(LoginMsg::Started(started.clone()))
                    .is_err()
                {
                    return Ok(());
                }
                tasks::follow_login(
                    &hub,
                    &account,
                    &started.id,
                    Duration::from_millis(900),
                    || stop.load(Ordering::Relaxed) || sender.is_closed(),
                    |update| sender.send_blocking(LoginMsg::Update(update)).is_ok(),
                )
            })();
            if let Err(error) = result {
                let _ = sender.send_blocking(LoginMsg::Error(format!("{error:#}")));
            }
        });

        cx.spawn(async move |this, cx| {
            while let Ok(message) = receiver.recv().await {
                let alive = this.update(cx, |this, cx| {
                    if seq != this.login_seq {
                        return false;
                    }
                    this.on_login_msg(message, cx);
                    true
                });
                if !alive.unwrap_or(false) {
                    break;
                }
            }
        })
        .detach();
    }

    fn on_login_msg(&mut self, message: LoginMsg, cx: &mut Context<Self>) {
        match message {
            LoginMsg::Started(attempt) => {
                self.trace(serde_json::json!({
                    "event": "login.started",
                    "attempt": attempt.id,
                    "state": attempt.state,
                }));
                self.login_attempt = Some(attempt);
                self.login_busy = true;
            }
            LoginMsg::Update(update) => {
                let stage = update.stage;
                let detail = update.detail.clone();
                self.login_attempt = Some(update.attempt.clone());
                self.login_stage = Some(stage);
                self.login_detail = detail.clone();
                let mut qr_len = 0;
                if let Some(png) = update.qr_png {
                    qr_len = png.len();
                    self.install_qr(&png, Some(update.qr_generation), cx);
                }
                self.trace(serde_json::json!({
                    "event": "login.update",
                    "attempt": update.attempt.id,
                    "state": update.attempt.state,
                    "stage": stage.label(),
                    "terminal": stage.is_terminal(),
                    "succeeded": stage == LoginStage::Succeeded,
                    "generation": update.qr_generation,
                    "qrBytes": qr_len,
                    "detail": detail,
                }));
                if stage.is_terminal() {
                    self.login_busy = false;
                    if let Some(stop) = self.login_stop.take() {
                        stop.store(true, Ordering::Relaxed);
                    }
                    if stage != LoginStage::Succeeded {
                        self.qr_file = None;
                        self.qr_generation = None;
                    }
                    let suffix = detail
                        .map(|value| format!(" — {value}"))
                        .unwrap_or_default();
                    match stage {
                        LoginStage::Succeeded => {
                            self.status(format!("QR login succeeded{suffix}"), cx);
                            self.load_accounts(cx);
                        }
                        _ => self.status(
                            format!("QR login {}{suffix}", stage.label().to_lowercase()),
                            cx,
                        ),
                    }
                } else {
                    let suffix = detail
                        .map(|value| format!(" — {value}"))
                        .unwrap_or_default();
                    self.status(format!("QR login: {}{suffix}", stage.label()), cx);
                }
            }
            LoginMsg::Error(error) => {
                self.login_busy = false;
                self.trace(serde_json::json!({
                    "event": "login.error",
                    "error": error,
                }));
                self.status(format!("QR login failed: {error}"), cx);
            }
        }
    }

    fn cancel_login(&mut self, cx: &mut Context<Self>) {
        let (Some(hub), Some(account), Some(attempt)) = (
            self.hub.clone(),
            self.state.account.clone(),
            self.login_attempt.clone(),
        ) else {
            self.status("No QR login to cancel", cx);
            return;
        };
        if attempt.stage().is_terminal() {
            self.status("QR login has already finished", cx);
            return;
        }
        let seq = self.login_seq;
        self.status("Cancelling QR login…", cx);
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { hub.cancel_login(&account, &attempt.id) })
                .await;
            let _ = this.update(cx, |this, cx| {
                if seq != this.login_seq {
                    return;
                }
                match result {
                    Ok(attempt) => {
                        if let Some(stop) = this.login_stop.take() {
                            stop.store(true, Ordering::Relaxed);
                        }
                        this.login_seq = this.login_seq.wrapping_add(1);
                        this.login_busy = false;
                        let stage = attempt.stage();
                        this.login_stage = Some(stage);
                        this.login_attempt = Some(attempt.clone());
                        this.qr_file = None;
                        this.qr_generation = None;
                        this.login_detail = attempt.detail().map(str::to_owned);
                        this.trace(serde_json::json!({
                            "event": "login.cancelled",
                            "attempt": attempt.id,
                            "state": attempt.state,
                            "stage": stage.label(),
                        }));
                        this.status(format!("QR login {}", stage.label().to_lowercase()), cx);
                    }
                    Err(error) => {
                        this.trace(serde_json::json!({
                            "event": "login.cancel.error",
                            "error": format!("{error:#}"),
                        }));
                        this.status(format!("Cancel failed: {error:#}"), cx);
                    }
                }
            });
        })
        .detach();
    }

    fn install_qr(&mut self, png: &[u8], generation: Option<u64>, cx: &mut Context<Self>) {
        use std::io::Write;
        match NamedTempFile::with_suffix(".png").and_then(|mut file| {
            file.write_all(png)?;
            file.flush()?;
            Ok(file)
        }) {
            Ok(file) => {
                self.qr_file = Some(file);
                self.qr_generation = generation;
                cx.notify();
            }
            Err(error) => self.status(format!("Cannot store QR image: {error:#}"), cx),
        }
    }

    fn reset_media_view(&mut self) {
        self.media_stop.store(true, Ordering::Relaxed);
        self.media_stop = Arc::new(AtomicBool::new(false));
        self.media_seq = self.media_seq.wrapping_add(1);
        self.media_images.clear();
        self.media_fetching.clear();
        self.video_anim_seq = self.video_anim_seq.wrapping_add(1);
        self.video_playback = None;
        self.auto_voice_played.clear();
        self.attachments.clear();
    }

    fn load_visible_media(&mut self, cx: &mut Context<Self>) {
        if !self.state.is_signed_in() {
            return;
        }
        let items = self
            .state
            .messages
            .iter()
            .filter_map(|message| {
                MediaViewKind::for_message(message).map(|kind| (message.id.clone(), kind))
            })
            .collect::<Vec<_>>();
        for (message_id, kind) in items {
            if self.state.media_state(&message_id).is_some() {
                continue;
            }
            match kind {
                MediaViewKind::Image | MediaViewKind::Sticker => {
                    self.load_media_image(message_id, kind, "image", cx)
                }
                MediaViewKind::Video => {
                    self.load_media_image(message_id, MediaViewKind::VideoPoster, "poster", cx)
                }
                MediaViewKind::File => self.lookup_media_file(message_id, cx),
                MediaViewKind::Voice | MediaViewKind::VideoPoster => {}
            }
        }
    }

    fn load_media_image(
        &mut self,
        message_id: String,
        kind: MediaViewKind,
        slot: &'static str,
        cx: &mut Context<Self>,
    ) {
        let key = format!("{message_id}:{slot}");
        if self.media_images.contains_key(&key) || self.media_fetching.contains(&key) {
            return;
        }
        let (Some(hub), Some(account)) = (self.hub.clone(), self.state.account.clone()) else {
            return;
        };
        if !self.state.is_signed_in() {
            return;
        }
        self.media_fetching.insert(key.clone());
        self.state.set_media_loading(&message_id);
        let seq = self.media_seq;
        let stop = self.media_stop.clone();
        let trace_id = message_id.clone();
        let trace_key = key.clone();
        let quality = kind.suggested_quality().as_str();
        self.trace(serde_json::json!({
            "event": "media.request",
            "messageId": trace_id,
            "kind": kind.as_str(),
            "slot": slot,
            "quality": quality,
            "allowTransfer": true,
        }));
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    tasks::fetch_message_media(
                        &hub,
                        &account,
                        &message_id,
                        kind,
                        tasks::MediaFetchOptions::new(
                            true,
                            Duration::from_millis(120),
                            Duration::from_secs(25),
                        ),
                        || stop.load(Ordering::Relaxed),
                    )
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if seq != this.media_seq {
                    return;
                }
                this.media_fetching.remove(&trace_key);
                match result {
                    Ok(MediaFetchOutcome::Ready(fetched)) => {
                        this.state
                            .set_media_ready(&trace_id, fetched.assets.clone());
                        match media_ui::decode_image(&fetched.bytes) {
                            Ok(decoded) => {
                                this.media_images.insert(trace_key.clone(), decoded.image);
                                this.trace(serde_json::json!({
                                    "event": "media.ready",
                                    "messageId": trace_id,
                                    "kind": kind.as_str(),
                                    "slot": slot,
                                    "assetId": fetched.asset.id,
                                    "contentType": fetched.asset.content_type,
                                    "bytes": fetched.bytes.len(),
                                    "width": decoded.width,
                                    "height": decoded.height,
                                }));
                                this.trace(serde_json::json!({
                                    "event": "media.image.ready",
                                    "messageId": trace_id,
                                    "kind": kind.as_str(),
                                    "slot": slot,
                                    "width": decoded.width,
                                    "height": decoded.height,
                                }));
                                let label = fetched
                                    .asset
                                    .filename
                                    .clone()
                                    .unwrap_or_else(|| slot.to_owned());
                                this.status(
                                    format!("Media ready: {label} ({} bytes)", fetched.bytes.len()),
                                    cx,
                                );
                            }
                            Err(error) => {
                                let problem = MediaProblem::unsupported("image_decode_failed");
                                this.state.set_media_failure(
                                    &trace_id,
                                    fetched.assets,
                                    problem.clone(),
                                );
                                this.trace(serde_json::json!({
                                    "event": "media.error",
                                    "messageId": trace_id,
                                    "kind": kind.as_str(),
                                    "slot": slot,
                                    "problem": problem.kind.as_str(),
                                    "retryable": problem.retryable,
                                    "detail": format!("{error:#}"),
                                }));
                                this.status(format!("Image decode failed: {error:#}"), cx);
                            }
                        }
                    }
                    Ok(MediaFetchOutcome::NeedsTransfer { assets }) => {
                        this.state.set_media_needs_transfer(&trace_id, assets);
                    }
                    Err(error) => {
                        let problem = error.problem.clone();
                        this.state
                            .set_media_failure(&trace_id, error.assets, problem.clone());
                        this.trace(serde_json::json!({
                            "event": "media.error",
                            "messageId": trace_id,
                            "kind": kind.as_str(),
                            "slot": slot,
                            "problem": problem.kind.as_str(),
                            "retryable": problem.retryable,
                            "detail": error.detail,
                        }));
                        this.status(format!("Media failed: {}", problem.kind.as_str()), cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn lookup_media_file(&mut self, message_id: String, cx: &mut Context<Self>) {
        let key = format!("{message_id}:file");
        if self.media_fetching.contains(&key) {
            return;
        }
        let (Some(hub), Some(account)) = (self.hub.clone(), self.state.account.clone()) else {
            return;
        };
        if !self.state.is_signed_in() {
            return;
        }
        self.media_fetching.insert(key.clone());
        self.state.set_media_loading(&message_id);
        let seq = self.media_seq;
        let stop = self.media_stop.clone();
        let trace_id = message_id.clone();
        let trace_key = key.clone();
        self.trace(serde_json::json!({
            "event": "media.request",
            "messageId": trace_id,
            "kind": "file",
            "slot": "file",
            "quality": "best",
            "allowTransfer": false,
        }));
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    tasks::fetch_message_media(
                        &hub,
                        &account,
                        &message_id,
                        MediaViewKind::File,
                        tasks::MediaFetchOptions::new(
                            false,
                            Duration::from_millis(120),
                            Duration::from_secs(25),
                        ),
                        || stop.load(Ordering::Relaxed),
                    )
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if seq != this.media_seq {
                    return;
                }
                this.media_fetching.remove(&trace_key);
                match result {
                    Ok(MediaFetchOutcome::NeedsTransfer { assets }) => {
                        let metadata = media::select_file_metadata(&assets);
                        let filename = metadata.and_then(|asset| asset.filename.clone());
                        let bytes = metadata
                            .and_then(|asset| asset.byte_length.or(asset.advertised_byte_length));
                        let states = assets
                            .iter()
                            .map(|asset| asset.state.clone())
                            .collect::<Vec<_>>();
                        this.state.set_media_needs_transfer(&trace_id, assets);
                        this.trace(serde_json::json!({
                            "event": "media.lookup",
                            "messageId": trace_id,
                            "kind": "file",
                            "slot": "file",
                            "filename": filename,
                            "bytes": bytes,
                            "assetStates": states,
                        }));
                        this.status(
                            format!("File info ready: {}", filename.as_deref().unwrap_or("file")),
                            cx,
                        );
                    }
                    Ok(MediaFetchOutcome::Ready(fetched)) => {
                        this.state
                            .set_media_ready(&trace_id, fetched.assets.clone());
                        this.trace(serde_json::json!({
                            "event": "media.lookup",
                            "messageId": trace_id,
                            "kind": "file",
                            "slot": "file",
                            "filename": fetched.asset.filename,
                            "bytes": fetched.bytes.len(),
                        }));
                    }
                    Err(error) => {
                        let problem = error.problem.clone();
                        this.state
                            .set_media_failure(&trace_id, error.assets, problem.clone());
                        this.trace(serde_json::json!({
                            "event": "media.error",
                            "messageId": trace_id,
                            "kind": "file",
                            "slot": "file",
                            "problem": problem.kind.as_str(),
                            "retryable": problem.retryable,
                            "detail": error.detail,
                        }));
                        this.status(format!("File lookup failed: {}", problem.kind.as_str()), cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn retry_media(
        &mut self,
        message_id: String,
        kind: MediaViewKind,
        slot: &'static str,
        cx: &mut Context<Self>,
    ) {
        let key = format!("{message_id}:{slot}");
        self.media_images.remove(&key);
        self.media_fetching.remove(&key);
        self.state.media.remove(&message_id);
        match kind {
            MediaViewKind::VideoPoster => {
                self.load_media_image(message_id, MediaViewKind::VideoPoster, "poster", cx)
            }
            MediaViewKind::File => self.lookup_media_file(message_id, cx),
            _ => self.load_media_image(message_id, kind, "image", cx),
        }
    }

    fn save_media_file(&mut self, message_id: String, filename: String, cx: &mut Context<Self>) {
        let key = format!("{message_id}:file");
        if self.media_fetching.contains(&key) {
            return;
        }
        let (Some(hub), Some(account)) = (self.hub.clone(), self.state.account.clone()) else {
            return;
        };
        if !self.state.is_signed_in() {
            return;
        }
        let start = dirs::download_dir()
            .or_else(dirs::home_dir)
            .unwrap_or_else(|| PathBuf::from("."));
        let receiver = cx.prompt_for_new_path(&start, Some(&filename));
        self.media_fetching.insert(key.clone());
        self.status("Choose where to save the file…", cx);
        let seq = self.media_seq;
        let stop = self.media_stop.clone();
        let trace_id = message_id.clone();
        let trace_key = key.clone();

        enum SaveOutcome {
            Saved {
                bytes: usize,
                assets: Vec<MediaAsset>,
            },
            Failed {
                problem: MediaProblem,
                assets: Vec<MediaAsset>,
                detail: String,
            },
        }

        cx.spawn(async move |this, cx| {
            let chosen = receiver.await;
            let path = match chosen {
                Ok(Ok(Some(path))) => path,
                Ok(Ok(None)) | Err(_) => {
                    let _ = this.update(cx, |this, cx| {
                        if seq != this.media_seq {
                            return;
                        }
                        this.media_fetching.remove(&trace_key);
                        this.trace(serde_json::json!({
                            "event": "media.file.cancelled",
                            "messageId": trace_id,
                        }));
                        this.status("File save cancelled", cx);
                    });
                    return;
                }
                Ok(Err(error)) => {
                    let _ = this.update(cx, |this, cx| {
                        if seq != this.media_seq {
                            return;
                        }
                        this.media_fetching.remove(&trace_key);
                        this.trace(serde_json::json!({
                            "event": "media.file.error",
                            "messageId": trace_id,
                            "detail": format!("save dialog failed: {error:#}"),
                        }));
                        this.status(format!("Save dialog failed: {error:#}"), cx);
                    });
                    return;
                }
            };
            let _ = this.update(cx, |this, cx| {
                if seq == this.media_seq {
                    this.status("Downloading file…", cx);
                }
            });
            let result = cx
                .background_spawn(async move {
                    let outcome = match tasks::fetch_message_media(
                        &hub,
                        &account,
                        &message_id,
                        MediaViewKind::File,
                        tasks::MediaFetchOptions::new(
                            true,
                            Duration::from_millis(120),
                            Duration::from_secs(30),
                        ),
                        || stop.load(Ordering::Relaxed),
                    ) {
                        Ok(MediaFetchOutcome::Ready(fetched)) => *fetched,
                        Ok(MediaFetchOutcome::NeedsTransfer { assets }) => {
                            return SaveOutcome::Failed {
                                problem: MediaProblem::new(
                                    MediaProblemKind::Unavailable,
                                    false,
                                    Some("media_not_ready".into()),
                                ),
                                assets,
                                detail: "download returned metadata only".into(),
                            };
                        }
                        Err(error) => {
                            return SaveOutcome::Failed {
                                problem: error.problem,
                                assets: error.assets,
                                detail: error.detail,
                            };
                        }
                    };
                    let bytes = outcome.bytes.len();
                    match std::fs::write(&path, &outcome.bytes) {
                        Ok(()) => SaveOutcome::Saved {
                            bytes,
                            assets: outcome.assets,
                        },
                        Err(error) => SaveOutcome::Failed {
                            problem: MediaProblem::new(
                                MediaProblemKind::Unavailable,
                                true,
                                Some("file_save_failed".into()),
                            ),
                            assets: outcome.assets,
                            detail: format!("cannot write file: {error}"),
                        },
                    }
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if seq != this.media_seq {
                    return;
                }
                this.media_fetching.remove(&trace_key);
                match result {
                    SaveOutcome::Saved { bytes, assets } => {
                        this.state.set_media_ready(&trace_id, assets);
                        this.trace(serde_json::json!({
                            "event": "media.file.saved",
                            "messageId": trace_id,
                            "bytes": bytes,
                        }));
                        this.status(format!("File saved ({bytes} bytes)"), cx);
                    }
                    SaveOutcome::Failed {
                        problem,
                        assets,
                        detail,
                    } => {
                        this.state
                            .set_media_failure(&trace_id, assets, problem.clone());
                        this.trace(serde_json::json!({
                            "event": "media.file.error",
                            "messageId": trace_id,
                            "problem": problem.kind.as_str(),
                            "retryable": problem.retryable,
                            "detail": detail,
                        }));
                        this.status(format!("File save failed: {}", problem.kind.as_str()), cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn play_voice(&mut self, message_id: String, cx: &mut Context<Self>) {
        let key = format!("{message_id}:voice");
        if self.media_fetching.contains(&key) {
            return;
        }
        let (Some(hub), Some(account)) = (self.hub.clone(), self.state.account.clone()) else {
            self.status("Select an account before playing voice", cx);
            return;
        };
        if !self.state.is_signed_in() {
            self.status("Sign in before playing voice", cx);
            return;
        }
        self.media_fetching.insert(key.clone());
        self.status("Loading voice media…", cx);
        let seq = self.media_seq;
        let stop = self.media_stop.clone();
        let trace_id = message_id.clone();
        let trace_key = key.clone();
        self.trace(serde_json::json!({
            "event": "media.request",
            "messageId": trace_id,
            "kind": "voice",
            "slot": "voice",
            "quality": "best",
            "allowTransfer": true,
        }));
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    tasks::fetch_message_media(
                        &hub,
                        &account,
                        &message_id,
                        MediaViewKind::Voice,
                        tasks::MediaFetchOptions::new(
                            true,
                            Duration::from_millis(120),
                            Duration::from_secs(25),
                        ),
                        || stop.load(Ordering::Relaxed),
                    )
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if seq != this.media_seq {
                    return;
                }
                this.media_fetching.remove(&trace_key);
                match result {
                    Ok(MediaFetchOutcome::Ready(fetched)) => {
                        this.trace(serde_json::json!({
                            "event": "voice.loaded",
                            "messageId": trace_id,
                            "assetId": fetched.asset.id,
                            "contentType": fetched.asset.content_type,
                            "bytes": fetched.bytes.len(),
                        }));
                        match this.voice_player.play(&fetched.bytes) {
                            Ok(()) => {
                                this.trace(serde_json::json!({
                                    "event": "voice.played",
                                    "messageId": trace_id,
                                    "bytes": fetched.bytes.len(),
                                }));
                                this.status("Playing verified voice WAV", cx);
                            }
                            Err(error) => {
                                this.trace(serde_json::json!({
                                    "event": "voice.playback_unavailable",
                                    "messageId": trace_id,
                                    "detail": format!("{error:#}"),
                                }));
                                this.status(format!("Audio playback unavailable: {error:#}"), cx);
                            }
                        }
                    }
                    Ok(MediaFetchOutcome::NeedsTransfer { .. }) => {
                        this.status("Voice download is not ready", cx);
                    }
                    Err(error) => {
                        let problem = error.problem.clone();
                        this.trace(serde_json::json!({
                            "event": "voice.error",
                            "messageId": trace_id,
                            "problem": problem.kind.as_str(),
                            "retryable": problem.retryable,
                            "detail": error.detail,
                        }));
                        this.status(format!("Voice load failed: {}", problem.kind.as_str()), cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn stop_video_playback(&mut self) {
        self.video_playback = None;
        self.video_anim_seq = self.video_anim_seq.wrapping_add(1);
    }

    fn set_video_playback(
        &mut self,
        message_id: Option<String>,
        frames: Vec<Arc<RenderImage>>,
        label: String,
        cx: &mut Context<Self>,
    ) {
        let count = frames.len();
        self.video_playback = Some(VideoPlayback {
            message_id,
            frames,
            frame: 0,
            label,
        });
        self.video_anim_seq = self.video_anim_seq.wrapping_add(1);
        if count < 2 {
            return;
        }
        let seq = self.video_anim_seq;
        cx.spawn(async move |this, cx| {
            loop {
                smol::Timer::after(Duration::from_millis(1000 / video::FPS as u64)).await;
                let alive = this.update(cx, |this, cx| {
                    if seq != this.video_anim_seq {
                        return false;
                    }
                    let Some(playback) = this.video_playback.as_mut() else {
                        return false;
                    };
                    if playback.frames.len() < 2 {
                        return false;
                    }
                    playback.frame = (playback.frame + 1) % playback.frames.len();
                    cx.notify();
                    true
                });
                if !alive.unwrap_or(false) {
                    break;
                }
            }
        })
        .detach();
    }

    fn load_video(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let label = path.display().to_string();
        self.status(format!("Decoding video {label}"), cx);
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { video::decode_frames(&path) })
                .await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(frames) => {
                    let count = frames.len();
                    this.set_video_playback(None, frames, label, cx);
                    this.status(format!("Video spike: {count} frames"), cx);
                }
                Err(error) => this.status(format!("Video decode failed: {error:#}"), cx),
            });
        })
        .detach();
    }

    fn play_message_video(&mut self, message_id: String, cx: &mut Context<Self>) {
        if self
            .video_playback
            .as_ref()
            .and_then(|playback| playback.message_id.as_deref())
            == Some(message_id.as_str())
        {
            self.stop_video_playback();
            self.status("Video stopped", cx);
            return;
        }
        let key = format!("{message_id}:video");
        if self.media_fetching.contains(&key) {
            self.status("Video is already loading", cx);
            return;
        }
        let (Some(hub), Some(account)) = (self.hub.clone(), self.state.account.clone()) else {
            self.status("Select an account before playing video", cx);
            return;
        };
        if !self.state.is_signed_in() {
            self.status("Sign in before playing video", cx);
            return;
        }
        self.stop_video_playback();
        self.media_fetching.insert(key.clone());
        self.status("Loading video…", cx);
        let seq = self.media_seq;
        let stop = self.media_stop.clone();
        let trace_id = message_id.clone();
        let trace_key = key.clone();
        self.trace(serde_json::json!({
            "event": "video.request",
            "messageId": trace_id,
        }));
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    let fetched = match tasks::fetch_message_media(
                        &hub,
                        &account,
                        &message_id,
                        MediaViewKind::Video,
                        tasks::MediaFetchOptions::new(
                            true,
                            Duration::from_millis(120),
                            Duration::from_secs(30),
                        ),
                        || stop.load(Ordering::Relaxed),
                    ) {
                        Ok(MediaFetchOutcome::Ready(fetched)) => *fetched,
                        Ok(MediaFetchOutcome::NeedsTransfer { .. }) => {
                            return Err("media_not_ready".to_owned());
                        }
                        Err(error) => {
                            return Err(format!(
                                "{}: {}",
                                error.problem.kind.as_str(),
                                error.detail
                            ));
                        }
                    };
                    let bytes = fetched.bytes.len();
                    let decoded = (|| -> anyhow::Result<Vec<Arc<RenderImage>>> {
                        let mut file = NamedTempFile::with_suffix(".mp4")?;
                        file.write_all(&fetched.bytes)?;
                        file.flush()?;
                        video::decode_frames(file.path())
                    })();
                    match decoded {
                        Ok(frames) => Ok((bytes, frames)),
                        Err(error) => Err(format!("video_decode_failed: {error:#}")),
                    }
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if seq != this.media_seq {
                    return;
                }
                this.media_fetching.remove(&trace_key);
                match result {
                    Ok((bytes, frames)) => {
                        let count = frames.len();
                        this.set_video_playback(
                            Some(trace_id.clone()),
                            frames,
                            "message video".into(),
                            cx,
                        );
                        this.trace(serde_json::json!({
                            "event": "video.ready",
                            "messageId": trace_id,
                            "kind": "video",
                            "slot": "video",
                            "bytes": bytes,
                            "frames": count,
                        }));
                        this.status(format!("Video ready: {count} frames"), cx);
                    }
                    Err(error) => {
                        this.trace(serde_json::json!({
                            "event": "video.error",
                            "messageId": trace_id,
                            "detail": error,
                        }));
                        this.status("Video load failed", cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn stop_events(&mut self) {
        if let Some(stop) = self.stream_stop.take() {
            stop.store(true, Ordering::Relaxed);
        }
        self.stream_seq = self.stream_seq.wrapping_add(1);
        self.stream_status = "idle".into();
        self.stream_connected_before = false;
        // No stream means no incoming events and no wake source, so the
        // account's support automation stops with it.
        self.support.stop_automation();
    }

    /// Forwards hub SSE frames from a dedicated OS thread into the foreground.
    fn start_events(&mut self, cx: &mut Context<Self>) {
        let (Some(hub), Some(account)) = (self.hub.clone(), self.state.account.clone()) else {
            return;
        };
        self.stop_events();
        // Start the automatic takeover for this account before the stream
        // opens, so no event can arrive without its executor.
        self.support_ensure_automation(&self.hub.clone(), Some(&account));
        self.stream_status = "connecting".into();
        let seq = self.stream_seq;
        let stop = Arc::new(AtomicBool::new(false));
        self.stream_stop = Some(stop.clone());
        let (sender, receiver): (Sender<StreamMsg>, Receiver<StreamMsg>) = channel::unbounded();
        std::thread::spawn(move || {
            tasks::follow_events(
                &hub,
                &account,
                Duration::from_millis(1600),
                || stop.load(Ordering::Relaxed),
                || {
                    let _ = sender.send_blocking(StreamMsg::Connected);
                },
                |event| {
                    let _ = sender.send_blocking(StreamMsg::Event(event));
                },
                |error| {
                    let _ = sender.send_blocking(StreamMsg::Error(format!("{error:#}")));
                },
            );
        });
        cx.spawn(async move |this, cx| {
            while let Ok(message) = receiver.recv().await {
                let alive = this.update(cx, |this, cx| {
                    if seq != this.stream_seq {
                        return false;
                    }
                    this.on_stream_msg(message, cx);
                    true
                });
                if !alive.unwrap_or(false) {
                    break;
                }
            }
        })
        .detach();
    }

    fn on_stream_msg(&mut self, message: StreamMsg, cx: &mut Context<Self>) {
        match message {
            StreamMsg::Connected => {
                let reconnected = self.stream_connected_before;
                self.stream_connected_before = true;
                self.stream_status = "live".into();
                let _ = self.state.record_event(&WechatEvent::stream_connected());
                self.trace(serde_json::json!({
                    "event": "stream.connected",
                    "reconnected": reconnected,
                }));
                if reconnected {
                    self.status("Event stream reconnected", cx);
                    self.refresh(cx);
                } else {
                    cx.notify();
                }
            }
            StreamMsg::Error(error) => {
                let event = WechatEvent::stream_error(&anyhow::anyhow!(error));
                let detail = stream_error_detail(&event)
                    .unwrap_or("unknown error")
                    .to_owned();
                let _ = self.state.record_event(&event);
                self.stream_status = "reconnecting".into();
                self.trace(serde_json::json!({
                    "event": "stream.error",
                    "detail": detail,
                }));
                self.status(
                    format!("Event stream disconnected ({detail}); reconnecting"),
                    cx,
                );
            }
            StreamMsg::Event(event) => {
                let effect = self.state.record_event(&event);
                if let Some((id, state)) = event.send_update() {
                    self.trace(serde_json::json!({
                        "event": "send.updated",
                        "id": id,
                        "state": state,
                    }));
                    self.status(format!("Send {id}: {state}"), cx);
                    self.support_on_send_update(&event);
                }
                self.trace(serde_json::json!({
                    "event": "stream.event",
                    "cursor": event.cursor,
                    "kind": event.kind,
                    "data": event.data,
                }));
                self.support_on_message_event(&event, cx);
                self.support_on_stream_wake();
                match effect {
                    EventEffect::Refresh => self.refresh(cx),
                    EventEffect::Redraw => cx.notify(),
                }
            }
        }
    }
}

impl ChatView {
    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = cx.theme().colors;
        let account_text = match &self.state.account {
            Some(account) if self.state.is_signed_in() => format!("{account} · signed in"),
            Some(account) => format!("{account} · signed out"),
            None => "no account".to_owned(),
        };
        let login_active = self
            .login_attempt
            .as_ref()
            .is_some_and(|attempt| !attempt.stage().is_terminal());
        h_flex()
            .p_3()
            .gap_2()
            .border_b_1()
            .border_color(colors.border)
            .child(Label::new("Agent WeChat — GPUI Phase 3"))
            .child(
                div()
                    .text_sm()
                    .text_color(colors.muted_foreground)
                    .child(Label::new(account_text)),
            )
            .child(
                Button::new("refresh")
                    .label("Refresh")
                    .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
            )
            .child(
                Button::new("global-search")
                    .label("Search")
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_global_search(cx))),
            )
            .child(
                Button::new("qr")
                    .label("QR login")
                    .on_click(cx.listener(|this, _, _, cx| this.start_login(cx))),
            )
            .when(login_active, |this| {
                this.child(
                    Button::new("cancel-qr")
                        .label("Cancel QR")
                        .on_click(cx.listener(|this, _, _, cx| this.cancel_login(cx))),
                )
            })
            .child(
                Button::new("video")
                    .label("Test video")
                    .on_click(cx.listener(|this, _, _, cx| {
                        match std::env::var_os("GPUI_POC_VIDEO") {
                            Some(path) => this.load_video(PathBuf::from(path), cx),
                            None => this.status("Set GPUI_POC_VIDEO to a local video file", cx),
                        }
                    })),
            )
            .child(
                Button::new("notify")
                    .label("Test notification")
                    .on_click(|_, _, cx| {
                        cx.show_system_notification(SystemNotification {
                            tag: "phase0".into(),
                            title: "Agent WeChat".into(),
                            body: "GPUI notification check".into(),
                            actions: vec![
                                SystemNotificationAction {
                                    id: "show".into(),
                                    label: "Show".into(),
                                },
                                SystemNotificationAction {
                                    id: "dismiss".into(),
                                    label: "Dismiss".into(),
                                },
                            ],
                        });
                    }),
            )
            .child(
                Button::new("save")
                    .label("Test file dialog")
                    .on_click(|_, _, cx| {
                        let start = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
                        drop(cx.prompt_for_new_path(&start, Some("export.txt")));
                    }),
            )
            .child(
                Button::new("minimize")
                    .label("Minimize")
                    .on_click(|_, window, _| window.minimize_window()),
            )
            .child(
                Button::new("quit")
                    .label("Quit")
                    .on_click(|_, _, cx| cx.quit()),
            )
    }

    fn render_status(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        div()
            .px_3()
            .py_1()
            .text_sm()
            .text_color(cx.theme().colors.muted_foreground)
            .child(Label::new(format!(
                "{} | SSE: {} | events: {} | {}",
                self.status,
                self.stream_status,
                self.state.event_count,
                self.state.last_event.as_deref().unwrap_or("no events yet")
            )))
    }

    fn render_login(&self, cx: &Context<Self>) -> Option<impl IntoElement + use<>> {
        let attempt = self.login_attempt.as_ref()?;
        let stage = self.login_stage.unwrap_or_else(|| attempt.stage());
        if stage == LoginStage::Succeeded {
            return None;
        }
        let colors = cx.theme().colors;
        let qr_path = self.qr_file.as_ref().map(|file| file.path().to_path_buf());
        let generation = self.qr_generation;
        let detail = self
            .login_detail
            .clone()
            .or_else(|| attempt.detail().map(str::to_owned));
        let expires = attempt.expires_at().map(|time| time.to_string());
        Some(
            h_flex()
                .px_3()
                .py_2()
                .gap_3()
                .border_b_1()
                .border_color(colors.border)
                .when_some(qr_path, |this, path| {
                    this.child(
                        div()
                            .p_2()
                            .bg(rgb(0xffffff))
                            .rounded_md()
                            .border_1()
                            .border_color(rgb(0xd0d0d0))
                            .child(
                                img(path)
                                    .w(px(180.))
                                    .h(px(180.))
                                    .object_fit(ObjectFit::Contain),
                            ),
                    )
                })
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(Label::new(format!("QR login: {}", stage.label())))
                        .child(div().text_xs().text_color(colors.muted_foreground).child(
                            Label::new(format!("attempt {} · state {}", attempt.id, attempt.state)),
                        ))
                        .when_some(generation, |this, generation| {
                            this.child(
                                div()
                                    .text_xs()
                                    .text_color(colors.muted_foreground)
                                    .child(Label::new(format!("QR generation {generation}"))),
                            )
                        })
                        .when_some(detail, |this, detail| {
                            this.child(div().text_sm().child(Label::new(detail)))
                        })
                        .when_some(expires, |this, expires| {
                            this.child(
                                div()
                                    .text_xs()
                                    .text_color(colors.muted_foreground)
                                    .child(Label::new(format!("Expires at {expires}"))),
                            )
                        }),
                ),
        )
    }

    fn render_video(&self) -> Option<impl IntoElement + use<>> {
        let playback = self
            .video_playback
            .as_ref()
            .filter(|playback| playback.message_id.is_none())?;
        let frame = playback.frames.get(playback.frame)?.clone();
        let label = format!(
            "{} — frame {}/{}",
            playback.label,
            playback.frame + 1,
            playback.frames.len()
        );
        Some(
            div().px_3().py_2().child(
                div()
                    .p_2()
                    .bg(rgb(0x000000))
                    .rounded_md()
                    .child(
                        img(frame)
                            .w(px(video::WIDTH as f32))
                            .h(px(video::HEIGHT as f32))
                            .object_fit(ObjectFit::Contain),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(0xe0e0e0))
                            .child(Label::new(label)),
                    ),
            ),
        )
    }

    fn render_media_block(
        &self,
        message: &wechat_hub_client::Message,
        kind: MediaViewKind,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let colors = cx.theme().colors;
        let id = message.id.clone();
        let id_for_retry = id.clone();
        let block = div().flex().flex_col().gap_1();
        match kind {
            MediaViewKind::Image | MediaViewKind::Sticker => {
                let key = format!("{id}:image");
                if let Some(image) = self.media_images.get(&key).cloned() {
                    let edge = if kind == MediaViewKind::Sticker {
                        160.
                    } else {
                        360.
                    };
                    block.child(
                        img(image)
                            .max_w(px(edge))
                            .max_h(px(edge))
                            .rounded_md()
                            .object_fit(ObjectFit::Contain),
                    )
                } else if let Some(problem) = self.state.media_problem(&id).cloned() {
                    let retry_kind = kind;
                    let retry_id = id_for_retry.clone();
                    block
                        .child(Label::new(problem.kind.title()))
                        .child(
                            div()
                                .text_xs()
                                .text_color(colors.muted_foreground)
                                .child(Label::new(problem.kind.hint())),
                        )
                        .when(problem.retryable, |this| {
                            this.child(
                                Button::new(SharedString::from(format!("{id}-retry-media")))
                                    .label("Retry")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.retry_media(retry_id.clone(), retry_kind, "image", cx)
                                    })),
                            )
                        })
                } else {
                    block.child(div().text_sm().text_color(colors.muted_foreground).child(
                        Label::new(if kind == MediaViewKind::Sticker {
                            "Loading sticker…"
                        } else {
                            "Loading image…"
                        }),
                    ))
                }
            }
            MediaViewKind::Video => {
                let playing = self
                    .video_playback
                    .as_ref()
                    .is_some_and(|playback| playback.message_id.as_deref() == Some(id.as_str()));
                if playing {
                    let playback = self
                        .video_playback
                        .as_ref()
                        .expect("checked active video playback");
                    let frame = playback.frames.get(playback.frame).cloned();
                    let label = format!(
                        "{} — frame {}/{}",
                        playback.label,
                        playback.frame + 1,
                        playback.frames.len()
                    );
                    block
                        .when_some(frame, |this, frame| {
                            this.child(
                                img(frame)
                                    .w(px(video::WIDTH as f32))
                                    .h(px(video::HEIGHT as f32))
                                    .rounded_md()
                                    .object_fit(ObjectFit::Contain),
                            )
                        })
                        .child(
                            div()
                                .text_xs()
                                .text_color(colors.muted_foreground)
                                .child(Label::new(label)),
                        )
                        .child(
                            Button::new(SharedString::from(format!("{id}-video-stop")))
                                .label("Stop video")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.stop_video_playback();
                                    this.status("Video stopped", cx);
                                })),
                        )
                } else {
                    let poster_key = format!("{id}:poster");
                    let play_id = id.clone();
                    let busy = self.media_fetching.contains(&format!("{id}:video"));
                    let retry_id = id_for_retry;
                    let poster = self.media_images.get(&poster_key).cloned();
                    let problem = self.state.media_problem(&id).cloned();
                    if let Some(poster) = poster {
                        block.child(
                            img(poster)
                                .max_w(px(video::WIDTH as f32))
                                .max_h(px(video::HEIGHT as f32))
                                .rounded_md()
                                .object_fit(ObjectFit::Contain),
                        )
                    } else if let Some(problem) = problem.clone() {
                        block
                            .child(Label::new(problem.kind.title()))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(colors.muted_foreground)
                                    .child(Label::new(problem.kind.hint())),
                            )
                            .when(problem.retryable, |this| {
                                this.child(
                                    Button::new(SharedString::from(format!("{id}-retry-poster")))
                                        .label("Retry preview")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.retry_media(
                                                retry_id.clone(),
                                                MediaViewKind::VideoPoster,
                                                "poster",
                                                cx,
                                            )
                                        })),
                                )
                            })
                    } else {
                        block.child(
                            div()
                                .text_sm()
                                .text_color(colors.muted_foreground)
                                .child(Label::new("Loading video preview…")),
                        )
                    }
                    .child(
                        Button::new(SharedString::from(format!("{id}-video-play")))
                            .label(if busy {
                                "Loading video…"
                            } else {
                                "Play video"
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.play_message_video(play_id.clone(), cx)
                            })),
                    )
                }
            }
            MediaViewKind::File => {
                let meta = media::select_file_metadata(self.state.media_assets(&id));
                let problem = self.state.media_problem(&id).cloned();
                let filename = meta
                    .and_then(|asset| asset.filename.clone())
                    .filter(|name| !name.trim().is_empty())
                    .unwrap_or_else(|| "File".to_owned());
                let size =
                    meta.and_then(|asset| asset.byte_length.or(asset.advertised_byte_length));
                let busy = self.media_fetching.contains(&format!("{id}:file"));
                if meta.is_some() || problem.is_some() {
                    let save_id = id.clone();
                    let save_name = filename.clone();
                    let retry_id = id_for_retry;
                    let can_save =
                        meta.is_some() && problem.as_ref().is_none_or(|problem| problem.retryable);
                    block
                        .child(Label::new(format!("File: {filename}")))
                        .when_some(size, |this, size| {
                            this.child(
                                div()
                                    .text_xs()
                                    .text_color(colors.muted_foreground)
                                    .child(Label::new(format_bytes(size))),
                            )
                        })
                        .when_some(problem.clone(), |this, problem| {
                            this.child(Label::new(problem.kind.title())).child(
                                div()
                                    .text_xs()
                                    .text_color(colors.muted_foreground)
                                    .child(Label::new(problem.kind.hint())),
                            )
                        })
                        .when(can_save, |this| {
                            this.child(
                                Button::new(SharedString::from(format!("{id}-save-file")))
                                    .label(if busy { "Saving…" } else { "Save file…" })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.save_media_file(save_id.clone(), save_name.clone(), cx)
                                    })),
                            )
                        })
                        .when(
                            problem.as_ref().is_some_and(|problem| problem.retryable),
                            |this| {
                                this.child(
                                    Button::new(SharedString::from(format!("{id}-retry-file")))
                                        .label("Retry file info")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.retry_media(
                                                retry_id.clone(),
                                                MediaViewKind::File,
                                                "file",
                                                cx,
                                            )
                                        })),
                                )
                            },
                        )
                } else {
                    block.child(
                        div()
                            .text_sm()
                            .text_color(colors.muted_foreground)
                            .child(Label::new("Loading file info…")),
                    )
                }
            }
            MediaViewKind::Voice | MediaViewKind::VideoPoster => block,
        }
    }

    fn render_threads(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = cx.theme().colors;
        div()
            .w(px(260.))
            .flex()
            .flex_col()
            .p_2()
            .gap_1()
            .overflow_y_scrollbar()
            .border_r_1()
            .border_color(colors.border)
            .children(self.state.threads.iter().map(|thread| {
                let id = thread.id.clone();
                let title = thread
                    .display_name
                    .clone()
                    .filter(|name| !name.is_empty())
                    .or_else(|| thread.peer_id.clone())
                    .unwrap_or_else(|| thread.id.clone());
                let preview = thread
                    .last_message
                    .as_ref()
                    .map(|item| match item.sender_name.as_deref() {
                        Some(name) if !name.is_empty() => format!("{name}: {}", item.text),
                        _ => item.text.clone(),
                    })
                    .unwrap_or_default();
                let badges = [
                    thread
                        .pinned
                        .filter(|pinned| *pinned)
                        .map(|_| "pinned".to_owned()),
                    thread
                        .muted
                        .filter(|muted| *muted)
                        .map(|_| "muted".to_owned()),
                    thread
                        .unread_count
                        .filter(|count| *count > 0)
                        .map(|count| format!("{count} unread")),
                    (thread.kind == "group").then(|| "group".to_owned()),
                ]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" · ");
                let selected = self.state.selected_thread.as_deref() == Some(id.as_str());
                div()
                    .id(SharedString::from(format!("thread-{id}")))
                    .p_2()
                    .rounded_md()
                    .when(selected, |this| this.bg(colors.muted))
                    .when(!badges.is_empty(), |this| {
                        this.child(
                            h_flex()
                                .justify_between()
                                .gap_2()
                                .child(Label::new(title.clone()))
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(colors.muted_foreground)
                                        .child(Label::new(badges.clone())),
                                ),
                        )
                    })
                    .when(badges.is_empty(), |this| this.child(Label::new(title)))
                    .child(
                        div()
                            .id(SharedString::from(format!("thread-preview-{id}")))
                            .text_xs()
                            .text_color(colors.muted_foreground)
                            .child(Label::new(preview)),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| this.select_thread(id.clone(), cx)))
            }))
    }

    fn render_messages(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = cx.theme().colors;
        if self.state.messages.is_empty() {
            return div()
                .flex_1()
                .flex()
                .flex_col()
                .p_3()
                .overflow_y_scrollbar()
                .child(
                    div()
                        .text_sm()
                        .text_color(colors.muted_foreground)
                        .child(Label::new(if self.state.is_signed_in() {
                            "No messages in this conversation yet"
                        } else {
                            "Sign in to view conversations"
                        })),
                );
        }
        div()
            .flex_1()
            .flex()
            .flex_col()
            .p_3()
            .gap_2()
            .overflow_y_scrollbar()
            .children(
                self.state
                    .messages
                    .iter()
                    .enumerate()
                    .map(|(index, message)| {
                        let key = format!("message-{}-{index}", message.id);
                        let outgoing = message.direction.as_deref() == Some("outgoing");
                        let media_kind = MediaViewKind::for_message(message);
                        let body = if let Some(recall) = &message.recall {
                            recall
                                .replacement_text
                                .clone()
                                .or_else(|| message.body.clone())
                                .unwrap_or_else(|| "[Message recalled]".to_owned())
                        } else if message.kind == 34 {
                            message
                                .body
                                .clone()
                                .filter(|text| !text.is_empty())
                                .unwrap_or_else(|| "[Voice message]".to_owned())
                        } else if media_kind.is_some() {
                            message
                                .body
                                .clone()
                                .filter(|text| {
                                    let trimmed = text.trim();
                                    !trimmed.is_empty() && !trimmed.starts_with('<')
                                })
                                .unwrap_or_default()
                        } else {
                            message
                                .body
                                .clone()
                                .filter(|text| !text.is_empty())
                                .unwrap_or_else(|| format!("[Message type {}]", message.kind))
                        };
                        let speaker = if outgoing {
                            "You".to_owned()
                        } else {
                            message
                                .sender_id
                                .clone()
                                .filter(|sender| !sender.is_empty())
                                .unwrap_or_else(|| "Them".to_owned())
                        };
                        let meta = match message.created_at.as_deref() {
                            Some(time) if !time.is_empty() => format!("{speaker} · {time}"),
                            _ => speaker,
                        };
                        let quote = message.quote.as_ref().and_then(|quote| {
                            let text = quote.embedded_text.as_deref().unwrap_or("").trim();
                            if text.is_empty() && quote.sender_name.is_none() {
                                None
                            } else {
                                Some(format!(
                                    "Replying to {}: {text}",
                                    quote.sender_name.as_deref().unwrap_or("message")
                                ))
                            }
                        });
                        let voice_id = (message.kind == 34).then(|| message.id.clone());
                        let can_quote = message
                            .server_id
                            .as_deref()
                            .is_some_and(|server| !server.trim().is_empty())
                            && message.recall.is_none();
                        let message_for_reply = message.clone();
                        let highlighted =
                            self.groups.highlight_message.as_deref() == Some(message.id.as_str());
                        div()
                            .id(SharedString::from(key.clone()))
                            .w_full()
                            .flex()
                            .when(outgoing, |this| this.justify_end())
                            .child(
                                div()
                                    .id(SharedString::from(format!("{key}-bubble")))
                                    .max_w(px(560.))
                                    .p_2()
                                    .rounded_md()
                                    .bg(if outgoing {
                                        colors.accent.opacity(0.16)
                                    } else {
                                        colors.muted
                                    })
                                    .border_1()
                                    .border_color(if highlighted {
                                        colors.accent
                                    } else if outgoing {
                                        colors.accent.opacity(0.4)
                                    } else {
                                        colors.border
                                    })
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .child(
                                        div()
                                            .id(SharedString::from(format!("{key}-meta")))
                                            .text_xs()
                                            .text_color(colors.muted_foreground)
                                            .child(Label::new(meta)),
                                    )
                                    .when_some(quote, |this, quote| {
                                        this.child(
                                            div()
                                                .id(SharedString::from(format!("{key}-quote")))
                                                .pl_2()
                                                .border_l_1()
                                                .border_color(colors.border)
                                                .text_xs()
                                                .text_color(colors.muted_foreground)
                                                .child(Label::new(quote)),
                                        )
                                    })
                                    .when_some(media_kind, |this, media_kind| {
                                        this.child(self.render_media_block(message, media_kind, cx))
                                    })
                                    .when(!body.is_empty(), |this| this.child(Label::new(body)))
                                    .when_some(voice_id, |this, id| {
                                        this.child(
                                            h_flex()
                                                .gap_2()
                                                .child(
                                                    Button::new(SharedString::from(format!(
                                                        "{key}-play"
                                                    )))
                                                    .label("Play voice")
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        this.play_voice(id.clone(), cx)
                                                    })),
                                                )
                                                .child(
                                                    Button::new(SharedString::from(format!(
                                                        "{key}-stop"
                                                    )))
                                                    .label("Stop")
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        this.voice_player.stop();
                                                        this.status("Voice stopped", cx);
                                                    })),
                                                ),
                                        )
                                    })
                                    .when(can_quote, |this| {
                                        this.child(
                                            Button::new(SharedString::from(format!("{key}-quote")))
                                                .label("Quote")
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.start_reply(&message_for_reply, cx)
                                                })),
                                        )
                                    }),
                            )
                    }),
            )
    }
}

impl Render for ChatView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_pending_inputs(window, cx);
        self.sync_pending_contact_inputs(window, cx);
        self.sync_pending_group_inputs(window, cx);
        self.sync_pending_search_inputs(window, cx);
        self.sync_pending_support_inputs(window, cx);
        let colors = cx.theme().colors;
        let header = self.render_header(cx);
        let status = self.render_status(cx);
        let login = self.render_login(cx);
        let video = self.render_video();
        let rail = self.render_rail(cx);
        let workspace: AnyElement = match self.active_view {
            RailView::Chats => self.render_chat_workspace(cx).into_any_element(),
            RailView::Contacts => self.render_contacts(cx).into_any_element(),
            RailView::Requests => self.render_requests(cx).into_any_element(),
            RailView::Ai => self.render_ai(cx).into_any_element(),
            RailView::Support => self.render_support(cx).into_any_element(),
            RailView::Settings => self.render_settings(cx).into_any_element(),
        };
        let global_search = self
            .search
            .open
            .then(|| self.render_global_search(cx).into_any_element());
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(colors.background)
            .text_color(colors.foreground)
            .child(header)
            .child(status)
            .when_some(login, |this, login| this.child(login))
            .when_some(video, |this, video| this.child(video))
            .when_some(global_search, |this, search| this.child(search))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_1()
                    .min_h(px(0.))
                    .border_t_1()
                    .border_color(colors.border)
                    .child(rail)
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .min_h(px(0.))
                            .flex()
                            .flex_col()
                            .child(workspace),
                    ),
            )
    }
}

impl ChatView {
    fn render_rail(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = cx.theme().colors;
        let items = [
            (RailView::Chats, "Chats"),
            (RailView::Contacts, "Contacts"),
            (RailView::Requests, "Requests"),
            (RailView::Ai, "AI"),
            (RailView::Support, "Support"),
            (RailView::Settings, "Settings"),
        ];
        div()
            .w(px(112.))
            .flex()
            .flex_col()
            .gap_2()
            .p_2()
            .border_r_1()
            .border_color(colors.border)
            .children(items.into_iter().map(|(view, label)| {
                let active = self.active_view == view;
                let pending = if view == RailView::Support {
                    let count = self.support.pending_count();
                    if count > 0 {
                        format!(
                            " ({})",
                            wechat_hub_client::support::state::badge_text(count)
                        )
                    } else {
                        String::new()
                    }
                } else {
                    String::new()
                };
                Button::new(SharedString::from(format!("rail-{}", view.as_str())))
                    .label(if active {
                        format!("• {label}{pending}")
                    } else {
                        format!("{label}{pending}")
                    })
                    .on_click(cx.listener(move |this, _, _, cx| this.set_active_view(view, cx)))
            }))
    }

    fn render_chat_workspace(&mut self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = cx.theme().colors;
        let threads = self.render_threads(cx);
        let messages = self.render_messages(cx);
        let attachments = self.attachments.clone();
        let thread_search = self
            .groups
            .thread_search_open
            .then(|| self.render_thread_search_panel(cx).into_any_element());
        let side_panel: Option<AnyElement> = if self.groups.members_open {
            Some(self.render_group_members_panel(cx).into_any_element())
        } else if self.groups.details_open {
            Some(self.render_thread_details_panel(cx).into_any_element())
        } else {
            None
        };
        let reply_preview = self.reply_preview();
        let mention_picker = (self.groups.mention_picker_open && self.active_thread_is_group())
            .then(|| self.render_mention_picker(cx).into_any_element());
        let is_group = self.active_thread_is_group();
        let mention_allowed = self
            .state
            .selected_thread
            .as_deref()
            .is_some_and(|id| self.member_mention_allowed(id));
        let send_denied = self.groups.send_denied;
        let support_mark = self.render_support_mark_bar(cx);
        div()
            .flex_1()
            .min_h(px(0.))
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_1()
                    .min_h(px(0.))
                    .child(threads)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w(px(0.))
                            .min_h(px(0.))
                            .when_some(support_mark, |this, bar| this.child(bar))
                            .when_some(thread_search, |this, panel| this.child(panel))
                            .child(messages),
                    )
                    .when_some(side_panel, |this, panel| this.child(panel)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .border_t_1()
                    .border_color(colors.border)
                    .when_some(reply_preview, |this, preview| {
                        this.child(
                            h_flex()
                                .px_3()
                                .pt_2()
                                .gap_2()
                                .justify_between()
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(colors.muted_foreground)
                                        .child(Label::new(preview)),
                                )
                                .child(
                                    Button::new("reply-cancel").label("Cancel quote").on_click(
                                        cx.listener(|this, _, _, cx| this.cancel_reply(cx)),
                                    ),
                                ),
                        )
                    })
                    .when_some(mention_picker, |this, picker| this.child(picker))
                    .when(!attachments.is_empty(), |this| {
                        this.child(div().px_3().pt_2().flex().flex_wrap().gap_2().children(
                            attachments.into_iter().map(|attachment| {
                                let remove_id = attachment.id.clone();
                                h_flex()
                                    .gap_2()
                                    .px_2()
                                    .py_1()
                                    .rounded_md()
                                    .bg(colors.muted)
                                    .child(Label::new(format!(
                                        "{} · {} · {}",
                                        attachment.name,
                                        attachment.kind.label(),
                                        format_bytes(attachment.size)
                                    )))
                                    .child(
                                        Button::new(SharedString::from(format!(
                                            "{}-remove",
                                            attachment.id
                                        )))
                                        .label("Remove")
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                this.remove_attachment(&remove_id);
                                                cx.notify();
                                            }),
                                        ),
                                    )
                            }),
                        ))
                    })
                    .child(
                        h_flex()
                            .p_3()
                            .gap_2()
                            .child(
                                Button::new("attach").label("Attach…").on_click(
                                    cx.listener(|this, _, _, cx| this.pick_attachments(cx)),
                                ),
                            )
                            .when(is_group && mention_allowed, |this| {
                                this.child(Button::new("composer-mention").label("@").on_click(
                                    cx.listener(|this, _, _, cx| this.toggle_mention_picker(cx)),
                                ))
                            })
                            .child(Input::new(&self.input_state).flex_1())
                            .child(
                                Button::new("send")
                                    .label(if send_denied { "Send disabled" } else { "Send" })
                                    .on_click(
                                        cx.listener(|this, _, window, cx| this.send(window, cx)),
                                    ),
                            )
                            .child(Button::new("composer-search").label("Find").on_click(
                                cx.listener(|this, _, window, cx| {
                                    this.toggle_thread_search(window, cx)
                                }),
                            ))
                            .child(Button::new("composer-details").label("Details").on_click(
                                cx.listener(|this, _, _, cx| this.toggle_details_panel(cx)),
                            ))
                            .when(is_group, |this| {
                                this.child(
                                    Button::new("composer-members").label("Members").on_click(
                                        cx.listener(|this, _, _, cx| this.toggle_member_panel(cx)),
                                    ),
                                )
                            }),
                    ),
            )
    }
}
