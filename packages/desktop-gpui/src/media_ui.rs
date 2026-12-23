//! GPUI image adapter for hub-verified media bytes.
//!
//! Decoding uses the bounded image decoders bundled in the desktop build; the
//! first still frame is wrapped in GPUI's `RenderImage` without writing media
//! bytes into the official profile.

use anyhow::{Context, Result};
use gpui_kit::RenderImage;
use std::sync::Arc;

pub struct DecodedImage {
    pub image: Arc<RenderImage>,
    pub width: u32,
    pub height: u32,
}

pub fn decode_image(bytes: &[u8]) -> Result<DecodedImage> {
    let decoded =
        image::load_from_memory(bytes).context("media bytes are not a supported image")?;
    let rgba = decoded.to_rgba8();
    let (width, height) = (rgba.width(), rgba.height());
    let buffer =
        image::ImageBuffer::<image::Rgba<u8>, Vec<u8>>::from_raw(width, height, rgba.into_raw())
            .context("decoded image buffer does not match its dimensions")?;
    let image = Arc::new(RenderImage::new([image::Frame::new(buffer)]));
    Ok(DecodedImage {
        image,
        width,
        height,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_verified_png_bytes() {
        let mut png = std::io::Cursor::new(Vec::new());
        let image = image::RgbImage::from_fn(4, 3, |x, y| image::Rgb([x as u8, y as u8, 0]));
        image::DynamicImage::ImageRgb8(image)
            .write_to(&mut png, image::ImageFormat::Png)
            .expect("png");
        let decoded = decode_image(png.get_ref()).expect("decode");
        assert_eq!((decoded.width, decoded.height), (4, 3));
        assert_eq!(decoded.image.size(0).width, gpui_kit::DevicePixels(4));
    }

    #[test]
    fn rejects_non_image_bytes() {
        assert!(decode_image(b"not an image").is_err());
    }
}
