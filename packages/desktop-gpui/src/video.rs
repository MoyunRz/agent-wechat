//! Video playback spike: FFmpeg raw BGRA frames rendered through GPUI images.
//!
//! Decoding lives in the shared core crate; this adapter wraps the bounded
//! frames in GPUI `RenderImage` values without embedding a web engine or
//! linking libmpv.

use anyhow::Result;
use gpui_kit::RenderImage;
use std::{path::Path, sync::Arc};
use wechat_hub_client::media::video::{self, VideoFrames};

pub use wechat_hub_client::media::video::{FPS, HEIGHT, WIDTH};

pub fn decode_frames(path: &Path) -> Result<Vec<Arc<RenderImage>>> {
    let VideoFrames {
        width,
        height,
        frames,
        ..
    } = video::decode_frames(path)?;
    Ok(frames
        .into_iter()
        .map(|chunk| {
            // GPUI's RenderImage stores BGRA bytes in an `Rgba<u8>` buffer.
            let buffer =
                image::ImageBuffer::<image::Rgba<u8>, Vec<u8>>::from_raw(width, height, chunk)
                    .expect("decoded frame size");
            Arc::new(RenderImage::new([image::Frame::new(buffer)]))
        })
        .collect())
}
