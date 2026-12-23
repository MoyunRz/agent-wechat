//! Blocking hub task helpers that frontends run on background workers.

use crate::{
    client::HubClient,
    media::{
        MediaProblem, MediaProblemKind, MediaViewKind, classify_media_problem, is_job_terminal,
        job_problem, lookup_item_error, lookup_problem, select_media_asset, select_voice_asset,
        validate_media_bytes,
    },
    models::{LoginAttempt, LoginStage, MediaAsset, MediaLookupItem, Message, Thread, WechatEvent},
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

/// Verified bytes for one message attachment returned by the hub.
#[derive(Clone, Debug)]
pub struct FetchedMedia {
    pub assets: Vec<MediaAsset>,
    pub asset: MediaAsset,
    pub content_url: String,
    pub bytes: Vec<u8>,
}

/// Outcome of [`fetch_message_media`]. `NeedsTransfer` carries lookup metadata
/// without fetching bytes when the caller asked for a lookup only.
#[derive(Clone, Debug)]
pub enum MediaFetchOutcome {
    Ready(Box<FetchedMedia>),
    NeedsTransfer { assets: Vec<MediaAsset> },
}

/// Structured media failure. `detail` is diagnostic text; frontends should
/// present `problem.kind` titles and hints instead of raw codes.
#[derive(Clone, Debug)]
pub struct MediaFetchError {
    pub problem: MediaProblem,
    pub assets: Vec<MediaAsset>,
    pub detail: String,
}

impl std::fmt::Display for MediaFetchError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "media {}: {}",
            self.problem.kind.as_str(),
            self.detail
        )
    }
}

impl std::error::Error for MediaFetchError {}

fn http_status(error: &anyhow::Error) -> Option<u16> {
    error.chain().find_map(|cause| {
        cause
            .downcast_ref::<reqwest::Error>()
            .and_then(reqwest::Error::status)
            .map(|status| status.as_u16())
    })
}

fn http_failure(error: anyhow::Error, assets: Vec<MediaAsset>, context: &str) -> MediaFetchError {
    let status = http_status(&error);
    let problem =
        classify_media_problem(None, status, None, false).unwrap_or_else(|| match status {
            Some(_) => MediaProblem::new(
                MediaProblemKind::Unavailable,
                false,
                Some("http_error".into()),
            ),
            None => MediaProblem::new(MediaProblemKind::Network, true, None),
        });
    MediaFetchError {
        problem,
        assets,
        detail: format!("{context}: {error:#}"),
    }
}

fn media_failure(
    kind: MediaProblemKind,
    retryable: bool,
    code: &str,
    assets: Vec<MediaAsset>,
    detail: impl Into<String>,
) -> MediaFetchError {
    MediaFetchError {
        problem: MediaProblem::new(kind, retryable, Some(code.to_owned())),
        assets,
        detail: detail.into(),
    }
}

fn lookup_message_item(
    hub: &HubClient,
    account: &str,
    message_id: &str,
) -> Result<MediaLookupItem, MediaFetchError> {
    let items = hub
        .lookup_media(account, &[message_id.to_owned()])
        .map_err(|error| http_failure(error, Vec::new(), "media lookup failed"))?;
    let item = items
        .into_iter()
        .find(|item| item.message_id == message_id)
        .ok_or_else(|| {
            media_failure(
                MediaProblemKind::Missing,
                false,
                "media_asset_not_found",
                Vec::new(),
                "media lookup omitted this message",
            )
        })?;
    if let Some(problem) = lookup_item_error(&item) {
        return Err(MediaFetchError {
            problem,
            assets: item.assets,
            detail: "media lookup item reported an error".into(),
        });
    }
    Ok(item)
}

fn fetch_ready(
    hub: &HubClient,
    assets: Vec<MediaAsset>,
    asset: MediaAsset,
    kind: MediaViewKind,
) -> Result<MediaFetchOutcome, MediaFetchError> {
    let content_url = asset.content_url.clone().ok_or_else(|| {
        media_failure(
            MediaProblemKind::Unsupported,
            false,
            "unsupported_media_variant",
            assets.clone(),
            "selected asset has no hub content URL",
        )
    })?;
    let bytes = hub
        .media_content(&content_url)
        .map_err(|error| http_failure(error, assets.clone(), "media content read failed"))?;
    validate_media_bytes(kind, &bytes).map_err(|error| {
        let code = match kind {
            MediaViewKind::Voice => "unsupported_voice_wav",
            MediaViewKind::Image
            | MediaViewKind::Sticker
            | MediaViewKind::VideoPoster
            | MediaViewKind::Video => "unsupported_media_encoding",
            MediaViewKind::File => "unsupported_media_variant",
        };
        MediaFetchError {
            problem: MediaProblem::unsupported(code),
            assets: assets.clone(),
            detail: format!("{error:#}"),
        }
    })?;
    Ok(MediaFetchOutcome::Ready(Box::new(FetchedMedia {
        assets,
        asset,
        content_url,
        bytes,
    })))
}

