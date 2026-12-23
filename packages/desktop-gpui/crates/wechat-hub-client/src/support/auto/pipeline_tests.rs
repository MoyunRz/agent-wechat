//! End-to-end direct-reply pipeline tests driven through `SupportAuto`.

use super::*;
use crate::models::{
    AiConfig, FriendRequestList, FriendRequestPreflight, GroupDetail, GroupMember, GroupSummary,
    ListResponse, Message, Operation, SendIntent, SendTextOptions, Thread,
};
use crate::support::ai_config_gate::SupportAiGateCache;
use crate::support::rules::{
    SupportPause, SupportRulesDocument, SupportTemplate, save_support_rules,
};
use crate::support::sent_ledger::load_sent_ledger;
use crate::support::store::SupportStore;
use std::sync::Mutex as StdMutex;
use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Default)]
struct FakeHub {
    messages: StdMutex<Vec<Message>>,
    sends: StdMutex<Vec<(String, String, Option<String>)>>,
    send_state: StdMutex<String>,
    ai_replies: StdMutex<Vec<String>>,
    ai_calls: AtomicUsize,
}

impl FakeHub {
    fn with_ai(reply: &str) -> Self {
        Self {
            ai_replies: StdMutex::new(vec![reply.into()]),
            ..Default::default()
        }
    }
}

impl SupportHub for FakeHub {
    fn list_messages(&self, _: &str, _: u32) -> anyhow::Result<Vec<Message>> {
        Ok(self.messages.lock().unwrap().clone())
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
            state: self.send_state.lock().unwrap().clone(),
            ..Default::default()
        })
    }
    fn get_send(&self, _: &str) -> anyhow::Result<SendIntent> {
        Ok(SendIntent {
            id: "send-1".into(),
            state: self.send_state.lock().unwrap().clone(),
            ..Default::default()
        })
    }
    fn stream_ai_chat(&self, _: &serde_json::Value) -> anyhow::Result<String> {
        self.ai_calls.fetch_add(1, Ordering::Relaxed);
        let mut replies = self.ai_replies.lock().unwrap();
        if replies.is_empty() {
            anyhow::bail!("no reply");
        }
        Ok(replies.remove(0))
    }
    fn list_threads(&self, _: u32) -> anyhow::Result<Vec<Thread>> {
        Ok(vec![])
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
        Ok(AiConfig {
            base_url: "https://api.example.com".into(),
            models: vec!["gpt".into()],
            model: "gpt".into(),
            key_configured: true,
            ..Default::default()
        })
    }
    fn list_friend_requests(&self) -> anyhow::Result<FriendRequestList> {
        Ok(FriendRequestList::default())
    }
    fn preflight_friend_request(&self, _: &str) -> anyhow::Result<FriendRequestPreflight> {
        Ok(FriendRequestPreflight::default())
    }
    fn accept_friend_request(&self, _: &str) -> anyhow::Result<Operation> {
        Ok(Operation::default())
    }
    fn get_operation(&self, _: &str) -> anyhow::Result<Operation> {
        Ok(Operation::default())
    }
    fn set_contact_request_gate(&self, _: bool) -> anyhow::Result<()> {
        Ok(())
    }
}

fn temp_store() -> (SupportStore, tempfile::TempDir) {
    let dir = tempfile::tempdir().expect("tempdir");
    (SupportStore::with_root(dir.path()), dir)
}

fn base_doc() -> SupportRulesDocument {
    let mut rules = crate::support::rules::default_support_rules();
    rules.a1 = true;
    rules.a2 = SupportReplyTiming::Immediate;
    rules.a7 = None;
    rules.a8.enabled = false;
    rules.a9.enabled = false;
    rules.a12.enabled = false;
    SupportRulesDocument {
        master_enabled: true,
        rules,
        ..Default::default()
    }
}

