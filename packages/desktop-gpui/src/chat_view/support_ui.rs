//! AI support workbench: queue, read-only chat, AI draft panel, prompt
//! config, automatic-rules drawer, automatic-records panel and the chat-header
//! mark button. Mirrors the React workbench's behaviour against the local
//! per-account JSON documents (`wechat_hub_client::support`).

use super::*;
use gpui_kit::component::label::Label;
use std::collections::HashMap;
use wechat_hub_client::support::{
    ai_config_gate::SupportAiGateCache,
    auto::PendingIncoming,
    group_auto::{GroupAutoRuntimeDocument, load_group_auto_runtime},
    human_at::{clear_human_message, record_human_message},
    leads::{
        LeadPatch, SUPPORT_LEAD_SUMMARY_MAX_CHARS, SupportLead, SupportLeadBudget,
        SupportLeadIntent, SupportLeadNextStep, SupportLeadStatus, load_support_lead,
        save_support_lead,
    },
    lifecycle::{SupportAutomation, SupportCommand},
    records::AUTO_RECORD_LIMIT,
    records::{AutoRecord, clear_auto_records, load_auto_records},
    rules::SUPPORT_TRANSFER_KEYWORDS,
    rules::{
        SUPPORT_A3_TEMPLATES, SUPPORT_A6_TEMPLATES, SUPPORT_B5_TEMPLATES, SupportFailoverAction,
        SupportFriendLimitAction, SupportGroupRange, SupportGroupRule, SupportGroupScope,
        SupportPause, SupportReplyTiming, SupportRules, SupportRulesDocument, SupportTemplate,
        SupportThreadOverride, has_stored_support_rules, load_support_rules, mention_all_ack_key,
        reset_support_rules, save_support_rules, set_master_enabled, set_thread_override,
    },
    state::{
        DEFAULT_SUPPORT_PROMPT, DraftFailure, SupportAccountRecord, SupportDraftState, SupportMode,
        SupportStatus, SupportThreadRecord, ThreadPatch, ai_configured, can_generate,
        can_return_to_ai, can_send, draft_delta_done, draft_failed, draft_needs_review,
        draft_send_cancelled, draft_send_failed, draft_sending, draft_sent, draft_started,
        draft_stopped, effective_prompt, load_support, mark_thread, put_support_thread,
        recover_stale_support, remove_support_thread, support_eligible, takeover_thread,
        update_support_thread,
    },
    store::{SupportStore, now_millis},
};

const QUEUE_PAGE_SIZE: usize = 20;
const CHAT_MESSAGE_LIMIT: u32 = 50;
const SUPPORT_SEND_POLL_ATTEMPTS: u32 = 40;

// ---- label vocabulary ------------------------------------------------------

pub(super) fn status_label(status: SupportStatus) -> &'static str {
    match status {
        SupportStatus::Pending => "Pending",
        SupportStatus::Ai => "AI",
        SupportStatus::Human => "Agent",
    }
}

fn draft_state_label(state: SupportDraftState) -> &'static str {
    match state {
        SupportDraftState::Idle => "Not generated",
        SupportDraftState::Streaming => "Generating",
        SupportDraftState::Ready => "Draft ready",
        SupportDraftState::Stopped => "Stopped",
        SupportDraftState::Failed => "Generation failed",
        SupportDraftState::Sending => "Sending",
        SupportDraftState::SendFailed => "Send failed",
        SupportDraftState::Sent => "Sent",
        SupportDraftState::NeedsReview => "Unconfirmed",
        SupportDraftState::Cancelled => "Cancelled",
    }
}

fn status_summary(row: &QueueRow) -> String {
    if row.status == SupportStatus::Pending {
        match row.record.draft_state {
            SupportDraftState::Failed => {
                if row.record.draft_failure == DraftFailure::Timeout {
                    "AI response timed out · moved to an agent".into()
                } else {
                    "AI generation failed · moved to an agent".into()
                }
            }
            SupportDraftState::SendFailed => "Send failed · moved to an agent".into(),
            SupportDraftState::Stopped => "Draft stopped · waiting for an agent".into(),
            _ => "Waiting for an agent".into(),
        }
    } else if row.status == SupportStatus::Ai {
        "AI can draft a reply".into()
    } else {
        "Agent handling".into()
    }
}

fn draft_summary(record: &SupportThreadRecord) -> String {
    match record.draft_state {
        SupportDraftState::Streaming => "Generating a draft…".into(),
        SupportDraftState::Ready => "Draft ready for review".into(),
        SupportDraftState::Stopped => "Stopped; the partial text stays editable".into(),
        SupportDraftState::Failed => {
            if record.draft_error.is_empty() {
                "AI generation failed; retry manually".into()
            } else {
                record.draft_error.clone()
            }
        }
        SupportDraftState::Sending => "Sending; confirming the result".into(),
        SupportDraftState::SendFailed => {
            if record.draft_error.is_empty() {
                "Send failed; edit and retry".into()
            } else {
                record.draft_error.clone()
            }
        }
        SupportDraftState::Sent => "Sent and confirmed by the server".into(),
        SupportDraftState::NeedsReview => {
            if record.draft_error.is_empty() {
                "Send result unconfirmed; check the chat".into()
            } else {
                record.draft_error.clone()
            }
        }
        SupportDraftState::Cancelled => "Sending cancelled".into(),
        SupportDraftState::Idle => "No draft yet".into(),
    }
}

fn thread_name_of(thread: &Thread) -> String {
    thread
        .display_name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .or_else(|| thread.peer_id.clone())
        .unwrap_or_else(|| thread.id.clone())
}

fn thread_kind_label(thread: &Thread) -> &'static str {
    let peer = thread.peer_id.as_deref().unwrap_or("").trim();
    if peer.starts_with("gh_") {
        "Official account"
    } else if peer.ends_with("@openim") {
        "WeCom service"
    } else if thread.kind == "group" {
        "Group"
    } else if thread.kind == "system" {
        "System"
    } else {
        "Direct"
    }
}

fn preview_text(thread: &Thread) -> String {
    let Some(preview) = &thread.last_message else {
        return "No messages yet".into();
    };
    if preview.message_type == 37 {
        return "[Friend request]".into();
    }
    if !preview.text.trim().is_empty() {
        return preview.text.trim().to_owned();
    }
    message_type_label(preview.message_type, None).into()
}

fn message_type_label(kind: u32, app_message_type: Option<i32>) -> &'static str {
    match kind {
        1 => "[Text]",
        3 => "[Image]",
        34 => "[Voice]",
        37 => "[Friend request]",
        43 => "[Video]",
        47 => "[Sticker]",
        48 => "[Location]",
        49 => match app_message_type {
            Some(5) => "[Link]",
            Some(6) => "[File]",
            Some(8) => "[Sticker]",
            Some(19) => "[Forwarded chat]",
            Some(57) => "[Quote reply]",
            _ => "[App message]",
        },
        _ => "[Message]",
    }
}

fn format_clock(created_at: Option<&str>) -> String {
    created_at
        .and_then(wechat_hub_client::support::store::parse_rfc3339_millis)
        .map(|millis| {
            let (_, _, _, hour, minute) = wechat_hub_client::support::store::local_clock(millis);
            format!("{hour:02}:{minute:02}")
        })
        .unwrap_or_default()
}

fn format_record_time(at: i64) -> String {
    if at <= 0 {
        return "—".into();
    }
    let (_, _, _, hour, minute) = wechat_hub_client::support::store::local_clock(at);
    let second = (at / 1000).rem_euclid(60);
    format!("{hour:02}:{minute:02}:{second:02}")
}

fn record_type_label(kind: &str) -> &str {
    match kind {
        "auto_reply" => "Auto reply",
        "friend_request" => "Friend request",
        "group_reply" => "Group reply",
        "lead_analysis" => "Lead analysis",
        other => other,
    }
}

fn record_result_label(result: &str) -> &str {
    match result {
        "success" => "Success",
        "skipped" => "Skipped",
        "failed" => "Failed",
        "paused" => "Paused",
        other => other,
    }
}

fn record_action_label(action: &str) -> &str {
    match action {
        "pause_skip" => "Paused",
        "auto_reply" => "Auto reply",
        "auto_send" => "Auto send",
        "friend_accept" => "Accept request",
        other => other,
    }
}

fn record_reason_label(reason: &str) -> &str {
    match reason {
        "master_paused" => "Master switch paused",
        "ai_not_configured" => "AI is not configured",
        "not_text" => "Non-text message needs a human",
        "no_customer_message" => "No customer message to handle",
        "already_answered" => "The customer message already has a reply",
        "human_pause" => "Human pause is active",
        "human_keyword" => "A hand-to-agent keyword matched",
        "quiet_hours" => "Quiet hours; waiting for a human",
        "outside_work_hours" => "Outside work hours",
        "over_frequency" => "Send frequency limit reached",
        "send_pacing" => "Send pacing limit",
        "context_changed" => "The conversation changed",
        "empty" => "AI reply is empty",
        "too_long" => "AI reply exceeds the length limit",
        "has_link" => "AI reply contains a link",
        "has_contact" => "AI reply contains contact details",
        "generation_failed" => "AI generation failed",
        "send_failed" => "Send failed",
        "needs_review" => "Send result needs review",
        "duplicate_intent" => "Duplicate send intent",
        "sent" => "Sent",
        other => other,
    }
}

// ---- state -----------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum SupportFilter {
    #[default]
    All,
    Pending,
    Human,
}

#[derive(Clone, Debug)]
pub(super) struct QueueRow {
    pub thread: Thread,
    pub record: SupportThreadRecord,
    pub status: SupportStatus,
}

#[derive(Clone, Debug)]
pub(super) struct SupportSendBubble {
    pub text: String,
    pub state: &'static str,
    pub error: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SupportConfirm {
    Unmark,
    ResetRules,
    DiscardRules,
    ClearRecords,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SupportConfirmKind {
    Reply,
    GroupReply,
    Friend,
    WelcomeReply,
    WelcomeFriend,
    SourceScope,
    MentionAll,
}

impl SupportConfirmKind {
    fn ack_key(self) -> &'static str {
        match self {
            Self::Reply => "reply",
            Self::GroupReply => "group-reply",
            Self::Friend => "friend",
            Self::WelcomeReply => "welcome-reply",
            Self::WelcomeFriend => "welcome-friend",
            Self::SourceScope => "source-scope",
            Self::MentionAll => "mention-all",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::Reply => "Enable automatic direct replies?",
            Self::GroupReply => "Enable automatic group replies?",
            Self::Friend => "Enable automatic friend-request acceptance?",
            Self::WelcomeReply => "Enable the first-contact welcome message?",
            Self::WelcomeFriend => "Enable the welcome message after accepting?",
            Self::SourceScope => "Accept all friend-request sources?",
            Self::MentionAll => "Allow replying to @everyone?",
        }
    }

    fn body(self) -> &'static str {
        match self {
            Self::Reply => {
                "Automatic replies can send messages to customers without review. Frequency limits and quiet hours still apply."
            }
            Self::GroupReply => {
                "@everyone mentions are usually announcements; automatic replies risk spam. Non-text group messages are never answered automatically, and the pause after a human speaks outranks automatic replies."
            }
            Self::Friend => {
                "Automatically accepting friend requests can trigger WeChat risk control. Each request is handled once; a failed welcome message never undoes an accept."
            }
            Self::WelcomeReply => {
                "The exact sentence you configure is sent automatically the first time a customer writes."
            }
            Self::WelcomeFriend => {
                "The exact sentence you configure is sent automatically after a request is accepted."
            }
            Self::SourceScope => {
                "This version cannot detect a friend request's source, so all sources must be accepted for automatic acceptance."
            }
            Self::MentionAll => {
                "@everyone is not answered by default and needs its own confirmation; this setting applies to all support groups."
            }
        }
    }
}

#[derive(Clone, Debug)]
pub(super) enum PendingApply {
    AutoReply(bool),
    WelcomeReply(bool),
    FriendAuto,
    WelcomeFriend(bool),
    SourceScope(bool),
    GroupReply(bool),
    GroupScope(SupportGroupScope),
    GroupRange(String, SupportGroupRange),
}

