//! AI support workbench thread state, draft state machine and prompt context.
//!
//! Mirrors the browser frontend's `support.ts`: per-account workbench records
//! (`state.json`), derived statuses, the draft state machine and the prompt
//! window builder used for AI draft generation and automatic replies.

use super::store::{STATE_FILE, SupportStore, now_millis};
use crate::models::{AccountSummary, Message, Thread};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

pub const SUPPORT_ACCOUNT_VERSION: u32 = 1;

/// Request ceilings for draft generation.
pub const SUPPORT_FIRST_TOKEN_TIMEOUT_MS: u64 = 20_000;
pub const SUPPORT_TOTAL_TIMEOUT_MS: u64 = 120_000;

/// Context window defaults (newest messages within 20 entries / 8000 chars).
pub const SUPPORT_CONTEXT_MAX_MESSAGES: usize = 20;
pub const SUPPORT_CONTEXT_MAX_CHARS: usize = 8000;

/// Built-in fallback when neither the account nor the thread sets a prompt.
pub const DEFAULT_SUPPORT_PROMPT: &str = "You are a patient, professional WeChat customer support assistant. Answer the customer's questions in clear, courteous Chinese based on the conversation history. Do not invent uncertain information; say that the case will be handed to a human when needed. Output only the reply text to send to the customer.";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SupportMode {
    #[default]
    Ai,
    Human,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DraftFailure {
    #[serde(rename = "")]
    #[default]
    None,
    Timeout,
    Generation,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SupportDraftState {
    #[default]
    Idle,
    Streaming,
    Ready,
    Stopped,
    Failed,
    Sending,
    SendFailed,
    Sent,
    NeedsReview,
    Cancelled,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SupportThreadRecord {
    #[serde(default)]
    pub marked: bool,
    #[serde(default)]
    pub mode: SupportMode,
    #[serde(default)]
    pub pending_since: Option<i64>,
    #[serde(default)]
    pub last_seen_message_id: Option<String>,
    #[serde(default)]
    pub prompt_override: Option<String>,
    #[serde(default)]
    pub draft: String,
    #[serde(default)]
    pub draft_state: SupportDraftState,
    #[serde(default)]
    pub draft_error: String,
    #[serde(default)]
    pub draft_failure: DraftFailure,
    #[serde(default)]
    pub updated_at: i64,
}

impl Default for SupportThreadRecord {
    fn default() -> Self {
        Self {
            marked: false,
            mode: SupportMode::Ai,
            pending_since: None,
            last_seen_message_id: None,
            prompt_override: None,
            draft: String::new(),
            draft_state: SupportDraftState::Idle,
            draft_error: String::new(),
            draft_failure: DraftFailure::None,
            updated_at: 0,
        }
    }
}

impl SupportThreadRecord {
    /// Merge a partial patch in place; `updated_at` bumps unless pinned.
    pub fn patch(&mut self, patch: ThreadPatch) {
        if let Some(marked) = patch.marked {
            self.marked = marked;
        }
        if let Some(mode) = patch.mode {
            self.mode = mode;
        }
        if let Some(pending_since) = patch.pending_since {
            self.pending_since = pending_since;
        }
        if let Some(last_seen_message_id) = patch.last_seen_message_id {
            self.last_seen_message_id = last_seen_message_id;
        }
        if let Some(prompt_override) = patch.prompt_override {
            self.prompt_override = prompt_override.filter(|value| !value.trim().is_empty());
        }
        if let Some(draft) = patch.draft {
            self.draft = draft;
        }
        if let Some(draft_state) = patch.draft_state {
            self.draft_state = draft_state;
        }
        if let Some(draft_error) = patch.draft_error {
            self.draft_error = draft_error;
        }
        if let Some(draft_failure) = patch.draft_failure {
            self.draft_failure = draft_failure;
        }
        self.updated_at = patch.updated_at.unwrap_or_else(now_millis);
    }
}

/// Fields the state machine and UI may change on one thread record.
#[derive(Clone, Debug, Default)]
pub struct ThreadPatch {
    pub marked: Option<bool>,
    pub mode: Option<SupportMode>,
    pub pending_since: Option<Option<i64>>,
    pub last_seen_message_id: Option<Option<String>>,
    pub prompt_override: Option<Option<String>>,
    pub draft: Option<String>,
    pub draft_state: Option<SupportDraftState>,
    pub draft_error: Option<String>,
    pub draft_failure: Option<DraftFailure>,
    pub updated_at: Option<i64>,
}

impl ThreadPatch {
    pub fn from_record(record: &SupportThreadRecord) -> Self {
        Self {
            marked: Some(record.marked),
            mode: Some(record.mode),
            pending_since: Some(record.pending_since),
            last_seen_message_id: Some(record.last_seen_message_id.clone()),
            prompt_override: Some(record.prompt_override.clone()),
            draft: Some(record.draft.clone()),
            draft_state: Some(record.draft_state),
            draft_error: Some(record.draft_error.clone()),
            draft_failure: Some(record.draft_failure),
            updated_at: Some(record.updated_at),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SupportAccountRecord {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default)]
    pub default_prompt: String,
    #[serde(default)]
    pub threads: BTreeMap<String, SupportThreadRecord>,
}

fn default_version() -> u32 {
    SUPPORT_ACCOUNT_VERSION
}

impl Default for SupportAccountRecord {
    fn default() -> Self {
        Self {
            version: SUPPORT_ACCOUNT_VERSION,
            default_prompt: String::new(),
            threads: BTreeMap::new(),
        }
    }
}

/// Status derived from a marked thread record; unmarked threads have none.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SupportStatus {
    Pending,
    Ai,
    Human,
}

/// The fields of the daemon AI config that decide whether drafting is possible.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SupportAiConfigFields {
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(default)]
    pub key_configured: Option<bool>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub models: Option<Vec<String>>,
}

/// AI is configured only when a base URL is set, a key is stored and at least
/// one model is selected or listed.
pub fn ai_configured(config: Option<&SupportAiConfigFields>) -> bool {
    let Some(config) = config else {
        return false;
    };
    let has_model = config
        .model
        .as_deref()
        .is_some_and(|model| !model.is_empty())
        || config
            .models
            .as_ref()
            .and_then(|models| models.first())
            .is_some_and(|model| !model.is_empty());
    config
        .base_url
        .as_deref()
        .is_some_and(|url| !url.is_empty())
        && config.key_configured == Some(true)
        && has_model
}

/// The daemon reports a missing AI configuration as `ai_not_configured`.
pub fn is_ai_not_configured(error: &anyhow::Error) -> bool {
    error
        .chain()
        .find_map(|cause| cause.downcast_ref::<crate::client::HubApiError>())
        .and_then(|api| api.code.as_deref())
        == Some("ai_not_configured")
}

fn is_record(value: &Value) -> bool {
    value.is_object()
}

fn pick_text(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_default()
}

fn pick_stamp(value: Option<&Value>) -> i64 {
    value
        .and_then(Value::as_f64)
        .filter(|number| number.is_finite())
        .map(|number| number.floor() as i64)
        .unwrap_or(0)
}

fn pick_code<'a>(value: Option<&'a Value>, allowed: &[&str], fallback: &'a str) -> &'a str {
    value
        .and_then(Value::as_str)
        .filter(|text| allowed.contains(text))
        .unwrap_or(fallback)
}

const DRAFT_STATES: [&str; 10] = [
    "idle",
    "streaming",
    "ready",
    "stopped",
    "failed",
    "sending",
    "send_failed",
    "sent",
    "needs_review",
    "cancelled",
];

/// A thread record with every field present and no assumptions about input.
pub fn normalize_thread(raw: Option<&Value>) -> SupportThreadRecord {
    let empty = Value::Object(Default::default());
    let source = raw.filter(|value| is_record(value)).unwrap_or(&empty);
    let pending_since = source
        .get("pendingSince")
        .and_then(Value::as_f64)
        .filter(|number| number.is_finite())
        .map(|number| number.floor() as i64);
    let last_seen = source
        .get("lastSeenMessageId")
        .and_then(Value::as_str)
        .filter(|text| !text.trim().is_empty())
        .map(str::to_owned);
    let override_prompt = source
        .get("promptOverride")
        .and_then(Value::as_str)
        .filter(|text| !text.trim().is_empty())
        .map(str::to_owned);
    let draft_state = match pick_code(source.get("draftState"), &DRAFT_STATES, "idle") {
        "idle" => SupportDraftState::Idle,
        "streaming" => SupportDraftState::Streaming,
        "ready" => SupportDraftState::Ready,
        "stopped" => SupportDraftState::Stopped,
        "failed" => SupportDraftState::Failed,
        "sending" => SupportDraftState::Sending,
        "send_failed" => SupportDraftState::SendFailed,
        "sent" => SupportDraftState::Sent,
        "needs_review" => SupportDraftState::NeedsReview,
        "cancelled" => SupportDraftState::Cancelled,
        _ => SupportDraftState::Idle,
    };
    let draft_failure = match source.get("draftFailure").and_then(Value::as_str) {
        Some("timeout") => DraftFailure::Timeout,
        Some("generation") => DraftFailure::Generation,
        _ => DraftFailure::None,
    };
    SupportThreadRecord {
        marked: source.get("marked").and_then(Value::as_bool) == Some(true),
        mode: if source.get("mode").and_then(Value::as_str) == Some("human") {
            SupportMode::Human
        } else {
            SupportMode::Ai
        },
        pending_since,
        last_seen_message_id: last_seen,
        prompt_override: override_prompt,
        draft: pick_text(source.get("draft")),
        draft_state,
        draft_error: pick_text(source.get("draftError")),
        draft_failure,
        updated_at: pick_stamp(source.get("updatedAt")),
    }
}

/// Validate a stored account and fill in whatever the record is missing.
pub fn normalize_account(raw: Option<&Value>) -> SupportAccountRecord {
    let empty = Value::Object(Default::default());
    let source = raw.filter(|value| is_record(value)).unwrap_or(&empty);
    let mut threads = BTreeMap::new();
    if let Some(map) = source.get("threads").and_then(Value::as_object) {
        for (thread_id, value) in map {
            if thread_id.is_empty() || !is_record(value) {
                continue;
            }
            threads.insert(thread_id.clone(), normalize_thread(Some(value)));
        }
    }
    SupportAccountRecord {
        version: SUPPORT_ACCOUNT_VERSION,
        default_prompt: pick_text(source.get("defaultPrompt")),
        threads,
    }
}

fn parse_account(raw: &str) -> SupportAccountRecord {
    if raw.is_empty() {
        return SupportAccountRecord::default();
    }
    match serde_json::from_str::<Value>(raw) {
        Ok(value) => normalize_account(Some(&value)),
        Err(_) => SupportAccountRecord::default(),
    }
}

fn serialize(account: &SupportAccountRecord) -> String {
    serde_json::to_string(account).unwrap_or_default()
}

/// Reads one account's stored support state. Corrupt or missing data yields defaults.
pub fn load_support(store: &SupportStore, account: &str) -> SupportAccountRecord {
    parse_account(&store.read_raw(account, STATE_FILE))
}

/// Update account-level fields only; thread records are merged, never replaced.
pub fn update_support_account(
    store: &SupportStore,
    account: &str,
    default_prompt: Option<&str>,
) -> SupportAccountRecord {
    store.transact_keep(account, STATE_FILE, |raw| {
        let mut account_record = parse_account(raw);
        if let Some(prompt) = default_prompt {
            account_record.default_prompt = prompt.to_owned();
        }
        (Some(serialize(&account_record)), account_record)
    })
}

/// Merge one thread's fields into the latest stored account and write the whole
/// record back. This is the only write path for thread state.
pub fn update_support_thread(
    store: &SupportStore,
    account: &str,
    thread_id: &str,
    patch: ThreadPatch,
) -> SupportAccountRecord {
    store.transact_keep(account, STATE_FILE, |raw| {
        let mut account_record = parse_account(raw);
        let mut record = account_record
            .threads
            .get(thread_id)
            .cloned()
            .unwrap_or_default();
        record.patch(patch);
        account_record.threads.insert(thread_id.to_owned(), record);
        (Some(serialize(&account_record)), account_record)
    })
}

/// Writes a complete record produced by the state machine (all fields set).
pub fn put_support_thread(
    store: &SupportStore,
    account: &str,
    thread_id: &str,
    record: &SupportThreadRecord,
) -> SupportAccountRecord {
    update_support_thread(store, account, thread_id, ThreadPatch::from_record(record))
}

/// Delete only one thread entry; the account-level prompt is untouched.
pub fn remove_support_thread(
    store: &SupportStore,
    account: &str,
    thread_id: &str,
) -> SupportAccountRecord {
    store.transact_keep(account, STATE_FILE, |raw| {
        let mut account_record = parse_account(raw);
        if !account_record.threads.contains_key(thread_id) {
            return (None, account_record);
        }
        account_record.threads.remove(thread_id);
        (Some(serialize(&account_record)), account_record)
    })
}

/// A fresh incoming message in a marked AI thread makes it wait for a human.
/// An unmarked thread or a human-handled thread is left alone.
pub fn note_support_incoming(
    store: &SupportStore,
    account: &str,
    thread_id: &str,
    _message_id: &str,
) -> bool {
    store.transact_keep(account, STATE_FILE, |raw| {
        let mut account_record = parse_account(raw);
        let Some(current) = account_record.threads.get(thread_id).cloned() else {
            return (None, false);
        };
        if !current.marked || current.mode != SupportMode::Ai {
            return (None, false);
        }
        let next = note_incoming(&current);
        account_record.threads.insert(thread_id.to_owned(), next);
        (Some(serialize(&account_record)), true)
    })
}

/// Derived status: only a marked thread has one.
pub fn support_status(record: Option<&SupportThreadRecord>) -> Option<SupportStatus> {
    let record = record?;
    if !record.marked {
        return None;
    }
    if record.mode == SupportMode::Human {
        return Some(SupportStatus::Human);
    }
    if record.pending_since.is_some() {
        Some(SupportStatus::Pending)
    } else {
        Some(SupportStatus::Ai)
    }
}

/// Number of marked AI threads waiting for a human.
pub fn pending_count(account: Option<&SupportAccountRecord>) -> usize {
    let Some(account) = account else {
        return 0;
    };
    account
        .threads
        .values()
        .filter(|record| {
            record.marked && record.mode == SupportMode::Ai && record.pending_since.is_some()
        })
        .count()
}

/// Rail and queue badge text; everything above 99 is capped.
pub fn badge_text(count: usize) -> String {
    if count > 99 {
        "99+".into()
    } else {
        count.to_string()
    }
}

/// Whether a conversation can be marked for support: direct chats only, never
/// a group, a system chat or the account itself.
pub fn support_eligible(thread: Option<&Thread>, account: Option<&AccountSummary>) -> bool {
    let Some(thread) = thread else {
        return false;
    };
    if thread.kind == "group" || thread.kind == "system" {
        return false;
    }
    let peer = thread
        .peer_id
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| thread.id.trim());
    if peer.is_empty() {
        return false;
    }
    let own = account
        .and_then(|account| account.own_username.as_deref())
        .map(str::trim)
        .unwrap_or("");
    own.is_empty() || peer != own
}

