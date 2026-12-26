//! UI-independent chat state for desktop frontends.

use crate::{
    media::{MediaProblem, lookup_item_error, lookup_problem},
    models::{AccountSummary, MediaAsset, MediaLookupItem, Message, Thread, WechatEvent},
};
use std::collections::HashMap;

/// What a view should do after recording an event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventEffect {
    /// Re-fetch threads and messages from the hub.
    Refresh,
    /// Only redraw the current state.
    Redraw,
}

/// Where a message's media lookup or transfer stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaPhase {
    Loading,
    Ready,
    NeedsTransfer,
    Failed,
}

/// Lookup result and current load state for one message's attachments.
#[derive(Clone, Debug, Default)]
pub struct MessageMediaState {
    pub assets: Vec<MediaAsset>,
    pub phase: Option<MediaPhase>,
    pub problem: Option<MediaProblem>,
}

/// Accounts, threads, messages and event status for one chat view.
#[derive(Clone, Debug, Default)]
pub struct ChatState {
    pub account: Option<String>,
    pub account_authenticated: bool,
    pub account_summary: Option<AccountSummary>,
    pub threads: Vec<Thread>,
    pub selected_thread: Option<String>,
    pub messages: Vec<Message>,
    pub media: HashMap<String, MessageMediaState>,
    pub event_count: usize,
    pub last_event: Option<String>,
}

impl ChatState {
    /// Sets the active account, preferring an authenticated account and then
    /// the first account on the hub.
    pub fn set_accounts(&mut self, accounts: &[AccountSummary]) -> Option<String> {
        let selected = accounts
            .iter()
            .find(|item| item.authenticated)
            .or_else(|| accounts.first());
        let account = selected.map(|item| item.id.clone());
        self.account = account.clone();
        self.account_authenticated = selected.is_some_and(|item| item.authenticated);
        self.account_summary = selected.cloned();
        account
    }

    /// Selects a specific account from the listed accounts, even when it is
    /// signed out or another account is also signed in. Returns false when the
    /// account is no longer present in the list.
    pub fn select_account(&mut self, accounts: &[AccountSummary], id: &str) -> bool {
        let Some(selected) = accounts.iter().find(|item| item.id == id) else {
            return false;
        };
        self.account = Some(selected.id.clone());
        self.account_authenticated = selected.authenticated;
        self.account_summary = Some(selected.clone());
        true
    }

    pub fn is_signed_in(&self) -> bool {
        self.account.is_some() && self.account_authenticated
    }

    /// Replaces the thread list and keeps the selected thread when it still
    /// exists, otherwise selects the first thread.
    pub fn set_threads(&mut self, threads: Vec<Thread>) {
        let selected = self
            .selected_thread
            .take()
            .filter(|id| threads.iter().any(|thread| thread.id == *id))
            .or_else(|| threads.first().map(|thread| thread.id.clone()));
        self.threads = threads;
        self.selected_thread = selected;
    }

    /// Selects a thread and clears its previous messages. Returns false when
    /// the thread was already selected.
    pub fn select_thread(&mut self, id: String) -> bool {
        if self.selected_thread.as_deref() == Some(id.as_str()) {
            return false;
        }
        self.selected_thread = Some(id);
        self.messages.clear();
        self.media.clear();
        true
    }

    pub fn set_messages(&mut self, messages: Vec<Message>) {
        self.messages = messages;
    }

    /// Clears a thread's unread counter locally and returns the read-state
    /// version to report, when the thread has one.
    pub fn mark_thread_read_locally(&mut self, thread_id: &str) -> Option<String> {
        let thread = self
            .threads
            .iter_mut()
            .find(|thread| thread.id == thread_id)?;
        thread.unread_count = Some(0);
        (!thread.read_state_version.is_empty()).then(|| thread.read_state_version.clone())
    }

    /// Stores the new read-state version returned by the hub.
    pub fn set_thread_read_version(&mut self, thread_id: &str, version: &str) {
        if let Some(thread) = self
            .threads
            .iter_mut()
            .find(|thread| thread.id == thread_id)
        {
            thread.read_state_version = version.to_owned();
        }
    }

