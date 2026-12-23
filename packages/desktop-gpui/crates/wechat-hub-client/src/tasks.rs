//! Blocking hub task helpers that frontends run on background workers.

use crate::{
    client::HubClient,
    media::select_voice_asset,
    models::{LoginAttempt, LoginStage, Message, Thread, WechatEvent},
};
use anyhow::{Context, Result, bail};
use std::time::{Duration, Instant};

/// Threads, selected thread and messages fetched together for a refresh.
#[derive(Clone, Debug)]
pub struct ChatSnapshot {
    pub threads: Vec<Thread>,
    pub selected_thread: Option<String>,
    pub messages: Vec<Message>,
}

/// Fetches the thread list and the selected thread's messages. Keeps the
/// requested selection when it exists, otherwise falls back to the first
/// thread.
pub fn fetch_snapshot(
    hub: &HubClient,
    account: &str,
    selected: Option<&str>,
) -> Result<ChatSnapshot> {
    let threads = hub.list_threads(account)?;
    let selected_thread = selected
        .filter(|id| threads.iter().any(|thread| thread.id == *id))
        .map(str::to_owned)
        .or_else(|| threads.first().map(|thread| thread.id.clone()));
    let messages = match selected_thread.as_deref() {
        Some(thread) => hub.list_messages(account, thread)?,
        None => Vec::new(),
    };
    Ok(ChatSnapshot {
        threads,
        selected_thread,
        messages,
    })
}

/// Looks up a voice message's verified media asset and returns the hub-decoded
/// WAV bytes. Pending, expired or external-only assets are rejected.
pub fn fetch_voice_wav(hub: &HubClient, account: &str, message_id: &str) -> Result<Vec<u8>> {
    let items = hub.lookup_media(account, &[message_id.to_owned()])?;
    let item = items
        .into_iter()
        .find(|item| item.message_id == message_id)
        .context("no media lookup result for message")?;
    let asset = select_voice_asset(&item.assets).context("no verified voice asset available")?;
    let url = asset
        .content_url
        .as_deref()
        .context("voice asset has no content URL")?;
    if asset
        .content_type
        .as_deref()
        .is_some_and(|kind| !kind.starts_with("audio/wav"))
    {
        bail!("unsupported voice content type");
    }
    hub.media_content(url)
}

/// One login attempt observation delivered by [`follow_login`].
#[derive(Clone, Debug)]
pub struct LoginUpdate {
    pub attempt: LoginAttempt,
    pub stage: LoginStage,
    pub qr_generation: u64,
    /// New QR PNG bytes when the QR image first became available or the
    /// generation changed since the previous update.
    pub qr_png: Option<Vec<u8>>,
    pub expires_at: Option<u64>,
    pub detail: Option<String>,
}

/// Polls a login attempt until a terminal state is reached, the QR generation
/// changes, or `on_update` returns false. Returns the last fetch error.
pub fn follow_login(
    hub: &HubClient,
    account: &str,
    attempt_id: &str,
    interval: Duration,
    mut should_stop: impl FnMut() -> bool,
    mut on_update: impl FnMut(LoginUpdate) -> bool,
) -> Result<()> {
    let mut last_stage: Option<LoginStage> = None;
    let mut last_detail: Option<String> = None;
    let mut last_qr_generation: Option<u64> = None;
    while !should_stop() {
        let attempt = hub.get_login_attempt(account, attempt_id)?;
        let stage = attempt.stage();
        let generation = attempt.qr_generation();
        let detail = attempt.detail().map(str::to_owned);
        let mut qr_png = None;
        if !stage.is_terminal() && attempt.qr_available() && last_qr_generation != Some(generation)
        {
            match hub.login_qr(account, attempt_id, generation) {
                Ok(bytes) => {
                    qr_png = Some(bytes);
                    last_qr_generation = Some(generation);
                }
                Err(error) if is_http_status(&error, 409) => {
                    // Another refresh replaced this QR; poll again for the new
                    // generation instead of aborting the login.
                }
                Err(error) => return Err(error),
            }
        }
        let changed = last_stage != Some(stage) || last_detail != detail || qr_png.is_some();
        if changed {
            let update = LoginUpdate {
                attempt: attempt.clone(),
                stage,
                qr_generation: generation,
                qr_png,
                expires_at: attempt.expires_at(),
                detail: detail.clone(),
            };
            if !on_update(update) {
                return Ok(());
            }
        }
        if stage.is_terminal() {
            return Ok(());
        }
        last_stage = Some(stage);
        last_detail = detail;
        sleep_until_stopped(interval, &mut should_stop);
    }
    Ok(())
}

