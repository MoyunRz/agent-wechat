//! Group @ automatic replies (PRD 6.3, W4).
//!
//! Mirrors the frontend's `support-group-auto.ts`: the pure arrival gate
//! (`decide_group_arrival`), the per-account runtime document (keyword holds,
//! C6 question watermarks, local-send identities) and the send pipeline that
//! generates a reply, @-mentions the asker (C4), re-checks every gate and sends
//! with a stable idempotency key.

use super::ai_config_gate::SupportAiGateCache;
use super::auto::{SupportHub, poll_send, send_is_terminal, stable_idempotency_key};
use super::group_mention::{GroupMentionAck, GroupMentionInput, resolve_group_mention_hit};
use super::human_at::{clear_human_message, last_human_at};
use super::records::{
    ActionRecordFields, ActionRecordInput, PauseSkipGate, PauseSkipInput, append_action_record,
    append_pause_skip,
};
use super::risk::{
    FrequencyCheck, FrequencyInput, HumanPauseChoice, allows_auto_send_by_work_hours,
    check_auto_reply_output, check_frequency, group_frequency_limits, hit_human_keyword,
    is_human_pause_active, is_quiet_hours,
};
use super::rules::{
    SupportGroupRule, SupportPause, SupportRulesDocument, has_enabled_auto_switch,
    load_support_rules, mention_all_ack_key,
};
use super::sent_ledger::{SENT_BUCKET_LIMIT, SENT_LEDGER_RETENTION_MS, record_send, sent_scopes};
use super::state::{build_draft_messages, effective_prompt, load_support};
use super::store::{GROUP_AUTO_FILE, SupportStore, now_millis};
use crate::models::{GroupMember, Message, SendTextOptions, TextMentionPosition, TextMentions};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::Arc;

pub const GROUP_MESSAGE_LIST_LIMIT: u32 = 20;
pub const MENTIONS_STATE_KNOWN: &str = "known";
pub const MESSAGE_TYPE_TEXT: u32 = 1;
pub const GROUP_RUNTIME_VERSION: u32 = 1;

