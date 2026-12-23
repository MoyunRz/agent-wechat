//! Local media rules shared by desktop frontends.
//!
//! The hub downloads, verifies and caches attachments. This module only picks
//! copies whose bytes the hub has checked, describes structured failures
//! without treating 403/404 as expiry, validates the bounded pieces the
//! desktop decodes itself (WAV headers, image signatures and bounded FFmpeg
//! video frames) and never fetches an external URL.

use crate::models::{MediaAsset, MediaJob, MediaLookupItem, Message};
use anyhow::{Context, Result, bail};
use std::{
    path::Path,
    process::{Command, Stdio},
};

/// Which copy of a message attachment a chat view wants to show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaViewKind {
    Image,
    Sticker,
    Voice,
    /// A still poster for a video message.
    VideoPoster,
    /// The playable video copy.
    Video,
    File,
}

impl MediaViewKind {
    /// The kind a message bubble chooses on its own. Video messages use
    /// `Video`; their poster uses `VideoPoster`.
    pub fn for_message(message: &Message) -> Option<Self> {
        match message.kind {
            3 => Some(Self::Image),
            34 => Some(Self::Voice),
            43 => Some(Self::Video),
            47 => Some(Self::Sticker),
            49 if message.app_message_type == Some(6) => Some(Self::File),
            _ => None,
        }
    }

    /// The transfer quality requested when this copy is not cached yet.
    pub fn suggested_quality(self) -> MediaQuality {
        match self {
            Self::Video => MediaQuality::Normal,
            Self::VideoPoster => MediaQuality::Thumbnail,
            _ => MediaQuality::Best,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Image => "image",
            Self::Sticker => "sticker",
            Self::Voice => "voice",
            Self::VideoPoster => "video_poster",
            Self::Video => "video",
            Self::File => "file",
        }
    }
}

/// Quality selector accepted by the hub's media transfer request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaQuality {
    Best,
    Thumbnail,
    Normal,
}

impl MediaQuality {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Best => "best",
            Self::Thumbnail => "thumbnail",
            Self::Normal => "normal",
        }
    }
}

fn lower(value: &Option<String>) -> String {
    value.as_deref().unwrap_or("").trim().to_ascii_lowercase()
}

fn is_hub_content_url(asset: &MediaAsset) -> bool {
    asset
        .content_url
        .as_deref()
        .is_some_and(|url| url.starts_with("/v1/"))
}

fn candidate_matches(asset: &MediaAsset, kind: MediaViewKind) -> bool {
    let asset_kind = lower(&asset.kind);
    let content_type = lower(&asset.content_type);
    let variant = lower(&asset.variant);
    match kind {
        MediaViewKind::Image | MediaViewKind::Sticker => {
            asset_kind == "image" || asset_kind == "sticker" || content_type.starts_with("image/")
        }
        MediaViewKind::Voice => {
            asset_kind == "voice"
                || content_type.starts_with("audio/")
                || content_type.is_empty() && asset_kind.is_empty()
        }
        MediaViewKind::VideoPoster => {
            asset_kind == "image"
                || asset_kind == "sticker"
                || content_type.starts_with("image/")
                || variant == "thumbnail"
        }
        MediaViewKind::Video => asset_kind == "video" || content_type.starts_with("video/"),
        MediaViewKind::File => {
            asset_kind == "file"
                || asset_kind == "document"
                || (!content_type.starts_with("image/")
                    && !content_type.starts_with("video/")
                    && !content_type.starts_with("audio/")
                    && asset
                        .filename
                        .as_deref()
                        .is_some_and(|name| !name.trim().is_empty()))
        }
    }
}

fn selectable_for_kind(asset: &MediaAsset, kind: MediaViewKind) -> bool {
    if asset.state != "available" || !is_hub_content_url(asset) {
        return false;
    }
    let content_type = lower(&asset.content_type);
    match kind {
        MediaViewKind::Image | MediaViewKind::Sticker | MediaViewKind::VideoPoster => {
            content_type.starts_with("image/")
        }
        MediaViewKind::Voice => content_type.starts_with("audio/wav"),
        MediaViewKind::Video => content_type.starts_with("video/"),
        MediaViewKind::File => true,
    }
}

