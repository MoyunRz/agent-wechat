//! UI-independent chat state for desktop frontends.

use crate::models::{AccountSummary, Message, Thread, WechatEvent};

/// What a view should do after recording an event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventEffect {
    /// Re-fetch threads and messages from the hub.
    Refresh,
    /// Only redraw the current state.
    Redraw,
}

/// Accounts, threads, messages and event status for one chat view.
#[derive(Clone, Debug, Default)]
pub struct ChatState {
    pub account: Option<String>,
    pub account_authenticated: bool,
    pub threads: Vec<Thread>,
    pub selected_thread: Option<String>,
    pub messages: Vec<Message>,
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
        account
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
        true
    }

    pub fn set_messages(&mut self, messages: Vec<Message>) {
        self.messages = messages;
    }

    /// Clears conversation state when switching accounts or signing out.
    pub fn clear_chat(&mut self) {
        self.threads.clear();
        self.selected_thread = None;
        self.messages.clear();
        self.event_count = 0;
        self.last_event = None;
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
            connection: None,
            alias: None,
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
