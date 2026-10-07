//! Image input pipeline for the `read` tool (contract 181).
//!
//! The pipeline is the SINGLE source for every image-facing decision the
//! tool layer makes: extension triage, magic-byte format probing, the
//! pixel/byte caps, proportional downscale and the JPEG quality ladder.
//! The gate itself (does the MODEL accept images) lives with the caller —
//! it reads `ProviderCapability::input_modalities`, never a vendor name.

use base64::Engine as _;
use shadow_provider::ContentPart;
use std::path::Path;

/// The image extensions that route a `read` to the image branch
/// (contract 181 decision: CC's five-extension set).
const IMAGE_EXTENSIONS: [&str; 5] = ["png", "jpg", "jpeg", "gif", "webp"];

/// Pixel cap per side (CC parity: `IMAGE_MAX_WIDTH`/`IMAGE_MAX_HEIGHT`,
/// apiLimits.ts:42-43).
const MAX_PIXELS_PER_SIDE: u32 = 2000;

/// Raw byte cap before base64 (CC parity: `IMAGE_TARGET_RAW_SIZE` = the
/// 5MB base64 API limit × 3/4, apiLimits.ts:22-29).
pub(crate) const MAX_RAW_BYTES: usize = 3_750_000;

/// The pre-read cap on the SOURCE file (contract 181 revision, three-tier
/// defense): files over this are rejected from their metadata before any
/// read. It sits FAR above the wire cap — the ladder's whole job is inputs
/// larger than [`MAX_RAW_BYTES`] — but bounds the read so a multi-gigabyte
/// file never enters memory just to be downscaled.
pub(crate) const MAX_SOURCE_FILE_BYTES: u64 = 64 * 1024 * 1024;

/// The JPEG re-encode quality ladder (CC parity: imageResizer.ts:241-283).
const JPEG_QUALITY_LADDER: [u8; 4] = [80, 60, 40, 20];

/// The extension of `path`, lowercased without the leading dot.
fn extension(path: &std::path::Path) -> Option<String> {
    path.extension()
        .map(|ext| ext.to_string_lossy().to_ascii_lowercase())
}

/// True when `path`'s extension routes to the image branch.
#[must_use]
pub fn has_image_extension(path: &std::path::Path) -> bool {
    extension(path).is_some_and(|ext| IMAGE_EXTENSIONS.contains(&ext.as_str()))
}

/// The outcome of running an image file through the pipeline.
#[derive(Debug)]
pub(crate) enum ImageOutcome {
    /// The image entered the conversation as content parts (text meta line
    /// first, then the image part).
    Parts(Vec<ContentPart>),
    /// The bytes are not a decodable image matching the probed format.
    NotAnImage(String),
}

/// Runs one image file's bytes through the pipeline.
///
/// Returns [`ImageOutcome::Parts`] on success: a text meta line (CC parity,
/// imageResizer.ts:835-876) plus the base64 image part. Oversize inputs are
/// proportionally downscaled to the pixel cap and, when still over the byte
/// cap, re-encoded through the JPEG quality ladder — never an error
/// (contract 181 decision: silent degradation). The declared media type is
/// the format of the ACTUAL encoded bytes (contract 181 revision: a JPEG
/// source re-encoded through its own codec reports `image/jpeg` even when
/// the quality ladder never ran).
/// Decodes the pixel dimensions of a base64 image WITHOUT a full decode
/// (contract 181 revision): the ctx estimator prices uploaded images at
/// `(w×h)/750`, so the submission path stamps dimensions from the header.
/// `None` when the payload is not a decodable image (the estimator falls
/// back to its constant).
#[must_use]
pub(crate) fn probe_dimensions(base64_data: &str) -> (Option<u32>, Option<u32>) {
    use base64::Engine as _;
    // The dimension fields live in the first bytes of PNG (IHDR at offset
    // 16) and WebP (VP8X at 12..30); JPEG stores them in the SOF marker,
    // which sits BEHIND the EXIF block — and EXIF routinely reaches
    // 1-2 KiB (camera thumbnails). A 4 KiB raw window (5334 base64 chars,
    // padded to a multiple of 4) covers those; the window is a probe
    // prefix, never the payload.
    const PROBE_BASE64_CHARS: usize = 5332;
    let end = PROBE_BASE64_CHARS.min(base64_data.len());
    let head = base64_data
        .get(..end)
        .and_then(|head| base64::engine::general_purpose::STANDARD.decode(head).ok());
    let Some(head) = head else {
        return (None, None);
    };
    match image::ImageReader::new(std::io::Cursor::new(&head)).with_guessed_format() {
        Ok(reader) => match reader.into_dimensions() {
            Ok((width, height)) => (Some(width), Some(height)),
            Err(_) => (None, None),
        },
        Err(_) => (None, None),
    }
}

