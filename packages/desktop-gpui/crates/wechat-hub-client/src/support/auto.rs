//! Direct-chat automatic replies (PRD 6.2).
//!
//! The decision pipeline mirrors the frontend's `support-auto.ts`: gates,
//! human pause, A4 keywords, authoritative history read, A3 welcome or AI
//! generation, A5 failover, a full revalidation before sending, the stable
//! idempotency key, send polling to a terminal state (never retried on
//! `needs_review`), ledger plus audit records. Every failure is fail-closed
//! and hands the chat to a human.
//!
//! Unlike the browser there is no cross-tab leader election: the GPUI app is
//! single-instance (`fs2` lock in `main.rs`), so this executor is always the
//! leader.

use super::ai_config_gate::SupportAiGateCache;
use super::executor::{AutoExecutor, AutoTiming};
use super::human_at::{last_human_at, record_human_message};
use super::records::{
    ActionRecordFields, ActionRecordInput, PauseSkipGate, PauseSkipInput, append_action_record,
    append_pause_skip,
};
use super::risk::{
    AutoReplyCheck, FrequencyCheck, FrequencyInput, HumanPauseChoice,
    allows_auto_send_by_work_hours, check_auto_reply_output, check_frequency,
    direct_frequency_limits, failover_action, hit_human_keyword, is_auto_reply_due,
    is_human_pause_active, is_quiet_hours, next_auto_reply_due_at,
};
use super::rules::{
    SupportFailoverAction, SupportPause, SupportReplyTiming, SupportRulesDocument,
    effective_auto_reply_enabled, has_enabled_auto_switch, load_support_rules,
};
use super::sent_ledger::{record_send, sent_scopes};
use super::state::{
    SupportMode, ThreadPatch, build_draft_messages, effective_prompt, is_ai_not_configured,
    load_support, support_status, update_support_thread,
};
use super::store::{SupportStore, now_millis};
use crate::models::{Message, SendIntent};

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

/// Per-thread send spacing a paced send must wait for.
pub const PER_THREAD_SEND_INTERVAL_MS: i64 = 30_000;
pub const SEND_POLL_ATTEMPTS: u32 = 40;
pub const SEND_POLL_FIRST_MS: u64 = 150;
pub const SEND_POLL_LATER_MS: u64 = 700;

/// First-token and whole-request ceilings for one automatic reply.
pub const FIRST_TOKEN_TIMEOUT_MS: u64 = 20_000;
pub const TOTAL_TIMEOUT_MS: u64 = 120_000;

#[derive(Clone, Debug, Default)]
pub struct PendingIncoming {
    pub thread_id: String,
    pub thread_name: String,
    pub message_id: String,
    /// Event time (daemon clock), epoch ms.
    pub at: i64,
    /// Arrival of the first unanswered message, kept across later ones.
    pub first_incoming_at: i64,
    /// Best-effort event fields; the fetched message is authoritative at send time.
    pub message_type: Option<u32>,
    pub thread_kind: Option<String>,
    pub text: Option<String>,
    pub account_name: Option<String>,
}

impl PendingIncoming {
    pub fn new(
        thread_id: impl Into<String>,
        thread_name: impl Into<String>,
        message_id: impl Into<String>,
        at: i64,
    ) -> Self {
        Self {
            thread_id: thread_id.into(),
            thread_name: thread_name.into(),
            message_id: message_id.into(),
            at,
            first_incoming_at: at,
            ..Default::default()
        }
    }
}

/// Terminal states of a send intent.
pub fn send_is_terminal(state: &str) -> bool {
    matches!(state, "accepted" | "failed" | "needs_review" | "cancelled")
}

/// Poll a send until it reaches a terminal state or the attempts run out.
/// Returns the last observed intent; `None` only when no poll ever answered.
pub fn poll_send(
    fetch: &mut dyn FnMut(&str) -> anyhow::Result<SendIntent>,
    send_id: &str,
    sleep: &mut dyn FnMut(u64),
) -> Option<SendIntent> {
    let mut latest = None;
    for attempt in 0..SEND_POLL_ATTEMPTS {
        if attempt > 0 {
            sleep(if attempt < 5 {
                SEND_POLL_FIRST_MS
            } else {
                SEND_POLL_LATER_MS
            });
        }
        match fetch(send_id) {
            Ok(intent) => {
                let terminal = send_is_terminal(&intent.state);
                latest = Some(intent);
                if terminal {
                    return latest;
                }
            }
            Err(_) => continue,
        }
    }
    latest
}

fn pause_value(doc: &SupportRulesDocument) -> HumanPauseChoice {
    if !doc.rules.a12.enabled {
        return HumanPauseChoice::Off;
    }
    match &doc.rules.a12.pause {
        SupportPause::Manual => HumanPauseChoice::Manual,
        SupportPause::Minutes(minutes) => HumanPauseChoice::Minutes(*minutes),
    }
}

