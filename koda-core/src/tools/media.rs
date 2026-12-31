//! Images Koda sends the model from files: what Read returns for an image,
//! and what an `@` mention of one sends. As Claude Code's Read, a large
//! image is scaled down and recompressed to fit the model's limits, and a
//! file over [`MAX_IMAGE_FILE_BYTES`] is refused.
//!
//! The limits are Anthropic's: images are best at most [`MAX_EDGE`] pixels
//! on the long edge (larger ones it scales down itself, so the extra pixels
//! only cost upload), and at most 5 MB each, which [`MAX_IMAGE_BYTES`] keeps
//! under once base64-encoded.

use std::io::Cursor;

use anyhow::Context as _;
use base64::Engine;
use image::metadata::Orientation;
use image::{DynamicImage, GenericImageView, ImageDecoder, ImageFormat, ImageReader};

use crate::providers::ImageData;

/// The longest edge an image keeps.
pub const MAX_EDGE: u32 = 1568;

/// The most bytes an image may have before it is recompressed: 5 MB once
/// base64-encoded (4/3 larger).
pub const MAX_IMAGE_BYTES: usize = 3_750_000;

/// The largest image file Read takes, as Claude Code's.
pub const MAX_IMAGE_FILE_BYTES: u64 = 128 * 1024 * 1024;

/// An image ready to send, and what it is, for the tool's text.
#[derive(Debug, Clone)]
pub struct PreparedImage {
    /// The image as sent.
    pub image: ImageData,
    /// Its size as sent, and as the file had it when that differs, such as
    /// "1568×980, scaled from 3136×1960".
    pub description: String,
}

/// `bytes` (an image of `media_type`) as sent: unchanged when it is within
/// the limits, else scaled to [`MAX_EDGE`] and recompressed, as PNG or, if
/// that is still too large, JPEG. A photo with a note that says how to turn
/// it, as a phone's has, is turned first: the new file has no such note.
pub fn prepare_image(bytes: Vec<u8>, media_type: &str) -> anyhow::Result<PreparedImage> {
    let reader = ImageReader::new(Cursor::new(&bytes)).with_guessed_format()?;
    let (width, height) = reader.into_dimensions()?;
    if width.max(height) <= MAX_EDGE && bytes.len() <= MAX_IMAGE_BYTES {
        return Ok(PreparedImage {
            image: encoded(media_type, &bytes),
            description: format!("{width}×{height}"),
        });
    }
    let mut decoder = ImageReader::new(Cursor::new(&bytes))
        .with_guessed_format()?
        .into_decoder()?;
    // A note that can't be read is no reason to refuse the photo.
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut decoded = DynamicImage::from_decoder(decoder)?;
    decoded.apply_orientation(orientation);
    let (width, height) = decoded.dimensions();
    let scaled = if width.max(height) > MAX_EDGE {
        decoded.resize(MAX_EDGE, MAX_EDGE, image::imageops::FilterType::Triangle)
    } else {
        decoded
    };
    let (w, h) = scaled.dimensions();
    let mut png = Cursor::new(Vec::new());
    scaled.write_to(&mut png, ImageFormat::Png)?;
    let (media_type, out) = if png.get_ref().len() <= MAX_IMAGE_BYTES {
        ("image/png", png.into_inner())
    } else {
        let mut jpeg = Cursor::new(Vec::new());
        let encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 85);
        scaled.to_rgb8().write_with_encoder(encoder)?;
        ("image/jpeg", jpeg.into_inner())
    };
    let description = if (w, h) == (width, height) {
        format!("{w}×{h}, recompressed")
    } else {
        format!("{w}×{h}, scaled from {width}×{height}")
    };
    Ok(PreparedImage {
        image: encoded(media_type, &out),
        description,
    })
}

/// An MCP server's images as sent, each within the limits as Read's are, and
/// how many couldn't be read and are left out.
pub fn prepare_mcp_images(images: Vec<(String, String)>) -> (Vec<ImageData>, usize) {
    let given = images.len();
    let ready: Vec<ImageData> = images
        .into_iter()
        .filter_map(|(media_type, base64)| {
            base64::engine::general_purpose::STANDARD
                .decode(&base64)
                .map_err(anyhow::Error::from)
                .and_then(|bytes| {
                    // By the bytes, as for Read: a provider refuses a request
                    // for a type that isn't the image's, and each one after it.
                    let kind = super::file_tools::image_media_type(&bytes).with_context(|| {
                        format!("{media_type} isn't a PNG, JPEG, GIF or WebP image")
                    })?;
                    prepare_image(bytes, kind)
                })
                .inspect_err(|e| tracing::warn!("an MCP server's image can't be read: {e:#}"))
                .ok()
        })
        .map(|prepared| prepared.image)
        .collect();
    let unread = given - ready.len();
    (ready, unread)
}

/// [`prepare_mcp_images`], with a note for the model about those left out.
pub fn mcp_images(images: Vec<(String, String)>) -> (Vec<ImageData>, String) {
    let (ready, unread) = prepare_mcp_images(images);
    let note = match unread {
        0 => String::new(),
        n => format!("\n[{n} image(s) couldn't be read and were left out]"),
    };
    (ready, note)
}