/// Keeps an account event stream connected, reconnecting with the last handled
/// cursor. A cursor-expired failure clears the cursor so the next connection
/// starts at the current event head.
pub fn follow_events(
    hub: &HubClient,
    account: &str,
    reconnect: Duration,
    mut should_stop: impl FnMut() -> bool,
    mut on_connected: impl FnMut(),
    mut on_event: impl FnMut(WechatEvent),
    mut on_error: impl FnMut(&anyhow::Error),
) {
    let mut cursor: Option<String> = None;
    while !should_stop() {
        let after = cursor.clone();
        let result =
            hub.stream_events_with(account, after.as_deref(), &mut on_connected, |event| {
                if !event.cursor.is_empty() {
                    cursor = Some(event.cursor.clone());
                }
                on_event(event);
            });
        if should_stop() {
            break;
        }
        match result {
            Ok(()) => {}
            Err(error) => {
                on_error(&error);
                if is_cursor_expired(&error) {
                    cursor = None;
                }
            }
        }
        sleep_until_stopped(reconnect, &mut should_stop);
    }
}

fn is_http_status(error: &anyhow::Error, status: u16) -> bool {
    error.chain().any(|cause| {
        cause
            .downcast_ref::<reqwest::Error>()
            .and_then(reqwest::Error::status)
            .is_some_and(|code| code.as_u16() == status)
    })
}

fn is_cursor_expired(error: &anyhow::Error) -> bool {
    error.to_string().contains("event_cursor_expired") || is_http_status(error, 410)
}

