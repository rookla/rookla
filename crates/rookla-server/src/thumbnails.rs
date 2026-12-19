//! Image dimensions and thumbnails for uploaded (unencrypted) images.
//!
//! Decoding untrusted images is guarded: the decoder refuses huge
//! dimensions and allocations, work runs on the blocking pool and only a
//! few images are processed at once. Animated images (GIF, animated WebP)
//! get no thumbnail, so clients show them animated.

use std::io::Cursor;

use axum::body::Bytes;
use image::metadata::Orientation;
use image::{DynamicImage, ImageDecoder, ImageReader, Limits};
use tokio::sync::Semaphore;

/// Thumbnails fit into this box (twice the size clients show them at, for
/// high-density screens, roughly).
pub const BOX_WIDTH: u32 = 640;
pub const BOX_HEIGHT: u32 = 480;
/// Smaller files that already fit the box are shown as they are.
const SMALL_FILE: usize = 256 * 1024;
const MAX_DIMENSION: u32 = 16_384;
const MAX_ALLOC: u64 = 256 * 1024 * 1024;
const JPEG_QUALITY: u8 = 80;

static WORKERS: Semaphore = Semaphore::const_new(2);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageInfo {
    /// Displayed size (after EXIF rotation).
    pub width: u32,
    pub height: u32,
    /// A JPEG (opaque) or PNG (transparent) preview, if one is useful.
    pub thumbnail: Option<Vec<u8>>,
}

/// Inspects an image off the async runtime. `None` if it can't be decoded.
pub async fn analyze(data: Bytes) -> Option<ImageInfo> {
    let _permit = WORKERS.acquire().await.ok()?;
    tokio::task::spawn_blocking(move || analyze_blocking(&data))
        .await
        .ok()
        .flatten()
}

/// Whether a GIF or WebP file is animated.
fn animated(data: &[u8]) -> bool {
    if data.starts_with(b"GIF8") {
        // Treated as animated: a static GIF is small enough to show as is.
        return true;
    }
    data.len() > 20 && &data[0..4] == b"RIFF" && &data[12..16] == b"VP8X" && data[20] & 0x02 != 0
}

fn swaps_sides(o: Orientation) -> bool {
    matches!(
        o,
        Orientation::Rotate90
            | Orientation::Rotate270
            | Orientation::Rotate90FlipH
            | Orientation::Rotate270FlipH
    )
}

/// The size stated in an image's header (without decoding the pixels).
pub fn dimensions(data: &[u8]) -> Option<(u32, u32)> {
    ImageReader::new(Cursor::new(data))
        .with_guessed_format()
        .ok()?
        .into_dimensions()
        .ok()
}

pub fn analyze_blocking(data: &[u8]) -> Option<ImageInfo> {
    let mut reader = ImageReader::new(Cursor::new(data))
        .with_guessed_format()
        .ok()?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_DIMENSION);
    limits.max_image_height = Some(MAX_DIMENSION);
    limits.max_alloc = Some(MAX_ALLOC);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().ok()?;
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let (w, h) = decoder.dimensions();
    let (width, height) = if swaps_sides(orientation) {
        (h, w)
    } else {
        (w, h)
    };
    let fits = width <= BOX_WIDTH && height <= BOX_HEIGHT && data.len() <= SMALL_FILE;
    if animated(data) || (fits && orientation == Orientation::NoTransforms) {
        return Some(ImageInfo {
            width,
            height,
            thumbnail: None,
        });
    }
    let thumbnail = DynamicImage::from_decoder(decoder)
        .ok()
        .and_then(|mut img| {
            img.apply_orientation(orientation);
            encode(&img.thumbnail(BOX_WIDTH, BOX_HEIGHT))
        });
    Some(ImageInfo {
        width,
        height,
        thumbnail,
    })
}

fn encode(img: &DynamicImage) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    if img.color().has_alpha() {
        img.to_rgba8()
            .write_with_encoder(image::codecs::png::PngEncoder::new(&mut out))
            .ok()?;
    } else {
        img.to_rgb8()
            .write_with_encoder(image::codecs::jpeg::JpegEncoder::new_with_quality(
                &mut out,
                JPEG_QUALITY,
            ))
            .ok()?;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageBuffer, Rgb, Rgba};

    fn png(width: u32, height: u32, alpha: bool) -> Vec<u8> {
        let mut out = Vec::new();
        let img = if alpha {
            DynamicImage::ImageRgba8(ImageBuffer::from_pixel(
                width,
                height,
                Rgba([10, 20, 30, 128]),
            ))
        } else {
            DynamicImage::ImageRgb8(ImageBuffer::from_fn(width, height, |x, y| {
                Rgb([(x % 256) as u8, (y % 256) as u8, 7])
            }))
        };
        img.write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png)
            .unwrap();
        out
    }

    #[test]
    fn small_images_keep_their_size() {
        let info = analyze_blocking(&png(32, 16, false)).unwrap();
        assert_eq!((info.width, info.height), (32, 16));
        assert!(info.thumbnail.is_none());
    }

    #[test]
    fn large_images_get_thumbnails() {
        let info = analyze_blocking(&png(2000, 1000, false)).unwrap();
        assert_eq!((info.width, info.height), (2000, 1000));
        let thumb = info.thumbnail.unwrap();
        assert_eq!(crate::previews::sniff_image(&thumb), Some("image/jpeg"));
        let small = image::load_from_memory(&thumb).unwrap();
        assert_eq!((small.width(), small.height()), (640, 320));

        let info = analyze_blocking(&png(1000, 2000, true)).unwrap();
        let thumb = info.thumbnail.unwrap();
        assert_eq!(crate::previews::sniff_image(&thumb), Some("image/png"));
    }

    #[test]
    fn rejects_garbage_and_bombs() {
        assert!(analyze_blocking(b"not an image").is_none());
        // A PNG header claiming 100000 x 100000 pixels.
        let mut bomb = png(1, 1, false);
        bomb[16..20].copy_from_slice(&100_000u32.to_be_bytes());
        bomb[20..24].copy_from_slice(&100_000u32.to_be_bytes());
        assert!(analyze_blocking(&bomb).is_none());
    }

    #[test]
    fn detects_animation() {
        assert!(animated(b"GIF89a...."));
        let mut webp = b"RIFF\0\0\0\0WEBPVP8X\0\0\0\0\0".to_vec();
        assert!(!animated(&webp));
        webp[20] = 0x02;
        assert!(animated(&webp));
    }
}