fn variant_rank(asset: &MediaAsset, kind: MediaViewKind) -> u8 {
    let variant = lower(&asset.variant);
    let has = |needle: &str| variant.contains(needle);
    match kind {
        MediaViewKind::Image | MediaViewKind::Sticker => {
            if has("standard") {
                0
            } else if has("best") || has("original") || has("source") || has("full") {
                1
            } else if has("thumb") || has("preview") || has("small") || has("normal") {
                3
            } else {
                2
            }
        }
        MediaViewKind::VideoPoster => {
            if has("thumb") {
                0
            } else if has("standard") {
                1
            } else {
                2
            }
        }
        MediaViewKind::Voice => {
            if has("normal") {
                0
            } else if has("best") || has("original") {
                1
            } else {
                2
            }
        }
        MediaViewKind::Video => {
            if has("normal") {
                0
            } else if has("best") || has("original") {
                1
            } else {
                2
            }
        }
        MediaViewKind::File => {
            if has("original") {
                0
            } else {
                1
            }
        }
    }
}

/// Picks the best hub-verified available copy for a view kind. A pending,
/// expired, unsupported or external-only asset is never selected.
pub fn select_media_asset(assets: &[MediaAsset], kind: MediaViewKind) -> Option<&MediaAsset> {
    assets
        .iter()
        .enumerate()
        .filter(|(_, asset)| candidate_matches(asset, kind) && selectable_for_kind(asset, kind))
        .min_by_key(|(index, asset)| (variant_rank(asset, kind), *index))
        .map(|(_, asset)| asset)
}

/// Picks the best hub-verified WAV copy for voice playback.
pub fn select_voice_asset(assets: &[MediaAsset]) -> Option<&MediaAsset> {
    select_media_asset(assets, MediaViewKind::Voice)
}

/// Picks file metadata for display even before its bytes are downloaded.
pub fn select_file_metadata(assets: &[MediaAsset]) -> Option<&MediaAsset> {
    assets
        .iter()
        .enumerate()
        .filter(|(_, asset)| {
            candidate_matches(asset, MediaViewKind::File)
                && !matches!(asset.state.as_str(), "expired" | "unsupported")
        })
        .min_by_key(|(index, asset)| {
            let state_rank = match asset.state.as_str() {
                "available" => 0,
                "pending" => 1,
                _ => 2,
            };
            (state_rank, variant_rank(asset, MediaViewKind::File), *index)
        })
        .map(|(_, asset)| asset)
}

/// Structured media failure. HTTP 403/404 and unknown codes are never turned
/// into an expiry claim.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaProblemKind {
    Missing,
    Permission,
    Unsupported,
    Expired,
    Integrity,
    Network,
    NeedsReview,
    Unavailable,
}

impl MediaProblemKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Missing => "missing",
            Self::Permission => "permission",
            Self::Unsupported => "unsupported",
            Self::Expired => "expired",
            Self::Integrity => "integrity",
            Self::Network => "network",
            Self::NeedsReview => "needs_review",
            Self::Unavailable => "unavailable",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Missing => "File not found",
            Self::Permission => "No access",
            Self::Unsupported => "Format not supported",
            Self::Expired => "Media expired",
            Self::Integrity => "Integrity check failed",
            Self::Network => "Media unavailable",
            Self::NeedsReview => "Needs review",
            Self::Unavailable => "Media unavailable",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            Self::Missing => "This attachment is no longer available on the hub.",
            Self::Permission => "This account cannot read the attachment.",
            Self::Unsupported => "This format cannot be displayed here; open it in WeChat.",
            Self::Expired => "WeChat no longer has this copy.",
            Self::Integrity => "The media bytes did not match the expected file.",
            Self::Network => "Check the connection and try again.",
            Self::NeedsReview => "The outcome is unknown; check before trying again.",
            Self::Unavailable => "The attachment is not available yet.",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaProblem {
    pub kind: MediaProblemKind,
    pub retryable: bool,
    pub code: Option<String>,
}