/// Transfer policy for [`fetch_message_media`].
#[derive(Clone, Copy, Debug)]
pub struct MediaFetchOptions {
    /// Start one bounded download job when the selected copy is not cached.
    /// When false, lookup metadata is returned as `NeedsTransfer` instead.
    pub allow_transfer: bool,
    /// Wait between job status polls.
    pub poll_interval: Duration,
    /// Deadline for the transfer job and final lookup.
    pub timeout: Duration,
}

impl MediaFetchOptions {
    pub const fn new(allow_transfer: bool, poll_interval: Duration, timeout: Duration) -> Self {
        Self {
            allow_transfer,
            poll_interval,
            timeout,
        }
    }
}

/// Looks up one message's media and returns hub-verified bytes. When the
/// selected copy is not cached and `allow_transfer` is true, starts one
/// bounded download job and waits for it; `needs_review` and terminal
/// failures are returned without sending another transfer. With
/// `allow_transfer` false only the lookup is performed and the assets are
/// returned as `NeedsTransfer`, so a frontend can show file metadata before
/// asking to download.
pub fn fetch_message_media(
    hub: &HubClient,
    account: &str,
    message_id: &str,
    kind: MediaViewKind,
    options: MediaFetchOptions,
    mut should_stop: impl FnMut() -> bool,
) -> std::result::Result<MediaFetchOutcome, MediaFetchError> {
    let deadline = Instant::now() + options.timeout;
    let mut item = lookup_message_item(hub, account, message_id)?;
    if !options.allow_transfer {
        if let Some(problem) = lookup_problem(&item.assets, kind) {
            return Err(MediaFetchError {
                problem,
                assets: item.assets,
                detail: "lookup reported unavailable media".into(),
            });
        }
        if item.assets.is_empty() {
            return Err(media_failure(
                MediaProblemKind::Missing,
                false,
                "media_asset_not_found",
                Vec::new(),
                "lookup returned no assets",
            ));
        }
        return Ok(MediaFetchOutcome::NeedsTransfer {
            assets: item.assets,
        });
    }

    if let Some(asset) = select_media_asset(&item.assets, kind).cloned() {
        return fetch_ready(hub, item.assets, asset, kind);
    }
    if let Some(problem) = lookup_problem(&item.assets, kind) {
        return Err(MediaFetchError {
            problem,
            assets: item.assets,
            detail: "lookup reported unavailable media".into(),
        });
    }
    if should_stop() {
        return Err(media_failure(
            MediaProblemKind::Network,
            true,
            "cancelled",
            item.assets,
            "media fetch cancelled",
        ));
    }

    let quality = kind.suggested_quality();
    let mut job = hub
        .start_media_transfer(account, message_id, None, quality.as_str())
        .map_err(|error| http_failure(error, item.assets.clone(), "media transfer start failed"))?;
    loop {
        if job.state == "available" {
            break;
        }
        if job.state == "needs_review" {
            return Err(media_failure(
                MediaProblemKind::NeedsReview,
                false,
                "needs_review",
                item.assets,
                format!("media job {} needs review", job.id),
            ));
        }
        if is_job_terminal(&job.state) {
            let problem = job_problem(&job).unwrap_or_else(|| {
                MediaProblem::new(
                    MediaProblemKind::Unavailable,
                    job.retryable,
                    Some(job.state.clone()),
                )
            });
            return Err(MediaFetchError {
                problem,
                assets: item.assets,
                detail: format!(
                    "media job {} stopped in state {} ({:?})",
                    job.id, job.state, job.reason
                ),
            });
        }
        if should_stop() {
            return Err(media_failure(
                MediaProblemKind::Network,
                true,
                "cancelled",
                item.assets,
                "media transfer cancelled",
            ));
        }
        if Instant::now() >= deadline {
            return Err(media_failure(
                MediaProblemKind::Network,
                true,
                "media_transfer_timeout",
                item.assets,
                format!("media job {} did not finish before timeout", job.id),
            ));
        }
        sleep_until_stopped(options.poll_interval, &mut should_stop);
        job = hub
            .get_job(account, &job.id)
            .map_err(|error| http_failure(error, item.assets.clone(), "media job poll failed"))?;
    }

    loop {
        if should_stop() {
            return Err(media_failure(
                MediaProblemKind::Network,
                true,
                "cancelled",
                item.assets,
                "media fetch cancelled",
            ));
        }
        item = lookup_message_item(hub, account, message_id)?;
        if let Some(asset) = select_media_asset(&item.assets, kind).cloned() {
            return fetch_ready(hub, item.assets, asset, kind);
        }
        if let Some(problem) = lookup_problem(&item.assets, kind) {
            return Err(MediaFetchError {
                problem,
                assets: item.assets,
                detail: "download finished but no verified copy is selectable".into(),
            });
        }
        if Instant::now() >= deadline {
            return Err(media_failure(
                MediaProblemKind::Network,
                true,
                "media_not_ready",
                item.assets,
                "download finished but the lookup did not list a verified copy",
            ));
        }
        sleep_until_stopped(options.poll_interval, &mut should_stop);
    }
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
    #[derive(Clone, Debug)]
    struct CapturedRequest {
        route: String,
        body: Vec<u8>,
    }

    fn serve_http(
        responses: Vec<(&'static str, Vec<u8>)>,
    ) -> (String, Arc<Mutex<Vec<CapturedRequest>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let base = format!("http://{}/", listener.local_addr().expect("address"));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let seen = requests.clone();
        std::thread::spawn(move || {
            for (status, body) in responses {
                let (mut stream, _) = listener.accept().expect("accept");
                let mut raw = Vec::new();
                let mut buffer = [0u8; 4096];
                let header_end;
                loop {
                    let read = stream.read(&mut buffer).unwrap_or(0);
                    if read == 0 {
                        header_end = raw.len();
                        break;
                    }
                    raw.extend_from_slice(&buffer[..read]);
                    if let Some(index) = raw.windows(4).position(|window| window == b"\r\n\r\n") {
                        header_end = index + 4;
                        break;
                    }
                }
                let headers = String::from_utf8_lossy(&raw[..header_end]).to_string();
                let route = headers
                    .lines()
                    .next()
                    .unwrap_or("")
                    .split_whitespace()
                    .take(2)
                    .collect::<Vec<_>>()
                    .join(" ");
                let content_length = headers
                    .lines()
                    .find_map(|line| {
                        let (name, value) = line.split_once(':')?;
                        name.eq_ignore_ascii_case("content-length")
                            .then(|| value.trim().parse::<usize>().ok())
                            .flatten()
                    })
                    .unwrap_or(0);
                while raw.len() < header_end + content_length {
                    let read = stream.read(&mut buffer).unwrap_or(0);
                    if read == 0 {
                        break;
                    }
                    raw.extend_from_slice(&buffer[..read]);
                }
                let body_bytes = raw
                    .get(header_end..(header_end + content_length).min(raw.len()))
                    .unwrap_or(&[])
                    .to_vec();
                seen.lock().unwrap().push(CapturedRequest {
                    route,
                    body: body_bytes,
                });
                let response_head = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(response_head.as_bytes());
                let _ = stream.write_all(&body);
            }
        });
        (base, requests)
    }

    fn json_body(value: &str) -> Vec<u8> {
        value.as_bytes().to_vec()
    }

    fn media_requests(requests: &Arc<Mutex<Vec<CapturedRequest>>>) -> Vec<String> {
        requests
            .lock()
            .unwrap()
            .iter()
            .map(|request| request.route.clone())
            .collect()
    }

    #[test]
    fn file_lookup_without_transfer_returns_assets_only() {
        let (base, requests) = serve_http(vec![(
            "200 OK",
            json_body(
                r#"{"items":[{"messageId":"m1","assets":[{"id":"a1","kind":"file","variant":"original","state":"pending","filename":"note.txt","byteLength":null}]}]}"#,
            ),
        )]);
        let outcome = fetch_message_media(
            &client(&base),
            "a",
            "m1",
            MediaViewKind::File,
            MediaFetchOptions::new(false, Duration::from_millis(1), Duration::from_secs(1)),
            || false,
        )
        .expect("lookup only");
        match outcome {
            MediaFetchOutcome::NeedsTransfer { assets } => {
                assert_eq!(assets.len(), 1);
                assert_eq!(assets[0].filename.as_deref(), Some("note.txt"));
            }
            MediaFetchOutcome::Ready(_) => panic!("file lookup must not fetch bytes"),
        }
        assert_eq!(
            media_requests(&requests),
            vec!["POST /v1/accounts/a/media/lookup"]
        );
        let body = String::from_utf8(requests.lock().unwrap()[0].body.clone()).unwrap();
        assert!(body.contains(r#""messageIds":["m1"]"#));
    }

    #[test]
    fn pending_image_transfers_then_fetches_verified_bytes() {
        let (base, requests) = serve_http(vec![
            (
                "200 OK",
                json_body(
                    r#"{"items":[{"messageId":"m1","assets":[{"id":"a1","kind":"image","variant":"standard","state":"pending","retryable":true}]}]}"#,
                ),
            ),
            (
                "202 Accepted",
                json_body(r#"{"id":"j1","kind":"download","state":"queued"}"#),
            ),
            (
                "200 OK",
                json_body(r#"{"id":"j1","kind":"download","state":"running"}"#),
            ),
            (
                "200 OK",
                json_body(r#"{"id":"j1","kind":"download","state":"available"}"#),
            ),
            (
                "200 OK",
                json_body(
                    r#"{"items":[{"messageId":"m1","assets":[{"id":"a1","kind":"image","variant":"standard","state":"available","contentType":"image/png","contentUrl":"/v1/accounts/a/media/a1/content"}]}]}"#,
                ),
            ),
            ("200 OK", b"\x89PNG\r\n\x1a\nbody".to_vec()),
        ]);
        let outcome = fetch_message_media(
            &client(&base),
            "a",
            "m1",
            MediaViewKind::Image,
            MediaFetchOptions::new(true, Duration::from_millis(1), Duration::from_secs(2)),
            || false,
        )
        .expect("media fetch");
        let MediaFetchOutcome::Ready(fetched) = outcome else {
            panic!("expected ready media");
        };
        assert_eq!(fetched.asset.id, "a1");
        assert_eq!(fetched.content_url, "/v1/accounts/a/media/a1/content");
        assert_eq!(fetched.bytes, b"\x89PNG\r\n\x1a\nbody");
        assert_eq!(
            media_requests(&requests),
            vec![
                "POST /v1/accounts/a/media/lookup",
                "POST /v1/accounts/a/messages/m1/media-transfers",
                "GET /v1/accounts/a/jobs/j1",
                "GET /v1/accounts/a/jobs/j1",
                "POST /v1/accounts/a/media/lookup",
                "GET /v1/accounts/a/media/a1/content",
            ]
        );
        let transfer: serde_json::Value =
            serde_json::from_slice(&requests.lock().unwrap()[1].body).expect("transfer json");
        assert_eq!(transfer["messageId"], "m1");
        assert!(transfer["assetId"].is_null());
        assert_eq!(transfer["quality"], "best");
    }

    #[test]
    fn failed_transfer_is_returned_without_a_second_request() {
        let (base, requests) = serve_http(vec![
            (
                "200 OK",
                json_body(
                    r#"{"items":[{"messageId":"m1","assets":[{"id":"a1","kind":"voice","variant":"normal","state":"pending"}]}]}"#,
                ),
            ),
            (
                "202 Accepted",
                json_body(r#"{"id":"j1","kind":"download","state":"queued","retryable":true}"#),
            ),
            (
                "200 OK",
                json_body(
                    r#"{"id":"j1","kind":"download","state":"failed","reason":"media_expired","retryable":true}"#,
                ),
            ),
        ]);
        let error = fetch_message_media(
            &client(&base),
            "a",
            "m1",
            MediaViewKind::Voice,
            MediaFetchOptions::new(true, Duration::from_millis(1), Duration::from_secs(2)),
            || false,
        )
        .expect_err("failed job");
        assert_eq!(error.problem.kind, MediaProblemKind::Expired);
        assert!(error.problem.retryable);
        assert_eq!(media_requests(&requests).len(), 3);
    }

    #[test]
    fn needs_review_transfer_is_not_retried() {
        let (base, requests) = serve_http(vec![
            (
                "200 OK",
                json_body(
                    r#"{"items":[{"messageId":"m1","assets":[{"id":"a1","kind":"video","variant":"normal","state":"pending"}]}]}"#,
                ),
            ),
            (
                "202 Accepted",
                json_body(r#"{"id":"j1","kind":"download","state":"needs_review"}"#),
            ),
        ]);
        let error = fetch_message_media(
            &client(&base),
            "a",
            "m1",
            MediaViewKind::Video,
            MediaFetchOptions::new(true, Duration::from_millis(1), Duration::from_secs(2)),
            || false,
        )
        .expect_err("needs review");
        assert_eq!(error.problem.kind, MediaProblemKind::NeedsReview);
        assert!(!error.problem.retryable);
        assert_eq!(media_requests(&requests).len(), 2);
    }

    #[test]
    fn external_content_url_is_never_fetched() {
        let (base, requests) = serve_http(vec![(
            "200 OK",
            json_body(
                r#"{"items":[{"messageId":"m1","assets":[{"id":"a1","kind":"image","variant":"standard","state":"available","contentType":"image/png","contentUrl":"https://cdn.example/a"}]}]}"#,
            ),
        )]);
        let error = fetch_message_media(
            &client(&base),
            "a",
            "m1",
            MediaViewKind::Image,
            MediaFetchOptions::new(true, Duration::from_millis(1), Duration::from_secs(2)),
            || false,
        )
        .expect_err("external url");
        assert_eq!(error.problem.kind, MediaProblemKind::Unsupported);
        assert_eq!(
            media_requests(&requests),
            vec!["POST /v1/accounts/a/media/lookup"]
        );
    }

    #[test]
    fn invalid_voice_bytes_are_rejected_before_playback() {
        let (base, requests) = serve_http(vec![
            (
                "200 OK",
                json_body(
                    r#"{"items":[{"messageId":"m1","assets":[{"id":"a1","kind":"voice","variant":"normal","state":"pending"}]}]}"#,
                ),
            ),
            (
                "202 Accepted",
                json_body(r#"{"id":"j1","kind":"download","state":"queued"}"#),
            ),
            (
                "200 OK",
                json_body(r#"{"id":"j1","kind":"download","state":"available"}"#),
            ),
            (
                "200 OK",
                json_body(
                    r#"{"items":[{"messageId":"m1","assets":[{"id":"a1","kind":"voice","variant":"normal","state":"available","contentType":"audio/wav","contentUrl":"/v1/accounts/a/media/a1/content"}]}]}"#,
                ),
            ),
            ("200 OK", b"not a wav".to_vec()),
        ]);
        let error = fetch_message_media(
            &client(&base),
            "a",
            "m1",
            MediaViewKind::Voice,
            MediaFetchOptions::new(true, Duration::from_millis(1), Duration::from_secs(2)),
            || false,
        )
        .expect_err("invalid wav");
        assert_eq!(error.problem.kind, MediaProblemKind::Unsupported);
        assert_eq!(media_requests(&requests).len(), 5);
    }

    #[test]
    fn video_poster_requests_thumbnail_quality() {
        let (base, requests) = serve_http(vec![
            (
                "200 OK",
                json_body(
                    r#"{"items":[{"messageId":"m1","assets":[{"id":"v1","kind":"video","variant":"normal","state":"pending"},{"id":"p1","kind":"video","variant":"thumbnail","state":"pending"}]}]}"#,
                ),
            ),
            (
                "202 Accepted",
                json_body(r#"{"id":"j1","kind":"download","state":"queued"}"#),
            ),
            (
                "200 OK",
                json_body(r#"{"id":"j1","kind":"download","state":"available"}"#),
            ),
            (
                "200 OK",
                json_body(
                    r#"{"items":[{"messageId":"m1","assets":[{"id":"v1","kind":"video","variant":"normal","state":"pending"},{"id":"p1","kind":"video","variant":"thumbnail","state":"available","contentType":"image/jpeg","contentUrl":"/v1/accounts/a/media/p1/content"}]}]}"#,
                ),
            ),
            ("200 OK", b"\xff\xd8\xffposter".to_vec()),
        ]);
        let outcome = fetch_message_media(
            &client(&base),
            "a",
            "m1",
            MediaViewKind::VideoPoster,
            MediaFetchOptions::new(true, Duration::from_millis(1), Duration::from_secs(2)),
            || false,
        )
        .expect("video poster");
        match outcome {
            MediaFetchOutcome::Ready(fetched) => assert_eq!(fetched.asset.id, "p1"),
            MediaFetchOutcome::NeedsTransfer { .. } => panic!("expected poster bytes"),
        }
        let transfer: serde_json::Value =
            serde_json::from_slice(&requests.lock().unwrap()[1].body).expect("transfer json");
        assert_eq!(transfer["quality"], "thumbnail");
    }

    #[test]
    fn lookup_http_failure_is_retryable_network_problem() {
        let (base, requests) = serve_http(vec![(
            "500 Internal Server Error",
            json_body(r#"{"error":{"code":"unavailable"}}"#),
        )]);
        let error = fetch_message_media(
            &client(&base),
            "a",
            "m1",
            MediaViewKind::Image,
            MediaFetchOptions::new(true, Duration::from_millis(1), Duration::from_secs(2)),
            || false,
        )
        .expect_err("lookup failed");
        assert_eq!(error.problem.kind, MediaProblemKind::Network);
        assert!(error.problem.retryable);
        assert_eq!(media_requests(&requests).len(), 1);
    }
}
