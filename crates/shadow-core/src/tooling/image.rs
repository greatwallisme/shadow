//! Image input pipeline for the `read` tool (contract 181).
//!
//! The pipeline is the SINGLE source for every image-facing decision the
//! tool layer makes: extension triage, magic-byte format probing, the
//! pixel/byte caps, proportional downscale and the JPEG quality ladder.
//! The gate itself (does the MODEL accept images) lives with the caller —
//! it reads `ProviderCapability::input_modalities`, never a vendor name.

use base64::Engine as _;
use shadow_provider::ContentPart;

/// The image extensions that route a `read` to the image branch
/// (contract 181 decision: CC's five-extension set).
const IMAGE_EXTENSIONS: [&str; 5] = ["png", "jpg", "jpeg", "gif", "webp"];

/// Pixel cap per side (CC parity: `IMAGE_MAX_WIDTH`/`IMAGE_MAX_HEIGHT`,
/// apiLimits.ts:42-43).
const MAX_PIXELS_PER_SIDE: u32 = 2000;

/// Raw byte cap before base64 (CC parity: `IMAGE_TARGET_RAW_SIZE` = the
/// 5MB base64 API limit × 3/4, apiLimits.ts:22-29).
pub(crate) const MAX_RAW_BYTES: usize = 3_750_000;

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
/// (contract 181 decision: silent degradation).
pub(crate) fn process_image(path: &std::path::Path, bytes: &[u8]) -> ImageOutcome {
    let mut decoded = match image::load_from_memory(bytes) {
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
    let mut quality_note = String::new();
    let mut encoded = encode(&decoded, format_of(bytes));
    if encoded.len() > MAX_RAW_BYTES {
        // Byte-cap ladder: re-encode as JPEG through descending qualities.
        for quality in JPEG_QUALITY_LADDER {
            encoded = encode_jpeg(&decoded, quality);
            if encoded.len() <= MAX_RAW_BYTES {
                quality_note = format!("jpeg q{quality}");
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
    let media_type = if quality_note.is_empty() {
        "image/png".to_owned()
    } else {
        "image/jpeg".to_owned()
    };
    let data = base64::engine::general_purpose::STANDARD.encode(&encoded);
    let meta = if (display_w, display_h) == (original_w, original_h) {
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
    ImageOutcome::Parts(vec![
        ContentPart::Text { text: meta },
        ContentPart::Image { media_type, data },
    ])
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

fn encode(decoded: &image::DynamicImage, format: image::ImageFormat) -> Vec<u8> {
    let mut out = std::io::Cursor::new(Vec::new());
    let _ = decoded.write_to(&mut out, format);
    out.into_inner()
}

fn encode_jpeg(decoded: &image::DynamicImage, quality: u8) -> Vec<u8> {
    let mut out = std::io::Cursor::new(Vec::new());
    let encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality);
    let _ = decoded.clone().write_with_encoder(encoder);
    out.into_inner()
}
