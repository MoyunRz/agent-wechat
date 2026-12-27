//! AI support workbench: queue, read-only chat, AI draft panel, prompt
//! config, automatic-rules drawer, automatic-records panel and the chat-header
//! mark button. Mirrors the React workbench's behaviour against the local
//! per-account JSON documents (`wechat_hub_client::support`).

use super::*;
use gpui_kit::base::Disableable as _;
use gpui_kit::component::theme::ThemeColor;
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

pub(super) fn status_label(status: SupportStatus) -> String {
    match status {
        SupportStatus::Pending => i18n::t("Pending"),
        SupportStatus::Ai => i18n::t("AI"),
        SupportStatus::Human => i18n::t("Agent"),
    }
}

fn draft_state_label(state: SupportDraftState) -> String {
    match state {
        SupportDraftState::Idle => i18n::t("Not generated"),
        SupportDraftState::Streaming => i18n::t("Generating"),
        SupportDraftState::Ready => i18n::t("Draft ready"),
        SupportDraftState::Stopped => i18n::t("Stopped"),
        SupportDraftState::Failed => i18n::t("Generation failed"),
        SupportDraftState::Sending => i18n::t("Sending"),
        SupportDraftState::SendFailed => i18n::t("Send failed"),
        SupportDraftState::Sent => i18n::t("Sent"),
        SupportDraftState::NeedsReview => i18n::t("Unconfirmed"),
        SupportDraftState::Cancelled => i18n::t("Cancelled"),
    }
}

fn status_summary(row: &QueueRow) -> String {
    if row.status == SupportStatus::Pending {
        match row.record.draft_state {
            SupportDraftState::Failed => {
                if row.record.draft_failure == DraftFailure::Timeout {
                    i18n::t("AI response timed out · moved to an agent")
                } else {
                    i18n::t("AI generation failed · moved to an agent")
                }
            }
            SupportDraftState::SendFailed => i18n::t("Send failed · moved to an agent"),
            SupportDraftState::Stopped => i18n::t("Draft stopped · waiting for an agent"),
            _ => i18n::t("Waiting for an agent"),
        }
    } else if row.status == SupportStatus::Ai {
        i18n::t("AI can draft a reply")
    } else {
        i18n::t("Agent handling")
    }
}