const MINUTE_MS: i64 = 60 * 1000;
const DEFAULT_DEDUP_MINUTES: i64 = 10;
const OWN_SEND_RETENTION_MS: i64 = 24 * 60 * MINUTE_MS;
const OWN_SEND_LIMIT: usize = 200;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupDedupEntry {
    pub text: String,
    pub at: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupOwnSend {
    pub group_id: String,
    pub intent_id: String,
    pub client_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_message_id: Option<String>,
    pub at: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupAutoRuntimeDocument {
    #[serde(default = "runtime_version")]
    pub version: u32,
    /// Held group id -> the hold reason (`keyword`).
    #[serde(default)]
    pub holds: BTreeMap<String, String>,
    /// Held group id -> which `rules.A4` keyword hit (audit trail only).
    #[serde(default)]
    pub keywords: BTreeMap<String, String>,
    /// Group id -> the last question answered there (C6 feed).
    #[serde(default)]
    pub dedup: BTreeMap<String, GroupDedupEntry>,
    /// Recently sent local messages, retained until the human-anchor window passes.
    #[serde(default)]
    pub own_sends: Vec<GroupOwnSend>,
}

fn runtime_version() -> u32 {
    GROUP_RUNTIME_VERSION
}

impl Default for GroupAutoRuntimeDocument {
    fn default() -> Self {
        Self {
            version: GROUP_RUNTIME_VERSION,
            holds: BTreeMap::new(),
            keywords: BTreeMap::new(),
            dedup: BTreeMap::new(),
            own_sends: Vec::new(),
        }
    }
}

fn parse_runtime(raw: &str, now: Option<i64>) -> GroupAutoRuntimeDocument {
    if raw.is_empty() {
        return GroupAutoRuntimeDocument::default();
    }
    let Ok(value) = serde_json::from_str::<Value>(raw) else {
        return GroupAutoRuntimeDocument::default();
    };
    let Some(map) = value.as_object() else {
        return GroupAutoRuntimeDocument::default();
    };
    if map.get("version").and_then(Value::as_u64) != Some(u64::from(GROUP_RUNTIME_VERSION)) {
        return GroupAutoRuntimeDocument::default();
    }
    let mut document = GroupAutoRuntimeDocument::default();
    if let Some(holds) = map.get("holds").and_then(Value::as_object) {
        for (group_id, cause) in holds {
            if group_id.is_empty() || cause.as_str() != Some("keyword") {
                continue;
            }
            document.holds.insert(group_id.clone(), "keyword".into());
            if let Some(keyword) = map
                .get("keywords")
                .and_then(|value| value.get(group_id))
                .and_then(Value::as_str)
                .filter(|keyword| !keyword.is_empty())
            {
                document
                    .keywords
                    .insert(group_id.clone(), keyword.to_owned());
            }
        }
    }
    if let Some(dedup) = map.get("dedup").and_then(Value::as_object) {
        let mut entries: Vec<(String, GroupDedupEntry)> = Vec::new();
        for (group_id, entry) in dedup {
            if group_id.is_empty() {
                continue;
            }
            let Some(entry_map) = entry.as_object() else {
                continue;
            };
            let Some(text) = entry_map
                .get("text")
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
            else {
                continue;
            };
            let Some(at) = entry_map.get("at").and_then(Value::as_f64) else {
                continue;
            };
            let at = at.floor() as i64;
            if let Some(now) = now
                && now - at >= SENT_LEDGER_RETENTION_MS
            {
                continue;
            }
            entries.push((
                group_id.clone(),
                GroupDedupEntry {
                    text: text.to_owned(),
                    at,
                },
            ));
        }
        entries.sort_by_key(|entry| std::cmp::Reverse(entry.1.at));
        for (group_id, entry) in entries.into_iter().take(SENT_BUCKET_LIMIT) {
            document.dedup.insert(group_id, entry);
        }
    }
    if let Some(own_sends) = map.get("ownSends").and_then(Value::as_array) {
        for entry in own_sends {
            let Some(entry_map) = entry.as_object() else {
                continue;
            };
            let group_id = entry_map.get("groupId").and_then(Value::as_str);
            let intent_id = entry_map.get("intentId").and_then(Value::as_str);
            let client_id = entry_map.get("clientId").and_then(Value::as_str);
            let at = entry_map.get("at").and_then(Value::as_f64);
            let (Some(group_id), Some(intent_id), Some(client_id), Some(at)) =
                (group_id, intent_id, client_id, at)
            else {
                continue;
            };
            if intent_id.trim().is_empty() || client_id.trim().is_empty() {
                continue;
            }
            let local_message_id = entry_map
                .get("localMessageId")
                .and_then(Value::as_str)
                .filter(|value| !value.trim().is_empty())
                .map(str::to_owned);
            let at = at.floor() as i64;
            if let Some(now) = now
                && local_message_id.is_some()
                && now - at > OWN_SEND_RETENTION_MS
            {
                continue;
            }
            document.own_sends.push(GroupOwnSend {
                group_id: group_id.to_owned(),
                intent_id: intent_id.to_owned(),
                client_id: client_id.to_owned(),
                local_message_id,
                at,
            });
        }
        document
            .own_sends
            .sort_by_key(|entry| std::cmp::Reverse(entry.at));
        document.own_sends.truncate(OWN_SEND_LIMIT);
    }
    document
}

fn serialize_runtime(document: &GroupAutoRuntimeDocument) -> String {
    serde_json::to_string(document).unwrap_or_default()
}

/// Read one account's runtime document. Never throws.
pub fn load_group_auto_runtime(
    store: &SupportStore,
    account: &str,
    now: Option<i64>,
) -> GroupAutoRuntimeDocument {
    parse_runtime(&store.read_raw(account, GROUP_AUTO_FILE), now)
}

fn write_runtime(store: &SupportStore, account: &str, document: &GroupAutoRuntimeDocument) {
    store.transact_keep(account, GROUP_AUTO_FILE, |_| {
        (Some(serialize_runtime(document)), ())
    });
}

/// Remember a local send before it starts, so its later event cannot become a
/// human anchor.
pub fn record_own_send_pending(
    store: &SupportStore,
    account: &str,
    group_id: &str,
    intent_id: &str,
    client_id: &str,
) {
    if account.is_empty()
        || group_id.trim().is_empty()
        || intent_id.trim().is_empty()
        || client_id.trim().is_empty()
    {
        return;
    }
    let now = now_millis();
    let mut document = load_group_auto_runtime(store, account, Some(now));
    document
        .own_sends
        .retain(|entry| entry.intent_id != intent_id && entry.client_id != client_id);
    document.own_sends.push(GroupOwnSend {
        group_id: group_id.to_owned(),
        intent_id: intent_id.to_owned(),
        client_id: client_id.to_owned(),
        local_message_id: None,
        at: now,
    });
    document
        .own_sends
        .sort_by_key(|entry| std::cmp::Reverse(entry.at));
    document.own_sends.truncate(OWN_SEND_LIMIT);
    write_runtime(store, account, &document);
}

/// Whether this committed message is a local send already registered for the thread.
pub fn is_own_send(store: &SupportStore, account: &str, thread_id: &str, message_id: &str) -> bool {
    if account.is_empty() || thread_id.trim().is_empty() || message_id.trim().is_empty() {
        return false;
    }
    load_group_auto_runtime(store, account, Some(now_millis()))
        .own_sends
        .iter()
        .any(|entry| {
            entry.local_message_id.as_deref() == Some(message_id)
                && (entry.group_id.is_empty() || entry.group_id == thread_id)
        })
}

/// Attach the daemon message id to a pending local send (from `send.updated`).
pub fn note_send_update(
    store: &SupportStore,
    account: &str,
    intent_id: &str,
    client_id: &str,
    local_message_id: &str,
) {
    if account.is_empty() || local_message_id.trim().is_empty() {
        return;
    }
    let now = now_millis();
    let mut document = load_group_auto_runtime(store, account, Some(now));
    let mut matched = false;
    for entry in &mut document.own_sends {
        if (!intent_id.trim().is_empty() && entry.intent_id == intent_id)
            || (!client_id.trim().is_empty() && entry.client_id == client_id)
        {
            entry.local_message_id = Some(local_message_id.to_owned());
            matched = true;
        }
    }
    if matched {
        write_runtime(store, account, &document);
    }
}

/// Record one accepted automatic group send in the shared ledger.
pub fn record_group_send(store: &SupportStore, account: &str, group_id: &str, at: Option<i64>) {
    if account.is_empty() || group_id.is_empty() {
        return;
    }
    let now = now_millis();
    record_send(store, account, group_id, None, Some(group_id), at, now);
}

/// Store the question a group was last answered (C6 watermark).
pub fn record_group_question(
    store: &SupportStore,
    account: &str,
    group_id: &str,
    text: &str,
    at: Option<i64>,
) {
    let text = normalize_question_text(text);
    if account.is_empty() || group_id.is_empty() || text.is_empty() {
        return;
    }
    let now = now_millis();
    let mut document = load_group_auto_runtime(store, account, Some(now));
    document.dedup.insert(
        group_id.to_owned(),
        GroupDedupEntry {
            text,
            at: at.unwrap_or(now),
        },
    );
    write_runtime(store, account, &document);
}

/// Whether a keyword hit (or another hold) still holds this group out of the
/// automatic answer. A keyword hold ignores `rules.C7.pause`: it ends only
/// when a person resumes the group.
pub fn is_group_human_hold_active(store: &SupportStore, account: &str, group_id: &str) -> bool {
    if account.is_empty() || group_id.is_empty() {
        return false;
    }
    load_group_auto_runtime(store, account, Some(now_millis()))
        .holds
        .contains_key(group_id)
}

/// The keyword that holds this group, or `None`.
pub fn group_human_hold_keyword(
    store: &SupportStore,
    account: &str,
    group_id: &str,
) -> Option<String> {
    if !is_group_human_hold_active(store, account, group_id) {
        return None;
    }
    load_group_auto_runtime(store, account, Some(now_millis()))
        .keywords
        .get(group_id)
        .cloned()
}

fn set_group_human_hold(store: &SupportStore, account: &str, group_id: &str, keyword: &str) {
    if account.is_empty() || group_id.is_empty() {
        return;
    }
    let now = now_millis();
    let mut document = load_group_auto_runtime(store, account, Some(now));
    let already = document.holds.get(group_id).map(String::as_str) == Some("keyword")
        && document.keywords.get(group_id).map(String::as_str) == Some(keyword);
    if already {
        return;
    }
    document.holds.insert(group_id.to_owned(), "keyword".into());
    if !keyword.is_empty() {
        document
            .keywords
            .insert(group_id.to_owned(), keyword.to_owned());
    }
    write_runtime(store, account, &document);
}

/// Resume automatic group answers by hand: drop the keyword hold and the human
/// anchor together. The only release path, and only a person may call it.
pub fn clear_group_human_hold(store: &SupportStore, account: &str, group_id: &str) -> bool {
    if account.is_empty() || group_id.is_empty() {
        return false;
    }
    let now = now_millis();
    let mut document = load_group_auto_runtime(store, account, Some(now));
    let held = document.holds.remove(group_id).is_some();
    document.keywords.remove(group_id);
    if held {
        write_runtime(store, account, &document);
    }
    clear_human_message(store, account, group_id);
    held
}

fn group_pause_value(doc: &SupportRulesDocument) -> HumanPauseChoice {
    if !doc.rules.c7.enabled {
        return HumanPauseChoice::Off;
    }
    match &doc.rules.c7.pause {
        SupportPause::Manual => HumanPauseChoice::Manual,
        SupportPause::Minutes(minutes) => HumanPauseChoice::Minutes(*minutes),
    }
}

/// Why this group is not answering right now, in the same order the gate
/// applies it: a keyword hold first, then the PRD C7 pause over the anchor.
pub fn group_pause_state(
    store: &SupportStore,
    account: &str,
    group_id: &str,
    now: i64,
) -> &'static str {
    if account.is_empty() || group_id.is_empty() {
        return "live";
    }
    if is_group_human_hold_active(store, account, group_id) {
        return "human-hold";
    }
    let doc = load_support_rules(store, account);
    if is_human_pause_active(
        now,
        last_human_at(store, account, group_id),
        group_pause_value(&doc),
    ) {
        return "human-pause";
    }
    "live"
}

/// Trim, collapse inner whitespace, lowercase: one comparable question form.
pub fn normalize_question_text(text: &str) -> String {
    let collapsed: Vec<&str> = text.split_whitespace().collect();
    collapsed.join(" ").to_lowercase()
}

fn group_row_for<'a>(
    doc: &'a SupportRulesDocument,
    group_id: &str,
) -> Option<&'a SupportGroupRule> {
    doc.rules.c2.iter().find(|row| row.id == group_id)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroupRejectReason {
    MasterOff,
    GroupUnselected,
    GroupModeOff,
    GroupMasterOff,
    NotText,
    NotIncoming,
    MentionsUnknown,
    NoMention,
    NeedsAck,
    HumanPause,
    HumanHold,
    DuplicateQuestion,
    LimitedGroup,
    LimitedAccount,
    QuietHours,
    OutsideWorkHours,
    AiNotConfigured,
    GenerationFailed,
    Empty,
    TooLong,
    HasLink,
    HasContact,
    SenderUnknown,
    SenderUnresolved,
    DuplicateIntent,
    SendFailed,
    NeedsReview,
}

