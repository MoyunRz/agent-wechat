//! HTTP and SSE client for the native hub's `/v1` API.
//!
//! This uses blocking reqwest calls intended for background workers; callers
//! provide their own executor or thread for asynchronous UI work.

use crate::{
    config,
    models::{
        AccountSummary, ListResponse, LoginAttempt, MediaJob, MediaLookupItem, Message, SendIntent,
        Thread, WechatEvent,
    },
};
use anyhow::{Context, Result, bail};
use std::io::{BufRead, BufReader};
use zeroize::Zeroizing;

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

    pub fn list_accounts(&self) -> Result<Vec<AccountSummary>> {
        let response = self.get("accounts")?.send()?.error_for_status()?;
        let page: ListResponse<AccountSummary> = response.json()?;
        Ok(page.items)
    }

    pub fn list_threads(&self, account: &str) -> Result<Vec<Thread>> {
        let response = self
            .get(&format!("accounts/{account}/threads?limit=50"))?
            .send()?
            .error_for_status()?;
        let page: ListResponse<Thread> = response.json()?;
        Ok(page.items)
    }

    pub fn list_messages(&self, account: &str, thread: &str) -> Result<Vec<Message>> {
        let response = self
            .get(&format!(
                "accounts/{account}/threads/{thread}/messages?limit=50"
            ))?
            .send()?
            .error_for_status()?;
        let page: ListResponse<Message> = response.json()?;
        Ok(page.items)
    }

    pub fn send_text(&self, account: &str, thread: &str, text: &str) -> Result<SendIntent> {
        let response = self
            .client
            .post(self.url(&format!("accounts/{account}/sends"))?)
            .bearer_auth(self.token.as_str())
            .header("Idempotency-Key", uuid::Uuid::new_v4().to_string())
            .json(&serde_json::json!({ "threadId": thread, "text": text }))
            .send()?
            .error_for_status()?;
        Ok(response.json()?)
    }

    pub fn start_login(&self, account: &str) -> Result<LoginAttempt> {
        let response = self
            .client
            .post(self.url(&format!("accounts/{account}/login-attempts"))?)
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
            .get(&format!("accounts/{account}/login-attempts/{attempt}"))?
            .send()?
            .error_for_status()?;
        Ok(response.json()?)
    }

    pub fn login_qr(&self, account: &str, attempt: &str, generation: u64) -> Result<Vec<u8>> {
        let response = self
            .get(&format!(
                "accounts/{account}/login-attempts/{attempt}/qr?generation={generation}"
            ))?
            .send()?
            .error_for_status()?;
        Ok(response.bytes()?.to_vec())
    }

    pub fn cancel_login(&self, account: &str, attempt: &str) -> Result<LoginAttempt> {
        let response = self
            .client
            .post(self.url(&format!(
                "accounts/{account}/login-attempts/{attempt}/cancel"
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
            .post(self.url(&format!("accounts/{account}/media/lookup"))?)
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
                "accounts/{account}/messages/{message_id}/media-transfers"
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
            .get(&format!("accounts/{account}/jobs/{job_id}"))?
            .send()?
            .error_for_status()?;
        Ok(response.json()?)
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
            .get(&format!("accounts/{account}/events/stream"))?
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
}