fn mark_support(store: &SupportStore, thread_id: &str) {
    crate::support::state::update_support_thread(
        store,
        "acct",
        thread_id,
        crate::support::state::ThreadPatch::from_record(&crate::support::state::mark_thread()),
    );
}

fn incoming(thread: &str, message_id: &str, text: &str, created: &str) -> Message {
    Message {
        id: message_id.into(),
        thread_id: thread.into(),
        kind: 1,
        direction: Some("incoming".into()),
        body: Some(text.into()),
        created_at: Some(created.into()),
        ..Default::default()
    }
}

fn gate_configured(hub: &FakeHub) -> Arc<SupportAiGateCache> {
    let gates = Arc::new(SupportAiGateCache::new());
    gates.refresh("acct", Some(&hub.get_ai_config().unwrap()));
    gates
}

#[test]
fn a3_welcome_sends_first_message_and_records_ledger() {
    let (store, _dir) = temp_store();
    let mut doc = base_doc();
    doc.rules.a3 = SupportTemplate {
        enabled: true,
        text: "你好 {客户昵称}".into(),
    };
    save_support_rules(&store, "acct", doc);
    mark_support(&store, "peer");
    let hub = Arc::new(FakeHub::with_ai("unused"));
    *hub.send_state.lock().unwrap() = "accepted".into();
    hub.messages
        .lock()
        .unwrap()
        .push(incoming("peer", "m1", "hello", "2026-01-01T00:00:01Z"));
    let auto = SupportAuto::new_with_send_gate(
        "acct",
        store.clone(),
        gate_configured(&hub),
        hub.clone(),
        crate::support::SendGate::new(true),
    );
    auto.note_incoming(PendingIncoming::new("peer", "Alice", "m1", now_millis()));
    auto.wake();
    let sends = hub.sends.lock().unwrap();
    assert_eq!(sends.len(), 1);
    assert_eq!(sends[0].1, "你好 Alice");
    assert!(
        sends[0]
            .2
            .as_deref()
            .is_some_and(|key| key.starts_with("auto-reply:"))
    );
    assert_eq!(hub.ai_calls.load(Ordering::Relaxed), 0);
    let ledger = load_sent_ledger(&store, "acct", now_millis());
    assert_eq!(ledger.threads.get("peer").map(Vec::len), Some(1));
    auto.stop();
}

#[test]
fn generated_reply_needs_review_never_retries() {
    let (store, _dir) = temp_store();
    save_support_rules(&store, "acct", base_doc());
    mark_support(&store, "peer");
    let hub = Arc::new(FakeHub::with_ai("好的，马上处理。"));
    *hub.send_state.lock().unwrap() = "needs_review".into();
    hub.messages
        .lock()
        .unwrap()
        .push(incoming("peer", "m1", "在吗", "2026-01-01T00:00:01Z"));
    let auto = SupportAuto::new_with_send_gate(
        "acct",
        store.clone(),
        gate_configured(&hub),
        hub.clone(),
        crate::support::SendGate::new(true),
    );
    auto.note_incoming(PendingIncoming::new("peer", "Alice", "m1", now_millis()));
    auto.wake();
    assert_eq!(hub.sends.lock().unwrap().len(), 1);
    assert_eq!(hub.ai_calls.load(Ordering::Relaxed), 1);
    auto.wake();
    assert_eq!(hub.sends.lock().unwrap().len(), 1);
    let support = crate::support::state::load_support(&store, "acct");
    assert_eq!(
        support.threads.get("peer").map(|record| record.mode),
        Some(crate::support::state::SupportMode::Human)
    );
    let records = crate::support::records::load_auto_records(&store, "acct");
    assert!(records.iter().any(|record| record.reason == "needs_review"));
    auto.stop();
}

