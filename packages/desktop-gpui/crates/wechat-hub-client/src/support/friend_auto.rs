//! Automatic acceptance of inbound friend requests (PRD 6.4, section B).
//!
//! Mirrors the frontend's `support-friend-auto.ts`: an interval-driven scan
//! (the executor calls [`FriendAuto::poll`] every 20 s), the gates
//! (`masterEnabled`, B1, B2, ack), baseline handling, B3/B4 keywords,
//! preflight, B6/B7 ceilings clamped to the daemon's hard limits, accept and
//! poll to a terminal state, the ledger record and the optional B5 welcome.
//! A daemon failure halts automatic accepts for the round until the feature is
//! re-armed (disabled-to-enabled edge) or a new instance starts.

use super::auto::SupportHub;
use super::human_at::clear_human_message;
use super::records::{ActionRecordFields, ActionRecordInput, append_action_record};
use super::risk::count_within_window;
use super::rules::{SupportFriendLimitAction, SupportRulesDocument, load_support_rules};
use super::sent_ledger::{load_sent_ledger, record_friend_accept};
use super::store::{SupportStore, now_millis};
use crate::models::{FriendRequestItem, Operation};
use std::collections::HashSet;
use std::sync::{Arc, Mutex};

/// How often a running instance re-reads the friend-request list.
pub const FRIEND_AUTO_POLL_INTERVAL_MS: u64 = 20_000;

const HOUR_WINDOW_MS: i64 = 60 * 60 * 1000;
const DAY_WINDOW_MS: i64 = 24 * 60 * 60 * 1000;
/// One accept submission per minute at most (the daemon's `MIN_INTERVAL_SECS`).
pub const DAEMON_ACCEPT_INTERVAL_MS: i64 = 60_000;
/// Twenty accept submissions per day at most (the daemon's `DAILY_LIMIT`).
pub const DAEMON_DAILY_ACCEPT_LIMIT: u32 = 20;
/// The same one-per-minute pacing read as an hourly ceiling: 60 submissions.
pub const DAEMON_HOURLY_ACCEPT_LIMIT: u32 = 60;
/// PRD spacing between two accept submissions.
const PRD_ACCEPT_SPACING_MS: i64 = 5_000;
/// Effective spacing: the larger of the PRD rule and the daemon's 60 s.
pub const ACCEPT_THROTTLE_MS: i64 = if DAEMON_ACCEPT_INTERVAL_MS > PRD_ACCEPT_SPACING_MS {
    DAEMON_ACCEPT_INTERVAL_MS
} else {
    PRD_ACCEPT_SPACING_MS
};
const OPERATION_POLL_ATTEMPTS: u32 = 20;
const OPERATION_POLL_INTERVAL_MS: u64 = 1_500;
const THREAD_LOOKUP_LIMIT: u32 = 100;
const DAEMON_HALT_REASON: &str = "daemon";

fn is_terminal_operation(state: &str) -> bool {
    matches!(state, "accepted" | "failed" | "needs_review" | "cancelled")
}

/// Split a keyword list on ASCII and full-width commas, case-folded, blanks
/// and repeats dropped.
pub fn keyword_list(value: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for part in value.split([',', '，']) {
        let keyword = part.trim().to_lowercase();
        if !keyword.is_empty() && !out.contains(&keyword) {
            out.push(keyword);
        }
    }
    out
}

fn request_text(item: &FriendRequestItem) -> String {
    [
        item.greeting.as_deref(),
        item.nickname.as_deref(),
        item.alias.as_deref(),
        Some(item.username.as_str()),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" ")
    .to_lowercase()
}

fn hit_keyword(text: &str, keywords: &[String]) -> Option<String> {
    keywords
        .iter()
        .find(|keyword| !keyword.is_empty() && text.contains(keyword.as_str()))
        .cloned()
}