// ---- pure state machine -------------------------------------------------

/// Mark a conversation for the workbench with a clean state.
pub fn mark_thread() -> SupportThreadRecord {
    SupportThreadRecord {
        marked: true,
        mode: SupportMode::Ai,
        pending_since: None,
        last_seen_message_id: None,
        prompt_override: None,
        draft: String::new(),
        draft_state: SupportDraftState::Idle,
        draft_error: String::new(),
        draft_failure: DraftFailure::None,
        updated_at: now_millis(),
    }
}

/// Clear every per-thread field; the storage entry itself is removed separately.
pub fn unmark_thread() -> SupportThreadRecord {
    SupportThreadRecord::default()
}

/// Take the conversation over. A draft that existed before the takeover stays.
pub fn takeover_thread(record: &SupportThreadRecord) -> SupportThreadRecord {
    let has_draft = !record.draft.trim().is_empty();
    SupportThreadRecord {
        mode: SupportMode::Human,
        pending_since: None,
        draft_state: if has_draft {
            record.draft_state
        } else {
            SupportDraftState::Idle
        },
        draft_error: if has_draft {
            record.draft_error.clone()
        } else {
            String::new()
        },
        draft_failure: if has_draft {
            record.draft_failure
        } else {
            DraftFailure::None
        },
        updated_at: now_millis(),
        ..record.clone()
    }
}