#[test]
fn human_keyword_moves_thread_to_human_without_sending() {
    let (store, _dir) = temp_store();
    save_support_rules(&store, "acct", base_doc());
    mark_support(&store, "peer");
    let hub = Arc::new(FakeHub::with_ai("should not be used"));
    hub.messages.lock().unwrap().push(incoming(
        "peer",
        "m1",
        "我要投诉你们",
        "2026-01-01T00:00:01Z",
    ));
    let auto = SupportAuto::new_with_send_gate(
        "acct",
        store.clone(),
        gate_configured(&hub),
        hub.clone(),
        crate::support::SendGate::new(true),
    );
    auto.note_incoming(PendingIncoming::new("peer", "Alice", "m1", now_millis()));
    auto.wake();
    assert!(hub.sends.lock().unwrap().is_empty());
    assert_eq!(hub.ai_calls.load(Ordering::Relaxed), 0);
    let support = crate::support::state::load_support(&store, "acct");
    assert_eq!(
        support.threads.get("peer").map(|record| record.mode),
        Some(crate::support::state::SupportMode::Human)
    );
    auto.stop();
}

#[test]
fn human_pause_blocks_automatic_reply() {
    let (store, _dir) = temp_store();
    let mut doc = base_doc();
    doc.rules.a12 = crate::support::rules::SupportHumanPause {
        enabled: true,
        pause: SupportPause::Minutes(5),
    };
    save_support_rules(&store, "acct", doc);
    mark_support(&store, "peer");
    crate::support::human_at::record_human_message(&store, "acct", "peer", Some(now_millis()));
    let hub = Arc::new(FakeHub::with_ai("reply"));
    hub.messages
        .lock()
        .unwrap()
        .push(incoming("peer", "m1", "hi", "2026-01-01T00:00:01Z"));
    let auto = SupportAuto::new_with_send_gate(
        "acct",
        store.clone(),
        gate_configured(&hub),
        hub.clone(),
        crate::support::SendGate::new(true),
    );
    auto.note_incoming(PendingIncoming::new("peer", "Alice", "m1", now_millis()));
    auto.wake();
    assert!(hub.sends.lock().unwrap().is_empty());
    auto.stop();
}

#[test]
fn send_gate_disabled_blocks_direct_send_and_keeps_ai_waiting() {
    let (store, _dir) = temp_store();
    save_support_rules(&store, "acct", base_doc());
    mark_support(&store, "peer");
    let hub = Arc::new(FakeHub::with_ai("好的"));
    hub.messages
        .lock()
        .unwrap()
        .push(incoming("peer", "m1", "在吗", "2026-01-01T00:00:01Z"));
    let auto = SupportAuto::new_with_send_gate(
        "acct",
        store.clone(),
        gate_configured(&hub),
        hub.clone(),
        crate::support::SendGate::new(false),
    );
    auto.note_incoming(PendingIncoming::new("peer", "Alice", "m1", now_millis()));
    auto.wake();
    // No hub send occurs; the generation ran but the send gate blocked it.
    assert!(hub.sends.lock().unwrap().is_empty());
    let records = crate::support::records::load_auto_records(&store, "acct");
    assert!(
        records
            .iter()
            .any(|record| record.kind == "auto_reply" && record.reason == "send_disabled")
    );
    auto.stop();
}

#[test]
fn ai_not_configured_gate_holds_incoming_without_ai_or_send() {
    let (store, _dir) = temp_store();
    save_support_rules(&store, "acct", base_doc());
    mark_support(&store, "peer");
    let hub = Arc::new(FakeHub::with_ai("reply"));
    hub.messages
        .lock()
        .unwrap()
        .push(incoming("peer", "m1", "在吗", "2026-01-01T00:00:01Z"));
    // Configured gate starts closed (no config read happened): fail-closed.
    let gates = Arc::new(crate::support::ai_config_gate::SupportAiGateCache::new());
    let auto = SupportAuto::new_with_send_gate(
        "acct",
        store.clone(),
        gates,
        hub.clone(),
        crate::support::SendGate::new(true),
    );
    auto.note_incoming(PendingIncoming::new("peer", "Alice", "m1", now_millis()));
    auto.wake();
    assert_eq!(hub.ai_calls.load(Ordering::Relaxed), 0);
    assert!(hub.sends.lock().unwrap().is_empty());
    auto.stop();
}