/// Every condition section B needs before a request may be accepted.
pub fn friend_auto_enabled(document: &SupportRulesDocument) -> bool {
    if !document.master_enabled || !document.rules.b1 || !document.rules.b2 {
        return false;
    }
    document.acknowledged.get("friend") == Some(&true)
        && document.acknowledged.get("source-scope") == Some(&true)
}

/// B1's first half: open the daemon's per-account contact-request gate.
pub fn open_friend_accept_gate(hub: &dyn SupportHub) -> bool {
    hub.set_contact_request_gate(true).is_ok()
}

/// Effective B6/B7 ceiling, clamped to the daemon's hard limits. An unusable
/// ceiling returns `None` (blocks) because B6/B7 are risk controls.
pub fn effective_accept_limit(reason: &str, limit: u32) -> Option<u32> {
    if limit == 0 {
        return None;
    }
    Some(match reason {
        "B6" => limit.min(DAEMON_HOURLY_ACCEPT_LIMIT),
        _ => limit.min(DAEMON_DAILY_ACCEPT_LIMIT),
    })
}

#[derive(Clone, Debug, Default)]
pub struct FriendActionTarget {
    pub object_id: Option<String>,
    pub object_name: String,
}

fn applicant_target(item: &FriendRequestItem) -> FriendActionTarget {
    let name = item
        .nickname
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .or_else(|| {
            item.alias
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
        })
        .unwrap_or(item.username.as_str());
    FriendActionTarget {
        object_id: (!item.username.is_empty()).then(|| item.username.clone()),
        object_name: name.to_owned(),
    }
}

fn record_friend_action(
    store: &SupportStore,
    account: &str,
    target: &FriendActionTarget,
    action: &str,
    result: &str,
    reason: &str,
    dedupe_key: &str,
) -> bool {
    append_action_record(
        store,
        account,
        ActionRecordInput {
            master_enabled: true,
            record: ActionRecordFields {
                at: Some(now_millis()),
                kind: "friend_request".into(),
                object_id: target.object_id.clone(),
                object_name: target.object_name.clone(),
                action: action.into(),
                result: result.into(),
                reason: reason.into(),
                dedupe_key: Some(dedupe_key.to_owned()),
            },
        },
    )
    .is_some()
}

/// One live instance for one account. `Arc<Mutex<FriendAutoInner>>` so a scan
/// can hold state and the lifecycle can reset it.
#[derive(Clone)]
pub struct FriendAuto {
    account: String,
    store: SupportStore,
    hub: Arc<dyn SupportHub>,
    state: Arc<Mutex<FriendAutoState>>,
    send_gate: super::SendGate,
}

struct FriendAutoState {
    /// Applicant usernames already pending when the gates first opened.
    baseline: Option<HashSet<String>>,
    /// Stored request ids this instance has already handed to the daemon.
    attempted: HashSet<String>,
    in_flight: bool,
    last_accept_at: Option<i64>,
    /// A daemon failure ended automatic accepts for this enabled round.
    halted: bool,
    halt_reason: Option<String>,
    /// Whether the gates were open at the last rules write (re-arm edge).
    armed: bool,
    live: bool,
}

impl Default for FriendAutoState {
    fn default() -> Self {
        Self {
            baseline: None,
            attempted: HashSet::new(),
            in_flight: false,
            last_accept_at: None,
            halted: false,
            halt_reason: None,
            armed: false,
            live: true,
        }
    }
}

impl FriendAuto {
    pub fn new(account: impl Into<String>, store: SupportStore, hub: Arc<dyn SupportHub>) -> Self {
        Self::new_with_send_gate(account, store, hub, super::SendGate::from_env())
    }

    pub fn new_with_send_gate(
        account: impl Into<String>,
        store: SupportStore,
        hub: Arc<dyn SupportHub>,
        send_gate: super::SendGate,
    ) -> Self {
        let account = account.into();
        let armed = friend_auto_enabled(&load_support_rules(&store, &account));
        Self {
            account,
            send_gate,
            store,
            hub,
            state: Arc::new(Mutex::new(FriendAutoState {
                armed,
                ..Default::default()
            })),
        }
    }