impl GroupRejectReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::MasterOff => "master_off",
            Self::GroupUnselected => "group_unselected",
            Self::GroupModeOff => "group_mode_off",
            Self::GroupMasterOff => "group_master_off",
            Self::NotText => "not_text",
            Self::NotIncoming => "not_incoming",
            Self::MentionsUnknown => "mentions_unknown",
            Self::NoMention => "no_mention",
            Self::NeedsAck => "needs_ack",
            Self::HumanPause => "human_pause",
            Self::HumanHold => "human_hold",
            Self::DuplicateQuestion => "duplicate_question",
            Self::LimitedGroup => "limited_group",
            Self::LimitedAccount => "limited_account",
            Self::QuietHours => "quiet_hours",
            Self::OutsideWorkHours => "outside_work_hours",
            Self::AiNotConfigured => "ai_not_configured",
            Self::GenerationFailed => "generation_failed",
            Self::Empty => "empty",
            Self::TooLong => "too_long",
            Self::HasLink => "has_link",
            Self::HasContact => "has_contact",
            Self::SenderUnknown => "sender_unknown",
            Self::SenderUnresolved => "sender_unresolved",
            Self::DuplicateIntent => "duplicate_intent",
            Self::SendFailed => "send_failed",
            Self::NeedsReview => "needs_review",
        }
    }
}