#[derive(Clone, Debug)]
pub(super) struct PendingAsk {
    pub kind: SupportConfirmKind,
    pub ack_key: String,
    pub apply: PendingApply,
    pub revert: Option<PendingApply>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum AiConfigStatus {
    Loading,
    Ready,
    Error,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SupportRulesView {
    Loading,
    Normal,
    Empty,
}

#[derive(Clone, Debug)]
pub(super) struct GroupReadState {
    pub status: &'static str,
    pub can_mention_all: Option<bool>,
    pub is_in_group: Option<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum GroupPhase {
    Idle,
    Loading,
    Ready,
    Error,
}

pub(super) struct SupportState {
    pub store: SupportStore,
    pub account: String,
    pub support: SupportAccountRecord,
    pub rules: SupportRulesDocument,
    pub ai_config: Option<AiConfig>,
    pub ai_config_status: AiConfigStatus,
    pub filter: SupportFilter,
    pub page_size: usize,
    pub selected_id: Option<String>,
    pub chat_messages: Vec<wechat_hub_client::Message>,
    pub chat_loading: bool,
    pub chat_error: Option<String>,
    pub send_bubbles: HashMap<String, SupportSendBubble>,
    pub stream_thread: Option<String>,
    pub streaming_stop: Option<Arc<AtomicBool>>,
    pub generation_seq: u64,
    pub busy: Option<String>,
    pub config_open: bool,
    pub rules_open: bool,
    pub records_open: bool,
    pub ai_help_open: bool,
    pub records: Vec<AutoRecord>,
    pub draft_rules: Option<SupportRules>,
    pub stored_lead: Option<SupportLead>,
    pub draft_lead: Option<SupportLead>,
    pub rules_view: SupportRulesView,
    pub rules_notice: Option<String>,
    pub rules_friend_guard: Option<String>,
    pub rules_category_guard: Option<String>,
    pub rules_confirm: Option<PendingAsk>,
    pub dialog: Option<SupportConfirm>,
    pub group_details: HashMap<String, GroupReadState>,
    pub group_unavailable: HashMap<String, String>,
    pub group_auto: GroupAutoRuntimeDocument,
    pub group_list_open: bool,
    pub group_phase: GroupPhase,
    pub group_items: Vec<wechat_hub_client::GroupSummary>,
    pub group_cursor: Option<String>,
    pub group_failure: Option<String>,
    pub group_search: String,
    pub group_search_error: bool,
    pub pending_remove_groups: Option<Vec<String>>,
    pub load_seq: u64,
    pub chat_seq: u64,
    pub ai_config_seq: u64,
    pub group_seq: u64,
    pub rules_draft_target: Option<RulesTextTarget>,
    pub rules_text_sync_pending: bool,
    pub draft_sync_pending: bool,
    pub prompt_override_sync_pending: bool,
    pub default_prompt_sync_pending: bool,
    pub automation: Option<SupportAutomation>,
    pub gates: Arc<SupportAiGateCache>,
    /// The PoC send opt-in (`GPUI_POC_SEND`) shared by the workbench and the
    /// automation worker.
    pub send_gate: wechat_hub_client::support::SendGate,
    pub boot_at: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RulesTextTarget {
    A3,
    A6,
    B5,
    GroupPrompt,
    LeadSummary,
}

impl SupportState {
    pub(super) fn new() -> Self {
        Self {
            store: SupportStore::new(),
            account: String::new(),
            support: SupportAccountRecord::default(),
            rules: SupportRulesDocument::default(),
            ai_config: None,
            ai_config_status: AiConfigStatus::Loading,
            filter: SupportFilter::All,
            page_size: QUEUE_PAGE_SIZE,
            selected_id: None,
            chat_messages: Vec::new(),
            chat_loading: false,
            chat_error: None,
            send_bubbles: HashMap::new(),
            stream_thread: None,
            streaming_stop: None,
            generation_seq: 0,
            busy: None,
            config_open: false,
            rules_open: false,
            records_open: false,
            ai_help_open: false,
            records: Vec::new(),
            draft_rules: None,
            stored_lead: None,
            draft_lead: None,
            rules_view: SupportRulesView::Loading,
            rules_notice: None,
            rules_friend_guard: None,
            rules_category_guard: None,
            rules_confirm: None,
            dialog: None,
            group_details: HashMap::new(),
            group_unavailable: HashMap::new(),
            group_auto: GroupAutoRuntimeDocument::default(),
            group_list_open: false,
            group_phase: GroupPhase::Idle,
            group_items: Vec::new(),
            group_cursor: None,
            group_failure: None,
            group_search: String::new(),
            group_search_error: false,
            pending_remove_groups: None,
            load_seq: 0,
            chat_seq: 0,
            ai_config_seq: 0,
            group_seq: 0,
            rules_draft_target: None,
            rules_text_sync_pending: false,
            draft_sync_pending: false,
            prompt_override_sync_pending: false,
            default_prompt_sync_pending: false,
            automation: None,
            gates: Arc::new(SupportAiGateCache::new()),
            send_gate: wechat_hub_client::support::SendGate::from_env(),
            boot_at: now_millis(),
        }
    }

    /// Switches the workbench to another account: tears down the old worker,
    /// clears per-account UI state, and reloads the new account's local
    /// documents. Used when the selected account changes.
    pub(super) fn reset_for_account(&mut self, account: Option<&str>) {
        self.stop_automation();
        self.reload_for_account(account);
    }

    /// Re-reads the account's local documents without touching the automation
    /// worker (already started or about to be ensured by the caller).
    pub(super) fn reload_for_account(&mut self, account: Option<&str>) {
        self.account = account.unwrap_or("").to_owned();
        self.support = SupportAccountRecord::default();
        self.rules = SupportRulesDocument::default();
        self.ai_config = None;
        self.ai_config_status = AiConfigStatus::Loading;
        self.filter = SupportFilter::All;
        self.page_size = QUEUE_PAGE_SIZE;
        self.selected_id = None;
        self.chat_messages.clear();
        self.chat_loading = false;
        self.chat_error = None;
        self.send_bubbles.clear();
        self.stream_thread = None;
        self.streaming_stop = None;
        self.busy = None;
        self.config_open = false;
        self.rules_open = false;
        self.records_open = false;
        self.ai_help_open = false;
        self.records.clear();
        self.draft_rules = None;
        self.stored_lead = None;
        self.draft_lead = None;
        self.rules_notice = None;
        self.rules_confirm = None;
        self.dialog = None;
        self.group_details.clear();
        self.group_unavailable.clear();
        self.group_list_open = false;
        self.group_phase = GroupPhase::Idle;
        self.group_items.clear();
        self.group_cursor = None;
        self.group_failure = None;
        self.group_search.clear();
        self.pending_remove_groups = None;
        self.rules_draft_target = None;
        self.load_seq = self.load_seq.wrapping_add(1);
        self.chat_seq = self.chat_seq.wrapping_add(1);
        self.ai_config_seq = self.ai_config_seq.wrapping_add(1);
        self.generation_seq = self.generation_seq.wrapping_add(1);
        self.draft_sync_pending = true;
        self.default_prompt_sync_pending = true;
        self.prompt_override_sync_pending = true;
        self.boot_at = now_millis();
        if !self.account.is_empty() {
            self.support = load_support(&self.store, &self.account);
            self.rules = load_support_rules(&self.store, &self.account);
            self.records = load_auto_records(&self.store, &self.account);
            self.group_auto =
                load_group_auto_runtime(&self.store, &self.account, Some(now_millis()));
        }
    }

    pub(super) fn pending_count(&self) -> usize {
        wechat_hub_client::support::state::pending_count(Some(&self.support))
    }

    pub(super) fn stop_automation(&mut self) {
        if let Some(automation) = self.automation.take() {
            automation.stop();
        }
        if let Some(stop) = self.streaming_stop.take() {
            stop.store(true, Ordering::Relaxed);
        }
        self.generation_seq = self.generation_seq.wrapping_add(1);
        self.stream_thread = None;
    }
}

// ---- ChatView support actions ---------------------------------------------

impl ChatView {
    pub(super) fn sync_pending_support_inputs(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.support.default_prompt_sync_pending {
            self.support.default_prompt_sync_pending = false;
            let value = self.support.support.default_prompt.clone();
            self.support_default_prompt_input
                .update(cx, |state, cx| state.set_value(value, window, cx));
        }
        if self.support.draft_sync_pending {
            self.support.draft_sync_pending = false;
            let value = self
                .support
                .selected_id
                .as_deref()
                .and_then(|id| self.support.support.threads.get(id))
                .map(|record| record.draft.clone())
                .unwrap_or_default();
            self.support_draft_input
                .update(cx, |state, cx| state.set_value(value, window, cx));
        }
        if self.support.prompt_override_sync_pending {
            self.support.prompt_override_sync_pending = false;
            let value = self
                .support
                .selected_id
                .as_deref()
                .and_then(|id| self.support.support.threads.get(id))
                .and_then(|record| record.prompt_override.clone())
                .unwrap_or_default();
            self.support_prompt_override_input
                .update(cx, |state, cx| state.set_value(value, window, cx));
        }
        if self.support.rules_text_sync_pending {
            self.support.rules_text_sync_pending = false;
            let value = self.support_rules_text_value();
            self.support_rules_text_input
                .update(cx, |state, cx| state.set_value(value, window, cx));
            let b3 = self
                .support
                .draft_rules
                .as_ref()
                .map(|rules| rules.b3.clone())
                .unwrap_or_default();
            self.support_b3_input
                .update(cx, |state, cx| state.set_value(b3, window, cx));
            let b4 = self
                .support
                .draft_rules
                .as_ref()
                .map(|rules| rules.b4.clone())
                .unwrap_or_default();
            self.support_b4_input
                .update(cx, |state, cx| state.set_value(b4, window, cx));
            let summary = self
                .support
                .draft_lead
                .as_ref()
                .map(|lead| lead.summary.clone())
                .unwrap_or_default();
            self.support_lead_summary_input
                .update(cx, |state, cx| state.set_value(summary, window, cx));
            let contact = self
                .support
                .draft_lead
                .as_ref()
                .map(|lead| lead.contact.clone())
                .unwrap_or_default();
            self.support_lead_contact_input
                .update(cx, |state, cx| state.set_value(contact, window, cx));
        }
        if self.support_rules_category_sync {
            self.support_rules_category_sync = false;
            self.support_rules_category_input
                .update(cx, |state, cx| state.set_value("", window, cx));
        }
        if self.support_group_search_sync {
            self.support_group_search_sync = false;
            self.support_group_search_input
                .update(cx, |state, cx| state.set_value("", window, cx));
        }
    }

    pub(super) fn support_view_activated(&mut self, cx: &mut Context<Self>) {
        let account = self.state.account.clone();
        if self.support.account != account.as_deref().unwrap_or("") {
            self.support.reload_for_account(account.as_deref());
        }
        if let Some(account) = account.as_deref() {
            // Recover stale in-progress states and reload the local documents.
            let support = recover_stale_support(&self.support.store, account);
            self.support.support = support;
            self.support.rules = load_support_rules(&self.support.store, account);
            self.support.records = load_auto_records(&self.support.store, account);
            self.support.group_auto =
                load_group_auto_runtime(&self.support.store, account, Some(now_millis()));
            self.support.default_prompt_sync_pending = true;
            self.support.draft_sync_pending = true;
            self.support.prompt_override_sync_pending = true;
        }
        self.support_load_ai_config(cx);
        if let Some(selected) = self.support.selected_id.clone() {
            self.support_load_chat(selected, cx);
        }
        cx.notify();
    }

    /// Handle a fresh `message.committed` for the automation and workbench.
    pub(super) fn support_on_message_event(&mut self, event: &WechatEvent, cx: &mut Context<Self>) {
        let Some(account) = self.state.account.clone() else {
            return;
        };
        if self.support.account != account {
            self.support.reload_for_account(Some(&account));
        }
        let data = &event.data;
        let thread_id = data
            .get("threadId")
            .and_then(|value| value.as_str())
            .unwrap_or("")
            .to_owned();
        let message_id = data
            .get("messageId")
            .and_then(|value| value.as_str())
            .unwrap_or("")
            .to_owned();
        if thread_id.is_empty() || message_id.is_empty() {
            return;
        }
        let direction = data
            .get("direction")
            .and_then(|value| value.as_str())
            .unwrap_or("");
        let origin = data
            .get("origin")
            .and_then(|value| value.as_str())
            .unwrap_or("");
        let created_at = wechat_hub_client::support::store::parse_rfc3339_millis(&event.created_at);
        let fresh = created_at.is_none_or(|at| at >= self.support.boot_at - 60_000);
        let is_new = event.kind == "message.committed" && fresh;
        if !is_new {
            return;
        }
        let thread = self
            .state
            .threads
            .iter()
            .find(|thread| thread.id == thread_id)
            .cloned();
        let is_group = thread
            .as_ref()
            .map(|thread| thread.kind == "group")
            .unwrap_or_else(|| thread_id.ends_with("@chatroom"));
        let at = created_at.unwrap_or_else(now_millis);
        let thread_name = thread
            .as_ref()
            .map(thread_name_of)
            .unwrap_or_else(|| thread_id.clone());
        self.trace(serde_json::json!({
            "event": "support.event",
            "thread": thread_id,
            "message": message_id,
            "direction": direction,
            "group": is_group,
        }));
        if direction == "incoming" {
            // A fresh incoming message in a marked AI thread makes it wait for a
            // human; an unmarked thread or a human-handled thread is left alone.
            if self
                .support
                .support
                .threads
                .get(&thread_id)
                .is_some_and(|record| record.marked && record.mode == SupportMode::Ai)
            {
                self.support.support = update_support_thread(
                    &self.support.store,
                    &account,
                    &thread_id,
                    ThreadPatch {
                        pending_since: Some(Some(at)),
                        ..Default::default()
                    },
                );
            }
            if let Some(automation) = &self.support.automation {
                if is_group {
                    automation.send(SupportCommand::GroupIncoming {
                        group_id: thread_id.clone(),
                        thread_name: thread_name.clone(),
                        message_id: message_id.clone(),
                        at: Some(at),
                    });
                } else {
                    automation.send(SupportCommand::Incoming(PendingIncoming {
                        thread_id: thread_id.clone(),
                        thread_name: thread_name.clone(),
                        message_id: message_id.clone(),
                        at,
                        first_incoming_at: at,
                        message_type: None,
                        thread_kind: Some("direct".into()),
                        text: None,
                        account_name: self
                            .state
                            .account_summary
                            .as_ref()
                            .and_then(|account| account.own_username.clone()),
                    }));
                }
            }
        } else if direction == "outgoing" && origin != "local_send" {
            let own_send = is_group
                && wechat_hub_client::support::group_auto::is_own_send(
                    &self.support.store,
                    &account,
                    &thread_id,
                    &message_id,
                );
            if !own_send {
                if is_group {
                    if let Some(automation) = &self.support.automation {
                        automation.send(SupportCommand::GroupHumanSend {
                            group_id: thread_id.clone(),
                            at: Some(at),
                        });
                    } else {
                        record_human_message(&self.support.store, &account, &thread_id, Some(at));
                    }
                } else {
                    record_human_message(&self.support.store, &account, &thread_id, Some(at));
                    if let Some(automation) = &self.support.automation {
                        automation.send(SupportCommand::Wake);
                    }
                }
            }
        }
        // Refresh the workbench transcript when the open conversation changed.
        if self.support.selected_id.as_deref() == Some(thread_id.as_str()) {
            self.support_load_chat(thread_id, cx);
        }
        if self.active_view == RailView::Support {
            if let Some(automation) = &self.support.automation {
                automation.send(SupportCommand::Wake);
            }
            cx.notify();
        }
    }

    pub(super) fn support_on_stream_wake(&mut self) {
        if let Some(automation) = &self.support.automation {
            automation.send(SupportCommand::Wake);
        }
    }

    pub(super) fn support_on_send_update(&mut self, event: &WechatEvent) {
        let data = &event.data;
        let intent_id = data
            .get("id")
            .and_then(|value| value.as_str())
            .or_else(|| data.get("intentId").and_then(|value| value.as_str()))
            .unwrap_or("")
            .to_owned();
        let client_id = data
            .get("clientId")
            .and_then(|value| value.as_str())
            .unwrap_or("")
            .to_owned();
        let local_message_id = data
            .get("localMessageId")
            .and_then(|value| value.as_str())
            .unwrap_or("")
            .to_owned();
        if let Some(automation) = &self.support.automation {
            automation.send(SupportCommand::SendUpdate {
                intent_id,
                client_id,
                local_message_id,
            });
        }
    }

    pub(super) fn support_load_ai_config(&mut self, cx: &mut Context<Self>) {
        let (Some(hub), Some(account)) = (self.hub.clone(), self.state.account.clone()) else {
            return;
        };
        self.support.ai_config_seq = self.support.ai_config_seq.wrapping_add(1);
        let seq = self.support.ai_config_seq;
        self.support.ai_config_status = AiConfigStatus::Loading;
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { hub.get_ai_config(&account) })
                .await;
            let _ = this.update(cx, |this, cx| {
                if seq != this.support.ai_config_seq {
                    return;
                }
                match result {
                    Ok(config) => {
                        this.support.ai_config = Some(config);
                        this.support.ai_config_status = AiConfigStatus::Ready;
                        if let Some(config) = &this.support.ai_config {
                            this.support
                                .gates
                                .refresh(&this.support.account, Some(config));
                        }
                    }
                    Err(_) => {
                        this.support.ai_config = None;
                        this.support.ai_config_status = AiConfigStatus::Error;
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn support_configured(&self) -> bool {
        let fields = self.support.ai_config.as_ref().map(|config| {
            wechat_hub_client::support::state::SupportAiConfigFields {
                base_url: Some(config.base_url.clone()),
                key_configured: Some(config.key_configured),
                model: Some(config.model.clone()),
                models: Some(config.models.clone()),
            }
        });
        ai_configured(fields.as_ref())
    }

    fn support_queue_rows(&self) -> Vec<QueueRow> {
        let mut rows: Vec<QueueRow> = Vec::new();
        for (thread_id, record) in &self.support.support.threads {
            if !record.marked {
                continue;
            }
            let Some(thread) = self
                .state
                .threads
                .iter()
                .find(|thread| thread.id == *thread_id)
            else {
                continue;
            };
            let Some(status) = wechat_hub_client::support::state::support_status(Some(record))
            else {
                continue;
            };
            rows.push(QueueRow {
                thread: thread.clone(),
                record: record.clone(),
                status,
            });
        }
        let order = |status: SupportStatus| match status {
            SupportStatus::Pending => 1,
            SupportStatus::Ai => 2,
            SupportStatus::Human => 3,
        };
        rows.sort_by(|left, right| {
            let left_order = order(left.status);
            let right_order = order(right.status);
            if left_order != right_order {
                return left_order.cmp(&right_order);
            }
            if left.status == SupportStatus::Pending {
                return left
                    .record
                    .pending_since
                    .unwrap_or(0)
                    .cmp(&right.record.pending_since.unwrap_or(0));
            }
            right.record.updated_at.cmp(&left.record.updated_at)
        });
        rows
    }

    fn support_selected_row(&self) -> Option<QueueRow> {
        let selected = self.support.selected_id.as_deref()?;
        self.support_queue_rows()
            .into_iter()
            .find(|row| row.thread.id == selected)
    }

    pub(super) fn support_select_row(&mut self, thread_id: String, cx: &mut Context<Self>) {
        self.support.selected_id = Some(thread_id.clone());
        self.support.draft_sync_pending = true;
        self.support.prompt_override_sync_pending = true;
        self.support.send_bubbles.remove(&thread_id);
        self.support_load_chat(thread_id, cx);
        if self.support.rules_open {
            self.support_load_lead_for_selected();
        }
        cx.notify();
    }

    fn support_load_chat(&mut self, thread_id: String, cx: &mut Context<Self>) {
        let (Some(hub), Some(account)) = (self.hub.clone(), self.state.account.clone()) else {
            return;
        };
        if !self.state.is_signed_in() {
            return;
        }
        self.support.chat_seq = self.support.chat_seq.wrapping_add(1);
        let seq = self.support.chat_seq;
        let thread = thread_id.clone();
        self.support.chat_loading = true;
        self.support.chat_error = None;
        cx.spawn(async move |this, cx| {
            let thread_bg = thread.clone();
            let result = cx
                .background_spawn(async move {
                    hub.list_messages_page(&account, &thread_bg, CHAT_MESSAGE_LIMIT, None)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if seq != this.support.chat_seq
                    || this.support.selected_id.as_deref() != Some(thread.as_str())
                {
                    return;
                }
                this.support.chat_loading = false;
                match result {
                    Ok(page) => {
                        let mut items = page.items;
                        items.sort_by(|left, right| {
                            left.created_at
                                .as_deref()
                                .unwrap_or("")
                                .cmp(right.created_at.as_deref().unwrap_or(""))
                        });
                        this.support.chat_messages = items;
                    }
                    Err(error) => {
                        this.support.chat_error = Some(format!("{error:#}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn support_save_thread_record(&mut self, thread_id: &str, record: SupportThreadRecord) {
        let account = self.support.account.clone();
        self.support.support =
            put_support_thread(&self.support.store, &account, thread_id, &record);
    }

    pub(super) fn support_toggle_mode(&mut self, cx: &mut Context<Self>) {
        let Some(row) = self.support_selected_row() else {
            return;
        };
        let mut record = row.record.clone();
        if record.mode == SupportMode::Human {
            if !can_return_to_ai(Some(&record)) {
                return;
            }
            clear_human_message(&self.support.store, &self.support.account, &row.thread.id);
            let next = wechat_hub_client::support::state::return_to_ai(&record);
            self.support_save_thread_record(&row.thread.id, next);
        } else {
            let next = takeover_thread(&record);
            self.support_save_thread_record(&row.thread.id, next);
            record.mode = SupportMode::Human;
        }
        self.support.draft_sync_pending = true;
        cx.notify();
    }

    pub(super) fn support_change_draft(&mut self, value: String, cx: &mut Context<Self>) {
        let Some(row) = self.support_selected_row() else {
            return;
        };
        let mut record = row.record.clone();
        if matches!(
            record.draft_state,
            SupportDraftState::Streaming
                | SupportDraftState::Sending
                | SupportDraftState::NeedsReview
        ) {
            return;
        }
        let is_empty = value.trim().is_empty();
        let next_pending = if record.mode == SupportMode::Ai && !is_empty {
            record.pending_since.or_else(|| Some(now_millis()))
        } else {
            record.pending_since
        };
        record.patch(ThreadPatch {
            draft: Some(value),
            draft_state: Some(if is_empty {
                SupportDraftState::Idle
            } else {
                SupportDraftState::Ready
            }),
            draft_error: Some(String::new()),
            pending_since: Some(next_pending),
            ..Default::default()
        });
        self.support_save_thread_record(&row.thread.id, record);
        cx.notify();
    }

    pub(super) fn support_change_prompt_override(&mut self, value: String, cx: &mut Context<Self>) {
        let Some(row) = self.support_selected_row() else {
            return;
        };
        let next = if value.trim().is_empty() {
            None
        } else {
            Some(value)
        };
        let account = self.support.account.clone();
        self.support.support = update_support_thread(
            &self.support.store,
            &account,
            &row.thread.id,
            ThreadPatch {
                prompt_override: Some(next),
                ..Default::default()
            },
        );
        cx.notify();
    }

    pub(super) fn support_change_default_prompt(&mut self, value: String, cx: &mut Context<Self>) {
        let account = self.support.account.clone();
        if account.is_empty() {
            return;
        }
        self.support.support = wechat_hub_client::support::state::update_support_account(
            &self.support.store,
            &account,
            Some(&value),
        );
        cx.notify();
    }

    pub(super) fn support_change_thread_override(
        &mut self,
        thread_id: &str,
        override_value: SupportThreadOverride,
        cx: &mut Context<Self>,
    ) {
        let account = self.support.account.clone();
        self.support.rules =
            set_thread_override(&self.support.store, &account, thread_id, override_value);
        if let Some(automation) = &self.support.automation {
            automation.send(SupportCommand::RulesChanged);
        }
        cx.notify();
    }

    pub(super) fn support_stop_generation(&mut self, cx: &mut Context<Self>) {
        if let Some(stop) = self.support.streaming_stop.take() {
            stop.store(true, Ordering::Relaxed);
        }
        self.support.generation_seq = self.support.generation_seq.wrapping_add(1);
        if let Some(row) = self.support_selected_row()
            && row.record.draft_state == SupportDraftState::Streaming
        {
            let stopped = draft_stopped(&row.record, None);
            self.support_save_thread_record(&row.thread.id, stopped);
        }
        self.support.stream_thread = None;
        self.support.draft_sync_pending = true;
        self.trace(serde_json::json!({
            "event": "support.draft.stop",
        }));
        cx.notify();
    }

    pub(super) fn support_generate_draft(&mut self, cx: &mut Context<Self>) {
        let Some(row) = self.support_selected_row() else {
            return;
        };
        if !can_generate(Some(&row.record), self.support_configured()) {
            return;
        }
        let (Some(hub), Some(account)) = (self.hub.clone(), self.state.account.clone()) else {
            return;
        };
        let Some(ai_config) = self.support.ai_config.clone() else {
            return;
        };
        let model = if ai_config.model.trim().is_empty() {
            ai_config.models.first().cloned().unwrap_or_default()
        } else {
            ai_config.model.clone()
        };
        if model.is_empty() {
            return;
        }
        if let Some(stop) = self.support.streaming_stop.take() {
            stop.store(true, Ordering::Relaxed);
        }
        self.support.generation_seq = self.support.generation_seq.wrapping_add(1);
        let generation = self.support.generation_seq;
        let stop = Arc::new(AtomicBool::new(false));
        self.support.streaming_stop = Some(stop.clone());
        self.support.stream_thread = Some(row.thread.id.clone());
        self.support.send_bubbles.remove(&row.thread.id);
        let started = draft_started(&row.record);
        self.support_save_thread_record(&row.thread.id, started);
        self.support.draft_sync_pending = true;
        self.trace(serde_json::json!({
            "event": "support.draft.request",
            "thread": row.thread.id,
            "model": model,
        }));

        let thread_id = row.thread.id.clone();
        let store_bg = self.support.store.clone();
        cx.spawn(async move |this, cx| {
            let thread_bg = thread_id.clone();
            let account_bg = account.clone();
            let hub_bg = hub.clone();
            let stop_bg = stop.clone();
            // Fetch history, build the prompt and stream the completion.
            let result = cx
                .background_spawn(async move {
                    let messages = hub_bg
                        .list_messages_page(&account_bg, &thread_bg, CHAT_MESSAGE_LIMIT, None)
                        .map(|page| page.items)
                        .unwrap_or_default();
                    let support = load_support(&store_bg, &account_bg);
                    let system_prompt = effective_prompt(Some(&support), &thread_bg);
                    let built = wechat_hub_client::support::state::build_draft_messages(
                        &messages,
                        &system_prompt,
                    );
                    let messages_json: Vec<serde_json::Value> =
                        built.iter().map(|item| item.to_json()).collect();
                    let mut body = serde_json::json!({
                        "model": model,
                        "stream": true,
                        "messages": messages_json,
                    });
                    if !ai_config.reasoning.is_empty() {
                        body["reasoning_effort"] =
                            serde_json::Value::String(ai_config.reasoning.clone());
                    }
                    hub.stream_ai_chat_with_timeout(
                        &account_bg,
                        &body,
                        Duration::from_millis(
                            wechat_hub_client::support::state::SUPPORT_FIRST_TOKEN_TIMEOUT_MS,
                        ),
                        Duration::from_millis(
                            wechat_hub_client::support::state::SUPPORT_TOTAL_TIMEOUT_MS,
                        ),
                        || stop_bg.load(Ordering::Relaxed),
                        |_| {},
                    )
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if generation != this.support.generation_seq {
                    return;
                }
                this.support.streaming_stop = None;
                this.support.stream_thread = None;
                let Some(current) = this.support.support.threads.get(&thread_id).cloned() else {
                    return;
                };
                match result {
                    Ok(text) => {
                        let done = draft_delta_done(&current, Some(&text));
                        this.support_save_thread_record(&thread_id, done);
                    }
                    Err(error) => {
                        let detail = format!("{error:#}");
                        let next = if stop.load(Ordering::Relaxed) {
                            draft_stopped(&current, None)
                        } else if detail.contains("ai_first_token_timeout")
                            || detail.contains("ai_request_timeout")
                        {
                            draft_failed(&current, "AI response timed out", DraftFailure::Timeout)
                        } else if detail.contains("ai_not_configured") {
                            this.support.ai_config_status = AiConfigStatus::Error;
                            draft_failed(&current, "AI is not configured", DraftFailure::Generation)
                        } else {
                            draft_failed(&current, "AI generation failed", DraftFailure::Generation)
                        };
                        this.support_save_thread_record(&thread_id, next);
                    }
                }
                this.support.draft_sync_pending = true;
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn support_send_draft(&mut self, cx: &mut Context<Self>) {
        let Some(row) = self.support_selected_row() else {
            return;
        };
        if self.groups.send_denied {
            return;
        }
        if !can_send(Some(&row.record), self.groups.send_denied) {
            return;
        }
        if !self.support.send_gate.enabled() {
            self.status(
                format!("Send not enabled (set {SEND_OPT_IN}=1 for an isolated test hub)"),
                cx,
            );
            return;
        }
        let (Some(hub), Some(account)) = (self.hub.clone(), self.state.account.clone()) else {
            return;
        };
        let thread_id = row.thread.id.clone();
        let text = row.record.draft.clone();
        let previous_mode = row.record.mode;
        let sending = draft_sending(&row.record);
        self.support_save_thread_record(&thread_id, sending);
        self.support.send_bubbles.insert(
            thread_id.clone(),
            SupportSendBubble {
                text: text.clone(),
                state: "sending",
                error: None,
            },
        );
        cx.notify();
        cx.spawn(async move |this, cx| {
            let thread_bg = thread_id.clone();
            let account_bg = account.clone();
            let hub_bg = hub.clone();
            let sent_text = text.clone();
            let result = cx
                .background_spawn(async move {
                    let options = SendTextOptions {
                        quote: None,
                        mentions: None,
                        idempotency_key: None,
                    };
                    let intent =
                        hub_bg.send_text_with(&account_bg, &thread_bg, &sent_text, options)?;
                    let mut final_intent = intent.clone();
                    if !matches!(
                        intent.state.as_str(),
                        "accepted" | "failed" | "needs_review" | "cancelled"
                    ) {
                        for attempt in 0..SUPPORT_SEND_POLL_ATTEMPTS {
                            let delay = if attempt < 5 { 150 } else { 700 };
                            std::thread::sleep(Duration::from_millis(delay));
                            if let Ok(next) = hub_bg.get_send(&account_bg, &intent.id) {
                                let terminal = matches!(
                                    next.state.as_str(),
                                    "accepted" | "failed" | "needs_review" | "cancelled"
                                );
                                final_intent = next;
                                if terminal {
                                    break;
                                }
                            }
                        }
                    }
                    Ok::<_, anyhow::Error>(final_intent)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.support.account != account {
                    return;
                }
                let Some(current) = this.support.support.threads.get(&thread_id).cloned() else {
                    return;
                };
                match result {
                    Ok(intent) if intent.state == "accepted" => {
                        this.trace(serde_json::json!({
                            "event": "support.send.result",
                            "thread": thread_id,
                            "state": "accepted",
                        }));
                        let sent = draft_sent(&current);
                        this.support_save_thread_record(&thread_id, sent);
                        record_human_message(
                            &this.support.store,
                            &account,
                            &thread_id,
                            Some(now_millis()),
                        );
                        if let Some(automation) = &this.support.automation {
                            automation.send(SupportCommand::Wake);
                        }
                        this.support.send_bubbles.insert(
                            thread_id.clone(),
                            SupportSendBubble {
                                text: text.clone(),
                                state: "accepted",
                                error: None,
                            },
                        );
                        if this.support.selected_id.as_deref() == Some(thread_id.as_str()) {
                            this.support_load_chat(thread_id.clone(), cx);
                        }
                    }
                    Ok(intent) if intent.state == "failed" => {
                        let message = intent
                            .error_code
                            .clone()
                            .unwrap_or_else(|| "Send failed".into());
                        let next = draft_send_failed(&current, &message, previous_mode);
                        this.support_save_thread_record(&thread_id, next);
                        this.support.send_bubbles.insert(
                            thread_id.clone(),
                            SupportSendBubble {
                                text: text.clone(),
                                state: "failed",
                                error: Some(message),
                            },
                        );
                    }
                    Ok(intent) if intent.state == "cancelled" => {
                        let next = draft_send_cancelled(&current, previous_mode);
                        this.support_save_thread_record(&thread_id, next);
                        this.support.send_bubbles.insert(
                            thread_id.clone(),
                            SupportSendBubble {
                                text: text.clone(),
                                state: "cancelled",
                                error: None,
                            },
                        );
                    }
                    Ok(_) => {
                        this.trace(serde_json::json!({
                            "event": "support.send.result",
                            "thread": thread_id,
                            "state": "needs_review",
                        }));
                        let message = "Send result unconfirmed; check the chat".to_owned();
                        let next = draft_needs_review(&current, &message);
                        this.support_save_thread_record(&thread_id, next);
                        this.support.send_bubbles.insert(
                            thread_id.clone(),
                            SupportSendBubble {
                                text: text.clone(),
                                state: "needs_review",
                                error: Some(message),
                            },
                        );
                    }
                    Err(error) => {
                        let message = format!("{error:#}");
                        let next = draft_send_failed(&current, &message, previous_mode);
                        this.support_save_thread_record(&thread_id, next);
                        this.support.send_bubbles.insert(
                            thread_id.clone(),
                            SupportSendBubble {
                                text: text.clone(),
                                state: "failed",
                                error: Some(message),
                            },
                        );
                    }
                }
                this.support.draft_sync_pending = true;
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn support_request_unmark(&mut self) {
        self.support.dialog = Some(SupportConfirm::Unmark);
    }

    pub(super) fn support_confirm_unmark(&mut self) {
        let Some(row) = self.support_selected_row() else {
            return;
        };
        if self.support.stream_thread.as_deref() == Some(row.thread.id.as_str()) {
            self.support_stop_generation_quiet();
        }
        let account = self.support.account.clone();
        clear_human_message(&self.support.store, &account, &row.thread.id);
        self.support.support = remove_support_thread(&self.support.store, &account, &row.thread.id);
        self.support.send_bubbles.remove(&row.thread.id);
        self.support.selected_id = None;
        self.support.dialog = None;
        self.support.draft_sync_pending = true;
        self.support.prompt_override_sync_pending = true;
    }

    fn support_stop_generation_quiet(&mut self) {
        if let Some(stop) = self.support.streaming_stop.take() {
            stop.store(true, Ordering::Relaxed);
        }
        self.support.generation_seq = self.support.generation_seq.wrapping_add(1);
        self.support.stream_thread = None;
    }

    pub(super) fn support_mark_active_thread(&mut self, cx: &mut Context<Self>) {
        let Some(thread) = self.active_thread().cloned() else {
            return;
        };
        let account = self.state.account_summary.clone();
        if !support_eligible(Some(&thread), account.as_ref()) {
            return;
        }
        let account_id = self.support.account.clone();
        if account_id.is_empty() {
            return;
        }
        let record = mark_thread();
        self.support.support =
            put_support_thread(&self.support.store, &account_id, &thread.id, &record);
        self.status(format!("Marked {} as support", thread_name_of(&thread)), cx);
        self.trace(serde_json::json!({
            "event": "support.mark",
            "thread": thread.id,
        }));
        cx.notify();
    }

    pub(super) fn support_unmark_active_thread(&mut self, cx: &mut Context<Self>) {
        let Some(thread) = self.active_thread().cloned() else {
            return;
        };
        let account_id = self.support.account.clone();
        if account_id.is_empty() {
            return;
        }
        clear_human_message(&self.support.store, &account_id, &thread.id);
        self.support.support = remove_support_thread(&self.support.store, &account_id, &thread.id);
        if self.support.selected_id.as_deref() == Some(thread.id.as_str()) {
            self.support.selected_id = None;
        }
        self.status(
            format!("Removed support mark from {}", thread_name_of(&thread)),
            cx,
        );
        self.trace(serde_json::json!({
            "event": "support.unmark",
            "thread": thread.id,
        }));
        cx.notify();
    }

    // ---- rule drawer ------------------------------------------------------

    pub(super) fn support_open_rules(&mut self, cx: &mut Context<Self>) {
        let account = self.support.account.clone();
        self.support.rules = load_support_rules(&self.support.store, &account);
        self.support.rules_open = true;
        self.support.rules_view = if has_stored_support_rules(&self.support.store, &account) {
            SupportRulesView::Normal
        } else {
            SupportRulesView::Empty
        };
        self.support.draft_rules = Some(self.support.rules.rules.clone());
        self.support.rules_notice = None;
        self.support.rules_confirm = None;
        self.support.rules_draft_target = Some(RulesTextTarget::A3);
        self.support.rules_text_sync_pending = true;
        self.support_load_lead_for_selected();
        self.support_load_group_runtime(cx);
        cx.notify();
    }

    fn support_load_lead_for_selected(&mut self) {
        let account = self.support.account.clone();
        let Some(selected) = self.support.selected_id.clone() else {
            self.support.stored_lead = None;
            self.support.draft_lead = None;
            return;
        };
        let lead = load_support_lead(&self.support.store, &account, &selected);
        self.support.stored_lead = Some(lead.clone());
        self.support.draft_lead = Some(lead);
        self.support.rules_draft_target = Some(RulesTextTarget::LeadSummary);
        self.support.rules_text_sync_pending = true;
    }

    fn support_load_group_runtime(&mut self, _cx: &mut Context<Self>) {
        let account = self.support.account.clone();
        self.support.group_auto =
            load_group_auto_runtime(&self.support.store, &account, Some(now_millis()));
    }

    pub(super) fn support_close_rules(&mut self, cx: &mut Context<Self>) {
        let dirty = self.support_rules_dirty();
        if dirty {
            self.support.dialog = Some(SupportConfirm::DiscardRules);
            return;
        }
        self.support.rules_open = false;
        self.support.draft_rules = None;
        self.support.rules_confirm = None;
        cx.notify();
    }

    fn support_rules_dirty(&self) -> bool {
        let Some(draft) = &self.support.draft_rules else {
            return false;
        };
        if *draft != self.support.rules.rules {
            return true;
        }
        if let (Some(draft_lead), Some(stored)) =
            (&self.support.draft_lead, &self.support.stored_lead)
        {
            return draft_lead != stored;
        }
        false
    }

    pub(super) fn support_patch_rules(&mut self, patch: impl FnOnce(&mut SupportRules)) {
        if let Some(draft) = self.support.draft_rules.as_mut() {
            patch(draft);
        }
    }

    pub(super) fn support_save_rules(&mut self, cx: &mut Context<Self>) {
        let Some(draft) = self.support.draft_rules.clone() else {
            return;
        };
        if self.support_save_blocked() {
            return;
        }
        let account = self.support.account.clone();
        let latest = load_support_rules(&self.support.store, &account);
        let mut doc = latest;
        doc.rules = draft;
        self.support.rules = save_support_rules(&self.support.store, &account, doc);
        if let (Some(selected), Some(draft_lead)) = (
            self.support.selected_id.clone(),
            self.support.draft_lead.clone(),
        ) && self.support.stored_lead.as_ref() != Some(&draft_lead)
        {
            let saved = save_support_lead(
                &self.support.store,
                &account,
                &selected,
                LeadPatch {
                    intent: Some(draft_lead.intent),
                    categories: Some(draft_lead.categories),
                    budget: Some(draft_lead.budget),
                    contact: Some(draft_lead.contact),
                    summary: Some(draft_lead.summary),
                    next_step: Some(draft_lead.next_step),
                    status: Some(draft_lead.status),
                    updated_at: None,
                },
            );
            self.support.stored_lead = Some(saved.clone());
            self.support.draft_lead = Some(saved);
        }
        if let Some(automation) = &self.support.automation {
            automation.send(SupportCommand::RulesChanged);
        }
        self.support.rules_notice = Some("Saved on this device for the current account.".into());
        self.trace(serde_json::json!({
            "event": "support.rules.save",
            "account": account,
            "masterEnabled": self.support.rules.master_enabled,
            "everEnabled": self.support.rules.ever_enabled,
        }));
        cx.notify();
    }

    fn support_save_blocked(&self) -> bool {
        let Some(draft) = &self.support.draft_rules else {
            return true;
        };
        (draft.a3.enabled && draft.a3.text.trim().is_empty())
            || (draft.b5.enabled && draft.b5.text.trim().is_empty())
            || (draft.a5 == SupportFailoverAction::Fallback && draft.a6.trim().is_empty())
    }

    pub(super) fn support_request_reset_rules(&mut self) {
        self.support.dialog = Some(SupportConfirm::ResetRules);
    }

    pub(super) fn support_confirm_reset_rules(&mut self, cx: &mut Context<Self>) {
        let account = self.support.account.clone();
        let reset = reset_support_rules(&self.support.store, &account);
        self.support.rules = reset.clone();
        self.support.draft_rules = Some(reset.rules);
        self.support.dialog = None;
        self.support.rules_notice =
            Some("Safe defaults restored; the automatic records are untouched.".into());
        self.support.rules_text_sync_pending = true;
        if let Some(automation) = &self.support.automation {
            automation.send(SupportCommand::RulesChanged);
        }
        cx.notify();
    }

    pub(super) fn support_cancel_dialog(&mut self) {
        self.support.dialog = None;
        self.support.rules_confirm = None;
    }

    pub(super) fn support_confirm_discard_rules(&mut self, cx: &mut Context<Self>) {
        self.support.rules_open = false;
        self.support.draft_rules = None;
        self.support.dialog = None;
        cx.notify();
    }

    // ---- records ----------------------------------------------------------

    pub(super) fn support_open_records(&mut self, cx: &mut Context<Self>) {
        let account = self.support.account.clone();
        self.support.records = load_auto_records(&self.support.store, &account);
        self.support.records_open = true;
        cx.notify();
    }

    pub(super) fn support_request_clear_records(&mut self) {
        if !self.support.records.is_empty() {
            self.support.dialog = Some(SupportConfirm::ClearRecords);
        }
    }

    pub(super) fn support_confirm_clear_records(&mut self, cx: &mut Context<Self>) {
        let account = self.support.account.clone();
        clear_auto_records(&self.support.store, &account);
        self.support.records.clear();
        self.support.dialog = None;
        self.trace(serde_json::json!({
            "event": "support.records.clear",
            "account": account,
        }));
        cx.notify();
    }

    // ---- confirmations ----------------------------------------------------

    pub(super) fn support_accept_ask(&mut self, also_master: bool, cx: &mut Context<Self>) {
        let Some(ask) = self.support.rules_confirm.take() else {
            return;
        };
        let account = self.support.account.clone();
        let latest = load_support_rules(&self.support.store, &account);
        let mut doc = latest.clone();
        doc.acknowledged.insert(ask.ack_key.clone(), true);
        self.support.rules = save_support_rules(&self.support.store, &account, doc);
        self.support_apply_ask(&ask.apply);
        if also_master && !self.support.rules.master_enabled {
            self.support.rules = set_master_enabled(&self.support.store, &account, true);
        }
        if let Some(automation) = &self.support.automation {
            automation.send(SupportCommand::RulesChanged);
        }
        cx.notify();
    }

    pub(super) fn support_cancel_ask(&mut self, cx: &mut Context<Self>) {
        if let Some(ask) = self.support.rules_confirm.take()
            && let Some(revert) = &ask.revert
        {
            self.support_apply_ask(revert);
        }
        cx.notify();
    }

    fn support_apply_ask(&mut self, apply: &PendingApply) {
        match apply {
            PendingApply::AutoReply(next) => {
                self.support_patch_rules(|rules| rules.a1 = *next);
            }
            PendingApply::WelcomeReply(next) => {
                self.support_patch_rules(|rules| rules.a3.enabled = *next);
            }
            PendingApply::FriendAuto => {
                self.support_patch_rules(|rules| {
                    rules.b1 = true;
                    rules.b2 = true;
                });
            }
            PendingApply::WelcomeFriend(next) => {
                self.support_patch_rules(|rules| rules.b5.enabled = *next);
            }
            PendingApply::SourceScope(next) => {
                self.support_patch_rules(|rules| rules.b2 = *next);
            }
            PendingApply::GroupReply(next) => {
                self.support_patch_rules(|rules| rules.c1 = *next);
            }
            PendingApply::GroupScope(scope) => {
                self.support_patch_rules(|rules| rules.c3 = *scope);
            }
            PendingApply::GroupRange(id, range) => {
                let id = id.clone();
                let range = *range;
                self.support_patch_rules(|rules| {
                    if let Some(row) = rules.c2.iter_mut().find(|row| row.id == id) {
                        row.range = range;
                    }
                });
            }
        }
    }

    pub(super) fn support_acknowledged(&self, key: &str) -> bool {
        self.support
            .rules
            .acknowledged
            .get(key)
            .copied()
            .unwrap_or(false)
    }

    // ---- group picker -----------------------------------------------------

    pub(super) fn support_toggle_group_list(&mut self, cx: &mut Context<Self>) {
        self.support.group_list_open = !self.support.group_list_open;
        if self.support.group_list_open && self.support.group_phase == GroupPhase::Idle {
            self.support_load_groups(false, cx);
        }
        cx.notify();
    }

    pub(super) fn support_load_groups(&mut self, append: bool, cx: &mut Context<Self>) {
        let (Some(hub), Some(account)) = (self.hub.clone(), self.state.account.clone()) else {
            return;
        };
        self.support.group_seq = self.support.group_seq.wrapping_add(1);
        let seq = self.support.group_seq;
        let search = self.support.group_search.clone();
        let cursor = if append {
            self.support.group_cursor.clone()
        } else {
            None
        };
        self.support.group_phase = GroupPhase::Loading;
        self.support.group_failure = None;
        cx.spawn(async move |this, cx| {
            let search_bg = search.clone();
            let cursor_bg = cursor.clone();
            let result = cx
                .background_spawn(async move {
                    hub.list_groups(&account, 50, cursor_bg.as_deref(), &search_bg)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if seq != this.support.group_seq {
                    return;
                }
                match result {
                    Ok(page) => {
                        if append {
                            this.support.group_items.extend(page.items);
                        } else {
                            this.support.group_items = page.items;
                        }
                        this.support.group_cursor = page.next_cursor;
                        this.support.group_phase = GroupPhase::Ready;
                        this.support.group_search_error = false;
                    }
                    Err(error) => {
                        this.support.group_failure = Some(format!("{error:#}"));
                        this.support.group_phase = GroupPhase::Error;
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn support_read_group_detail(&mut self, group_id: String, cx: &mut Context<Self>) {
        let (Some(hub), Some(account)) = (self.hub.clone(), self.state.account.clone()) else {
            return;
        };
        self.support.group_details.insert(
            group_id.clone(),
            GroupReadState {
                status: "loading",
                can_mention_all: None,
                is_in_group: None,
            },
        );
        cx.spawn(async move |this, cx| {
            let id = group_id.clone();
            let result = cx
                .background_spawn(async move { hub.get_group(&account, &id) })
                .await;
            let _ = this.update(cx, |this, cx| {
                let state = match result {
                    Ok(detail) => {
                        let state = GroupReadState {
                            status: "ready",
                            can_mention_all: detail.can_mention_all,
                            is_in_group: detail.is_in_group,
                        };
                        let unavailable = if detail.is_in_group == Some(false) {
                            Some("left".to_owned())
                        } else {
                            None
                        };
                        if let Some(reason) = unavailable {
                            this.support
                                .group_unavailable
                                .insert(group_id.clone(), reason);
                        } else {
                            this.support.group_unavailable.remove(&group_id);
                        }
                        state
                    }
                    Err(error) => {
                        this.support.group_failure.replace(format!("{error:#}"));
                        GroupReadState {
                            status: "error",
                            can_mention_all: None,
                            is_in_group: None,
                        }
                    }
                };
                this.support.group_details.insert(group_id, state);
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn support_add_group(&mut self, group_id: String, name: String) {
        self.support_patch_rules(|rules| {
            if rules.c2.iter().any(|row| row.id == group_id) {
                return;
            }
            rules.c2.push(SupportGroupRule {
                id: group_id.clone(),
                name,
                selected: true,
                mode: SupportThreadOverride::Follow,
                prompt: String::new(),
                range: SupportGroupRange::Follow,
            });
        });
        self.support.rules_notice =
            Some("Added to the support group list; save to activate.".into());
    }

    pub(super) fn support_remove_group(&mut self, group_id: &str) {
        let Some(draft) = self.support.draft_rules.as_mut() else {
            return;
        };
        draft.c2.retain(|row| row.id != group_id);
        let account = self.support.account.clone();
        let mut latest = load_support_rules(&self.support.store, &account);
        let key = mention_all_ack_key(Some(group_id));
        if latest.acknowledged.remove(&key).is_some() {
            self.support.rules = save_support_rules(&self.support.store, &account, latest);
        }
        self.support.rules_notice =
            Some("Removed from the support group list; prompt overrides and @everyone acknowledgements are cleared.".into());
    }

    // ---- automation lifecycle --------------------------------------------

    pub(super) fn support_ensure_automation(
        &mut self,
        hub: &Option<Arc<HubClient>>,
        account: Option<&str>,
    ) {
        let (Some(hub), Some(account)) = (hub.clone(), account) else {
            return;
        };
        if !self.state.is_signed_in() {
            return;
        }
        if self
            .support
            .automation
            .as_ref()
            .map(SupportAutomation::account)
            == Some(account)
        {
            return;
        }
        if let Some(existing) = self.support.automation.take() {
            existing.stop();
        }
        // Keep the AI-gate cache the worker reads in sync with what the UI
        // has read and what settings writes refresh.
        if let Some(config) = &self.support.ai_config {
            self.support.gates.refresh(account, Some(config));
        }
        let hub_trait: Arc<dyn wechat_hub_client::support::auto::SupportHub> = Arc::new(
            wechat_hub_client::support::auto::HubSupport::new(account.to_owned(), hub),
        );
        self.support.automation = Some(SupportAutomation::start(
            account,
            hub_trait,
            self.support.store.clone(),
            self.support.gates.clone(),
            self.support.send_gate.clone(),
        ));
    }

    // ---- helpers used by render ------------------------------------------

    pub(super) fn support_group_search_changed(&mut self, cx: &mut Context<Self>) {
        let value = self
            .support_group_search_input
            .read(cx)
            .value()
            .trim()
            .chars()
            .take(256)
            .collect::<String>();
        self.support.group_search = value;
        self.support.group_phase = GroupPhase::Idle;
        self.support.group_list_open = true;
        self.support_load_groups(false, cx);
    }

    pub(super) fn support_add_custom_category(&mut self, value: String, cx: &mut Context<Self>) {
        if value.is_empty() {
            return;
        }
        let Some(lead) = self.support.draft_lead.as_mut() else {
            return;
        };
        if lead.categories.iter().any(|item| item == &value) {
            self.support.rules_category_guard = Some("That need category already exists.".into());
            cx.notify();
            return;
        }
        const LEAD_CATEGORY_TEXT: [&str; 6] = [
            "product",
            "price",
            "after_sales",
            "partner",
            "complaint",
            "other",
        ];
        let custom = lead
            .categories
            .iter()
            .filter(|item| !LEAD_CATEGORY_TEXT.contains(&item.as_str()))
            .count();
        if custom >= 3 {
            self.support.rules_category_guard =
                Some("You can add at most 3 custom need categories.".into());
            cx.notify();
            return;
        }
        self.support.rules_category_guard = None;
        lead.categories.push(value);
        self.support_rules_category_sync = true;
        cx.notify();
    }

    pub(super) fn support_rules_text_value(&self) -> String {
        let draft = self.support.draft_rules.as_ref();
        let lead = self.support.draft_lead.as_ref();
        match self.support.rules_draft_target {
            Some(RulesTextTarget::A3) => {
                draft.map(|rules| rules.a3.text.clone()).unwrap_or_default()
            }
            Some(RulesTextTarget::A6) => draft.map(|rules| rules.a6.clone()).unwrap_or_default(),
            Some(RulesTextTarget::B5) => {
                draft.map(|rules| rules.b5.text.clone()).unwrap_or_default()
            }
            Some(RulesTextTarget::GroupPrompt) => {
                let group_id = &self.support_group_prompt_target;
                draft
                    .and_then(|rules| rules.c2.iter().find(|row| &row.id == group_id))
                    .map(|row| row.prompt.clone())
                    .unwrap_or_default()
            }
            Some(RulesTextTarget::LeadSummary) => {
                lead.map(|lead| lead.summary.clone()).unwrap_or_default()
            }
            None => String::new(),
        }
    }

    pub(super) fn support_apply_rules_text(&mut self, value: String) {
        match self.support.rules_draft_target {
            Some(RulesTextTarget::A3) => {
                self.support_patch_rules(|rules| rules.a3.text = value);
            }
            Some(RulesTextTarget::A6) => {
                self.support_patch_rules(|rules| rules.a6 = value);
            }
            Some(RulesTextTarget::B5) => {
                self.support_patch_rules(|rules| rules.b5.text = value);
            }
            Some(RulesTextTarget::GroupPrompt) => {
                let group_id = self.support_group_prompt_target.clone();
                self.support_patch_rules(|rules| {
                    if let Some(row) = rules.c2.iter_mut().find(|row| row.id == group_id) {
                        row.prompt = value;
                    }
                });
            }
            Some(RulesTextTarget::LeadSummary) => {
                let summary: String = value.chars().take(SUPPORT_LEAD_SUMMARY_MAX_CHARS).collect();
                if let Some(lead) = self.support.draft_lead.as_mut() {
                    lead.summary = summary;
                }
            }
            None => {}
        }
    }
}

// ---- rendering ------------------------------------------------------------

impl ChatView {
    pub(super) fn support_open_config(&mut self, cx: &mut Context<Self>) {
        self.support.config_open = true;
        self.support.default_prompt_sync_pending = true;
        cx.notify();
    }

    pub(super) fn support_close_config(&mut self) {
        self.support.config_open = false;
    }

    pub(super) fn support_open_ai_settings(&mut self, cx: &mut Context<Self>) {
        self.support.config_open = false;
        self.support.rules_open = false;
        self.support.ai_help_open = false;
        self.open_ai_settings(cx);
    }

    pub(super) fn support_close_ai_help(&mut self) {
        self.support.ai_help_open = false;
    }

    pub(super) fn support_gate_switch(
        &mut self,
        kind: SupportConfirmKind,
        apply: PendingApply,
        turning_on: bool,
        cx: &mut Context<Self>,
    ) {
        if !turning_on || self.support_acknowledged(kind.ack_key()) {
            self.support_apply_ask(&apply);
        } else {
            self.support.rules_confirm = Some(PendingAsk {
                kind,
                ack_key: kind.ack_key().to_owned(),
                apply,
                revert: None,
            });
        }
        cx.notify();
    }

    pub(super) fn support_ask_master(&mut self, next: bool, cx: &mut Context<Self>) {
        let account = self.support.account.clone();
        self.support.rules = set_master_enabled(&self.support.store, &account, next);
        self.trace(serde_json::json!({
            "event": "support.master",
            "enabled": next,
        }));
        self.support.rules_notice = Some(
            if next {
                "Automatic takeover is on; only messages that arrive after it are handled."
            } else {
                "Automatic takeover is paused; rules are saved but inactive."
            }
            .into(),
        );
        if let Some(automation) = &self.support.automation {
            automation.send(SupportCommand::RulesChanged);
        }
        cx.notify();
    }

    pub(super) fn support_change_group_range(
        &mut self,
        group_id: String,
        range: SupportGroupRange,
        cx: &mut Context<Self>,
    ) {
        if range == SupportGroupRange::MentionsSelfOrAll {
            let ack_key = mention_all_ack_key(Some(&group_id));
            if !self.support_acknowledged(&ack_key) {
                self.support_patch_rules(|rules| {
                    if let Some(row) = rules.c2.iter_mut().find(|row| row.id == group_id) {
                        row.range = range;
                    }
                });
                self.support.rules_confirm = Some(PendingAsk {
                    kind: SupportConfirmKind::MentionAll,
                    ack_key,
                    apply: PendingApply::GroupRange(group_id, range),
                    revert: None,
                });
                cx.notify();
                return;
            }
        }
        self.support_patch_rules(|rules| {
            if let Some(row) = rules.c2.iter_mut().find(|row| row.id == group_id) {
                row.range = range;
            }
        });
        cx.notify();
    }

    pub(super) fn support_change_rule_template(
        &mut self,
        target: RulesTextTarget,
        enabled: Option<bool>,
        text: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.support_patch_rules(|rules| {
            let template: &mut SupportTemplate = match target {
                RulesTextTarget::A3 => &mut rules.a3,
                RulesTextTarget::B5 => &mut rules.b5,
                _ => return,
            };
            if let Some(enabled) = enabled {
                template.enabled = enabled;
            }
            if let Some(text) = text {
                template.text = if text == CUSTOM_TEXT {
                    String::new()
                } else {
                    text
                };
            }
        });
        cx.notify();
    }

    pub(super) fn support_focus_rules_text(
        &mut self,
        target: RulesTextTarget,
        cx: &mut Context<Self>,
    ) {
        self.support.rules_draft_target = Some(target);
        self.support.rules_text_sync_pending = true;
        cx.notify();
    }

    pub(super) fn support_group_prompt_target(&mut self, group_id: String, cx: &mut Context<Self>) {
        self.support_group_prompt_target = group_id;
        self.support.rules_draft_target = Some(RulesTextTarget::GroupPrompt);
        self.support.rules_text_sync_pending = true;
        cx.notify();
    }
}

const CUSTOM_TEXT: &str = "__custom__";

impl ChatView {
    pub(super) fn render_support(&mut self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = cx.theme().colors;
        let rows = self.support_queue_rows();
        let configured = self.support_configured();
        let send_denied = self.groups.send_denied;
        let selected = self.support_selected_row();
        let master_on = self.support.rules.master_enabled;

        let header = h_flex()
            .justify_between()
            .p_3()
            .gap_2()
            .border_b_1()
            .border_color(colors.border)
            .child(
                v_flex()
                    .gap_1()
                    .child(div().text_lg().child(Label::new("AI support")))
                    .child(
                        div()
                            .text_xs()
                            .text_color(colors.muted_foreground)
                            .child(Label::new("AI drafts · agent confirms and sends")),
                    ),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("support-open-config")
                            .label("Prompt")
                            .on_click(cx.listener(|this, _, _, cx| this.support_open_config(cx))),
                    )
                    .child(
                        Button::new("support-open-rules")
                            .label("Automatic rules")
                            .on_click(cx.listener(|this, _, _, cx| this.support_open_rules(cx))),
                    )
                    .child(
                        Button::new("support-open-records")
                            .label("Records")
                            .on_click(cx.listener(|this, _, _, cx| this.support_open_records(cx))),
                    ),
            );

        let mut banners = v_flex().gap_1().px_3().py_2();
        if send_denied {
            banners = banners.child(
                div()
                    .text_sm()
                    .text_color(rgb(0xdc2626))
                    .child(Label::new("All sending is disabled in the workbench")),
            );
        }
        if self.support.ai_config_status == AiConfigStatus::Error {
            banners = banners.child(div().text_sm().text_color(rgb(0xb45309)).child(Label::new(
                "Could not load the AI configuration. Viewing chats still works.",
            )));
        } else if self.support.ai_config_status == AiConfigStatus::Ready && !configured {
            banners =
                banners.child(
                    h_flex()
                        .gap_2()
                        .child(
                            div()
                                .text_sm()
                                .text_color(rgb(0xb45309))
                                .child(Label::new("AI is not configured")),
                        )
                        .child(Button::new("support-setup-ai").label("Set up").on_click(
                            cx.listener(|this, _, _, cx| this.support_open_ai_settings(cx)),
                        )),
                );
        }
        banners = banners.child(div().text_xs().text_color(colors.muted_foreground).child(
            Label::new(if master_on {
                "Automatic takeover is on · auto-replies pause when the app closes"
            } else {
                "Automatic takeover is paused · rules are saved but inactive"
            }),
        ));

        // Queue pane
        let queue_rows = rows.clone();
        let selected_id = selected.as_ref().map(|row| row.thread.id.clone());
        let filter = self.support.filter;
        let filter_rows = |rows: &[QueueRow], filter: SupportFilter| -> Vec<QueueRow> {
            rows.iter()
                .filter(|row| match filter {
                    SupportFilter::All => true,
                    SupportFilter::Pending => row.status == SupportStatus::Pending,
                    SupportFilter::Human => row.status == SupportStatus::Human,
                })
                .cloned()
                .collect()
        };
        let filtered_all = filter_rows(&queue_rows, filter);
        let total_filtered = filtered_all.len();
        let filtered: Vec<QueueRow> = filtered_all
            .into_iter()
            .take(self.support.page_size)
            .collect();
        let pending_total = filter_rows(&queue_rows, SupportFilter::Pending).len();
        let human_total = filter_rows(&queue_rows, SupportFilter::Human).len();

        let queue_chip = |label: String, active: bool, target: SupportFilter| {
            Button::new(SharedString::from(format!(
                "support-filter-{}",
                target_label(target)
            )))
            .label(if active {
                format!("• {label}")
            } else {
                label
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                this.support.filter = target;
                this.support.page_size = QUEUE_PAGE_SIZE;
                cx.notify();
            }))
        };

        let queue = v_flex()
            .w(px(300.))
            .min_h(px(0.))
            .border_r_1()
            .border_color(colors.border)
            .child(
                v_flex()
                    .p_2()
                    .gap_2()
                    .child(
                        div()
                            .text_sm()
                            .child(Label::new(format!("Support chats · {}", queue_rows.len()))),
                    )
                    .child(
                        h_flex()
                            .gap_1()
                            .flex_wrap()
                            .child(queue_chip(
                                format!("All {}", queue_rows.len()),
                                filter == SupportFilter::All,
                                SupportFilter::All,
                            ))
                            .child(queue_chip(
                                format!("Pending {pending_total}"),
                                filter == SupportFilter::Pending,
                                SupportFilter::Pending,
                            ))
                            .child(queue_chip(
                                format!("With agent {human_total}"),
                                filter == SupportFilter::Human,
                                SupportFilter::Human,
                            )),
                    ),
            )
            .child(
                v_flex()
                    .id("support-queue-list")
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scrollbar()
                    .p_2()
                    .gap_1()
                    .when(queue_rows.is_empty(), |this| {
                        this.child(
                            v_flex()
                                .gap_1()
                                .child(Label::new("No support chats yet."))
                                .child(div().text_xs().text_color(colors.muted_foreground).child(
                                    Label::new(
                                        "Open a direct chat and choose Mark as support to add it.",
                                    ),
                                ))
                                .child(
                                    Button::new("support-empty-go-chats")
                                        .label("Choose a chat")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.set_active_view(RailView::Chats, cx)
                                        })),
                                ),
                        )
                    })
                    .when(!queue_rows.is_empty() && filtered.is_empty(), |this| {
                        this.child(
                            div()
                                .text_sm()
                                .text_color(colors.muted_foreground)
                                .child(Label::new("No chats match this filter.")),
                        )
                    })
                    .children(filtered.into_iter().map(|row| {
                        let active = selected_id.as_deref() == Some(row.thread.id.as_str());
                        let thread_id = row.thread.id.clone();
                        div()
                            .id(SharedString::from(format!("support-row-{}", row.thread.id)))
                            .p_2()
                            .rounded_md()
                            .border_1()
                            .border_color(if active { colors.accent } else { colors.border })
                            .when(active, |this| this.bg(colors.muted))
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                h_flex()
                                    .justify_between()
                                    .gap_2()
                                    .child(Label::new(thread_name_of(&row.thread)))
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(colors.muted_foreground)
                                            .child(Label::new(status_label(row.status))),
                                    ),
                            )
                            .child(div().text_xs().text_color(colors.muted_foreground).child(
                                Label::new(format!(
                                    "{} · {}",
                                    thread_kind_label(&row.thread),
                                    preview_text(&row.thread)
                                )),
                            ))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.support_select_row(thread_id.clone(), cx)
                            }))
                    }))
                    .when(total_filtered > self.support.page_size, |this| {
                        this.child(
                            Button::new("support-load-more")
                                .label("Load more")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.support.page_size += QUEUE_PAGE_SIZE;
                                    cx.notify();
                                })),
                        )
                    }),
            );

        // Chat + draft panes
        let chat_pane = self.render_support_chat(selected.as_ref(), configured, send_denied, cx);
        let draft_pane = self.render_support_draft(selected.as_ref(), configured, send_denied, cx);
        let overlay = self.support_overlay(cx);

        v_flex()
            .relative()
            .flex_1()
            .min_h(px(0.))
            .child(header)
            .child(banners)
            .child(
                h_flex()
                    .flex_1()
                    .min_h(px(0.))
                    .child(queue)
                    .child(chat_pane)
                    .child(draft_pane),
            )
            .when_some(overlay, |this, overlay| this.child(overlay))
    }

    fn render_support_chat(
        &mut self,
        selected: Option<&QueueRow>,
        _configured: bool,
        _send_denied: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = cx.theme().colors;
        let Some(row) = selected else {
            return v_flex()
                .flex_1()
                .min_w(px(0.))
                .p_4()
                .gap_2()
                .child(Label::new("Select a support chat to view its messages."))
                .into_any_element();
        };
        let thread_id = row.thread.id.clone();
        let thread_override =
            wechat_hub_client::support::rules::thread_override_for(&self.support.rules, &thread_id);
        let mode = row.record.mode;
        let header =
            h_flex()
                .p_3()
                .gap_2()
                .justify_between()
                .border_b_1()
                .border_color(colors.border)
                .child(
                    v_flex()
                        .gap_1()
                        .child(
                            div()
                                .text_lg()
                                .child(Label::new(thread_name_of(&row.thread))),
                        )
                        .child(div().text_xs().text_color(colors.muted_foreground).child(
                            Label::new(format!(
                                "{} · {}",
                                thread_kind_label(&row.thread),
                                status_summary(row)
                            )),
                        )),
                )
                .child(
                    h_flex()
                        .gap_1()
                        .child(
                            Button::new("support-override-follow")
                                .label(if thread_override == SupportThreadOverride::Follow {
                                    "• Follow"
                                } else {
                                    "Follow"
                                })
                                .on_click(cx.listener({
                                    let thread_id = thread_id.clone();
                                    move |this, _, _, cx| {
                                        this.support_change_thread_override(
                                            &thread_id,
                                            SupportThreadOverride::Follow,
                                            cx,
                                        )
                                    }
                                })),
                        )
                        .child(
                            Button::new("support-override-on")
                                .label(if thread_override == SupportThreadOverride::On {
                                    "• On"
                                } else {
                                    "On"
                                })
                                .on_click(cx.listener({
                                    let thread_id = thread_id.clone();
                                    move |this, _, _, cx| {
                                        this.support_change_thread_override(
                                            &thread_id,
                                            SupportThreadOverride::On,
                                            cx,
                                        )
                                    }
                                })),
                        )
                        .child(
                            Button::new("support-override-off")
                                .label(if thread_override == SupportThreadOverride::Off {
                                    "• Off"
                                } else {
                                    "Off"
                                })
                                .on_click(cx.listener({
                                    let thread_id = thread_id.clone();
                                    move |this, _, _, cx| {
                                        this.support_change_thread_override(
                                            &thread_id,
                                            SupportThreadOverride::Off,
                                            cx,
                                        )
                                    }
                                })),
                        )
                        .when(mode == SupportMode::Human, |this| {
                            this.child(
                                Button::new("support-return-ai")
                                    .label("Return to AI")
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.support_toggle_mode(cx)),
                                    ),
                            )
                        })
                        .when(mode == SupportMode::Ai, |this| {
                            this.child(Button::new("support-takeover").label("Take over").on_click(
                                cx.listener(|this, _, _, cx| this.support_toggle_mode(cx)),
                            ))
                        })
                        .child(Button::new("support-unmark").label("Remove mark").on_click(
                            cx.listener(|this, _, _, _cx| this.support_request_unmark()),
                        )),
                );

        let bubble = self.support.send_bubbles.get(&thread_id).cloned();
        let messages = self.support.chat_messages.clone();
        let loading = self.support.chat_loading;
        let error = self.support.chat_error.clone();
        let status = row.status;
        v_flex()
            .flex_1()
            .min_w(px(0.))
            .min_h(px(0.))
            .child(header)
            .child(
                v_flex()
                    .id("support-chat-body")
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scrollbar()
                    .p_3()
                    .gap_2()
                    .when(loading, |this| this.child(Label::new("Loading messages…")))
                    .when_some(error.clone(), |this, error| {
                        this.child(
                            div()
                                .text_sm()
                                .text_color(rgb(0xdc2626))
                                .child(Label::new(error)),
                        )
                    })
                    .when(
                        !loading && error.is_none() && messages.is_empty() && bubble.is_none(),
                        |this| this.child(Label::new("No messages yet")),
                    )
                    .children(messages.into_iter().map(|message| {
                        let outgoing = message.direction.as_deref() == Some("outgoing");
                        let text = if message.kind == 1 {
                            message.body.clone().unwrap_or_default()
                        } else {
                            message_type_label(message.kind, message.app_message_type).to_owned()
                        };
                        let text = if text.is_empty() {
                            "(Empty message)".to_owned()
                        } else {
                            text
                        };
                        div()
                            .id(SharedString::from(format!("support-msg-{}", message.id)))
                            .flex()
                            .when(outgoing, |this| this.justify_end())
                            .child(
                                div()
                                    .max_w(px(560.))
                                    .p_2()
                                    .rounded_md()
                                    .bg(if outgoing {
                                        colors.accent.opacity(0.16)
                                    } else {
                                        colors.muted
                                    })
                                    .border_1()
                                    .border_color(colors.border)
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .child(Label::new(text))
                                    .child(
                                        div().text_xs().text_color(colors.muted_foreground).child(
                                            Label::new(format_clock(message.created_at.as_deref())),
                                        ),
                                    ),
                            )
                    }))
                    .when_some(bubble, |this, bubble| {
                        let state_label = match bubble.state {
                            "sending" => "Sending… · confirming the result",
                            "accepted" => "Sent · confirmed by server",
                            "needs_review" => "Unconfirmed · check delivery; no resend",
                            "failed" => "Send failed",
                            "cancelled" => "Cancelled",
                            _ => "Sending",
                        };
                        this.child(
                            div().flex().justify_end().child(
                                div()
                                    .max_w(px(560.))
                                    .p_2()
                                    .rounded_md()
                                    .bg(colors.accent.opacity(0.16))
                                    .border_1()
                                    .border_color(colors.border)
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .child(Label::new(if bubble.text.is_empty() {
                                        "(Empty message)".to_owned()
                                    } else {
                                        bubble.text.clone()
                                    }))
                                    .child(
                                        div().text_xs().text_color(colors.muted_foreground).child(
                                            Label::new(
                                                bubble
                                                    .error
                                                    .clone()
                                                    .unwrap_or_else(|| state_label.to_owned()),
                                            ),
                                        ),
                                    ),
                            ),
                        )
                    })
                    .when(status == SupportStatus::Human, |this| this),
            )
            .into_any_element()
    }

    fn render_support_draft(
        &mut self,
        selected: Option<&QueueRow>,
        configured: bool,
        send_denied: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = cx.theme().colors;
        let Some(row) = selected else {
            return v_flex()
                .w(px(360.))
                .border_l_1()
                .border_color(colors.border)
                .p_4()
                .child(Label::new("Select a chat to see the AI draft here."))
                .into_any_element();
        };
        let record = row.record.clone();
        let thread_id = row.thread.id.clone();
        let streaming = self.support.stream_thread.as_deref() == Some(thread_id.as_str());
        let generate_allowed = can_generate(Some(&record), configured);
        let send_allowed = can_send(Some(&record), send_denied) && self.support.send_gate.enabled();
        let has_draft = !record.draft.trim().is_empty();
        let editable = !matches!(
            record.draft_state,
            SupportDraftState::Streaming
                | SupportDraftState::Sending
                | SupportDraftState::NeedsReview
        );
        let status_line = draft_summary(&record);
        let account_prompt = self.support.support.default_prompt.trim().to_owned();
        v_flex()
            .w(px(360.))
            .min_h(px(0.))
            .border_l_1()
            .border_color(colors.border)
            .child(
                h_flex()
                    .p_3()
                    .justify_between()
                    .border_b_1()
                    .border_color(colors.border)
                    .child(div().text_sm().child(Label::new("AI draft")))
                    .child(
                        div()
                            .text_xs()
                            .text_color(colors.muted_foreground)
                            .child(Label::new(draft_state_label(record.draft_state))),
                    ),
            )
            .child(
                v_flex()
                    .id("support-draft-body")
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scrollbar()
                    .p_3()
                    .gap_2()
                    .child(
                        div()
                            .text_xs()
                            .text_color(colors.muted_foreground)
                            .child(Label::new(status_line)),
                    )
                    .when(record.mode == SupportMode::Human && has_draft, |this| {
                        this.child(
                            div()
                                .text_xs()
                                .text_color(colors.muted_foreground)
                                .child(Label::new(
                                    "This draft was generated by AI before the takeover.",
                                )),
                        )
                    })
                    .child(Input::new(&self.support_draft_input))
                    .when(
                        !record.draft_error.is_empty()
                            && record.draft_state != SupportDraftState::NeedsReview
                            && record.draft_state != SupportDraftState::SendFailed,
                        |this| {
                            this.child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(0xdc2626))
                                    .child(Label::new(record.draft_error.clone())),
                            )
                        },
                    )
                    .when(!editable, |this| {
                        this.child(
                            div()
                                .text_xs()
                                .text_color(colors.muted_foreground)
                                .child(Label::new("The draft is locked while the send is in flight.")),
                        )
                    })
                    .child(
                        h_flex()
                            .gap_1()
                            .flex_wrap()
                            .when(
                                record.draft_state != SupportDraftState::NeedsReview,
                                |this| {
                                    if streaming {
                                        this.child(
                                            Button::new("support-stop")
                                                .label("Stop")
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.support_stop_generation(cx)
                                                })),
                                        )
                                    } else {
                                        this.child(
                                            Button::new("support-generate")
                                                .label(if record.draft_state == SupportDraftState::Failed {
                                                    "Retry"
                                                } else if has_draft {
                                                    "Regenerate"
                                                } else {
                                                    "Generate draft"
                                                })
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    if generate_allowed {
                                                        this.support_generate_draft(cx)
                                                    }
                                                })),
                                        )
                                    }
                                },
                            )
                            .when(record.draft_state == SupportDraftState::NeedsReview, |this| {
                                this.child(
                                    Button::new("support-view-chat")
                                        .label("View chat")
                                        .on_click(cx.listener({
                                            let thread_id = thread_id.clone();
                                            move |this, _, _, cx| {
                                                this.support_load_chat(thread_id.clone(), cx)
                                            }
                                        })),
                                )
                            })
                            .when(record.draft_state != SupportDraftState::NeedsReview, |this| {
                                this.child(
                                    Button::new("support-send")
                                        .label(if record.draft_state == SupportDraftState::Sending {
                                            "Sending…"
                                        } else {
                                            "Send"
                                        })
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if send_allowed {
                                                this.support_send_draft(cx)
                                            }
                                        })),
                                )
                            }),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(colors.muted_foreground)
                            .child(Label::new(
                                "A 20 s first-token or 120 s overall timeout counts as a failure; nothing retries automatically.",
                            )),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(colors.muted_foreground)
                            .child(Label::new("Prompt · account default + chat override")),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(colors.muted_foreground)
                            .child(Label::new(if account_prompt.is_empty() {
                                DEFAULT_SUPPORT_PROMPT
                            } else {
                                account_prompt.as_str()
                            })),
                    )
                    .child(Input::new(&self.support_prompt_override_input)),
            )
            .into_any_element()
    }
}

fn target_label(filter: SupportFilter) -> &'static str {
    match filter {
        SupportFilter::All => "all",
        SupportFilter::Pending => "pending",
        SupportFilter::Human => "human",
    }
}

// ---- overlays: config, rules, records, confirms, group picker -------------

impl ChatView {
    fn support_overlay(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.support.rules_open {
            return Some(self.render_support_rules(cx));
        }
        if self.support.records_open {
            return Some(self.render_support_records(cx));
        }
        if self.support.config_open {
            return Some(self.render_support_config(cx));
        }
        if self.support.ai_help_open {
            return Some(self.render_support_ai_help(cx));
        }
        if let Some(dialog) = self.support.dialog {
            return Some(self.render_support_dialog(dialog, cx));
        }
        if let Some(ask) = self.support.rules_confirm.clone() {
            return Some(self.render_support_ask(ask, cx));
        }
        if let Some(group_ids) = self.support.pending_remove_groups.clone() {
            return Some(self.render_support_remove_groups(group_ids, cx));
        }
        None
    }

    fn overlay_frame(
        &self,
        title: impl Into<SharedString>,
        width: f32,
        body: AnyElement,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = cx.theme().colors;
        let title: SharedString = title.into();
        div()
            .absolute()
            .size_full()
            .bg(gpui::hsla(0., 0., 0., 0.25))
            .flex()
            .justify_center()
            .items_center()
            .child(
                v_flex()
                    .id("support-overlay-panel")
                    .w(px(width))
                    .max_h(px(760.))
                    .min_h(px(0.))
                    .bg(colors.background)
                    .border_1()
                    .border_color(colors.border)
                    .rounded_lg()
                    .shadow_lg()
                    .child(
                        h_flex()
                            .justify_between()
                            .p_3()
                            .border_b_1()
                            .border_color(colors.border)
                            .child(div().text_lg().child(Label::new(title)))
                            .child(
                                Button::new("support-overlay-close")
                                    .label("Close")
                                    .on_click(
                                        cx.listener(|this, _, _, cx| {
                                            this.support_close_overlay(cx)
                                        }),
                                    ),
                            ),
                    )
                    .child(
                        v_flex()
                            .id("support-overlay-body")
                            .flex_1()
                            .min_h(px(0.))
                            .overflow_y_scrollbar()
                            .p_3()
                            .gap_2()
                            .child(body),
                    ),
            )
            .into_any_element()
    }

    fn support_close_overlay(&mut self, cx: &mut Context<Self>) {
        if self.support.rules_open {
            self.support_close_rules(cx);
        } else if self.support.records_open {
            self.support.records_open = false;
            cx.notify();
        } else if self.support.config_open {
            self.support_close_config();
            cx.notify();
        } else if self.support.ai_help_open {
            self.support_close_ai_help();
            cx.notify();
        } else if self.support.dialog.is_some() {
            self.support_cancel_dialog();
            cx.notify();
        } else if self.support.rules_confirm.is_some() {
            self.support_cancel_ask(cx);
        } else if self.support.pending_remove_groups.is_some() {
            self.support.pending_remove_groups = None;
            cx.notify();
        }
    }

    fn render_support_config(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let notice = div()
            .text_xs()
            .text_color(cx.theme().colors.muted_foreground)
            .child(Label::new("Prompts are stored on this device only."));
        let body = v_flex()
            .gap_2()
            .child(Label::new("Account default prompt"))
            .child(Input::new(&self.support_default_prompt_input))
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().colors.muted_foreground)
                    .child(Label::new(
                        "Shared by all support chats; each chat can override it in the draft panel.",
                    )),
            )
            .child(
                Button::new("support-config-ai")
                    .label("Open AI settings")
                    .on_click(cx.listener(|this, _, _, cx| this.support_open_ai_settings(cx))),
            )
            .child(notice)
            .into_any_element();
        self.overlay_frame("Support prompt", 540., body, cx)
    }

    fn render_support_ai_help(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let body = v_flex()
            .gap_2()
            .child(Label::new("Unified AI settings"))
            .child(
                div().text_sm().child(Label::new(
                    "The model service URL, API key, model list, current model and reasoning effort are all managed in Settings → AI settings.",
                )),
            )
            .child(
                div().text_sm().child(Label::new(
                    "Automatic replies, group replies and lead analysis share this account's single AI configuration; the automatic rules need no extra fields.",
                )),
            )
            .child(
                Button::new("support-ai-help-open")
                    .label("Open AI settings")
                    .on_click(cx.listener(|this, _, _, cx| this.support_open_ai_settings(cx))),
            )
            .into_any_element();
        self.overlay_frame("Unified AI settings", 480., body, cx)
    }

    fn render_support_dialog(
        &mut self,
        dialog: SupportConfirm,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (title, description, confirm_label, _danger) = match dialog {
            SupportConfirm::Unmark => (
                "Remove the support mark?",
                "This chat leaves the AI support workbench. Its mode, draft and prompt override are cleared. The chat history is unchanged.",
                "Remove mark",
                true,
            ),
            SupportConfirm::ResetRules => (
                "Restore default rules?",
                "The account's automatic rules return to safe defaults: the master switch and every auto-send switch are off, quiet hours stay on. Automatic records are not deleted and this cannot be undone.",
                "Restore defaults",
                true,
            ),
            SupportConfirm::DiscardRules => (
                "Discard unsaved changes?",
                "The rules changes in the drawer are not saved yet. Discarding loses them; saved rules are untouched.",
                "Discard changes",
                false,
            ),
            SupportConfirm::ClearRecords => (
                "Clear automatic records?",
                "Every automatic-action record for this account is removed. This cannot be undone.",
                "Clear records",
                true,
            ),
        };
        let body = v_flex()
            .gap_2()
            .child(div().text_sm().child(Label::new(description)))
            .child(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(
                        Button::new("support-dialog-cancel")
                            .label("Cancel")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.support_cancel_dialog();
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("support-dialog-confirm")
                            .label(confirm_label)
                            .on_click(cx.listener(move |this, _, _, cx| match dialog {
                                SupportConfirm::Unmark => {
                                    this.support_confirm_unmark();
                                    cx.notify();
                                }
                                SupportConfirm::ResetRules => this.support_confirm_reset_rules(cx),
                                SupportConfirm::DiscardRules => {
                                    this.support_confirm_discard_rules(cx)
                                }
                                SupportConfirm::ClearRecords => {
                                    this.support_confirm_clear_records(cx)
                                }
                            })),
                    ),
            )
            .into_any_element();
        self.overlay_frame(title, 460., body, cx)
    }

    fn render_support_ask(&mut self, ask: PendingAsk, cx: &mut Context<Self>) -> AnyElement {
        let body = v_flex()
            .gap_2()
            .child(div().text_sm().child(Label::new(ask.kind.body())))
            .child(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(
                        Button::new("support-ask-cancel")
                            .label("Cancel")
                            .on_click(cx.listener(|this, _, _, cx| this.support_cancel_ask(cx))),
                    )
                    .child(
                        Button::new("support-ask-accept")
                            .label("I understand, enable")
                            .on_click(
                                cx.listener(|this, _, _, cx| this.support_accept_ask(false, cx)),
                            ),
                    ),
            )
            .into_any_element();
        self.overlay_frame(ask.kind.title(), 460., body, cx)
    }

    fn render_support_remove_groups(
        &mut self,
        group_ids: Vec<String>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let names: Vec<String> = group_ids.clone();
        let body = v_flex()
            .gap_2()
            .child(
                div().text_sm().child(Label::new(format!(
                    "Remove {} group(s) from the support list?",
                    names.len()
                ))),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().colors.muted_foreground)
                    .child(Label::new(
                        "Prompt overrides and @everyone acknowledgements for these groups are cleared.",
                    )),
            )
            .child(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(
                        Button::new("support-remove-groups-cancel")
                            .label("Cancel")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.support.pending_remove_groups = None;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("support-remove-groups-confirm")
                            .label("Remove")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                for id in &group_ids {
                                    this.support_remove_group(id);
                                }
                                this.support.pending_remove_groups = None;
                                cx.notify();
                            })),
                    ),
            )
            .into_any_element();
        self.overlay_frame("Remove support groups", 440., body, cx)
    }

    fn render_support_records(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.theme().colors;
        let records = self.support.records.clone();
        let body =
            v_flex()
                .gap_2()
                .child(
                    h_flex()
                        .justify_between()
                        .child(div().text_xs().text_color(colors.muted_foreground).child(
                            Label::new(format!(
                                "Latest {} records · time, type, object, action, result and reason",
                                AUTO_RECORD_LIMIT
                            )),
                        ))
                        .child(
                            Button::new("support-records-clear")
                                .label("Clear records")
                                .on_click(cx.listener(|this, _, _, _| {
                                    this.support_request_clear_records()
                                })),
                        ),
                )
                .when(records.is_empty(), |this| {
                    this.child(
                        div()
                            .text_sm()
                            .text_color(colors.muted_foreground)
                            .child(Label::new("No automatic records yet.")),
                    )
                })
                .children(records.into_iter().map(|record| {
                    let object = if record.object_name.trim().is_empty() {
                        record.object_id.clone().unwrap_or_else(|| "—".into())
                    } else {
                        record.object_name.clone()
                    };
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .p_2()
                        .rounded_md()
                        .border_1()
                        .border_color(colors.border)
                        .child(
                            h_flex()
                                .justify_between()
                                .gap_2()
                                .child(Label::new(format!(
                                    "{} · {}",
                                    format_record_time(record.at),
                                    record_type_label(&record.kind)
                                )))
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(colors.muted_foreground)
                                        .child(Label::new(record_result_label(&record.result))),
                                ),
                        )
                        .child(div().text_xs().text_color(colors.muted_foreground).child(
                            Label::new(format!(
                                "{} · {} · {} · {}",
                                object,
                                record_action_label(&record.action),
                                record_reason_label(&record.reason),
                                record.dedupe_key.as_deref().unwrap_or("—"),
                            )),
                        ))
                }))
                .into_any_element();
        self.overlay_frame("Automatic records", 720., body, cx)
    }

    fn render_support_rules(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.theme().colors;
        let Some(draft) = self.support.draft_rules.clone() else {
            let body = v_flex()
                .gap_2()
                .child(Label::new("Could not read the local automatic rules."))
                .into_any_element();
            return self.overlay_frame("Automatic rules", 820., body, cx);
        };
        let configured = self.support_configured();
        let master_on = self.support.rules.master_enabled;

        let mut body = v_flex().gap_3();

        // Header: master switch + notices.
        body = body
            .child(
                h_flex()
                    .justify_between()
                    .gap_2()
                    .child(
                        v_flex()
                            .gap_1()
                            .child(div().text_sm().child(Label::new("Automatic takeover")))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(colors.muted_foreground)
                                    .child(Label::new(if master_on {
                                        "Automatic takeover is on; only messages that arrive after it are handled."
                                    } else {
                                        "Automatic takeover is paused; rules are saved but inactive."
                                    })),
                            ),
                    )
                    .child(
                        Button::new("support-master-toggle")
                            .label(if master_on { "Pause takeover" } else { "Enable takeover" })
                            .on_click(cx.listener(|this, _, _, cx| {
                                let next = !this.support.rules.master_enabled;
                                this.support_ask_master(next, cx);
                            })),
                    ),
            )
            .when_some(self.support.rules_notice.clone(), |this, notice| {
                this.child(
                    div()
                        .text_xs()
                        .text_color(rgb(0x15803d))
                        .child(Label::new(notice)),
                )
            })
            .when_some(self.support.rules_friend_guard.clone(), |this, guard| {
                this.child(
                    div()
                        .text_xs()
                        .text_color(rgb(0xb45309))
                        .child(Label::new(guard)),
                )
            })
            .when_some(self.support.rules_category_guard.clone(), |this, guard| {
                this.child(
                    div()
                        .text_xs()
                        .text_color(rgb(0xb45309))
                        .child(Label::new(guard)),
                )
            });

        // Section A: direct-chat automatic replies.
        let section = |title: &'static str, intro: &'static str| {
            v_flex()
                .gap_2()
                .p_2()
                .rounded_md()
                .border_1()
                .border_color(colors.border)
                .child(div().text_sm().child(Label::new(title)))
                .child(
                    div()
                        .text_xs()
                        .text_color(colors.muted_foreground)
                        .child(Label::new(intro)),
                )
        };

        let a_section = section(
            "Automatic replies · Direct chats",
            "Handles only new text messages that arrive after it was turned on, in support-marked AI-mode direct chats; images and voice stay with a human.",
        )
        .child(
            h_flex()
                .gap_2()
                .child(
                    Button::new("support-a1-toggle")
                        .label(if draft.a1 {
                            "• Automatic reply on"
                        } else {
                            "Automatic reply off"
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if !configured {
                                return;
                            }
                            let next = !this
                                .support
                                .draft_rules
                                .as_ref()
                                .map(|rules| rules.a1)
                                .unwrap_or(false);
                            this.support_gate_switch(
                                SupportConfirmKind::Reply,
                                PendingApply::AutoReply(next),
                                next,
                                cx,
                            );
                        })),
                )
                .when(!configured, |this| {
                    this.child(
                        div()
                            .text_xs()
                            .text_color(rgb(0xb45309))
                            .child(Label::new("The AI service is not configured, so this automatic send cannot be enabled.")),
                    )
                }),
        )
        .child(
            h_flex()
                .gap_1()
                .flex_wrap()
                .children(
                    [
                        (SupportReplyTiming::Immediate, "Immediately"),
                        (SupportReplyTiming::Silent8, "8 s of silence"),
                        (SupportReplyTiming::Silent20, "20 s of silence"),
                        (SupportReplyTiming::Fixed30, "Fixed 30 s delay"),
                    ]
                    .into_iter()
                    .map(|(timing, label)| {
                        let active = draft.a2 == timing;
                        Button::new(SharedString::from(format!(
                            "support-a2-{}",
                            timing_label(timing)
                        )))
                        .label(if active {
                            format!("• {label}")
                        } else {
                            label.to_owned()
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.support_patch_rules(|rules| rules.a2 = timing);
                            cx.notify();
                        }))
                    }),
                ),
        )
        .child(
            h_flex()
                .gap_2()
                .flex_wrap()
                .child(
                    Button::new("support-a3-toggle")
                        .label(if draft.a3.enabled {
                            "• First-contact welcome on"
                        } else {
                            "First-contact welcome off"
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let next = !this
                                .support
                                .draft_rules
                                .as_ref()
                                .map(|rules| rules.a3.enabled)
                                .unwrap_or(false);
                            this.support_gate_switch(
                                SupportConfirmKind::WelcomeReply,
                                PendingApply::WelcomeReply(next),
                                next,
                                cx,
                            );
                        })),
                )
                .child(
                    div().text_xs().child(Label::new(if draft.a3.text.trim().is_empty() {
                        "The message is empty; type one or pick a preset."
                    } else {
                        "The exact sentence below is sent automatically on first contact."
                    })),
                )
                .children(
                    SUPPORT_A3_TEMPLATES
                        .iter()
                        .enumerate()
                        .map(|(index, preset)| {
                            Button::new(SharedString::from(format!("support-a3-preset-{index}")))
                                .label(format!("Preset {}", index + 1))
                                .on_click(cx.listener({
                                    let preset = (*preset).to_owned();
                                    move |this, _, _, cx| {
                                        this.support_change_rule_template(
                                            RulesTextTarget::A3,
                                            None,
                                            Some(preset.clone()),
                                            cx,
                                        );
                                        this.support_focus_rules_text(RulesTextTarget::A3, cx);
                                    }
                                }))
                        }),
                )
                .child(
                    Button::new("support-a3-custom")
                        .label("Custom message")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.support_change_rule_template(
                                RulesTextTarget::A3,
                                None,
                                Some(CUSTOM_TEXT.to_owned()),
                                cx,
                            );
                            this.support_focus_rules_text(RulesTextTarget::A3, cx);
                        })),
                )
                .when(
                    self.support.rules_draft_target == Some(RulesTextTarget::A3),
                    |this| this.child(Input::new(&self.support_rules_text_input)),
                ),
        )
        .child(
            h_flex()
                .gap_2()
                .flex_wrap()
                .child(
                    div()
                        .text_xs()
                        .text_color(colors.muted_foreground)
                        .child(Label::new("Hand-to-agent keywords")),
                )
                .children(draft.a4.iter().map(|word| {
                    let word_for_click = word.clone();
                    Button::new(SharedString::from(format!("support-a4-{word}")))
                        .label(format!("{word} ×"))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let target = word_for_click.clone();
                            this.support_patch_rules(|rules| {
                                rules.a4.retain(|item| item != &target)
                            });
                            cx.notify();
                        }))
                }))
                .child(
                    div()
                        .text_xs()
                        .text_color(if draft.a4.is_empty() {
                            gpui::rgb(0xb45309).into()
                        } else {
                            colors.muted_foreground
                        })
                        .child(Label::new(if draft.a4.is_empty() {
                            "All keywords were deleted; no message is handed over by keyword."
                        } else {
                            "A hit stops the automatic reply and hands the chat to an agent."
                        })),
                )
                .when(draft.a4.is_empty(), |this| {
                    this.child(
                        Button::new("support-a4-restore")
                            .label("Restore built-in keywords")
                            .on_click(cx.listener(|this, _, _, cx| {
                                let builtins: Vec<String> =
                                    SUPPORT_TRANSFER_KEYWORDS
                                        .iter()
                                        .map(|word| (*word).to_owned())
                                        .collect();
                                this.support_patch_rules(|rules| rules.a4 = builtins.clone());
                                cx.notify();
                            })),
                    )
                }),
        )
        .child(
            h_flex()
                .gap_1()
                .flex_wrap()
                .children(
                    [
                        (
                            SupportFailoverAction::RetryThenHuman,
                            "Retry once, then an agent",
                        ),
                        (SupportFailoverAction::Human, "Go straight to an agent"),
                        (SupportFailoverAction::Fallback, "Send the fallback message"),
                    ]
                    .into_iter()
                    .map(|(action, label)| {
                        let active = draft.a5 == action;
                        Button::new(SharedString::from(format!(
                            "support-a5-{}",
                            failover_label(action)
                        )))
                        .label(if active {
                            format!("• {label}")
                        } else {
                            label.to_owned()
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.support_patch_rules(|rules| rules.a5 = action);
                            cx.notify();
                        }))
                    }),
                ),
        )
        .child(
            h_flex()
                .gap_2()
                .flex_wrap()
                .child(
                    div()
                        .text_xs()
                        .text_color(colors.muted_foreground)
                        .child(Label::new("Fallback message")),
                )
                .child(
                    Button::new("support-a6-custom")
                        .label("Custom fallback")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.support_focus_rules_text(RulesTextTarget::A6, cx);
                        })),
                )
                .when(
                    self.support.rules_draft_target == Some(RulesTextTarget::A6),
                    |this| this.child(Input::new(&self.support_rules_text_input)),
                )
                .children(
                    SUPPORT_A6_TEMPLATES
                        .iter()
                        .enumerate()
                        .map(|(index, preset)| {
                            Button::new(SharedString::from(format!("support-a6-preset-{index}")))
                                .label(format!("Preset {}", index + 1))
                                .on_click(cx.listener({
                                    let preset = (*preset).to_owned();
                                    move |this, _, _, cx| {
                                        this.support_patch_rules(|rules| {
                                            rules.a6 = preset.clone()
                                        });
                                        this.support_focus_rules_text(RulesTextTarget::A6, cx);
                                    }
                                }))
                        }),
                ),
        )
        .child(
            h_flex()
                .gap_2()
                .flex_wrap()
                .children(
                    [(200u32, "200"), (500, "500"), (1000, "1000")]
                        .into_iter()
                        .map(|(limit, label)| {
                            Button::new(SharedString::from(format!("support-a7-{limit}")))
                                .label(if draft.a7 == Some(limit) {
                                    format!("• {label}")
                                } else {
                                    label.to_owned()
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.support_patch_rules(|rules| rules.a7 = Some(limit));
                                    cx.notify();
                                }))
                        }),
                )
                .child(
                    Button::new("support-a7-unlimited")
                        .label(if draft.a7.is_none() {
                            "• Unlimited"
                        } else {
                            "Unlimited"
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.support_patch_rules(|rules| rules.a7 = None);
                            cx.notify();
                        })),
                ),
        )
        .child(
            h_flex()
                .gap_2()
                .flex_wrap()
                .child(
                    Button::new("support-a8-toggle")
                        .label(if draft.a8.enabled {
                            "• Reply only during work hours"
                        } else {
                            "Reply only during work hours"
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            let next = !this
                                .support
                                .draft_rules
                                .as_ref()
                                .map(|rules| rules.a8.enabled)
                                .unwrap_or(false);
                            this.support_patch_rules(|rules| rules.a8.enabled = next);
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("support-a9-toggle")
                        .label(if draft.a9.enabled {
                            "• Quiet hours on"
                        } else {
                            "Quiet hours off"
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            let next = !this
                                .support
                                .draft_rules
                                .as_ref()
                                .map(|rules| rules.a9.enabled)
                                .unwrap_or(false);
                            this.support_patch_rules(|rules| rules.a9.enabled = next);
                            cx.notify();
                        })),
                ),
        )
        .child(
            h_flex()
                .gap_2()
                .flex_wrap()
                .child(
                    div()
                        .text_xs()
                        .text_color(colors.muted_foreground)
                        .child(Label::new("Per-chat limit (last 60 min)")),
                )
                .children([5u32, 10, 20].into_iter().map(|limit| {
                    Button::new(SharedString::from(format!("support-a10-{limit}")))
                        .label(if draft.a10 == Some(limit) {
                            format!("• {limit}")
                        } else {
                            limit.to_string()
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.support_patch_rules(|rules| rules.a10 = Some(limit));
                            cx.notify();
                        }))
                }))
                .child(
                    Button::new("support-a10-unlimited")
                        .label(if draft.a10.is_none() {
                            "• Unlimited"
                        } else {
                            "Unlimited"
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.support_patch_rules(|rules| rules.a10 = None);
                            cx.notify();
                        })),
                ),
        )
        .child(
            h_flex()
                .gap_2()
                .flex_wrap()
                .child(
                    div()
                        .text_xs()
                        .text_color(colors.muted_foreground)
                        .child(Label::new("Per-customer limit (last 24 h)")),
                )
                .children([10u32, 30, 50].into_iter().map(|limit| {
                    Button::new(SharedString::from(format!("support-a11-{limit}")))
                        .label(if draft.a11 == Some(limit) {
                            format!("• {limit}")
                        } else {
                            limit.to_string()
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.support_patch_rules(|rules| rules.a11 = Some(limit));
                            cx.notify();
                        }))
                }))
                .child(
                    Button::new("support-a11-unlimited")
                        .label(if draft.a11.is_none() {
                            "• Unlimited"
                        } else {
                            "Unlimited"
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.support_patch_rules(|rules| rules.a11 = None);
                            cx.notify();
                        })),
                ),
        )
        .child(
            h_flex()
                .gap_2()
                .flex_wrap()
                .child(
                    Button::new("support-a12-toggle")
                        .label(if draft.a12.enabled {
                            "• Pause after a human speaks"
                        } else {
                            "Pause after a human speaks"
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            let next = !this
                                .support
                                .draft_rules
                                .as_ref()
                                .map(|rules| rules.a12.enabled)
                                .unwrap_or(false);
                            this.support_patch_rules(|rules| rules.a12.enabled = next);
                            cx.notify();
                        })),
                )
                .children(
                    [
                        (SupportPause::Minutes(5), "5 minutes"),
                        (SupportPause::Minutes(15), "15 minutes"),
                        (SupportPause::Minutes(30), "30 minutes"),
                        (SupportPause::Manual, "Until manually resumed"),
                    ]
                    .into_iter()
                    .map(|(pause, label)| {
                        let active = draft.a12.pause == pause;
                        Button::new(SharedString::from(format!(
                            "support-a12-{}",
                            pause_label(&pause)
                        )))
                        .label(if active {
                            format!("• {label}")
                        } else {
                            label.to_owned()
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.support_patch_rules(|rules| rules.a12.pause = pause.clone());
                            cx.notify();
                        }))
                    }),
                ),
        );

        body = body.child(a_section);

        // Section B: friend requests.
        let b_section = section(
            "Friend requests · Auto-accept",
            "Only requests that arrive after it is on are handled; the rest stay on the request page for a human, never auto-declined or deleted.",
        )
        .child(
            div()
                .text_xs()
                .text_color(colors.muted_foreground)
                .child(Label::new(
                    "Off by default; enabling it first requires confirming the risk and accepting the current source scope.",
                )),
        )
        .child(
            h_flex()
                .gap_2()
                .flex_wrap()
                .child(
                    Button::new("support-b1-toggle")
                        .label(if draft.b1 {
                            "• Auto-accept friend requests on"
                        } else {
                            "Auto-accept friend requests off"
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            if this
                                .support
                                .draft_rules
                                .as_ref()
                                .is_some_and(|rules| rules.b1)
                            {
                                this.support_patch_rules(|rules| rules.b1 = false);
                                cx.notify();
                            } else if this.support_acknowledged(SupportConfirmKind::Friend.ack_key())
                                && !this
                                    .support
                                    .draft_rules
                                    .as_ref()
                                    .is_some_and(|rules| rules.b2)
                            {
                                this.support.rules_friend_guard = Some(
                                    "First confirm and tick “All sources (source detection pending)”."
                                        .into(),
                                );
                                cx.notify();
                            } else {
                                this.support_gate_switch(
                                    SupportConfirmKind::Friend,
                                    PendingApply::FriendAuto,
                                    true,
                                    cx,
                                );
                            }
                        })),
                )
                .child(
                    Button::new("support-b2-toggle")
                        .label(if draft.b2 {
                            "• All sources (source detection pending)"
                        } else {
                            "All sources (source detection pending)"
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            let next = !this
                                .support
                                .draft_rules
                                .as_ref()
                                .map(|rules| rules.b2)
                                .unwrap_or(false);
                            if !next {
                                this.support_patch_rules(|rules| rules.b2 = false);
                                cx.notify();
                                return;
                            }
                            if this.support_acknowledged(SupportConfirmKind::SourceScope.ack_key())
                            {
                                this.support_patch_rules(|rules| rules.b2 = true);
                                cx.notify();
                            } else {
                                this.support_gate_switch(
                                    SupportConfirmKind::SourceScope,
                                    PendingApply::SourceScope(true),
                                    true,
                                    cx,
                                );
                            }
                        })),
                ),
        )
        .child(
            div()
                .text_xs()
                .text_color(colors.muted_foreground)
                .child(Label::new(
                    "This version cannot read a request's source, so it cannot filter by WeChat ID, phone number, group, card or QR code; either accept all sources or leave auto-accept off.",
                )),
        )
        .child(
            h_flex()
                .gap_2()
                .flex_wrap()
                .child(
                    div()
                        .text_xs()
                        .text_color(colors.muted_foreground)
                        .child(Label::new("Accept keywords (comma separated, empty = all)")),
                )
                .child(Input::new(&self.support_b3_input)),
        )
        .child(
            h_flex()
                .gap_2()
                .flex_wrap()
                .child(
                    div()
                        .text_xs()
                        .text_color(colors.muted_foreground)
                        .child(Label::new("Blocklist keywords (comma separated)")),
                )
                .child(Input::new(&self.support_b4_input)),
        )
        .child(
            h_flex()
                .gap_1()
                .flex_wrap()
                .children(
                    ["推广", "贷款", "兼职", "刷单", "博彩"]
                        .into_iter()
                        .map(|word| {
                            Button::new(SharedString::from(format!("support-b4-{word}")))
                                .label(format!("+ {word}"))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let word = word.to_owned();
                                    this.support_patch_rules(|rules| {
                                        let mut words: Vec<String> = rules
                                            .b4
                                            .split([',', '，'])
                                            .map(|part| part.trim().to_owned())
                                            .filter(|part| !part.is_empty())
                                            .collect();
                                        if !words.iter().any(|item| item == &word) {
                                            words.push(word);
                                        }
                                        rules.b4 = words.join(",");
                                    });
                                    this.support.rules_text_sync_pending = true;
                                    cx.notify();
                                }))
                        }),
                ),
        )
        .child(
            h_flex()
                .gap_2()
                .flex_wrap()
                .child(
                    Button::new("support-b5-toggle")
                        .label(if draft.b5.enabled {
                            "• Welcome after accepting on"
                        } else {
                            "Welcome after accepting off"
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            let next = !this
                                .support
                                .draft_rules
                                .as_ref()
                                .map(|rules| rules.b5.enabled)
                                .unwrap_or(false);
                            this.support_gate_switch(
                                SupportConfirmKind::WelcomeFriend,
                                PendingApply::WelcomeFriend(next),
                                next,
                                cx,
                            );
                        })),
                )
                .children(
                    SUPPORT_B5_TEMPLATES
                        .iter()
                        .enumerate()
                        .map(|(index, preset)| {
                            Button::new(SharedString::from(format!("support-b5-preset-{index}")))
                                .label(format!("Preset {}", index + 1))
                                .on_click(cx.listener({
                                    let preset = (*preset).to_owned();
                                    move |this, _, _, cx| {
                                        this.support_change_rule_template(
                                            RulesTextTarget::B5,
                                            None,
                                            Some(preset.clone()),
                                            cx,
                                        );
                                        this.support_focus_rules_text(RulesTextTarget::B5, cx);
                                    }
                                }))
                        }),
                )
                .child(
                    Button::new("support-b5-custom")
                        .label("Custom message")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.support_change_rule_template(
                                RulesTextTarget::B5,
                                None,
                                Some(CUSTOM_TEXT.to_owned()),
                                cx,
                            );
                            this.support_focus_rules_text(RulesTextTarget::B5, cx);
                        })),
                )
                .when(
                    self.support.rules_draft_target == Some(RulesTextTarget::B5),
                    |this| this.child(Input::new(&self.support_rules_text_input)),
                ),
        )
        .child(
            h_flex()
                .gap_1()
                .flex_wrap()
                .children([3u32, 5, 10, 20].into_iter().map(|limit| {
                    Button::new(SharedString::from(format!("support-b6-{limit}")))
                        .label(if draft.b6 == limit {
                            format!("• B6 {limit}/h")
                        } else {
                            format!("B6 {limit}/h")
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.support_patch_rules(|rules| rules.b6 = limit);
                            cx.notify();
                        }))
                }))
                .children([10u32, 20].into_iter().map(|limit| {
                    Button::new(SharedString::from(format!("support-b7-{limit}")))
                        .label(if draft.b7 == limit {
                            format!("• B7 {limit}/day")
                        } else {
                            format!("B7 {limit}/day")
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.support_patch_rules(|rules| rules.b7 = limit);
                            cx.notify();
                        }))
                }))
                .children(
                    [
                        (SupportFriendLimitAction::Stop, "Stop and warn"),
                        (SupportFriendLimitAction::RecordOnly, "Record only, no action"),
                    ]
                    .into_iter()
                    .map(|(action, label)| {
                        let active = draft.b8 == action;
                        Button::new(SharedString::from(format!(
                            "support-b8-{}",
                            friend_limit_label(action)
                        )))
                        .label(if active {
                            format!("• {label}")
                        } else {
                            label.to_owned()
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.support_patch_rules(|rules| rules.b8 = action);
                            cx.notify();
                        }))
                    }),
                ),
        );

        body = body.child(b_section);

        // Section C: group replies.
        let c_section = section(
            "Groups · @ automatic replies",
            "Replies only to @-mentioned text messages in support groups; group prompts reuse the support prompt's conversation override, adding no third tier.",
        )
        .child(
            h_flex()
                .gap_2()
                .flex_wrap()
                .child(
                    Button::new("support-c1-toggle")
                        .label(if draft.c1 {
                            "• Group @ replies on"
                        } else {
                            "Group @ replies off"
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if !configured {
                                return;
                            }
                            let next = !this
                                .support
                                .draft_rules
                                .as_ref()
                                .map(|rules| rules.c1)
                                .unwrap_or(false);
                            this.support_gate_switch(
                                SupportConfirmKind::GroupReply,
                                PendingApply::GroupReply(next),
                                next,
                                cx,
                            );
                        })),
                )
                .child(
                    Button::new("support-c3-self")
                        .label(if draft.c3 == SupportGroupScope::MentionsSelf {
                            "• @ me only"
                        } else {
                            "@ me only"
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.support_patch_rules(|rules| {
                                rules.c3 = SupportGroupScope::MentionsSelf
                            });
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("support-c3-all")
                        .label(if draft.c3 == SupportGroupScope::MentionsSelfOrAll {
                            "• @ me or @ everyone"
                        } else {
                            "@ me or @ everyone"
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.support_patch_rules(|rules| {
                                rules.c3 = SupportGroupScope::MentionsSelfOrAll
                            });
                            if this.support_acknowledged(SupportConfirmKind::MentionAll.ack_key()) {
                                cx.notify();
                            } else {
                                this.support.rules_confirm = Some(PendingAsk {
                                    kind: SupportConfirmKind::MentionAll,
                                    ack_key: SupportConfirmKind::MentionAll.ack_key().to_owned(),
                                    apply: PendingApply::GroupScope(
                                        SupportGroupScope::MentionsSelfOrAll,
                                    ),
                                    revert: Some(PendingApply::GroupScope(
                                        SupportGroupScope::MentionsSelf,
                                    )),
                                });
                                cx.notify();
                            }
                        })),
                ),
        )
        .child(
            h_flex()
                .gap_2()
                .flex_wrap()
                .child(
                    Button::new("support-c4-toggle")
                        .label(if draft.c4 {
                            "• @ the asker when replying"
                        } else {
                            "@ the asker when replying"
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            let next = !this
                                .support
                                .draft_rules
                                .as_ref()
                                .map(|rules| rules.c4)
                                .unwrap_or(false);
                            this.support_patch_rules(|rules| rules.c4 = next);
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("support-c6-toggle")
                        .label(if draft.c6.enabled {
                            "• Same-asker dedup on"
                        } else {
                            "Same-asker dedup off"
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            let next = !this
                                .support
                                .draft_rules
                                .as_ref()
                                .map(|rules| rules.c6.enabled)
                                .unwrap_or(false);
                            this.support_patch_rules(|rules| rules.c6.enabled = next);
                            cx.notify();
                        })),
                )
                .children([10u32, 30].into_iter().map(|window| {
                    Button::new(SharedString::from(format!("support-c6-{window}")))
                        .label(if draft.c6.window == window {
                            format!("• {window} min")
                        } else {
                            format!("{window} min")
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.support_patch_rules(|rules| rules.c6.window = window);
                            cx.notify();
                        }))
                })),
        )
        .child(
            h_flex()
                .gap_2()
                .flex_wrap()
                .child(
                    Button::new("support-c7-toggle")
                        .label(if draft.c7.enabled {
                            "• Pause after a human speaks in a group"
                        } else {
                            "Pause after a human speaks in a group"
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            let next = !this
                                .support
                                .draft_rules
                                .as_ref()
                                .map(|rules| rules.c7.enabled)
                                .unwrap_or(false);
                            this.support_patch_rules(|rules| rules.c7.enabled = next);
                            cx.notify();
                        })),
                )
                .children(
                    [
                        (SupportPause::Minutes(5), "5 minutes"),
                        (SupportPause::Minutes(15), "15 minutes"),
                        (SupportPause::Minutes(30), "30 minutes"),
                        (SupportPause::Manual, "Until manually resumed"),
                    ]
                    .into_iter()
                    .map(|(pause, label)| {
                        let active = draft.c7.pause == pause;
                        Button::new(SharedString::from(format!(
                            "support-c7-{}",
                            pause_label(&pause)
                        )))
                        .label(if active {
                            format!("• {label}")
                        } else {
                            label.to_owned()
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.support_patch_rules(|rules| rules.c7.pause = pause.clone());
                            cx.notify();
                        }))
                    }),
                ),
        )
        .child(
            h_flex()
                .gap_1()
                .flex_wrap()
                .children([3u32, 6, 10, 20].into_iter().map(|limit| {
                    Button::new(SharedString::from(format!("support-c8-{limit}")))
                        .label(if draft.c8 == limit {
                            format!("• C8 {limit}/h")
                        } else {
                            format!("C8 {limit}/h")
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.support_patch_rules(|rules| rules.c8 = limit);
                            cx.notify();
                        }))
                }))
                .children([10u32, 20, 50].into_iter().map(|limit| {
                    Button::new(SharedString::from(format!("support-c9-{limit}")))
                        .label(if draft.c9 == limit {
                            format!("• C9 {limit}/h")
                        } else {
                            format!("C9 {limit}/h")
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.support_patch_rules(|rules| rules.c9 = limit);
                            cx.notify();
                        }))
                })),
        )
        .child(
            h_flex()
                .gap_2()
                .flex_wrap()
                .child(
                    Button::new("support-groups-toggle")
                        .label(if self.support.group_list_open {
                            "Hide group list"
                        } else {
                            "Add support groups"
                        })
                        .on_click(cx.listener(|this, _, _, cx| this.support_toggle_group_list(cx))),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(colors.muted_foreground)
                        .child(Label::new("The support list only stores groups already recorded; the rules never read or rewrite your group list.")),
                ),
        )
        .when(self.support.group_list_open, |this| {
            this.child(self.render_support_group_list(cx))
        })
        .when(!draft.c2.is_empty(), |this| {
            this.child(
                v_flex()
                    .gap_1()
                    .children(draft.c2.iter().map(|row| {
                        let row_id = row.id.clone();
                        let row_name = if row.name.trim().is_empty() {
                            row.id.clone()
                        } else {
                            row.name.clone()
                        };
                        let unavailable = self.support.group_unavailable.get(&row.id).cloned();
                        v_flex()
                            .id(SharedString::from(format!("support-group-row-{}", row.id)))
                            .gap_1()
                            .p_2()
                            .rounded_md()
                            .border_1()
                            .border_color(colors.border)
                            .child(
                                h_flex()
                                    .justify_between()
                                    .gap_2()
                                    .child(Label::new(row_name))
                                    .child(
                                        h_flex()
                                            .gap_1()
                                            .when(unavailable.is_none(), |this| {
                                                this.child(
                                                    Button::new(SharedString::from(format!(
                                                        "support-group-on-{}",
                                                        row.id
                                                    )))
                                                    .label(if row.mode == SupportThreadOverride::On {
                                                        "• Force on"
                                                    } else {
                                                        "Force on"
                                                    })
                                                    .on_click(cx.listener({
                                                        let row_id = row_id.clone();
                                                        move |this, _, _, cx| {
                                                            this.support_patch_rules(|rules| {
                                                                if let Some(row) = rules
                                                                    .c2
                                                                    .iter_mut()
                                                                    .find(|item| item.id == row_id)
                                                                {
                                                                    row.mode = SupportThreadOverride::On;
                                                                }
                                                            });
                                                            cx.notify();
                                                        }
                                                    })),
                                                )
                                            })
                                            .when(unavailable.is_none(), |this| {
                                                this.child(
                                                    Button::new(SharedString::from(format!(
                                                        "support-group-off-{}",
                                                        row.id
                                                    )))
                                                    .label(if row.mode == SupportThreadOverride::Off {
                                                        "• Force off"
                                                    } else {
                                                        "Force off"
                                                    })
                                                    .on_click(cx.listener({
                                                        let row_id = row_id.clone();
                                                        move |this, _, _, cx| {
                                                            this.support_patch_rules(|rules| {
                                                                if let Some(row) = rules
                                                                    .c2
                                                                    .iter_mut()
                                                                    .find(|item| item.id == row_id)
                                                                {
                                                                    row.mode = SupportThreadOverride::Off;
                                                                }
                                                            });
                                                            cx.notify();
                                                        }
                                                    })),
                                                )
                                            })
                                            .child(
                                                Button::new(SharedString::from(format!(
                                                    "support-group-remove-{}",
                                                    row.id
                                                )))
                                                .label("Remove")
                                                .on_click(cx.listener({
                                                    let row_id = row_id.clone();
                                                    move |this, _, _, cx| {
                                                        this.support.pending_remove_groups =
                                                            Some(vec![row_id.clone()]);
                                                        cx.notify();
                                                    }
                                                })),
                                            ),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .gap_1()
                                    .flex_wrap()
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(colors.muted_foreground)
                                            .child(Label::new("Response scope")),
                                    )
                                    .children([
                                        (SupportGroupRange::Follow, "Follow account default"),
                                        (SupportGroupRange::MentionsSelf, "@ me only"),
                                        (SupportGroupRange::MentionsSelfOrAll, "@ me or @ everyone"),
                                    ]
                                    .into_iter()
                                    .map(|(range, label)| {
                                        let active = row.range == range;
                                        let row_id = row_id.clone();
                                        Button::new(SharedString::from(format!(
                                            "support-group-range-{}-{}",
                                            row.id,
                                            range_label(range)
                                        )))
                                        .label(if active {
                                            format!("• {label}")
                                        } else {
                                            label.to_owned()
                                        })
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.support_change_group_range(
                                                row_id.clone(),
                                                range,
                                                cx,
                                            );
                                        }))
                                    })),
                            )
                            .child(
                                Button::new(SharedString::from(format!(
                                    "support-group-prompt-{}",
                                    row.id
                                )))
                                .label(if row.prompt.trim().is_empty() {
                                    "Edit group prompt"
                                } else {
                                    "Group prompt set"
                                })
                                .on_click(cx.listener({
                                    let row_id = row_id.clone();
                                    move |this, _, _, cx| {
                                        this.support_group_prompt_target(row_id.clone(), cx);
                                    }
                                })),
                            )
                            .when(
                                self.support.rules_draft_target == Some(RulesTextTarget::GroupPrompt)
                                    && self.support_group_prompt_target == row.id,
                                |this| {
                                    this.child(Input::new(&self.support_rules_text_input))
                                },
                            )
                            .when(unavailable.is_some(), |this| {
                                this.child(
                                    div()
                                        .text_xs()
                                        .text_color(rgb(0xb45309))
                                        .child(Label::new(
                                            "This group is unavailable and will not trigger automatic replies.",
                                        )),
                                )
                            })
                    })),
            )
        });

        body = body.child(c_section);

        // Section D: lead analysis.
        let d_section = section(
            "Lead analysis · Conversation profile",
            "One lead card per support chat, using only that chat's recent messages; leads change no chat state and send nothing.",
        )
        .child(
            h_flex()
                .gap_2()
                .flex_wrap()
                .child(
                    Button::new("support-d8-toggle")
                        .label(if draft.d8 {
                            "• Automatic lead analysis on"
                        } else {
                            "Automatic lead analysis off"
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if !configured {
                                return;
                            }
                            let next = !this
                                .support
                                .draft_rules
                                .as_ref()
                                .map(|rules| rules.d8)
                                .unwrap_or(false);
                            this.support_patch_rules(|rules| rules.d8 = next);
                            if next {
                                this.support.rules_notice = Some(
                                    "Automatic lead analysis increases AI calls for this account."
                                        .into(),
                                );
                            }
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("support-d9-first")
                        .label(if draft.d9.first {
                            "• After the first exchange"
                        } else {
                            "After the first exchange"
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.support_patch_rules(|rules| {
                                rules.d9.first = !rules.d9.first;
                            });
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("support-d9-every")
                        .label(if draft.d9.every {
                            "• Every 10 customer messages"
                        } else {
                            "Every 10 customer messages"
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.support_patch_rules(|rules| {
                                rules.d9.every = !rules.d9.every;
                            });
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("support-d9-manual")
                        .label(if draft.d9.manual {
                            "• Manual only"
                        } else {
                            "Manual only"
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.support_patch_rules(|rules| {
                                let next = !rules.d9.manual;
                                rules.d9.manual = next;
                                if next {
                                    rules.d9.first = false;
                                    rules.d9.every = false;
                                }
                            });
                            cx.notify();
                        })),
                ),
        );
        body = body.child(d_section);

        // Lead card for the selected conversation (D1–D7).
        let lead_section = self.render_support_lead_section(&draft, cx);
        body = body.child(lead_section);

        // Footer actions.
        let dirty = self.support_rules_dirty();
        body =
            body.child(
                h_flex()
                    .gap_2()
                    .justify_between()
                    .child(
                        h_flex()
                            .gap_1()
                            .child(
                                Button::new("support-rules-reset")
                                    .label("Restore defaults")
                                    .on_click(cx.listener(|this, _, _, _| {
                                        this.support_request_reset_rules()
                                    })),
                            )
                            .child(
                                Button::new("support-rules-records")
                                    .label("Records")
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.support_open_records(cx)),
                                    ),
                            ),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                Button::new("support-rules-save")
                                    .label(if self.support_save_blocked() {
                                        "Fill required messages first"
                                    } else if dirty {
                                        "Save rules"
                                    } else {
                                        "Saved"
                                    })
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.support_save_rules(cx)),
                                    ),
                            )
                            .child(Button::new("support-rules-close").label("Close").on_click(
                                cx.listener(|this, _, _, cx| this.support_close_rules(cx)),
                            )),
                    ),
            );

        self.overlay_frame("Automatic rules", 860., body.into_any_element(), cx)
    }

    fn render_support_group_list(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.theme().colors;
        let mut list = v_flex()
            .gap_1()
            .p_2()
            .rounded_md()
            .border_1()
            .border_color(colors.border)
            .child(Input::new(&self.support_group_search_input));
        match self.support.group_phase {
            GroupPhase::Idle => {}
            GroupPhase::Loading => {
                list = list.child(Label::new("Loading groups…"));
            }
            GroupPhase::Error => {
                list = list.child(
                    div().text_xs().text_color(rgb(0xdc2626)).child(Label::new(
                        self.support
                            .group_failure
                            .clone()
                            .unwrap_or_else(|| "Could not load groups".into()),
                    )),
                );
            }
            GroupPhase::Ready => {
                if self.support.group_items.is_empty() {
                    list = list.child(
                        div()
                            .text_xs()
                            .text_color(colors.muted_foreground)
                            .child(Label::new("No support groups yet")),
                    );
                }
            }
        }
        let saved: std::collections::HashSet<String> = self
            .support
            .draft_rules
            .as_ref()
            .map(|rules| rules.c2.iter().map(|row| row.id.clone()).collect())
            .unwrap_or_default();
        let items = self.support.group_items.clone();
        list = list.children(items.into_iter().map(|group| {
            let room_id = if group.room_id.is_empty() {
                group.id.clone()
            } else {
                group.room_id.clone()
            };
            let name = group
                .display_name
                .clone()
                .filter(|name| !name.trim().is_empty())
                .unwrap_or_else(|| room_id.clone());
            let is_saved = saved.contains(&room_id);
            let detail = self.support.group_details.get(&room_id).cloned();
            let mut row = h_flex()
                .justify_between()
                .gap_2()
                .p_1()
                .rounded_md()
                .child(Label::new(name.clone()))
                .child(
                    h_flex()
                        .gap_1()
                        .child(
                            Button::new(SharedString::from(format!(
                                "support-group-read-{}",
                                room_id
                            )))
                            .label(match &detail {
                                Some(state) if state.status == "ready" => "Reload profile",
                                _ => "Read profile",
                            })
                            .on_click(cx.listener({
                                let room_id = room_id.clone();
                                move |this, _, _, cx| {
                                    this.support_read_group_detail(room_id.clone(), cx)
                                }
                            })),
                        )
                        .when(!is_saved, |this| {
                            this.child(
                                Button::new(SharedString::from(format!(
                                    "support-group-add-{}",
                                    room_id
                                )))
                                .label("Add")
                                .on_click(cx.listener({
                                    let room_id = room_id.clone();
                                    let name = name.clone();
                                    move |this, _, _, cx| {
                                        this.support_add_group(room_id.clone(), name.clone());
                                        cx.notify();
                                    }
                                })),
                            )
                        })
                        .when(is_saved, |this| this.child(Label::new("In list"))),
                );
            if let Some(state) = &detail
                && state.status == "ready"
            {
                row = row.child(div().text_xs().text_color(colors.muted_foreground).child(
                    Label::new(format!(
                        "canMentionAll={:?} · isInGroup={:?}",
                        state.can_mention_all, state.is_in_group
                    )),
                ));
            }
            row
        }));
        list.into_any_element()
    }
}

