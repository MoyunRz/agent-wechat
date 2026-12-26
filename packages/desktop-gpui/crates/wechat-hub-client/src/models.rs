//! JSON payload types for the native hub's `/v1` API and SSE events.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountSummary {
    pub id: String,
    #[serde(default)]
    pub authenticated: bool,
    #[serde(default)]
    pub saved_login: bool,
    #[serde(default)]
    pub own_username: Option<String>,
    /// The signed-in person's WeChat nickname, loaded from their saved profile.
    #[serde(default)]
    pub own_nickname: Option<String>,
    #[serde(default)]
    pub connection: Option<String>,
    #[serde(default)]
    pub alias: Option<String>,
    #[serde(default)]
    pub contact_sync_ready: bool,
    #[serde(default)]
    pub native_runtime: bool,
    #[serde(default)]
    pub storage_mode: Option<String>,
    #[serde(default)]
    pub offline_mode: bool,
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
    pub read_state_version: String,
    #[serde(default)]
    pub last_message: Option<ThreadPreview>,
    #[serde(default)]
    pub avatar_members: Option<Vec<ThreadAvatarMember>>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadAvatarMember {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub display_name: String,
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
pub struct MessageMentions {
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub user_ids: Vec<String>,
    #[serde(rename = "self", default)]
    pub self_mention: Option<bool>,
    #[serde(default)]
    pub all: Option<bool>,
    #[serde(default)]
    pub source: Option<String>,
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
    /// Length of a voice message in milliseconds.
    #[serde(default)]
    pub voice_duration_ms: Option<u32>,
    #[serde(default)]
    pub quote: Option<QuoteReference>,
    /// The text of a voice note, once WeChat transcribed it.
    #[serde(default)]
    pub transcript: Option<MessageTranscript>,
    /// The message in another language, once WeChat translated it.
    #[serde(default)]
    pub translation: Option<MessageTranslation>,
    #[serde(default)]
    pub recall: Option<RecallInfo>,
    #[serde(default)]
    pub direction: Option<String>,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub created_at: Option<String>,
    #[serde(default)]
    pub mentions: Option<MessageMentions>,
}

/// The text of a voice note, from WeChat's own transcription.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct MessageTranscript {
    #[serde(default)]
    pub provider: String,
    /// `done` when `text` is what the note says, `failed` when no speech was heard.
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub text: String,
}

/// A message's text in another language, from WeChat's own translation.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct MessageTranslation {
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub text: String,
    /// Language of `text`, as WeChat names it.
    #[serde(default)]
    pub to: String,
}

/// Confirmation that a saved translation was removed.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct MessageTranslationRemoval {
    #[serde(default)]
    pub message_id: String,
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

/// Per-kind proactive media caching switches.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ProactiveCacheKinds {
    #[serde(default = "default_true")]
    pub image: bool,
    #[serde(default = "default_true")]
    pub sticker: bool,
    #[serde(default = "default_true")]
    pub file: bool,
    #[serde(default = "default_true")]
    pub video: bool,
    #[serde(default = "default_true")]
    pub voice: bool,
}

fn default_true() -> bool {
    true
}

impl Default for ProactiveCacheKinds {
    fn default() -> Self {
        Self {
            image: true,
            sticker: true,
            file: true,
            video: true,
            voice: true,
        }
    }
}

impl ProactiveCacheKinds {
    pub fn toggled(&self, kind: &str) -> Self {
        let mut next = self.clone();
        match kind {
            "image" => next.image = !next.image,
            "sticker" => next.sticker = !next.sticker,
            "file" => next.file = !next.file,
            "video" => next.video = !next.video,
            "voice" => next.voice = !next.voice,
            _ => {}
        }
        next
    }

    pub fn get(&self, kind: &str) -> bool {
        match kind {
            "image" => self.image,
            "sticker" => self.sticker,
            "file" => self.file,
            "video" => self.video,
            "voice" => self.voice,
            _ => false,
        }
    }
}