fn newest_incoming(messages: &[Message]) -> Option<&Message> {
    let incoming: Vec<&Message> = messages
        .iter()
        .filter(|message| message.direction.as_deref() == Some("incoming"))
        .collect();
    if incoming.is_empty() {
        return None;
    }
    let mut latest_at: Option<i64> = None;
    let mut latest: Option<&Message> = None;
    let mut unique = true;
    for message in &incoming {
        // An unknown timestamp cannot establish which inbound message is newest.
        let at = message
            .created_at
            .as_deref()
            .and_then(super::store::parse_rfc3339_millis)?;
        match latest_at {
            None => {
                latest_at = Some(at);
                latest = Some(message);
                unique = true;
            }
            Some(previous) if at > previous => {
                latest_at = Some(at);
                latest = Some(message);
                unique = true;
            }
            Some(previous) if at == previous => unique = false,
            _ => {}
        }
    }
    unique.then_some(latest).flatten()
}

fn has_newer_outgoing(messages: &[Message], customer: &Message) -> bool {
    let Some(customer_at) = customer
        .created_at
        .as_deref()
        .and_then(super::store::parse_rfc3339_millis)
    else {
        // An incomparable customer message may already have been answered.
        return true;
    };
    messages.iter().any(|message| {
        if message.direction.as_deref() != Some("outgoing") {
            return false;
        }
        match message
            .created_at
            .as_deref()
            .and_then(super::store::parse_rfc3339_millis)
        {
            Some(at) => at >= customer_at,
            None => true,
        }
    })
}

/// Stable idempotency key: the literal form when safe, otherwise FNV-1a hex.
pub fn stable_idempotency_key(prefix: &str, parts: &[&str]) -> String {
    let raw = format!("{prefix}:{}", parts.join(":"));
    let safe = raw.bytes().all(|byte| (0x21..=0x7e).contains(&byte)) && raw.len() <= 200;
    if safe {
        return raw;
    }
    let mut hash: u32 = 0x811c_9dc5;
    for character in raw.chars() {
        hash ^= character as u32;
        hash = hash.wrapping_mul(0x0100_0193);
    }
    format!("{prefix}:{hash:08x}")
}

/// A3 welcome text with the customer and account names.
pub fn interpolate_welcome(text: &str, incoming: &PendingIncoming, own_name: &str) -> String {
    text.replace("{客户昵称}", &thread_name_or(incoming))
        .replace(
            "{账号昵称}",
            if own_name.is_empty() {
                "客服"
            } else {
                own_name
            },
        )
}

fn thread_name_or(incoming: &PendingIncoming) -> String {
    if incoming.thread_name.trim().is_empty() {
        incoming.thread_id.clone()
    } else {
        incoming.thread_name.clone()
    }
}

/// How the engine reaches the daemon or a test double.
pub trait SupportHub: Send + Sync {
    fn list_messages(&self, thread_id: &str, limit: u32) -> anyhow::Result<Vec<Message>>;
    fn send_text(
        &self,
        thread_id: &str,
        text: &str,
        options: crate::models::SendTextOptions,
    ) -> anyhow::Result<SendIntent>;
    fn get_send(&self, send_id: &str) -> anyhow::Result<SendIntent>;
    fn stream_ai_chat(&self, body: &serde_json::Value) -> anyhow::Result<String>;
    fn list_threads(&self, limit: u32) -> anyhow::Result<Vec<crate::models::Thread>>;
    fn list_groups(
        &self,
        limit: u32,
        cursor: Option<&str>,
        search: &str,
    ) -> anyhow::Result<crate::models::ListResponse<crate::models::GroupSummary>>;
    fn get_group(&self, room_id: &str) -> anyhow::Result<crate::models::GroupDetail>;
    fn list_group_members(
        &self,
        room_id: &str,
        limit: u32,
        cursor: Option<&str>,
        search: &str,
    ) -> anyhow::Result<crate::models::ListResponse<crate::models::GroupMember>>;
    fn get_ai_config(&self) -> anyhow::Result<crate::models::AiConfig>;
    fn list_friend_requests(&self) -> anyhow::Result<crate::models::FriendRequestList>;
    fn preflight_friend_request(
        &self,
        username: &str,
    ) -> anyhow::Result<crate::models::FriendRequestPreflight>;
    fn accept_friend_request(&self, username: &str) -> anyhow::Result<crate::models::Operation>;
    fn get_operation(&self, operation_id: &str) -> anyhow::Result<crate::models::Operation>;
    fn set_contact_request_gate(&self, enabled: bool) -> anyhow::Result<()>;
}

/// The real hub client adapter for one account.
pub struct HubSupport {
    account: String,
    hub: Arc<crate::client::HubClient>,
}

impl HubSupport {
    pub fn new(account: impl Into<String>, hub: Arc<crate::client::HubClient>) -> Self {
        Self {
            account: account.into(),
            hub,
        }
    }
}

impl SupportHub for HubSupport {
    fn list_messages(&self, thread_id: &str, limit: u32) -> anyhow::Result<Vec<Message>> {
        self.hub
            .list_messages_page(&self.account, thread_id, limit, None)
            .map(|page| page.items)
    }

