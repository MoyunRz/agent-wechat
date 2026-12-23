//! Blocking hub task helpers that frontends run on background workers.

use crate::{
    client::{HubApiError, HubClient},
    media::{
        MediaProblem, MediaProblemKind, MediaViewKind, OutboundMediaKind, classify_media_problem,
        content_type_for_filename, is_job_terminal, job_problem, lookup_item_error, lookup_problem,
        select_media_asset, select_voice_asset, validate_media_bytes,
    },
    models::{
        Contact, LoginAttempt, LoginStage, MediaAsset, MediaJob, MediaLookupItem, Message,
        Operation, OwnedMediaSource, Thread, WechatEvent,
    },
};
use anyhow::{Context, Result, bail};
use std::{
    path::Path,
    time::{Duration, Instant},
};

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

/// Result of following one asynchronous hub operation to a terminal state.
#[derive(Clone, Debug)]
pub struct OperationWait {
    pub operation: Operation,
    pub terminal: bool,
    pub detail: Option<String>,
}

/// Follows an operation with bounded polling. `terminal` is false when the
/// deadline, cancellation or a poll error interrupted the wait, so callers can
/// report an uncertain result instead of retrying a mutation blindly.
pub fn wait_operation(
    hub: &HubClient,
    account: &str,
    mut operation: Operation,
    poll_interval: Duration,
    timeout: Duration,
    mut should_stop: impl FnMut() -> bool,
) -> OperationWait {
    if operation.is_terminal() {
        return OperationWait {
            operation,
            terminal: true,
            detail: None,
        };
    }
    let deadline = Instant::now() + timeout;
    loop {
        if should_stop() {
            return OperationWait {
                operation,
                terminal: false,
                detail: Some("cancelled".into()),
            };
        }
        if Instant::now() >= deadline {
            return OperationWait {
                operation,
                terminal: false,
                detail: Some("timeout".into()),
            };
        }
        sleep_until_stopped(poll_interval, &mut should_stop);
        if should_stop() {
            return OperationWait {
                operation,
                terminal: false,
                detail: Some("cancelled".into()),
            };
        }
        match hub.get_operation(account, &operation.id) {
            Ok(next) => {
                operation = next;
                if operation.is_terminal() {
                    return OperationWait {
                        operation,
                        terminal: true,
                        detail: None,
                    };
                }
            }
            Err(error) => {
                return OperationWait {
                    operation,
                    terminal: false,
                    detail: Some(format!("{error:#}")),
                };
            }
        }
    }
}

/// Loads the whole saved contact directory with cursor paging, bounded to
/// forty pages of 200 rows.
pub fn fetch_contact_directory(hub: &HubClient, account: &str) -> Result<Vec<Contact>> {
    let mut items = Vec::new();
    let mut cursor: Option<String> = None;
    for _ in 0..40 {
        let page = hub.list_contacts(account, "", 200, cursor.as_deref())?;
        items.extend(page.items);
        cursor = page.next_cursor.filter(|next| !next.is_empty());
        if cursor.is_none() {
            break;
        }
    }
    Ok(items)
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

/// One outbound attachment selected for upload and send.
#[derive(Clone, Copy, Debug)]
pub struct OutboundAttachment<'a> {
    pub path: &'a Path,
    pub filename: &'a str,
    pub kind: OutboundMediaKind,
}

/// Poll policy for an outbound attachment send job.
#[derive(Clone, Copy, Debug)]
pub struct OutboundMediaOptions {
    pub poll_interval: Duration,
    pub timeout: Duration,
}

impl OutboundMediaOptions {
    pub const fn new(poll_interval: Duration, timeout: Duration) -> Self {
        Self {
            poll_interval,
            timeout,
        }
    }
}

/// Result of an uploaded attachment whose send job reached `accepted`.
#[derive(Clone, Debug)]
pub struct OutboundMediaSend {
    pub source: OwnedMediaSource,
    pub job: MediaJob,
}

/// Structured outbound attachment failure or uncertain outcome. `job` is set
/// once the hub created a send job; `needs_review` means the outcome is unknown
/// and must not be resent automatically.
#[derive(Clone, Debug)]
pub struct OutboundMediaError {
    pub problem: MediaProblem,
    pub detail: String,
    pub source: Option<Box<OwnedMediaSource>>,
    pub job: Option<Box<MediaJob>>,
}

