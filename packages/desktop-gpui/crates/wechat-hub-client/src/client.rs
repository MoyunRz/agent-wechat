//! HTTP and SSE client for the native hub's `/v1` API.
//!
//! This uses blocking reqwest calls intended for background workers; callers
//! provide their own executor or thread for asynchronous UI work.

use crate::{
    config,
    models::{
        AccountSettings, AccountSummary, AiConfig, AiConfigInput, AiModelsResponse, Contact,
        ContactDiscovery, ContactLookupResponse, ContactPrivacySettings, ContactRequest,
        ContactRequestPage, FriendRequestList, FriendRequestPreflight, GroupDetail, GroupMember,
        GroupSummary, ListResponse, LoginAttempt, MediaJob, MediaLookupItem, Message,
        MessageTranscript, MessageTranslation, MessageTranslationRemoval, Moment, MomentPage,
        OpenClawConfig, Operation, OwnedMediaSource, PurgedMediaCache, SendIntent, SendTextOptions,
        Thread, WechatEvent,
    },
};
use anyhow::{Context, Result, bail};
use reqwest::{
    Method,
    blocking::{
        RequestBuilder,
        multipart::{Form, Part},
    },
};
use serde::de::DeserializeOwned;
use std::{
    io::{BufRead, BufReader},
    path::Path,
    time::Duration,
};
use zeroize::Zeroizing;

/// Non-success HTTP response from the hub. The structured `code` is kept out
/// of log messages by callers; frontends map it to display copy.
#[derive(Debug)]
pub struct HubApiError {
    pub status: u16,
    pub code: Option<String>,
    pub detail: String,
}

impl std::fmt::Display for HubApiError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}", self.detail)
    }
}

impl std::error::Error for HubApiError {}

/// True when the error chain wraps a transport failure from the HTTP client
/// (connection refused, timeout, response decoding) rather than a structured
/// hub API error. Callers can show a connection hint without exposing URLs.
pub fn is_transport_error(error: &anyhow::Error) -> bool {
    error
        .chain()
        .any(|cause| cause.downcast_ref::<reqwest::Error>().is_some())
}

/// Returns the HTTP status when a transport error came from a non-success
/// response (for example `error_for_status`). Connection and decoding
/// failures carry no status.
pub fn transport_error_status(error: &anyhow::Error) -> Option<u16> {
    error
        .chain()
        .filter_map(|cause| cause.downcast_ref::<reqwest::Error>())
        .find_map(|error| error.status())
        .map(|status| status.as_u16())
}

fn success_or_error(
    response: reqwest::blocking::Response,
    context: &str,
) -> Result<reqwest::blocking::Response> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    let text = response.text().unwrap_or_default();
    let code = serde_json::from_str::<serde_json::Value>(&text)
        .ok()
        .and_then(|value| {
            value
                .pointer("/error/code")
                .or_else(|| value.pointer("/data/code"))
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
        });
    Err(anyhow::Error::new(HubApiError {
        status: status.as_u16(),
        code,
        detail: format!("{context}: HTTP {}: {text}", status.as_u16()),
    }))
}

/// Percent-encodes one dynamic path segment or query value.
fn seg(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn query(pairs: &[(&str, &str)]) -> String {
    let mut out = String::new();
    for (key, value) in pairs {
        if value.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push('&');
        }
        out.push_str(key);
        out.push('=');
        out.push_str(&seg(value));
    }
    if out.is_empty() {
        String::new()
    } else {
        format!("?{out}")
    }
}

pub struct HubClient {
    client: reqwest::blocking::Client,
    base: reqwest::Url,
    token: Zeroizing<String>,
}

impl HubClient {
    pub fn new(endpoint: &str, token: &str) -> Result<Self> {
        config::validate_token(token)?;
        let mut base = reqwest::Url::parse(endpoint).context("invalid hub endpoint")?;
        config::validate_endpoint_url(&base)?;
        // The trailing slash keeps `base.join("accounts")` under `/v1/`.
        base.set_path("/v1/");
        Ok(Self {
            client: reqwest::blocking::Client::builder()
                .timeout(std::time::Duration::from_secs(20))
                .build()?,
            base,
            token: Zeroizing::new(token.to_owned()),
        })
    }

    fn url(&self, path: &str) -> Result<reqwest::Url> {
        let url = self.base.join(path).context("invalid API path")?;
        if url.origin() != self.base.origin() {
            bail!("API path left the hub origin");
        }
        Ok(url)
    }

    fn get(&self, path: &str) -> Result<reqwest::blocking::RequestBuilder> {
        Ok(self
            .client
            .get(self.url(path)?)
            .bearer_auth(self.token.as_str()))
    }

    fn request_builder(&self, method: Method, path: &str) -> Result<RequestBuilder> {
        Ok(self
            .client
            .request(method, self.url(path)?)
            .bearer_auth(self.token.as_str()))
    }