impl MediaProblem {
    pub fn new(kind: MediaProblemKind, retryable: bool, code: Option<String>) -> Self {
        Self {
            kind,
            retryable,
            code,
        }
    }

    pub fn unsupported(code: &str) -> Self {
        Self::new(MediaProblemKind::Unsupported, false, Some(code.to_owned()))
    }

    pub fn integrity(code: &str, retryable: bool) -> Self {
        Self::new(
            MediaProblemKind::Integrity,
            retryable,
            Some(code.to_owned()),
        )
    }
}

fn looks_network(reason: &str, status: Option<u16>) -> bool {
    matches!(
        reason,
        "network_error"
            | "network"
            | "timeout"
            | "request_timeout"
            | "transport_unavailable"
            | "media_disconnected"
            | "connection_failed"
            | "media_download_failed"
            | "worker_interrupted"
            | "media_worker_stopping"
    ) || matches!(status, Some(0 | 408 | 429))
        || status.is_some_and(|code| code >= 500)
}

/// Turns structured lookup or job evidence into a user-facing problem.
/// Unknown codes stay silent unless the caller explicitly allows a retry.
pub fn classify_media_problem(
    reason: Option<&str>,
    status: Option<u16>,
    state: Option<&str>,
    retryable: bool,
) -> Option<MediaProblem> {
    let reason = reason.unwrap_or("").trim().to_ascii_lowercase();
    let state = state.unwrap_or("").trim().to_ascii_lowercase();
    let code = (!reason.is_empty()).then(|| reason.clone());

    if status == Some(403) {
        return Some(MediaProblem::new(MediaProblemKind::Permission, false, code));
    }
    if status == Some(404) {
        return Some(MediaProblem::new(MediaProblemKind::Missing, false, code));
    }
    if matches!(reason.as_str(), "offline_mode_enabled") {
        return Some(MediaProblem::new(
            MediaProblemKind::Network,
            false,
            Some(reason),
        ));
    }
    if matches!(
        reason.as_str(),
        "media_asset_not_found"
            | "media_not_found"
            | "message_not_found"
            | "file_not_found"
            | "not_found"
    ) {
        return Some(MediaProblem::new(
            MediaProblemKind::Missing,
            false,
            Some(reason),
        ));
    }
    if matches!(
        reason.as_str(),
        "permission_denied" | "forbidden" | "forbidden_media" | "media_forbidden" | "auth_required"
    ) {
        return Some(MediaProblem::new(
            MediaProblemKind::Permission,
            false,
            Some(reason),
        ));
    }
    if reason == "media_expired" || state == "expired" {
        return Some(MediaProblem::new(
            MediaProblemKind::Expired,
            retryable,
            Some(if reason.is_empty() {
                "expired".into()
            } else {
                reason
            }),
        ));
    }
    if state == "unsupported"
        || reason.starts_with("unsupported")
        || reason.contains("unsupported_media")
    {
        return Some(MediaProblem::new(
            MediaProblemKind::Unsupported,
            false,
            Some(if reason.is_empty() {
                "unsupported".into()
            } else {
                reason
            }),
        ));
    }
    if reason.contains("integrity") {
        return Some(MediaProblem::new(
            MediaProblemKind::Integrity,
            retryable,
            Some(reason),
        ));
    }
    if reason == "needs_review" || state == "needs_review" {
        return Some(MediaProblem::new(
            MediaProblemKind::NeedsReview,
            false,
            Some("needs_review".into()),
        ));
    }
    if looks_network(&reason, status) {
        return Some(MediaProblem::new(MediaProblemKind::Network, true, code));
    }
    if !reason.is_empty() && retryable {
        return Some(MediaProblem::new(
            MediaProblemKind::Network,
            true,
            Some(reason),
        ));
    }
    None
}

