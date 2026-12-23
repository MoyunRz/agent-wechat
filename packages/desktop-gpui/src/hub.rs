//! HTTP and SSE client for the native hub's `/v1` API.
//!
//! This uses blocking reqwest calls from GPUI's background executor and a
//! dedicated thread for the event stream; it does not introduce a second
//! application runtime.

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use std::io::{BufRead, BufReader};
use zeroize::Zeroizing;

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountSummary {
    pub id: String,
    pub authenticated: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadPreview {
    #[serde(default)]
    pub text: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Thread {
    pub id: String,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub last_message: Option<ThreadPreview>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Message {
    pub id: String,
    #[serde(rename = "type", default)]
    pub kind: u32,
    #[serde(default)]
    pub direction: Option<String>,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub created_at: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaAsset {
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub content_type: Option<String>,
    #[serde(default)]
    pub content_url: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaLookupItem {
    pub message_id: String,
    #[serde(default)]
    pub assets: Vec<MediaAsset>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoginAttempt {
    pub id: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub result: serde_json::Value,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SendIntent {
    pub id: String,
    #[serde(default)]
    pub state: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(bound(deserialize = "T: serde::Deserialize<'de>"))]
pub struct ListResponse<T> {
    #[serde(default)]
    pub items: Vec<T>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WechatEvent {
    #[serde(default)]
    pub cursor: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub data: serde_json::Value,
    #[serde(default)]
    pub created_at: String,
}

pub struct HubClient {
    client: reqwest::blocking::Client,
    base: reqwest::Url,
    token: Zeroizing<String>,
}

impl HubClient {
    pub fn new(endpoint: &str, token: &str) -> Result<Self> {
        crate::config::validate_token(token)?;
        let mut base = reqwest::Url::parse(endpoint).context("invalid hub endpoint")?;
        crate::config::validate_endpoint_url(&base)?;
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
        mut on_event: impl FnMut(WechatEvent),
    ) -> Result<()> {
        let mut request = self
            .get(&format!("accounts/{account}/events/stream"))?
            .header("Accept", "text/event-stream");
        if let Some(after) = after {
            request = request.query(&[("after", after)]);
        }
        let response = request.send()?.error_for_status()?;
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
                if !data.is_empty()
                    && let Some(parsed) = parse_frame(&id, &event, &data)
                {
                    on_event(parsed);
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
}