    pub fn poll_interval_ms() -> u64 {
        FRIEND_AUTO_POLL_INTERVAL_MS
    }

    pub fn is_halted(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .halted
    }

    /// Rules-write entry point: the only thing that re-arms a halted instance
    /// is the disabled-to-enabled edge itself.
    pub fn on_rules_changed(&self, document: &SupportRulesDocument) {
        let enabled = friend_auto_enabled(document);
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let was_armed = state.armed;
        state.armed = enabled;
        if state.halted && !was_armed && enabled {
            state.halted = false;
            state.halt_reason = None;
            state.baseline = None;
        }
        drop(state);
        self.poll();
    }

    /// One scan of the pending request list.
    pub fn poll(&self) {
        {
            let state = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if !state.live || state.in_flight || state.halted {
                return;
            }
        }
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .in_flight = true;
        self.scan();
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .in_flight = false;
    }

    fn scan(&self) {
        let document = load_support_rules(&self.store, &self.account);
        if !friend_auto_enabled(&document) {
            self.state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .baseline = None;
            return;
        }
        let items = match self.hub.list_friend_requests() {
            Ok(list) => list.items,
            Err(_) => {
                // A failed read is not evidence about any request; one record
                // per day keeps the retry visible.
                let day_bucket = now_millis() / DAY_WINDOW_MS * DAY_WINDOW_MS;
                record_friend_action(
                    &self.store,
                    &self.account,
                    &FriendActionTarget::default(),
                    "friend_list_failed",
                    "failed",
                    "request_failed",
                    &format!("friend-list-failed:{day_bucket}"),
                );
                return;
            }
        };
        let baseline_ready = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if state.baseline.is_none() {
                // First pass after the gates opened: remember who was already
                // waiting and accept none of them.
                state.baseline = Some(
                    items
                        .iter()
                        .map(|item| item.username.clone())
                        .filter(|name| !name.is_empty())
                        .collect(),
                );
                return;
            }
            true
        };
        if !baseline_ready {
            return;
        }
        for item in items {
            {
                let state = self
                    .state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if !state.live || state.halted {
                    return;
                }
                let baseline = state.baseline.clone().unwrap_or_default();
                if item.id.is_empty()
                    || item.username.is_empty()
                    || baseline.contains(&item.username)
                    || state.attempted.contains(&item.id)
                {
                    continue;
                }
            }
            self.handle_candidate(&item, &document);
        }
    }

    fn halt_after_failure(&self, reason: &str) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if state.halted {
            return;
        }
        state.halted = true;
        state.halt_reason = Some(reason.to_owned());
    }

    fn ceiling_reached(
        &self,
        document: &SupportRulesDocument,
        reason: &str,
        count: u32,
        now: i64,
    ) -> bool {
        let limit = if reason == "B6" {
            effective_accept_limit(reason, document.rules.b6)
        } else {
            effective_accept_limit(reason, document.rules.b7)
        };
        if let Some(limit) = limit
            && count < limit
        {
            return false;
        }
        let window_ms = if reason == "B6" {
            HOUR_WINDOW_MS
        } else {
            DAY_WINDOW_MS
        };
        let record_only = document.rules.b8 == SupportFriendLimitAction::RecordOnly;
        let bucket = (now - window_ms) / window_ms * window_ms;
        let (action, reason_code) = if record_only {
            (
                "friend_limit_record_only",
                if reason == "B6" {
                    "hourly_friend_limit"
                } else {
                    "daily_friend_limit"
                },
            )
        } else {
            (
                "friend_limit_stop",
                if reason == "B6" {
                    "hourly_friend_limit"
                } else {
                    "daily_friend_limit"
                },
            )
        };
        record_friend_action(
            &self.store,
            &self.account,
            &FriendActionTarget::default(),
            action,
            "skipped",
            reason_code,
            &format!("friend-limit:{reason}:{bucket}"),
        );
        if !record_only {
            self.halt_after_failure(reason);
        }
        true
    }

    /// Poll the accept operation to a terminal state. `None` means it never
    /// settled, so the outcome is unknown and reported as `needs_review`.
    fn settle_operation(&self, operation: &Operation) -> Option<String> {
        if is_terminal_operation(&operation.state) {
            return Some(operation.state.clone());
        }
        if operation.id.is_empty() {
            return None;
        }
        for _ in 0..OPERATION_POLL_ATTEMPTS {
            std::thread::sleep(std::time::Duration::from_millis(OPERATION_POLL_INTERVAL_MS));
            let live = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .live;
            if !live {
                return None;
            }
            if let Ok(next) = self.hub.get_operation(&operation.id)
                && is_terminal_operation(&next.state)
            {
                return Some(next.state);
            }
        }
        None
    }

    fn send_welcome(&self, item: &FriendRequestItem, document: &SupportRulesDocument) {
        let template = &document.rules.b5;
        if !template.enabled || template.text.trim().is_empty() {
            return;
        }
        let target = applicant_target(item);
        let dedupe_key = format!("friend-welcome:{}", item.id);
        let threads = match self.hub.list_threads(THREAD_LOOKUP_LIMIT) {
            Ok(threads) => threads,
            Err(_) => {
                record_friend_action(
                    &self.store,
                    &self.account,
                    &target,
                    "friend_welcome_failed",
                    "failed",
                    "thread_lookup_failed",
                    &dedupe_key,
                );
                return;
            }
        };
        let thread = threads.iter().find(|candidate| {
            candidate.kind == "direct"
                && (candidate.peer_id.as_deref() == Some(item.username.as_str())
                    || candidate.id == item.username)
        });
        let Some(thread) = thread else {
            record_friend_action(
                &self.store,
                &self.account,
                &target,
                "friend_welcome_skipped",
                "skipped",
                "no_direct_thread",
                &format!("friend-welcome-skip:{}", item.id),
            );
            return;
        };
        let options = crate::models::SendTextOptions {
            quote: None,
            mentions: None,
            idempotency_key: Some(dedupe_key.clone()),
        };
        if !self.send_gate.enabled() {
            record_friend_action(
                &self.store,
                &self.account,
                &target,
                "friend_welcome_skipped",
                "skipped",
                "send_disabled",
                &dedupe_key,
            );
            return;
        }
        match self.hub.send_text(&thread.id, &template.text, options) {
            Ok(intent) => {
                let accepted = intent.state == "accepted";
                record_friend_action(
                    &self.store,
                    &self.account,
                    &target,
                    "friend_welcome",
                    if accepted { "success" } else { "failed" },
                    if accepted {
                        "accepted"
                    } else {
                        intent.state.as_str()
                    },
                    &dedupe_key,
                );
            }
            Err(_) => {
                record_friend_action(
                    &self.store,
                    &self.account,
                    &target,
                    "friend_welcome",
                    "failed",
                    "send_failed",
                    &dedupe_key,
                );
            }
        }
    }

    fn handle_candidate(&self, item: &FriendRequestItem, document: &SupportRulesDocument) {
        let target = applicant_target(item);
        let text = request_text(item);
        // B4: a blocklist hit is permanent for this request.
        if hit_keyword(&text, &keyword_list(&document.rules.b4)).is_some() {
            self.state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .attempted
                .insert(item.id.clone());
            record_friend_action(
                &self.store,
                &self.account,
                &target,
                "friend_skip_blocklist",
                "skipped",
                "blocklist_keyword",
                &format!("friend-skip-blocklist:{}", item.id),
            );
            return;
        }
        // B3: an empty list passes everything, a filled one must be hit.
        let passing = keyword_list(&document.rules.b3);
        if !passing.is_empty() && hit_keyword(&text, &passing).is_none() {
            record_friend_action(
                &self.store,
                &self.account,
                &target,
                "friend_skip_keyword",
                "skipped",
                "no_pass_keyword",
                &format!("friend-skip-keyword:{}", item.id),
            );
            return;
        }
        // Preflight: the daemon's own read of the stored request.
        let preflight = match self.hub.preflight_friend_request(&item.username) {
            Ok(preflight) => preflight,
            Err(_) => {
                record_friend_action(
                    &self.store,
                    &self.account,
                    &target,
                    "friend_preflight_failed",
                    "failed",
                    "request_failed",
                    &format!("friend-preflight-failed:{}", item.id),
                );
                self.halt_after_failure(DAEMON_HALT_REASON);
                return;
            }
        };
        if !preflight.ready || !preflight.blocking.is_empty() {
            if !preflight.blocking.iter().any(|code| code == "gate_closed") {
                self.state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .attempted
                    .insert(item.id.clone());
                record_friend_action(
                    &self.store,
                    &self.account,
                    &target,
                    "friend_skip_preflight",
                    "skipped",
                    preflight
                        .blocking
                        .first()
                        .map(String::as_str)
                        .unwrap_or("not_ready"),
                    &format!("friend-skip-preflight:{}", item.id),
                );
            }
            return;
        }
        let now = now_millis();
        let accepts = load_sent_ledger(&self.store, &self.account, now).friend_accepts;
        if self.ceiling_reached(
            document,
            "B6",
            count_within_window(&accepts, now, HOUR_WINDOW_MS),
            now,
        ) {
            return;
        }
        if self.ceiling_reached(
            document,
            "B7",
            count_within_window(&accepts, now, DAY_WINDOW_MS),
            now,
        ) {
            return;
        }
        {
            let state = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(last) = state.last_accept_at
                && now - last < ACCEPT_THROTTLE_MS
            {
                return;
            }
        }
        // Re-read the gate right before the submission.
        let latest = load_support_rules(&self.store, &self.account);
        if !friend_auto_enabled(&latest) {
            self.state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .baseline = None;
            return;
        }
        // From here on the daemon may have accepted the request: remember the
        // id before the call so no failure can turn into a second accept.
        {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            state.attempted.insert(item.id.clone());
            state.last_accept_at = Some(now_millis());
        }
        let dedupe_key = format!("friend-accept:{}", item.id);
        let operation = match self.hub.accept_friend_request(&item.username) {
            Ok(operation) => operation,
            Err(_) => {
                record_friend_action(
                    &self.store,
                    &self.account,
                    &target,
                    "friend_accept",
                    "failed",
                    "request_failed",
                    &dedupe_key,
                );
                self.halt_after_failure(DAEMON_HALT_REASON);
                return;
            }
        };
        let state = self.settle_operation(&operation);
        if state.as_deref() == Some("accepted") {
            record_friend_accept(&self.store, &self.account, Some(now_millis()), now_millis());
            record_friend_action(
                &self.store,
                &self.account,
                &target,
                "friend_accept",
                "success",
                "accepted",
                &dedupe_key,
            );
            self.send_welcome(item, &latest);
            return;
        }
        let state = state.unwrap_or_else(|| "needs_review".into());
        record_friend_action(
            &self.store,
            &self.account,
            &target,
            "friend_accept",
            "failed",
            &state,
            &dedupe_key,
        );
        self.halt_after_failure(&state);
    }

    /// Tear the instance down.
    pub fn stop(&self) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.live = false;
        state.baseline = None;
        state.attempted.clear();
        state.armed = false;
        state.halted = false;
        state.halt_reason = None;
    }
}