/// Reports a structured failure carried by a lookup item's assets.
pub fn lookup_problem(assets: &[MediaAsset], kind: MediaViewKind) -> Option<MediaProblem> {
    let candidates: Vec<&MediaAsset> = assets
        .iter()
        .filter(|asset| candidate_matches(asset, kind))
        .collect();
    if candidates.is_empty() {
        return (!assets.is_empty()).then(|| {
            MediaProblem::new(
                MediaProblemKind::Unavailable,
                false,
                Some("no_matching_asset".into()),
            )
        });
    }
    if let Some(asset) = candidates.iter().find(|asset| {
        asset.state == "expired" || asset.state == "unsupported" || asset.reason.is_some()
    }) {
        return classify_media_problem(
            asset.reason.as_deref(),
            None,
            Some(&asset.state),
            asset.retryable,
        );
    }
    if candidates.iter().any(|asset| asset.state == "pending") {
        return None;
    }
    if candidates.iter().any(|asset| asset.state == "available") {
        return Some(MediaProblem::unsupported("unsupported_media_variant"));
    }
    Some(MediaProblem::new(
        MediaProblemKind::Unavailable,
        false,
        Some("unknown_media_state".into()),
    ))
}

/// Reports a structured failure for a lookup item's error code.
pub fn lookup_item_error(item: &MediaLookupItem) -> Option<MediaProblem> {
    let code = item.error.as_deref()?;
    classify_media_problem(Some(code), None, None, false).or_else(|| {
        Some(MediaProblem::new(
            MediaProblemKind::Unavailable,
            false,
            Some(code.to_owned()),
        ))
    })
}

/// Whether a media job has stopped changing.
pub fn is_job_terminal(state: &str) -> bool {
    matches!(
        state,
        "available"
            | "accepted"
            | "failed"
            | "cancelled"
            | "expired"
            | "unsupported"
            | "needs_review"
    )
}

/// Converts a terminal non-success media job into a structured problem.
/// `accepted` and `available` are success states and return `None`.
pub fn job_problem(job: &MediaJob) -> Option<MediaProblem> {
    if matches!(
        job.state.as_str(),
        "available" | "accepted" | "needs_review"
    ) {
        return job.state.eq("needs_review").then(|| {
            MediaProblem::new(
                MediaProblemKind::NeedsReview,
                false,
                Some("needs_review".into()),
            )
        });
    }
    if !is_job_terminal(&job.state) {
        return None;
    }
    classify_media_problem(job.reason.as_deref(), None, Some(&job.state), job.retryable).or_else(
        || {
            Some(MediaProblem::new(
                MediaProblemKind::Unavailable,
                job.retryable,
                Some(job.state.clone()),
            ))
        },
    )
}

/// Upload ceiling for images and voice notes (25 MiB minus crypto overhead).
pub const MAX_IMAGE_VOICE_SOURCE_BYTES: u64 = 25 * 1024 * 1024 - 17;
/// Upload ceiling for video and file attachments (512 MiB).
pub const MAX_VIDEO_FILE_SOURCE_BYTES: u64 = 512 * 1024 * 1024;

/// Attachment kinds the desktop can upload and send. Stickers are inbound-only.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutboundMediaKind {
    Image,
    Video,
    Voice,
    File,
}

impl OutboundMediaKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Image => "image",
            Self::Video => "video",
            Self::Voice => "voice",
            Self::File => "file",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Image => "Image",
            Self::Video => "Video",
            Self::Voice => "Voice",
            Self::File => "File",
        }
    }

    pub fn max_source_bytes(self) -> u64 {
        match self {
            Self::Image | Self::Voice => MAX_IMAGE_VOICE_SOURCE_BYTES,
            Self::Video | Self::File => MAX_VIDEO_FILE_SOURCE_BYTES,
        }
    }
}

/// Chooses the attachment kind from the declared MIME type and file suffix,
/// matching the desktop's upload limits and hub send kinds.
pub fn outbound_kind_for_file(name: &str, content_type: Option<&str>) -> OutboundMediaKind {
    let mime = content_type
        .unwrap_or("")
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let extension = std::path::Path::new(name)
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if mime.starts_with("video/")
        || matches!(extension.as_str(), "mp4" | "mov" | "3gp" | "3g2" | "mj2")
    {
        return OutboundMediaKind::Video;
    }
    if mime.starts_with("audio/")
        || matches!(
            extension.as_str(),
            "wav" | "mp3" | "m4a" | "aac" | "flac" | "ogg" | "opus" | "webm" | "caf" | "amr"
        )
    {
        return OutboundMediaKind::Voice;
    }
    if mime.starts_with("image/")
        || matches!(extension.as_str(), "jpg" | "jpeg" | "png" | "gif" | "webp")
    {
        return OutboundMediaKind::Image;
    }
    OutboundMediaKind::File
}