fn timing_label(timing: SupportReplyTiming) -> &'static str {
    match timing {
        SupportReplyTiming::Immediate => "immediate",
        SupportReplyTiming::Silent8 => "silent8",
        SupportReplyTiming::Silent20 => "silent20",
        SupportReplyTiming::Fixed30 => "fixed30",
    }
}

fn failover_label(action: SupportFailoverAction) -> &'static str {
    match action {
        SupportFailoverAction::RetryThenHuman => "retry",
        SupportFailoverAction::Human => "human",
        SupportFailoverAction::Fallback => "fallback",
    }
}

fn friend_limit_label(action: SupportFriendLimitAction) -> &'static str {
    match action {
        SupportFriendLimitAction::Stop => "stop",
        SupportFriendLimitAction::RecordOnly => "record",
    }
}

fn pause_label(pause: &SupportPause) -> &'static str {
    match pause {
        SupportPause::Minutes(5) => "5",
        SupportPause::Minutes(15) => "15",
        SupportPause::Minutes(30) => "30",
        SupportPause::Manual => "manual",
        _ => "other",
    }
}

// ---- chat-header mark control ----------------------------------------------

impl ChatView {
    /// A slim bar above the message list: "Mark as support" / "Remove mark"
    /// for the active direct chat, when the account is eligible.
    pub(super) fn render_support_mark_bar(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let thread = self.active_thread().cloned()?;
        let account = self.state.account_summary.clone();
        if !support_eligible(Some(&thread), account.as_ref()) {
            return None;
        }
        let colors = cx.theme().colors;
        let account_id = self.support.account.clone();
        if account_id.is_empty() {
            return None;
        }
        let support = load_support(&self.support.store, &account_id);
        let marked = support
            .threads
            .get(&thread.id)
            .is_some_and(|record| record.marked);
        let button = if marked {
            Button::new("support-mark-remove")
                .label("Remove mark")
                .on_click(cx.listener(move |this, _, _, cx| this.support_unmark_active_thread(cx)))
        } else {
            Button::new("support-mark-add")
                .label("Mark as support")
                .on_click(cx.listener(|this, _, _, cx| this.support_mark_active_thread(cx)))
        };
        Some(
            h_flex()
                .px_3()
                .py_1()
                .gap_2()
                .border_b_1()
                .border_color(colors.border)
                .child(
                    div()
                        .text_xs()
                        .text_color(colors.muted_foreground)
                        .child(Label::new(if marked {
                            "In the AI support workbench"
                        } else {
                            "Not in the AI support workbench"
                        })),
                )
                .child(button)
                .into_any_element(),
        )
    }
}

