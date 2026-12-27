//! Integration tests for the per-account automation worker (`SupportAutomation`):
//! the real background thread receives commands over the channel and runs the
//! same pipelines as the UI thread.

use super::*;
use crate::models::{
    AiConfig, FriendRequestItem, FriendRequestList, FriendRequestPreflight, GroupDetail,
    GroupMember, GroupSummary, ListResponse, Message, MessageMentions, Operation, SendIntent,
    SendTextOptions, Thread,
};
use crate::support::ai_config_gate::SupportAiGateCache;
use crate::support::rules::{
    SupportGroupRange, SupportGroupRule, SupportGroupScope, SupportRulesDocument,
    SupportThreadOverride, save_support_rules,
};
use crate::support::state::{
    SupportMode, ThreadPatch, load_support, mark_thread, update_support_thread,
};
use crate::support::store::{SupportStore, now_millis};
use std::sync::Mutex as StdMutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

#[derive(Default)]
struct FakeHub {
    messages: StdMutex<Vec<Message>>,
    sends: StdMutex<Vec<(String, String, Option<String>)>>,
    send_state: StdMutex<String>,
    ai_replies: StdMutex<Vec<String>>,
    ai_calls: AtomicUsize,
    friend_requests: StdMutex<Vec<FriendRequestItem>>,
    accept_calls: AtomicUsize,
    members: StdMutex<Vec<GroupMember>>,
}