/// A thread may hand control back only with no unsent draft and no uncertain send.
pub fn can_return_to_ai(record: Option<&SupportThreadRecord>) -> bool {
    let Some(record) = record else {
        return false;
    };
    if !record.marked || record.mode != SupportMode::Human {
        return false;
    }
    if matches!(
        record.draft_state,
        SupportDraftState::Sending | SupportDraftState::NeedsReview
    ) {
        return false;
    }
    if !record.draft.trim().is_empty() && record.draft_state != SupportDraftState::Sent {
        return false;
    }
    true
}

/// Hand control back to the AI; returns the record unchanged when not allowed.
pub fn return_to_ai(record: &SupportThreadRecord) -> SupportThreadRecord {
    if !can_return_to_ai(Some(record)) {
        return record.clone();
    }
    SupportThreadRecord {
        mode: SupportMode::Ai,
        pending_since: if record.draft.trim().is_empty() {
            None
        } else {
            Some(now_millis())
        },
        updated_at: now_millis(),
        ..record.clone()
    }
}

/// A new incoming message waits for a human. The read position does not move.
pub fn note_incoming(record: &SupportThreadRecord) -> SupportThreadRecord {
    if !record.marked || record.mode != SupportMode::Ai {
        return record.clone();
    }
    SupportThreadRecord {
        pending_since: Some(now_millis()),
        updated_at: now_millis(),
        ..record.clone()
    }
}