    fn send_text(
        &self,
        thread_id: &str,
        text: &str,
        options: crate::models::SendTextOptions,
    ) -> anyhow::Result<SendIntent> {
        self.hub
            .send_text_with(&self.account, thread_id, text, options)
    }

    fn get_send(&self, send_id: &str) -> anyhow::Result<SendIntent> {
        self.hub.get_send(&self.account, send_id)
    }

    fn stream_ai_chat(&self, body: &serde_json::Value) -> anyhow::Result<String> {
        self.hub.stream_ai_chat(&self.account, body, |_| {})
    }

    fn list_threads(&self, limit: u32) -> anyhow::Result<Vec<crate::models::Thread>> {
        self.hub
            .list_threads_page(&self.account, limit, None)
            .map(|page| page.items)
    }

    fn list_groups(
        &self,
        limit: u32,
        cursor: Option<&str>,
        search: &str,
    ) -> anyhow::Result<crate::models::ListResponse<crate::models::GroupSummary>> {
        self.hub.list_groups(&self.account, limit, cursor, search)
    }

    fn get_group(&self, room_id: &str) -> anyhow::Result<crate::models::GroupDetail> {
        self.hub.get_group(&self.account, room_id)
    }

    fn list_group_members(
        &self,
        room_id: &str,
        limit: u32,
        cursor: Option<&str>,
        search: &str,
    ) -> anyhow::Result<crate::models::ListResponse<crate::models::GroupMember>> {
        self.hub
            .list_group_members(&self.account, room_id, limit, cursor, search)
    }

    fn get_ai_config(&self) -> anyhow::Result<crate::models::AiConfig> {
        self.hub.get_ai_config(&self.account)
    }

    fn list_friend_requests(&self) -> anyhow::Result<crate::models::FriendRequestList> {
        self.hub.list_friend_requests(&self.account)
    }

    fn preflight_friend_request(
        &self,
        username: &str,
    ) -> anyhow::Result<crate::models::FriendRequestPreflight> {
        self.hub.preflight_friend_request(&self.account, username)
    }

    fn accept_friend_request(&self, username: &str) -> anyhow::Result<crate::models::Operation> {
        self.hub.accept_friend_request(&self.account, username)
    }

    fn get_operation(&self, operation_id: &str) -> anyhow::Result<crate::models::Operation> {
        self.hub.get_operation(&self.account, operation_id)
    }

    fn set_contact_request_gate(&self, enabled: bool) -> anyhow::Result<()> {
        self.hub.set_contact_request_gate(&self.account, enabled)
    }
}

#[derive(Default)]
struct AutoState {
    pending: HashMap<String, PendingIncoming>,
    waiting_for_ai: HashMap<String, PendingIncoming>,
    in_flight: HashSet<String>,
    attempted: HashSet<String>,
}

/// One account's automatic-reply automation: the shared engine state plus the
/// deadline executor whose callback runs the due pipeline.
#[derive(Clone)]
pub struct SupportAuto {
    account: String,
    store: SupportStore,
    gates: Arc<SupportAiGateCache>,
    hub: Arc<dyn SupportHub>,
    state: Arc<Mutex<AutoState>>,
    executor: AutoExecutor,
    send_gate: super::SendGate,
}

impl SupportAuto {
    pub fn new(
        account: impl Into<String>,
        store: SupportStore,
        gates: Arc<SupportAiGateCache>,
        hub: Arc<dyn SupportHub>,
    ) -> Self {
        Self::new_with_send_gate(account, store, gates, hub, super::SendGate::from_env())
    }

    /// Creates the engine with an explicit send gate (the PoC's
    /// `GPUI_POC_SEND` check) so tests can exercise sends without the env var.
    pub fn new_with_send_gate(
        account: impl Into<String>,
        store: SupportStore,
        gates: Arc<SupportAiGateCache>,
        hub: Arc<dyn SupportHub>,
        send_gate: super::SendGate,
    ) -> Self {
        let account = account.into();
        let state = Arc::new(Mutex::new(AutoState::default()));
        // The executor callback captures cloned handles directly, so no
        // reference cycle back to `Self` is needed.
        let callback = SupportAuto {
            account: account.clone(),
            store: store.clone(),
            gates: gates.clone(),
            hub: hub.clone(),
            state: state.clone(),
            executor: AutoExecutor::new(Arc::new(|_, _, _| 0), Arc::new(|_| {})),
            send_gate: send_gate.clone(),
        };
        let executor = AutoExecutor::new(
            Arc::new(|timing, first, last| {
                next_auto_reply_due_at(executor_to_timing(timing), first, last)
            }),
            Arc::new(move |deadline| callback.run_due(&deadline.thread_id)),
        );
        Self {
            account,
            store,
            gates,
            hub,
            state,
            executor,
            send_gate,
        }
    }

    pub fn send_gate(&self) -> &super::SendGate {
        &self.send_gate
    }

    pub fn executor(&self) -> &AutoExecutor {
        &self.executor
    }

    pub fn gates(&self) -> &SupportAiGateCache {
        &self.gates
    }

    pub fn store(&self) -> &SupportStore {
        &self.store
    }

