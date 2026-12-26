//! GPUI image adapter for hub-verified media bytes.
//!
//! Decoding uses the bounded image decoders bundled in the desktop build; the
//! first still frame is wrapped in GPUI's `RenderImage` without writing media
//! bytes into the official profile.

use anyhow::{Context, Result};
use gpui_kit::RenderImage;
use image::ImageDecoder as _;
use std::io::Cursor;
use std::sync::Arc;

pub struct DecodedImage {
    pub image: Arc<RenderImage>,
    pub width: u32,
    pub height: u32,
}

pub fn decode_image(bytes: &[u8]) -> Result<DecodedImage> {
    let reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .context("media bytes are not a supported image")?;
    let mut decoder = reader
        .into_decoder()
        .context("media bytes are not a supported image")?;
    let orientation = decoder.orientation().context("reading image orientation")?;
    let mut decoded = image::DynamicImage::from_decoder(decoder)
        .context("media bytes are not a supported image")?;
    decoded.apply_orientation(orientation);
    let mut rgba = decoded.to_rgba8();
    for pixel in rgba.pixels_mut() {
        pixel.0.swap(0, 2);
    }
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
    fn decodes_pixels_in_gpu_bgra_order() {
        let mut png = std::io::Cursor::new(Vec::new());
        let image = image::RgbaImage::from_pixel(2, 1, image::Rgba([200, 100, 50, 255]));
        image::DynamicImage::ImageRgba8(image)
            .write_to(&mut png, image::ImageFormat::Png)
            .expect("png");
        let decoded = decode_image(png.get_ref()).expect("decode");
        let bytes = decoded.image.as_bytes(0).expect("frame bytes");
        assert_eq!(bytes, [50, 100, 200, 255, 50, 100, 200, 255]);
    }

    #[test]
    fn rejects_non_image_bytes() {
        assert!(decode_image(b"not an image").is_err());
    }
}