/// Forget an account's human stamps when the workbench mark is removed.
pub fn clear_friend_human_anchor(store: &SupportStore, account: &str, thread_id: &str) {
    clear_human_message(store, account, thread_id);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{
        AiConfig, FriendRequestList, FriendRequestPreflight, GroupDetail, GroupMember,
        GroupSummary, ListResponse, Message, Operation, SendIntent, SendTextOptions, Thread,
    };
    use crate::support::rules::{SupportPause, SupportRulesDocument, SupportTemplate};
    use crate::support::sent_ledger::load_sent_ledger;
    use crate::support::store::SupportStore;
    use std::sync::Mutex as StdMutex;

    #[derive(Default)]
    struct FakeHub {
        requests: StdMutex<Vec<FriendRequestItem>>,
        preflights: StdMutex<std::collections::HashMap<String, FriendRequestPreflight>>,
        accepts: StdMutex<Vec<String>>,
        accepted: StdMutex<HashSet<String>>,
        threads: StdMutex<Vec<Thread>>,
        sends: StdMutex<Vec<(String, String, Option<String>)>>,
        fail_accept: StdMutex<Option<String>>,
        list_error: StdMutex<bool>,
    }

    impl FakeHub {
        fn accept_state(&self, username: &str) -> String {
            if self.accepted.lock().unwrap().contains(username) {
                "accepted".to_owned()
            } else {
                "queued".into()
            }
        }
    }

    impl SupportHub for FakeHub {
        fn list_messages(&self, _: &str, _: u32) -> anyhow::Result<Vec<Message>> {
            Ok(vec![])
        }
        fn send_text(
            &self,
            thread_id: &str,
            text: &str,
            options: SendTextOptions,
        ) -> anyhow::Result<SendIntent> {
            self.sends.lock().unwrap().push((
                thread_id.to_owned(),
                text.to_owned(),
                options.idempotency_key,
            ));
            Ok(SendIntent {
                id: "send-1".into(),
                state: "accepted".into(),
                ..Default::default()
            })
        }
        fn get_send(&self, _: &str) -> anyhow::Result<SendIntent> {
            Ok(SendIntent {
                id: "send-1".into(),
                state: "accepted".into(),
                ..Default::default()
            })
        }
        fn stream_ai_chat(&self, _: &serde_json::Value) -> anyhow::Result<String> {
            Ok(String::new())
        }
        fn list_threads(&self, _: u32) -> anyhow::Result<Vec<Thread>> {
            Ok(self.threads.lock().unwrap().clone())
        }
        fn list_groups(
            &self,
            _: u32,
            _: Option<&str>,
            _: &str,
        ) -> anyhow::Result<ListResponse<GroupSummary>> {
            Ok(ListResponse::default())
        }
        fn get_group(&self, _: &str) -> anyhow::Result<GroupDetail> {
            Ok(GroupDetail::default())
        }
        fn list_group_members(
            &self,
            _: &str,
            _: u32,
            _: Option<&str>,
            _: &str,
        ) -> anyhow::Result<ListResponse<GroupMember>> {
            Ok(ListResponse::default())
        }
        fn get_ai_config(&self) -> anyhow::Result<AiConfig> {
            Ok(AiConfig::default())
        }
        fn list_friend_requests(&self) -> anyhow::Result<FriendRequestList> {
            if *self.list_error.lock().unwrap() {
                return Err(anyhow::anyhow!("offline"));
            }
            Ok(FriendRequestList {
                items: self.requests.lock().unwrap().clone(),
            })
        }
        fn preflight_friend_request(
            &self,
            username: &str,
        ) -> anyhow::Result<FriendRequestPreflight> {
            Ok(self
                .preflights
                .lock()
                .unwrap()
                .get(username)
                .cloned()
                .unwrap_or(FriendRequestPreflight {
                    username: username.into(),
                    found: true,
                    ready: true,
                    ..Default::default()
                }))
        }
        fn accept_friend_request(&self, username: &str) -> anyhow::Result<Operation> {
            if let Some(error) = self.fail_accept.lock().unwrap().clone() {
                return Err(anyhow::anyhow!(error));
            }
            self.accepts.lock().unwrap().push(username.to_owned());
            self.accepted.lock().unwrap().insert(username.to_owned());
            Ok(Operation {
                id: format!("op-{username}"),
                kind: "friend_accept".into(),
                state: "queued".into(),
                ..Default::default()
            })
        }
        fn get_operation(&self, operation_id: &str) -> anyhow::Result<Operation> {
            let username = operation_id.strip_prefix("op-").unwrap_or(operation_id);
            let state = self.accept_state(username);
            Ok(Operation {
                id: operation_id.to_owned(),
                state,
                ..Default::default()
            })
        }
        fn set_contact_request_gate(&self, _: bool) -> anyhow::Result<()> {
            Ok(())
        }
    }

    fn temp_store() -> (SupportStore, tempfile::TempDir) {
        let dir = tempfile::tempdir().expect("tempdir");
        (SupportStore::with_root(dir.path()), dir)
    }

    fn enabled_doc(store: &SupportStore) -> SupportRulesDocument {
        let mut rules = crate::support::rules::default_support_rules();
        rules.b1 = true;
        rules.b2 = true;
        rules.b5 = SupportTemplate {
            enabled: true,
            text: "欢迎".into(),
        };
        let mut acknowledged = std::collections::BTreeMap::new();
        acknowledged.insert("friend".into(), true);
        acknowledged.insert("source-scope".into(), true);
        acknowledged.insert("welcome-friend".into(), true);
        let doc = SupportRulesDocument {
            master_enabled: true,
            rules,
            acknowledged,
            ..Default::default()
        };
        crate::support::rules::save_support_rules(store, "acct", doc)
    }

    fn request(id: &str, username: &str) -> FriendRequestItem {
        FriendRequestItem {
            id: id.into(),
            username: username.into(),
            nickname: Some("Nick".into()),
            ..Default::default()
        }
    }

    #[test]
    fn gates_require_master_b1_b2_and_both_acks() {
        let mut doc = SupportRulesDocument::default();
        assert!(!friend_auto_enabled(&doc));
        doc.master_enabled = true;
        doc.rules.b1 = true;
        doc.rules.b2 = true;
        assert!(!friend_auto_enabled(&doc));
        doc.acknowledged.insert("friend".into(), true);
        assert!(!friend_auto_enabled(&doc));
        doc.acknowledged.insert("source-scope".into(), true);
        assert!(friend_auto_enabled(&doc));
    }

    #[test]
    fn limits_clamp_to_daemon_hard_ceilings_and_zero_blocks() {
        assert_eq!(effective_accept_limit("B6", 5), Some(5));
        assert_eq!(effective_accept_limit("B6", 200), Some(60));
        assert_eq!(effective_accept_limit("B7", 50), Some(20));
        assert_eq!(effective_accept_limit("B7", 0), None);
    }

    #[test]
    fn keyword_lists_split_casefold_and_dedupe() {
        assert_eq!(keyword_list(" A, b，a ,, "), vec!["a", "b"]);
        assert_eq!(
            hit_keyword("hi alice", &["alice".into()]),
            Some("alice".into())
        );
        assert_eq!(hit_keyword("hi bob", &["alice".into()]), None);
    }

    #[test]
    fn baseline_skips_already_pending_then_accepts_new_request_and_sends_welcome() {
        let (store, _dir) = temp_store();
        enabled_doc(&store);
        let hub = Arc::new(FakeHub::default());
        hub.requests.lock().unwrap().push(request("r0", "old-user"));
        hub.threads.lock().unwrap().push(Thread {
            id: "new-user".into(),
            kind: "direct".into(),
            peer_id: Some("new-user".into()),
            ..Default::default()
        });
        let auto = FriendAuto::new_with_send_gate(
            "acct",
            store.clone(),
            hub.clone(),
            crate::support::SendGate::new(true),
        );
        auto.poll();
        assert!(hub.accepts.lock().unwrap().is_empty());
        hub.requests.lock().unwrap().push(request("r1", "new-user"));
        auto.poll();
        assert_eq!(hub.accepts.lock().unwrap().as_slice(), ["new-user"]);
        let sends = hub.sends.lock().unwrap();
        assert_eq!(sends.len(), 1);
        assert_eq!(sends[0].0, "new-user");
        assert_eq!(sends[0].1, "欢迎");
        assert_eq!(sends[0].2.as_deref(), Some("friend-welcome:r1"));
        let ledger = load_sent_ledger(&store, "acct", now_millis());
        assert_eq!(ledger.friend_accepts.len(), 1);
    }

    #[test]
    fn blocklist_skip_is_permanent_and_pass_keyword_gates() {
        let (store, _dir) = temp_store();
        let mut doc = enabled_doc(&store);
        doc.rules.b4 = "推广".into();
        doc.rules.b3 = "客服".into();
        crate::support::rules::save_support_rules(&store, "acct", doc);
        let hub = Arc::new(FakeHub::default());
        let auto = FriendAuto::new("acct", store.clone(), hub.clone());
        auto.poll(); // empty baseline
        let mut blocked = request("r1", "spammer");
        blocked.greeting = Some("推广合作".into());
        hub.requests.lock().unwrap().push(blocked);
        let mut candidate = request("r2", "buyer");
        candidate.greeting = Some("你好".into());
        hub.requests.lock().unwrap().push(candidate);
        auto.poll();
        // Neither blocklisted nor missing pass keyword accepted; r2 stays retryable.
        assert!(hub.accepts.lock().unwrap().is_empty());
        let records = crate::support::records::load_auto_records(&store, "acct");
        assert!(records.iter().any(|r| r.action == "friend_skip_blocklist"));
        assert!(records.iter().any(|r| r.action == "friend_skip_keyword"));
        // Clearing B3 lets r2 pass after the next poll.
        let mut cleared = load_support_rules(&store, "acct");
        cleared.rules.b3 = String::new();
        crate::support::rules::save_support_rules(&store, "acct", cleared);
        auto.poll();
        assert_eq!(hub.accepts.lock().unwrap().as_slice(), ["buyer"]);
    }

    #[test]
    fn daemon_failure_halts_until_rearmed_and_never_retries_unresolved_accept() {
        let (store, _dir) = temp_store();
        enabled_doc(&store);
        let hub = Arc::new(FakeHub::default());
        hub.requests.lock().unwrap().push(request("r1", "alice"));
        *hub.fail_accept.lock().unwrap() = Some("boom".into());
        let auto = FriendAuto::new("acct", store.clone(), hub.clone());
        auto.poll(); // baseline records r1
        hub.requests.lock().unwrap().push(request("r2", "bob"));
        auto.poll();
        assert!(auto.is_halted());
        // A halted round does not read or accept; releasing the fault alone
        // does not resume it.
        *hub.fail_accept.lock().unwrap() = None;
        hub.requests.lock().unwrap().push(request("r3", "carol"));
        auto.poll();
        assert!(hub.accepts.lock().unwrap().is_empty());
        // Disabling then enabling re-arms with a fresh baseline.
        let mut off = load_support_rules(&store, "acct");
        off.rules.b1 = false;
        let off = crate::support::rules::save_support_rules(&store, "acct", off);
        auto.on_rules_changed(&off);
        let mut on = load_support_rules(&store, "acct");
        on.rules.b1 = true;
        let on = crate::support::rules::save_support_rules(&store, "acct", on);
        auto.on_rules_changed(&on);
        assert!(!auto.is_halted());
        // r3 was pending at the fresh baseline, so a brand-new r4 is needed.
        // The re-armed instance keeps its 60 s accept pacing, so exercise the
        // acceptance on a fresh instance with the same store.
        hub.requests.lock().unwrap().push(request("r4", "dave"));
        let fresh = FriendAuto::new("acct", store.clone(), hub.clone());
        fresh.poll(); // baseline includes r3 and r4
        hub.requests.lock().unwrap().push(request("r5", "erin"));
        fresh.poll();
        assert_eq!(hub.accepts.lock().unwrap().as_slice(), ["erin"]);
        let _ = SupportPause::Minutes(5);
    }
}