pub fn draft_started(record: &SupportThreadRecord) -> SupportThreadRecord {
    SupportThreadRecord {
        marked: true,
        mode: SupportMode::Ai,
        draft: String::new(),
        draft_state: SupportDraftState::Streaming,
        draft_error: String::new(),
        draft_failure: DraftFailure::None,
        pending_since: None,
        updated_at: now_millis(),
        ..record.clone()
    }
}

/// Streaming partial text; the caller merges the visible draft as it arrives.
pub fn draft_delta(record: &SupportThreadRecord, draft: &str) -> SupportThreadRecord {
    SupportThreadRecord {
        draft: draft.to_owned(),
        updated_at: now_millis(),
        ..record.clone()
    }
}

/// Generation finished: the draft is ready for a human to review and send.
pub fn draft_delta_done(record: &SupportThreadRecord, draft: Option<&str>) -> SupportThreadRecord {
    SupportThreadRecord {
        mode: SupportMode::Ai,
        draft: draft
            .map(str::to_owned)
            .unwrap_or_else(|| record.draft.clone()),
        draft_state: SupportDraftState::Ready,
        draft_error: String::new(),
        draft_failure: DraftFailure::None,
        pending_since: Some(now_millis()),
        updated_at: now_millis(),
        ..record.clone()
    }
}