    /// Ensures a direct conversation exists locally before the hub has one
    /// (starting a chat from contacts or a raw username). Returns true when a
    /// new draft row was inserted and selected.
    pub fn open_draft_thread(&mut self, id: &str, display_name: Option<&str>) -> bool {
        if self.threads.iter().any(|thread| thread.id == id) {
            return false;
        }
        self.threads.insert(
            0,
            Thread {
                id: id.to_owned(),
                kind: "direct".into(),
                peer_id: Some(id.to_owned()),
                display_name: display_name
                    .map(str::trim)
                    .filter(|name| !name.is_empty())
                    .map(str::to_owned)
                    .or_else(|| Some(id.to_owned())),
                unread_count: Some(0),
                ..Default::default()
            },
        );
        self.selected_thread = Some(id.to_owned());
        self.messages.clear();
        self.media.clear();
        true
    }

    /// Clears conversation state when switching accounts or signing out.
    pub fn clear_chat(&mut self) {
        self.threads.clear();
        self.selected_thread = None;
        self.messages.clear();
        self.media.clear();
        self.event_count = 0;
        self.last_event = None;
    }

    /// Records that a media lookup or transfer started for a message.
    pub fn set_media_loading(&mut self, message_id: &str) {
        let entry = self.media.entry(message_id.to_owned()).or_default();
        entry.phase = Some(MediaPhase::Loading);
        entry.problem = None;
    }

    /// Replaces a message's media assets from a lookup without changing its
    /// load state.
    pub fn set_media_assets(&mut self, message_id: &str, assets: Vec<MediaAsset>) {
        self.media.entry(message_id.to_owned()).or_default().assets = assets;
    }

    /// Applies a lookup response, classifying item and asset problems.
    pub fn apply_media_lookup(
        &mut self,
        item: &MediaLookupItem,
        kind: crate::media::MediaViewKind,
    ) {
        let entry = self.media.entry(item.message_id.clone()).or_default();
        entry.assets = item.assets.clone();
        entry.problem = lookup_item_error(item).or_else(|| lookup_problem(&item.assets, kind));
        entry.phase = Some(if entry.problem.is_some() {
            MediaPhase::Failed
        } else if item.assets.iter().any(|asset| asset.state == "pending") {
            MediaPhase::NeedsTransfer
        } else {
            MediaPhase::Ready
        });
    }

    /// Marks a message's media as ready and stores the latest asset list.
    pub fn set_media_ready(&mut self, message_id: &str, assets: Vec<MediaAsset>) {
        let entry = self.media.entry(message_id.to_owned()).or_default();
        entry.assets = assets;
        entry.phase = Some(MediaPhase::Ready);
        entry.problem = None;
    }

    /// Marks looked-up assets as waiting for an explicit transfer.
    pub fn set_media_needs_transfer(&mut self, message_id: &str, assets: Vec<MediaAsset>) {
        let entry = self.media.entry(message_id.to_owned()).or_default();
        entry.assets = assets;
        entry.phase = Some(MediaPhase::NeedsTransfer);
        entry.problem = None;
    }

    pub fn set_media_failure(
        &mut self,
        message_id: &str,
        assets: Vec<MediaAsset>,
        problem: MediaProblem,
    ) {
        let entry = self.media.entry(message_id.to_owned()).or_default();
        if !assets.is_empty() {
            entry.assets = assets;
        }
        entry.phase = Some(MediaPhase::Failed);
        entry.problem = Some(problem);
    }

    pub fn media_state(&self, message_id: &str) -> Option<&MessageMediaState> {
        self.media.get(message_id)
    }

    pub fn media_assets(&self, message_id: &str) -> &[MediaAsset] {
        self.media
            .get(message_id)
            .map(|entry| entry.assets.as_slice())
            .unwrap_or(&[])
    }

    pub fn media_problem(&self, message_id: &str) -> Option<&MediaProblem> {
        self.media
            .get(message_id)
            .and_then(|entry| entry.problem.as_ref())
    }