    pub fn note_incoming(&self, incoming: PendingIncoming) {
        let doc = load_support_rules(&self.store, &self.account);
        let support = load_support(&self.store, &self.account);
        let record = support.threads.get(&incoming.thread_id);
        if support_status(record).is_none()
            || record.is_none_or(|record| record.mode != SupportMode::Ai)
        {
            self.cancel(&incoming.thread_id);
            return;
        }
        if incoming
            .thread_kind
            .as_deref()
            .is_some_and(|kind| kind != "direct")
        {
            return;
        }
        if !doc.master_enabled {
            append_pause_skip(
                &self.store,
                &self.account,
                PauseSkipInput {
                    at: Some(incoming.at),
                    kind: "auto_reply".into(),
                    thread_id: incoming.thread_id.clone(),
                    thread_name: thread_name_or(&incoming),
                    message_id: incoming.message_id.clone(),
                    gate: PauseSkipGate {
                        master_enabled: false,
                        ever_enabled: doc.ever_enabled,
                        saved_auto_switch_enabled: has_enabled_auto_switch(&doc.rules),
                    },
                },
            );
            return;
        }
        if !effective_auto_reply_enabled(&doc, &incoming.thread_id) {
            self.cancel(&incoming.thread_id);
            return;
        }
        if !self.gates.ai_configured(&self.account) {
            self.state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .waiting_for_ai
                .insert(incoming.thread_id.clone(), incoming);
            return;
        }
        if incoming.message_type.is_some_and(|kind| kind != 1) {
            self.cancel(&incoming.thread_id);
            self.record_action(
                &doc,
                &incoming,
                "auto_reply",
                "skipped",
                "not_text",
                Some(format!("not_text:{}", incoming.message_id)),
            );
            return;
        }
        if is_human_pause_active(
            incoming.at,
            last_human_at(&self.store, &self.account, &incoming.thread_id),
            pause_value(&doc),
        ) {
            self.cancel(&incoming.thread_id);
            self.record_action(
                &doc,
                &incoming,
                "auto_reply",
                "skipped",
                "human_pause",
                Some(format!("human_pause:{}", incoming.message_id)),
            );
            return;
        }
        let first_incoming_at = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let mut first_incoming_at = incoming.first_incoming_at;
            if let Some(previous) = state
                .pending
                .get(&incoming.thread_id)
                .or_else(|| state.waiting_for_ai.get(&incoming.thread_id))
            {
                first_incoming_at = previous.first_incoming_at;
            }
            state.waiting_for_ai.remove(&incoming.thread_id);
            state.pending.insert(
                incoming.thread_id.clone(),
                PendingIncoming {
                    first_incoming_at,
                    ..incoming.clone()
                },
            );
            first_incoming_at
        };
        self.executor.note_incoming(
            &incoming.thread_id,
            incoming.at,
            timings_to_executor(doc.rules.a2),
            Some(first_incoming_at),
        );
    }

    /// Re-check arrivals that were waiting for AI configuration.
    pub fn recheck_waiting(&self) {
        if !self.gates.ai_configured(&self.account) {
            return;
        }
        let waiting: Vec<PendingIncoming> = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .waiting_for_ai
            .values()
            .cloned()
            .collect();
        for incoming in waiting {
            self.note_incoming(incoming);
        }
        self.executor.wake();
    }

    /// Record a person-authored accepted send: write the human anchor and drop
    /// any queued automatic reply for the thread.
    pub fn note_human_send(&self, thread_id: &str, at: Option<i64>) {
        let support = load_support(&self.store, &self.account);
        if !support
            .threads
            .get(thread_id)
            .is_some_and(|record| record.marked)
        {
            return;
        }
        record_human_message(&self.store, &self.account, thread_id, at);
        self.cancel(thread_id);
    }

    /// Wake the executor so due deadlines fire.
    pub fn wake(&self) {
        self.executor.wake();
    }

    pub fn stop(&self) {
        self.executor.stop();
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.pending.clear();
        state.waiting_for_ai.clear();
    }

    fn cancel(&self, thread_id: &str) {
        self.executor.cancel(thread_id);
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.pending.remove(thread_id);
        state.waiting_for_ai.remove(thread_id);
    }

    fn record_action(
        &self,
        doc: &SupportRulesDocument,
        incoming: &PendingIncoming,
        action: &str,
        result: &str,
        reason: &str,
        dedupe_key: Option<String>,
    ) {
        if !doc.master_enabled {
            return;
        }
        append_action_record(
            &self.store,
            &self.account,
            ActionRecordInput {
                master_enabled: true,
                record: ActionRecordFields {
                    at: Some(now_millis()),
                    kind: "auto_reply".into(),
                    object_id: Some(incoming.thread_id.clone()),
                    object_name: thread_name_or(incoming),
                    action: action.into(),
                    result: result.into(),
                    reason: reason.into(),
                    dedupe_key,
                },
            },
        );
    }

    fn takeover(&self, incoming: &PendingIncoming) {
        let support = load_support(&self.store, &self.account);
        if let Some(record) = support.threads.get(&incoming.thread_id)
            && record.marked
        {
            update_support_thread(
                &self.store,
                &self.account,
                &incoming.thread_id,
                ThreadPatch {
                    mode: Some(SupportMode::Human),
                    pending_since: Some(None),
                    ..Default::default()
                },
            );
        }
    }

    fn generate_reply(
        &self,
        incoming: &PendingIncoming,
        messages: &[Message],
    ) -> Result<String, GenerationFailure> {
        let gate = self.gates.gate(&self.account);
        if gate.model.is_empty() {
            return Err(GenerationFailure::Generation);
        }
        let support = load_support(&self.store, &self.account);
        let system_prompt = effective_prompt(Some(&support), &incoming.thread_id);
        let built = build_draft_messages(messages, &system_prompt);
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
        match self.hub.stream_ai_chat(&body) {
            Ok(text) => Ok(text),
            Err(error) => {
                if is_ai_not_configured(&error) {
                    // The server proved the configuration is missing; refresh
                    // the gate so the chat waits for setup rather than failing.
                    match self.hub.get_ai_config() {
                        Ok(config) => {
                            self.gates.refresh(&self.account, Some(&config));
                        }
                        Err(_) => {
                            self.gates.refresh(&self.account, None);
                        }
                    }
                    Err(GenerationFailure::NotConfigured)
                } else {
                    Err(GenerationFailure::Generation)
                }
            }
        }
    }

    fn finish_pending(&self, thread_id: &str) {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .pending
            .remove(thread_id);
    }

    fn keep_for_ai(&self, incoming: &PendingIncoming) {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .waiting_for_ai
            .insert(incoming.thread_id.clone(), incoming.clone());
    }

    fn run_due(&self, thread_id: &str) {
        let incoming = {
            let state = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let Some(incoming) = state.pending.get(thread_id).cloned() else {
                return;
            };
            if state.in_flight.contains(thread_id) {
                drop(state);
                self.executor.defer(
                    thread_id,
                    now_millis() + 1_000,
                    Some(incoming.first_incoming_at),
                    Some(incoming.at),
                );
                return;
            }
            incoming
        };
        let due_at = self
            .executor
            .pending_due_at(thread_id)
            .unwrap_or(incoming.at);
        if !is_auto_reply_due(now_millis(), due_at) {
            return;
        }
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .in_flight
            .insert(thread_id.to_owned());
        self.run_pipeline(&incoming);
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .in_flight
            .remove(thread_id);
    }

    fn run_pipeline(&self, incoming: &PendingIncoming) {
        let thread_id = incoming.thread_id.as_str();
        // Step 1: account master switch, marked state, AI mode, override.
        let doc = load_support_rules(&self.store, &self.account);
        let support = load_support(&self.store, &self.account);
        let record = support.threads.get(thread_id);
        if !doc.master_enabled
            || record.is_none_or(|record| !record.marked || record.mode != SupportMode::Ai)
            || !effective_auto_reply_enabled(&doc, thread_id)
        {
            self.finish_pending(thread_id);
            return;
        }
        // Step 2: fail-closed AI gate.
        if !self.gates.ai_configured(&self.account) {
            self.keep_for_ai(incoming);
            return;
        }
        // Step 3: human pause and the event-text keyword prefilter.
        if is_human_pause_active(
            now_millis(),
            last_human_at(&self.store, &self.account, thread_id),
            pause_value(&doc),
        ) {
            self.finish_pending(thread_id);
            self.record_action(
                &doc,
                incoming,
                "auto_reply",
                "skipped",
                "human_pause",
                Some(format!("human_pause:{}", incoming.message_id)),
            );
            return;
        }
        if let Some(text) = incoming.text.as_deref()
            && hit_human_keyword(text, &doc.rules.a4).is_some()
        {
            self.takeover(incoming);
            self.finish_pending(thread_id);
            self.record_action(
                &doc,
                incoming,
                "auto_reply",
                "skipped",
                "human_keyword",
                Some(format!("human_keyword:{}", incoming.message_id)),
            );
            return;
        }
        // Authoritative history read.
        let messages = match self.hub.list_messages(thread_id, 50) {
            Ok(messages) => messages,
            Err(_) => {
                self.finish_pending(thread_id);
                self.record_action(
                    &doc,
                    incoming,
                    "auto_reply",
                    "failed",
                    "generation_failed",
                    Some(format!("generation_failed:{}", incoming.message_id)),
                );
                return;
            }
        };
        let Some(customer) = newest_incoming(&messages) else {
            self.finish_pending(thread_id);
            self.record_action(
                &doc,
                incoming,
                "auto_reply",
                "skipped",
                "no_customer_message",
                Some(format!("no_customer_message:{}", incoming.message_id)),
            );
            return;
        };
        if customer.kind != 1 {
            self.finish_pending(thread_id);
            self.record_action(
                &doc,
                incoming,
                "auto_reply",
                "skipped",
                "not_text",
                Some(format!("not_text:{}", incoming.message_id)),
            );
            return;
        }
        if has_newer_outgoing(&messages, customer) {
            self.finish_pending(thread_id);
            self.record_action(
                &doc,
                incoming,
                "auto_reply",
                "skipped",
                "already_answered",
                Some(format!("already_answered:{}", incoming.message_id)),
            );
            return;
        }
        let customer_id = customer.id.clone();
        let customer_text = customer.body.clone().unwrap_or_default();
        // Step 4: authoritative A4 keywords on the fetched customer message.
        let doc = load_support_rules(&self.store, &self.account);
        if hit_human_keyword(&customer_text, &doc.rules.a4).is_some() {
            self.takeover(incoming);
            self.finish_pending(thread_id);
            self.record_action(
                &doc,
                incoming,
                "auto_reply",
                "skipped",
                "human_keyword",
                Some(format!("human_keyword:{}", incoming.message_id)),
            );
            return;
        }
        // Step 5/6: quiet hours then work hours.
        let gate_now = now_millis();
        if is_quiet_hours(gate_now, &doc.rules.a9) {
            self.finish_pending(thread_id);
            self.record_action(
                &doc,
                incoming,
                "auto_reply",
                "skipped",
                "quiet_hours",
                Some(format!("quiet_hours:{}", incoming.message_id)),
            );
            return;
        }
        if !allows_auto_send_by_work_hours(gate_now, &doc.rules.a8) {
            self.finish_pending(thread_id);
            self.record_action(
                &doc,
                incoming,
                "auto_reply",
                "skipped",
                "outside_work_hours",
                Some(format!("outside_work_hours:{}", incoming.message_id)),
            );
            return;
        }
        // Step 7: frequency ceilings from the shared ledger.
        let scopes = sent_scopes(
            &self.store,
            &self.account,
            thread_id,
            Some(thread_id),
            None,
            gate_now,
        );
        let limits = direct_frequency_limits(&doc);
        if check_frequency(FrequencyInput {
            now: gate_now,
            limits,
            thread_sent_at: &scopes.thread_sent_at,
            customer_sent_at: &scopes.customer_sent_at,
            group_sent_at: &scopes.group_sent_at,
            account_group_sent_at: &scopes.account_sent_at,
        }) != FrequencyCheck::Allowed
        {
            self.finish_pending(thread_id);
            self.record_action(
                &doc,
                incoming,
                "auto_reply",
                "skipped",
                "over_frequency",
                Some(format!("over_frequency:{}", incoming.message_id)),
            );
            return;
        }
        // Pacing: defer until the per-thread send interval clears.
        if let Some(latest) = scopes.thread_sent_at.last().copied()
            && gate_now - latest < PER_THREAD_SEND_INTERVAL_MS
        {
            self.record_action(
                &doc,
                incoming,
                "auto_reply",
                "skipped",
                "send_pacing",
                Some(format!("send_pacing:{}", incoming.message_id)),
            );
            self.executor.defer(
                thread_id,
                latest + PER_THREAD_SEND_INTERVAL_MS,
                Some(incoming.first_incoming_at),
                Some(incoming.at),
            );
            return;
        }
        // A3 welcome only for the first unanswered message of the thread.
        let incoming_count = messages
            .iter()
            .filter(|message| message.direction.as_deref() == Some("incoming"))
            .count();
        let output = if doc.rules.a3.enabled
            && incoming_count == 1
            && scopes.thread_sent_at.is_empty()
        {
            interpolate_welcome(
                &doc.rules.a3.text,
                incoming,
                incoming.account_name.as_deref().unwrap_or(""),
            )
        } else {
            match self.generate_reply(incoming, &messages) {
                Ok(text) => text,
                Err(GenerationFailure::NotConfigured) => {
                    self.keep_for_ai(incoming);
                    return;
                }
                Err(GenerationFailure::Generation) => {
                    self.record_action(
                        &doc,
                        incoming,
                        "auto_reply",
                        "failed",
                        "generation_failed",
                        Some(format!("generation_failed:{}", incoming.message_id)),
                    );
                    match failover_action(&doc) {
                        SupportFailoverAction::RetryThenHuman => {
                            match self.generate_reply(incoming, &messages) {
                                Ok(text) => text,
                                Err(_) => {
                                    self.takeover(incoming);
                                    self.finish_pending(thread_id);
                                    self.record_action(
                                        &doc,
                                        incoming,
                                        "auto_reply",
                                        "failed",
                                        "generation_failed",
                                        Some(format!("generation_failed:{}", incoming.message_id)),
                                    );
                                    return;
                                }
                            }
                        }
                        SupportFailoverAction::Fallback => doc.rules.a6.clone(),
                        SupportFailoverAction::Human => {
                            self.takeover(incoming);
                            self.finish_pending(thread_id);
                            return;
                        }
                    }
                }
            }
        };
        // Step 8/9: revalidate every mutable gate and the latest customer message.
        let doc = load_support_rules(&self.store, &self.account);
        let support = load_support(&self.store, &self.account);
        let record = support.threads.get(thread_id);
        if !doc.master_enabled
            || record.is_none_or(|record| !record.marked || record.mode != SupportMode::Ai)
            || !effective_auto_reply_enabled(&doc, thread_id)
        {
            self.finish_pending(thread_id);
            return;
        }
        let send_now = now_millis();
        if is_human_pause_active(
            send_now,
            last_human_at(&self.store, &self.account, thread_id),
            pause_value(&doc),
        ) {
            self.finish_pending(thread_id);
            self.record_action(
                &doc,
                incoming,
                "auto_reply",
                "skipped",
                "human_pause",
                Some(format!("human_pause:{}", incoming.message_id)),
            );
            return;
        }
        let latest_messages = match self.hub.list_messages(thread_id, 50) {
            Ok(messages) => messages,
            Err(_) => {
                self.finish_pending(thread_id);
                self.record_action(
                    &doc,
                    incoming,
                    "auto_reply",
                    "failed",
                    "generation_failed",
                    Some(format!("generation_failed:{}", incoming.message_id)),
                );
                return;
            }
        };
        let latest_customer = newest_incoming(&latest_messages);
        let context_ok = latest_customer.is_some_and(|customer| {
            customer.id == customer_id && !has_newer_outgoing(&latest_messages, customer)
        });
        if !context_ok {
            self.finish_pending(thread_id);
            self.record_action(
                &doc,
                incoming,
                "auto_reply",
                "skipped",
                "context_changed",
                Some(format!("context_changed:{}", incoming.message_id)),
            );
            return;
        }
        let latest_text = latest_customer
            .and_then(|customer| customer.body.clone())
            .unwrap_or_default();
        if hit_human_keyword(&latest_text, &doc.rules.a4).is_some() {
            self.takeover(incoming);
            self.finish_pending(thread_id);
            self.record_action(
                &doc,
                incoming,
                "auto_reply",
                "skipped",
                "human_keyword",
                Some(format!("human_keyword:{}", incoming.message_id)),
            );
            return;
        }
        if is_quiet_hours(send_now, &doc.rules.a9) {
            self.finish_pending(thread_id);
            self.record_action(
                &doc,
                incoming,
                "auto_reply",
                "skipped",
                "quiet_hours",
                Some(format!("quiet_hours:{}", incoming.message_id)),
            );
            return;
        }
        if !allows_auto_send_by_work_hours(send_now, &doc.rules.a8) {
            self.finish_pending(thread_id);
            self.record_action(
                &doc,
                incoming,
                "auto_reply",
                "skipped",
                "outside_work_hours",
                Some(format!("outside_work_hours:{}", incoming.message_id)),
            );
            return;
        }
        let check = check_auto_reply_output(&output, doc.rules.a7);
        let text = match check {
            AutoReplyCheck::Ok { text } => text,
            AutoReplyCheck::Empty
            | AutoReplyCheck::TooLong
            | AutoReplyCheck::HasLink
            | AutoReplyCheck::HasContact => {
                self.takeover(incoming);
                self.finish_pending(thread_id);
                let reason = check.reason().unwrap_or("empty");
                self.record_action(
                    &doc,
                    incoming,
                    "auto_reply",
                    "failed",
                    reason,
                    Some(format!("{reason}:{}", incoming.message_id)),
                );
                return;
            }
        };
        // Step 10: stable idempotency, send, poll to a terminal state.
        let idempotency_key =
            stable_idempotency_key("auto-reply", &[thread_id, incoming.message_id.as_str()]);
        {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if !state.attempted.insert(idempotency_key.clone()) {
                drop(state);
                self.finish_pending(thread_id);
                self.record_action(
                    &doc,
                    incoming,
                    "auto_reply",
                    "skipped",
                    "duplicate_intent",
                    Some(format!("duplicate_intent:{}", incoming.message_id)),
                );
                return;
            }
        }
        let options = crate::models::SendTextOptions {
            quote: None,
            mentions: None,
            idempotency_key: Some(idempotency_key),
        };
        // The PoC send gate: never contact the hub unless explicitly enabled.
        if !self.send_gate.enabled() {
            self.takeover(incoming);
            self.finish_pending(thread_id);
            self.record_action(
                &doc,
                incoming,
                "auto_reply",
                "skipped",
                "send_disabled",
                Some(format!("send_disabled:{}", incoming.message_id)),
            );
            return;
        }
        let intent = match self.hub.send_text(thread_id, &text, options) {
            Ok(intent) => intent,
            Err(_) => {
                self.takeover(incoming);
                self.finish_pending(thread_id);
                self.record_action(
                    &doc,
                    incoming,
                    "auto_reply",
                    "failed",
                    "needs_review",
                    Some(format!("needs_review:{}", incoming.message_id)),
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
                let now = now_millis();
                record_send(
                    &self.store,
                    &self.account,
                    thread_id,
                    Some(thread_id),
                    None,
                    Some(now),
                    now,
                );
                self.record_action(
                    &doc,
                    incoming,
                    "auto_send",
                    "success",
                    "sent",
                    Some(format!("sent:{}", incoming.message_id)),
                );
                update_support_thread(
                    &self.store,
                    &self.account,
                    thread_id,
                    ThreadPatch {
                        pending_since: Some(None),
                        ..Default::default()
                    },
                );
                self.finish_pending(thread_id);
            }
            "failed" | "cancelled" => {
                self.finish_pending(thread_id);
                self.record_action(
                    &doc,
                    incoming,
                    "auto_reply",
                    "failed",
                    "send_failed",
                    Some(format!("send_failed:{}", incoming.message_id)),
                );
            }
            _ => {
                self.takeover(incoming);
                self.finish_pending(thread_id);
                self.record_action(
                    &doc,
                    incoming,
                    "auto_reply",
                    "failed",
                    "needs_review",
                    Some(format!("needs_review:{}", incoming.message_id)),
                );
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GenerationFailure {
    NotConfigured,
    Generation,
}

fn timings_to_executor(timing: SupportReplyTiming) -> AutoTiming {
    match timing {
        SupportReplyTiming::Immediate => AutoTiming::Immediate,
        SupportReplyTiming::Silent8 => AutoTiming::Silent8,
        SupportReplyTiming::Silent20 => AutoTiming::Silent20,
        SupportReplyTiming::Fixed30 => AutoTiming::Fixed30,
    }
}

fn executor_to_timing(timing: AutoTiming) -> SupportReplyTiming {
    match timing {
        AutoTiming::Immediate => SupportReplyTiming::Immediate,
        AutoTiming::Silent8 => SupportReplyTiming::Silent8,
        AutoTiming::Silent20 => SupportReplyTiming::Silent20,
        AutoTiming::Fixed30 => SupportReplyTiming::Fixed30,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{Message, SendIntent};

    #[test]
    fn stable_idempotency_key_hashes_unsafe_inputs() {
        let key = stable_idempotency_key("auto-reply", &["thread1", "m1"]);
        assert_eq!(key, "auto-reply:thread1:m1");
        let hashed = stable_idempotency_key("auto-reply", &["thread 1", "m/1"]);
        assert!(hashed.starts_with("auto-reply:"));
        assert_eq!(hashed.len(), "auto-reply:".len() + 8);
        assert_eq!(
            stable_idempotency_key("auto-reply", &["a b"]),
            stable_idempotency_key("auto-reply", &["a b"])
        );
    }

    #[test]
    fn welcome_interpolation_substitutes_both_names() {
        let incoming = PendingIncoming::new("t1", "Alice", "m1", 1);
        assert_eq!(
            interpolate_welcome("你好 {客户昵称}，我是{账号昵称}的助手", &incoming, "Shop"),
            "你好 Alice，我是Shop的助手"
        );
    }

    #[test]
    fn newest_incoming_requires_comparable_unique_timestamps() {
        let msg = |id: &str, created: Option<&str>| Message {
            id: id.into(),
            direction: Some("incoming".into()),
            created_at: created.map(str::to_owned),
            ..Default::default()
        };
        let messages = vec![
            msg("a", Some("2026-01-01T00:00:01Z")),
            msg("b", Some("2026-01-01T00:00:02Z")),
        ];
        assert_eq!(newest_incoming(&messages).map(|m| m.id.as_str()), Some("b"));
        let tied = vec![
            msg("a", Some("2026-01-01T00:00:02Z")),
            msg("b", Some("2026-01-01T00:00:02Z")),
        ];
        assert!(newest_incoming(&tied).is_none());
        let unknown = vec![msg("a", None)];
        assert!(newest_incoming(&unknown).is_none());
    }

    #[test]
    fn newer_outgoing_blocks_auto_reply() {
        let customer = Message {
            direction: Some("incoming".into()),
            created_at: Some("2026-01-01T00:00:02Z".into()),
            ..Default::default()
        };
        let earlier = vec![Message {
            direction: Some("outgoing".into()),
            created_at: Some("2026-01-01T00:00:01Z".into()),
            ..Default::default()
        }];
        assert!(!has_newer_outgoing(&earlier, &customer));
        let later = vec![Message {
            direction: Some("outgoing".into()),
            created_at: Some("2026-01-01T00:00:02Z".into()),
            ..Default::default()
        }];
        assert!(has_newer_outgoing(&later, &customer));
    }

    #[test]
    fn send_is_terminal_matches_states() {
        assert!(send_is_terminal("accepted"));
        assert!(send_is_terminal("needs_review"));
        assert!(!send_is_terminal("queued"));
    }

    #[test]
    fn poll_send_stops_at_terminal_state() {
        let mut calls = 0;
        let mut fetch = |_: &str| -> anyhow::Result<SendIntent> {
            calls += 1;
            Ok(SendIntent {
                id: "s1".into(),
                state: if calls >= 2 { "accepted" } else { "queued" }.into(),
                ..Default::default()
            })
        };
        let mut sleep = |_: u64| {};
        let result = poll_send(&mut fetch, "s1", &mut sleep).expect("intent");
        assert_eq!(result.state, "accepted");
        assert_eq!(calls, 2);
    }
}

#[cfg(test)]
mod pipeline_tests;