pub(crate) fn process_image(path: &std::path::Path, bytes: &[u8]) -> ImageOutcome {
    // N9 (batch 4c2, third-party review): the decode ran on the image
    // crate's DEFAULT limits (512 MiB alloc, non-strict) — the pixel cap
    // applied only AFTER full decode. The reader gets explicit limits
    // scaled to this pipeline's own ceiling (the 2000px side cap, with
    // headroom for the pre-downscale resize input), so a declared-size
    // bomb refuses IN the decoder. Review round 2 (C3) precision: the
    // default 512 MiB alloc cap already refused the huge-declaration
    // shapes; the incremental value of the STRICT dimension caps is the
    // band they close — a declaration that FITS the 512 MiB budget yet
    // exceeds 8000 per side (e.g. 8100² grayscale ≈ 65.6 MB) now refuses
    // up front instead of decoding 65M pixels first.
    let mut reader =
        match image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format() {
            Ok(reader) => reader,
            Err(e) => return ImageOutcome::NotAnImage(e.to_string()),
        };
    let mut limits = image::Limits::default();
    // The default 512 MiB alloc backstop stays; the dimension caps are
    // STRICT (a declared-size bomb refuses before allocating).
    limits.max_image_width = Some(MAX_PIXELS_PER_SIDE * 4);
    limits.max_image_height = Some(MAX_PIXELS_PER_SIDE * 4);
    reader.limits(limits);
    let mut decoded = match reader.decode() {
        Ok(decoded) => decoded,
        Err(e) => return ImageOutcome::NotAnImage(e.to_string()),
    };
    let (original_w, original_h) = (decoded.width(), decoded.height());
    if original_w == 0 || original_h == 0 {
        return ImageOutcome::NotAnImage("zero-sized image".to_owned());
    }

    // Proportional downscale when a side exceeds the pixel cap.
    let scale = f64::from(MAX_PIXELS_PER_SIDE) / f64::from(original_w.max(original_h).max(1));
    if scale < 1.0 {
        let new_w = ((f64::from(original_w) * scale).round() as u32).max(1);
        let new_h = ((f64::from(original_h) * scale).round() as u32).max(1);
        decoded = decoded.resize_exact(new_w, new_h, image::imageops::FilterType::Lanczos3);
    }

    // First attempt: keep the source format's encoder (gif/webp normalize to
    // png so the bytes stay self-describing for every adapter).
    let first_format = format_of(bytes);
    let mut media_type = format_media_type(first_format);
    let mut encoded = match encode(&decoded, first_format) {
        Ok(bytes) => bytes,
        Err(reason) => return ImageOutcome::NotAnImage(reason),
    };
    if encoded.len() > MAX_RAW_BYTES {
        // Byte-cap ladder: re-encode as JPEG through descending qualities.
        "image/jpeg".clone_into(&mut media_type);
        for quality in JPEG_QUALITY_LADDER {
            encoded = match encode_jpeg(&decoded, quality) {
                Ok(bytes) => bytes,
                Err(reason) => return ImageOutcome::NotAnImage(reason),
            };
            if encoded.len() <= MAX_RAW_BYTES {
                break;
            }
        }
    }
    if encoded.len() > MAX_RAW_BYTES {
        return ImageOutcome::NotAnImage(format!(
            "image cannot be encoded under the {MAX_RAW_BYTES}-byte cap"
        ));
    }

    let (display_w, display_h) = (decoded.width(), decoded.height());
    let data = base64::engine::general_purpose::STANDARD.encode(&encoded);
    let meta = image_meta_line(path, original_w, original_h, display_w, display_h);
    ImageOutcome::Parts(vec![
        ContentPart::Text { text: meta },
        ContentPart::Image {
            media_type,
            data,
            width: Some(display_w),
            height: Some(display_h),
        },
    ])
}

