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
        let mut request = self.request_builder(method, path)?;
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
                "timeoutSeconds": 300,
                "computerName": "Vane",
            }))
            .send()?
            .error_for_status()?;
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
        let value: serde_json::Value = self.post_json(
            "accounts",
            &serde_json::json!({ "alias": alias }),
            None,
            "create account",
        )?;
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
}