impl std::fmt::Display for OutboundMediaError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "attachment {}: {}",
            self.problem.kind.as_str(),
            self.detail
        )
    }
}

impl std::error::Error for OutboundMediaError {}

fn outbound_error(
    problem: MediaProblem,
    detail: impl Into<String>,
    source: Option<OwnedMediaSource>,
    job: Option<MediaJob>,
) -> OutboundMediaError {
    OutboundMediaError {
        problem,
        detail: detail.into(),
        source: source.map(Box::new),
        job: job.map(Box::new),
    }
}

fn api_details(error: &anyhow::Error) -> (Option<u16>, Option<String>) {
    for cause in error.chain() {
        if let Some(api) = cause.downcast_ref::<HubApiError>() {
            return (Some(api.status), api.code.clone());
        }
        if let Some(response) = cause.downcast_ref::<reqwest::Error>()
            && let Some(status) = response.status()
        {
            return (Some(status.as_u16()), None);
        }
    }
    (None, None)
}

fn upload_failure(error: anyhow::Error) -> OutboundMediaError {
    let (status, code) = api_details(&error);
    let retryable = status.is_none()
        || matches!(status, Some(0 | 408 | 429))
        || status.is_some_and(|code| code >= 500);
    let problem = if matches!(status, Some(413))
        || matches!(
            code.as_deref(),
            Some("upload_too_large" | "invalid_upload" | "file_required")
        ) {
        MediaProblem::unsupported(code.as_deref().unwrap_or("upload_too_large"))
    } else if let Some(problem) = classify_media_problem(code.as_deref(), status, None, retryable) {
        problem
    } else if retryable {
        MediaProblem::new(MediaProblemKind::Network, true, code)
    } else {
        MediaProblem::new(MediaProblemKind::Unavailable, false, code)
    };
    outbound_error(
        problem,
        format!("attachment upload failed: {error:#}"),
        None,
        None,
    )
}

fn send_start_failure(error: anyhow::Error, source: OwnedMediaSource) -> OutboundMediaError {
    let (status, code) = api_details(&error);
    if status.is_some_and(|status| (400..500).contains(&status))
        && !matches!(status, Some(408 | 429))
    {
        let problem =
            classify_media_problem(code.as_deref(), status, None, false).unwrap_or_else(|| {
                MediaProblem::new(MediaProblemKind::Unavailable, false, code.clone())
            });
        outbound_error(
            problem,
            format!("attachment send was rejected: {error:#}"),
            Some(source),
            None,
        )
    } else {
        outbound_error(
            MediaProblem::new(
                MediaProblemKind::NeedsReview,
                false,
                Some("send_result_unknown".into()),
            ),
            format!("attachment send outcome is unknown: {error:#}"),
            Some(source),
            None,
        )
    }
}