fn encoded(media_type: &str, bytes: &[u8]) -> ImageData {
    ImageData {
        media_type: media_type.to_string(),
        base64: base64::engine::general_purpose::STANDARD.encode(bytes),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(width: u32, height: u32) -> Vec<u8> {
        let image = image::RgbImage::from_pixel(width, height, image::Rgb([220, 20, 20]));
        let mut out = Cursor::new(Vec::new());
        image.write_to(&mut out, ImageFormat::Png).unwrap();
        out.into_inner()
    }

    fn sent_dimensions(prepared: &PreparedImage) -> (u32, u32) {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(&prepared.image.base64)
            .unwrap();
        image::load_from_memory(&bytes).unwrap().dimensions()
    }

    #[test]
    fn a_small_image_is_sent_as_it_is() {
        let bytes = png(40, 30);
        let prepared = prepare_image(bytes.clone(), "image/png").unwrap();
        assert_eq!(prepared.description, "40×30");
        assert_eq!(
            prepared.image.base64,
            base64::engine::general_purpose::STANDARD.encode(bytes)
        );
    }

    #[test]
    fn a_large_image_is_scaled_to_the_long_edge() {
        let prepared = prepare_image(png(3136, 1960), "image/png").unwrap();
        assert_eq!(sent_dimensions(&prepared), (MAX_EDGE, 980));
        assert_eq!(prepared.description, "1568×980, scaled from 3136×1960");
        assert_eq!(prepared.image.media_type, "image/png");
    }

    /// A photo as a phone stores it: `width`×`height`, left half red and right
    /// half blue, with `orientation` in its EXIF data.
    fn photo(width: u32, height: u32, orientation: u8) -> Vec<u8> {
        let image = image::RgbImage::from_fn(width, height, |x, _| {
            if x < width / 2 {
                image::Rgb([220, 20, 20])
            } else {
                image::Rgb([20, 20, 220])
            }
        });
        // A big-endian TIFF with one entry: Orientation (0x0112), one SHORT.
        let exif = [
            b"MM\0\x2a\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0".as_slice(),
            &[orientation],
            &[0; 6],
        ]
        .concat();
        let mut out = Cursor::new(Vec::new());
        let mut encoder = image::codecs::jpeg::JpegEncoder::new(&mut out);
        image::ImageEncoder::set_exif_metadata(&mut encoder, exif).unwrap();
        image.write_with_encoder(encoder).unwrap();
        out.into_inner()
    }

    #[test]
    fn a_large_photo_is_turned_upright() {
        // 6: turn it by 90° clockwise, so its left half ends up on top.
        let prepared = prepare_image(photo(1960, 1225, 6), "image/jpeg").unwrap();
        assert_eq!(prepared.description, "980×1568, scaled from 1225×1960");
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(&prepared.image.base64)
            .unwrap();
        let sent = image::load_from_memory(&bytes).unwrap().to_rgb8();
        assert_eq!(sent.dimensions(), (980, MAX_EDGE));
        let (top, bottom) = (sent.get_pixel(490, 100), sent.get_pixel(490, 1468));
        assert!(top[0] > 180 && top[2] < 60, "{top:?}");
        assert!(bottom[2] > 180 && bottom[0] < 60, "{bottom:?}");

        // 1: upright as it is.
        let prepared = prepare_image(photo(1960, 1225, 1), "image/jpeg").unwrap();
        assert_eq!(prepared.description, "1568×980, scaled from 1960×1225");
    }

    #[test]
    fn a_small_photo_keeps_its_note() {
        let bytes = photo(40, 30, 6);
        let prepared = prepare_image(bytes.clone(), "image/jpeg").unwrap();
        assert_eq!(prepared.image.base64, encoded("", &bytes).base64);
    }

    #[test]
    fn something_that_isnt_an_image_is_an_error() {
        assert!(prepare_image(b"\x89PNG\r\n\x1a\nnot really".to_vec(), "image/png").is_err());
    }

    #[test]
    fn an_mcp_image_is_scaled_and_one_that_cant_be_read_is_left_out() {
        let sent = |bytes: &[u8]| ("image/png".to_string(), encoded("", bytes).base64);
        let (ready, unread) =
            prepare_mcp_images(vec![sent(&png(3136, 1960)), sent(b"not an image")]);
        let [image] = &ready[..] else {
            panic!("{} images", ready.len());
        };
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(&image.base64)
            .unwrap();
        let size = image::load_from_memory(&bytes).unwrap();
        assert_eq!((size.width(), size.height()), (1568, 980));
        assert_eq!(unread, 1);
    }

    /// A provider refuses a type that isn't the image's, in this request and in
    /// each one after it.
    #[test]
    fn an_mcp_image_has_the_type_its_bytes_say() {
        for said in ["image/jpeg", "image/jpg", "application/octet-stream", ""] {
            let sent = (said.to_string(), encoded("", &png(4, 3)).base64);
            let (ready, note) = mcp_images(vec![sent]);
            assert_eq!(ready[0].media_type, "image/png", "{said}");
            assert_eq!(note, "");
        }
        // One that no provider takes.
        let mut bmp = Cursor::new(Vec::new());
        let image = image::RgbImage::new(4, 3);
        if image.write_to(&mut bmp, ImageFormat::Bmp).is_ok() {
            let sent = ("image/png".to_string(), encoded("", bmp.get_ref()).base64);
            let (ready, note) = mcp_images(vec![sent]);
            assert_eq!((ready.len(), note.contains("1 image(s)")), (0, true));
        }
    }
}