/// The human stopped generation: keep the partial text, editable, no resend.
pub fn draft_stopped(record: &SupportThreadRecord, draft: Option<&str>) -> SupportThreadRecord {
    SupportThreadRecord {
        draft: draft
            .map(str::to_owned)
            .unwrap_or_else(|| record.draft.clone()),
        draft_state: SupportDraftState::Stopped,
        draft_failure: DraftFailure::None,
        pending_since: Some(now_millis()),
        updated_at: now_millis(),
        ..record.clone()
    }
}

/// Failure and timeout always leave the thread in AI mode and waiting for a
/// human. A previous human takeover never survives an AI failure.
pub fn draft_failed(
    record: &SupportThreadRecord,
    error: &str,
    failure: DraftFailure,
) -> SupportThreadRecord {
    SupportThreadRecord {
        mode: SupportMode::Ai,
        draft_state: SupportDraftState::Failed,
        draft_error: error.to_owned(),
        draft_failure: if failure == DraftFailure::None {
            DraftFailure::Generation
        } else {
            failure
        },
        pending_since: Some(now_millis()),
        updated_at: now_millis(),
        ..record.clone()
    }
}

/// The human started sending the draft.
pub fn draft_sending(record: &SupportThreadRecord) -> SupportThreadRecord {
    SupportThreadRecord {
        mode: SupportMode::Human,
        draft_state: SupportDraftState::Sending,
        draft_error: String::new(),
        draft_failure: DraftFailure::None,
        pending_since: None,
        updated_at: now_millis(),
        ..record.clone()
    }
}

/// The daemon accepted the send: the draft clears and the human owns the thread.
pub fn draft_sent(record: &SupportThreadRecord) -> SupportThreadRecord {
    SupportThreadRecord {
        mode: SupportMode::Human,
        draft: String::new(),
        draft_state: SupportDraftState::Sent,
        draft_error: String::new(),
        draft_failure: DraftFailure::None,
        pending_since: None,
        updated_at: now_millis(),
        ..record.clone()
    }
}

/// Send outcome unknown: keep the text, never offer a one-click resend.
pub fn draft_needs_review(record: &SupportThreadRecord, error: &str) -> SupportThreadRecord {
    SupportThreadRecord {
        mode: SupportMode::Human,
        draft_state: SupportDraftState::NeedsReview,
        draft_error: error.to_owned(),
        draft_failure: DraftFailure::None,
        pending_since: None,
        updated_at: now_millis(),
        ..record.clone()
    }
}

