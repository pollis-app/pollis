//! Small stills of image attachments for desktop's media tiles.
//!
//! A webview keeps every drawn `<img>` decoded at the file's own size, whatever size it is drawn
//! at: a 4000x3000 photo in a 96px tile holds 47 MB. The media server serves tiles one of these
//! instead (`?thumb`); the viewer still loads the original. Mobile's image view downsamples itself.

use std::io::Cursor;

use image::ImageDecoder as _;

use crate::commands::avatar::{decode_upright_limited, encode_with_icc};

/// Shorter side of a thumbnail in pixels: a square-cropped tile stays sharp at 2x scale.
const THUMB_SHORT_SIDE: u32 = 512;
/// An image whose shorter side is within this is served as it is.
const KEEP_SHORT_SIDE: u32 = 768;
const MAX_SOURCE_DIM: u32 = 16_384;
const MAX_DECODE_ALLOC: u64 = 512 * 1024 * 1024;

/// Whether a cached file with this extension can have a thumbnail. GIFs are left to animate.
pub(crate) fn may_thumbnail(ext: &str) -> bool {
    matches!(ext, "jpg" | "jpeg" | "png" | "webp")
}

/// `(bytes, content type)` of a thumbnail, or `None` when the original should be served:
/// already small, animated, or not decodable here.
pub(crate) fn render(input: &[u8]) -> Option<(Vec<u8>, &'static str)> {
    let icc = inspect(input)?;
    let img = decode_upright_limited(input, MAX_SOURCE_DIM, MAX_DECODE_ALLOC, "no thumbnail for this format").ok()?;
    let scale = f64::from(THUMB_SHORT_SIDE) / f64::from(img.width().min(img.height()));
    let side = |px: u32| ((f64::from(px) * scale).round() as u32).max(1);
    let small = img.thumbnail_exact(side(img.width()), side(img.height()));
    let (bytes, ext) = encode_with_icc(&small, icc).ok()?;
    Some((bytes, crate::commands::r2::content_type_for_ext(ext)))
}

/// From the headers alone: `None` to keep the original, else its colour profile, if any.
fn inspect(input: &[u8]) -> Option<Option<Vec<u8>>> {
    let cursor = Cursor::new(input);
    let (dims, icc) = match image::guess_format(input).ok()? {
        image::ImageFormat::Jpeg => {
            let mut d = image::codecs::jpeg::JpegDecoder::new(cursor).ok()?;
            (d.dimensions(), d.icc_profile().ok().flatten())
        }
        image::ImageFormat::Png => {
            let mut d = image::codecs::png::PngDecoder::new(cursor).ok()?;
            if d.is_apng().unwrap_or(true) {
                return None;
            }
            (d.dimensions(), d.icc_profile().ok().flatten())
        }
        image::ImageFormat::WebP => {
            let mut d = image::codecs::webp::WebPDecoder::new(cursor).ok()?;
            if d.has_animation() {
                return None;
            }
            (d.dimensions(), d.icc_profile().ok().flatten())
        }
        _ => return None,
    };
    // The thumbnail is RGB, so a CMYK or grey profile (ICC header, bytes 16..20) no longer fits it.
    let icc = icc.filter(|p| p.get(16..20) == Some(b"RGB ".as_slice()));
    (dims.0.min(dims.1) > KEEP_SHORT_SIDE).then_some(icc)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(w: u32, h: u32) -> Vec<u8> {
        let mut out = Vec::new();
        image::RgbImage::from_fn(w, h, |x, y| image::Rgb([x as u8, y as u8, 7]))
            .write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png)
            .unwrap();
        out
    }

    #[test]
    fn a_large_image_shrinks_to_the_short_side_and_keeps_its_shape() {
        let (bytes, content_type) = render(&png(1600, 1200)).expect("a thumbnail");
        assert_eq!(content_type, "image/jpeg");
        let img = image::load_from_memory(&bytes).unwrap();
        assert_eq!((img.width(), img.height()), (683, 512));
    }

    #[test]
    fn small_and_undecodable_images_are_left_alone() {
        assert!(render(&png(800, 700)).is_none());
        assert!(render(b"not an image").is_none());
        let whole = png(1600, 1200);
        assert!(render(&whole[..whole.len() / 2]).is_none());
        assert!(!may_thumbnail("gif") && !may_thumbnail("mp4"));
    }

    #[test]
    fn transparency_survives() {
        let mut src = Vec::new();
        image::RgbaImage::from_pixel(1000, 1000, image::Rgba([1, 2, 3, 0]))
            .write_to(&mut Cursor::new(&mut src), image::ImageFormat::Png)
            .unwrap();
        assert_eq!(render(&src).expect("a thumbnail").1, "image/png");
    }
}