/// Everything the pure arrival gate reads. Every field is an input; the gate
/// performs no storage read and no API call.
#[derive(Clone, Debug)]
pub struct GroupArrivalInput<'a> {
    pub doc: &'a SupportRulesDocument,
    pub group_id: &'a str,
    /// Authoritative stored message; `None` when the read produced no evidence.
    pub message: Option<&'a Message>,
    /// Decision clock, epoch ms.
    pub now: i64,
    pub group_sent_at: &'a [i64],
    pub account_group_sent_at: &'a [i64],
    pub dedup: &'a BTreeMap<String, GroupDedupEntry>,
    /// Last human utterance in the group (from the shared anchor).
    pub last_human_at: Option<i64>,
    /// Whether the runtime already holds this group for a keyword.
    pub human_hold: bool,
    /// C7/C3 operator confirmations: account-level and this group's.
    pub ack: GroupMentionAck,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GroupArrivalOutcome {
    pub allow: bool,
    /// Why the arrival was rejected; meaningful only when `allow` is false.
    pub reason: Option<GroupRejectReason>,
    /// Set when this arrival's text hit an A4 keyword: the caller persists the
    /// hold. The same arrival is rejected with `human_hold`.
    pub keyword: Option<String>,
}

impl GroupArrivalOutcome {
    fn allow() -> Self {
        Self {
            allow: true,
            reason: None,
            keyword: None,
        }
    }

    fn reject(reason: GroupRejectReason) -> Self {
        Self {
            allow: false,
            reason: Some(reason),
            keyword: None,
        }
    }
}

fn mention_hits(message: &Message) -> (Option<bool>, Option<bool>, bool) {
    match &message.mentions {
        Some(mentions) => (
            mentions.self_mention,
            mentions.all,
            mentions.state == MENTIONS_STATE_KNOWN,
        ),
        None => (None, None, false),
    }
}

/// Table-testable gate for one fresh incoming group message, in fixed order:
/// switch predicate, message kind, C7 range/ack decision, keyword hold, timed
/// pause, C6 dedup, C8/C9 ceilings.
pub fn decide_group_arrival(input: &GroupArrivalInput<'_>) -> GroupArrivalOutcome {
    let doc = input.doc;
    if !doc.master_enabled {
        return GroupArrivalOutcome::reject(GroupRejectReason::MasterOff);
    }
    let Some(row) = group_row_for(doc, input.group_id) else {
        return GroupArrivalOutcome::reject(GroupRejectReason::GroupUnselected);
    };
    if !row.selected {
        return GroupArrivalOutcome::reject(GroupRejectReason::GroupUnselected);
    }
    if doc.rules.c1 {
        if row.mode == super::rules::SupportThreadOverride::Off {
            return GroupArrivalOutcome::reject(GroupRejectReason::GroupModeOff);
        }
    } else if row.mode != super::rules::SupportThreadOverride::On {
        return GroupArrivalOutcome::reject(GroupRejectReason::GroupMasterOff);
    }
    let Some(message) = input.message else {
        return GroupArrivalOutcome::reject(GroupRejectReason::MentionsUnknown);
    };
    if message.kind != MESSAGE_TYPE_TEXT {
        return GroupArrivalOutcome::reject(GroupRejectReason::NotText);
    }
    if message.direction.as_deref() != Some("incoming") {
        return GroupArrivalOutcome::reject(GroupRejectReason::NotIncoming);
    }
    let (self_mention, all, mentions_known) = mention_hits(message);
    if !mentions_known {
        return GroupArrivalOutcome::reject(GroupRejectReason::MentionsUnknown);
    }
    let mention = resolve_group_mention_hit(GroupMentionInput {
        range: row.range,
        account_scope: doc.rules.c3,
        self_mention,
        all,
        ack: input.ack,
    });
    if !mention.hit {
        return GroupArrivalOutcome::reject(match mention.reason {
            super::group_mention::GroupMentionReason::NeedsAck => GroupRejectReason::NeedsAck,
            _ => GroupRejectReason::NoMention,
        });
    }
    // C7-c: a keyword hit holds the group until a person resumes it, so it is
    // checked before the timed pause and ignores `rules.C7.pause` entirely.
    let keyword = hit_human_keyword(message.body.as_deref().unwrap_or(""), &doc.rules.a4);
    if keyword.is_some() || input.human_hold {
        return GroupArrivalOutcome {
            allow: false,
            reason: Some(GroupRejectReason::HumanHold),
            keyword,
        };
    }
    // C7-a/b: the timed pause belongs to the shared authorities.
    if is_human_pause_active(input.now, input.last_human_at, group_pause_value(doc)) {
        return GroupArrivalOutcome::reject(GroupRejectReason::HumanPause);
    }
    let dedup = &doc.rules.c6;
    let question = normalize_question_text(message.body.as_deref().unwrap_or(""));
    if dedup.enabled
        && !question.is_empty()
        && let Some(entry) = input.dedup.get(input.group_id)
    {
        let window_ms = if dedup.window == 0 {
            DEFAULT_DEDUP_MINUTES
        } else {
            i64::from(dedup.window)
        } * MINUTE_MS;
        if entry.text == question
            && super::risk::count_within_window(&[entry.at], input.now, window_ms) > 0
        {
            return GroupArrivalOutcome::reject(GroupRejectReason::DuplicateQuestion);
        }
    }
    match check_frequency(FrequencyInput {
        now: input.now,
        limits: group_frequency_limits(doc),
        thread_sent_at: &[],
        customer_sent_at: &[],
        group_sent_at: input.group_sent_at,
        account_group_sent_at: input.account_group_sent_at,
    }) {
        FrequencyCheck::Allowed => GroupArrivalOutcome::allow(),
        FrequencyCheck::Blocked { layer, .. } => {
            GroupArrivalOutcome::reject(if layer == super::risk::FrequencyLayer::Account {
                GroupRejectReason::LimitedAccount
            } else {
                GroupRejectReason::LimitedGroup
            })
        }
    }
}