// ---- lead card editor (D1–D7) ----------------------------------------------

const LEAD_CATEGORY_TEXT: [(&str, &str); 6] = [
    ("product", "Product inquiry"),
    ("price", "Price inquiry"),
    ("after_sales", "After-sales"),
    ("partner", "Partnership"),
    ("complaint", "Complaint"),
    ("other", "Other"),
];

impl ChatView {
    fn render_support_lead_section(
        &mut self,
        _draft: &SupportRules,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = cx.theme().colors;
        let Some(thread_id) = self.support.selected_id.clone() else {
            return v_flex()
                .gap_1()
                .p_2()
                .rounded_md()
                .border_1()
                .border_color(colors.border)
                .child(
                    div()
                        .text_sm()
                        .text_color(colors.muted_foreground)
                        .child(Label::new("Select a support chat first")),
                )
                .into_any_element();
        };
        let Some(lead) = self.support.draft_lead.clone() else {
            return v_flex().into_any_element();
        };
        let thread_name = self
            .state
            .threads
            .iter()
            .find(|thread| thread.id == thread_id)
            .map(thread_name_of)
            .unwrap_or_else(|| thread_id.clone());
        let categories = lead.categories.clone();
        let is_selected = |code: &str| categories.iter().any(|item| item == code);
        let intent_choices = [
            (SupportLeadIntent::High, "High"),
            (SupportLeadIntent::Medium, "Medium"),
            (SupportLeadIntent::Low, "Low"),
            (SupportLeadIntent::Unknown, "Unknown"),
        ];
        let budget_choices = [
            (SupportLeadBudget::NotMentioned, "Not mentioned"),
            (SupportLeadBudget::Under1000, "Under 1000"),
            (SupportLeadBudget::Between1000And5000, "1000–5000"),
            (SupportLeadBudget::Between5000And20000, "5000–20,000"),
            (SupportLeadBudget::Over20000, "Over 20,000"),
            (SupportLeadBudget::Unknown, "Unknown"),
        ];
        let next_step_choices = [
            (SupportLeadNextStep::None, "Not set"),
            (SupportLeadNextStep::Quote, "Send a quote"),
            (SupportLeadNextStep::Materials, "Send materials"),
            (SupportLeadNextStep::Call, "Set up a call"),
            (SupportLeadNextStep::Human, "Hand to an agent"),
            (SupportLeadNextStep::FollowUp, "Keep following up"),
        ];
        let status_choices = [
            (SupportLeadStatus::New, "New lead"),
            (SupportLeadStatus::Following, "Following up"),
            (SupportLeadStatus::Won, "Closed"),
            (SupportLeadStatus::Invalid, "Invalid"),
        ];

        let mut tie_intent = h_flex().gap_1().flex_wrap().child(
            div()
                .text_xs()
                .text_color(colors.muted_foreground)
                .child(Label::new("Intent")),
        );
        for (intent, label) in intent_choices {
            let active = lead.intent == intent;
            tie_intent = tie_intent.child(
                Button::new(SharedString::from(format!("support-lead-intent-{label}")))
                    .label(if active {
                        format!("• {label}")
                    } else {
                        label.to_owned()
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(lead) = this.support.draft_lead.as_mut() {
                            lead.intent = intent;
                        }
                        cx.notify();
                    })),
            );
        }