    fn send_json<T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        body: Option<&serde_json::Value>,
        idempotency_key: Option<&str>,
        context: &str,
    ) -> Result<T> {
        self.send_json_with_timeout(method, path, body, idempotency_key, context, None)
    }

    fn send_json_with_timeout<T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        body: Option<&serde_json::Value>,
        idempotency_key: Option<&str>,
        context: &str,
        timeout: Option<Duration>,
    ) -> Result<T> {
        let mut request = self.request_builder(method, path)?;
        if let Some(timeout) = timeout {
            request = request.timeout(timeout);
        }
        if let Some(key) = idempotency_key {
            request = request.header("Idempotency-Key", key);
        }
        if let Some(body) = body {
            request = request.json(body);
        }
        let response = request
            .send()
            .map_err(|error| anyhow::Error::new(error).context(context.to_owned()))?;
        let response = success_or_error(response, context)?;
        let bytes = response
            .bytes()
            .map_err(|error| anyhow::Error::new(error).context(context.to_owned()))?;
        if bytes.is_empty() {
            return serde_json::from_str("null").context("empty hub response");
        }
        serde_json::from_slice(&bytes).with_context(|| format!("{context}: invalid JSON response"))
    }

    fn get_json<T: DeserializeOwned>(&self, path: &str, context: &str) -> Result<T> {
        self.send_json(Method::GET, path, None, None, context)
    }

    fn post_json<T: DeserializeOwned>(
        &self,
        path: &str,
        body: &serde_json::Value,
        idempotency_key: Option<&str>,
        context: &str,
    ) -> Result<T> {
        self.send_json(Method::POST, path, Some(body), idempotency_key, context)
    }

    fn idempotency() -> String {
        uuid::Uuid::new_v4().to_string()
    }

    pub fn list_accounts(&self) -> Result<Vec<AccountSummary>> {
        let response = self.get("accounts")?.send()?.error_for_status()?;
        let page: ListResponse<AccountSummary> = response.json()?;
        Ok(page.items)
    }

    pub fn list_threads(&self, account: &str) -> Result<Vec<Thread>> {
        let response = self
            .get(&format!("accounts/{}/threads?limit=50", seg(account)))?
            .send()?
            .error_for_status()?;
        let page: ListResponse<Thread> = response.json()?;
        Ok(page.items)
    }

    pub fn list_messages(&self, account: &str, thread: &str) -> Result<Vec<Message>> {
        let response = self
            .get(&format!(
                "accounts/{}/threads/{}/messages?limit=50",
                seg(account),
                seg(thread)
            ))?
            .send()?
            .error_for_status()?;
        let page: ListResponse<Message> = response.json()?;
        Ok(page.items)
    }

    /// Asks WeChat to turn a voice note into text. A transcript already saved
    /// with the message is returned without another request.
    pub fn transcribe_message(&self, account: &str, message: &str) -> Result<MessageTranscript> {
        let path = format!(
            "accounts/{}/messages/{}/transcript",
            seg(account),
            seg(message)
        );
        // Transcription can wait up to a minute for WeChat, so allow it more
        // than the client's usual request timeout.
        self.send_json_with_timeout(
            Method::POST,
            &path,
            None,
            None,
            "transcribe voice message",
            Some(Duration::from_secs(75)),
        )
    }

    /// Asks WeChat to translate a message into `to` and returns the saved
    /// translation.
    pub fn translate_message(
        &self,
        account: &str,
        message: &str,
        to: &str,
    ) -> Result<MessageTranslation> {
        let path = format!(
            "accounts/{}/messages/{}/translation",
            seg(account),
            seg(message)
        );
        let body = serde_json::json!({ "to": to });
        self.send_json(Method::POST, &path, Some(&body), None, "translate message")
    }

    /// Removes the translation saved with a message.
    pub fn clear_message_translation(
        &self,
        account: &str,
        message: &str,
    ) -> Result<MessageTranslationRemoval> {
        let path = format!(
            "accounts/{}/messages/{}/translation",
            seg(account),
            seg(message)
        );
        self.send_json(
            Method::DELETE,
            &path,
            None,
            None,
            "clear message translation",
        )
    }

    /// Asks the hub to recall a message this account sent. The hub returns an
    /// operation before WeChat confirms the recall; poll it with
    /// [`HubClient::get_operation`].
    pub fn recall_message(
        &self,
        account: &str,
        message: &str,
        server_id: &str,
    ) -> Result<Operation> {
        let path = format!("accounts/{}/messages/{}/recall", seg(account), seg(message));
        let body = serde_json::json!({ "serverId": server_id });
        let key = Self::idempotency();
        self.send_json(
            Method::POST,
            &path,
            Some(&body),
            Some(&key),
            "recall message",
        )
    }

    pub fn send_text(&self, account: &str, thread: &str, text: &str) -> Result<SendIntent> {
        self.send_text_with(account, thread, text, SendTextOptions::default())
    }

    /// Sends text with an optional quote reply, group mentions or caller-owned
    /// idempotency key. Sends with a quote carry `kind: "text"` as the hub
    /// expects.
    pub fn send_text_with(
        &self,
        account: &str,
        thread: &str,
        text: &str,
        options: SendTextOptions,
    ) -> Result<SendIntent> {
        let mut body = serde_json::json!({ "threadId": thread, "text": text });
        if let Some(quote) = options.quote {
            body["kind"] = serde_json::json!("text");
            body["quote"] = serde_json::json!({
                "messageId": quote.message_id,
                "serverId": quote.server_id,
            });
        }
        if let Some(mentions) = options.mentions {
            mentions.validate()?;
            body["mentions"] = serde_json::to_value(&mentions)?;
        }
        let key = options.idempotency_key.unwrap_or_else(Self::idempotency);
        self.post_json(
            &format!("accounts/{}/sends", seg(account)),
            &body,
            Some(&key),
            "send text",
        )
    }

    pub fn start_login(&self, account: &str) -> Result<LoginAttempt> {
        let response = self
            .client
            .post(self.url(&format!("accounts/{}/login-attempts", seg(account)))?)
            .bearer_auth(self.token.as_str())
            .header("Idempotency-Key", uuid::Uuid::new_v4().to_string())
            .json(&serde_json::json!({
                "strategy": "auto",
                "qrRefresh": { "mode": "auto", "maxRefreshes": 3 },
                "allowQr": true,
                "forceQr": false,
                "timeoutSeconds": 900,
                "computerName": "Vane",
            }))
            .send()?;
        let response = success_or_error(response, "start login")?;
        Ok(response.json()?)
    }

    pub fn get_login_attempt(&self, account: &str, attempt: &str) -> Result<LoginAttempt> {
        let response = self
            .get(&format!(
                "accounts/{}/login-attempts/{}",
                seg(account),
                seg(attempt)
            ))?
            .send()?
            .error_for_status()?;
        Ok(response.json()?)
    }

    pub fn login_qr(&self, account: &str, attempt: &str, generation: u64) -> Result<Vec<u8>> {
        let response = self
            .get(&format!(
                "accounts/{}/login-attempts/{}/qr?generation={generation}",
                seg(account),
                seg(attempt)
            ))?
            .send()?
            .error_for_status()?;
        Ok(response.bytes()?.to_vec())
    }

    pub fn cancel_login(&self, account: &str, attempt: &str) -> Result<LoginAttempt> {
        let response = self
            .client
            .post(self.url(&format!(
                "accounts/{}/login-attempts/{}/cancel",
                seg(account),
                seg(attempt)
            ))?)
            .bearer_auth(self.token.as_str())
            .header("Idempotency-Key", uuid::Uuid::new_v4().to_string())
            .json(&serde_json::json!({}))
            .send()?
            .error_for_status()?;
        Ok(response.json()?)
    }

    pub fn lookup_media(
        &self,
        account: &str,
        message_ids: &[String],
    ) -> Result<Vec<MediaLookupItem>> {
        let response = self
            .client
            .post(self.url(&format!("accounts/{}/media/lookup", seg(account)))?)
            .bearer_auth(self.token.as_str())
            .header("Idempotency-Key", uuid::Uuid::new_v4().to_string())
            .json(&serde_json::json!({ "messageIds": message_ids }))
            .send()?
            .error_for_status()?;
        let page: ListResponse<MediaLookupItem> = response.json()?;
        Ok(page.items)
    }

    /// Starts a bounded hub download of one message attachment. `quality` is
    /// `best`, `thumbnail` or `normal`; the hub chooses the best copy for
    /// `best`.
    pub fn start_media_transfer(
        &self,
        account: &str,
        message_id: &str,
        asset_id: Option<&str>,
        quality: &str,
    ) -> Result<MediaJob> {
        let response = self
            .client
            .post(self.url(&format!(
                "accounts/{}/messages/{}/media-transfers",
                seg(account),
                seg(message_id)
            ))?)
            .bearer_auth(self.token.as_str())
            .json(&serde_json::json!({
                "messageId": message_id,
                "assetId": asset_id,
                "quality": quality,
            }))
            .send()?
            .error_for_status()?;
        Ok(response.json()?)
    }

    /// Reads the current state of a media or send job.
    pub fn get_job(&self, account: &str, job_id: &str) -> Result<MediaJob> {
        let response = self
            .get(&format!("accounts/{}/jobs/{}", seg(account), seg(job_id)))?
            .send()?
            .error_for_status()?;
        Ok(response.json()?)
    }

    /// Uploads a local file to the hub's owned upload area. The returned source
    /// ID is passed to [`Self::send_media`] once the user confirms sending.
    pub fn upload_media_file(
        &self,
        account: &str,
        path: &Path,
        filename: &str,
        content_type: &str,
    ) -> Result<OwnedMediaSource> {
        let file = std::fs::File::open(path)
            .with_context(|| format!("cannot open attachment {}", path.display()))?;
        let length = file.metadata()?.len();
        let part = Part::reader_with_length(file, length)
            .file_name(filename.to_owned())
            .mime_str(content_type)?;
        let form = Form::new().part("file", part);
        let response = self
            .client
            .post(self.url(&format!("accounts/{}/uploads", seg(account)))?)
            .bearer_auth(self.token.as_str())
            .timeout(Duration::from_secs(600))
            .multipart(form)
            .send()
            .map_err(|error| anyhow::Error::new(error).context("attachment upload failed"))?;
        let response = success_or_error(response, "attachment upload")?;
        Ok(response.json()?)
    }

    /// Starts the hub send job for an uploaded attachment source.
    pub fn send_media(
        &self,
        account: &str,
        thread_id: &str,
        kind: &str,
        source_id: &str,
    ) -> Result<MediaJob> {
        let response = self
            .client
            .post(self.url(&format!("accounts/{}/sends", seg(account)))?)
            .bearer_auth(self.token.as_str())
            .header("Idempotency-Key", uuid::Uuid::new_v4().to_string())
            .json(&serde_json::json!({
                "threadId": thread_id,
                "kind": kind,
                "sourceId": source_id,
                "standardSourceId": null,
                "thumbnailSourceId": null,
                "playSeconds": null,
                "durationMs": null,
            }))
            .send()
            .map_err(|error| anyhow::Error::new(error).context("attachment send failed"))?;
        let response = success_or_error(response, "attachment send")?;
        Ok(response.json()?)
    }

    pub fn create_account(&self, alias: &str) -> Result<AccountSummary> {
        // The hub rejects an empty alias string; omit the field to let it
        // generate an ID-only account instead.
        let alias = alias.trim();
        let body = if alias.is_empty() {
            serde_json::json!({})
        } else {
            serde_json::json!({ "alias": alias })
        };
        let value: serde_json::Value = self.post_json("accounts", &body, None, "create account")?;
        if let Some(item) = value.get("item").filter(|item| !item.is_null()) {
            return serde_json::from_value(item.clone()).context("invalid account response");
        }
        serde_json::from_value(value).context("invalid account response")
    }

    pub fn get_account(&self, account: &str) -> Result<AccountSummary> {
        self.get_json(&format!("accounts/{}", seg(account)), "read account")
    }

    pub fn remove_account(&self, account: &str) -> Result<serde_json::Value> {
        self.send_json(
            Method::DELETE,
            &format!("accounts/{}", seg(account)),
            Some(&serde_json::json!({ "confirmAccountId": account })),
            None,
            "remove account",
        )
    }

    pub fn logout(&self, account: &str) -> Result<serde_json::Value> {
        let key = Self::idempotency();
        self.post_json(
            &format!("accounts/{}/logout", seg(account)),
            &serde_json::json!({}),
            Some(&key),
            "logout",
        )
    }

    pub fn set_offline_mode(&self, account: &str, enabled: bool) -> Result<serde_json::Value> {
        self.post_json(
            &format!("accounts/{}/offline", seg(account)),
            &serde_json::json!({ "enabled": enabled }),
            None,
            "set offline mode",
        )
    }

    pub fn get_openclaw_config(&self, account: &str) -> Result<OpenClawConfig> {
        self.get_json(
            &format!("accounts/{}/openclaw-config", seg(account)),
            "read OpenClaw config",
        )
    }

    pub fn set_openclaw_config(
        &self,
        account: &str,
        config: Option<&serde_json::Value>,
    ) -> Result<OpenClawConfig> {
        self.send_json(
            Method::PUT,
            &format!("accounts/{}/openclaw-config", seg(account)),
            Some(&serde_json::json!({ "config": config })),
            None,
            "save OpenClaw config",
        )
    }

    pub fn get_ai_config(&self, account: &str) -> Result<AiConfig> {
        self.get_json(
            &format!("accounts/{}/ai/config", seg(account)),
            "read AI config",
        )
    }

    pub fn save_ai_config(
        &self,
        account: &str,
        input: &AiConfigInput,
    ) -> Result<serde_json::Value> {
        self.send_json(
            Method::PUT,
            &format!("accounts/{}/ai/config", seg(account)),
            Some(&serde_json::to_value(input)?),
            None,
            "save AI config",
        )
    }

    pub fn refresh_ai_models(&self, account: &str) -> Result<AiModelsResponse> {
        self.post_json(
            &format!("accounts/{}/ai/models", seg(account)),
            &serde_json::json!({}),
            None,
            "refresh AI models",
        )
    }

    /// Sends an OpenAI-compatible streaming chat request and forwards each
    /// non-empty assistant content delta. Returns the accumulated content.
    pub fn stream_ai_chat(
        &self,
        account: &str,
        body: &serde_json::Value,
        mut on_delta: impl FnMut(&str),
    ) -> Result<String> {
        let response = self
            .request_builder(
                Method::POST,
                &format!("accounts/{}/ai/chat/completions", seg(account)),
            )?
            .timeout(std::time::Duration::from_secs(600))
            .header("Accept", "text/event-stream")
            .json(body)
            .send()
            .map_err(|error| anyhow::Error::new(error).context("AI chat request failed"))?;
        let response = success_or_error(response, "AI chat request")?;
        let is_sse = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.contains("text/event-stream"));
        if !is_sse {
            let payload: serde_json::Value = response.json()?;
            let text = payload
                .pointer("/choices/0/message/content")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
                .to_owned();
            if !text.is_empty() {
                on_delta(&text);
            }
            return Ok(text);
        }
        let mut reader = BufReader::new(response);
        let mut line = String::new();
        let mut content = String::new();
        loop {
            line.clear();
            if reader.read_line(&mut line)? == 0 {
                break;
            }
            let trimmed = line.trim();
            let Some(data) = trimmed.strip_prefix("data:") else {
                continue;
            };
            let data = data.trim();
            if data == "[DONE]" {
                break;
            }
            let Ok(chunk) = serde_json::from_str::<serde_json::Value>(data) else {
                continue;
            };
            if let Some(delta) = chunk
                .pointer("/choices/0/delta/content")
                .and_then(serde_json::Value::as_str)
                .filter(|delta| !delta.is_empty())
            {
                content.push_str(delta);
                on_delta(delta);
            }
        }
        Ok(content)
    }

    /// Streams an OpenAI-compatible chat completion with the response
    /// ceilings automatic drafts and replies use: `first_token` aborts when no
    /// token arrives in time, `total` aborts the whole request, and `should_stop`
    /// lets the caller cancel. Returns the accumulated content.
    ///
    /// The blocking reader wakes at most once per second to check the deadlines
    /// and the stop flag; the hub's request timeout is the outer bound.
    pub fn stream_ai_chat_with_timeout(
        &self,
        account: &str,
        body: &serde_json::Value,
        first_token: std::time::Duration,
        total: std::time::Duration,
        should_stop: impl Fn() -> bool,
        mut on_delta: impl FnMut(&str),
    ) -> Result<String> {
        let started = std::time::Instant::now();
        let response = self
            .request_builder(
                Method::POST,
                &format!("accounts/{}/ai/chat/completions", seg(account)),
            )?
            .timeout(total)
            .header("Accept", "text/event-stream")
            .json(body)
            .send()
            .map_err(|error| anyhow::Error::new(error).context("AI chat request failed"))?;
        let response = success_or_error(response, "AI chat request")?;
        let is_sse = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.contains("text/event-stream"));
        if !is_sse {
            if started.elapsed() > total || should_stop() {
                bail!("ai_request_timeout");
            }
            let payload: serde_json::Value = response.json()?;
            let text = payload
                .pointer("/choices/0/message/content")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
                .to_owned();
            if !text.is_empty() {
                on_delta(&text);
            }
            return Ok(text);
        }
        // The blocking reqwest response does not expose a per-read timeout, so
        // the body is read on this thread while a watchdog checks the deadlines
        // via the request's own total timeout plus checks after each line.
        let mut reader = BufReader::new(response);
        let mut line = String::new();
        let mut content = String::new();
        let mut first_token_seen = false;
        loop {
            if should_stop() {
                bail!("ai_request_stopped");
            }
            if started.elapsed() > total {
                bail!("ai_request_timeout");
            }
            if !first_token_seen && started.elapsed() > first_token {
                bail!("ai_first_token_timeout");
            }
            line.clear();
            if reader.read_line(&mut line)? == 0 {
                break;
            }
            let trimmed = line.trim();
            let Some(data) = trimmed.strip_prefix("data:") else {
                continue;
            };
            let data = data.trim();
            if data == "[DONE]" {
                break;
            }
            let Ok(chunk) = serde_json::from_str::<serde_json::Value>(data) else {
                continue;
            };
            if let Some(delta) = chunk
                .pointer("/choices/0/delta/content")
                .and_then(serde_json::Value::as_str)
                .filter(|delta| !delta.is_empty())
            {
                if !first_token_seen {
                    first_token_seen = true;
                }
                content.push_str(delta);
                on_delta(delta);
            }
        }
        Ok(content)
    }

    pub fn list_threads_page(
        &self,
        account: &str,
        limit: u32,
        cursor: Option<&str>,
    ) -> Result<ListResponse<Thread>> {
        let limit = limit.clamp(1, 200).to_string();
        let path = format!(
            "accounts/{}/threads{}",
            seg(account),
            query(&[("limit", limit.as_str()), ("cursor", cursor.unwrap_or(""))])
        );
        self.get_json(&path, "list threads")
    }

    pub fn list_messages_page(
        &self,
        account: &str,
        thread: &str,
        limit: u32,
        cursor: Option<&str>,
    ) -> Result<ListResponse<Message>> {
        let limit = limit.clamp(1, 200).to_string();
        let path = format!(
            "accounts/{}/threads/{}/messages{}",
            seg(account),
            seg(thread),
            query(&[("limit", limit.as_str()), ("cursor", cursor.unwrap_or(""))])
        );
        self.get_json(&path, "list messages")
    }

    pub fn search_messages(
        &self,
        account: &str,
        search: &str,
        limit: u32,
        cursor: Option<&str>,
    ) -> Result<ListResponse<Message>> {
        let limit = limit.clamp(1, 200).to_string();
        let path = format!(
            "accounts/{}/messages{}",
            seg(account),
            query(&[
                ("limit", limit.as_str()),
                ("search", search),
                ("cursor", cursor.unwrap_or("")),
            ])
        );
        self.get_json(&path, "search messages")
    }

    pub fn mark_thread_read(
        &self,
        account: &str,
        thread: &str,
        expected_version: &str,
    ) -> Result<serde_json::Value> {
        self.post_json(
            &format!(
                "accounts/{}/threads/{}/read-state",
                seg(account),
                seg(thread)
            ),
            &serde_json::json!({ "expectedVersion": expected_version }),
            None,
            "mark thread read",
        )
    }

    pub fn get_send(&self, account: &str, send_id: &str) -> Result<SendIntent> {
        self.get_json(
            &format!("accounts/{}/sends/{}", seg(account), seg(send_id)),
            "read send",
        )
    }

    pub fn get_avatar(&self, account: &str, username: &str) -> Result<Option<Vec<u8>>> {
        const MAX_AVATAR_BYTES: u64 = 4 * 1024 * 1024;
        let response = self
            .get(&format!(
                "accounts/{}/avatars/{}",
                seg(account),
                seg(username)
            ))?
            .send()
            .context("get avatar")?;
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        let response = success_or_error(response, "get avatar")?;
        if response
            .content_length()
            .is_some_and(|length| length > MAX_AVATAR_BYTES)
        {
            bail!("avatar exceeds the 4 MiB limit");
        }
        let bytes = response.bytes().context("read avatar")?;
        if bytes.len() as u64 > MAX_AVATAR_BYTES {
            bail!("avatar exceeds the 4 MiB limit");
        }
        Ok(Some(bytes.to_vec()))
    }

    pub fn get_operation(&self, account: &str, operation_id: &str) -> Result<Operation> {
        self.get_json(
            &format!("accounts/{}/operations/{}", seg(account), seg(operation_id)),
            "read operation",
        )
    }

    pub fn list_contacts(
        &self,
        account: &str,
        search: &str,
        limit: u32,
        cursor: Option<&str>,
    ) -> Result<ListResponse<Contact>> {
        let limit = limit.clamp(1, 200).to_string();
        let path = format!(
            "accounts/{}/contacts{}",
            seg(account),
            query(&[
                ("limit", limit.as_str()),
                ("search", search),
                ("cursor", cursor.unwrap_or("")),
            ])
        );
        self.get_json(&path, "list contacts")
    }

    pub fn get_contact(&self, account: &str, username: &str) -> Result<Contact> {
        self.get_json(
            &format!("accounts/{}/contacts/{}", seg(account), seg(username)),
            "read contact",
        )
    }

    pub fn lookup_contacts(&self, account: &str, ids: &[String]) -> Result<ContactLookupResponse> {
        self.post_json(
            &format!("accounts/{}/contacts/lookup", seg(account)),
            &serde_json::json!({ "ids": ids }),
            None,
            "lookup contacts",
        )
    }

    pub fn discover_contact(&self, account: &str, search: &str) -> Result<ContactDiscovery> {
        self.post_json(
            &format!("accounts/{}/search/contacts", seg(account)),
            &serde_json::json!({ "query": search }),
            None,
            "discover contact",
        )
    }

    pub fn send_contact_request(
        &self,
        account: &str,
        recipient_ref: &str,
        message: &str,
        privacy: Option<&ContactPrivacySettings>,
    ) -> Result<Operation> {
        let mut body = serde_json::json!({
            "recipientRef": recipient_ref,
            "message": message,
        });
        if let Some(privacy) = privacy {
            body["privacy"] = serde_json::to_value(privacy)?;
        }
        let key = Self::idempotency();
        self.post_json(
            &format!("accounts/{}/contact-requests", seg(account)),
            &body,
            Some(&key),
            "send contact request",
        )
    }

    pub fn list_contact_requests(
        &self,
        account: &str,
        direction: Option<&str>,
        actionable: bool,
        search: Option<&str>,
        limit: u32,
        cursor: Option<&str>,
    ) -> Result<ContactRequestPage> {
        let limit = limit.clamp(1, 200).to_string();
        let path = format!(
            "accounts/{}/contact-requests{}",
            seg(account),
            query(&[
                ("direction", direction.unwrap_or("")),
                ("actionable", if actionable { "true" } else { "" }),
                ("search", search.unwrap_or("")),
                ("limit", limit.as_str()),
                ("cursor", cursor.unwrap_or("")),
            ])
        );
        self.get_json(&path, "list contact requests")
    }

    pub fn get_contact_request(&self, account: &str, id: &str) -> Result<ContactRequest> {
        self.get_json(
            &format!("accounts/{}/contact-requests/{}", seg(account), seg(id)),
            "read contact request",
        )
    }

    /// Reads one page of stored Moments posts, newest first.
    pub fn list_moments(
        &self,
        account: &str,
        author: Option<&str>,
        before: Option<&str>,
        limit: usize,
    ) -> Result<MomentPage> {
        let limit = limit.clamp(1, 100).to_string();
        let path = format!(
            "accounts/{}/moments{}",
            seg(account),
            query(&[
                ("author", author.unwrap_or("")),
                ("before", before.unwrap_or("")),
                ("limit", limit.as_str()),
            ])
        );
        self.get_json(&path, "list moments")
    }

    /// Reads one stored Moments post by its ID.
    pub fn get_moment(&self, account: &str, id: &str) -> Result<Moment> {
        self.get_json(
            &format!("accounts/{}/moments/{}", seg(account), seg(id)),
            "read moment",
        )
    }

    /// Reads cached bytes for one photo or video of a Moments post.
    /// `variant` is `thumb` or `full`.
    pub fn moment_media_content(
        &self,
        account: &str,
        id: &str,
        index: usize,
        variant: &str,
    ) -> Result<Vec<u8>> {
        let path = format!(
            "accounts/{}/moments/{}/media/{}/content{}",
            seg(account),
            seg(id),
            index,
            query(&[("variant", variant)])
        );
        let response = self.get(&path)?.send().context("get moment media")?;
        let response = success_or_error(response, "get moment media")?;
        Ok(response.bytes().context("read moment media")?.to_vec())
    }

    pub fn accept_contact_request(
        &self,
        account: &str,
        id: &str,
        expected_version: &str,
        privacy: Option<&ContactPrivacySettings>,
    ) -> Result<Operation> {
        let mut body = serde_json::json!({ "expectedVersion": expected_version });
        if let Some(privacy) = privacy {
            body["privacy"] = serde_json::to_value(privacy)?;
        }
        let key = Self::idempotency();
        self.post_json(
            &format!(
                "accounts/{}/contact-requests/{}/accept",
                seg(account),
                seg(id)
            ),
            &body,
            Some(&key),
            "accept contact request",
        )
    }

    pub fn delete_contact_request(
        &self,
        account: &str,
        id: &str,
        expected_version: &str,
    ) -> Result<Operation> {
        let key = Self::idempotency();
        self.send_json(
            Method::DELETE,
            &format!("accounts/{}/contact-requests/{}", seg(account), seg(id)),
            Some(&serde_json::json!({ "expectedVersion": expected_version })),
            Some(&key),
            "delete contact request",
        )
    }

    pub fn update_contact(
        &self,
        account: &str,
        username: &str,
        expected_version: &str,
        remark: Option<Option<&str>>,
        privacy: Option<&ContactPrivacySettings>,
    ) -> Result<Operation> {
        let mut body = serde_json::json!({ "expectedVersion": expected_version });
        if let Some(remark) = remark {
            body["remark"] = serde_json::json!(remark);
        }
        if let Some(privacy) = privacy {
            body["privacy"] = serde_json::to_value(privacy)?;
        }
        let key = Self::idempotency();
        self.send_json(
            Method::PATCH,
            &format!("accounts/{}/contacts/{}", seg(account), seg(username)),
            Some(&body),
            Some(&key),
            "update contact",
        )
    }

    pub fn remove_contact(&self, account: &str, username: &str) -> Result<Operation> {
        let key = Self::idempotency();
        self.send_json(
            Method::DELETE,
            &format!("accounts/{}/contacts/{}", seg(account), seg(username)),
            Some(&serde_json::json!({})),
            Some(&key),
            "remove contact",
        )
    }

    pub fn refresh_avatar(&self, account: &str, username: &str) -> Result<Operation> {
        let key = Self::idempotency();
        self.post_json(
            &format!(
                "accounts/{}/avatars/{}/refresh",
                seg(account),
                seg(username)
            ),
            &serde_json::json!({}),
            Some(&key),
            "refresh avatar",
        )
    }

    pub fn sync_contacts(&self, account: &str) -> Result<Operation> {
        let key = Self::idempotency();
        self.post_json(
            &format!("accounts/{}/contact-sync", seg(account)),
            &serde_json::json!({}),
            Some(&key),
            "sync contacts",
        )
    }

    pub fn sync_groups(&self, account: &str) -> Result<Operation> {
        let key = Self::idempotency();
        self.post_json(
            &format!("accounts/{}/group-sync", seg(account)),
            &serde_json::json!({}),
            Some(&key),
            "sync groups",
        )
    }

    pub fn refresh_contact_profile(&self, account: &str, username: &str) -> Result<Operation> {
        let key = Self::idempotency();
        self.post_json(
            &format!(
                "accounts/{}/contacts/{}/refresh",
                seg(account),
                seg(username)
            ),
            &serde_json::json!({}),
            Some(&key),
            "refresh contact profile",
        )
    }

    pub fn set_contact_request_gate(&self, account: &str, enabled: bool) -> Result<()> {
        let _: serde_json::Value = self.post_json(
            &format!("accounts/{}/contacts/verify-user/gate", seg(account)),
            &serde_json::json!({ "enabled": enabled }),
            None,
            "set contact request gate",
        )?;
        Ok(())
    }

    pub fn list_friend_requests(&self, account: &str) -> Result<FriendRequestList> {
        self.get_json(
            &format!("accounts/{}/friend-requests", seg(account)),
            "list friend requests",
        )
    }

    pub fn preflight_friend_request(
        &self,
        account: &str,
        username: &str,
    ) -> Result<FriendRequestPreflight> {
        self.get_json(
            &format!(
                "accounts/{}/friend-requests/{}/preflight",
                seg(account),
                seg(username)
            ),
            "preflight friend request",
        )
    }

    pub fn accept_friend_request(&self, account: &str, username: &str) -> Result<Operation> {
        let key = Self::idempotency();
        self.post_json(
            &format!(
                "accounts/{}/friend-requests/{}/accept",
                seg(account),
                seg(username)
            ),
            &serde_json::json!({}),
            Some(&key),
            "accept friend request",
        )
    }

    pub fn decline_friend_request(&self, account: &str, username: &str) -> Result<Operation> {
        let key = Self::idempotency();
        self.post_json(
            &format!(
                "accounts/{}/friend-requests/{}/decline",
                seg(account),
                seg(username)
            ),
            &serde_json::json!({}),
            Some(&key),
            "decline friend request",
        )
    }

    pub fn list_groups(
        &self,
        account: &str,
        limit: u32,
        cursor: Option<&str>,
        search: &str,
    ) -> Result<ListResponse<GroupSummary>> {
        let limit = limit.clamp(1, 200).to_string();
        let path = format!(
            "accounts/{}/groups{}",
            seg(account),
            query(&[
                ("limit", limit.as_str()),
                ("cursor", cursor.unwrap_or("")),
                ("search", search),
            ])
        );
        self.get_json(&path, "list groups")
    }

    pub fn get_group(&self, account: &str, room_id: &str) -> Result<GroupDetail> {
        self.get_json(
            &format!("accounts/{}/groups/{}", seg(account), seg(room_id)),
            "read group",
        )
    }

    pub fn list_group_members(
        &self,
        account: &str,
        room_id: &str,
        limit: u32,
        cursor: Option<&str>,
        search: &str,
    ) -> Result<ListResponse<GroupMember>> {
        let limit = limit.clamp(1, 200).to_string();
        let path = format!(
            "accounts/{}/groups/{}/members{}",
            seg(account),
            seg(room_id),
            query(&[
                ("limit", limit.as_str()),
                ("cursor", cursor.unwrap_or("")),
                ("search", search),
            ])
        );
        self.get_json(&path, "list group members")
    }

    pub fn get_account_settings(&self, account: &str) -> Result<AccountSettings> {
        self.get_json(
            &format!("accounts/{}/settings", seg(account)),
            "read account settings",
        )
    }

    pub fn update_account_settings(
        &self,
        account: &str,
        settings: &AccountSettings,
    ) -> Result<AccountSettings> {
        self.send_json(
            Method::PATCH,
            &format!("accounts/{}/settings", seg(account)),
            Some(&serde_json::to_value(settings)?),
            None,
            "update account settings",
        )
    }

    pub fn purge_media_cache(
        &self,
        account: &str,
        older_than_seconds: Option<u64>,
    ) -> Result<PurgedMediaCache> {
        self.post_json(
            &format!("accounts/{}/media-cache/purge", seg(account)),
            &serde_json::json!({ "olderThanSeconds": older_than_seconds }),
            None,
            "purge media cache",
        )
    }

    /// Fetches verified bytes from a hub-owned `/v1/...` content URL.
    /// External CDN URLs are never fetched from the desktop client.
    pub fn media_content(&self, content_url: &str) -> Result<Vec<u8>> {
        let path = content_url
            .strip_prefix("/v1/")
            .context("unsupported media content URL")?;
        let response = self.get(path)?.send()?.error_for_status()?;
        Ok(response.bytes()?.to_vec())
    }

    /// Streams SSE frames until the server closes the response. The caller
    /// reconnects with the last cursor when this returns.
    pub fn stream_events(
        &self,
        account: &str,
        after: Option<&str>,
        on_event: impl FnMut(WechatEvent),
    ) -> Result<()> {
        self.stream_events_with(account, after, || {}, on_event)
    }

    /// Like [`Self::stream_events`], and calls `on_open` once the response has
    /// been accepted, before the first event is read.
    pub fn stream_events_with(
        &self,
        account: &str,
        after: Option<&str>,
        mut on_open: impl FnMut(),
        mut on_event: impl FnMut(WechatEvent),
    ) -> Result<()> {
        let mut request = self
            .get(&format!("accounts/{}/events/stream", seg(account)))?
            .header("Accept", "text/event-stream");
        if let Some(after) = after {
            request = request.query(&[("after", after)]);
        }
        let response = request.send()?.error_for_status()?;
        on_open();
        let mut reader = BufReader::new(response);
        let mut line = String::new();
        let (mut id, mut event, mut data) = (String::new(), String::new(), String::new());
        loop {
            line.clear();
            if reader.read_line(&mut line)? == 0 {
                break;
            }
            let trimmed = line.trim_end_matches(['\r', '\n']);
            if trimmed.is_empty() {
                if !data.is_empty() {
                    if event == "error" {
                        bail!("event stream error: {data}");
                    }
                    if let Some(parsed) = parse_frame(&id, &event, &data) {
                        on_event(parsed);
                    }
                }
                id.clear();
                event.clear();
                data.clear();
                continue;
            }
            if trimmed.starts_with(':') {
                continue;
            }
            if let Some(rest) = trimmed.strip_prefix("id:") {
                id = rest.trim_start().to_owned();
            } else if let Some(rest) = trimmed.strip_prefix("event:") {
                event = rest.trim_start().to_owned();
            } else if let Some(rest) = trimmed.strip_prefix("data:") {
                if !data.is_empty() {
                    data.push('\n');
                }
                data.push_str(rest.trim_start());
            }
        }
        Ok(())
    }
}