/// The allow verdict label so callers never read a reject code.
pub const GROUP_ARRIVAL_ELIGIBLE: &str = "eligible";

pub fn group_arrival_label(outcome: &GroupArrivalOutcome) -> &'static str {
    if outcome.allow {
        GROUP_ARRIVAL_ELIGIBLE
    } else {
        outcome
            .reason
            .map(GroupRejectReason::as_str)
            .unwrap_or("rejected")
    }
}

/// Group automation for one account: shares the store, AI-gate cache and hub
/// with the direct pipeline.
#[derive(Clone)]
pub struct GroupAuto {
    account: String,
    store: SupportStore,
    gates: Arc<SupportAiGateCache>,
    hub: Arc<dyn SupportHub>,
    send_gate: super::SendGate,
    /// Idempotency keys already submitted by this instance (bounded per
    /// account lifetime instead of a process-wide static).
    attempted: Arc<std::sync::Mutex<std::collections::HashSet<String>>>,
}

impl GroupAuto {
    pub fn new(
        account: impl Into<String>,
        store: SupportStore,
        gates: Arc<SupportAiGateCache>,
        hub: Arc<dyn SupportHub>,
    ) -> Self {
        Self::new_with_send_gate(account, store, gates, hub, super::SendGate::from_env())
    }

    pub fn new_with_send_gate(
        account: impl Into<String>,
        store: SupportStore,
        gates: Arc<SupportAiGateCache>,
        hub: Arc<dyn SupportHub>,
        send_gate: super::SendGate,
    ) -> Self {
        Self {
            account: account.into(),
            store,
            gates,
            hub,
            send_gate,
            attempted: Arc::new(std::sync::Mutex::new(std::collections::HashSet::new())),
        }
    }

    fn ack_flags(&self, doc: &SupportRulesDocument, group_id: &str) -> GroupMentionAck {
        GroupMentionAck {
            account: doc.acknowledged.get(&mention_all_ack_key(None)).copied() == Some(true),
            group: doc
                .acknowledged
                .get(&mention_all_ack_key(Some(group_id)))
                .copied()
                == Some(true),
        }
    }

    fn arrival_outcome(
        &self,
        doc: &SupportRulesDocument,
        group_id: &str,
        message: Option<&Message>,
        now: i64,
    ) -> GroupArrivalOutcome {
        let scopes = sent_scopes(
            &self.store,
            &self.account,
            group_id,
            None,
            Some(group_id),
            now,
        );
        let runtime = load_group_auto_runtime(&self.store, &self.account, Some(now));
        let input = GroupArrivalInput {
            doc,
            group_id,
            message,
            now,
            group_sent_at: &scopes.group_sent_at,
            account_group_sent_at: &scopes.account_sent_at,
            dedup: &runtime.dedup,
            last_human_at: last_human_at(&self.store, &self.account, group_id),
            human_hold: runtime.holds.contains_key(group_id),
            ack: self.ack_flags(doc, group_id),
        };
        let outcome = decide_group_arrival(&input);
        if let Some(keyword) = outcome.keyword.as_deref() {
            set_group_human_hold(&self.store, &self.account, group_id, keyword);
        }
        outcome
    }

    fn record_group_action(
        &self,
        group_id: &str,
        thread_name: &str,
        message_id: &str,
        result: &str,
        reason: &str,
    ) {
        if group_id.is_empty() || message_id.is_empty() || reason.is_empty() {
            return;
        }
        append_action_record(
            &self.store,
            &self.account,
            ActionRecordInput {
                master_enabled: true,
                record: ActionRecordFields {
                    at: Some(now_millis()),
                    kind: "group_reply".into(),
                    object_id: Some(group_id.to_owned()),
                    object_name: if thread_name.is_empty() {
                        group_id.to_owned()
                    } else {
                        thread_name.to_owned()
                    },
                    action: if result == "success" {
                        "auto_send".into()
                    } else {
                        "auto_reply".into()
                    },
                    result: result.into(),
                    reason: reason.into(),
                    dedupe_key: Some(if result == "success" {
                        format!("group-reply:{message_id}")
                    } else {
                        format!("{reason}:{message_id}")
                    }),
                },
            },
        );
    }

