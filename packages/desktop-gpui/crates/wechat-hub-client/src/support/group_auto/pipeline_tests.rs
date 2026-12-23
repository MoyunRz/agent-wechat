//! End-to-end group @-reply pipeline tests driven through `GroupAuto`.

use super::*;
use crate::models::{
    AiConfig, FriendRequestList, FriendRequestPreflight, GroupDetail, GroupMember, GroupSummary,
    ListResponse, Message, MessageMentions, Operation, SendIntent, SendTextOptions, Thread,
};
use crate::support::SendGate;
use crate::support::ai_config_gate::SupportAiGateCache;
use crate::support::records::load_auto_records;
use crate::support::rules::{
    SupportGroupRange, SupportGroupRule, SupportGroupScope, SupportRulesDocument,
    SupportThreadOverride, save_support_rules,
};
use crate::support::sent_ledger::load_sent_ledger;
use crate::support::store::SupportStore;
use std::sync::Mutex as StdMutex;

/// One recorded group send: target thread, text, idempotency key, mentions.
type RecordedGroupSend = (String, String, Option<String>, Option<TextMentions>);

#[derive(Default)]
struct FakeGroupHub {
    messages: StdMutex<Vec<Message>>,
    members: StdMutex<Vec<GroupMember>>,
    ai_replies: StdMutex<Vec<String>>,
    ai_calls: StdMutex<Vec<serde_json::Value>>,
    sends: StdMutex<Vec<RecordedGroupSend>>,
    send_state: StdMutex<String>,
}

impl FakeGroupHub {
    fn with_ai(reply: &str) -> Self {
        Self {
            ai_replies: StdMutex::new(vec![reply.into()]),
            // C4 (default on) resolves the asker's mention label from members.
            members: StdMutex::new(vec![GroupMember {
                id: "alice".into(),
                username: "alice".into(),
                display_name: Some("Alice".into()),
                mention_name: Some("Alice".into()),
                ..Default::default()
            }]),
            ..Default::default()
        }
    }
}