impl FakeHub {
    fn with_ai(reply: &str) -> Self {
        Self {
            ai_replies: StdMutex::new(vec![reply.into()]),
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
        Ok(FriendRequestList {
            items: self.friend_requests.lock().unwrap().clone(),
        })
    }
    fn preflight_friend_request(&self, _: &str) -> anyhow::Result<FriendRequestPreflight> {
        Ok(FriendRequestPreflight {
            found: true,
            ready: true,
            ..Default::default()
        })
    }
    fn accept_friend_request(&self, _: &str) -> anyhow::Result<Operation> {
        self.accept_calls.fetch_add(1, Ordering::Relaxed);
        Ok(Operation {
            id: "op-1".into(),
            state: "accepted".into(),
            ..Default::default()
        })
    }
    fn get_operation(&self, _: &str) -> anyhow::Result<Operation> {
        Ok(Operation {
            id: "op-1".into(),
            state: "accepted".into(),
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

fn wait_until(mut check: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if check() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    check()
}

fn base_doc() -> SupportRulesDocument {
    let mut rules = crate::support::rules::default_support_rules();
    rules.a1 = true;
    rules.a2 = crate::support::rules::SupportReplyTiming::Immediate;
    rules.a7 = None;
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

fn mark_support(store: &SupportStore, thread_id: &str) {
    update_support_thread(
        store,
        "acct",
        thread_id,
        ThreadPatch::from_record(&mark_thread()),
    );
}

fn incoming_message(thread_id: &str, id: &str, body: &str) -> Message {
    Message {
        id: id.into(),
        thread_id: thread_id.into(),
        kind: 1,
        direction: Some("incoming".into()),
        body: Some(body.into()),
        sender_id: Some("alice".into()),
        created_at: Some("2026-01-01T00:00:01Z".into()),
        mentions: Some(MessageMentions {
            state: "known".into(),
            user_ids: vec![],
            self_mention: Some(true),
            all: Some(false),
            source: None,
        }),
        ..Default::default()
    }
}

fn start_worker(store: &SupportStore, hub: Arc<FakeHub>) -> SupportAutomation {
    let gates = Arc::new(SupportAiGateCache::new());
    SupportAutomation::start("acct", hub, store.clone(), gates)
}

#[test]
fn worker_processes_incoming_direct_message_to_send() {
    let (store, _dir) = temp_store();
    save_support_rules(&store, "acct", base_doc());
    mark_support(&store, "peer");
    let hub = Arc::new(FakeHub::with_ai("自动回复"));
    *hub.send_state.lock().unwrap() = "accepted".into();
    hub.messages
        .lock()
        .unwrap()
        .push(incoming_message("peer", "m1", "请帮忙"));

    let worker = start_worker(&store, hub.clone());
    assert!(worker.send(SupportCommand::Incoming(PendingIncoming::new(
        "peer",
        "Alice",
        "m1",
        now_millis()
    ))));
    assert!(
        wait_until(|| hub.sends.lock().unwrap().len() == 1),
        "worker did not send the automatic reply"
    );
    let sends = hub.sends.lock().unwrap();
    assert_eq!(sends[0].0, "peer");
    assert_eq!(sends[0].1, "自动回复");
    assert!(
        sends[0]
            .2
            .as_deref()
            .is_some_and(|k| k.starts_with("auto-reply:"))
    );
    worker.stop();
}

#[test]
fn worker_change_hook_fires_after_due_pipeline() {
    let (store, _dir) = temp_store();
    save_support_rules(&store, "acct", base_doc());
    mark_support(&store, "peer");
    update_support_thread(
        &store,
        "acct",
        "peer",
        ThreadPatch {
            pending_since: Some(Some(now_millis())),
            ..Default::default()
        },
    );
    let hub = Arc::new(FakeHub::with_ai("自动回复"));
    *hub.send_state.lock().unwrap() = "accepted".into();
    hub.messages
        .lock()
        .unwrap()
        .push(incoming_message("peer", "m1", "请帮忙"));

    let changes = Arc::new(AtomicUsize::new(0));
    let counter = changes.clone();
    let hook: SupportChangeHook = Arc::new(move || {
        counter.fetch_add(1, Ordering::Relaxed);
    });
    let gates = Arc::new(SupportAiGateCache::new());
    let worker =
        SupportAutomation::start_with_hook("acct", hub.clone(), store.clone(), gates, Some(hook));
    assert!(worker.send(SupportCommand::Incoming(PendingIncoming::new(
        "peer",
        "Alice",
        "m1",
        now_millis()
    ))));
    assert!(
        wait_until(|| {
            hub.sends.lock().unwrap().len() == 1
                && load_support(&store, "acct")
                    .threads
                    .get("peer")
                    .is_some_and(|record| record.pending_since.is_none())
        }),
        "worker did not finish the automatic reply"
    );
    assert!(
        wait_until(|| changes.load(Ordering::Relaxed) >= 1),
        "change hook did not fire after the pipeline"
    );
    worker.stop();
}

#[test]
fn worker_processes_group_incoming_to_send_with_mention() {
    let (store, _dir) = temp_store();
    save_support_rules(&store, "acct", base_doc());
    let hub = Arc::new(FakeHub::with_ai("群里回复"));
    *hub.send_state.lock().unwrap() = "accepted".into();
    hub.messages
        .lock()
        .unwrap()
        .push(incoming_message("room@chatroom", "g1", "@me 你好"));

    let worker = start_worker(&store, hub.clone());
    worker.send(SupportCommand::GroupIncoming {
        group_id: "room@chatroom".into(),
        thread_name: "Room".into(),
        message_id: "g1".into(),
        at: None,
    });
    assert!(
        wait_until(|| hub.sends.lock().unwrap().len() == 1),
        "worker did not send the group reply"
    );
    let sends = hub.sends.lock().unwrap();
    assert_eq!(sends[0].0, "room@chatroom");
    assert!(sends[0].1.starts_with("@Alice 群里回复"));
    worker.stop();
}

#[test]
fn worker_rules_changed_scans_friend_requests() {
    let (store, _dir) = temp_store();
    let mut doc = base_doc();
    doc.rules.b1 = true;
    doc.rules.b2 = true;
    doc.rules.b8 = crate::support::rules::SupportFriendLimitAction::Stop;
    doc.acknowledged.insert("friend".into(), true);
    doc.acknowledged.insert("source-scope".into(), true);
    save_support_rules(&store, "acct", doc);

    let hub = Arc::new(FakeHub::default());
    let worker = start_worker(&store, hub.clone());
    // The friend poll thread seeds an empty baseline on its first pass.
    std::thread::sleep(Duration::from_millis(150));
    hub.friend_requests.lock().unwrap().push(FriendRequestItem {
        id: "r1".into(),
        username: "newbie".into(),
        ..Default::default()
    });
    // RulesChanged triggers a scan; r1 arrived after the baseline.
    worker.send(SupportCommand::RulesChanged);
    assert!(
        wait_until(|| hub.accept_calls.load(Ordering::Relaxed) >= 1),
        "worker did not accept the friend request after rules changed"
    );
    worker.stop();
}

#[test]
fn worker_stops_cleanly_and_processes_no_more_commands() {
    let (store, _dir) = temp_store();
    save_support_rules(&store, "acct", base_doc());
    mark_support(&store, "peer");
    let hub = Arc::new(FakeHub::with_ai("自动回复"));
    hub.messages
        .lock()
        .unwrap()
        .push(incoming_message("peer", "m1", "请帮忙"));
    let worker = start_worker(&store, hub.clone());
    worker.stop();
    // After stop, sends fail and no task is started.
    std::thread::sleep(Duration::from_millis(80));
    let _ = worker.send(SupportCommand::Incoming(PendingIncoming::new(
        "peer",
        "Alice",
        "m1",
        now_millis(),
    )));
    std::thread::sleep(Duration::from_millis(120));
    assert!(hub.sends.lock().unwrap().is_empty());
}

#[test]
fn worker_marks_thread_human_after_failure_without_retry() {
    let (store, _dir) = temp_store();
    save_support_rules(&store, "acct", base_doc());
    mark_support(&store, "peer");
    // No AI reply queued: generation fails, A5 default retries once then hands over.
    let hub = Arc::new(FakeHub::default());
    *hub.send_state.lock().unwrap() = "accepted".into();
    hub.messages
        .lock()
        .unwrap()
        .push(incoming_message("peer", "m1", "请帮忙"));
    let worker = start_worker(&store, hub.clone());
    worker.send(SupportCommand::Incoming(PendingIncoming::new(
        "peer",
        "Alice",
        "m1",
        now_millis(),
    )));
    assert!(
        wait_until(|| load_support(&store, "acct")
            .threads
            .get("peer")
            .is_some_and(|record| record.mode == SupportMode::Human)),
        "worker did not hand the chat over after generation failure"
    );
    assert!(hub.sends.lock().unwrap().is_empty());
    worker.stop();
}
