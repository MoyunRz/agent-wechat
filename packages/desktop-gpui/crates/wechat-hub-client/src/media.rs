//! Local media helpers shared by desktop frontends.
//!
//! Voice playback uses the hub's verified `audio/wav` copy. Video decoding runs
//! FFmpeg once to bounded raw BGRA frames so frontends can adapt them to their
//! own image types without embedding a web engine or linking libmpv.

use crate::models::MediaAsset;
use anyhow::{Context, Result, bail};
use std::{
    path::Path,
    process::{Command, Stdio},
};

/// Pick the hub-verified WAV copy; pending, expired or external-only assets
/// are not playable.
pub fn select_voice_asset(assets: &[MediaAsset]) -> Option<&MediaAsset> {
    assets.iter().find(|asset| {
        asset.state == "available"
            && asset
                .content_url
                .as_deref()
                .is_some_and(|url| url.starts_with("/v1/"))
            && (asset.kind.as_deref() == Some("voice")
                || asset
                    .content_type
                    .as_deref()
                    .is_some_and(|kind| kind.starts_with("audio/wav")))
    })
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
            kind: Some(kind.into()),
            state: state.into(),
            content_type: Some("audio/wav".into()),
            content_url: url.map(str::to_owned),
        }
    }

    #[test]
    fn voice_asset_requires_available_verified_copy() {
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
    fn voice_asset_accepts_wav_content_type_without_kind() {
        let mut wav = asset("available", "file", Some("/v1/accounts/a/media/3/content"));
        wav.kind = None;
        let assets = vec![wav];
        assert!(select_voice_asset(&assets).is_some());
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