/// MIME type sent with an upload, derived from the attachment suffix.
pub fn content_type_for_filename(name: &str) -> &'static str {
    let extension = std::path::Path::new(name)
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match extension.as_str() {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "mp4" | "m4v" => "video/mp4",
        "mov" => "video/quicktime",
        "3gp" => "video/3gpp",
        "3g2" => "video/3gpp2",
        "mj2" => "video/mj2",
        "wav" => "audio/wav",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "aac" => "audio/aac",
        "flac" => "audio/flac",
        "ogg" => "audio/ogg",
        "opus" => "audio/opus",
        "webm" => "audio/webm",
        "caf" => "audio/x-caf",
        "amr" => "audio/amr",
        "txt" => "text/plain",
        "json" => "application/json",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        _ => "application/octet-stream",
    }
}

fn looks_like_image(bytes: &[u8]) -> bool {
    bytes.starts_with(b"\x89PNG\r\n\x1a\n")
        || bytes.starts_with(b"\xff\xd8\xff")
        || bytes.starts_with(b"GIF87a")
        || bytes.starts_with(b"GIF89a")
        || (bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP")
        || bytes.starts_with(b"BM")
}

fn looks_like_video(bytes: &[u8]) -> bool {
    (bytes.len() >= 12 && &bytes[4..8] == b"ftyp")
        || bytes.starts_with(&[0x1a, 0x45, 0xdf, 0xa3])
        || (bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"AVI ")
}

/// Checks the bounded pieces the desktop decodes itself before rendering.
pub fn validate_media_bytes(kind: MediaViewKind, bytes: &[u8]) -> Result<()> {
    if bytes.is_empty() {
        bail!("empty media bytes");
    }
    match kind {
        MediaViewKind::Voice => validate_wav(bytes),
        MediaViewKind::Image | MediaViewKind::Sticker | MediaViewKind::VideoPoster => {
            if !looks_like_image(bytes) {
                bail!("image bytes do not match a supported signature");
            }
            Ok(())
        }
        MediaViewKind::Video => {
            if !looks_like_video(bytes) {
                bail!("video bytes do not match a supported container signature");
            }
            Ok(())
        }
        MediaViewKind::File => Ok(()),
    }
}

/// Checks the RIFF/WAVE header before handing bytes to an audio decoder.
pub fn validate_wav(bytes: &[u8]) -> Result<()> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        bail!("voice media is not a WAV stream");
    }
    Ok(())
}

pub mod video {
    //! Bounded FFmpeg video decoding into raw BGRA frames.

    use super::*;

    pub const WIDTH: u32 = 320;
    pub const HEIGHT: u32 = 180;
    pub const FPS: u32 = 5;
    pub const MAX_FRAMES: usize = 60;

    /// Raw BGRA frames sized for the video preview.
    pub struct VideoFrames {
        pub width: u32,
        pub height: u32,
        pub fps: u32,
        pub frames: Vec<Vec<u8>>,
    }