fn draft_summary(record: &SupportThreadRecord) -> String {
    match record.draft_state {
        SupportDraftState::Streaming => i18n::t("Generating a draft…"),
        SupportDraftState::Ready => i18n::t("Draft ready for review"),
        SupportDraftState::Stopped => i18n::t("Stopped; the partial text stays editable"),
        SupportDraftState::Failed => {
            if record.draft_error.is_empty() {
                i18n::t("AI generation failed; retry manually")
            } else {
                record.draft_error.clone()
            }
        }
        SupportDraftState::Sending => i18n::t("Sending; confirming the result"),
        SupportDraftState::SendFailed => {
            if record.draft_error.is_empty() {
                i18n::t("Send failed; edit and retry")
            } else {
                record.draft_error.clone()
            }
        }
        SupportDraftState::Sent => i18n::t("Sent and confirmed by the server"),
        SupportDraftState::NeedsReview => {
            if record.draft_error.is_empty() {
                i18n::t("Send result unconfirmed; check the chat")
            } else {
                record.draft_error.clone()
            }
        }
        SupportDraftState::Cancelled => i18n::t("Sending cancelled"),
        SupportDraftState::Idle => i18n::t("No draft yet"),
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

fn thread_kind_label(thread: &Thread) -> String {
    let peer = thread.peer_id.as_deref().unwrap_or("").trim();
    if peer.starts_with("gh_") {
        i18n::t("Official account")
    } else if peer.ends_with("@openim") {
        i18n::t("WeCom service")
    } else if thread.kind == "group" {
        i18n::t("Group")
    } else if thread.kind == "system" {
        i18n::t("System")
    } else {
        i18n::t("Direct")
    }
}

fn preview_text(thread: &Thread) -> String {
    let Some(preview) = &thread.last_message else {
        return i18n::t("No messages yet");
    };
    if preview.message_type == 37 {
        return i18n::t("[Friend request]");
    }
    if !preview.text.trim().is_empty() {
        return preview.text.trim().to_owned();
    }
    message_type_label(preview.message_type, None)
}

fn message_type_label(kind: u32, app_message_type: Option<i32>) -> String {
    match kind {
        1 => i18n::t("[Text]"),
        3 => i18n::t("[Image]"),
        34 => i18n::t("[Voice]"),
        37 => i18n::t("[Friend request]"),
        43 => i18n::t("[Video]"),
        47 => i18n::t("[Sticker]"),
        48 => i18n::t("[Location]"),
        49 => match app_message_type {
            Some(5) => i18n::t("[Link]"),
            Some(6) => i18n::t("[File]"),
            Some(8) => i18n::t("[Sticker]"),
            Some(19) => i18n::t("[Forwarded chat]"),
            Some(57) => i18n::t("[Quote reply]"),
            _ => i18n::t("[App message]"),
        },
        _ => i18n::t("[Message]"),
    }
}

pub(super) fn format_clock(created_at: Option<&str>) -> String {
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

fn record_type_label(kind: &str) -> String {
    match kind {
        "auto_reply" => i18n::t("Auto reply"),
        "friend_request" => i18n::t("Friend request"),
        "group_reply" => i18n::t("Group reply"),
        "lead_analysis" => i18n::t("Lead analysis"),
        "" => "—".into(),
        other => other.to_owned(),
    }
}

fn record_result_label(result: &str) -> String {
    match result {
        "success" => i18n::t("Success"),
        "skipped" => i18n::t("Skipped"),
        "failed" => i18n::t("Failed"),
        "paused" => i18n::t("Paused"),
        other => other.to_owned(),
    }
}

fn record_result_tone(result: &str) -> SupportTone {
    match result {
        "success" => SupportTone::Success,
        "failed" => SupportTone::Danger,
        "paused" => SupportTone::Warning,
        _ => SupportTone::Neutral,
    }
}

fn record_action_label(action: &str) -> String {
    match action {
        "pause_skip" => i18n::t("Paused"),
        "auto_reply" => i18n::t("Auto reply"),
        "auto_send" => i18n::t("Auto send"),
        "friend_accept" => i18n::t("Accept request"),
        "" => "—".into(),
        other => other.to_owned(),
    }
}

fn record_reason_label(reason: &str) -> String {
    match reason {
        "" => "—".into(),
        "master_paused" => i18n::t("Master switch paused"),
        "ai_not_configured" => i18n::t("AI is not configured"),
        "not_text" => i18n::t("Non-text message needs a human"),
        "no_customer_message" => i18n::t("No customer message to handle"),
        "already_answered" => i18n::t("The customer message already has a reply"),
        "human_pause" => i18n::t("Human pause is active"),
        "human_keyword" => i18n::t("A hand-to-agent keyword matched"),
        "quiet_hours" => i18n::t("Quiet hours; waiting for a human"),
        "outside_work_hours" => i18n::t("Outside work hours"),
        "over_frequency" => i18n::t("Send frequency limit reached"),
        "send_pacing" => i18n::t("Send pacing limit"),
        "context_changed" => i18n::t("The conversation changed"),
        "empty" => i18n::t("AI reply is empty"),
        "too_long" => i18n::t("AI reply exceeds the length limit"),
        "has_link" => i18n::t("AI reply contains a link"),
        "has_contact" => i18n::t("AI reply contains contact details"),
        "generation_failed" => i18n::t("AI generation failed"),
        "send_failed" => i18n::t("Send failed"),
        "needs_review" => i18n::t("Send result needs review"),
        "duplicate_intent" => i18n::t("Duplicate send intent"),
        "sent" => i18n::t("Sent"),
        other => other.to_owned(),
    }
}

// ---- state -----------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum SupportCompactPane {
    #[default]
    Support,
    Chat,
    Draft,
}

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

    fn title(self) -> String {
        match self {
            Self::Reply => i18n::t("Enable automatic direct replies?"),
            Self::GroupReply => i18n::t("Enable automatic group replies?"),
            Self::Friend => i18n::t("Enable automatic friend-request acceptance?"),
            Self::WelcomeReply => i18n::t("Enable the first-contact welcome message?"),
            Self::WelcomeFriend => i18n::t("Enable the welcome message after accepting?"),
            Self::SourceScope => i18n::t("Accept all friend-request sources?"),
            Self::MentionAll => i18n::t("Allow replying to @everyone?"),
        }
    }

    fn body(self) -> String {
        match self {
            Self::Reply => i18n::t(
                "Automatic replies can send messages to customers without review. Frequency limits and quiet hours still apply.",
            ),
            Self::GroupReply => i18n::t(
                "@everyone mentions are usually announcements; automatic replies risk spam. Non-text group messages are never answered automatically, and the pause after a human speaks outranks automatic replies.",
            ),
            Self::Friend => i18n::t(
                "Automatically accepting friend requests can trigger WeChat risk control. Each request is handled once; a failed welcome message never undoes an accept.",
            ),
            Self::WelcomeReply => i18n::t(
                "The exact sentence you configure is sent automatically the first time a customer writes.",
            ),
            Self::WelcomeFriend => i18n::t(
                "The exact sentence you configure is sent automatically after a request is accepted.",
            ),
            Self::SourceScope => i18n::t(
                "This version cannot detect a friend request's source, so all sources must be accepted for automatic acceptance.",
            ),
            Self::MentionAll => i18n::t(
                "@everyone is not answered by default and needs its own confirmation; this setting applies to all support groups.",
            ),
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
    compact_pane: SupportCompactPane,
    pub page_size: usize,
    pub selected_id: Option<String>,
    pub chat_messages: Vec<wechat_hub_client::Message>,
    pub chat_loading: bool,
    pub chat_error: Option<String>,
    pub chat_scroll: ScrollHandle,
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
            compact_pane: SupportCompactPane::Support,
            page_size: QUEUE_PAGE_SIZE,
            selected_id: None,
            chat_messages: Vec::new(),
            chat_loading: false,
            chat_error: None,
            chat_scroll: ScrollHandle::new(),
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
        self.compact_pane = SupportCompactPane::Support;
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
        self.support.compact_pane = SupportCompactPane::Chat;
        self.support.draft_sync_pending = true;
        self.support.prompt_override_sync_pending = true;
        self.support.send_bubbles.remove(&thread_id);
        self.support.chat_scroll.scroll_to_bottom();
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
                        // The hub lists newest first; reverse before a stable
                        // sort so messages that share a timestamp stay in the
                        // order they were sent.
                        items.reverse();
                        items.sort_by(|left, right| {
                            left.created_at
                                .as_deref()
                                .unwrap_or("")
                                .cmp(right.created_at.as_deref().unwrap_or(""))
                        });
                        this.support.chat_messages = items;
                        this.support.chat_scroll.scroll_to_bottom();
                    }
                    Err(error) => {
                        this.support.chat_error = Some(user_error_detail(&error));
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
        if let Some(previous_thread) = self.support.stream_thread.take() {
            if let Some(stop) = self.support.streaming_stop.take() {
                stop.store(true, Ordering::Relaxed);
            }
            if let Some(previous) = self.support.support.threads.get(&previous_thread).cloned()
                && previous.draft_state == SupportDraftState::Streaming
            {
                let stopped = draft_stopped(&previous, None);
                self.support_save_thread_record(&previous_thread, stopped);
                self.support.draft_sync_pending = true;
            }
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
                            draft_failed(
                                &current,
                                &i18n::t("AI response timed out"),
                                DraftFailure::Timeout,
                            )
                        } else if detail.contains("ai_not_configured") {
                            this.support.ai_config_status = AiConfigStatus::Error;
                            draft_failed(
                                &current,
                                &i18n::t("AI is not configured"),
                                DraftFailure::Generation,
                            )
                        } else {
                            draft_failed(
                                &current,
                                &i18n::t("AI generation failed"),
                                DraftFailure::Generation,
                            )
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
                            .unwrap_or_else(|| i18n::t("Send failed"));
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
                        let message = i18n::t("Send result unconfirmed; check the chat");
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
                        let message = user_error_detail(&error);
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

    pub(super) fn support_request_unmark(&mut self, cx: &mut Context<Self>) {
        self.support.dialog = Some(SupportConfirm::Unmark);
        cx.notify();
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
        self.status(trf!("Marked {} as support", thread_name_of(&thread)), cx);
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
            trf!("Removed support mark from {}", thread_name_of(&thread)),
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
            cx.notify();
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
        self.support.rules_notice = Some(i18n::t("Saved on this device for the current account."));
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

    pub(super) fn support_request_reset_rules(&mut self, cx: &mut Context<Self>) {
        self.support.dialog = Some(SupportConfirm::ResetRules);
        cx.notify();
    }

    pub(super) fn support_confirm_reset_rules(&mut self, cx: &mut Context<Self>) {
        let account = self.support.account.clone();
        let reset = reset_support_rules(&self.support.store, &account);
        self.support.rules = reset.clone();
        self.support.draft_rules = Some(reset.rules);
        self.support.dialog = None;
        self.support.rules_notice = Some(i18n::t(
            "Safe defaults restored; the automatic records are untouched.",
        ));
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

    pub(super) fn support_request_clear_records(&mut self, cx: &mut Context<Self>) {
        if !self.support.records.is_empty() {
            self.support.dialog = Some(SupportConfirm::ClearRecords);
            cx.notify();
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
                        this.support.group_failure = Some(user_error_detail(&error));
                        this.support.group_phase = GroupPhase::Error;
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn support_read_group_detail(&mut self, group_id: String, cx: &mut Context<Self>) {
        if self
            .support
            .group_details
            .get(&group_id)
            .is_some_and(|state| state.status == "loading")
        {
            return;
        }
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
            let account_bg = account.clone();
            let result = cx
                .background_spawn(async move { hub.get_group(&account_bg, &id) })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.support.account != account {
                    return;
                }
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
                        this.support
                            .group_failure
                            .replace(user_error_detail(&error));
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
        self.support.rules_notice = Some(i18n::t(
            "Added to the support group list; save to activate.",
        ));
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
        self.support.rules_notice = Some(i18n::t(
            "Removed from the support group list; prompt overrides and @everyone acknowledgements are cleared.",
        ));
    }

    // ---- automation lifecycle --------------------------------------------

    pub(super) fn support_ensure_automation(
        &mut self,
        hub: &Option<Arc<HubClient>>,
        account: Option<&str>,
        cx: &mut Context<Self>,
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
        let (change_tx, change_rx) = smol::channel::unbounded::<()>();
        let change_hook: wechat_hub_client::support::auto::SupportChangeHook =
            Arc::new(move || {
                let _ = change_tx.try_send(());
            });
        self.support.automation = Some(SupportAutomation::start_with_hook(
            account,
            hub_trait,
            self.support.store.clone(),
            self.support.gates.clone(),
            Some(change_hook),
        ));
        let account_bg = account.to_owned();
        cx.spawn(async move |this, cx| {
            while change_rx.recv().await.is_ok() {
                let _ = this.update(cx, |this, cx| {
                    this.support_sync_from_store(&account_bg, cx);
                });
            }
        })
        .detach();
    }

    /// Re-reads the account documents the background worker writes and
    /// redraws when they differ from the workbench copy.
    fn support_sync_from_store(&mut self, account: &str, cx: &mut Context<Self>) {
        if account.is_empty() || self.support.account != account {
            return;
        }
        let support = load_support(&self.support.store, account);
        let records = load_auto_records(&self.support.store, account);
        let group_auto = load_group_auto_runtime(&self.support.store, account, Some(now_millis()));
        let mut changed = false;
        if support != self.support.support {
            self.support.support = support;
            changed = true;
        }
        if records != self.support.records {
            self.support.records = records;
            changed = true;
        }
        if group_auto != self.support.group_auto {
            self.support.group_auto = group_auto;
            changed = true;
        }
        if changed {
            cx.notify();
        }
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
            self.support.rules_category_guard = Some(i18n::t("That need category already exists."));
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
                Some(i18n::t("You can add at most 3 custom need categories."));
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
        self.support.records_open = false;
        self.support.ai_help_open = false;
        self.support.dialog = None;
        self.support.rules_confirm = None;
        self.support.pending_remove_groups = None;
        self.support.draft_rules = None;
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
        self.support.rules_notice = Some(if next {
            i18n::t("Automatic takeover is on; only messages that arrive after it is handled.")
        } else {
            i18n::t("Automatic takeover is paused; rules are saved but inactive.")
        });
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
        let Some(previous) = self.support.draft_rules.as_ref().and_then(|rules| {
            rules
                .c2
                .iter()
                .find(|row| row.id == group_id)
                .map(|row| row.range)
        }) else {
            return;
        };
        if previous == range {
            return;
        }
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
                    apply: PendingApply::GroupRange(group_id.clone(), range),
                    revert: Some(PendingApply::GroupRange(group_id, previous)),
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

#[derive(Clone, Copy, Debug, PartialEq)]
struct SupportLayout {
    padding: f32,
    gap: f32,
    queue_width: f32,
    draft_width: f32,
    single_pane: bool,
    compact: bool,
}

impl SupportLayout {
    fn for_workspace(workspace_width: f32) -> Self {
        if workspace_width < 860.0 {
            return Self {
                padding: 12.0,
                gap: 10.0,
                queue_width: 0.0,
                draft_width: 0.0,
                single_pane: true,
                compact: true,
            };
        }
        let (padding, gap) = if workspace_width < 1040.0 {
            (14.0, 10.0)
        } else if workspace_width < 1320.0 {
            (18.0, 14.0)
        } else {
            (22.0, 16.0)
        };
        let available = (workspace_width - padding * 2.0 - gap * 2.0).max(0.0);
        let side_budget = (available - 336.0).max(480.0);
        let queue_width = (side_budget * 0.45).clamp(216.0, 288.0);
        let draft_width = (side_budget - queue_width).clamp(264.0, 348.0);
        Self {
            padding,
            gap,
            queue_width,
            draft_width,
            single_pane: false,
            compact: workspace_width < 1180.0,
        }
    }

    #[cfg(test)]
    fn chat_width(self, workspace_width: f32) -> f32 {
        let fixed = if self.single_pane {
            self.padding * 2.0
        } else {
            self.padding * 2.0 + self.gap * 2.0 + self.queue_width + self.draft_width
        };
        (workspace_width - fixed).max(0.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SupportTone {
    Accent,
    Success,
    Warning,
    Danger,
    Neutral,
}

fn support_tone_colors(tone: SupportTone) -> (Hsla, Hsla, Hsla, Hsla) {
    match tone {
        SupportTone::Accent => (
            theme::accent_soft(),
            theme::accent_alpha(0.26),
            theme::accent(),
            theme::accent(),
        ),
        SupportTone::Success => (
            theme::with_alpha(0x34d399, 0.11),
            theme::with_alpha(0x34d399, 0.28),
            theme::success_text(),
            theme::success(),
        ),
        SupportTone::Warning => (
            theme::warning_alpha(0.12),
            theme::warning_alpha(0.30),
            theme::warning_text(),
            theme::warning(),
        ),
        SupportTone::Danger => (
            theme::with_alpha(0xf87171, 0.11),
            theme::with_alpha(0xf87171, 0.30),
            theme::danger_text(),
            theme::danger(),
        ),
        SupportTone::Neutral => (
            theme::panel_soft(),
            theme::border(),
            theme::muted(),
            theme::muted_soft(),
        ),
    }
}

fn status_tone(status: SupportStatus) -> SupportTone {
    match status {
        SupportStatus::Pending => SupportTone::Warning,
        SupportStatus::Ai => SupportTone::Accent,
        SupportStatus::Human => SupportTone::Success,
    }
}

fn draft_state_tone(state: SupportDraftState) -> SupportTone {
    match state {
        SupportDraftState::Ready | SupportDraftState::Sent => SupportTone::Success,
        SupportDraftState::Streaming | SupportDraftState::Sending => SupportTone::Accent,
        SupportDraftState::Failed | SupportDraftState::SendFailed => SupportTone::Danger,
        SupportDraftState::NeedsReview => SupportTone::Warning,
        SupportDraftState::Idle | SupportDraftState::Stopped | SupportDraftState::Cancelled => {
            SupportTone::Neutral
        }
    }
}

fn support_badge(label: impl Into<SharedString>, tone: SupportTone) -> Div {
    let (background, border, text, dot) = support_tone_colors(tone);
    h_flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(5.0))
        .px(px(7.0))
        .py(px(2.5))
        .rounded_full()
        .border_1()
        .border_color(border)
        .bg(background)
        .child(div().size(px(5.5)).rounded_full().bg(dot))
        .child(
            div()
                .text_size(px(10.0))
                .line_height(relative(1.15))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(text)
                .child(label.into()),
        )
}

fn support_card() -> Div {
    v_flex()
        .h_full()
        .min_h(px(0.0))
        .rounded(px(16.0))
        .border_1()
        .border_color(theme::border())
        .bg(theme::panel_elevated())
        .shadow_sm()
        .overflow_hidden()
}

fn support_card_heading(icon: IconName, title: impl Into<SharedString>) -> Div {
    h_flex()
        .flex_1()
        .min_w(px(0.0))
        .items_center()
        .gap(px(9.0))
        .child(
            div()
                .size(px(28.0))
                .flex_shrink_0()
                .rounded(px(9.0))
                .border_1()
                .border_color(theme::accent_alpha(0.16))
                .bg(theme::accent_soft())
                .flex()
                .items_center()
                .justify_center()
                .child(Icon::new(icon).size(px(15.0)).text_color(theme::accent())),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .truncate()
                .text_size(px(13.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::text())
                .child(title.into()),
        )
}

fn support_rules_section(title: String, intro: String, colors: ThemeColor) -> Div {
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
}

/// Labelled button for the support workbench.
///
/// `gpui-component`'s [`Button::label`] puts the text in a shrinkable box with
/// `text_ellipsis()`. On fractional display scaling pixel snapping can leave
/// that box a device pixel narrower than the shaped text, so GPUI drops the
/// last character and draws an ellipsis over it ("跟进中" renders as "跟进…").
/// Rendering the label as a non-shrinking child keeps compact CJK labels whole
/// while the button still sizes itself to its text.
fn support_button(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Button {
    let label: SharedString = label.into();
    Button::new(id).accessibility_label(label.clone()).child(
        div()
            .flex_none()
            .whitespace_nowrap()
            .child(StyledText::new(label)),
    )
}

fn support_empty_content(
    icon: IconName,
    title: String,
    description: Option<String>,
    action: Option<AnyElement>,
) -> Div {
    let mut content = v_flex()
        .max_w(px(320.0))
        .items_center()
        .justify_center()
        .gap(px(8.0))
        .child(
            div()
                .size(px(46.0))
                .flex_shrink_0()
                .rounded(px(14.0))
                .border_1()
                .border_color(theme::border())
                .bg(theme::panel_soft())
                .flex()
                .items_center()
                .justify_center()
                .child(Icon::new(icon).size(px(21.0)).text_color(theme::accent())),
        )
        .child(
            div()
                .text_center()
                .text_size(px(13.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::text_soft())
                .child(title),
        );
    if let Some(description) = description {
        content = content.child(
            div()
                .text_center()
                .text_size(px(11.5))
                .line_height(relative(1.45))
                .text_color(theme::muted())
                .child(description),
        );
    }
    if let Some(action) = action {
        content = content.mt(px(4.0)).child(action);
    }
    content
}

fn support_alert_card(
    icon: IconName,
    text: String,
    tone: SupportTone,
    trailing: Option<AnyElement>,
) -> AnyElement {
    let (background, border, text_color, icon_color) = support_tone_colors(tone);
    let mut card = h_flex()
        .w_full()
        .min_h(px(34.0))
        .items_center()
        .gap(px(8.0))
        .px(px(10.0))
        .py(px(6.0))
        .rounded(px(11.0))
        .border_1()
        .border_color(border)
        .bg(background)
        .child(
            Icon::new(icon)
                .size(px(14.0))
                .flex_shrink_0()
                .text_color(icon_color),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .text_size(px(11.5))
                .line_height(relative(1.35))
                .text_color(text_color)
                .child(text),
        );
    if let Some(trailing) = trailing {
        card = card.child(trailing);
    }
    card.into_any_element()
}

const CUSTOM_TEXT: &str = "__custom__";

impl ChatView {
    pub(super) fn render_support(
        &mut self,
        workspace_width: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let layout = SupportLayout::for_workspace(workspace_width);
        let rows = self.support_queue_rows();
        let configured = self.support_configured();
        let send_denied = self.groups.send_denied;
        let selected = self.support_selected_row();
        let master_on = self.support.rules.master_enabled;

        let header_button = |id: &'static str, label: &'static str, icon: IconName| {
            let button = support_button(id, i18n::t(label))
                .icon(icon)
                .outline()
                .rounded(px(10.0))
                .bg(theme::panel_elevated())
                .border_color(theme::border())
                .text_color(theme::text_soft());
            if layout.compact {
                button.compact()
            } else {
                button
            }
        };
        let header = h_flex()
            .w_full()
            .justify_between()
            .items_center()
            .flex_shrink_0()
            .px(px(layout.padding))
            .pt(px(16.0))
            .pb(px(10.0))
            .gap(px(12.))
            .child(
                h_flex()
                    .flex_1()
                    .min_w(px(0.0))
                    .items_center()
                    .gap(px(11.0))
                    .child(
                        div()
                            .size(px(38.0))
                            .flex_shrink_0()
                            .rounded(px(12.0))
                            .border_1()
                            .border_color(theme::accent_alpha(0.18))
                            .bg(theme::accent_soft())
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                Icon::new(IconName::Headset)
                                    .size(px(19.0))
                                    .text_color(theme::accent()),
                            ),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w(px(0.0))
                            .gap(px(2.0))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(22.0))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(theme::text())
                                    .child(i18n::t("AI support")),
                            )
                            .when(!(layout.single_pane && workspace_width < 700.0), |this| {
                                this.child(
                                    div()
                                        .truncate()
                                        .text_size(px(11.5))
                                        .text_color(theme::muted())
                                        .child(i18n::t("AI drafts · agent confirms and sends")),
                                )
                            }),
                    ),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .gap(px(if layout.compact { 6.0 } else { 8.0 }))
                    .child(
                        header_button("support-open-config", "Prompt", IconName::MessageSquareText)
                            .on_click(cx.listener(|this, _, _, cx| this.support_open_config(cx))),
                    )
                    .child(
                        header_button(
                            "support-open-rules",
                            "Automatic rules",
                            IconName::SlidersHorizontal,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.support_open_rules(cx))),
                    )
                    .child(
                        header_button("support-open-records", "Records", IconName::ListChecks)
                            .on_click(cx.listener(|this, _, _, cx| this.support_open_records(cx))),
                    ),
            );

        let mut status = v_flex()
            .w_full()
            .flex_shrink_0()
            .gap(px(6.0))
            .px(px(layout.padding))
            .pb(px(10.0))
            .child(support_alert_card(
                IconName::Sparkles,
                if master_on {
                    i18n::t("Automatic takeover is on · auto-replies pause when the app closes")
                } else {
                    i18n::t("Automatic takeover is paused · rules are saved but inactive")
                },
                if master_on {
                    SupportTone::Success
                } else {
                    SupportTone::Neutral
                },
                None,
            ));
        if send_denied {
            status = status.child(support_alert_card(
                IconName::CircleAlert,
                i18n::t("All sending is disabled in the workbench"),
                SupportTone::Danger,
                None,
            ));
        }
        if self.support.ai_config_status == AiConfigStatus::Error {
            status = status.child(support_alert_card(
                IconName::CircleAlert,
                i18n::t("Could not load the AI configuration. Viewing chats still works."),
                SupportTone::Warning,
                None,
            ));
        } else if self.support.ai_config_status == AiConfigStatus::Ready && !configured {
            let setup = support_button("support-setup-ai", i18n::t("Set up"))
                .outline()
                .xsmall()
                .rounded(px(8.0))
                .on_click(cx.listener(|this, _, _, cx| this.support_open_ai_settings(cx)))
                .into_any_element();
            status = status.child(support_alert_card(
                IconName::CircleAlert,
                i18n::t("AI is not configured"),
                SupportTone::Warning,
                Some(setup),
            ));
        }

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
            h_flex()
                .id(SharedString::from(format!(
                    "support-filter-{}",
                    target_label(target)
                )))
                .items_center()
                .justify_center()
                .px(px(8.0))
                .py(px(5.0))
                .rounded(px(8.0))
                .border_1()
                .cursor_pointer()
                .text_size(px(11.0))
                .font_weight(if active {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::MEDIUM
                })
                .when(active, |this| {
                    this.border_color(theme::accent_alpha(0.26))
                        .bg(theme::accent_soft())
                        .text_color(theme::accent())
                })
                .when(!active, |this| {
                    this.border_color(theme::with_alpha(0x000000, 0.0))
                        .text_color(theme::muted())
                        .hover(|style| style.bg(theme::panel_hover()))
                })
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.support.filter = target;
                    this.support.page_size = QUEUE_PAGE_SIZE;
                    cx.notify();
                }))
        };

        let queue = support_card()
            .when(layout.single_pane, |this| this.w_full())
            .when(!layout.single_pane, |this| {
                this.w(px(layout.queue_width)).flex_shrink_0()
            })
            .child(
                h_flex()
                    .flex_shrink_0()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .px(px(13.0))
                    .pt(px(13.0))
                    .pb(px(9.0))
                    .child(support_card_heading(
                        IconName::Headset,
                        trf!("Support chats · {}", queue_rows.len()),
                    ))
                    .when(pending_total > 0, |this| {
                        this.child(support_badge(
                            trf!("{} pending", pending_total),
                            SupportTone::Warning,
                        ))
                    }),
            )
            .child(
                h_flex()
                    .mx(px(11.0))
                    .mb(px(9.0))
                    .flex_shrink_0()
                    .flex_wrap()
                    .gap(px(4.0))
                    .p(px(3.0))
                    .rounded(px(11.0))
                    .border_1()
                    .border_color(theme::border())
                    .bg(theme::panel_soft())
                    .child(queue_chip(
                        trf!("All {}", queue_rows.len()),
                        filter == SupportFilter::All,
                        SupportFilter::All,
                    ))
                    .child(queue_chip(
                        trf!("Pending {}", pending_total),
                        filter == SupportFilter::Pending,
                        SupportFilter::Pending,
                    ))
                    .child(queue_chip(
                        trf!("With agent {}", human_total),
                        filter == SupportFilter::Human,
                        SupportFilter::Human,
                    )),
            )
            .child(
                v_flex()
                    .id("support-queue-list")
                    .flex_1()
                    .min_h(px(0.0))
                    .overflow_y_scrollbar()
                    .px(px(8.0))
                    .pb(px(10.0))
                    .gap(px(4.0))
                    .when(queue_rows.is_empty(), |this| {
                        this.child(
                            v_flex()
                                .w_full()
                                .flex_1()
                                .items_center()
                                .justify_center()
                                .p(px(18.0))
                                .child(support_empty_content(
                                    IconName::Headset,
                                    i18n::t("No support chats yet."),
                                    Some(i18n::t(
                                        "Open a direct chat and choose Mark as support to add it.",
                                    )),
                                    Some(
                                        support_button(
                                            "support-empty-go-chats",
                                            i18n::t("Choose a chat"),
                                        )
                                        .outline()
                                        .rounded(px(10.0))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.set_active_view(RailView::Chats, cx)
                                        }))
                                        .into_any_element(),
                                    ),
                                )),
                        )
                    })
                    .when(!queue_rows.is_empty() && filtered.is_empty(), |this| {
                        this.child(
                            v_flex()
                                .w_full()
                                .flex_1()
                                .items_center()
                                .justify_center()
                                .p(px(18.0))
                                .child(
                                    div()
                                        .text_center()
                                        .text_size(px(12.0))
                                        .text_color(theme::muted())
                                        .child(i18n::t("No chats match this filter.")),
                                ),
                        )
                    })
                    .children(filtered.into_iter().map(|row| {
                        let active = selected_id.as_deref() == Some(row.thread.id.as_str());
                        let thread_id = row.thread.id.clone();
                        let title = thread_name_of(&row.thread);
                        let tone = status_tone(row.status);
                        h_flex()
                            .id(SharedString::from(format!("support-row-{}", row.thread.id)))
                            .w_full()
                            .items_center()
                            .px(px(8.0))
                            .py(px(8.0))
                            .gap(px(9.0))
                            .rounded(px(12.0))
                            .border_1()
                            .cursor_pointer()
                            .when(active, |this| {
                                this.bg(theme::thread_active())
                                    .border_color(theme::accent_alpha(0.28))
                            })
                            .when(!active, |this| {
                                this.border_color(theme::with_alpha(0x000000, 0.0))
                                    .hover(|style| style.bg(theme::panel_hover()))
                            })
                            .child(
                                div()
                                    .size(px(34.0))
                                    .flex_shrink_0()
                                    .rounded(px(avatar_radius(34.0)))
                                    .bg(theme::avatar_gradient(&title))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_color(theme::white())
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(initials_of(&title)),
                            )
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .gap(px(3.0))
                                    .child(
                                        h_flex()
                                            .items_center()
                                            .justify_between()
                                            .gap(px(6.0))
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w(px(0.0))
                                                    .truncate()
                                                    .text_size(px(12.5))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(theme::text())
                                                    .child(title),
                                            )
                                            .child(support_badge(status_label(row.status), tone)),
                                    )
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(11.0))
                                            .text_color(theme::muted())
                                            .child(preview_text(&row.thread)),
                                    ),
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.support_select_row(thread_id.clone(), cx)
                            }))
                    }))
                    .when(total_filtered > self.support.page_size, |this| {
                        this.child(
                            h_flex().w_full().justify_center().pt(px(4.0)).child(
                                support_button("support-load-more", i18n::t("Load more"))
                                    .outline()
                                    .rounded(px(10.0))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.support.page_size += QUEUE_PAGE_SIZE;
                                        cx.notify();
                                    })),
                            ),
                        )
                    }),
            );

        let chat_pane = self.render_support_chat(selected.as_ref(), layout, cx);
        let draft_pane =
            self.render_support_draft(selected.as_ref(), configured, send_denied, layout, cx);
        let overlays = self.support_overlays(cx);

        let content = if layout.single_pane {
            let active_pane = self.support.compact_pane;
            let compact_tab = |pane: SupportCompactPane,
                               id: &'static str,
                               label: String,
                               count: Option<usize>| {
                let active = active_pane == pane;
                h_flex()
                    .id(id)
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .gap(px(6.0))
                    .py(px(7.0))
                    .rounded(px(9.0))
                    .cursor_pointer()
                    .text_size(px(12.0))
                    .when(active, |this| {
                        this.bg(theme::accent_soft())
                            .text_color(theme::accent())
                            .font_weight(FontWeight::SEMIBOLD)
                    })
                    .when(!active, |this| {
                        this.text_color(theme::muted())
                            .hover(|style| style.bg(theme::panel_hover()))
                    })
                    .child(label)
                    .when_some(count, |this, count| {
                        this.child(
                            div()
                                .px(px(6.0))
                                .py(px(1.0))
                                .rounded_full()
                                .bg(if active {
                                    theme::accent_soft()
                                } else {
                                    theme::panel_soft()
                                })
                                .text_size(px(9.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(if active {
                                    theme::accent()
                                } else {
                                    theme::muted()
                                })
                                .child(count.to_string()),
                        )
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.support.compact_pane = pane;
                        cx.notify();
                    }))
            };
            let tabs = h_flex()
                .w_full()
                .flex_shrink_0()
                .gap(px(3.0))
                .p(px(3.0))
                .rounded(px(12.0))
                .border_1()
                .border_color(theme::border())
                .bg(theme::panel_elevated())
                .shadow_sm()
                .child(compact_tab(
                    SupportCompactPane::Support,
                    "support-compact-tab-queue",
                    i18n::t("Support"),
                    Some(queue_rows.len()),
                ))
                .child(compact_tab(
                    SupportCompactPane::Chat,
                    "support-compact-tab-chat",
                    i18n::t("Chat"),
                    None,
                ))
                .child(compact_tab(
                    SupportCompactPane::Draft,
                    "support-compact-tab-draft",
                    i18n::t("AI draft"),
                    None,
                ));
            let pane: AnyElement = match active_pane {
                SupportCompactPane::Support => queue.into_any_element(),
                SupportCompactPane::Chat => chat_pane,
                SupportCompactPane::Draft => draft_pane,
            };
            v_flex()
                .w_full()
                .flex_1()
                .min_h(px(0.0))
                .gap(px(10.0))
                .child(tabs)
                .child(
                    h_flex()
                        .w_full()
                        .flex_1()
                        .min_w(px(0.0))
                        .min_h(px(0.0))
                        .child(pane),
                )
        } else {
            h_flex()
                .w_full()
                .flex_1()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .items_stretch()
                .gap(px(layout.gap))
                .child(queue)
                .child(chat_pane)
                .child(draft_pane)
        };

        v_flex()
            .relative()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .bg(theme::background())
            .child(header)
            .child(status)
            .child(
                v_flex()
                    .w_full()
                    .flex_1()
                    .min_h(px(0.0))
                    .px(px(layout.padding))
                    .pb(px(layout.padding))
                    .child(content),
            )
            .children(overlays)
    }

    fn render_support_chat(
        &mut self,
        selected: Option<&QueueRow>,
        layout: SupportLayout,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(row) = selected else {
            return support_card()
                .flex_1()
                .min_w(px(0.0))
                .child(
                    h_flex()
                        .flex_shrink_0()
                        .items_center()
                        .px(px(14.0))
                        .pt(px(13.0))
                        .pb(px(11.0))
                        .border_b_1()
                        .border_color(theme::border())
                        .child(support_card_heading(
                            IconName::MessageSquareText,
                            i18n::t("Chat"),
                        )),
                )
                .child(
                    v_flex()
                        .w_full()
                        .flex_1()
                        .min_h(px(0.0))
                        .items_center()
                        .justify_center()
                        .bg(theme::chat_backdrop())
                        .p(px(22.0))
                        .child(support_empty_content(
                            IconName::Headset,
                            i18n::t("Select a support chat to view its messages."),
                            None,
                            None,
                        )),
                )
                .into_any_element();
        };
        let thread_id = row.thread.id.clone();
        let thread_override =
            wechat_hub_client::support::rules::thread_override_for(&self.support.rules, &thread_id);
        let mode = row.record.mode;
        let status = row.status;
        let title = thread_name_of(&row.thread);
        let kind_label = thread_kind_label(&row.thread);
        let summary = status_summary(row);

        let unmark_button = if layout.compact {
            Button::new("support-unmark")
                .icon(IconName::Headset)
                .ghost()
                .rounded(px(9.0))
                .size(px(30.0))
                .flex_shrink_0()
                .text_color(theme::danger_text())
                .tooltip(i18n::t("Remove mark"))
                .on_click(cx.listener(|this, _, _, cx| this.support_request_unmark(cx)))
        } else {
            support_button("support-unmark", i18n::t("Remove mark"))
                .icon(IconName::Headset)
                .outline()
                .rounded(px(9.0))
                .flex_shrink_0()
                .text_color(theme::danger_text())
                .border_color(theme::border())
                .on_click(cx.listener(|this, _, _, cx| this.support_request_unmark(cx)))
        };
        let override_chip =
            |target: SupportThreadOverride, id: &'static str, label: &'static str| {
                let active = thread_override == target;
                let action_thread = thread_id.clone();
                h_flex()
                    .id(id)
                    .items_center()
                    .justify_center()
                    .px(px(8.0))
                    .py(px(5.0))
                    .rounded(px(7.0))
                    .cursor_pointer()
                    .text_size(px(11.0))
                    .when(active, |this| {
                        this.bg(theme::accent_soft())
                            .text_color(theme::accent())
                            .font_weight(FontWeight::SEMIBOLD)
                    })
                    .when(!active, |this| {
                        this.text_color(theme::muted())
                            .hover(|style| style.bg(theme::panel_hover()))
                    })
                    .child(i18n::t(label))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.support_change_thread_override(&action_thread, target, cx)
                    }))
            };
        let return_allowed = can_return_to_ai(Some(&row.record));
        let return_blocked = match row.record.draft_state {
            SupportDraftState::Sending => i18n::t("Sending is in progress."),
            SupportDraftState::NeedsReview => {
                i18n::t("Send result unconfirmed; confirm it before returning to AI.")
            }
            _ => i18n::t("There is an unsent draft; send or clear it before returning to AI."),
        };
        let mode_button = if mode == SupportMode::Human {
            support_button("support-return-ai", i18n::t("Return to AI"))
                .outline()
                .rounded(px(9.0))
                .h(px(30.0))
                .px(px(10.0))
                .disabled(!return_allowed)
                .tooltip(return_blocked)
                .on_click(cx.listener(|this, _, _, cx| this.support_toggle_mode(cx)))
        } else {
            support_button("support-takeover", i18n::t("Take over"))
                .primary()
                .rounded(px(9.0))
                .h(px(30.0))
                .px(px(10.0))
                .on_click(cx.listener(|this, _, _, cx| this.support_toggle_mode(cx)))
        };
        let header = v_flex()
            .flex_shrink_0()
            .gap(px(10.0))
            .px(px(14.0))
            .pt(px(12.0))
            .pb(px(10.0))
            .border_b_1()
            .border_color(theme::border())
            .child(
                h_flex()
                    .items_center()
                    .gap(px(10.0))
                    .child(
                        div()
                            .size(px(36.0))
                            .flex_shrink_0()
                            .rounded(px(avatar_radius(36.0)))
                            .bg(theme::avatar_gradient(&title))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(theme::white())
                            .text_size(px(14.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(initials_of(&title)),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w(px(0.0))
                            .gap(px(3.0))
                            .child(
                                h_flex()
                                    .items_center()
                                    .gap(px(7.0))
                                    .min_w(px(0.0))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w(px(0.0))
                                            .truncate()
                                            .text_size(px(14.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme::text())
                                            .child(title),
                                    )
                                    .child(support_badge(
                                        status_label(status),
                                        status_tone(status),
                                    )),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(11.5))
                                    .text_color(theme::muted())
                                    .child(format!("{} · {}", kind_label, summary)),
                            ),
                    )
                    .child(unmark_button),
            )
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        h_flex()
                            .items_center()
                            .gap(px(2.0))
                            .p(px(3.0))
                            .rounded(px(10.0))
                            .border_1()
                            .border_color(theme::border())
                            .bg(theme::panel_soft())
                            .child(override_chip(
                                SupportThreadOverride::Follow,
                                "support-override-follow",
                                "Follow account default",
                            ))
                            .child(override_chip(
                                SupportThreadOverride::On,
                                "support-override-on",
                                "Force on",
                            ))
                            .child(override_chip(
                                SupportThreadOverride::Off,
                                "support-override-off",
                                "Force off",
                            )),
                    )
                    .child(mode_button),
            );

        let bubble = self.support.send_bubbles.get(&thread_id).cloned();
        let messages = self.support.chat_messages.clone();
        let loading = self.support.chat_loading;
        let error = self.support.chat_error.clone();
        let chat_scroll = self.support.chat_scroll.clone();
        let empty = !loading && error.is_none() && messages.is_empty() && bubble.is_none();
        let mut body = v_flex()
            .id("support-chat-body")
            .track_scroll(&chat_scroll)
            .w_full()
            .h_full()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .overflow_y_scroll()
            .bg(theme::chat_backdrop())
            .px(px(16.0))
            .py(px(14.0))
            .gap(px(8.0));
        if loading {
            body = body.child(
                v_flex()
                    .w_full()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .py(px(24.0))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(theme::muted())
                            .child(i18n::t("Loading messages…")),
                    ),
            );
        }
        if let Some(error) = error {
            body = body.child(support_alert_card(
                IconName::CircleAlert,
                error,
                SupportTone::Danger,
                None,
            ));
        }
        if empty {
            body = body.child(
                v_flex()
                    .w_full()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .py(px(20.0))
                    .child(support_empty_content(
                        IconName::MessageSquareText,
                        i18n::t("No messages yet"),
                        None,
                        None,
                    )),
            );
        }
        body = body.children(messages.into_iter().map(|message| {
            let outgoing = message.direction.as_deref() == Some("outgoing");
            let text = if message.kind == 1 {
                message.body.clone().unwrap_or_default()
            } else {
                message_type_label(message.kind, message.app_message_type).to_owned()
            };
            let text = if text.is_empty() {
                i18n::t("(Empty message)").to_owned()
            } else {
                text
            };
            div()
                .id(SharedString::from(format!("support-msg-{}", message.id)))
                .w_full()
                .flex()
                .when(outgoing, |this| this.justify_end())
                .child(
                    v_flex()
                        .max_w(px(520.0))
                        .px(px(12.0))
                        .pt(px(8.0))
                        .pb(px(6.0))
                        .gap(px(3.0))
                        .text_size(px(theme::bubble_font_size()))
                        .line_height(relative(1.55))
                        .when(outgoing, |this| {
                            this.bg(theme::bubble_out())
                                .text_color(theme::bubble_text(true))
                                .rounded(px(17.0))
                                .rounded_br(px(6.0))
                        })
                        .when(!outgoing, |this| {
                            this.bg(theme::bubble_in())
                                .text_color(theme::bubble_text(false))
                                .border_1()
                                .border_color(theme::border())
                                .rounded(px(17.0))
                                .rounded_bl(px(6.0))
                        })
                        .child(text)
                        .child(
                            div()
                                .text_size(px(10.0))
                                .text_color(theme::bubble_meta(outgoing))
                                .child(format_clock(message.created_at.as_deref())),
                        ),
                )
        }));
        if let Some(bubble) = bubble {
            let state_label = match bubble.state {
                "sending" => i18n::t("Sending… · confirming the result"),
                "accepted" => i18n::t("Sent · confirmed by server"),
                "needs_review" => i18n::t("Unconfirmed · check delivery; no resend"),
                "failed" => i18n::t("Send failed"),
                "cancelled" => i18n::t("Cancelled"),
                _ => i18n::t("Sending"),
            };
            let tone = match bubble.state {
                "accepted" => SupportTone::Success,
                "needs_review" => SupportTone::Warning,
                "failed" => SupportTone::Danger,
                _ => SupportTone::Accent,
            };
            let (background, border, status_text, status_dot) = support_tone_colors(tone);
            let bubble_text = if bubble.text.is_empty() {
                i18n::t("(Empty message)")
            } else {
                bubble.text
            };
            body = body.child(
                div().w_full().flex().justify_end().child(
                    v_flex()
                        .max_w(px(520.0))
                        .px(px(12.0))
                        .py(px(10.0))
                        .gap(px(6.0))
                        .rounded(px(14.0))
                        .border_1()
                        .border_color(border)
                        .bg(background)
                        .shadow_sm()
                        .child(
                            div()
                                .text_size(px(12.5))
                                .line_height(relative(1.5))
                                .text_color(theme::text())
                                .child(bubble_text),
                        )
                        .child(
                            h_flex()
                                .items_center()
                                .gap(px(6.0))
                                .child(div().size(px(6.0)).rounded_full().bg(status_dot))
                                .child(
                                    div()
                                        .text_size(px(10.5))
                                        .text_color(status_text)
                                        .child(bubble.error.unwrap_or(state_label)),
                                ),
                        ),
                ),
            );
        }

        support_card()
            .flex_1()
            .min_w(px(0.0))
            .child(header)
            .child(
                div()
                    .relative()
                    .w_full()
                    .flex_1()
                    .min_w(px(0.0))
                    .min_h(px(0.0))
                    .child(body)
                    .vertical_scrollbar(&chat_scroll),
            )
            .into_any_element()
    }

    fn render_support_draft(
        &mut self,
        selected: Option<&QueueRow>,
        configured: bool,
        send_denied: bool,
        layout: SupportLayout,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(row) = selected else {
            return support_card()
                .when(layout.single_pane, |this| this.w_full())
                .when(!layout.single_pane, |this| {
                    this.w(px(layout.draft_width)).flex_shrink_0()
                })
                .child(
                    h_flex()
                        .flex_shrink_0()
                        .items_center()
                        .px(px(14.0))
                        .pt(px(13.0))
                        .pb(px(11.0))
                        .border_b_1()
                        .border_color(theme::border())
                        .child(support_card_heading(
                            IconName::Sparkles,
                            i18n::t("AI draft"),
                        )),
                )
                .child(
                    v_flex()
                        .w_full()
                        .flex_1()
                        .min_h(px(0.0))
                        .items_center()
                        .justify_center()
                        .p(px(20.0))
                        .child(support_empty_content(
                            IconName::Sparkles,
                            i18n::t("Select a chat to see the AI draft here."),
                            None,
                            None,
                        )),
                )
                .into_any_element();
        };
        let record = row.record.clone();
        let thread_id = row.thread.id.clone();
        let streaming = self.support.stream_thread.as_deref() == Some(thread_id.as_str());
        let generate_allowed = can_generate(Some(&record), configured);
        let send_allowed = can_send(Some(&record), send_denied);
        let generate_hint = if generate_allowed {
            i18n::t("Generate draft")
        } else if !configured {
            i18n::t("Configure the AI service first.")
        } else {
            i18n::t("This chat cannot generate a draft right now.")
        };
        let send_hint = if send_allowed {
            i18n::t("Send")
        } else if send_denied {
            i18n::t("All sending is disabled in the workbench")
        } else if record.draft.trim().is_empty() {
            i18n::t("Generate or enter a draft before sending.")
        } else if record.draft_state == SupportDraftState::Sending {
            i18n::t("Sending is in progress.")
        } else {
            i18n::t("This chat cannot send right now.")
        };
        let has_draft = !record.draft.trim().is_empty();
        let editable = !matches!(
            record.draft_state,
            SupportDraftState::Streaming
                | SupportDraftState::Sending
                | SupportDraftState::NeedsReview
        );
        let status_line = draft_summary(&record);
        let account_prompt = self.support.support.default_prompt.trim().to_owned();
        let draft_tone = draft_state_tone(record.draft_state);
        let (_, _, summary_color, summary_dot) = support_tone_colors(draft_tone);

        let mut summary = v_flex()
            .w_full()
            .gap(px(4.0))
            .p(px(10.0))
            .rounded(px(12.0))
            .border_1()
            .border_color(theme::border())
            .bg(theme::panel_soft())
            .child(
                h_flex()
                    .items_start()
                    .gap(px(7.0))
                    .child(
                        div()
                            .mt(px(4.0))
                            .size(px(6.0))
                            .flex_shrink_0()
                            .rounded_full()
                            .bg(summary_dot),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .text_size(px(11.5))
                            .line_height(relative(1.45))
                            .text_color(summary_color)
                            .child(status_line),
                    ),
            );
        if record.mode == SupportMode::Human && has_draft {
            summary = summary.child(
                div()
                    .text_size(px(10.5))
                    .line_height(relative(1.4))
                    .text_color(theme::muted())
                    .child(i18n::t(
                        "This draft was generated by AI before the takeover.",
                    )),
            );
        }

        let left_action: AnyElement = if record.draft_state == SupportDraftState::NeedsReview {
            support_button("support-view-chat", i18n::t("View chat"))
                .outline()
                .rounded(px(10.0))
                .on_click(cx.listener({
                    let thread_id = thread_id.clone();
                    move |this, _, _, cx| {
                        this.support.compact_pane = SupportCompactPane::Chat;
                        this.support_load_chat(thread_id.clone(), cx);
                        cx.notify();
                    }
                }))
                .into_any_element()
        } else if streaming {
            support_button("support-stop", i18n::t("Stop"))
                .outline()
                .rounded(px(10.0))
                .text_color(theme::danger_text())
                .border_color(theme::with_alpha(0xf87171, 0.30))
                .on_click(cx.listener(|this, _, _, cx| this.support_stop_generation(cx)))
                .into_any_element()
        } else {
            support_button(
                "support-generate",
                if record.draft_state == SupportDraftState::Failed {
                    i18n::t("Retry")
                } else if has_draft {
                    i18n::t("Regenerate")
                } else {
                    i18n::t("Generate draft")
                },
            )
            .icon(IconName::Sparkles)
            .outline()
            .rounded(px(10.0))
            .disabled(!generate_allowed)
            .tooltip(generate_hint)
            .on_click(cx.listener(move |this, _, _, cx| {
                if generate_allowed {
                    this.support_generate_draft(cx)
                }
            }))
            .into_any_element()
        };
        let send_action = (record.draft_state != SupportDraftState::NeedsReview).then(|| {
            support_button(
                "support-send",
                if record.draft_state == SupportDraftState::Sending {
                    i18n::t("Sending…")
                } else {
                    i18n::t("Send")
                },
            )
            .icon(IconName::Send)
            .primary()
            .rounded(px(999.0))
            .disabled(!send_allowed)
            .tooltip(send_hint)
            .on_click(cx.listener(move |this, _, _, cx| {
                if send_allowed {
                    this.support_send_draft(cx)
                }
            }))
            .into_any_element()
        });
        let mut actions = h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .flex_wrap()
            .gap(px(8.0))
            .child(left_action);
        if let Some(send_action) = send_action {
            actions = actions.child(send_action);
        }

        let draft_editor = div()
            .w_full()
            .rounded(px(13.0))
            .border_1()
            .border_color(if editable {
                theme::border()
            } else {
                theme::border_strong()
            })
            .bg(theme::panel())
            .p(px(9.0))
            .child(
                Textarea::new(&self.support_draft_input)
                    .appearance(false)
                    .bordered(false)
                    .disabled(!editable)
                    .w_full(),
            );

        let prompt_preview = if account_prompt.is_empty() {
            i18n::t(DEFAULT_SUPPORT_PROMPT)
        } else {
            account_prompt
        };
        let prompt_card = v_flex()
            .w_full()
            .gap(px(8.0))
            .p(px(10.0))
            .rounded(px(14.0))
            .border_1()
            .border_color(theme::border())
            .bg(theme::panel_soft())
            .child(
                h_flex()
                    .items_center()
                    .gap(px(7.0))
                    .child(
                        Icon::new(IconName::MessageSquareText)
                            .size(px(13.0))
                            .text_color(theme::accent()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .truncate()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::text_soft())
                            .child(i18n::t("Prompt · account default + chat override")),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .rounded(px(10.0))
                    .border_1()
                    .border_color(theme::border())
                    .bg(theme::panel())
                    .px(px(9.0))
                    .py(px(7.0))
                    .child(
                        div()
                            .w_full()
                            .min_w(px(0.0))
                            .line_clamp(4)
                            .text_size(px(11.0))
                            .line_height(relative(1.45))
                            .text_color(theme::muted())
                            .child(prompt_preview),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .rounded(px(10.0))
                    .border_1()
                    .border_color(theme::border())
                    .bg(theme::panel())
                    .px(px(8.0))
                    .py(px(2.0))
                    .child(
                        Input::new(&self.support_prompt_override_input)
                            .appearance(false)
                            .bordered(false)
                            .w_full(),
                    ),
            );

        let header = h_flex()
            .flex_shrink_0()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .px(px(14.0))
            .pt(px(13.0))
            .pb(px(11.0))
            .border_b_1()
            .border_color(theme::border())
            .child(support_card_heading(
                IconName::Sparkles,
                i18n::t("AI draft"),
            ))
            .child(support_badge(
                draft_state_label(record.draft_state),
                draft_tone,
            ));

        let body = v_flex()
            .id("support-draft-body")
            .w_full()
            .flex_1()
            .min_h(px(0.0))
            .overflow_y_scrollbar()
            .p(px(14.0))
            .gap(px(11.0))
            .child(summary)
            .child(draft_editor)
            .when(
                !record.draft_error.is_empty()
                    && record.draft_state != SupportDraftState::NeedsReview
                    && record.draft_state != SupportDraftState::SendFailed,
                |this| {
                    this.child(support_alert_card(
                        IconName::CircleAlert,
                        record.draft_error.clone(),
                        SupportTone::Danger,
                        None,
                    ))
                },
            )
            .when(!editable, |this| {
                this.child(
                    div()
                        .text_size(px(10.5))
                        .line_height(relative(1.4))
                        .text_color(theme::muted())
                        .child(i18n::t(
                            "The draft is locked while the send is in flight.",
                        )),
                )
            })
            .child(actions)
            .child(
                h_flex()
                    .items_start()
                    .gap(px(6.0))
                    .child(
                        Icon::new(IconName::Info)
                            .mt(px(1.0))
                            .size(px(12.0))
                            .flex_shrink_0()
                            .text_color(theme::muted_soft()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .text_size(px(10.5))
                            .line_height(relative(1.45))
                            .text_color(theme::muted())
                            .child(i18n::t(
                                "A 20 s first-token or 120 s overall timeout counts as a failure; nothing retries automatically.",
                            )),
                    ),
            )
            .child(prompt_card);

        support_card()
            .when(layout.single_pane, |this| this.w_full())
            .when(!layout.single_pane, |this| {
                this.w(px(layout.draft_width)).flex_shrink_0()
            })
            .child(header)
            .child(body)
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
    /// Drawers and panels stack in this order; confirmations opened from a
    /// drawer must stay visible above it.
    fn support_overlays(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut layers: Vec<AnyElement> = Vec::new();
        if self.support.rules_open {
            layers.push(self.render_support_rules(cx));
        }
        if self.support.records_open {
            layers.push(self.render_support_records(cx));
        }
        if self.support.config_open {
            layers.push(self.render_support_config(cx));
        }
        if self.support.ai_help_open {
            layers.push(self.render_support_ai_help(cx));
        }
        if let Some(dialog) = self.support.dialog {
            layers.push(self.render_support_dialog(dialog, cx));
        }
        if let Some(ask) = self.support.rules_confirm.clone() {
            layers.push(self.render_support_ask(ask, cx));
        }
        if let Some(group_ids) = self.support.pending_remove_groups.clone() {
            layers.push(self.render_support_remove_groups(group_ids, cx));
        }
        layers
    }

    fn overlay_frame(
        &self,
        id: &'static str,
        title: impl Into<SharedString>,
        width: f32,
        body: AnyElement,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.overlay_frame_with_footer(id, title, width, body, None, cx)
    }

    fn overlay_frame_with_footer(
        &self,
        id: &'static str,
        title: impl Into<SharedString>,
        width: f32,
        body: AnyElement,
        footer: Option<AnyElement>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = cx.theme().colors;
        let title: SharedString = title.into();
        let backdrop_id: SharedString = format!("{id}-backdrop").into();
        let panel_id: SharedString = format!("{id}-panel").into();
        let close_id: SharedString = format!("{id}-close").into();
        let body_id: SharedString = format!("{id}-body").into();
        div()
            .id(backdrop_id)
            .occlude()
            .absolute()
            .size_full()
            .bg(theme::with_alpha(0x000000, 0.52))
            .flex()
            .justify_center()
            .items_center()
            .on_click(cx.listener(|this, _, _, cx| this.support_close_overlay(cx)))
            .child(
                v_flex()
                    .id(panel_id)
                    .occlude()
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .w(px(width))
                    .max_w_full()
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
                            .child(support_button(close_id, i18n::t("Close")).on_click(
                                cx.listener(|this, _, _, cx| this.support_close_overlay(cx)),
                            )),
                    )
                    .child(
                        v_flex()
                            .id(body_id)
                            .flex_1()
                            .min_h(px(0.))
                            .overflow_y_scrollbar()
                            .p_3()
                            .gap_2()
                            .child(body),
                    )
                    .when_some(footer, |this, footer| {
                        this.child(
                            h_flex()
                                .flex_shrink_0()
                                .w_full()
                                .p_3()
                                .gap_2()
                                .border_t_1()
                                .border_color(colors.border)
                                .child(footer),
                        )
                    }),
            )
            .into_any_element()
    }

    fn support_close_overlay(&mut self, cx: &mut Context<Self>) {
        if self.support.pending_remove_groups.is_some() {
            self.support.pending_remove_groups = None;
            cx.notify();
        } else if self.support.rules_confirm.is_some() {
            self.support_cancel_ask(cx);
        } else if self.support.dialog.is_some() {
            self.support_cancel_dialog();
            cx.notify();
        } else if self.support.ai_help_open {
            self.support_close_ai_help();
            cx.notify();
        } else if self.support.config_open {
            self.support_close_config();
            cx.notify();
        } else if self.support.records_open {
            self.support.records_open = false;
            cx.notify();
        } else if self.support.rules_open {
            self.support_close_rules(cx);
        }
    }

    fn render_support_config(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let notice = div()
            .text_xs()
            .text_color(cx.theme().colors.muted_foreground)
            .child(Label::new(i18n::t(
                "Prompts are stored on this device only.",
            )));
        let body = v_flex()
            .gap_2()
            .child(Label::new(i18n::t("Account default prompt")))
            .child(Input::new(&self.support_default_prompt_input))
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().colors.muted_foreground)
                    .child(Label::new(
                        i18n::t("Shared by all support chats; each chat can override it in the draft panel."),
                    )),
            )
            .child(
                support_button("support-config-ai", i18n::t("Open AI settings"))
                    .on_click(cx.listener(|this, _, _, cx| this.support_open_ai_settings(cx))),
            )
            .child(notice)
            .into_any_element();
        self.overlay_frame("support-config", i18n::t("Support prompt"), 540., body, cx)
    }

    fn render_support_ai_help(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let body = v_flex()
            .gap_2()
            .child(Label::new(i18n::t("Unified AI settings")))
            .child(
                div().text_sm().child(Label::new(
                    i18n::t("The model service URL, API key, model list, current model and reasoning effort are all managed in Settings → AI settings."),
                )),
            )
            .child(
                div().text_sm().child(Label::new(
                    i18n::t("Automatic replies, group replies and lead analysis share this account's single AI configuration; the automatic rules need no extra fields."),
                )),
            )
            .child(
                support_button("support-ai-help-open", i18n::t("Open AI settings"))
                    .on_click(cx.listener(|this, _, _, cx| this.support_open_ai_settings(cx))),
            )
            .into_any_element();
        self.overlay_frame(
            "support-ai-help",
            i18n::t("Unified AI settings"),
            480.,
            body,
            cx,
        )
    }

    fn render_support_dialog(
        &mut self,
        dialog: SupportConfirm,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (title, description, confirm_label, _danger) = match dialog {
            SupportConfirm::Unmark => (
                i18n::t("Remove the support mark?"),
                i18n::t(
                    "This chat leaves the AI support workbench. Its mode, draft and prompt override are cleared. The chat history is unchanged.",
                ),
                i18n::t("Remove mark"),
                true,
            ),
            SupportConfirm::ResetRules => (
                i18n::t("Restore default rules?"),
                i18n::t(
                    "The account's automatic rules return to safe defaults: the master switch and every auto-send switch are off, quiet hours stay on. Automatic records are not deleted and this cannot be undone.",
                ),
                i18n::t("Restore defaults"),
                true,
            ),
            SupportConfirm::DiscardRules => (
                i18n::t("Discard unsaved changes?"),
                i18n::t(
                    "The rules changes in the drawer are not saved yet. Discarding loses them; saved rules are untouched.",
                ),
                i18n::t("Discard changes"),
                false,
            ),
            SupportConfirm::ClearRecords => (
                i18n::t("Clear automatic records?"),
                i18n::t(
                    "Every automatic-action record for this account is removed. This cannot be undone.",
                ),
                i18n::t("Clear records"),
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
                        support_button("support-dialog-cancel", i18n::t("Cancel")).on_click(
                            cx.listener(|this, _, _, cx| {
                                this.support_cancel_dialog();
                                cx.notify();
                            }),
                        ),
                    )
                    .child(
                        support_button("support-dialog-confirm", confirm_label).on_click(
                            cx.listener(move |this, _, _, cx| match dialog {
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
                            }),
                        ),
                    ),
            )
            .into_any_element();
        self.overlay_frame("support-dialog", title, 460., body, cx)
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
                        support_button("support-ask-cancel", i18n::t("Cancel"))
                            .on_click(cx.listener(|this, _, _, cx| this.support_cancel_ask(cx))),
                    )
                    .child(
                        support_button("support-ask-accept", i18n::t("I understand, enable"))
                            .on_click(
                                cx.listener(|this, _, _, cx| this.support_accept_ask(false, cx)),
                            ),
                    ),
            )
            .into_any_element();
        self.overlay_frame("support-ask", ask.kind.title(), 460., body, cx)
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
                div().text_sm().child(Label::new(trf!("Remove {} group(s) from the support list?", names.len()))),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().colors.muted_foreground)
                    .child(Label::new(
                        i18n::t("Prompt overrides and @everyone acknowledgements for these groups are cleared."),
                    )),
            )
            .child(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(
                        support_button("support-remove-groups-cancel", i18n::t("Cancel"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.support.pending_remove_groups = None;
                                cx.notify();
                            })),
                    )
                    .child(
                        support_button("support-remove-groups-confirm", i18n::t("Remove"))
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
        self.overlay_frame(
            "support-remove-groups",
            i18n::t("Remove support groups"),
            440.,
            body,
            cx,
        )
    }

    fn render_support_records(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.theme().colors;
        let records = self.support.records.clone();
        let has_records = !records.is_empty();

        const TIME_W: f32 = 62.0;
        const TYPE_W: f32 = 78.0;
        const ACTION_W: f32 = 78.0;
        const RESULT_W: f32 = 74.0;

        let head_cell = |width: Option<f32>, label: &'static str| {
            let cell = div()
                .text_size(px(11.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(colors.muted_foreground)
                .child(Label::new(i18n::t(label)));
            match width {
                Some(width) => cell.w(px(width)).flex_shrink_0(),
                None => cell.flex_1().min_w(px(0.0)),
            }
        };

        let mut body = v_flex().gap_2().child(
            h_flex()
                .justify_between()
                .items_center()
                .flex_wrap()
                .gap_2()
                .child(
                    div()
                        .text_xs()
                        .text_color(colors.muted_foreground)
                        .child(Label::new(trf!(
                            "Latest {} records · time, type, object, action, result and reason",
                            AUTO_RECORD_LIMIT
                        ))),
                )
                .child(
                    support_button("support-records-clear", i18n::t("Clear records"))
                        .disabled(!has_records)
                        .on_click(
                            cx.listener(|this, _, _, cx| this.support_request_clear_records(cx)),
                        ),
                ),
        );

        if !has_records {
            body = body.child(
                div()
                    .text_sm()
                    .text_color(colors.muted_foreground)
                    .child(Label::new(i18n::t("No automatic records yet."))),
            );
            return self.overlay_frame(
                "support-records",
                i18n::t("Automatic records"),
                720.,
                body.into_any_element(),
                cx,
            );
        }

        let header = h_flex()
            .w_full()
            .gap(px(8.0))
            .px(px(9.0))
            .py(px(6.0))
            .bg(theme::panel_soft())
            .border_b_1()
            .border_color(colors.border)
            .child(head_cell(Some(TIME_W), "Time"))
            .child(head_cell(Some(TYPE_W), "Type"))
            .child(head_cell(None, "Object"))
            .child(head_cell(Some(ACTION_W), "Action"))
            .child(head_cell(Some(RESULT_W), "Result"))
            .child(head_cell(None, "Reason"));

        let total = records.len();
        let rows = records.into_iter().enumerate().map(move |(index, record)| {
            let object = if record.object_name.trim().is_empty() {
                record.object_id.clone().unwrap_or_else(|| "—".into())
            } else {
                record.object_name.clone()
            };
            h_flex()
                .id(SharedString::from(format!("support-record-{index}")))
                .w_full()
                .items_start()
                .gap(px(8.0))
                .px(px(9.0))
                .py(px(7.0))
                .when(index + 1 < total, |this| {
                    this.border_b_1().border_color(colors.border)
                })
                .child(
                    div()
                        .w(px(TIME_W))
                        .flex_shrink_0()
                        .text_xs()
                        .text_color(colors.muted_foreground)
                        .child(Label::new(format_record_time(record.at))),
                )
                .child(
                    div()
                        .w(px(TYPE_W))
                        .flex_shrink_0()
                        .text_xs()
                        .text_color(theme::text_soft())
                        .child(Label::new(record_type_label(&record.kind))),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .text_xs()
                        .text_color(theme::text_soft())
                        .child(Label::new(object)),
                )
                .child(
                    div()
                        .w(px(ACTION_W))
                        .flex_shrink_0()
                        .text_xs()
                        .text_color(theme::text_soft())
                        .child(Label::new(record_action_label(&record.action))),
                )
                .child(div().w(px(RESULT_W)).flex_shrink_0().child(support_badge(
                    record_result_label(&record.result),
                    record_result_tone(&record.result),
                )))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .text_xs()
                        .text_color(colors.muted_foreground)
                        .child(Label::new(record_reason_label(&record.reason))),
                )
        });

        body = body.child(
            v_flex()
                .w_full()
                .rounded_md()
                .border_1()
                .border_color(colors.border)
                .overflow_hidden()
                .child(header)
                .children(rows),
        );
        self.overlay_frame(
            "support-records",
            i18n::t("Automatic records"),
            720.,
            body.into_any_element(),
            cx,
        )
    }

    fn render_support_rules(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.theme().colors;
        let Some(draft) = self.support.draft_rules.clone() else {
            let body = v_flex()
                .gap_2()
                .child(Label::new(i18n::t(
                    "Could not read the local automatic rules.",
                )))
                .into_any_element();
            return self.overlay_frame("support-rules", i18n::t("Automatic rules"), 820., body, cx);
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
                            .child(div().text_sm().child(Label::new(i18n::t("Automatic takeover"))))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(colors.muted_foreground)
                                    .child(Label::new(if master_on {
                                        i18n::t("Automatic takeover is on; only messages that arrive after it are handled.")
                                    } else {
                                        i18n::t("Automatic takeover is paused; rules are saved but inactive.")
                                    })),
                            ),
                    )
                    .child(
                        support_button("support-master-toggle", if master_on { i18n::t("Pause takeover") } else { i18n::t("Enable takeover") })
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
                        .text_color(theme::success_text())
                        .child(Label::new(notice)),
                )
            })
            .when_some(self.support.rules_friend_guard.clone(), |this, guard| {
                this.child(
                    div()
                        .text_xs()
                        .text_color(theme::warning_text())
                        .child(Label::new(guard)),
                )
            })
            .when_some(self.support.rules_category_guard.clone(), |this, guard| {
                this.child(
                    div()
                        .text_xs()
                        .text_color(theme::warning_text())
                        .child(Label::new(guard)),
                )
            });

        body = body.child(self.render_support_rules_section_a(&draft, configured, cx));
        body = body.child(self.render_support_rules_section_b(&draft, cx));
        body = body.child(self.render_support_rules_section_c(&draft, configured, cx));
        body = body.child(self.render_support_rules_section_d(&draft, configured, cx));

        // Lead card for the selected conversation (D1–D7).
        let lead_section = self.render_support_lead_section(&draft, cx);
        body = body.child(lead_section);

        // Footer actions stay pinned below the scrolling rule sections.
        let dirty = self.support_rules_dirty();
        let footer = h_flex()
            .w_full()
            .justify_between()
            .items_center()
            .gap_2()
            .child(
                h_flex()
                    .gap_1()
                    .child(
                        support_button("support-rules-reset", i18n::t("Restore defaults"))
                            .on_click(
                                cx.listener(|this, _, _, cx| this.support_request_reset_rules(cx)),
                            ),
                    )
                    .child(
                        support_button("support-rules-records", i18n::t("Records"))
                            .on_click(cx.listener(|this, _, _, cx| this.support_open_records(cx))),
                    ),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        support_button(
                            "support-rules-save",
                            if self.support_save_blocked() {
                                i18n::t("Fill required messages first")
                            } else if dirty {
                                i18n::t("Save rules")
                            } else {
                                i18n::t("Saved")
                            },
                        )
                        .disabled(!dirty || self.support_save_blocked())
                        .on_click(cx.listener(|this, _, _, cx| this.support_save_rules(cx))),
                    )
                    .child(
                        support_button("support-rules-footer-close", i18n::t("Close"))
                            .on_click(cx.listener(|this, _, _, cx| this.support_close_rules(cx))),
                    ),
            )
            .into_any_element();

        self.overlay_frame_with_footer(
            "support-rules",
            i18n::t("Automatic rules"),
            860.,
            body.into_any_element(),
            Some(footer),
            cx,
        )
    }

    fn render_support_rules_section_a(
        &mut self,
        draft: &SupportRules,
        configured: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = cx.theme().colors;
        support_rules_section(
            i18n::t("Automatic replies · Direct chats"),
            i18n::t("Handles only new text messages that arrive after it was turned on, in support-marked AI-mode direct chats; images and voice stay with a human."),
            colors,
        )
        .child(
            h_flex()
                .gap_2()
                .child(
                    support_button("support-a1-toggle", if draft.a1 {
                            i18n::t("• Automatic reply on")
                        } else {
                            i18n::t("Automatic reply off")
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
                            .text_color(theme::warning_text())
                            .child(Label::new(i18n::t("The AI service is not configured, so this automatic send cannot be enabled."))),
                    )
                }),
        )
        .child(
            h_flex()
                .gap_1()
                .flex_wrap()
                .children(
                    [
                        (SupportReplyTiming::Immediate, i18n::t("Immediately")),
                        (SupportReplyTiming::Silent8, i18n::t("8 s of silence")),
                        (SupportReplyTiming::Silent20, i18n::t("20 s of silence")),
                        (SupportReplyTiming::Fixed30, i18n::t("Fixed 30 s delay")),
                    ]
                    .into_iter()
                    .map(|(timing, label)| {
                        let active = draft.a2 == timing;
                        support_button(SharedString::from(format!(
                            "support-a2-{}",
                            timing_label(timing)
                        )), if active {
                            trf!("• {}", label)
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
                    support_button("support-a3-toggle", if draft.a3.enabled {
                            i18n::t("• First-contact welcome on")
                        } else {
                            i18n::t("First-contact welcome off")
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
                        i18n::t("The message is empty; type one or pick a preset.")
                    } else {
                        i18n::t("The exact sentence below is sent automatically on first contact.")
                    })),
                )
                .children(
                    SUPPORT_A3_TEMPLATES
                        .iter()
                        .enumerate()
                        .map(|(index, preset)| {
                            support_button(SharedString::from(format!("support-a3-preset-{index}")), trf!("Preset {}", index + 1))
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
                    support_button("support-a3-custom", i18n::t("Custom message"))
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
                        .child(Label::new(i18n::t("Hand-to-agent keywords"))),
                )
                .children(draft.a4.iter().map(|word| {
                    let word_for_click = word.clone();
                    support_button(SharedString::from(format!("support-a4-{word}")), format!("{word} ×"))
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
                            theme::warning_text()
                        } else {
                            colors.muted_foreground
                        })
                        .child(Label::new(if draft.a4.is_empty() {
                            i18n::t("All keywords were deleted; no message is handed over by keyword.")
                        } else {
                            i18n::t("A hit stops the automatic reply and hands the chat to an agent.")
                        })),
                )
                .when(draft.a4.is_empty(), |this| {
                    this.child(
                        support_button("support-a4-restore", i18n::t("Restore built-in keywords"))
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
                            i18n::t("Retry once, then an agent"),
                        ),
                        (SupportFailoverAction::Human, i18n::t("Go straight to an agent")),
                        (SupportFailoverAction::Fallback, i18n::t("Send the fallback message")),
                    ]
                    .into_iter()
                    .map(|(action, label)| {
                        let active = draft.a5 == action;
                        support_button(SharedString::from(format!(
                            "support-a5-{}",
                            failover_label(action)
                        )), if active {
                            trf!("• {}", label)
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
                        .child(Label::new(i18n::t("Fallback message"))),
                )
                .child(
                    support_button("support-a6-custom", i18n::t("Custom fallback"))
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
                            support_button(SharedString::from(format!("support-a6-preset-{index}")), trf!("Preset {}", index + 1))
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
                            support_button(SharedString::from(format!("support-a7-{limit}")), if draft.a7 == Some(limit) {
                                    trf!("• {}", label)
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
                    support_button("support-a7-unlimited", if draft.a7.is_none() {
                            i18n::t("• Unlimited")
                        } else {
                            i18n::t("Unlimited")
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
                    support_button("support-a8-toggle", if draft.a8.enabled {
                            i18n::t("• Reply only during work hours")
                        } else {
                            i18n::t("Reply only during work hours")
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
                    support_button("support-a9-toggle", if draft.a9.enabled {
                            i18n::t("• Quiet hours on")
                        } else {
                            i18n::t("Quiet hours off")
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
                        .child(Label::new(i18n::t("Per-chat limit (last 60 min)"))),
                )
                .children([5u32, 10, 20].into_iter().map(|limit| {
                    support_button(SharedString::from(format!("support-a10-{limit}")), if draft.a10 == Some(limit) {
                            trf!("• {}", limit)
                        } else {
                            limit.to_string()
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.support_patch_rules(|rules| rules.a10 = Some(limit));
                            cx.notify();
                        }))
                }))
                .child(
                    support_button("support-a10-unlimited", if draft.a10.is_none() {
                            i18n::t("• Unlimited")
                        } else {
                            i18n::t("Unlimited")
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
                        .child(Label::new(i18n::t("Per-customer limit (last 24 h)"))),
                )
                .children([10u32, 30, 50].into_iter().map(|limit| {
                    support_button(SharedString::from(format!("support-a11-{limit}")), if draft.a11 == Some(limit) {
                            trf!("• {}", limit)
                        } else {
                            limit.to_string()
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.support_patch_rules(|rules| rules.a11 = Some(limit));
                            cx.notify();
                        }))
                }))
                .child(
                    support_button("support-a11-unlimited", if draft.a11.is_none() {
                            i18n::t("• Unlimited")
                        } else {
                            i18n::t("Unlimited")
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
                    support_button("support-a12-toggle", if draft.a12.enabled {
                            i18n::t("• Pause after a human speaks")
                        } else {
                            i18n::t("Pause after a human speaks")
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
                        (SupportPause::Minutes(5), i18n::t("5 minutes")),
                        (SupportPause::Minutes(15), i18n::t("15 minutes")),
                        (SupportPause::Minutes(30), i18n::t("30 minutes")),
                        (SupportPause::Manual, i18n::t("Until manually resumed")),
                    ]
                    .into_iter()
                    .map(|(pause, label)| {
                        let active = draft.a12.pause == pause;
                        support_button(SharedString::from(format!(
                            "support-a12-{}",
                            pause_label(&pause)
                        )), if active {
                            trf!("• {}", label)
                        } else {
                            label.to_owned()
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.support_patch_rules(|rules| rules.a12.pause = pause.clone());
                            cx.notify();
                        }))
                    }),
                ),
        )
        .into_any_element()
    }

    fn render_support_rules_section_b(
        &mut self,
        draft: &SupportRules,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = cx.theme().colors;
        support_rules_section(
            i18n::t("Friend requests · Auto-accept"),
            i18n::t("Only requests that arrive after it is on are handled; the rest stay on the request page for a human, never auto-declined or deleted."),
            colors,
        )
        .child(
            div()
                .text_xs()
                .text_color(colors.muted_foreground)
                .child(Label::new(
                    i18n::t("Off by default; enabling it first requires confirming the risk and accepting the current source scope."),
                )),
        )
        .child(
            h_flex()
                .gap_2()
                .flex_wrap()
                .child(
                    support_button("support-b1-toggle", if draft.b1 {
                            i18n::t("• Auto-accept friend requests on")
                        } else {
                            i18n::t("Auto-accept friend requests off")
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
                                    i18n::t("First confirm and tick “All sources (source detection pending)”."),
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
                    support_button("support-b2-toggle", if draft.b2 {
                            i18n::t("• All sources (source detection pending)")
                        } else {
                            i18n::t("All sources (source detection pending)")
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
                .child(Label::new(i18n::t(
                    "This version cannot read a request's source, so it cannot filter by WeChat ID, phone number, group, card or QR code; either accept all sources or leave auto-accept off.",
                ))),
        )
        .child(
            h_flex()
                .gap_2()
                .flex_wrap()
                .child(
                    div()
                        .text_xs()
                        .text_color(colors.muted_foreground)
                        .child(Label::new(i18n::t("Accept keywords (comma separated, empty = all)"))),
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
                        .child(Label::new(i18n::t("Blocklist keywords (comma separated)"))),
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
                            support_button(SharedString::from(format!("support-b4-{word}")), format!("+ {word}"))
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
                    support_button("support-b5-toggle", if draft.b5.enabled {
                            i18n::t("• Welcome after accepting on")
                        } else {
                            i18n::t("Welcome after accepting off")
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
                            support_button(SharedString::from(format!("support-b5-preset-{index}")), trf!("Preset {}", index + 1))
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
                    support_button("support-b5-custom", i18n::t("Custom message"))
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
                    support_button(SharedString::from(format!("support-b6-{limit}")), if draft.b6 == limit {
                            trf!("• B6 {}/h", limit)
                        } else {
                            trf!("B6 {}/h", limit)
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.support_patch_rules(|rules| rules.b6 = limit);
                            cx.notify();
                        }))
                }))
                .children([10u32, 20].into_iter().map(|limit| {
                    support_button(SharedString::from(format!("support-b7-{limit}")), if draft.b7 == limit {
                            trf!("• B7 {}/day", limit)
                        } else {
                            trf!("B7 {}/day", limit)
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.support_patch_rules(|rules| rules.b7 = limit);
                            cx.notify();
                        }))
                }))
                .children(
                    [
                        (SupportFriendLimitAction::Stop, i18n::t("Stop and warn")),
                        (SupportFriendLimitAction::RecordOnly, i18n::t("Record only, no action")),
                    ]
                    .into_iter()
                    .map(|(action, label)| {
                        let active = draft.b8 == action;
                        support_button(SharedString::from(format!(
                            "support-b8-{}",
                            friend_limit_label(action)
                        )), if active {
                            trf!("• {}", label)
                        } else {
                            label.to_owned()
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.support_patch_rules(|rules| rules.b8 = action);
                            cx.notify();
                        }))
                    }),
                ),
        )
        .into_any_element()
    }

    fn render_support_rules_section_c(
        &mut self,
        draft: &SupportRules,
        configured: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = cx.theme().colors;
        support_rules_section(
            i18n::t("Groups · @ automatic replies"),
            i18n::t("Replies only to @-mentioned text messages in support groups; group prompts reuse the support prompt's conversation override, adding no third tier."),
            colors,
        )
        .child(
            h_flex()
                .gap_2()
                .flex_wrap()
                .child(
                    support_button("support-c1-toggle", if draft.c1 {
                            i18n::t("• Group @ replies on")
                        } else {
                            i18n::t("Group @ replies off")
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
                    support_button("support-c3-self", if draft.c3 == SupportGroupScope::MentionsSelf {
                            i18n::t("• @ me only")
                        } else {
                            i18n::t("@ me only")
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.support_patch_rules(|rules| {
                                rules.c3 = SupportGroupScope::MentionsSelf
                            });
                            cx.notify();
                        })),
                )
                .child(
                    support_button("support-c3-all", if draft.c3 == SupportGroupScope::MentionsSelfOrAll {
                            i18n::t("• @ me or @ everyone")
                        } else {
                            i18n::t("@ me or @ everyone")
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            let Some(previous) = this
                                .support
                                .draft_rules
                                .as_ref()
                                .map(|rules| rules.c3)
                            else {
                                return;
                            };
                            if previous == SupportGroupScope::MentionsSelfOrAll {
                                return;
                            }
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
                                    revert: Some(PendingApply::GroupScope(previous)),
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
                    support_button("support-c4-toggle", if draft.c4 {
                            i18n::t("• @ the asker when replying")
                        } else {
                            i18n::t("@ the asker when replying")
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
                    support_button("support-c6-toggle", if draft.c6.enabled {
                            i18n::t("• Same-asker dedup on")
                        } else {
                            i18n::t("Same-asker dedup off")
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
                    support_button(SharedString::from(format!("support-c6-{window}")), if draft.c6.window == window {
                            trf!("• {} min", window)
                        } else {
                            trf!("{} min", window)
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
                    support_button("support-c7-toggle", if draft.c7.enabled {
                            i18n::t("• Pause after a human speaks in a group")
                        } else {
                            i18n::t("Pause after a human speaks in a group")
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
                        (SupportPause::Minutes(5), i18n::t("5 minutes")),
                        (SupportPause::Minutes(15), i18n::t("15 minutes")),
                        (SupportPause::Minutes(30), i18n::t("30 minutes")),
                        (SupportPause::Manual, i18n::t("Until manually resumed")),
                    ]
                    .into_iter()
                    .map(|(pause, label)| {
                        let active = draft.c7.pause == pause;
                        support_button(SharedString::from(format!(
                            "support-c7-{}",
                            pause_label(&pause)
                        )), if active {
                            trf!("• {}", label)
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
                    support_button(SharedString::from(format!("support-c8-{limit}")), if draft.c8 == limit {
                            trf!("• C8 {}/h", limit)
                        } else {
                            trf!("C8 {}/h", limit)
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.support_patch_rules(|rules| rules.c8 = limit);
                            cx.notify();
                        }))
                }))
                .children([10u32, 20, 50].into_iter().map(|limit| {
                    support_button(SharedString::from(format!("support-c9-{limit}")), if draft.c9 == limit {
                            trf!("• C9 {}/h", limit)
                        } else {
                            trf!("C9 {}/h", limit)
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
                    support_button("support-groups-toggle", if self.support.group_list_open {
                            i18n::t("Hide group list")
                        } else {
                            i18n::t("Add support groups")
                        })
                        .on_click(cx.listener(|this, _, _, cx| this.support_toggle_group_list(cx))),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(colors.muted_foreground)
                        .child(Label::new(i18n::t("The support list only stores groups already recorded; the rules never read or rewrite your group list."))),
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
                                                    support_button(SharedString::from(format!(
                                                        "support-group-on-{}",
                                                        row.id
                                                    )), if row.mode == SupportThreadOverride::On {
                                                        i18n::t("• Force on")
                                                    } else {
                                                        i18n::t("Force on")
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
                                                    support_button(SharedString::from(format!(
                                                        "support-group-off-{}",
                                                        row.id
                                                    )), if row.mode == SupportThreadOverride::Off {
                                                        i18n::t("• Force off")
                                                    } else {
                                                        i18n::t("Force off")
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
                                                support_button(SharedString::from(format!(
                                                    "support-group-remove-{}",
                                                    row.id
                                                )), i18n::t("Remove"))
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
                                            .child(Label::new(i18n::t("Response scope"))),
                                    )
                                    .children([
                                        (SupportGroupRange::Follow, i18n::t("Follow account default")),
                                        (SupportGroupRange::MentionsSelf, i18n::t("@ me only")),
                                        (SupportGroupRange::MentionsSelfOrAll, i18n::t("@ me or @ everyone")),
                                    ]
                                    .into_iter()
                                    .map(|(range, label)| {
                                        let active = row.range == range;
                                        let row_id = row_id.clone();
                                        support_button(SharedString::from(format!(
                                            "support-group-range-{}-{}",
                                            row.id,
                                            range_label(range)
                                        )), if active {
                                            trf!("• {}", label)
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
                                support_button(SharedString::from(format!(
                                    "support-group-prompt-{}",
                                    row.id
                                )), if row.prompt.trim().is_empty() {
                                    i18n::t("Edit group prompt")
                                } else {
                                    i18n::t("Group prompt set")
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
                                        .text_color(theme::warning_text())
                                        .child(Label::new(
                                            i18n::t("This group is unavailable and will not trigger automatic replies."),
                                        )),
                                )
                            })
                    })),
            )
        })
        .into_any_element()
    }

    fn render_support_rules_section_d(
        &mut self,
        draft: &SupportRules,
        configured: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = cx.theme().colors;
        support_rules_section(
            i18n::t("Lead analysis · Conversation profile"),
            i18n::t("One lead card per support chat, using only that chat's recent messages; leads change no chat state and send nothing."),
            colors,
        )
        .child(
            h_flex()
                .gap_2()
                .flex_wrap()
                .child(
                    support_button("support-d8-toggle", if draft.d8 {
                            i18n::t("• Automatic lead analysis on")
                        } else {
                            i18n::t("Automatic lead analysis off")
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
                                    i18n::t("Automatic lead analysis increases AI calls for this account."),
                                );
                            }
                            cx.notify();
                        })),
                )
                .child(
                    support_button("support-d9-first", if draft.d9.first {
                            i18n::t("• After the first exchange")
                        } else {
                            i18n::t("After the first exchange")
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.support_patch_rules(|rules| {
                                rules.d9.first = !rules.d9.first;
                            });
                            cx.notify();
                        })),
                )
                .child(
                    support_button("support-d9-every", if draft.d9.every {
                            i18n::t("• Every 10 customer messages")
                        } else {
                            i18n::t("Every 10 customer messages")
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.support_patch_rules(|rules| {
                                rules.d9.every = !rules.d9.every;
                            });
                            cx.notify();
                        })),
                )
                .child(
                    support_button("support-d9-manual", if draft.d9.manual {
                            i18n::t("• Manual only")
                        } else {
                            i18n::t("Manual only")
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
        )
        .into_any_element()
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
                list = list.child(Label::new(i18n::t("Loading groups…")));
            }
            GroupPhase::Error => {
                list = list.child(
                    div()
                        .text_xs()
                        .text_color(theme::danger_text())
                        .child(Label::new(
                            self.support
                                .group_failure
                                .clone()
                                .unwrap_or_else(|| i18n::t("Could not load groups")),
                        )),
                );
            }
            GroupPhase::Ready => {
                if self.support.group_items.is_empty() {
                    list = list.child(
                        div()
                            .text_xs()
                            .text_color(colors.muted_foreground)
                            .child(Label::new(i18n::t("No support groups yet"))),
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
            let loading = detail
                .as_ref()
                .is_some_and(|state| state.status == "loading");
            let mut row = v_flex()
                .id(SharedString::from(format!(
                    "support-group-item-{room_id}"
                )))
                .gap_2()
                .p_1()
                .rounded_md()
                .child(
                    h_flex()
                        .justify_between()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .child(Label::new(name.clone())),
                        )
                        .child(
                            h_flex()
                                .flex_shrink_0()
                                .gap_1()
                        .child(
                            support_button(
                                SharedString::from(format!("support-group-read-{}", room_id)),
                                if loading {
                                    i18n::t("Reading…")
                                } else {
                                    match &detail {
                                        Some(state) if state.status == "ready" => {
                                            i18n::t("Reload profile")
                                        }
                                        _ => i18n::t("Read profile"),
                                    }
                                },
                            )
                            .disabled(loading)
                            .on_click(cx.listener({
                                let room_id = room_id.clone();
                                move |this, _, _, cx| {
                                    this.support_read_group_detail(room_id.clone(), cx)
                                }
                            })),
                        )
                        .when(!is_saved, |this| {
                            this.child(
                                support_button(
                                    SharedString::from(format!("support-group-add-{}", room_id)),
                                    i18n::t("Add"),
                                )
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
                        .when(is_saved, |this| this.child(Label::new(i18n::t("In list")))),
                        ),
                );
            if let Some(state) = &detail {
                match state.status {
                    "loading" => {
                        row = row.child(
                            div()
                                .text_xs()
                                .text_color(colors.muted_foreground)
                                .child(Label::new(i18n::t("Reading group info…"))),
                        );
                    }
                    "ready" if state.is_in_group == Some(false) => {
                        row = row.child(
                            div()
                                .text_xs()
                                .text_color(theme::danger_text())
                                .child(Label::new(i18n::t(
                                    "You have left this group, so it will not trigger automatic replies.",
                                ))),
                        );
                    }
                    "ready" if state.can_mention_all == Some(false) => {
                        row = row.child(
                            div()
                                .text_xs()
                                .text_color(theme::warning_text())
                                .child(Label::new(i18n::t(
                                    "You are not the group owner or an admin, so @ everyone is unavailable.",
                                ))),
                        );
                    }
                    "error" => {
                        row = row.child(
                            div()
                                .text_xs()
                                .text_color(theme::danger_text())
                                .child(Label::new(i18n::t("Could not read group info."))),
                        );
                    }
                    _ => {}
                }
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
    /// Compact chat-header chip matching the web `SupportMarkButton`: shows
    /// "Mark as support" or "Remove mark" for the active eligible direct chat.
    pub(super) fn render_support_mark_bar(
        &mut self,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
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
            if compact {
                self.icon_button(
                    "support-mark-remove-compact",
                    IconName::Headset,
                    i18n::t("Remove mark"),
                )
                .size(px(28.0))
                .text_color(theme::danger_text())
                .on_click(cx.listener(move |this, _, _, cx| this.support_unmark_active_thread(cx)))
            } else {
                support_button("support-mark-remove", i18n::t("Remove mark"))
                    .outline()
                    .icon(IconName::Headset)
                    .text_color(theme::danger_text())
                    .border_color(theme::border_strong())
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.support_unmark_active_thread(cx)),
                    )
            }
        } else {
            if compact {
                self.icon_button(
                    "support-mark-add-compact",
                    IconName::Headset,
                    i18n::t("Mark as support"),
                )
                .size(px(28.0))
                .text_color(theme::muted())
                .on_click(cx.listener(|this, _, _, cx| this.support_mark_active_thread(cx)))
            } else {
                support_button("support-mark-add", i18n::t("Mark as support"))
                    .outline()
                    .icon(IconName::Headset)
                    .text_color(colors.muted_foreground)
                    .on_click(cx.listener(|this, _, _, cx| this.support_mark_active_thread(cx)))
            }
        };
        Some(button.into_any_element())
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
                        .child(Label::new(i18n::t("Select a support chat first"))),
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
                .child(Label::new(i18n::t("Intent"))),
        );
        for (intent, label) in intent_choices {
            let label = i18n::t(label);
            let active = lead.intent == intent;
            tie_intent = tie_intent.child(
                support_button(
                    SharedString::from(format!("support-lead-intent-{label}")),
                    if active {
                        trf!("• {}", label)
                    } else {
                        label.to_owned()
                    },
                )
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
                .child(Label::new(i18n::t("Need categories"))),
        );
        for (code, label) in LEAD_CATEGORY_TEXT {
            let active = is_selected(code);
            let code_owned = code.to_owned();
            let label = i18n::t(label);
            tie_categories = tie_categories.child(
                support_button(
                    SharedString::from(format!("support-lead-cat-{code}")),
                    if active {
                        trf!("• {}", label)
                    } else {
                        label.clone()
                    },
                )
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
                .child(Label::new(i18n::t("Budget"))),
        );
        for (budget, label) in budget_choices {
            let active = lead.budget == budget;
            let label = i18n::t(label);
            tie_budget = tie_budget.child(
                support_button(
                    SharedString::from(format!("support-lead-budget-{label}")),
                    if active {
                        trf!("• {}", label)
                    } else {
                        label.clone()
                    },
                )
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
                .child(Label::new(i18n::t("Next step"))),
        );
        for (step, label) in next_step_choices {
            let active = lead.next_step == step;
            let label = i18n::t(label);
            tie_next = tie_next.child(
                support_button(
                    SharedString::from(format!("support-lead-next-{label}")),
                    if active {
                        trf!("• {}", label)
                    } else {
                        label.clone()
                    },
                )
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
                .child(Label::new(i18n::t("Lead status"))),
        );
        for (status, label) in status_choices {
            let active = lead.status == status;
            let label = i18n::t(label);
            tie_status = tie_status.child(
                support_button(
                    SharedString::from(format!("support-lead-status-{label}")),
                    if active {
                        trf!("• {}", label)
                    } else {
                        label.clone()
                    },
                )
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
                    .child(Label::new(trf!("Lead card · {}", thread_name))),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(colors.muted_foreground)
                    .child(Label::new(
                        i18n::t("D1–D7 belong to the current chat and are stored per conversation (threadId), separate from the account rule document."),
                    )),
            )
            .child(tie_intent)
            .child(tie_categories)
            .child(
                h_flex().gap_2().child(Input::new(&self.support_rules_category_input)).child(
                    support_button("support-lead-add-category", "+").on_click(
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
                    .child(div().text_xs().text_color(colors.muted_foreground).child(Label::new(i18n::t("Contact (masked)"))))
                    .child(Input::new(&self.support_lead_contact_input)),
            )
            .child(
                h_flex().gap_2()
                    .child(div().text_xs().text_color(colors.muted_foreground).child(Label::new(i18n::t("Summary"))))
                    .child(Input::new(&self.support_lead_summary_input)),
            )
            .child(tie_next)
            .child(tie_status)
            .child(
                div()
                    .text_xs()
                    .text_color(colors.muted_foreground)
                    .child(Label::new(
                        i18n::t("Every AI judgement can be edited by hand, and contacts show masked values only."),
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

#[cfg(test)]
mod tests {
    use super::SupportLayout;

    #[test]
    fn support_layout_keeps_chat_width_at_every_three_column_breakpoint() {
        for width in [860.0, 940.0, 1040.0, 1180.0, 1320.0, 1600.0, 1920.0] {
            let layout = SupportLayout::for_workspace(width);
            assert!(!layout.single_pane, "width={width}");
            let chat_width = layout.chat_width(width);
            assert!(chat_width >= 330.0, "width={width}, chat={chat_width}");
        }
    }

    #[test]
    fn support_layout_switches_to_single_pane_for_narrow_windows() {
        let layout = SupportLayout::for_workspace(580.0);
        assert!(layout.single_pane);
        assert_eq!(layout.chat_width(580.0), 556.0);

        let wider = SupportLayout::for_workspace(940.0);
        assert!(!wider.single_pane);
        assert!(wider.queue_width < 288.0);
        assert!(wider.draft_width < 348.0);
    }

    #[test]
    fn support_layout_grows_side_columns_with_available_space() {
        let compact = SupportLayout::for_workspace(940.0);
        let wide = SupportLayout::for_workspace(1600.0);
        assert_eq!(wide.queue_width, 288.0);
        assert_eq!(wide.draft_width, 348.0);
        assert!(compact.queue_width < wide.queue_width);
        assert!(compact.draft_width < wide.draft_width);
        assert!(wide.padding > compact.padding);
    }
}