/// The send failed before anything was accepted. Keep the text editable and
/// restore the mode the thread had before the attempt.
pub fn draft_send_failed(
    record: &SupportThreadRecord,
    error: &str,
    mode: SupportMode,
) -> SupportThreadRecord {
    SupportThreadRecord {
        mode,
        draft_state: SupportDraftState::SendFailed,
        draft_error: error.to_owned(),
        draft_failure: DraftFailure::None,
        pending_since: if mode == SupportMode::Ai {
            Some(now_millis())
        } else {
            None
        },
        updated_at: now_millis(),
        ..record.clone()
    }
}

/// The daemon cancelled the send: keep the text, restore the previous mode.
pub fn draft_send_cancelled(
    record: &SupportThreadRecord,
    mode: SupportMode,
) -> SupportThreadRecord {
    SupportThreadRecord {
        mode,
        draft_state: SupportDraftState::Cancelled,
        draft_error: String::new(),
        draft_failure: DraftFailure::None,
        pending_since: if mode == SupportMode::Ai {
            Some(now_millis())
        } else {
            None
        },
        updated_at: now_millis(),
        ..record.clone()
    }
}

/// Recover in-progress states that have no live request behind them any more:
/// an abandoned generation keeps its partial text as a stopped draft, and a
/// send with an unknown outcome becomes `needs_review`. Idempotent.
pub fn recover_stale_support(store: &SupportStore, account: &str) -> SupportAccountRecord {
    store.transact_keep(account, STATE_FILE, |raw| {
        let mut account_record = parse_account(raw);
        let mut changed = false;
        for record in account_record.threads.values_mut() {
            if !record.marked {
                continue;
            }
            if record.draft_state == SupportDraftState::Streaming {
                let draft = record.draft.clone();
                *record = draft_stopped(record, Some(&draft));
                changed = true;
            } else if record.draft_state == SupportDraftState::Sending {
                *record = draft_needs_review(record, "Send result unconfirmed; check the chat");
                changed = true;
            }
        }
        let next = changed.then(|| serialize(&account_record));
        (next, account_record)
    })
}

pub fn can_generate(record: Option<&SupportThreadRecord>, configured: bool) -> bool {
    let Some(record) = record else {
        return false;
    };
    record.marked
        && record.mode == SupportMode::Ai
        && configured
        && !matches!(
            record.draft_state,
            SupportDraftState::Streaming
                | SupportDraftState::Sending
                | SupportDraftState::NeedsReview
        )
}

pub fn can_send(record: Option<&SupportThreadRecord>, send_denied: bool) -> bool {
    let Some(record) = record else {
        return false;
    };
    record.marked
        && !send_denied
        && !record.draft.trim().is_empty()
        && !matches!(
            record.draft_state,
            SupportDraftState::Sending | SupportDraftState::NeedsReview
        )
}

/// Per-thread override first, then the account default, then the built-in prompt.
pub fn effective_prompt(account: Option<&SupportAccountRecord>, thread_id: &str) -> String {
    if let Some(account) = account {
        if let Some(override_prompt) = account
            .threads
            .get(thread_id)
            .and_then(|record| record.prompt_override.as_deref())
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            return override_prompt.to_owned();
        }
        let fallback = account.default_prompt.trim();
        if !fallback.is_empty() {
            return fallback.to_owned();
        }
    }
    DEFAULT_SUPPORT_PROMPT.to_owned()
}

// ---- prompt context -----------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DraftChatMessage {
    pub role: &'static str,
    pub content: String,
}

impl DraftChatMessage {
    pub fn to_json(&self) -> Value {
        serde_json::json!({ "role": self.role, "content": self.content })
    }
}

fn placeholder_for_type(kind: u32) -> &'static str {
    match kind {
        3 => "[Image]",
        34 => "[Voice]",
        43 => "[Video]",
        47 => "[Sticker]",
        48 => "[Location]",
        _ => "[Message]",
    }
}

fn direction_role(direction: Option<&str>) -> Option<&'static str> {
    match direction {
        Some("incoming") => Some("user"),
        Some("outgoing") => Some("assistant"),
        _ => None,
    }
}

fn content_for(message: &Message) -> Option<String> {
    if message.kind != 1 {
        return Some(placeholder_for_type(message.kind).to_owned());
    }
    let body = message.body.as_deref().map(str::trim).unwrap_or("");
    if body.is_empty() {
        None
    } else {
        Some(body.to_owned())
    }
}

/// UTF-16 code-unit length, matching JavaScript `String.length`.
fn js_length(value: &str) -> usize {
    value.encode_utf16().count()
}