    /// Decodes a bounded video preview: `WIDTH`x`HEIGHT` at `FPS`, up to
    /// `MAX_FRAMES` frames, BGRA byte order.
    pub fn decode_frames(path: &Path) -> Result<VideoFrames> {
        let filter = format!("scale={WIDTH}:{HEIGHT},fps={FPS}");
        let output = Command::new("ffmpeg")
            .args(["-hide_banner", "-loglevel", "error", "-i"])
            .arg(path)
            .args([
                "-an",
                "-vf",
                &filter,
                "-frames:v",
                &MAX_FRAMES.to_string(),
                "-f",
                "rawvideo",
                "-pix_fmt",
                "bgra",
                "pipe:1",
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .context("ffmpeg is required for the video spike")?;
        if !output.status.success() {
            bail!(
                "ffmpeg video decode failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        let frame_bytes = (WIDTH as usize) * (HEIGHT as usize) * 4;
        let frames = output
            .stdout
            .chunks_exact(frame_bytes)
            .map(|chunk| chunk.to_vec())
            .collect::<Vec<_>>();
        if frames.is_empty() {
            bail!("no video frames decoded");
        }
        Ok(VideoFrames {
            width: WIDTH,
            height: HEIGHT,
            fps: FPS,
            frames,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asset(state: &str, kind: &str, url: Option<&str>) -> MediaAsset {
        MediaAsset {
            id: format!("a-{state}-{kind}"),
            kind: Some(kind.into()),
            variant: Some("normal".into()),
            state: state.into(),
            content_type: Some("audio/wav".into()),
            content_url: url.map(str::to_owned),
            ..Default::default()
        }
    }

    fn image_asset(state: &str, variant: &str, content_type: &str, url: &str) -> MediaAsset {
        MediaAsset {
            id: format!("a-{state}-{variant}"),
            kind: Some("image".into()),
            variant: Some(variant.into()),
            state: state.into(),
            content_type: Some(content_type.into()),
            content_url: Some(url.into()),
            ..Default::default()
        }
    }

    #[test]
    fn voice_asset_requires_available_verified_wav() {
        let assets = vec![
            asset("pending", "voice", Some("/v1/accounts/a/media/1/content")),
            asset("available", "voice", Some("https://cdn.example/raw")),
            asset("available", "voice", Some("/v1/accounts/a/media/2/content")),
        ];
        let picked = select_voice_asset(&assets).expect("asset");
        assert_eq!(
            picked.content_url.as_deref(),
            Some("/v1/accounts/a/media/2/content")
        );
    }

    #[test]
    fn voice_asset_rejects_non_wav_content_type() {
        let mut opus = asset("available", "voice", Some("/v1/accounts/a/media/3/content"));
        opus.content_type = Some("audio/ogg".into());
        assert!(select_voice_asset(&[opus]).is_none());
    }

    #[test]
    fn image_selection_prefers_standard_then_original() {
        let standard = image_asset("available", "standard", "image/png", "/v1/media/1");
        let original = image_asset("available", "original", "image/png", "/v1/media/2");
        let thumbnail = image_asset("available", "thumbnail", "image/png", "/v1/media/3");
        let all = [thumbnail.clone(), original.clone(), standard.clone()];
        let picked = select_media_asset(&all, MediaViewKind::Image).expect("asset");
        assert_eq!(picked.id, standard.id);
        let without_standard = [thumbnail, original.clone()];
        let picked = select_media_asset(&without_standard, MediaViewKind::Image).expect("asset");
        assert_eq!(picked.id, original.id);
    }

    #[test]
    fn selection_rejects_external_or_pending_copies() {
        let pending = image_asset("pending", "standard", "image/png", "/v1/media/1");
        let external = image_asset(
            "available",
            "standard",
            "image/png",
            "https://cdn.example/a",
        );
        assert!(select_media_asset(&[pending], MediaViewKind::Image).is_none());
        assert!(select_media_asset(&[external], MediaViewKind::Image).is_none());
    }

    #[test]
    fn video_poster_uses_thumbnail_image_copy() {
        let video = MediaAsset {
            id: "v1".into(),
            kind: Some("video".into()),
            variant: Some("normal".into()),
            state: "available".into(),
            content_type: Some("video/mp4".into()),
            content_url: Some("/v1/video".into()),
            ..Default::default()
        };
        let mut poster = MediaAsset {
            id: "v2".into(),
            kind: Some("video".into()),
            variant: Some("thumbnail".into()),
            state: "available".into(),
            content_type: Some("image/jpeg".into()),
            content_url: Some("/v1/poster".into()),
            ..Default::default()
        };
        assert_eq!(
            select_media_asset(&[video.clone(), poster.clone()], MediaViewKind::VideoPoster)
                .map(|a| a.id.as_str()),
            Some("v2")
        );
        assert_eq!(
            select_media_asset(&[poster.clone(), video.clone()], MediaViewKind::Video)
                .map(|a| a.id.as_str()),
            Some("v1")
        );
        poster.state = "pending".into();
        assert!(select_media_asset(&[video], MediaViewKind::Video).is_some());
    }

    #[test]
    fn file_metadata_survives_pending_download() {
        let file = MediaAsset {
            id: "f1".into(),
            kind: Some("file".into()),
            variant: Some("original".into()),
            state: "pending".into(),
            content_type: Some("application/octet-stream".into()),
            filename: Some("note.txt".into()),
            byte_length: Some(42),
            ..Default::default()
        };
        assert_eq!(
            select_file_metadata(std::slice::from_ref(&file)).and_then(|a| a.filename.as_deref()),
            Some("note.txt")
        );
        assert!(select_media_asset(&[file], MediaViewKind::File).is_none());
    }

    #[test]
    fn message_kinds_map_to_media_views() {
        let message = |kind: u32, app: Option<i32>| Message {
            kind,
            app_message_type: app,
            ..Default::default()
        };
        assert_eq!(
            MediaViewKind::for_message(&message(3, None)),
            Some(MediaViewKind::Image)
        );
        assert_eq!(
            MediaViewKind::for_message(&message(34, None)),
            Some(MediaViewKind::Voice)
        );
        assert_eq!(
            MediaViewKind::for_message(&message(43, None)),
            Some(MediaViewKind::Video)
        );
        assert_eq!(
            MediaViewKind::for_message(&message(47, None)),
            Some(MediaViewKind::Sticker)
        );
        assert_eq!(
            MediaViewKind::for_message(&message(49, Some(6))),
            Some(MediaViewKind::File)
        );
        assert_eq!(MediaViewKind::for_message(&message(49, Some(19))), None);
        assert_eq!(MediaViewKind::for_message(&message(1, None)), None);
    }

    #[test]
    fn http_403_and_404_are_not_expiry() {
        let permission = classify_media_problem(None, Some(403), None, false).expect("403");
        assert_eq!(permission.kind, MediaProblemKind::Permission);
        let missing = classify_media_problem(None, Some(404), None, false).expect("404");
        assert_eq!(missing.kind, MediaProblemKind::Missing);
        assert!(!missing.retryable);
        let expired = classify_media_problem(Some("media_expired"), None, Some("expired"), true)
            .expect("expired");
        assert_eq!(expired.kind, MediaProblemKind::Expired);
        assert!(expired.retryable);
    }

    #[test]
    fn structured_problem_codes_classify_safely() {
        let unsupported = classify_media_problem(
            Some("tp_media_encoding_refused"),
            None,
            Some("unsupported"),
            false,
        )
        .expect("unsupported");
        assert_eq!(unsupported.kind, MediaProblemKind::Unsupported);
        let integrity = classify_media_problem(Some("media_integrity_failed"), None, None, true)
            .expect("integrity");
        assert_eq!(integrity.kind, MediaProblemKind::Integrity);
        assert!(integrity.retryable);
        let network =
            classify_media_problem(Some("network_error"), None, None, false).expect("network");
        assert_eq!(network.kind, MediaProblemKind::Network);
        assert!(network.retryable);
        let review =
            classify_media_problem(Some("needs_review"), None, None, true).expect("review");
        assert_eq!(review.kind, MediaProblemKind::NeedsReview);
        assert!(!review.retryable);
        assert!(
            classify_media_problem(Some("some_unknown_code"), None, None, false).is_none(),
            "unknown code without retry permission stays silent"
        );
    }

    #[test]
    fn lookup_item_error_is_structured() {
        let item = MediaLookupItem {
            message_id: "m1".into(),
            assets: Vec::new(),
            error: Some("media_asset_not_found".into()),
        };
        let problem = lookup_item_error(&item).expect("problem");
        assert_eq!(problem.kind, MediaProblemKind::Missing);
        assert!(!problem.retryable);
    }

    #[test]
    fn job_problem_distinguishes_success_and_review() {
        let job = |state: &str, reason: Option<&str>, retryable: bool| MediaJob {
            state: state.into(),
            reason: reason.map(str::to_owned),
            retryable,
            ..Default::default()
        };
        assert!(job_problem(&job("available", None, false)).is_none());
        assert!(job_problem(&job("running", None, false)).is_none());
        let failed = job_problem(&job("failed", Some("media_expired"), true)).expect("failed");
        assert_eq!(failed.kind, MediaProblemKind::Expired);
        let review = job_problem(&job("needs_review", None, false)).expect("review");
        assert_eq!(review.kind, MediaProblemKind::NeedsReview);
        assert!(!review.retryable);
    }

    #[test]
    fn validates_image_video_and_wav_signatures() {
        assert!(validate_media_bytes(MediaViewKind::Image, b"\x89PNG\r\n\x1a\nrest").is_ok());
        assert!(validate_media_bytes(MediaViewKind::Image, b"RIFF\x00\x00\x00\x00WAVE").is_err());
        assert!(validate_media_bytes(MediaViewKind::VideoPoster, b"\xff\xd8\xffrest").is_ok());
        assert!(validate_media_bytes(MediaViewKind::Video, b"\x00\x00\x00\x18ftypmp42").is_ok());
        assert!(validate_media_bytes(MediaViewKind::Video, b"not a video").is_err());
        assert!(validate_media_bytes(MediaViewKind::File, b"hello").is_ok());
        assert!(validate_media_bytes(MediaViewKind::File, b"").is_err());
    }

    #[test]
    fn rejects_non_wav_bytes() {
        assert!(validate_wav(b"#!SILK_V3").is_err());
        assert!(validate_wav(b"RIFF\x00\x00\x00\x00JUNK").is_err());
    }

    #[test]
    fn accepts_wav_header() {
        assert!(validate_wav(b"RIFF\x24\x00\x00\x00WAVEfmt ").is_ok());
    }
}

#[cfg(test)]
mod outbound_tests {
    use super::*;

    #[test]
    fn outbound_kind_uses_mime_and_suffix() {
        assert_eq!(
            outbound_kind_for_file("photo.png", Some("image/png")),
            OutboundMediaKind::Image
        );
        assert_eq!(
            outbound_kind_for_file("clip.mov", None),
            OutboundMediaKind::Video
        );
        assert_eq!(
            outbound_kind_for_file("note.wav", Some("audio/wav")),
            OutboundMediaKind::Voice
        );
        assert_eq!(
            outbound_kind_for_file("report.pdf", Some("application/pdf")),
            OutboundMediaKind::File
        );
        assert_eq!(
            outbound_kind_for_file("blob", Some("video/mp4")),
            OutboundMediaKind::Video
        );
        assert_eq!(
            outbound_kind_for_file("blob", Some("audio/ogg; codecs=opus")),
            OutboundMediaKind::Voice
        );
        assert_eq!(
            outbound_kind_for_file("blob", Some("image/jpeg")),
            OutboundMediaKind::Image
        );
    }

    #[test]
    fn outbound_limits_and_content_types_match_contract() {
        assert_eq!(
            OutboundMediaKind::Image.max_source_bytes(),
            25 * 1024 * 1024 - 17
        );
        assert_eq!(
            OutboundMediaKind::Voice.max_source_bytes(),
            25 * 1024 * 1024 - 17
        );
        assert_eq!(
            OutboundMediaKind::Video.max_source_bytes(),
            512 * 1024 * 1024
        );
        assert_eq!(
            OutboundMediaKind::File.max_source_bytes(),
            512 * 1024 * 1024
        );
        assert_eq!(OutboundMediaKind::Image.as_str(), "image");
        assert_eq!(content_type_for_filename("photo.JPG"), "image/jpeg");
        assert_eq!(content_type_for_filename("clip.mp4"), "video/mp4");
        assert_eq!(content_type_for_filename("voice.WAV"), "audio/wav");
        assert_eq!(content_type_for_filename("note.txt"), "text/plain");
        assert_eq!(
            content_type_for_filename("unknown.bin"),
            "application/octet-stream"
        );
    }
}