#[test]
fn ai_gate_reopens_after_config_refresh_and_recheck_waiting_sends() {
    let (store, _dir) = temp_store();
    save_support_rules(&store, "acct", base_doc());
    mark_support(&store, "peer");
    let hub = Arc::new(FakeHub::with_ai("自动回复"));
    *hub.send_state.lock().unwrap() = "accepted".into();
    hub.messages
        .lock()
        .unwrap()
        .push(incoming("peer", "m1", "在吗", "2026-01-01T00:00:01Z"));
    let gates = Arc::new(crate::support::ai_config_gate::SupportAiGateCache::new());
    let auto = SupportAuto::new_with_send_gate(
        "acct",
        store.clone(),
        gates.clone(),
        hub.clone(),
        crate::support::SendGate::new(true),
    );
    auto.note_incoming(PendingIncoming::new("peer", "Alice", "m1", now_millis()));
    auto.wake();
    // Closed gate: held for AI, nothing sent.
    assert!(hub.sends.lock().unwrap().is_empty());
    assert_eq!(hub.ai_calls.load(Ordering::Relaxed), 0);
    // Opening the shared gate lets the waiting arrival run and send.
    gates.refresh("acct", Some(&hub.get_ai_config().unwrap()));
    auto.recheck_waiting();
    assert_eq!(hub.ai_calls.load(Ordering::Relaxed), 1);
    assert_eq!(hub.sends.lock().unwrap().len(), 1);
    auto.stop();
}

#[test]
fn human_keyword_on_fetched_message_moves_to_human() {
    let (store, _dir) = temp_store();
    save_support_rules(&store, "acct", base_doc());
    mark_support(&store, "peer");
    let hub = Arc::new(FakeHub::with_ai("reply"));
    // Cached event text lacks the keyword; fetched message has it.
    hub.messages
        .lock()
        .unwrap()
        .push(incoming("peer", "m1", "我要投诉", "2026-01-01T00:00:01Z"));
    let auto = SupportAuto::new_with_send_gate(
        "acct",
        store.clone(),
        gate_configured(&hub),
        hub.clone(),
        crate::support::SendGate::new(true),
    );
    auto.note_incoming(PendingIncoming::new("peer", "Alice", "m1", now_millis()));
    auto.wake();
    assert!(hub.sends.lock().unwrap().is_empty());
    let support = crate::support::state::load_support(&store, "acct");
    assert_eq!(
        support.threads.get("peer").map(|record| record.mode),
        Some(crate::support::state::SupportMode::Human)
    );
    auto.stop();
}

#[test]
fn a5_fallback_sends_the_fallback_text_after_generation_failure() {
    let (store, _dir) = temp_store();
    let mut doc = base_doc();
    doc.rules.a5 = crate::support::rules::SupportFailoverAction::Fallback;
    doc.rules.a6 = "稍后回复".into();
    save_support_rules(&store, "acct", doc);
    mark_support(&store, "peer");
    // No AI reply queued: generation fails.
    let hub = Arc::new(FakeHub::default());
    *hub.send_state.lock().unwrap() = "accepted".into();
    hub.messages
        .lock()
        .unwrap()
        .push(incoming("peer", "m1", "在吗", "2026-01-01T00:00:01Z"));
    let auto = SupportAuto::new_with_send_gate(
        "acct",
        store.clone(),
        gate_configured(&hub),
        hub.clone(),
        crate::support::SendGate::new(true),
    );
    auto.note_incoming(PendingIncoming::new("peer", "Alice", "m1", now_millis()));
    auto.wake();
    let sends = hub.sends.lock().unwrap();
    assert_eq!(sends.len(), 1);
    assert_eq!(sends[0].1, "稍后回复");
    auto.stop();
}