    /// Evaluate one fresh incoming group message and, when every gate passes,
    /// generate, re-check and send the @-reply.
    pub fn evaluate_incoming(
        &self,
        group_id: &str,
        thread_name: &str,
        message_id: &str,
        at: Option<i64>,
    ) {
        if group_id.is_empty() || message_id.is_empty() {
            return;
        }
        let at = at.unwrap_or_else(now_millis);
        let doc = load_support_rules(&self.store, &self.account);
        if !doc.master_enabled {
            append_pause_skip(
                &self.store,
                &self.account,
                PauseSkipInput {
                    at: Some(at),
                    kind: "group_reply".into(),
                    thread_id: group_id.to_owned(),
                    thread_name: if thread_name.is_empty() {
                        group_id.to_owned()
                    } else {
                        thread_name.to_owned()
                    },
                    message_id: message_id.to_owned(),
                    gate: PauseSkipGate {
                        master_enabled: false,
                        ever_enabled: doc.ever_enabled,
                        saved_auto_switch_enabled: has_enabled_auto_switch(&doc.rules),
                    },
                },
            );
            return;
        }
        // Authoritative history read; the cached event is never trusted.
        let recent = self
            .hub
            .list_messages(group_id, GROUP_MESSAGE_LIST_LIMIT)
            .unwrap_or_default();
        let message = recent.iter().find(|item| item.id == message_id).cloned();
        let decision = self.arrival_outcome(&doc, group_id, message.as_ref(), at);
        if !decision.allow {
            return;
        }
        let Some(message) = message else {
            return;
        };
        let intent_key =
            stable_idempotency_key("group-reply", &[&self.account, group_id, message_id]);
        // Per-instance attempt guard: the same account + group + message id is
        // never submitted twice.
        {
            let mut attempted = self
                .attempted
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if !attempted.insert(intent_key.clone()) {
                self.record_group_action(
                    group_id,
                    thread_name,
                    message_id,
                    "skipped",
                    "duplicate_intent",
                );
                return;
            }
        }
        // Gate the generation stage the same way the due pipeline does.
        let generate_doc = load_support_rules(&self.store, &self.account);
        let generate_now = now_millis();
        if is_quiet_hours(generate_now, &generate_doc.rules.a9) {
            self.record_group_action(group_id, thread_name, message_id, "skipped", "quiet_hours");
            return;
        }
        if !allows_auto_send_by_work_hours(generate_now, &generate_doc.rules.a8) {
            self.record_group_action(
                group_id,
                thread_name,
                message_id,
                "skipped",
                "outside_work_hours",
            );
            return;
        }
        if !self.gates.ai_configured(&self.account) {
            self.record_group_action(
                group_id,
                thread_name,
                message_id,
                "skipped",
                "ai_not_configured",
            );
            return;
        }
        let gate = self.gates.gate(&self.account);
        if gate.model.is_empty() {
            self.record_group_action(
                group_id,
                thread_name,
                message_id,
                "skipped",
                "ai_not_configured",
            );
            return;
        }
        let recent_for_ai = self.hub.list_messages(group_id, 50).unwrap_or_default();
        let row = group_row_for(&generate_doc, group_id);
        let group_prompt = row
            .map(|row| row.prompt.trim())
            .filter(|prompt| !prompt.is_empty());
        let support = load_support(&self.store, &self.account);
        let system_prompt = match group_prompt {
            Some(prompt) => prompt.to_owned(),
            None => effective_prompt(Some(&support), ""),
        };
        let built = build_draft_messages(&recent_for_ai, &system_prompt);
        let messages_json: Vec<serde_json::Value> =
            built.iter().map(|item| item.to_json()).collect();
        let mut body = serde_json::json!({
            "model": gate.model,
            "stream": true,
            "messages": messages_json,
        });
        if !gate.reasoning.is_empty() {
            body["reasoning_effort"] = serde_json::Value::String(gate.reasoning.clone());
        }
        let reply = match self.hub.stream_ai_chat(&body) {
            Ok(text) => text,
            Err(_) => {
                self.record_group_action(
                    group_id,
                    thread_name,
                    message_id,
                    "failed",
                    "generation_failed",
                );
                return;
            }
        };
        let output_check = check_auto_reply_output(&reply, generate_doc.rules.a7);
        let text = match output_check {
            super::risk::AutoReplyCheck::Ok { text } => text,
            other => {
                self.record_group_action(
                    group_id,
                    thread_name,
                    message_id,
                    "failed",
                    other.reason().unwrap_or("empty"),
                );
                return;
            }
        };
        let mut final_text = text;
        let mut mentions: Option<TextMentions> = None;
        if generate_doc.rules.c4 {
            let sender_id = message
                .sender_id
                .as_deref()
                .map(str::trim)
                .unwrap_or("")
                .to_owned();
            if sender_id.is_empty() {
                self.record_group_action(
                    group_id,
                    thread_name,
                    message_id,
                    "skipped",
                    "sender_unknown",
                );
                return;
            }
            let members = self
                .hub
                .list_group_members(group_id, 50, None, "")
                .map(|page| page.items)
                .unwrap_or_default();
            let label = members
                .iter()
                .find(|member| member.id == sender_id)
                .map(member_mention_label)
                .unwrap_or_default();
            if label.is_empty() {
                self.record_group_action(
                    group_id,
                    thread_name,
                    message_id,
                    "skipped",
                    "sender_unresolved",
                );
                return;
            }
            let prefix = format!("@{label}\u{2005}");
            let prefix_units = prefix.encode_utf16().count() as u32;
            final_text = format!("{prefix}{final_text}");
            mentions = Some(TextMentions {
                user_ids: vec![sender_id],
                all: false,
                positions: vec![TextMentionPosition {
                    start: 0,
                    end: prefix_units,
                    index: 0,
                }],
            });
        }
        // Re-check every gate and the stored message right before sending.
        let recheck_now = now_millis();
        let recheck_doc = load_support_rules(&self.store, &self.account);
        let recheck_items = self.hub.list_messages(group_id, 50).unwrap_or_default();
        let recheck_message = recheck_items
            .iter()
            .find(|item| item.id == message_id)
            .cloned();
        let redecision = self.arrival_outcome(
            &recheck_doc,
            group_id,
            recheck_message.as_ref(),
            recheck_now,
        );
        if !redecision.allow {
            self.record_group_action(
                group_id,
                thread_name,
                message_id,
                "skipped",
                group_arrival_label(&redecision),
            );
            return;
        }
        record_own_send_pending(
            &self.store,
            &self.account,
            group_id,
            &intent_key,
            &intent_key,
        );
        let options = SendTextOptions {
            quote: None,
            mentions,
            idempotency_key: Some(intent_key.clone()),
        };
        if !self.send_gate.enabled() {
            self.record_group_action(
                group_id,
                thread_name,
                message_id,
                "skipped",
                "send_disabled",
            );
            return;
        }
        let intent = match self.hub.send_text(group_id, &final_text, options) {
            Ok(intent) => intent,
            Err(_) => {
                self.record_group_action(
                    group_id,
                    thread_name,
                    message_id,
                    "failed",
                    "needs_review",
                );
                return;
            }
        };
        let final_intent = if send_is_terminal(&intent.state) {
            intent
        } else {
            let hub = self.hub.clone();
            let mut fetch = |send_id: &str| hub.get_send(send_id);
            poll_send(&mut fetch, &intent.id, &mut |ms| {
                std::thread::sleep(std::time::Duration::from_millis(ms))
            })
            .unwrap_or(intent)
        };
        match final_intent.state.as_str() {
            "accepted" => {
                record_group_send(&self.store, &self.account, group_id, Some(now_millis()));
                record_group_question(
                    &self.store,
                    &self.account,
                    group_id,
                    message.body.as_deref().unwrap_or(""),
                    Some(now_millis()),
                );
                self.record_group_action(group_id, thread_name, message_id, "success", "sent");
            }
            "failed" | "cancelled" => {
                self.record_group_action(
                    group_id,
                    thread_name,
                    message_id,
                    "failed",
                    "send_failed",
                );
            }
            _ => {
                self.record_group_action(
                    group_id,
                    thread_name,
                    message_id,
                    "failed",
                    "needs_review",
                );
            }
        }
    }