/// Builds the meta line that rides the Image reference (`[Image: source:
/// <path>, …]`, contract 181). This is the one model-visible string outside
/// the orchestrator sanitize chokepoint — the Image-reference early return
/// keeps it verbatim — so it goes through the trusted-content cleaning face
/// at the construction point instead (2026-09-27 contract-033 revision):
/// invisible characters stripped, angle brackets neutralized, NO
/// external-data boundary (the Image reference is its own carrier envelope,
/// and the source path is a model-authored project path, not untrusted
/// external content). Crate-face visibility stays one notch narrow
/// (`pub(super)`): the only consumers are this module and the sibling
/// tooling tests (review fix F-14).
pub(super) fn image_meta_line(
    path: &Path,
    original_w: u32,
    original_h: u32,
    display_w: u32,
    display_h: u32,
) -> String {
    let raw = if (display_w, display_h) == (original_w, original_h) {
        format!(
            "[Image: source: {}, {original_w}x{original_h}]",
            path.display()
        )
    } else {
        format!(
            "[Image: source: {}, original {original_w}x{original_h}, displayed at {display_w}x{display_h}]",
            path.display()
        )
    };
    // TL-10 keeps construction-point angle-bracket neutralization on this
    // face (the path is model-supplied, no code fragments are legal here):
    // the 2026-10-05 批3b修订 narrowed the SHARED cleaner to escape-family,
    // so the producer-side neutralize rides on top — products carry no
    // angle brackets, the order is safe.
    shadow_sanitize::sanitize_trusted_content_neutralized(&raw)
}

/// The source format implied by magic bytes, for the FIRST encode attempt.
fn format_of(bytes: &[u8]) -> image::ImageFormat {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
        image::ImageFormat::Png
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        image::ImageFormat::Jpeg
    } else {
        // gif/webp and anything else: png output keeps the bytes
        // self-describing after a decode/re-encode cycle.
        image::ImageFormat::Png
    }
}

/// The IANA media type an encoded `format` produces (contract 181 revision:
/// the declaration must match the actual bytes, so it derives from the SAME
/// format constant the encoder consumed).
fn format_media_type(format: image::ImageFormat) -> String {
    match format {
        image::ImageFormat::Jpeg => "image/jpeg".to_owned(),
        _ => "image/png".to_owned(),
    }
}

/// An encoder failure is a "not a valid image" outcome, never empty bytes
/// (contract 181 revision: swallowed encoder errors produced an empty
/// payload that read as a cap failure — the real cause is surfaced instead).
fn encode(decoded: &image::DynamicImage, format: image::ImageFormat) -> Result<Vec<u8>, String> {
    let mut out = std::io::Cursor::new(Vec::new());
    decoded
        .write_to(&mut out, format)
        .map_err(|e| format!("encode failed: {e}"))?;
    Ok(out.into_inner())
}