/// Uploads one local attachment and waits for its hub send job. A definite
/// rejection returns its structured problem; a lost or timed-out response after
/// the send was started returns `needs_review` so callers never resend
/// automatically.
pub fn send_outbound_media(
    hub: &HubClient,
    account: &str,
    thread_id: &str,
    attachment: OutboundAttachment<'_>,
    options: OutboundMediaOptions,
    mut should_stop: impl FnMut() -> bool,
) -> std::result::Result<OutboundMediaSend, OutboundMediaError> {
    let metadata = std::fs::metadata(attachment.path).map_err(|error| {
        outbound_error(
            MediaProblem::new(
                MediaProblemKind::Unavailable,
                false,
                Some("attachment_unreadable".into()),
            ),
            format!("cannot read attachment metadata: {error}"),
            None,
            None,
        )
    })?;
    let size = metadata.len();
    if size == 0 {
        return Err(outbound_error(
            MediaProblem::unsupported("attachment_empty"),
            "attachment is empty",
            None,
            None,
        ));
    }
    if size > attachment.kind.max_source_bytes() {
        return Err(outbound_error(
            MediaProblem::unsupported("attachment_too_large"),
            format!(
                "attachment is {size} bytes; limit is {} bytes",
                attachment.kind.max_source_bytes()
            ),
            None,
            None,
        ));
    }
    let content_type = content_type_for_filename(attachment.filename);
    let source = hub
        .upload_media_file(account, attachment.path, attachment.filename, content_type)
        .map_err(upload_failure)?;
    if should_stop() {
        return Err(outbound_error(
            MediaProblem::new(MediaProblemKind::Network, true, Some("cancelled".into())),
            "attachment upload cancelled before send",
            Some(source),
            None,
        ));
    }
    let mut job = hub
        .send_media(account, thread_id, attachment.kind.as_str(), &source.id)
        .map_err(|error| send_start_failure(error, source.clone()))?;
    let deadline = Instant::now() + options.timeout;
    loop {
        if job.state == "accepted" {
            return Ok(OutboundMediaSend { source, job });
        }
        if job.state == "needs_review" {
            return Err(outbound_error(
                MediaProblem::new(
                    MediaProblemKind::NeedsReview,
                    false,
                    Some("needs_review".into()),
                ),
                format!("send job {} needs review", job.id),
                Some(source),
                Some(job),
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
            return Err(outbound_error(
                problem,
                format!("send job {} stopped in state {}", job.id, job.state),
                Some(source),
                Some(job),
            ));
        }
        if should_stop() {
            return Err(outbound_error(
                MediaProblem::new(
                    MediaProblemKind::NeedsReview,
                    false,
                    Some("send_result_unknown".into()),
                ),
                format!("send job {} result unknown after cancellation", job.id),
                Some(source),
                Some(job),
            ));
        }
        if Instant::now() >= deadline {
            return Err(outbound_error(
                MediaProblem::new(
                    MediaProblemKind::NeedsReview,
                    false,
                    Some("send_result_timeout".into()),
                ),
                format!("send job {} did not finish before timeout", job.id),
                Some(source),
                Some(job),
            ));
        }
        sleep_until_stopped(options.poll_interval, &mut should_stop);
        if should_stop() {
            return Err(outbound_error(
                MediaProblem::new(
                    MediaProblemKind::NeedsReview,
                    false,
                    Some("send_result_unknown".into()),
                ),
                format!("send job {} result unknown after cancellation", job.id),
                Some(source),
                Some(job),
            ));
        }
        match hub.get_job(account, &job.id) {
            Ok(next) => job = next,
            Err(error) => {
                let (status, _) = api_details(&error);
                if status.is_some_and(|status| matches!(status, 401 | 403 | 404 | 409)) {
                    return Err(outbound_error(
                        MediaProblem::new(
                            MediaProblemKind::NeedsReview,
                            false,
                            Some("send_result_unknown".into()),
                        ),
                        format!("send job {} status unavailable: {error:#}", job.id),
                        Some(source),
                        Some(job),
                    ));
                }
                // A transient poll failure keeps the existing job and retries
                // until the deadline; the result stays uncertain otherwise.
            }
        }
    }
}

fn http_status(error: &anyhow::Error) -> Option<u16> {
    api_details(error).0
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
        if item.assets.is_empty() {
            return Err(media_failure(
                MediaProblemKind::Missing,
                false,
                "media_asset_not_found",
                Vec::new(),
                "lookup returned no assets",
            ));
        }
        // A metadata-only lookup may see an already cached copy (for example
        // after the hub's proactive download finished). That is still usable
        // metadata; callers decide whether to fetch bytes separately.
        if select_media_asset(&item.assets, kind).is_none()
            && let Some(problem) = lookup_problem(&item.assets, kind)
        {
            return Err(MediaFetchError {
                problem,
                assets: item.assets,
                detail: "lookup reported unavailable media".into(),
            });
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
    fn file_metadata_lookup_accepts_already_available_copy() {
        let (base, requests) = serve_http(vec![(
            "200 OK",
            json_body(
                r#"{"items":[{"messageId":"m1","assets":[{"id":"a1","kind":"file","variant":"original","state":"available","filename":"already.txt","byteLength":45,"contentType":"text/plain","contentUrl":"/v1/accounts/a/media/a1/content"}]}]}"#,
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
        .expect("metadata lookup");
        match outcome {
            MediaFetchOutcome::NeedsTransfer { assets } => {
                let metadata = crate::media::select_file_metadata(&assets).expect("metadata");
                assert_eq!(metadata.filename.as_deref(), Some("already.txt"));
                assert_eq!(metadata.byte_length, Some(45));
            }
            MediaFetchOutcome::Ready(_) => panic!("metadata lookup must not fetch bytes"),
        }
        assert_eq!(
            media_requests(&requests),
            vec!["POST /v1/accounts/a/media/lookup"]
        );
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
    fn temp_attachment(contents: &[u8]) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!(
            "wechat-gpui-outbound-{}-{}.txt",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::write(&path, contents).expect("temp attachment");
        path
    }

    fn outbound_options() -> OutboundMediaOptions {
        OutboundMediaOptions::new(Duration::from_millis(1), Duration::from_secs(2))
    }

    #[test]
    fn outbound_media_uploads_then_polls_until_accepted() {
        let path = temp_attachment(b"hello");
        let (base, requests) = serve_http(vec![
            (
                "201 Created",
                json_body(
                    r#"{"id":"upload_1","name":"note.txt","mediaType":"text/plain","byteLength":5,"sha256":"abc","createdAt":"2026-01-01T00:00:00Z"}"#,
                ),
            ),
            (
                "202 Accepted",
                json_body(r#"{"id":"send_1","kind":"send","state":"queued"}"#),
            ),
            (
                "200 OK",
                json_body(r#"{"id":"send_1","kind":"send","state":"running"}"#),
            ),
            (
                "200 OK",
                json_body(
                    r#"{"id":"send_1","kind":"send","state":"accepted","serverMessageId":"sm1"}"#,
                ),
            ),
        ]);
        let result = send_outbound_media(
            &client(&base),
            "a",
            "t1",
            OutboundAttachment {
                path: &path,
                filename: "note.txt",
                kind: OutboundMediaKind::File,
            },
            outbound_options(),
            || false,
        )
        .expect("outbound send");
        let _ = std::fs::remove_file(&path);
        assert_eq!(result.source.id, "upload_1");
        assert_eq!(result.job.state, "accepted");
        assert_eq!(result.job.server_message_id.as_deref(), Some("sm1"));
        let captured = requests.lock().unwrap();
        assert_eq!(
            captured
                .iter()
                .map(|request| request.route.as_str())
                .collect::<Vec<_>>(),
            vec![
                "POST /v1/accounts/a/uploads",
                "POST /v1/accounts/a/sends",
                "GET /v1/accounts/a/jobs/send_1",
                "GET /v1/accounts/a/jobs/send_1",
            ]
        );
        let upload = String::from_utf8_lossy(&captured[0].body);
        assert!(upload.contains("name=\"file\""));
        assert!(upload.contains("filename=\"note.txt\""));
        assert!(upload.contains("hello"));
        let send: serde_json::Value = serde_json::from_slice(&captured[1].body).expect("send json");
        assert_eq!(send["threadId"], "t1");
        assert_eq!(send["kind"], "file");
        assert_eq!(send["sourceId"], "upload_1");
    }

    #[test]
    fn outbound_needs_review_is_not_retried() {
        let path = temp_attachment(b"hello");
        let (base, requests) = serve_http(vec![
            (
                "201 Created",
                json_body(
                    r#"{"id":"upload_1","name":"note.txt","mediaType":"text/plain","byteLength":5}"#,
                ),
            ),
            (
                "202 Accepted",
                json_body(r#"{"id":"send_2","kind":"send","state":"needs_review"}"#),
            ),
        ]);
        let error = send_outbound_media(
            &client(&base),
            "a",
            "t1",
            OutboundAttachment {
                path: &path,
                filename: "note.txt",
                kind: OutboundMediaKind::File,
            },
            outbound_options(),
            || false,
        )
        .expect_err("needs review");
        let _ = std::fs::remove_file(&path);
        assert_eq!(error.problem.kind, MediaProblemKind::NeedsReview);
        assert!(!error.problem.retryable);
        assert_eq!(
            error.job.as_ref().map(|job| job.id.as_str()),
            Some("send_2")
        );
        assert_eq!(
            media_requests(&requests),
            vec!["POST /v1/accounts/a/uploads", "POST /v1/accounts/a/sends"]
        );
    }

    #[test]
    fn outbound_terminal_failure_is_not_retried() {
        let path = temp_attachment(b"hello");
        let (base, requests) = serve_http(vec![
            (
                "201 Created",
                json_body(
                    r#"{"id":"upload_1","name":"note.txt","mediaType":"text/plain","byteLength":5}"#,
                ),
            ),
            (
                "202 Accepted",
                json_body(r#"{"id":"send_3","kind":"send","state":"queued"}"#),
            ),
            (
                "200 OK",
                json_body(
                    r#"{"id":"send_3","kind":"send","state":"failed","reason":"upload_rejected","retryable":false}"#,
                ),
            ),
        ]);
        let error = send_outbound_media(
            &client(&base),
            "a",
            "t1",
            OutboundAttachment {
                path: &path,
                filename: "note.txt",
                kind: OutboundMediaKind::File,
            },
            outbound_options(),
            || false,
        )
        .expect_err("failed job");
        let _ = std::fs::remove_file(&path);
        assert_eq!(error.problem.kind, MediaProblemKind::Unavailable);
        assert!(!error.problem.retryable);
        assert_eq!(
            error.job.as_ref().map(|job| job.state.as_str()),
            Some("failed")
        );
        assert_eq!(media_requests(&requests).len(), 3);
    }

    #[test]
    fn outbound_upload_rejection_is_not_sent() {
        let path = temp_attachment(b"hello");
        let (base, requests) = serve_http(vec![(
            "400 Bad Request",
            json_body(r#"{"error":{"code":"upload_too_large"}}"#),
        )]);
        let error = send_outbound_media(
            &client(&base),
            "a",
            "t1",
            OutboundAttachment {
                path: &path,
                filename: "note.txt",
                kind: OutboundMediaKind::File,
            },
            outbound_options(),
            || false,
        )
        .expect_err("upload rejected");
        let _ = std::fs::remove_file(&path);
        assert_eq!(error.problem.kind, MediaProblemKind::Unsupported);
        assert!(!error.problem.retryable);
        assert_eq!(error.problem.code.as_deref(), Some("upload_too_large"));
        assert_eq!(
            media_requests(&requests),
            vec!["POST /v1/accounts/a/uploads"]
        );
    }

    #[test]
    fn outbound_timeout_after_send_is_needs_review() {
        let path = temp_attachment(b"hello");
        let (base, requests) = serve_http(vec![
            (
                "201 Created",
                json_body(
                    r#"{"id":"upload_1","name":"note.txt","mediaType":"text/plain","byteLength":5}"#,
                ),
            ),
            (
                "202 Accepted",
                json_body(r#"{"id":"send_4","kind":"send","state":"queued"}"#),
            ),
            (
                "200 OK",
                json_body(r#"{"id":"send_4","kind":"send","state":"running"}"#),
            ),
        ]);
        let error = send_outbound_media(
            &client(&base),
            "a",
            "t1",
            OutboundAttachment {
                path: &path,
                filename: "note.txt",
                kind: OutboundMediaKind::File,
            },
            OutboundMediaOptions::new(Duration::from_millis(1), Duration::ZERO),
            || false,
        )
        .expect_err("timeout");
        let _ = std::fs::remove_file(&path);
        assert_eq!(error.problem.kind, MediaProblemKind::NeedsReview);
        assert!(!error.problem.retryable);
        assert_eq!(error.problem.code.as_deref(), Some("send_result_timeout"));
        assert_eq!(
            media_requests(&requests),
            vec!["POST /v1/accounts/a/uploads", "POST /v1/accounts/a/sends"]
        );
    }

    #[test]
    fn outbound_transient_poll_error_keeps_polling() {
        let path = temp_attachment(b"hello");
        let (base, requests) = serve_http(vec![
            (
                "201 Created",
                json_body(
                    r#"{"id":"upload_1","name":"note.txt","mediaType":"text/plain","byteLength":5}"#,
                ),
            ),
            (
                "202 Accepted",
                json_body(r#"{"id":"send_5","kind":"send","state":"queued"}"#),
            ),
            (
                "500 Internal Server Error",
                json_body(r#"{"error":{"code":"unavailable"}}"#),
            ),
            (
                "200 OK",
                json_body(r#"{"id":"send_5","kind":"send","state":"accepted"}"#),
            ),
        ]);
        let result = send_outbound_media(
            &client(&base),
            "a",
            "t1",
            OutboundAttachment {
                path: &path,
                filename: "note.txt",
                kind: OutboundMediaKind::File,
            },
            outbound_options(),
            || false,
        )
        .expect("accepted after poll error");
        let _ = std::fs::remove_file(&path);
        assert_eq!(result.job.state, "accepted");
        assert_eq!(media_requests(&requests).len(), 4);
    }

    #[test]
    fn wait_operation_polls_until_terminal() {
        let (base, requests) = serve_http(vec![
            (
                "200 OK",
                json_body(r#"{"id":"op1","kind":"sync","state":"running"}"#),
            ),
            (
                "200 OK",
                json_body(r#"{"id":"op1","kind":"sync","state":"succeeded","result":{"count":2}}"#),
            ),
        ]);
        let started: Operation =
            serde_json::from_str(r#"{"id":"op1","kind":"sync","state":"queued"}"#)
                .expect("operation");
        let wait = wait_operation(
            &client(&base),
            "a",
            started,
            Duration::from_millis(1),
            Duration::from_secs(2),
            || false,
        );
        assert!(wait.terminal);
        assert_eq!(wait.operation.state, "succeeded");
        assert_eq!(wait.operation.result, Some(serde_json::json!({"count": 2})));
        assert_eq!(
            media_requests(&requests),
            vec![
                "GET /v1/accounts/a/operations/op1",
                "GET /v1/accounts/a/operations/op1",
            ]
        );
    }

    #[test]
    fn wait_operation_reports_timeout_cancel_and_poll_error() {
        let (base, requests) = serve_http(vec![
            (
                "200 OK",
                json_body(r#"{"id":"op1","kind":"sync","state":"running"}"#),
            ),
            (
                "500 Internal Server Error",
                json_body(r#"{"error":{"code":"unavailable"}}"#),
            ),
        ]);
        let started: Operation =
            serde_json::from_str(r#"{"id":"op1","kind":"sync","state":"queued"}"#)
                .expect("operation");
        let cancelled = wait_operation(
            &client(&base),
            "a",
            started.clone(),
            Duration::from_millis(1),
            Duration::from_secs(2),
            || true,
        );
        assert!(!cancelled.terminal);
        assert_eq!(cancelled.detail.as_deref(), Some("cancelled"));
        assert!(media_requests(&requests).is_empty());

        let timed_out = wait_operation(
            &client(&base),
            "a",
            started.clone(),
            Duration::from_millis(1),
            Duration::ZERO,
            || false,
        );
        assert!(!timed_out.terminal);
        assert_eq!(timed_out.detail.as_deref(), Some("timeout"));
        assert!(media_requests(&requests).is_empty());

        let errored = wait_operation(
            &client(&base),
            "a",
            started,
            Duration::from_millis(1),
            Duration::from_secs(2),
            || false,
        );
        assert!(!errored.terminal);
        assert!(errored.detail.is_some());
        assert_eq!(
            media_requests(&requests),
            vec![
                "GET /v1/accounts/a/operations/op1",
                "GET /v1/accounts/a/operations/op1",
            ]
        );
    }

    #[test]
    fn contact_directory_follows_cursor_pages() {
        let (base, requests) = serve_http(vec![
            (
                "200 OK",
                json_body(
                    r#"{"items":[{"id":"c1","username":"wxid_1","displayName":"One"}],"nextCursor":"page2"}"#,
                ),
            ),
            (
                "200 OK",
                json_body(r#"{"items":[{"id":"c2","username":"wxid_2","displayName":"Two"}]}"#),
            ),
        ]);
        let contacts = fetch_contact_directory(&client(&base), "a").expect("contacts");
        assert_eq!(contacts.len(), 2);
        assert_eq!(contacts[0].username, "wxid_1");
        assert_eq!(contacts[1].display_name.as_deref(), Some("Two"));
        assert_eq!(
            media_requests(&requests),
            vec![
                "GET /v1/accounts/a/contacts?limit=200",
                "GET /v1/accounts/a/contacts?limit=200&cursor=page2",
            ]
        );
    }

    #[test]
    fn outbound_empty_file_is_rejected_before_network() {
        let path = temp_attachment(b"");
        let error = send_outbound_media(
            &client("http://127.0.0.1:1/"),
            "a",
            "t1",
            OutboundAttachment {
                path: &path,
                filename: "empty.txt",
                kind: OutboundMediaKind::File,
            },
            outbound_options(),
            || false,
        )
        .expect_err("empty");
        let _ = std::fs::remove_file(&path);
        assert_eq!(error.problem.code.as_deref(), Some("attachment_empty"));
    }
}