fn sleep_until_stopped(duration: Duration, should_stop: &mut impl FnMut() -> bool) {
    let deadline = Instant::now() + duration;
    while !should_stop() {
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        std::thread::sleep((deadline - now).min(Duration::from_millis(20)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{Read, Write},
        net::TcpListener,
        sync::{Arc, Mutex},
    };

    fn serve(responses: Vec<(&'static str, &'static str)>) -> (String, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let base = format!("http://{}/", listener.local_addr().expect("address"));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let seen = requests.clone();
        std::thread::spawn(move || {
            for (status, body) in responses {
                let (mut stream, _) = listener.accept().expect("accept");
                let mut buffer = [0u8; 4096];
                let read = stream.read(&mut buffer).unwrap_or(0);
                let request = String::from_utf8_lossy(&buffer[..read]);
                let method_path = request
                    .lines()
                    .next()
                    .unwrap_or("")
                    .split_whitespace()
                    .take(2)
                    .collect::<Vec<_>>()
                    .join(" ");
                seen.lock().unwrap().push(method_path);
                let response = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes());
            }
        });
        (base, requests)
    }

    fn client(base: &str) -> HubClient {
        HubClient::new(base, &"k".repeat(40)).expect("client")
    }

    #[test]
    fn snapshot_keeps_existing_selection_and_fetches_it() {
        let (base, requests) = serve(vec![
            ("200 OK", r#"{"items":[{"id":"t1"},{"id":"t2"}]}"#),
            ("200 OK", r#"{"items":[{"id":"m1","type":1,"body":"hi"}]}"#),
        ]);
        let snapshot = fetch_snapshot(&client(&base), "a", Some("t2")).expect("snapshot");
        assert_eq!(snapshot.threads.len(), 2);
        assert_eq!(snapshot.selected_thread.as_deref(), Some("t2"));
        assert_eq!(snapshot.messages.len(), 1);
        assert_eq!(
            *requests.lock().unwrap(),
            vec![
                "GET /v1/accounts/a/threads?limit=50",
                "GET /v1/accounts/a/threads/t2/messages?limit=50",
            ]
        );
    }

    #[test]
    fn snapshot_falls_back_to_first_thread() {
        let (base, requests) = serve(vec![
            ("200 OK", r#"{"items":[{"id":"t1"}]}"#),
            ("200 OK", r#"{"items":[]}"#),
        ]);
        let snapshot = fetch_snapshot(&client(&base), "a", Some("missing")).expect("snapshot");
        assert_eq!(snapshot.selected_thread.as_deref(), Some("t1"));
        assert!(snapshot.messages.is_empty());
        assert_eq!(
            requests.lock().unwrap()[1],
            "GET /v1/accounts/a/threads/t1/messages?limit=50"
        );
    }

    #[test]
    fn login_follow_fetches_qr_then_waits_for_terminal_state() {
        let (base, requests) = serve(vec![
            (
                "200 OK",
                r#"{"id":"a1","state":"awaiting_scan","result":{"qrAvailable":true,"qrGeneration":4}}"#,
            ),
            ("200 OK", "PNGDATA"),
            (
                "200 OK",
                r#"{"id":"a1","state":"awaiting_approval","result":{"qrAvailable":true,"qrGeneration":4}}"#,
            ),
            ("200 OK", r#"{"id":"a1","state":"succeeded","result":{}}"#),
        ]);
        let mut updates = Vec::new();
        follow_login(
            &client(&base),
            "a",
            "a1",
            Duration::from_millis(1),
            || false,
            |update| {
                updates.push(update);
                true
            },
        )
        .expect("login follow");
        assert_eq!(updates.len(), 3);
        assert_eq!(updates[0].stage, LoginStage::AwaitingScan);
        assert_eq!(updates[0].qr_generation, 4);
        assert_eq!(updates[0].qr_png.as_deref(), Some(&b"PNGDATA"[..]));
        assert_eq!(updates[1].stage, LoginStage::AwaitingApproval);
        assert!(updates[1].qr_png.is_none());
        assert_eq!(updates[2].stage, LoginStage::Succeeded);
        assert!(updates[2].stage.is_terminal());
        assert_eq!(
            *requests.lock().unwrap(),
            vec![
                "GET /v1/accounts/a/login-attempts/a1",
                "GET /v1/accounts/a/login-attempts/a1/qr?generation=4",
                "GET /v1/accounts/a/login-attempts/a1",
                "GET /v1/accounts/a/login-attempts/a1",
            ]
        );
    }

    #[test]
    fn login_follow_refreshes_qr_when_generation_changes() {
        let (base, requests) = serve(vec![
            (
                "200 OK",
                r#"{"id":"a1","state":"awaiting_scan","result":{"qrAvailable":true,"qrGeneration":1}}"#,
            ),
            ("200 OK", "PNG1"),
            (
                "200 OK",
                r#"{"id":"a1","state":"awaiting_scan","result":{"qrAvailable":true,"qrGeneration":1}}"#,
            ),
            (
                "200 OK",
                r#"{"id":"a1","state":"awaiting_scan","result":{"qrAvailable":true,"qrGeneration":2}}"#,
            ),
            ("200 OK", "PNG2"),
            ("200 OK", r#"{"id":"a1","state":"succeeded","result":{}}"#),
        ]);
        let mut updates = Vec::new();
        follow_login(
            &client(&base),
            "a",
            "a1",
            Duration::from_millis(1),
            || false,
            |update| {
                updates.push(update);
                true
            },
        )
        .expect("login follow");
        assert_eq!(updates.len(), 3);
        assert_eq!(updates[0].qr_generation, 1);
        assert_eq!(updates[0].qr_png.as_deref(), Some(&b"PNG1"[..]));
        assert_eq!(updates[1].qr_generation, 2);
        assert_eq!(updates[1].qr_png.as_deref(), Some(&b"PNG2"[..]));
        assert_eq!(updates[2].stage, LoginStage::Succeeded);
        assert_eq!(
            *requests.lock().unwrap(),
            vec![
                "GET /v1/accounts/a/login-attempts/a1",
                "GET /v1/accounts/a/login-attempts/a1/qr?generation=1",
                "GET /v1/accounts/a/login-attempts/a1",
                "GET /v1/accounts/a/login-attempts/a1",
                "GET /v1/accounts/a/login-attempts/a1/qr?generation=2",
                "GET /v1/accounts/a/login-attempts/a1",
            ]
        );
    }

    #[test]
    fn login_follow_retries_superseded_qr() {
        let (base, requests) = serve(vec![
            (
                "200 OK",
                r#"{"id":"a1","state":"awaiting_scan","result":{"qrAvailable":true,"qrGeneration":1}}"#,
            ),
            (
                "409 Conflict",
                r#"{"error":{"code":"login_challenge_superseded"}}"#,
            ),
            (
                "200 OK",
                r#"{"id":"a1","state":"awaiting_scan","result":{"qrAvailable":true,"qrGeneration":2}}"#,
            ),
            ("200 OK", "PNG2"),
            ("200 OK", r#"{"id":"a1","state":"succeeded","result":{}}"#),
        ]);
        let mut updates = Vec::new();
        follow_login(
            &client(&base),
            "a",
            "a1",
            Duration::from_millis(1),
            || false,
            |update| {
                updates.push(update);
                true
            },
        )
        .expect("login follow");
        assert_eq!(updates.len(), 3);
        assert!(updates[0].qr_png.is_none());
        assert_eq!(updates[1].qr_generation, 2);
        assert_eq!(updates[1].qr_png.as_deref(), Some(&b"PNG2"[..]));
        assert_eq!(updates[2].stage, LoginStage::Succeeded);
        assert_eq!(requests.lock().unwrap().len(), 5);
    }

    #[test]
    fn event_follow_reconnects_with_last_cursor() {
        let (base, requests) = serve(vec![
            (
                "200 OK",
                "id: 1\ndata: {\"cursor\":\"1\",\"kind\":\"message.committed\",\"data\":{}}\n\nid: 2\ndata: {\"cursor\":\"2\",\"kind\":\"message.committed\",\"data\":{}}\n\n",
            ),
            (
                "200 OK",
                "id: 3\ndata: {\"cursor\":\"3\",\"kind\":\"ping\",\"data\":{}}\n\n",
            ),
        ]);
        let events = Arc::new(Mutex::new(Vec::new()));
        let errors = Arc::new(Mutex::new(Vec::new()));
        let connections = Arc::new(Mutex::new(0usize));
        let stop = Arc::new(Mutex::new(false));
        follow_events(
            &client(&base),
            "a",
            Duration::from_millis(1),
            {
                let stop = stop.clone();
                move || *stop.lock().unwrap()
            },
            {
                let connections = connections.clone();
                move || *connections.lock().unwrap() += 1
            },
            {
                let events = events.clone();
                move |event| events.lock().unwrap().push(event.cursor)
            },
            {
                let errors = errors.clone();
                let stop = stop.clone();
                move |error| {
                    errors.lock().unwrap().push(error.to_string());
                    *stop.lock().unwrap() = true;
                }
            },
        );
        assert_eq!(*events.lock().unwrap(), vec!["1", "2", "3"]);
        assert_eq!(*connections.lock().unwrap(), 2);
        assert!(!errors.lock().unwrap().is_empty());
        assert_eq!(
            *requests.lock().unwrap(),
            vec![
                "GET /v1/accounts/a/events/stream",
                "GET /v1/accounts/a/events/stream?after=2",
            ]
        );
    }

    #[test]
    fn event_follow_clears_cursor_after_cursor_expired() {
        let (base, requests) = serve(vec![
            (
                "200 OK",
                "id: 7\ndata: {\"cursor\":\"7\",\"kind\":\"message.committed\",\"data\":{}}\n\n",
            ),
            (
                "200 OK",
                "event: error\ndata: {\"error\":{\"code\":\"event_cursor_expired\"}}\n\n",
            ),
            (
                "200 OK",
                "id: 8\ndata: {\"cursor\":\"8\",\"kind\":\"message.committed\",\"data\":{}}\n\n",
            ),
        ]);
        let events = Arc::new(Mutex::new(Vec::new()));
        let errors = Arc::new(Mutex::new(0usize));
        let stop = Arc::new(Mutex::new(false));
        follow_events(
            &client(&base),
            "a",
            Duration::from_millis(1),
            {
                let stop = stop.clone();
                move || *stop.lock().unwrap()
            },
            || {},
            {
                let events = events.clone();
                move |event| events.lock().unwrap().push(event.cursor)
            },
            {
                let errors = errors.clone();
                let stop = stop.clone();
                move |_| {
                    let mut errors = errors.lock().unwrap();
                    *errors += 1;
                    if *errors >= 2 {
                        *stop.lock().unwrap() = true;
                    }
                }
            },
        );
        assert_eq!(*events.lock().unwrap(), vec!["7", "8"]);
        assert_eq!(*errors.lock().unwrap(), 2);
        assert_eq!(
            *requests.lock().unwrap(),
            vec![
                "GET /v1/accounts/a/events/stream",
                "GET /v1/accounts/a/events/stream?after=7",
                "GET /v1/accounts/a/events/stream",
            ]
        );
    }

    #[test]
    fn voice_fetch_rejects_unverified_assets() {
        let (base, requests) = serve(vec![(
            "200 OK",
            r#"{"items":[{"messageId":"m1","assets":[{"kind":"voice","state":"pending","contentType":"audio/wav","contentUrl":"/v1/accounts/a/media/1/content"}]}]}"#,
        )]);
        let error = fetch_voice_wav(&client(&base), "a", "m1").expect_err("pending asset");
        assert!(error.to_string().contains("no verified voice asset"));
        assert_eq!(requests.lock().unwrap().len(), 1);
    }
}