/// Account-level media download and proactive cache settings.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AccountSettings {
    #[serde(default)]
    pub auto_download_max_bytes: u64,
    #[serde(default)]
    pub proactive_cache: Option<ProactiveCacheKinds>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PurgedMediaCache {
    #[serde(default)]
    pub files: u64,
    #[serde(default)]
    pub bytes: u64,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Operation {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub account_id: Option<String>,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub result: Option<serde_json::Value>,
    #[serde(default)]
    pub created_at: Option<String>,
    #[serde(default)]
    pub updated_at: Option<String>,
}

impl Operation {
    pub fn is_terminal(&self) -> bool {
        matches!(
            self.state.as_str(),
            "succeeded"
                | "failed"
                | "cancelled"
                | "expired"
                | "rejected"
                | "needs_login"
                | "needs_slot_login"
                | "needs_review"
        )
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenClawConfig {
    #[serde(default)]
    pub config: Option<serde_json::Value>,
    #[serde(default)]
    pub updated_at: Option<i64>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiConfig {
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub models: Vec<String>,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub reasoning: String,
    #[serde(default)]
    pub key_configured: bool,
    #[serde(default)]
    pub updated_at: Option<i64>,
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AiConfigInput {
    pub base_url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    pub models: Vec<String>,
    pub model: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiModelsResponse {
    #[serde(default)]
    pub models: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ContactPrivacySettings {
    #[serde(default)]
    pub chats_only: bool,
    #[serde(default)]
    pub hide_my_posts: bool,
    #[serde(default)]
    pub hide_their_posts: bool,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContactClassification {
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub namespace: Option<String>,
    #[serde(default)]
    pub business_kind: Option<String>,
    #[serde(default)]
    pub business_type: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Contact {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub nickname: Option<String>,
    #[serde(default)]
    pub remark: Option<String>,
    #[serde(default)]
    pub alias: Option<String>,
    #[serde(default)]
    pub relation: Option<String>,
    #[serde(default)]
    pub local_type: Option<i64>,
    #[serde(default)]
    pub contact_flag: Option<i64>,
    #[serde(default)]
    pub delete_flag: Option<i64>,
    #[serde(default)]
    pub verify_flag: Option<i64>,
    #[serde(default)]
    pub privacy: Option<ContactPrivacySettings>,
    #[serde(default)]
    pub privacy_version: Option<String>,
    #[serde(default)]
    pub privacy_pending: Option<bool>,
    #[serde(default)]
    pub remark_pending: Option<bool>,
    #[serde(default)]
    pub privacy_unavailable: Option<String>,
    #[serde(default)]
    pub classification: Option<ContactClassification>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContactLookupItem {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub profile_projection: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContactLookupResponse {
    #[serde(default)]
    pub items: Vec<ContactLookupItem>,
    #[serde(default)]
    pub results: Vec<i64>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContactRequestHistoryItem {
    #[serde(default)]
    pub server_id: String,
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub direction: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContactRequest {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub peer_id: String,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub direction: String,
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub updated_at: i64,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub is_contact: bool,
    #[serde(default)]
    pub actionable: bool,
    #[serde(default)]
    pub attention: bool,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub history: Vec<ContactRequestHistoryItem>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContactRequestPage {
    #[serde(default)]
    pub items: Vec<ContactRequest>,
    #[serde(default)]
    pub next_cursor: Option<String>,
    #[serde(default)]
    pub source_generation: String,
    #[serde(default)]
    pub coverage: Option<serde_json::Value>,
    #[serde(default)]
    pub pending_incoming_count: u64,
    #[serde(default)]
    pub as_of_event_cursor: String,
}

/// One read-only Moments post from the account's stored profile.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Moment {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub author_name: Option<String>,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub media: Vec<MomentMediaItem>,
    #[serde(default)]
    pub share: Option<MomentShare>,
    #[serde(default)]
    pub location: Option<MomentLocation>,
    #[serde(default)]
    pub likes: Vec<MomentLike>,
    #[serde(default)]
    pub comments: Vec<MomentComment>,
    #[serde(default)]
    pub liked_by_me: bool,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub deleted: bool,
}

/// One photo or video attached to a Moments post.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MomentMediaItem {
    #[serde(default)]
    pub index: u32,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub height: Option<u32>,
    #[serde(default)]
    pub duration_seconds: Option<f64>,
    #[serde(default)]
    pub full: bool,
}

/// A link, article, Channels post or other item shared by a Moments post.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MomentShare {
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub subtitle: Option<String>,
    #[serde(default)]
    pub album: Option<String>,
    #[serde(default)]
    pub audio_url: Option<String>,
    #[serde(default)]
    pub low_audio_url: Option<String>,
    #[serde(default)]
    pub cover_url: Option<String>,
    #[serde(default)]
    pub app_id: Option<String>,
    #[serde(default)]
    pub item_id: Option<String>,
}

/// Where a Moments post was made.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MomentLocation {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub address: Option<String>,
    #[serde(default)]
    pub city: Option<String>,
    #[serde(default)]
    pub latitude: Option<f64>,
    #[serde(default)]
    pub longitude: Option<f64>,
    #[serde(default)]
    pub wechat_latitude: Option<f64>,
    #[serde(default)]
    pub wechat_longitude: Option<f64>,
}

/// One account that liked a Moments post.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MomentLike {
    #[serde(default)]
    pub user: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub at: i64,
}

/// A comment on a Moments post.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MomentComment {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub user: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub reply_to: Option<MomentReplyTo>,
    #[serde(default)]
    pub at: i64,
    #[serde(default)]
    pub image_count: u32,
    #[serde(default)]
    pub stickers: Vec<MomentSticker>,
}

/// The earlier comment a reply answers.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MomentReplyTo {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub user: String,
}

/// Sticker metadata in a Moments comment.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MomentSticker {
    #[serde(default)]
    pub md5: String,
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub height: Option<u32>,
}

/// One page of stored Moments posts, newest first.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MomentPage {
    #[serde(default)]
    pub items: Vec<Moment>,
    #[serde(default)]
    pub next: Option<String>,
    #[serde(default)]
    pub notice: Option<String>,
    #[serde(default)]
    pub scan_complete: Option<bool>,
    #[serde(default)]
    pub saved_count: Option<u64>,
    #[serde(default)]
    pub partial: Option<bool>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContactDiscovery {
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub recipient_ref: Option<String>,
    #[serde(default)]
    pub expires_at: i64,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub request: Option<ContactRequest>,
    #[serde(default)]
    pub contact_id: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FriendRequestItem {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub nickname: Option<String>,
    #[serde(default)]
    pub alias: Option<String>,
    #[serde(default)]
    pub greeting: Option<String>,
    #[serde(default)]
    pub avatar: Option<String>,
    #[serde(default)]
    pub has_scene: bool,
    #[serde(default)]
    pub scene: Option<i64>,
    #[serde(default)]
    pub created_at: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FriendRequestList {
    #[serde(default)]
    pub items: Vec<FriendRequestItem>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FriendRequestPreflight {
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub found: bool,
    #[serde(default)]
    pub ready: bool,
    #[serde(default)]
    pub dry_run: bool,
    #[serde(default)]
    pub blocking: Vec<String>,
    #[serde(default)]
    pub scene: Option<i64>,
    #[serde(default)]
    pub nickname: Option<String>,
    #[serde(default)]
    pub greeting: Option<String>,
    #[serde(default)]
    pub has_v3: bool,
    #[serde(default)]
    pub has_v4: bool,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupSummary {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub room_id: String,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub owner_id: Option<String>,
    #[serde(default)]
    pub announcement: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub deleted: Option<bool>,
}

impl GroupSummary {
    pub fn is_live(&self) -> bool {
        self.deleted != Some(true)
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupDetail {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub room_id: String,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub owner_id: Option<String>,
    #[serde(default)]
    pub administrator_ids: Option<Vec<String>>,
    #[serde(default)]
    pub can_mention_all: Option<bool>,
    #[serde(default)]
    pub is_in_group: Option<bool>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupMember {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub room_display_name: Option<String>,
    #[serde(default)]
    pub mention_name: Option<String>,
    #[serde(default)]
    pub classification: Option<serde_json::Value>,
    #[serde(default)]
    pub nickname: Option<String>,
    #[serde(default)]
    pub alias: Option<String>,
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

#[derive(Clone, Debug, Default, Deserialize)]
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
    pub client_id: Option<String>,
    #[serde(default)]
    pub server_id: Option<String>,
    #[serde(default)]
    pub error_code: Option<String>,
    #[serde(default)]
    pub local_message_id: Option<String>,
    #[serde(default)]
    pub created_at: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(
    rename_all = "camelCase",
    bound(deserialize = "T: serde::Deserialize<'de>")
)]
pub struct ListResponse<T> {
    #[serde(default)]
    pub items: Vec<T>,
    #[serde(default)]
    pub next_cursor: Option<String>,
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

/// UTF-16 offsets into the submitted text, with an exclusive end.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TextMentionPosition {
    pub start: u32,
    pub end: u32,
    pub index: u32,
}

/// Group members mentioned by one text message.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TextMentions {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub user_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub all: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub positions: Vec<TextMentionPosition>,
}

impl TextMentions {
    /// Mirrors the hub's text mention validation so bad drafts fail locally.
    pub fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(self.all == self.user_ids.is_empty(), "invalid_mentions");
        let unique: std::collections::BTreeSet<&String> = self.user_ids.iter().collect();
        anyhow::ensure!(
            self.user_ids.len() <= 128 && unique.len() == self.user_ids.len(),
            "invalid_mentions"
        );
        for id in &self.user_ids {
            anyhow::ensure!(
                !id.is_empty()
                    && id.len() <= 256
                    && id != "notify@all"
                    && id
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || b"_-@.".contains(&byte)),
                "invalid_mentions"
            );
        }
        anyhow::ensure!(self.positions.len() <= 256, "invalid_mentions");
        if !self.positions.is_empty() {
            let recipients = if self.all { 1 } else { self.user_ids.len() };
            let mut covered = std::collections::BTreeSet::new();
            let mut end = 0;
            for position in &self.positions {
                anyhow::ensure!(
                    position.start >= end
                        && position.start < position.end
                        && (position.index as usize) < recipients,
                    "invalid_mentions"
                );
                end = position.end;
                covered.insert(position.index as usize);
            }
            anyhow::ensure!(covered.len() == recipients, "invalid_mentions");
        }
        Ok(())
    }
}

/// One selectable entry in the mention picker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MentionOption {
    pub id: String,
    pub label: String,
    pub all: bool,
}

/// The quoted message a text reply targets. Both ids must come from a saved
/// message with a `serverId`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuoteTarget {
    pub message_id: String,
    pub server_id: String,
}

/// Optional fields for sending text: a quote reply, mentions and an explicit
/// idempotency key for a caller-owned retry.
#[derive(Clone, Debug, Default)]
pub struct SendTextOptions {
    pub quote: Option<QuoteTarget>,
    pub mentions: Option<TextMentions>,
    pub idempotency_key: Option<String>,
}

/// Scans a draft for `@label\u{2005}` tokens inserted by the picker and builds
/// the mention payload. Positions are UTF-16 code-unit offsets, matching the
/// hub contract. Mixing `@all` switches the payload to a single all mention.
pub fn build_mentions(text: &str, options: &[MentionOption]) -> Option<TextMentions> {
    let mut spans: Vec<(u32, u32, &MentionOption)> = Vec::new();
    let mut units = 0u32;
    let mut iter = text.char_indices().peekable();
    while let Some((byte, ch)) = iter.next() {
        let start_units = units;
        units += ch.len_utf16() as u32;
        if ch != '@' {
            continue;
        }
        let label_start = byte + ch.len_utf8();
        let mut label_end = None;
        let mut end_units = units;
        while let Some(&(next_byte, next_ch)) = iter.peek() {
            if next_ch == '\u{2005}' {
                label_end = Some(next_byte);
                end_units = units + 1;
                units += 1;
                iter.next();
                break;
            }
            units += next_ch.len_utf16() as u32;
            iter.next();
        }
        let Some(label_end) = label_end else {
            break;
        };
        let label = &text[label_start..label_end];
        if let Some(option) = options.iter().find(|option| option.label == label) {
            spans.push((start_units, end_units, option));
        }
    }
    if spans.is_empty() {
        return None;
    }
    if spans.iter().any(|(_, _, option)| option.all) {
        return Some(TextMentions {
            all: true,
            positions: spans
                .into_iter()
                .map(|(start, end, _)| TextMentionPosition {
                    start,
                    end,
                    index: 0,
                })
                .collect(),
            ..Default::default()
        });
    }
    let mut user_ids: Vec<String> = Vec::new();
    let positions = spans
        .into_iter()
        .map(|(start, end, option)| {
            let index = user_ids
                .iter()
                .position(|id| id == &option.id)
                .unwrap_or_else(|| {
                    user_ids.push(option.id.clone());
                    user_ids.len() - 1
                });
            TextMentionPosition {
                start,
                end,
                index: index as u32,
            }
        })
        .collect();
    Some(TextMentions {
        user_ids,
        all: false,
        positions,
    })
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
    fn build_mentions_uses_utf16_offsets_and_dedupes_users() {
        let options = vec![
            MentionOption {
                id: "alice".into(),
                label: "Alice".into(),
                all: false,
            },
            MentionOption {
                id: "bob".into(),
                label: "小明".into(),
                all: false,
            },
        ];
        let text = "😀 @Alice\u{2005} hi @小明\u{2005} and @Alice\u{2005}!";
        let mentions = build_mentions(text, &options).expect("mentions");
        assert!(!mentions.all);
        assert_eq!(mentions.user_ids, vec!["alice", "bob"]);
        assert_eq!(mentions.positions.len(), 3);
        // The emoji takes two UTF-16 code units before the first @.
        assert_eq!(
            mentions.positions[0],
            TextMentionPosition {
                start: 3,
                end: 10,
                index: 0
            }
        );
        assert_eq!(mentions.positions[1].index, 1);
        assert_eq!(mentions.positions[2].index, 0);
        mentions.validate().expect("valid");

        let all = MentionOption {
            id: "notify@all".into(),
            label: "all".into(),
            all: true,
        };
        let mixed = build_mentions("@all\u{2005} hi @Alice\u{2005}", &[all, options[0].clone()])
            .expect("all mentions");
        assert!(mixed.all);
        assert!(mixed.user_ids.is_empty());
        assert_eq!(mixed.positions[1].index, 0);
        mixed.validate().expect("valid all");

        assert!(build_mentions("no tokens", &options).is_none());
        assert!(build_mentions("@unknown\u{2005}", &options).is_none());
    }

    #[test]
    fn voice_messages_read_optional_duration() {
        let without: Message = serde_json::from_value(serde_json::json!({
            "id": "m1",
            "threadId": "t1",
            "type": 34,
            "direction": "incoming"
        }))
        .unwrap();
        assert_eq!(without.voice_duration_ms, None);

        let with: Message = serde_json::from_value(serde_json::json!({
            "id": "m2",
            "threadId": "t1",
            "type": 34,
            "direction": "incoming",
            "voiceDurationMs": 16_000
        }))
        .unwrap();
        assert_eq!(with.voice_duration_ms, Some(16_000));
    }

    #[test]
    fn text_mentions_serialize_camel_case_and_omit_empty_fields() {
        let mentions = TextMentions {
            user_ids: vec!["alice".into()],
            all: false,
            positions: vec![TextMentionPosition {
                start: 0,
                end: 7,
                index: 0,
            }],
        };
        let value = serde_json::to_value(&mentions).expect("json");
        assert_eq!(value["userIds"][0], "alice");
        assert!(value.get("all").is_none());
        assert_eq!(value["positions"][0]["start"], 0);
        assert_eq!(value["positions"][0]["end"], 7);

        let all = TextMentions {
            all: true,
            ..Default::default()
        };
        let value = serde_json::to_value(&all).expect("json");
        assert_eq!(value["all"], true);
        assert!(value.get("userIds").is_none());
        assert!(value.get("positions").is_none());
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