    pub fn clear_media(&mut self) {
        self.media.clear();
    }

    /// Applies a fetched thread list, selection and message list together.
    pub fn apply_snapshot(
        &mut self,
        threads: Vec<Thread>,
        selected_thread: Option<String>,
        messages: Vec<Message>,
    ) {
        self.threads = threads;
        self.selected_thread = selected_thread;
        self.messages = messages;
        let current = self
            .messages
            .iter()
            .map(|message| message.id.clone())
            .collect::<Vec<_>>();
        self.media
            .retain(|message_id, _| current.iter().any(|id| id == message_id));
    }

    /// Records a stream event and reports whether the view needs refreshed hub
    /// data or only a redraw.
    pub fn record_event(&mut self, event: &WechatEvent) -> EventEffect {
        self.event_count += 1;
        self.last_event = Some(format!(
            "{} ({}) {}",
            event.kind, event.cursor, event.created_at
        ));
        if event.kind == "stream.error" {
            EventEffect::Redraw
        } else if event.kind.contains("message")
            || event.kind.contains("thread")
            || event.kind == "send.updated"
        {
            EventEffect::Refresh
        } else {
            EventEffect::Redraw
        }
    }
}

/// Returns the detail message for a synthetic `stream.error` event.
pub fn stream_error_detail(event: &WechatEvent) -> Option<&str> {
    (event.kind == "stream.error").then(|| {
        event
            .data
            .get("message")
            .and_then(|value| value.as_str())
            .unwrap_or("unknown error")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn account(id: &str, authenticated: bool) -> AccountSummary {
        AccountSummary {
            id: id.into(),
            authenticated,
            saved_login: false,
            own_username: None,
            own_nickname: None,
            connection: None,
            alias: None,
            contact_sync_ready: false,
            native_runtime: false,
            storage_mode: None,
            offline_mode: false,
        }
    }

    fn thread(id: &str) -> Thread {
        Thread {
            id: id.into(),
            ..Default::default()
        }
    }

    #[test]
    fn set_accounts_prefers_authenticated_then_first() {
        let mut state = ChatState::default();
        let accounts = vec![account("a", false), account("b", true), account("c", true)];
        assert_eq!(state.set_accounts(&accounts).as_deref(), Some("b"));
        assert_eq!(state.account.as_deref(), Some("b"));
        assert!(state.account_authenticated);
        assert!(state.is_signed_in());

        let accounts = vec![account("a", false), account("c", false)];
        assert_eq!(state.set_accounts(&accounts).as_deref(), Some("a"));
        assert!(!state.account_authenticated);
        assert!(!state.is_signed_in());
        assert_eq!(state.set_accounts(&[]), None);
        assert_eq!(state.account, None);
        assert!(!state.is_signed_in());
    }

    #[test]
    fn select_account_switches_even_when_signed_out() {
        let mut state = ChatState::default();
        let accounts = vec![account("a", true), account("b", false), account("c", true)];
        assert_eq!(state.set_accounts(&accounts).as_deref(), Some("a"));

        assert!(state.select_account(&accounts, "b"));
        assert_eq!(state.account.as_deref(), Some("b"));
        assert!(!state.account_authenticated);
        assert!(!state.is_signed_in());
        assert_eq!(
            state.account_summary.as_ref().map(|item| item.id.as_str()),
            Some("b")
        );

        assert!(state.select_account(&accounts, "c"));
        assert_eq!(state.account.as_deref(), Some("c"));
        assert!(state.account_authenticated);
        assert!(state.is_signed_in());

        assert!(!state.select_account(&accounts, "missing"));
        assert_eq!(state.account.as_deref(), Some("c"));
        assert!(state.account_authenticated);
    }

    #[test]
    fn set_threads_keeps_existing_selection_or_selects_first() {
        let mut state = ChatState::default();
        state.set_threads(vec![thread("t1"), thread("t2")]);
        assert_eq!(state.selected_thread.as_deref(), Some("t1"));

        state.selected_thread = Some("t2".into());
        state.set_threads(vec![thread("t1"), thread("t2"), thread("t3")]);
        assert_eq!(state.selected_thread.as_deref(), Some("t2"));

        state.set_threads(vec![thread("t3")]);
        assert_eq!(state.selected_thread.as_deref(), Some("t3"));

        state.set_threads(Vec::new());
        assert_eq!(state.selected_thread, None);
    }

    #[test]
    fn select_thread_clears_messages_only_when_changed() {
        let mut state = ChatState {
            selected_thread: Some("t1".into()),
            ..Default::default()
        };
        state.set_messages(vec![Message {
            id: "m1".into(),
            ..Default::default()
        }]);
        assert!(!state.select_thread("t1".into()));
        assert_eq!(state.messages.len(), 1);
        assert!(state.select_thread("t2".into()));
        assert!(state.messages.is_empty());
        assert_eq!(state.selected_thread.as_deref(), Some("t2"));
    }

    #[test]
    fn mark_thread_read_updates_version_and_prefers_draft() {
        let mut state = ChatState::default();
        state.set_threads(vec![Thread {
            id: "t1".into(),
            unread_count: Some(3),
            read_state_version: "v7".into(),
            ..Default::default()
        }]);
        assert_eq!(state.mark_thread_read_locally("t1").as_deref(), Some("v7"));
        assert_eq!(state.threads[0].unread_count, Some(0));
        state.set_thread_read_version("t1", "v8");
        assert_eq!(state.threads[0].read_state_version, "v8");
        assert_eq!(state.mark_thread_read_locally("missing"), None);

        assert!(state.open_draft_thread("wxid_new", Some("New friend")));
        assert_eq!(state.selected_thread.as_deref(), Some("wxid_new"));
        assert_eq!(state.threads[0].display_name.as_deref(), Some("New friend"));
        assert!(!state.open_draft_thread("wxid_new", Some("Again")));
    }

    #[test]
    fn clear_chat_resets_conversation_data() {
        let mut state = ChatState::default();
        state.apply_snapshot(
            vec![thread("t1")],
            Some("t1".into()),
            vec![Message {
                id: "m1".into(),
                ..Default::default()
            }],
        );
        state.record_event(&WechatEvent {
            cursor: "1".into(),
            kind: "message.committed".into(),
            data: serde_json::Value::Null,
            created_at: "now".into(),
        });
        state.clear_chat();
        assert!(state.threads.is_empty());
        assert_eq!(state.selected_thread, None);
        assert!(state.messages.is_empty());
        assert_eq!(state.event_count, 0);
        assert_eq!(state.last_event, None);
    }

    #[test]
    fn apply_snapshot_replaces_all_lists() {
        let mut state = ChatState::default();
        state.apply_snapshot(
            vec![thread("t1")],
            Some("t1".into()),
            vec![Message {
                id: "m1".into(),
                kind: 1,
                body: Some("hello".into()),
                ..Default::default()
            }],
        );
        assert_eq!(state.threads.len(), 1);
        assert_eq!(state.selected_thread.as_deref(), Some("t1"));
        assert_eq!(state.messages.len(), 1);
    }

    #[test]
    fn message_and_thread_events_request_refresh() {
        let mut state = ChatState::default();
        let event = |kind: &str| WechatEvent {
            cursor: "9".into(),
            kind: kind.into(),
            data: serde_json::Value::Null,
            created_at: "now".into(),
        };
        assert_eq!(
            state.record_event(&event("message.created")),
            EventEffect::Refresh
        );
        assert_eq!(
            state.record_event(&event("thread.updated")),
            EventEffect::Refresh
        );
        assert_eq!(
            state.record_event(&event("send.updated")),
            EventEffect::Refresh
        );
        assert_eq!(state.record_event(&event("ping")), EventEffect::Redraw);
        assert_eq!(
            state.record_event(&event("stream.error")),
            EventEffect::Redraw
        );
        assert_eq!(
            state.record_event(&event("stream.connected")),
            EventEffect::Redraw
        );
        assert_eq!(state.event_count, 6);
        assert_eq!(
            state.last_event.as_deref(),
            Some("stream.connected (9) now")
        );
    }

    #[test]
    fn media_lookup_tracks_pending_ready_and_failure() {
        let mut state = ChatState::default();
        let pending = MediaLookupItem {
            message_id: "m1".into(),
            assets: vec![MediaAsset {
                id: "a1".into(),
                kind: Some("image".into()),
                state: "pending".into(),
                ..Default::default()
            }],
            error: None,
        };
        state.apply_media_lookup(&pending, crate::media::MediaViewKind::Image);
        let entry = state.media_state("m1").expect("media entry");
        assert_eq!(entry.phase, Some(MediaPhase::NeedsTransfer));
        assert!(entry.problem.is_none());
        assert_eq!(state.media_assets("m1").len(), 1);

        state.set_media_loading("m1");
        assert_eq!(
            state.media_state("m1").and_then(|entry| entry.phase),
            Some(MediaPhase::Loading)
        );
        state.set_media_ready(
            "m1",
            vec![MediaAsset {
                id: "a1".into(),
                state: "available".into(),
                ..Default::default()
            }],
        );
        assert_eq!(
            state.media_state("m1").and_then(|entry| entry.phase),
            Some(MediaPhase::Ready)
        );
        assert!(state.media_problem("m1").is_none());

        state.set_media_failure(
            "m1",
            Vec::new(),
            MediaProblem::new(
                crate::media::MediaProblemKind::Expired,
                false,
                Some("media_expired".into()),
            ),
        );
        let problem = state.media_problem("m1").expect("problem");
        assert_eq!(problem.kind, crate::media::MediaProblemKind::Expired);
        assert!(!problem.retryable);
        assert_eq!(
            state.media_assets("m1").len(),
            1,
            "failure keeps known assets"
        );
    }

    #[test]
    fn media_lookup_item_error_is_failed() {
        let mut state = ChatState::default();
        let item = MediaLookupItem {
            message_id: "m2".into(),
            assets: Vec::new(),
            error: Some("media_asset_not_found".into()),
        };
        state.apply_media_lookup(&item, crate::media::MediaViewKind::File);
        let entry = state.media_state("m2").expect("media entry");
        assert_eq!(entry.phase, Some(MediaPhase::Failed));
        assert_eq!(
            entry.problem.as_ref().map(|problem| problem.kind),
            Some(crate::media::MediaProblemKind::Missing)
        );
    }

    #[test]
    fn snapshot_prunes_removed_media_and_clear_prunes_all() {
        let mut state = ChatState::default();
        state.apply_snapshot(
            Vec::new(),
            None,
            vec![
                Message {
                    id: "m1".into(),
                    ..Default::default()
                },
                Message {
                    id: "m2".into(),
                    ..Default::default()
                },
            ],
        );
        state.set_media_loading("m1");
        state.set_media_loading("m2");
        state.apply_snapshot(
            Vec::new(),
            None,
            vec![Message {
                id: "m2".into(),
                ..Default::default()
            }],
        );
        assert!(state.media_state("m1").is_none());
        assert!(state.media_state("m2").is_some());
        state.clear_chat();
        assert!(state.media.is_empty());

        state.set_messages(vec![
            Message {
                id: "m1".into(),
                ..Default::default()
            },
            Message {
                id: "m2".into(),
                ..Default::default()
            },
        ]);
        state.set_media_loading("m1");
        assert!(state.select_thread("other".into()));
        assert!(state.media.is_empty());
    }

    #[test]
    fn stream_error_detail_reads_message_field() {
        let error = anyhow::anyhow!("connection reset");
        let event = WechatEvent::stream_error(&error);
        assert_eq!(stream_error_detail(&event), Some("connection reset"));
        let event = WechatEvent {
            cursor: String::new(),
            kind: "stream.error".into(),
            data: serde_json::Value::Null,
            created_at: String::new(),
        };
        assert_eq!(stream_error_detail(&event), Some("unknown error"));
        let event = WechatEvent {
            cursor: String::new(),
            kind: "ping".into(),
            data: serde_json::Value::Null,
            created_at: String::new(),
        };
        assert_eq!(stream_error_detail(&event), None);
    }
}
