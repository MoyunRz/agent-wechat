//! Video playback spike: FFmpeg raw BGRA frames rendered through GPUI images.
//!
//! This evaluates an ffmpeg + GPUI `RenderImage` path without embedding a web
//! engine or linking libmpv. Frames are bounded in resolution, rate and count.

use anyhow::{Context, Result, bail};
use gpui_kit::RenderImage;
use std::{
    path::Path,
    process::{Command, Stdio},
    sync::Arc,
};

pub const WIDTH: u32 = 320;
pub const HEIGHT: u32 = 180;
pub const FPS: u32 = 5;
pub const MAX_FRAMES: usize = 60;

pub fn decode_frames(path: &Path) -> Result<Vec<Arc<RenderImage>>> {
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
        .map(|chunk| {
            // GPUI's RenderImage stores BGRA bytes in an `Rgba<u8>` buffer.
            let buffer = image::ImageBuffer::<image::Rgba<u8>, Vec<u8>>::from_raw(
                WIDTH,
                HEIGHT,
                chunk.to_vec(),
            )
            .expect("decoded frame size");
            Arc::new(RenderImage::new([image::Frame::new(buffer)]))
        })
        .collect::<Vec<_>>();
    if frames.is_empty() {
        bail!("no video frames decoded");
    }
    Ok(frames)
}