        let mut tie_categories = h_flex().gap_1().flex_wrap().child(
            div()
                .text_xs()
                .text_color(colors.muted_foreground)
                .child(Label::new("Need categories")),
        );
        for (code, label) in LEAD_CATEGORY_TEXT {
            let active = is_selected(code);
            let code_owned = code.to_owned();
            tie_categories = tie_categories.child(
                Button::new(SharedString::from(format!("support-lead-cat-{code}")))
                    .label(if active {
                        format!("• {label}")
                    } else {
                        label.to_owned()
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(lead) = this.support.draft_lead.as_mut() {
                            if active {
                                lead.categories.retain(|item| item != &code_owned);
                            } else {
                                lead.categories.push(code_owned.clone());
                            }
                        }
                        cx.notify();
                    })),
            );
        }

        let mut tie_budget = h_flex().gap_1().flex_wrap().child(
            div()
                .text_xs()
                .text_color(colors.muted_foreground)
                .child(Label::new("Budget")),
        );
        for (budget, label) in budget_choices {
            let active = lead.budget == budget;
            tie_budget = tie_budget.child(
                Button::new(SharedString::from(format!("support-lead-budget-{label}")))
                    .label(if active {
                        format!("• {label}")
                    } else {
                        label.to_owned()
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(lead) = this.support.draft_lead.as_mut() {
                            lead.budget = budget;
                        }
                        cx.notify();
                    })),
            );
        }

        let mut tie_next = h_flex().gap_1().flex_wrap().child(
            div()
                .text_xs()
                .text_color(colors.muted_foreground)
                .child(Label::new("Next step")),
        );
        for (step, label) in next_step_choices {
            let active = lead.next_step == step;
            tie_next = tie_next.child(
                Button::new(SharedString::from(format!("support-lead-next-{label}")))
                    .label(if active {
                        format!("• {label}")
                    } else {
                        label.to_owned()
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(lead) = this.support.draft_lead.as_mut() {
                            lead.next_step = step;
                        }
                        cx.notify();
                    })),
            );
        }

        let mut tie_status = h_flex().gap_1().flex_wrap().child(
            div()
                .text_xs()
                .text_color(colors.muted_foreground)
                .child(Label::new("Lead status")),
        );
        for (status, label) in status_choices {
            let active = lead.status == status;
            tie_status = tie_status.child(
                Button::new(SharedString::from(format!("support-lead-status-{label}")))
                    .label(if active {
                        format!("• {label}")
                    } else {
                        label.to_owned()
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(lead) = this.support.draft_lead.as_mut() {
                            lead.status = status;
                        }
                        cx.notify();
                    })),
            );
        }

        v_flex()
            .gap_2()
            .p_2()
            .rounded_md()
            .border_1()
            .border_color(colors.border)
            .child(
                div()
                    .text_sm()
                    .child(Label::new(format!("Lead card · {thread_name}"))),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(colors.muted_foreground)
                    .child(Label::new(
                        "D1–D7 belong to the current chat and are stored per conversation (threadId), separate from the account rule document.",
                    )),
            )
            .child(tie_intent)
            .child(tie_categories)
            .child(
                h_flex().gap_2().child(Input::new(&self.support_rules_category_input)).child(
                    Button::new("support-lead-add-category").label("+").on_click(
                        cx.listener(|this, _, _, cx| {
                            let value = this
                                .support_rules_category_input
                                .read(cx)
                                .value()
                                .trim()
                                .to_owned();
                            this.support_add_custom_category(value, cx);
                        }),
                    ),
                ),
            )
            .child(tie_budget)
            .child(
                h_flex().gap_2()
                    .child(div().text_xs().text_color(colors.muted_foreground).child(Label::new("Contact (masked)")))
                    .child(Input::new(&self.support_lead_contact_input)),
            )
            .child(
                h_flex().gap_2()
                    .child(div().text_xs().text_color(colors.muted_foreground).child(Label::new("Summary")))
                    .child(Input::new(&self.support_lead_summary_input)),
            )
            .child(tie_next)
            .child(tie_status)
            .child(
                div()
                    .text_xs()
                    .text_color(colors.muted_foreground)
                    .child(Label::new(
                        "Every AI judgement can be edited by hand, and contacts show masked values only.",
                    )),
            )
            .into_any_element()
    }
}

fn range_label(range: SupportGroupRange) -> &'static str {
    match range {
        SupportGroupRange::Follow => "follow",
        SupportGroupRange::MentionsSelf => "self",
        SupportGroupRange::MentionsSelfOrAll => "all",
    }
}