struct Candidate {
    role: &'static str,
    content: String,
    time: i64,
    id: String,
    index: usize,
}

/// Build the OpenAI-compatible message list for a draft:
/// - the system prompt is always first and never truncated;
/// - incoming text maps to `user`, outgoing text to `assistant`;
/// - non-text messages become placeholders instead of raw bodies;
/// - the history window is the newest messages within 20 entries / 8000 chars;
/// - the latest customer message ends the list, without a duplicate copy.
pub fn build_draft_messages(messages: &[Message], system_prompt: &str) -> Vec<DraftChatMessage> {
    let mut candidates: Vec<Candidate> = Vec::new();
    for (index, message) in messages.iter().enumerate() {
        let Some(role) = direction_role(message.direction.as_deref()) else {
            continue;
        };
        let Some(content) = content_for(message) else {
            continue;
        };
        let time = message
            .created_at
            .as_deref()
            .and_then(super::store::parse_rfc3339_millis)
            .unwrap_or(0);
        candidates.push(Candidate {
            role,
            content,
            time,
            id: message.id.clone(),
            index,
        });
    }
    candidates.sort_by(|left, right| {
        left.time
            .cmp(&right.time)
            .then_with(|| left.id.cmp(&right.id))
            .then_with(|| left.index.cmp(&right.index))
    });

    let mut windowed: Vec<Candidate> = Vec::new();
    let mut chars = 0;
    for candidate in candidates.iter().rev() {
        if windowed.len() >= SUPPORT_CONTEXT_MAX_MESSAGES {
            break;
        }
        let length = js_length(&candidate.content);
        if !windowed.is_empty() && chars + length > SUPPORT_CONTEXT_MAX_CHARS {
            break;
        }
        windowed.insert(
            0,
            Candidate {
                role: candidate.role,
                content: candidate.content.clone(),
                time: candidate.time,
                id: candidate.id.clone(),
                index: candidate.index,
            },
        );
        chars += length;
    }

    // The draft answers the latest customer message, so it must be the final
    // item. Move it when it is already inside the window; append it otherwise.
    let mut latest_customer: Option<Candidate> = None;
    for candidate in candidates.iter().rev() {
        if candidate.role == "user" {
            latest_customer = Some(Candidate {
                role: candidate.role,
                content: candidate.content.clone(),
                time: candidate.time,
                id: candidate.id.clone(),
                index: candidate.index,
            });
            break;
        }
    }
    if let Some(latest) = latest_customer {
        let at = windowed
            .iter()
            .position(|item| item.index == latest.index && item.id == latest.id);
        match at {
            Some(index) if index != windowed.len() - 1 => {
                windowed.remove(index);
                windowed.push(latest);
            }
            None => {
                windowed.push(latest);
                while windowed.len() > SUPPORT_CONTEXT_MAX_MESSAGES {
                    windowed.remove(0);
                }
            }
            _ => {}
        }
    }

    let mut output = Vec::with_capacity(windowed.len() + 1);
    output.push(DraftChatMessage {
        role: "system",
        content: system_prompt.to_owned(),
    });
    for item in windowed {
        output.push(DraftChatMessage {
            role: item.role,
            content: item.content,
        });
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(id: &str, direction: &str, body: &str, kind: u32, created_at: &str) -> Message {
        Message {
            id: id.into(),
            kind,
            direction: Some(direction.into()),
            body: Some(body.into()),
            created_at: Some(created_at.into()),
            ..Default::default()
        }
    }

    #[test]
    fn ai_configuration_requires_url_key_and_model() {
        let full = SupportAiConfigFields {
            base_url: Some("https://api.example.com".into()),
            key_configured: Some(true),
            model: Some("gpt".into()),
            models: None,
        };
        assert!(ai_configured(Some(&full)));
        let mut no_model = full.clone();
        no_model.model = String::new().into();
        assert!(!ai_configured(Some(&no_model)));
        let mut no_key = full.clone();
        no_key.key_configured = Some(false);
        assert!(!ai_configured(Some(&no_key)));
        assert!(!ai_configured(None));
    }

    #[test]
    fn mark_takeover_and_return_follow_state_machine() {
        let marked = mark_thread();
        assert_eq!(support_status(Some(&marked)), Some(SupportStatus::Ai));
        let pending = note_incoming(&marked);
        assert_eq!(support_status(Some(&pending)), Some(SupportStatus::Pending));
        let taken = takeover_thread(&pending);
        assert_eq!(support_status(Some(&taken)), Some(SupportStatus::Human));
        assert!(can_return_to_ai(Some(&taken)));
        let returned = return_to_ai(&taken);
        assert_eq!(returned.mode, SupportMode::Ai);
        assert_eq!(returned.pending_since, None);

        let mut with_draft = taken.clone();
        with_draft.draft = "hello".into();
        with_draft.draft_state = SupportDraftState::Ready;
        assert!(!can_return_to_ai(Some(&with_draft)));
        assert_eq!(return_to_ai(&with_draft).mode, SupportMode::Human);
        with_draft.draft_state = SupportDraftState::Sent;
        assert!(can_return_to_ai(Some(&with_draft)));
    }

    #[test]
    fn failure_returns_to_ai_pending_and_marks_failure_kind() {
        let mut human = mark_thread();
        human.mode = SupportMode::Human;
        let failed = draft_failed(&human, "AI response timed out", DraftFailure::Timeout);
        assert_eq!(failed.mode, SupportMode::Ai);
        assert_eq!(failed.draft_state, SupportDraftState::Failed);
        assert_eq!(failed.draft_failure, DraftFailure::Timeout);
        assert!(failed.pending_since.is_some());
    }

    #[test]
    fn normalize_old_record_defaults_missing_failure_kind() {
        let record = normalize_thread(Some(&serde_json::json!({
            "marked": true,
            "mode": "ai",
            "draftState": "idle"
        })));
        assert_eq!(record.draft_failure, DraftFailure::None);
        assert_eq!(record.prompt_override, None);
    }

    #[test]
    fn build_messages_orders_roles_placeholders_and_latest_customer() {
        let messages = vec![
            message("m1", "incoming", "hi", 1, "2026-01-01T00:00:01Z"),
            message("m2", "outgoing", "hello", 1, "2026-01-01T00:00:02Z"),
            message("m3", "incoming", "", 3, "2026-01-01T00:00:03Z"),
        ];
        let built = build_draft_messages(&messages, "sys");
        assert_eq!(built[0].role, "system");
        assert_eq!(built[0].content, "sys");
        assert_eq!(built[1].content, "hi");
        assert_eq!(built[2].content, "hello");
        assert_eq!(built[3].content, "[Image]");
        assert_eq!(built[3].role, "user");
    }

    #[test]
    fn build_messages_keeps_latest_customer_last() {
        let mut messages = vec![
            message("c1", "incoming", "first", 1, "2026-01-01T00:00:01Z"),
            message("a1", "outgoing", "reply", 1, "2026-01-01T00:00:02Z"),
        ];
        // A newer customer message that is not last in sorted order would be
        // moved to the end; here it's already last.
        messages.push(message(
            "c2",
            "incoming",
            "second",
            1,
            "2026-01-01T00:00:03Z",
        ));
        let built = build_draft_messages(&messages, "sys");
        assert_eq!(built.last().unwrap().content, "second");
        assert_eq!(built.last().unwrap().role, "user");
    }

    #[test]
    fn build_messages_windows_at_20() {
        let mut messages = Vec::new();
        for index in 0..30 {
            messages.push(message(
                &format!("m{index:02}"),
                if index % 2 == 0 {
                    "incoming"
                } else {
                    "outgoing"
                },
                &format!("text {index}"),
                1,
                &format!("2026-01-01T00:00:{index:02}Z"),
            ));
        }
        let built = build_draft_messages(&messages, "sys");
        assert_eq!(built.len(), 21);
        assert_eq!(built.last().unwrap().content, "text 28");
        assert_eq!(built.last().unwrap().role, "user");
    }

    #[test]
    fn eligible_rejects_groups_system_and_self() {
        let account = AccountSummary {
            id: "a".into(),
            own_username: Some("me".into()),
            ..Default::default()
        };
        let direct = Thread {
            id: "peer".into(),
            kind: "direct".into(),
            peer_id: Some("peer".into()),
            ..Default::default()
        };
        assert!(support_eligible(Some(&direct), Some(&account)));
        let group = Thread {
            kind: "group".into(),
            ..direct.clone()
        };
        assert!(!support_eligible(Some(&group), Some(&account)));
        let system = Thread {
            kind: "system".into(),
            ..direct.clone()
        };
        assert!(!support_eligible(Some(&system), Some(&account)));
        let own = Thread {
            id: "me".into(),
            peer_id: Some("me".into()),
            ..direct
        };
        assert!(!support_eligible(Some(&own), Some(&account)));
    }
}