    /// Record that a person spoke in one group (only a person's send reaches
    /// this path; local-send origin and own-send identities are filtered out by
    /// the caller).
    pub fn note_human_send(&self, group_id: &str, at: Option<i64>) {
        if self.account.trim().is_empty() || group_id.trim().is_empty() {
            return;
        }
        super::human_at::record_human_message(&self.store, &self.account, group_id, at);
    }
}

fn member_mention_label(member: &GroupMember) -> String {
    let pick = |value: Option<&str>| {
        value
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
    };
    pick(member.mention_name.as_deref())
        .or_else(|| pick(member.display_name.as_deref()))
        .or_else(|| pick(Some(member.username.as_str())))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{MessageMentions, Thread};
    use crate::support::rules::{
        SupportGroupRange, SupportGroupRule, SupportRulesDocument, SupportThreadOverride,
    };
    use crate::support::store::SupportStore;

    fn temp_store() -> (SupportStore, tempfile::TempDir) {
        let dir = tempfile::tempdir().expect("tempdir");
        (SupportStore::with_root(dir.path()), dir)
    }

    fn group_doc() -> SupportRulesDocument {
        let mut rules = crate::support::rules::default_support_rules();
        rules.c1 = true;
        rules.c2 = vec![SupportGroupRule {
            id: "room@chatroom".into(),
            name: "Room".into(),
            selected: true,
            mode: SupportThreadOverride::Follow,
            prompt: String::new(),
            range: SupportGroupRange::Follow,
        }];
        rules.c3 = crate::support::rules::SupportGroupScope::MentionsSelf;
        SupportRulesDocument {
            master_enabled: true,
            rules,
            ..Default::default()
        }
    }

    fn incoming(text: &str, self_mention: bool, all: bool) -> Message {
        Message {
            id: "m1".into(),
            kind: 1,
            direction: Some("incoming".into()),
            body: Some(text.into()),
            sender_id: Some("alice".into()),
            created_at: Some("2026-01-01T00:00:00Z".into()),
            mentions: Some(MessageMentions {
                state: MENTIONS_STATE_KNOWN.into(),
                user_ids: vec![],
                self_mention: Some(self_mention),
                all: Some(all),
                source: None,
            }),
            ..Default::default()
        }
    }

    fn decide<'a>(
        doc: &'a SupportRulesDocument,
        message: Option<&'a Message>,
        scopes: (&'a [i64], &'a [i64]),
        dedup: &'a BTreeMap<String, GroupDedupEntry>,
    ) -> GroupArrivalOutcome {
        let input = GroupArrivalInput {
            doc,
            group_id: "room@chatroom",
            message,
            now: 1_000_000,
            group_sent_at: scopes.0,
            account_group_sent_at: scopes.1,
            dedup,
            last_human_at: None,
            human_hold: false,
            ack: GroupMentionAck::default(),
        };
        decide_group_arrival(&input)
    }

    fn reason_of(outcome: &GroupArrivalOutcome) -> GroupRejectReason {
        outcome.reason.expect("rejected outcome carries a reason")
    }

    #[test]
    fn allow_requires_master_selection_mention_and_text() {
        let doc = group_doc();
        let empty = BTreeMap::new();
        let msg = incoming("@me hi", true, false);
        assert!(decide(&doc, Some(&msg), (&[], &[]), &empty).allow);
        let mut off = group_doc();
        off.master_enabled = false;
        assert_eq!(
            reason_of(&decide(&off, Some(&msg), (&[], &[]), &empty)),
            GroupRejectReason::MasterOff
        );
        let mut unselected = group_doc();
        unselected.rules.c2[0].selected = false;
        assert_eq!(
            reason_of(&decide(&unselected, Some(&msg), (&[], &[]), &empty)),
            GroupRejectReason::GroupUnselected
        );
        let no_mention = incoming("hi all", false, false);
        assert_eq!(
            reason_of(&decide(&doc, Some(&no_mention), (&[], &[]), &empty)),
            GroupRejectReason::NoMention
        );
        let image = Message {
            kind: 3,
            ..msg.clone()
        };
        assert_eq!(
            reason_of(&decide(&doc, Some(&image), (&[], &[]), &empty)),
            GroupRejectReason::NotText
        );
    }

    #[test]
    fn c1_off_requires_explicit_on_group_mode() {
        let mut doc = group_doc();
        doc.rules.c1 = false;
        doc.rules.c2[0].mode = SupportThreadOverride::Follow;
        let msg = incoming("@me hi", true, false);
        let empty = BTreeMap::new();
        assert_eq!(
            reason_of(&decide(&doc, Some(&msg), (&[], &[]), &empty)),
            GroupRejectReason::GroupMasterOff
        );
        doc.rules.c2[0].mode = SupportThreadOverride::On;
        assert!(decide(&doc, Some(&msg), (&[], &[]), &empty).allow);
    }

    #[test]
    fn mention_all_needs_ack_and_keyword_sets_hold() {
        let mut doc = group_doc();
        doc.rules.c3 = crate::support::rules::SupportGroupScope::MentionsSelfOrAll;
        let empty = BTreeMap::new();
        let msg_all = incoming("@all hi", false, true);
        let mut input = GroupArrivalInput {
            doc: &doc,
            group_id: "room@chatroom",
            message: Some(&msg_all),
            now: 1_000_000,
            group_sent_at: &[],
            account_group_sent_at: &[],
            dedup: &empty,
            last_human_at: None,
            human_hold: false,
            ack: GroupMentionAck::default(),
        };
        assert_eq!(
            reason_of(&decide_group_arrival(&input)),
            GroupRejectReason::NeedsAck
        );
        input.ack.account = true;
        assert!(decide_group_arrival(&input).allow);
        // A4 keyword reply sets a hold and rejects the same arrival.
        let keyword_msg = incoming("@me 我要投诉", true, false);
        let keyword_outcome = decide(&group_doc(), Some(&keyword_msg), (&[], &[]), &empty);
        assert!(!keyword_outcome.allow);
        assert_eq!(reason_of(&keyword_outcome), GroupRejectReason::HumanHold);
        assert_eq!(keyword_outcome.keyword.as_deref(), Some("投诉"));
    }

    #[test]
    fn dedup_blocks_repeat_question_within_window() {
        let doc = group_doc();
        let mut msg = incoming("@me 请问价格", true, false);
        msg.body = Some("请问价格".into());
        let mut dedup = BTreeMap::new();
        dedup.insert(
            "room@chatroom".into(),
            GroupDedupEntry {
                text: normalize_question_text("请问价格"),
                at: 1_000_000 - 60_000,
            },
        );
        assert_eq!(
            reason_of(&decide(&doc, Some(&msg), (&[], &[]), &dedup)),
            GroupRejectReason::DuplicateQuestion
        );
    }

    #[test]
    fn frequency_ceilings_block_group_and_account_layers() {
        let doc = group_doc();
        let msg = incoming("@me hi", true, false);
        let empty = BTreeMap::new();
        let now = 1_000_000;
        let recent = vec![now - 10; 6];
        assert_eq!(
            reason_of(&decide(&doc, Some(&msg), (&recent, &[]), &empty)),
            GroupRejectReason::LimitedGroup
        );
        let many = vec![now - 10; 20];
        assert_eq!(
            reason_of(&decide(&doc, Some(&msg), (&[], &many), &empty)),
            GroupRejectReason::LimitedAccount
        );
    }

    #[test]
    fn runtime_document_round_trips_hold_dedup_and_own_sends() {
        let (store, _dir) = temp_store();
        set_group_human_hold(&store, "a", "room@chatroom", "投诉");
        assert!(is_group_human_hold_active(&store, "a", "room@chatroom"));
        assert_eq!(
            group_human_hold_keyword(&store, "a", "room@chatroom").as_deref(),
            Some("投诉")
        );
        record_group_question(&store, "a", "room@chatroom", "  Price   Now ", None);
        let runtime = load_group_auto_runtime(&store, "a", None);
        assert_eq!(runtime.dedup["room@chatroom"].text, "price now");
        record_own_send_pending(&store, "a", "room@chatroom", "intent-1", "client-1");
        note_send_update(&store, "a", "intent-1", "client-1", "local-1");
        assert!(is_own_send(&store, "a", "room@chatroom", "local-1"));
        assert!(clear_group_human_hold(&store, "a", "room@chatroom"));
        assert!(!is_group_human_hold_active(&store, "a", "room@chatroom"));
        assert_eq!(group_pause_state(&store, "a", "room@chatroom", 1), "live");
        // Thread model sanity: a group thread is not support-eligible.
        let thread = Thread {
            id: "room@chatroom".into(),
            kind: "group".into(),
            ..Default::default()
        };
        assert!(!super::super::state::support_eligible(Some(&thread), None));
    }
}

#[cfg(test)]
mod pipeline_tests;