fn encode_jpeg(decoded: &image::DynamicImage, quality: u8) -> Result<Vec<u8>, String> {
    let mut out = std::io::Cursor::new(Vec::new());
    let encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality);
    decoded
        .clone()
        .write_with_encoder(encoder)
        .map_err(|e| format!("jpeg encode failed: {e}"))?;
    Ok(out.into_inner())
}

#[cfg(test)]
mod tests {
    use super::process_image;

    /// A minimal PNG: signature + IHDR declaring `width`×`height` (no
    /// IDAT — the dimension check fires before any pixel data matters).
    fn png_header(width: u32, height: u32) -> Vec<u8> {
        fn crc32(bytes: &[u8]) -> u32 {
            let mut table = [0_u32; 256];
            for (index, slot) in table.iter_mut().enumerate() {
                let mut c = index as u32;
                for _ in 0..8 {
                    c = if c & 1 != 0 {
                        0xEDB8_8320 ^ (c >> 1)
                    } else {
                        c >> 1
                    };
                }
                *slot = c;
            }
            let mut crc = 0xFFFF_FFFF_u32;
            for byte in bytes {
                crc = table[((crc ^ u32::from(*byte)) & 0xFF) as usize] ^ (crc >> 8);
            }
            crc ^ 0xFFFF_FFFF
        }
        let mut out = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        let mut ihdr = vec![0, 0, 0, 13]; // data length
        ihdr.extend_from_slice(b"IHDR");
        ihdr.extend_from_slice(&width.to_be_bytes());
        ihdr.extend_from_slice(&height.to_be_bytes());
        ihdr.extend_from_slice(&[8, 6, 0, 0, 0]); // 8-bit RGBA
        ihdr.extend_from_slice(&crc32(&ihdr[4..]).to_be_bytes());
        out.extend_from_slice(&ihdr);
        out
    }

    #[test]
    fn test_dimension_bomb_refuses_before_decode() {
        // Batch 4c2 (third-party review N9): the decode ran on the image
        // crate's default limits — a 60000×60000 declaration materialized
        // ~10.8 GB of pixels BEFORE the pixel cap ever ran. The strict
        // dimension caps refuse it in the decoder.
        let bomb = png_header(60_000, 60_000);
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("bomb.png");
        std::fs::write(&path, &bomb).expect("writes");
        let outcome = process_image(&path, &bomb);
        assert!(
            matches!(outcome, super::ImageOutcome::NotAnImage(_)),
            "the dimension bomb refuses at decode: {outcome:?}"
        );
        // Review round 2 (C3): a 60000² header is NOT a discriminating
        // shape — the DEFAULT 512 MiB alloc cap refuses it on the old path
        // too, and a truncated body errors the same way both sides. The
        // discriminating shape is a DECLARED size past the strict
        // dimension caps whose allocation still fits the default budget:
        // 8100² grayscale ≈ 65.6 MB — the OLD path reserved fine and
        // failed later on the truncated body (EOF/pixel-data wording);
        // the NEW path refuses at the dimension limits. The error text
        // tells the two stages apart.
        let bomb = png_header(8_100, 8_100);
        std::fs::write(dir.path().join("bomb.png"), &bomb).expect("writes");
        let outcome = process_image(dir.path().join("bomb.png").as_path(), &bomb);
        let message = match &outcome {
            super::ImageOutcome::NotAnImage(message) => message.clone(),
            other @ super::ImageOutcome::Parts(_) => panic!("the bomb refuses: {other:?}"),
        };
        assert!(
            message.contains("exceeds limit"),
            "the dimension limit refuses BEFORE the truncated body can error \
             (the old default-limits path reserved 65.6 MB fine and failed on \
             EOF/pixel-data wording instead): {message}"
        );
        let small = png_header(64, 64);
        std::fs::write(dir.path().join("small.png"), &small).expect("writes");
        let outcome = process_image(dir.path().join("small.png").as_path(), &small);
        assert!(matches!(outcome, super::ImageOutcome::NotAnImage(_)));
    }
}
