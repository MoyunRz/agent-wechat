//! JSON payload types for the native hub's `/v1` API and SSE events.

use serde::Deserialize;

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountSummary {
    pub id: String,
    #[serde(default)]
    pub authenticated: bool,
    #[serde(default)]
    pub saved_login: bool,
    #[serde(default)]
    pub own_username: Option<String>,
    #[serde(default)]
    pub connection: Option<String>,
    #[serde(default)]
    pub alias: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadPreview {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub sender_name: Option<String>,
    #[serde(rename = "type", default)]
    pub message_type: u32,
    #[serde(default)]
    pub direction: Option<String>,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub created_at: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Thread {
    pub id: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub peer_id: Option<String>,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub unread_count: Option<i64>,
    #[serde(default)]
    pub muted: Option<bool>,
    #[serde(default)]
    pub pinned: Option<bool>,
    #[serde(default)]
    pub last_message: Option<ThreadPreview>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuoteReference {
    #[serde(default)]
    pub sender_name: Option<String>,
    #[serde(default)]
    pub embedded_text: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecallInfo {
    #[serde(default)]
    pub observed_at: String,
    #[serde(default)]
    pub recalled_at: Option<String>,
    #[serde(default)]
    pub replacement_text: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Message {
    pub id: String,
    #[serde(default)]
    pub thread_id: String,
    #[serde(default)]
    pub server_id: Option<String>,
    #[serde(default)]
    pub sender_id: Option<String>,
    #[serde(rename = "type", default)]
    pub kind: u32,
    #[serde(default)]
    pub app_message_type: Option<i32>,
    #[serde(default)]
    pub quote: Option<QuoteReference>,
    #[serde(default)]
    pub recall: Option<RecallInfo>,
    #[serde(default)]
    pub direction: Option<String>,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub created_at: Option<String>,
}

/// A separately hashed still preview of an image the hub already has.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct MediaPreview {
    #[serde(default)]
    pub content_type: Option<String>,
    #[serde(default)]
    pub byte_length: Option<u64>,
    #[serde(default)]
    pub filename: Option<String>,
    #[serde(default)]
    pub content_url: Option<String>,
}

/// One copy of a message attachment and whether its bytes are verified.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct MediaAsset {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub account_id: String,
    #[serde(default)]
    pub message_id: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub variant: Option<String>,
    #[serde(default)]
    pub actual_variant: Option<String>,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub content_type: Option<String>,
    #[serde(default)]
    pub byte_length: Option<u64>,
    #[serde(default)]
    pub advertised_byte_length: Option<u64>,
    #[serde(default)]
    pub filename: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub retryable: bool,
    #[serde(default)]
    pub job_id: Option<String>,
    #[serde(default)]
    pub content_url: Option<String>,
    #[serde(default)]
    pub animation_frames: Option<u32>,
    #[serde(default)]
    pub preview: Option<MediaPreview>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct MediaLookupItem {
    pub message_id: String,
    #[serde(default)]
    pub assets: Vec<MediaAsset>,
    #[serde(default)]
    pub error: Option<String>,
}

/// A download or upload job returned by the media API.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaJob {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub account_id: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub phase: String,
    #[serde(default)]
    pub attempts: u32,
    #[serde(default)]
    pub cancel_requested: bool,
    #[serde(default)]
    pub retryable: bool,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub asset_id: Option<String>,
    #[serde(default)]
    pub source_id: Option<String>,
    #[serde(default)]
    pub thread_id: Option<String>,
    #[serde(default)]
    pub server_message_id: Option<String>,
    #[serde(default)]
    pub completed_bytes: u64,
    #[serde(default)]
    pub total_bytes: Option<u64>,
    #[serde(default)]
    pub result: serde_json::Value,
}

/// A file uploaded to the hub and ready to be sent as an attachment.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OwnedMediaSource {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub media_type: String,
    #[serde(default)]
    pub byte_length: u64,
    #[serde(default)]
    pub sha256: String,
    #[serde(default)]
    pub created_at: String,
}

/// Lifecycle of a login operation as exposed by the hub.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoginStage {
    Pending,
    AwaitingScan,
    AwaitingApproval,
    Succeeded,
    Failed,
    Expired,
    Cancelled,
    Rejected,
    NeedsSlotLogin,
    NeedsLogin,
}

impl LoginStage {
    pub fn from_attempt(attempt: &LoginAttempt) -> Self {
        match attempt.state.as_str() {
            "succeeded" => Self::Succeeded,
            "failed" => Self::Failed,
            "expired" => Self::Expired,
            "cancelled" => Self::Cancelled,
            "rejected" => Self::Rejected,
            "needs_slot_login" => Self::NeedsSlotLogin,
            "needs_login" => Self::NeedsLogin,
            "awaiting_scan" => Self::AwaitingScan,
            "awaiting_approval" | "authenticating" => Self::AwaitingApproval,
            _ => Self::Pending,
        }
    }

    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Succeeded
                | Self::Failed
                | Self::Expired
                | Self::Cancelled
                | Self::Rejected
                | Self::NeedsSlotLogin
                | Self::NeedsLogin
        )
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Pending => "Starting",
            Self::AwaitingScan => "Waiting for QR scan",
            Self::AwaitingApproval => "Scanned — approve on phone",
            Self::Succeeded => "Signed in",
            Self::Failed => "Failed",
            Self::Expired => "Expired",
            Self::Cancelled => "Cancelled",
            Self::Rejected => "Rejected",
            Self::NeedsSlotLogin => "Needs slot login",
            Self::NeedsLogin => "Needs login",
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoginAttempt {
    pub id: String,
    #[serde(default)]
    pub account_id: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub result: serde_json::Value,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
}

impl LoginAttempt {
    pub fn stage(&self) -> LoginStage {
        LoginStage::from_attempt(self)
    }

    pub fn qr_generation(&self) -> u64 {
        self.result
            .get("qrGeneration")
            .and_then(|value| value.as_u64())
            .unwrap_or(0)
    }

    pub fn qr_available(&self) -> bool {
        self.result
            .get("qrAvailable")
            .and_then(|value| value.as_bool())
            .unwrap_or(false)
            || self.state == "awaiting_scan"
    }

    pub fn expires_at(&self) -> Option<u64> {
        self.result
            .get("expiresAt")
            .and_then(|value| value.as_u64())
    }

    pub fn adopted_account_id(&self) -> Option<&str> {
        self.result
            .get("adoptedAccountId")
            .and_then(|value| value.as_str())
            .filter(|value| !value.is_empty())
    }

    pub fn detail(&self) -> Option<&str> {
        ["hint", "reason", "code"].into_iter().find_map(|key| {
            self.result
                .get(key)
                .and_then(|value| value.as_str())
                .filter(|value| !value.is_empty())
        })
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SendIntent {
    pub id: String,
    #[serde(default)]
    pub account_id: String,
    #[serde(default)]
    pub destination: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub error_code: Option<String>,
    #[serde(default)]
    pub local_message_id: Option<String>,
    #[serde(default)]
    pub created_at: String,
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

impl WechatEvent {
    /// Synthetic event emitted when the event stream connects.
    pub fn stream_connected() -> Self {
        Self {
            cursor: String::new(),
            kind: "stream.connected".into(),
            data: serde_json::Value::Null,
            created_at: String::new(),
        }
    }

    /// Synthetic event emitted when the SSE connection drops and will be
    /// reconnected.
    pub fn stream_error(error: &anyhow::Error) -> Self {
        Self {
            cursor: String::new(),
            kind: "stream.error".into(),
            data: serde_json::json!({ "message": format!("{error:#}") }),
            created_at: String::new(),
        }
    }

    /// Send state carried by a `send.updated` event.
    pub fn send_update(&self) -> Option<(&str, &str)> {
        if self.kind != "send.updated" {
            return None;
        }
        let id = self.data.get("id").and_then(|value| value.as_str())?;
        let state = self.data.get("state").and_then(|value| value.as_str())?;
        Some((id, state))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stream_error_carries_detail_message() {
        let error = anyhow::anyhow!("connection reset");
        let event = WechatEvent::stream_error(&error);
        assert_eq!(event.kind, "stream.error");
        assert_eq!(
            event.data.get("message").and_then(|value| value.as_str()),
            Some("connection reset")
        );
    }

    #[test]
    fn login_stage_maps_operation_states() {
        let attempt = |state: &str, result: serde_json::Value| LoginAttempt {
            id: "op".into(),
            account_id: "a".into(),
            kind: "login".into(),
            state: state.into(),
            result,
            created_at: String::new(),
            updated_at: String::new(),
        };
        assert_eq!(
            attempt("awaiting_scan", serde_json::json!({})).stage(),
            LoginStage::AwaitingScan
        );
        assert_eq!(
            attempt("awaiting_approval", serde_json::json!({})).stage(),
            LoginStage::AwaitingApproval
        );
        assert_eq!(
            attempt("authenticating", serde_json::json!({})).stage(),
            LoginStage::AwaitingApproval
        );
        assert_eq!(
            attempt("succeeded", serde_json::json!({})).stage(),
            LoginStage::Succeeded
        );
        assert_eq!(
            attempt("needs_slot_login", serde_json::json!({})).stage(),
            LoginStage::NeedsSlotLogin
        );
        assert_eq!(
            attempt("starting", serde_json::json!({})).stage(),
            LoginStage::Pending
        );
        assert!(LoginStage::Succeeded.is_terminal());
        assert!(!LoginStage::AwaitingApproval.is_terminal());

        let ready = attempt(
            "awaiting_scan",
            serde_json::json!({"qrAvailable": true, "qrGeneration": 3, "expiresAt": 99}),
        );
        assert!(ready.qr_available());
        assert_eq!(ready.qr_generation(), 3);
        assert_eq!(ready.expires_at(), Some(99));

        let failed = attempt(
            "failed",
            serde_json::json!({"code": "login_poll_failed", "hint": "try again"}),
        );
        assert_eq!(failed.detail(), Some("try again"));
    }

    #[test]
    fn send_update_extracts_id_and_state() {
        let event = WechatEvent {
            cursor: "1".into(),
            kind: "send.updated".into(),
            data: serde_json::json!({"id": "send-1", "state": "accepted"}),
            created_at: String::new(),
        };
        assert_eq!(event.send_update(), Some(("send-1", "accepted")));
        let other = WechatEvent {
            kind: "ping".into(),
            ..event
        };
        assert_eq!(other.send_update(), None);
    }
}
