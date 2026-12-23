//! Blocking hub task helpers that frontends run on background workers.

use crate::{
    client::HubClient,
    media::select_voice_asset,
    models::{LoginAttempt, Message, Thread},
};
use anyhow::{Context, Result, bail};
use std::time::Duration;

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

/// Original and latest login attempt states plus the QR image when ready.
#[derive(Clone, Debug)]
pub struct LoginOutcome {
    pub attempt: LoginAttempt,
    pub current: LoginAttempt,
    pub qr_png: Option<Vec<u8>>,
}

/// Starts a QR login attempt and polls until the QR image can be fetched or
/// the poll limit is reached.
pub fn run_login_poll(
    hub: &HubClient,
    account: &str,
    max_polls: usize,
    interval: Duration,
) -> Result<LoginOutcome> {
    let attempt = hub.start_login(account)?;
    let mut current = attempt.clone();
    for poll in 0..max_polls {
        let generation = current
            .result
            .get("qrGeneration")
            .and_then(|value| value.as_u64())
            .unwrap_or(0);
        let ready = current
            .result
            .get("qrAvailable")
            .and_then(|value| value.as_bool())
            .unwrap_or(false)
            || current.state == "awaiting_scan";
        if ready {
            let qr_png = hub.login_qr(account, &current.id, generation)?;
            return Ok(LoginOutcome {
                attempt,
                current,
                qr_png: Some(qr_png),
            });
        }
        if poll + 1 < max_polls {
            std::thread::sleep(interval);
            current = hub.get_login_attempt(account, &attempt.id)?;
        }
    }
    Ok(LoginOutcome {
        attempt,
        current,
        qr_png: None,
    })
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
    fn login_poll_fetches_qr_when_ready() {
        let (base, requests) = serve(vec![
            (
                "200 OK",
                r#"{"id":"a1","state":"awaiting_scan","result":{"qrAvailable":true,"qrGeneration":4}}"#,
            ),
            ("200 OK", "PNGDATA"),
        ]);
        let outcome =
            run_login_poll(&client(&base), "a", 3, Duration::from_millis(1)).expect("login");
        assert_eq!(outcome.attempt.id, "a1");
        assert_eq!(outcome.qr_png.as_deref(), Some(&b"PNGDATA"[..]));
        assert_eq!(
            *requests.lock().unwrap(),
            vec![
                "POST /v1/accounts/a/login-attempts",
                "GET /v1/accounts/a/login-attempts/a1/qr?generation=4",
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