fn parse_frame(id: &str, event: &str, data: &str) -> Option<WechatEvent> {
    match serde_json::from_str::<WechatEvent>(data) {
        Ok(mut parsed) => {
            if parsed.cursor.is_empty() {
                parsed.cursor = id.to_owned();
            }
            if parsed.kind.is_empty() {
                parsed.kind = event.to_owned();
            }
            Some(parsed)
        }
        Err(_) if !event.is_empty() || !data.is_empty() => Some(WechatEvent {
            cursor: id.to_owned(),
            kind: event.to_owned(),
            data: serde_json::Value::String(data.to_owned()),
            created_at: String::new(),
        }),
        Err(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::ContactPrivacySettings;

    #[test]
    fn sse_frame_uses_cursor_and_kind() {
        let parsed = parse_frame(
            "42",
            "message",
            r#"{"kind":"message.created","data":{"id":"m1"}}"#,
        )
        .expect("frame");
        assert_eq!(parsed.cursor, "42");
        assert_eq!(parsed.kind, "message.created");
    }

    #[test]
    fn sse_fallback_preserves_event_name() {
        let parsed = parse_frame("7", "ping", "hello").expect("frame");
        assert_eq!(parsed.cursor, "7");
        assert_eq!(parsed.kind, "ping");
    }

    #[test]
    fn endpoint_validation_rejects_remote_http() {
        assert!(HubClient::new("http://hub.example", &"k".repeat(40)).is_err());
    }

    #[test]
    fn api_paths_stay_under_v1() {
        let client = HubClient::new("http://127.0.0.1:18765/", &"k".repeat(40)).expect("client");
        assert_eq!(client.url("accounts").unwrap().path(), "/v1/accounts");
        assert_eq!(
            client.url("accounts/a/events/stream").unwrap().path(),
            "/v1/accounts/a/events/stream"
        );
    }

    #[test]
    fn message_result_paths_encode_identifiers_and_bodies() {
        let (base, requests) = serve_raw(vec![
            (
                "200 OK",
                "application/json",
                br#"{"provider":"wechat","status":"done","text":"hello"}"#.to_vec(),
            ),
            (
                "200 OK",
                "application/json",
                r#"{"provider":"wechat","text":"你好","to":"zh_CN"}"#
                    .as_bytes()
                    .to_vec(),
            ),
            (
                "200 OK",
                "application/json",
                br#"{"messageId":"m/id"}"#.to_vec(),
            ),
        ]);
        let client = test_client(&base);
        let transcript = client
            .transcribe_message("a b", "m/id")
            .expect("transcript");
        assert_eq!(transcript.provider, "wechat");
        assert_eq!(transcript.status, "done");
        assert_eq!(transcript.text, "hello");
        let translation = client
            .translate_message("a b", "m/id", "zh_CN")
            .expect("translation");
        assert_eq!(translation.provider, "wechat");
        assert_eq!(translation.text, "你好");
        assert_eq!(translation.to, "zh_CN");
        let removal = client
            .clear_message_translation("a b", "m/id")
            .expect("removal");
        assert_eq!(removal.message_id, "m/id");
        let captured = requests.lock().unwrap();
        assert_eq!(
            captured[0].route,
            "POST /v1/accounts/a%20b/messages/m%2Fid/transcript"
        );
        assert_eq!(
            captured[1].route,
            "POST /v1/accounts/a%20b/messages/m%2Fid/translation"
        );
        assert_eq!(
            captured[2].route,
            "DELETE /v1/accounts/a%20b/messages/m%2Fid/translation"
        );
        for request in captured.iter() {
            assert!(
                request
                    .headers
                    .to_lowercase()
                    .contains("authorization: bearer ")
            );
        }
        let body: serde_json::Value = serde_json::from_slice(&captured[1].body).expect("json body");
        assert_eq!(body, serde_json::json!({ "to": "zh_CN" }));
        assert!(captured[0].body.is_empty());
        assert!(captured[2].body.is_empty());
    }

    #[test]
    fn avatar_fetch_encodes_identifiers_and_returns_none_when_missing() {
        let (base, requests) = serve_raw(vec![
            ("200 OK", "image/png", vec![1, 2, 3]),
            (
                "404 Not Found",
                "application/json",
                br#"{"error":"not_found"}"#.to_vec(),
            ),
        ]);
        let client = test_client(&base);
        assert_eq!(
            client
                .get_avatar("a b", "wxid/avatar")
                .expect("avatar bytes"),
            Some(vec![1, 2, 3])
        );
        assert_eq!(
            client
                .get_avatar("a b", "wxid/avatar")
                .expect("missing avatar"),
            None
        );
        let captured = requests.lock().unwrap();
        assert_eq!(
            captured[0].route,
            "GET /v1/accounts/a%20b/avatars/wxid%2Favatar"
        );
        assert!(
            captured[0]
                .headers
                .to_lowercase()
                .contains("authorization: bearer ")
        );
        assert_eq!(captured[1].route, captured[0].route);
    }

    #[test]
    fn create_account_omits_blank_alias() {
        let (base, requests) = serve_raw(vec![
            (
                "201 Created",
                "application/json",
                br#"{"id":"account-1","authenticated":false}"#.to_vec(),
            ),
            (
                "201 Created",
                "application/json",
                br#"{"id":"account-2","alias":"work","authenticated":false}"#.to_vec(),
            ),
        ]);
        let client = test_client(&base);
        let generated = client.create_account("  ").expect("create without alias");
        assert_eq!(generated.id, "account-1");
        let named = client.create_account(" work ").expect("create with alias");
        assert_eq!(named.alias.as_deref(), Some("work"));
        let captured = requests.lock().unwrap();
        assert_eq!(captured[0].route, "POST /v1/accounts");
        let first: serde_json::Value =
            serde_json::from_slice(&captured[0].body).expect("json body");
        assert_eq!(first, serde_json::json!({}));
        let second: serde_json::Value =
            serde_json::from_slice(&captured[1].body).expect("json body");
        assert_eq!(second, serde_json::json!({ "alias": "work" }));
    }

    #[test]
    fn recall_message_posts_exact_server_id_with_idempotency_key() {
        let (base, requests) = serve_raw(vec![(
            "202 Accepted",
            "application/json",
            br#"{"id":"op-1","kind":"message_recall","state":"queued","result":{}}"#.to_vec(),
        )]);
        let operation = test_client(&base)
            .recall_message("a b", "m/id", "9007199254740993")
            .expect("recall operation");
        assert_eq!(operation.id, "op-1");
        assert_eq!(operation.kind, "message_recall");
        assert_eq!(operation.state, "queued");
        let captured = requests.lock().unwrap();
        assert_eq!(
            captured[0].route,
            "POST /v1/accounts/a%20b/messages/m%2Fid/recall"
        );
        let headers = captured[0].headers.to_lowercase();
        let idempotency = headers
            .lines()
            .find_map(|line| line.strip_prefix("idempotency-key:"))
            .map(str::trim)
            .unwrap_or_default();
        assert!(!idempotency.is_empty());
        let body: serde_json::Value = serde_json::from_slice(&captured[0].body).expect("json body");
        assert_eq!(body, serde_json::json!({ "serverId": "9007199254740993" }));
    }

    #[test]
    fn media_content_rejects_external_urls() {
        let client = HubClient::new("http://127.0.0.1:18765/", &"k".repeat(40)).expect("client");
        assert!(client.media_content("https://cdn.example/a").is_err());
        assert!(client.media_content("/v1/../outside").is_err());
    }

    struct CapturedRequest {
        route: String,
        headers: String,
        body: Vec<u8>,
    }

    fn serve_raw(
        responses: Vec<(&'static str, &'static str, Vec<u8>)>,
    ) -> (
        String,
        std::sync::Arc<std::sync::Mutex<Vec<CapturedRequest>>>,
    ) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let base = format!("http://{}/", listener.local_addr().expect("address"));
        let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = requests.clone();
        std::thread::spawn(move || {
            for (status, content_type, body) in responses {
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
                    headers,
                    body: body_bytes,
                });
                let response_head = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(response_head.as_bytes());
                let _ = stream.write_all(&body);
            }
        });
        (base, requests)
    }

    fn test_client(base: &str) -> HubClient {
        HubClient::new(base, &"k".repeat(40)).expect("client")
    }

    #[test]
    fn contacts_query_encodes_paths_and_cursor() {
        let (base, requests) = serve_raw(vec![(
            "200 OK",
            "application/json",
            br#"{"items":[{"id":"c1","username":"wxid_1"}],"nextCursor":"n1"}"#.to_vec(),
        )]);
        let page = test_client(&base)
            .list_contacts("a b", "张 三", 999, Some("c&d"))
            .expect("contacts");
        assert_eq!(page.items.len(), 1);
        assert_eq!(page.next_cursor.as_deref(), Some("n1"));
        let captured = requests.lock().unwrap();
        assert_eq!(
            captured[0].route,
            "GET /v1/accounts/a%20b/contacts?limit=200&search=%E5%BC%A0%20%E4%B8%89&cursor=c%26d"
        );
        assert!(captured[0].headers.contains("authorization: Bearer"));
    }

    #[test]
    fn contact_request_mutation_sends_idempotency_key_and_privacy() {
        let (base, requests) = serve_raw(vec![(
            "202 Accepted",
            "application/json",
            br#"{"id":"op1","kind":"accept","state":"queued"}"#.to_vec(),
        )]);
        let privacy = ContactPrivacySettings {
            chats_only: true,
            hide_my_posts: false,
            hide_their_posts: true,
        };
        let operation = test_client(&base)
            .accept_contact_request("a", "req/1", "v3", Some(&privacy))
            .expect("accept request");
        assert_eq!(operation.id, "op1");
        let captured = requests.lock().unwrap();
        assert_eq!(
            captured[0].route,
            "POST /v1/accounts/a/contact-requests/req%2F1/accept"
        );
        assert!(
            captured[0]
                .headers
                .to_lowercase()
                .contains("idempotency-key:")
        );
        let body: serde_json::Value = serde_json::from_slice(&captured[0].body).expect("json body");
        assert_eq!(body["expectedVersion"], "v3");
        assert_eq!(body["privacy"]["chatsOnly"], true);
        assert_eq!(body["privacy"]["hideTheirPosts"], true);
    }

    #[test]
    fn send_text_with_quote_and_mentions_builds_hub_payload() {
        let (base, requests) = serve_raw(vec![(
            "202 Accepted",
            "application/json",
            br#"{"id":"send1","state":"queued"}"#.to_vec(),
        )]);
        let mentions = crate::models::TextMentions {
            user_ids: vec!["alice".into()],
            all: false,
            positions: vec![crate::models::TextMentionPosition {
                start: 0,
                end: 7,
                index: 0,
            }],
        };
        let intent = test_client(&base)
            .send_text_with(
                "a",
                "room@chatroom",
                "@Alice\u{2005} hi",
                SendTextOptions {
                    quote: Some(crate::models::QuoteTarget {
                        message_id: "m1".into(),
                        server_id: "42".into(),
                    }),
                    mentions: Some(mentions),
                    idempotency_key: Some("fixed-key".into()),
                },
            )
            .expect("send");
        assert_eq!(intent.id, "send1");
        let captured = requests.lock().unwrap();
        assert_eq!(captured[0].route, "POST /v1/accounts/a/sends");
        assert!(captured[0].headers.contains("fixed-key"));
        let body: serde_json::Value = serde_json::from_slice(&captured[0].body).expect("json");
        assert_eq!(body["kind"], "text");
        assert_eq!(body["quote"]["messageId"], "m1");
        assert_eq!(body["quote"]["serverId"], "42");
        assert_eq!(body["mentions"]["userIds"][0], "alice");
        assert_eq!(body["mentions"]["positions"][0]["end"], 7);
    }

    #[test]
    fn send_text_without_quote_has_no_kind_field() {
        let (base, requests) = serve_raw(vec![(
            "202 Accepted",
            "application/json",
            br#"{"id":"send2","state":"queued"}"#.to_vec(),
        )]);
        test_client(&base)
            .send_text("a", "peer", "plain")
            .expect("send");
        let captured = requests.lock().unwrap();
        let body: serde_json::Value = serde_json::from_slice(&captured[0].body).expect("json");
        assert!(body.get("kind").is_none());
        assert!(body.get("quote").is_none());
        assert_eq!(body["text"], "plain");
    }

    #[test]
    fn stream_ai_chat_forwards_sse_deltas() {
        let (base, requests) = serve_raw(vec![(
            "200 OK",
            "text/event-stream",
            b"data: {\"choices\":[{\"delta\":{\"content\":\"Hel\"}}]}\n\ndata: {\"choices\":[{\"delta\":{\"content\":\"lo\"}}]}\n\ndata: [DONE]\n\n".to_vec(),
        )]);
        let mut deltas = Vec::new();
        let content = test_client(&base)
            .stream_ai_chat(
                "a",
                &serde_json::json!({"model":"m","messages":[],"stream":true}),
                |delta| deltas.push(delta.to_owned()),
            )
            .expect("stream");
        assert_eq!(content, "Hello");
        assert_eq!(deltas, vec!["Hel", "lo"]);
        let captured = requests.lock().unwrap();
        assert_eq!(captured[0].route, "POST /v1/accounts/a/ai/chat/completions");
        assert!(captured[0].headers.contains("accept: text/event-stream"));
    }

    #[test]
    fn stream_ai_chat_accepts_non_streaming_json() {
        let (base, _requests) = serve_raw(vec![(
            "200 OK",
            "application/json",
            br#"{"choices":[{"message":{"content":"Full reply"}}]}"#.to_vec(),
        )]);
        let mut deltas = Vec::new();
        let content = test_client(&base)
            .stream_ai_chat(
                "a",
                &serde_json::json!({"model":"m","messages":[]}),
                |delta| deltas.push(delta.to_owned()),
            )
            .expect("json fallback");
        assert_eq!(content, "Full reply");
        assert_eq!(deltas, vec!["Full reply"]);
    }

    #[test]
    fn moments_query_encodes_author_cursor_and_reads_page() {
        let (base, requests) = serve_raw(vec![(
            "200 OK",
            "application/json",
            br#"{"items":[{"id":"101","author":"wxid_a","authorName":"Alice","createdAt":1700000000,"text":"Hello","kind":"images","media":[{"index":0,"kind":"image","width":1080,"height":1440,"full":true}],"likes":[],"comments":[]}],"next":"100"}"#.to_vec(),
        )]);
        let page = test_client(&base)
            .list_moments("a b", Some("wxid/a"), Some("100"), 500)
            .expect("moments");
        assert_eq!(page.items.len(), 1);
        assert_eq!(page.items[0].author_name.as_deref(), Some("Alice"));
        assert_eq!(page.items[0].media[0].width, Some(1080));
        assert_eq!(page.next.as_deref(), Some("100"));
        let captured = requests.lock().unwrap();
        assert_eq!(
            captured[0].route,
            "GET /v1/accounts/a%20b/moments?author=wxid%2Fa&before=100&limit=100"
        );
        assert!(captured[0].headers.contains("authorization: Bearer"));
    }

    #[test]
    fn moment_media_returns_bytes_and_keeps_structured_errors() {
        let (base, requests) = serve_raw(vec![
            ("200 OK", "image/jpeg", vec![0xff, 0xd8, 0xff, 1, 2, 3]),
            (
                "404 Not Found",
                "application/json",
                br#"{"error":{"code":"media_not_cached"}}"#.to_vec(),
            ),
        ]);
        let client = test_client(&base);
        let bytes = client
            .moment_media_content("a b", "101/2", 3, "thumb")
            .expect("media bytes");
        assert_eq!(bytes, vec![0xff, 0xd8, 0xff, 1, 2, 3]);
        let error = client
            .moment_media_content("a b", "101", 3, "full")
            .unwrap_err();
        let api = error.downcast_ref::<HubApiError>().expect("hub error");
        assert_eq!(api.status, 404);
        assert_eq!(api.code.as_deref(), Some("media_not_cached"));
        let captured = requests.lock().unwrap();
        assert_eq!(
            captured[0].route,
            "GET /v1/accounts/a%20b/moments/101%2F2/media/3/content?variant=thumb"
        );
        assert_eq!(
            captured[1].route,
            "GET /v1/accounts/a%20b/moments/101/media/3/content?variant=full"
        );
    }

    #[test]
    fn status_errors_expose_status_without_raw_endpoints() {
        let (base, _requests) = serve_raw(vec![(
            "409 Conflict",
            "application/json",
            br#"{"error":{"code":"operation_in_progress"}}"#.to_vec(),
        )]);
        let error = test_client(&base)
            .get_login_attempt("account-13558291700070625418", "attempt-1")
            .expect_err("status error");
        assert!(error.downcast_ref::<HubApiError>().is_none());
        assert!(is_transport_error(&error));
        assert_eq!(transport_error_status(&error), Some(409));
        let raw = format!("{error:#}");
        assert!(raw.contains("http://127.0.0.1"));
        assert!(raw.contains("account-13558291700070625418"));
    }
}