impl SupportHub for FakeGroupHub {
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
            options.mentions,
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
    fn stream_ai_chat(&self, body: &serde_json::Value) -> anyhow::Result<String> {
        self.ai_calls.lock().unwrap().push(body.clone());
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
        Ok(ListResponse {
            items: self.members.lock().unwrap().clone(),
            ..Default::default()
        })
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

fn stored_group_doc() -> SupportRulesDocument {
    let mut rules = crate::support::rules::default_support_rules();
    // Keep the clock-independent gates out of the way: quiet/work hours and
    // the human pause default on but are covered by their own unit tests.
    rules.a8.enabled = false;
    rules.a9.enabled = false;
    rules.a12.enabled = false;
    rules.c7.enabled = false;
    rules.c1 = true;
    rules.c2 = vec![SupportGroupRule {
        id: "room@chatroom".into(),
        name: "Room".into(),
        selected: true,
        mode: SupportThreadOverride::Follow,
        prompt: String::new(),
        range: SupportGroupRange::Follow,
    }];
    rules.c3 = SupportGroupScope::MentionsSelf;
    SupportRulesDocument {
        master_enabled: true,
        rules,
        ..Default::default()
    }
}

fn incoming_group_message(id: &str, text: &str) -> Message {
    Message {
        id: id.into(),
        thread_id: "room@chatroom".into(),
        kind: 1,
        direction: Some("incoming".into()),
        body: Some(text.into()),
        sender_id: Some("alice".into()),
        created_at: Some("2026-01-01T00:00:00Z".into()),
        mentions: Some(MessageMentions {
            state: MENTIONS_STATE_KNOWN.into(),
            user_ids: vec![],
            self_mention: Some(true),
            all: Some(false),
            source: None,
        }),
        ..Default::default()
    }
}

fn configured_gates(hub: &FakeGroupHub) -> Arc<SupportAiGateCache> {
    let gates = Arc::new(SupportAiGateCache::new());
    gates.refresh("acct", Some(&hub.get_ai_config().unwrap()));
    gates
}

fn group_auto_with_gate(
    store: &SupportStore,
    hub: Arc<FakeGroupHub>,
    gate_enabled: bool,
) -> GroupAuto {
    let gates = configured_gates(&hub);
    GroupAuto::new_with_send_gate(
        "acct",
        store.clone(),
        gates,
        hub,
        SendGate::new(gate_enabled),
    )
}

#[test]
fn mention_reply_mentions_asker_sends_and_records_ledger_and_watermark() {
    let (store, _dir) = temp_store();
    save_support_rules(&store, "acct", stored_group_doc());
    let hub = Arc::new(FakeGroupHub::with_ai("Mention reply"));
    *hub.send_state.lock().unwrap() = "accepted".into();
    hub.messages
        .lock()
        .unwrap()
        .push(incoming_group_message("g1", "@me 怎么处理"));
    let auto = group_auto_with_gate(&store, hub.clone(), true);
    auto.evaluate_incoming("room@chatroom", "Room", "g1", None);

    let sends = hub.sends.lock().unwrap();
    assert_eq!(sends.len(), 1);
    assert_eq!(sends[0].0, "room@chatroom");
    assert!(
        sends[0].1.starts_with("@Alice\u{2005}Mention reply"),
        "{}",
        sends[0].1
    );
    let mentions = sends[0].3.as_ref().expect("mentions");
    assert_eq!(mentions.user_ids, vec!["alice"]);
    assert_eq!(mentions.positions.len(), 1);
    assert!(sends[0].2.as_deref().unwrap().starts_with("group-reply:"));
    assert_eq!(hub.ai_calls.lock().unwrap().len(), 1);

    // The group send ledger records the group and account-group buckets only.
    let ledger = load_sent_ledger(&store, "acct", now_millis());
    assert!(ledger.groups.contains_key("room@chatroom"));
    assert_eq!(ledger.account_groups.len(), 1);
    assert!(!ledger.customers.contains_key("room@chatroom"));

    // The dedup watermark stores the normalized question.
    let runtime = load_group_auto_runtime(&store, "acct", None);
    assert_eq!(
        runtime
            .dedup
            .get("room@chatroom")
            .map(|entry| entry.text.as_str()),
        Some("@me 怎么处理")
    );

    // The audit trail records one success.
    let records = load_auto_records(&store, "acct");
    assert!(records.iter().any(|record| record.kind == "group_reply"
        && record.result == "success"
        && record.reason == "sent"));
}

#[test]
fn send_gate_blocks_the_send_and_records_send_disabled() {
    let (store, _dir) = temp_store();
    save_support_rules(&store, "acct", stored_group_doc());
    let hub = Arc::new(FakeGroupHub::with_ai("Reply"));
    hub.messages
        .lock()
        .unwrap()
        .push(incoming_group_message("g1", "@me 你好"));
    let auto = group_auto_with_gate(&store, hub.clone(), false);
    auto.evaluate_incoming("room@chatroom", "Room", "g1", None);

    assert!(hub.sends.lock().unwrap().is_empty());
    assert_eq!(hub.ai_calls.lock().unwrap().len(), 1);
    let records = load_auto_records(&store, "acct");
    assert!(records.iter().any(|record| record.kind == "group_reply"
        && record.result == "skipped"
        && record.reason == "send_disabled"));
    // A blocked send writes no ledger entry.
    let ledger = load_sent_ledger(&store, "acct", now_millis());
    assert!(ledger.account_groups.is_empty());
}

#[test]
fn duplicate_message_id_is_never_submitted_twice() {
    let (store, _dir) = temp_store();
    save_support_rules(&store, "acct", stored_group_doc());
    let hub = Arc::new(FakeGroupHub::with_ai("Reply"));
    *hub.send_state.lock().unwrap() = "accepted".into();
    hub.messages
        .lock()
        .unwrap()
        .push(incoming_group_message("g1", "@me 在吗"));
    let auto = group_auto_with_gate(&store, hub.clone(), true);
    auto.evaluate_incoming("room@chatroom", "Room", "g1", None);
    assert_eq!(hub.sends.lock().unwrap().len(), 1);

    // Replaying the same message never sends again: the C6 watermark catches
    // the repeated question at the arrival gate, which writes no audit record
    // (matching the frontend's gate-before-recording semantics).
    auto.evaluate_incoming("room@chatroom", "Room", "g1", None);
    assert_eq!(hub.sends.lock().unwrap().len(), 1);
    assert_eq!(hub.ai_calls.lock().unwrap().len(), 1);

    // The same message id with a different question text reaches the
    // idempotency attempt guard and records duplicate_intent.
    *hub.messages.lock().unwrap() = vec![incoming_group_message("g1", "@me 另一个问题")];
    auto.evaluate_incoming("room@chatroom", "Room", "g1", None);
    assert_eq!(hub.sends.lock().unwrap().len(), 1);
    let records = load_auto_records(&store, "acct");
    assert!(
        records
            .iter()
            .any(|record| record.kind == "group_reply" && record.reason == "duplicate_intent")
    );
}

#[test]
fn human_keyword_sets_a_hold_and_blocks_later_replies() {
    let (store, _dir) = temp_store();
    save_support_rules(&store, "acct", stored_group_doc());
    let hub = Arc::new(FakeGroupHub::with_ai("Reply"));
    *hub.send_state.lock().unwrap() = "accepted".into();
    hub.messages
        .lock()
        .unwrap()
        .push(incoming_group_message("g1", "@me 我要投诉"));
    let auto = group_auto_with_gate(&store, hub.clone(), true);
    auto.evaluate_incoming("room@chatroom", "Room", "g1", None);

    assert!(hub.sends.lock().unwrap().is_empty());
    assert!(is_group_human_hold_active(&store, "acct", "room@chatroom"));
    assert_eq!(
        group_human_hold_keyword(&store, "acct", "room@chatroom").as_deref(),
        Some("投诉")
    );
    // A later mention stays blocked while the hold is active.
    hub.messages
        .lock()
        .unwrap()
        .push(incoming_group_message("g2", "@me 请帮忙"));
    auto.evaluate_incoming("room@chatroom", "Room", "g2", None);
    assert!(hub.sends.lock().unwrap().is_empty());
    // Releasing the hold lets the next mention through.
    assert!(clear_group_human_hold(&store, "acct", "room@chatroom"));
    hub.messages
        .lock()
        .unwrap()
        .push(incoming_group_message("g3", "@me 请帮忙"));
    auto.evaluate_incoming("room@chatroom", "Room", "g3", None);
    assert_eq!(hub.sends.lock().unwrap().len(), 1);
}

#[test]
fn ai_not_configured_skips_generation_and_send() {
    let (store, _dir) = temp_store();
    save_support_rules(&store, "acct", stored_group_doc());
    let hub = Arc::new(FakeGroupHub::with_ai("Reply"));
    hub.messages
        .lock()
        .unwrap()
        .push(incoming_group_message("g1", "@me 你好"));
    let gates = Arc::new(SupportAiGateCache::new());
    // No config read: the gate stays closed (fail-closed).
    let auto = GroupAuto::new_with_send_gate(
        "acct",
        store.clone(),
        gates,
        hub.clone(),
        SendGate::new(true),
    );
    auto.evaluate_incoming("room@chatroom", "Room", "g1", None);
    assert!(hub.sends.lock().unwrap().is_empty());
    assert!(hub.ai_calls.lock().unwrap().is_empty());
    let records = load_auto_records(&store, "acct");
    assert!(
        records
            .iter()
            .any(|record| record.reason == "ai_not_configured")
    );
}

#[test]
fn c2_group_override_off_blocks_while_c1_on() {
    let (store, _dir) = temp_store();
    let mut doc = stored_group_doc();
    doc.rules.c2[0].mode = SupportThreadOverride::Off;
    save_support_rules(&store, "acct", doc);
    let hub = Arc::new(FakeGroupHub::with_ai("Reply"));
    hub.messages
        .lock()
        .unwrap()
        .push(incoming_group_message("g1", "@me hi"));
    let auto = group_auto_with_gate(&store, hub.clone(), true);
    auto.evaluate_incoming("room@chatroom", "Room", "g1", None);
    assert!(hub.sends.lock().unwrap().is_empty());
    assert!(hub.ai_calls.lock().unwrap().is_empty());
}

#[test]
fn group_prompt_override_is_used_in_the_ai_request() {
    let (store, _dir) = temp_store();
    let mut doc = stored_group_doc();
    doc.rules.c2[0].prompt = "Group prompt".into();
    save_support_rules(&store, "acct", doc);
    let hub = Arc::new(FakeGroupHub::with_ai("Reply"));
    *hub.send_state.lock().unwrap() = "accepted".into();
    hub.messages
        .lock()
        .unwrap()
        .push(incoming_group_message("g1", "@me hi"));
    let auto = group_auto_with_gate(&store, hub.clone(), true);
    auto.evaluate_incoming("room@chatroom", "Room", "g1", None);
    let calls = hub.ai_calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(
        calls[0]
            .pointer("/messages/0/content")
            .and_then(serde_json::Value::as_str),
        Some("Group prompt")
    );
}
