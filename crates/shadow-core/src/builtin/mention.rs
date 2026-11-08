//! Reading the files named by `@` mentions (REQ-SHADOW-054-READ).
//!
//! A mention is folded into the submitted message at submit time, so this face
//! is the ONLY place a path typed with `@` turns into bytes the model sees. It
//! deliberately reuses the `read` tool's decisions instead of restating them:
//!
//! * the path boundary is [`super::checked_path_in_bounds`] — the same sandbox
//!   and permission gate every file tool runs through, so `@` can never reach a
//!   file `read` would refuse;
//! * the text cap is [`SINGLE_RESULT_LIMIT_CHARS`](crate::toolkit::SINGLE_RESULT_LIMIT_CHARS),
//!   the same budget a single tool result may occupy;
//! * sanitization is `sanitize_for_model_context`, the same chokepoint that
//!   wraps `read` output in `<external-data>`;
//! * images go through [`super::image::process_image`], the same extension +
//!   magic-byte + resize + re-encode pipeline `read` uses, so a mention can
//!   never smuggle in an unbounded image the tool would have shrunk.
//!
//! The ONE deliberate difference: a non-regular file is refused instead of
//! read. `read` reads a FIFO on a cancellable thread and lets its deadline
//! collect it; the submit path has no such deadline, so a mention of a FIFO
//! would hang the operator's Enter key forever. Refusing is the only shape that
//! keeps submission synchronous.

use std::io::Read as _;
use std::path::Path;

use shadow_provider::ContentPart;

use super::image::{ImageOutcome, MAX_SOURCE_FILE_BYTES};
use crate::toolkit::{SINGLE_RESULT_LIMIT_CHARS, ToolContext};

/// How many source bytes are read off disk before decoding (REQ-SHADOW-054-
/// BUDGET).
///
/// Four bytes is the widest UTF-8 encoding, so this window always covers the
/// full character budget even for a file written entirely in 4-byte
/// characters, while a multi-gigabyte file is never loaded whole — the file is
/// read once, bounded, and the window's tail is where the budget cuts.
const SOURCE_WINDOW_BYTES: u64 = 4 * SINGLE_RESULT_LIMIT_CHARS as u64;

/// How many entries one directory mention lists (REQ-SHADOW-054-DIRECTORY).
///
/// Same visible cap as the completion menu — the two faces must show the same
/// names, and a menu offering an entry the folded listing omits would make the
/// drill-down lie. The raw bound is the menu's too, so a directory holding a
/// hundred thousand entries costs the same bounded read.
const MENTION_LISTING_LIMITS: super::listing::ListingLimits = super::listing::ListingLimits {
    entries: 100,
    raw: 10_000,
};

/// What one mention read produced.
#[derive(Debug)]
pub enum MentionRead {
    /// A text file, already sanitized and boundary-wrapped.
    Text(MentionText),
    /// A file with no text form; only the size fact is reported.
    Binary {
        /// Total size of the file on disk, in bytes.
        total_bytes: u64,
    },
    /// An image, carrying the already-processed parts `read` would return.
    Image {
        /// The text face: the `[Image: …]` meta line.
        meta: String,
        /// The parts `read` returns (meta text + image), reused verbatim.
        parts: Vec<ContentPart>,
    },
    /// A directory, listed one level deep.
    ///
    /// A directory is a legitimate mention, not a failure: it is what the
    /// completion menu writes into the line when the operator applies a
    /// directory candidate (`@src/`, no trailing space, so the drill-down can
    /// continue), and "which files are in here" is exactly the context the
    /// operator meant to hand over. Refusing it would mean the menu produces a
    /// token the submit face rejects.
    Directory(DirectoryListing),
}

/// One directory level, ready for the model text.
#[derive(Debug)]
pub struct DirectoryListing {
    /// Visible names, sorted, directories carrying a trailing slash — the same
    /// listing the completion menu would show for this directory.
    pub entries: Vec<String>,
    /// Visible entries left out by the cap.
    pub omitted: usize,
}

/// The text face of one mention.
#[derive(Debug)]
pub struct MentionText {
    /// Sanitized, boundary-wrapped body — safe to embed in the model message.
    pub body: String,
    /// True when the file is longer than the character budget.
    pub truncated: bool,
    /// Characters the FILE holds (for a truncated read: at least this many).
    pub original_chars: usize,
    /// Total size of the file on disk, in bytes.
    pub total_bytes: u64,
}

/// Why a mention could not be read.
///
/// Every variant exists because it produces a DIFFERENT operator-facing
/// sentence (REQ-SHADOW-054-BOUND): collapsing them into one `failed` message
/// would make a mistyped path indistinguishable from a sandbox refusal, and the
/// operator cannot act on either.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MentionReadError {
    /// Nothing exists at the path.
    NotFound,
    /// The path names a FIFO / device / socket — refused rather than blocked.
    NotRegularFile,
    /// The path exists but could not be read (permissions, I/O, sandbox).
    Unreadable(String),
    /// The extension says image, the bytes do not.
    NotAnImage(String),
    /// The session's provider does not accept image input.
    ImagesUnsupported,
}

impl std::fmt::Display for MentionReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound => f.write_str("no such file"),
            Self::NotRegularFile => f.write_str(
                "not a regular file (pipe, device or socket); mentions read regular files only",
            ),
            Self::Unreadable(detail) => write!(f, "cannot read: {detail}"),
            Self::NotAnImage(detail) => write!(f, "not a valid image: {detail}"),
            Self::ImagesUnsupported => f.write_str("this model does not accept image input"),
        }
    }
}

/// Reads one mention target (REQ-SHADOW-054-READ/IMAGE).
///
/// `char_budget` bounds how many characters of TEXT may be returned; it is the
/// caller's remaining aggregate budget, already min'd with
/// [`SINGLE_RESULT_LIMIT_CHARS`] when the caller has none left to give. Images
/// are not charged against it — they ride the provider's vision accounting, and
/// the part itself is already bounded by the image pipeline.
///
/// # Errors
///
/// Returns a [`MentionReadError`] carrying the operator-facing reason; see the
/// variant docs for which condition produces which.
pub async fn read_mention(
    ctx: &ToolContext,
    raw: &str,
    char_budget: usize,
) -> Result<MentionRead, MentionReadError> {
    let path = super::checked_path_in_bounds(ctx, raw, "read").map_err(|error| {
        // The sandbox / policy refusal keeps its own sentence: "unreadable"
        // would misreport a deliberate boundary as a permissions accident.
        MentionReadError::Unreadable(error.to_string())
    })?;
    read_mention_path(ctx, &path, char_budget).await
}

/// The path-taking core of [`read_mention`], so tests and the CLI can both
/// drive it without re-deriving the boundary check.
///
/// # Errors
///
/// Same conditions as [`read_mention`].
pub async fn read_mention_path(
    ctx: &ToolContext,
    path: &Path,
    char_budget: usize,
) -> Result<MentionRead, MentionReadError> {
    let metadata = tokio::fs::symlink_metadata(path)
        .await
        .map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => MentionReadError::NotFound,
            _ => MentionReadError::Unreadable(error.to_string()),
        })?;
    // `symlink_metadata` describes the link itself; follow it for the real
    // classification so `@link-to-file` behaves like `@file` (the `read` tool
    // resolves through symlinks too).
    let metadata = if metadata.file_type().is_symlink() {
        tokio::fs::metadata(path)
            .await
            .map_err(|error| match error.kind() {
                std::io::ErrorKind::NotFound => MentionReadError::NotFound,
                _ => MentionReadError::Unreadable(error.to_string()),
            })?
    } else {
        metadata
    };
    if metadata.is_dir() {
        // A directory is a legitimate mention (REQ-SHADOW-054-DIRECTORY): it is
        // what the completion menu itself writes into the line when the operator
        // applies a directory candidate, and its entries are the context the
        // operator meant to hand over. Bounded one level, listed through the
        // SAME rules the menu uses.
        let path_owned = path.to_path_buf();
        let listing = tokio::task::spawn_blocking(move || {
            super::listing::list_entries(&path_owned, MENTION_LISTING_LIMITS)
        })
        .await
        .map_err(|error| MentionReadError::Unreadable(error.to_string()))?
        .map_err(|error| MentionReadError::Unreadable(error.to_string()))?;
        return Ok(MentionRead::Directory(DirectoryListing {
            entries: listing.names,
            omitted: listing.omitted,
        }));
    }
    if !metadata.is_file() {
        // FIFO / char device / block device / socket: refused, never opened.
        return Err(MentionReadError::NotRegularFile);
    }
    if super::image::has_image_extension(path) {
        return read_image(ctx, path, metadata.len()).await;
    }
    read_text(ctx, path, metadata.len(), char_budget).await
}

/// The image branch: identical to `read`'s image handling, minus the
/// offset/limit arguments a mention has no way to pass.
async fn read_image(
    ctx: &ToolContext,
    path: &Path,
    total_bytes: u64,
) -> Result<MentionRead, MentionReadError> {
    if !ctx.accepts_images() {
        return Err(MentionReadError::ImagesUnsupported);
    }
    if total_bytes > MAX_SOURCE_FILE_BYTES {
        return Err(MentionReadError::Unreadable(format!(
            "{total_bytes} bytes, above the {MAX_SOURCE_FILE_BYTES}-byte image source cap"
        )));
    }
    // Contract 225: a successful image read lands a ledger entry, or an
    // existing image file could never pass the write gate (the model re-reads,
    // the image branch returns early, the gate stays shut).
    let observed = ctx.read_state().map(|tracker| tracker.observe_mtime(path));
    let tracker = ctx.read_state().cloned();
    let path_owned = path.to_path_buf();
    let bytes = tokio::fs::read(path)
        .await
        .map_err(|error| MentionReadError::Unreadable(error.to_string()))?;
    let outcome = tokio::task::spawn_blocking(move || {
        let outcome = super::image::process_image(&path_owned, &bytes);
        if let (Some(tracker), ImageOutcome::Parts(_)) = (&tracker, &outcome) {
            tracker.record_read_bytes(&path_owned, &bytes, observed.unwrap_or_default());
        }
        outcome
    })
    .await
    .map_err(|error| MentionReadError::Unreadable(error.to_string()))?;
    match outcome {
        ImageOutcome::Parts(parts) => {
            let meta = parts
                .iter()
                .filter_map(ContentPart::as_text)
                .collect::<Vec<_>>()
                .join("\n");
            Ok(MentionRead::Image { meta, parts })
        }
        ImageOutcome::NotAnImage(reason) => Err(MentionReadError::NotAnImage(reason)),
    }
}

/// The text branch: a bounded window read, decoded on a char boundary, then
/// capped at `char_budget` characters.
async fn read_text(
    ctx: &ToolContext,
    path: &Path,
    total_bytes: u64,
    char_budget: usize,
) -> Result<MentionRead, MentionReadError> {
    let window = total_bytes.min(SOURCE_WINDOW_BYTES);
    // Contract 225: the mtime is captured BEFORE the content read. A post-read
    // stat could bind a NEWER mtime to the OLDER content, and the dedup face
    // compares mtime — the model would then be told a changed file is
    // unchanged. The image branch captures it before its read too.
    let observed = ctx.read_state().map(|tracker| tracker.observe_mtime(path));
    let path_owned = path.to_path_buf();
    let bytes = tokio::task::spawn_blocking(move || read_prefix(&path_owned, window))
        .await
        .map_err(|error| MentionReadError::Unreadable(error.to_string()))?
        .map_err(|error| MentionReadError::Unreadable(error.to_string()))?;
    let Some(prefix) = decode_text_prefix(&bytes) else {
        // Not valid UTF-8 in the window: the byte-count fact, same answer the
        // `read` tool gives for a binary file.
        //
        // Only a COMPLETE observation may enter the ledger: `record_read_bytes`
        // stores a full-window entry, so hashing a window as the whole file
        // would keep the write gate refusing that file forever.
        if bytes.len() as u64 == total_bytes
            && let Some(tracker) = ctx.read_state()
        {
            tracker.record_read_bytes(path, &bytes, observed.unwrap_or_default());
        }
        return Ok(MentionRead::Binary { total_bytes });
    };
    let original_chars = prefix.chars().count();
    let budget = char_budget.min(SINGLE_RESULT_LIMIT_CHARS);
    // Two independent reasons to truncate: the on-disk file is longer than the
    // window we read, or the window holds more characters than the budget.
    let truncated = bytes.len() as u64 != total_bytes || original_chars > budget;
    let body_text: &str = if original_chars > budget {
        // `char_indices` walks boundaries, so the cut can never split a
        // character (a byte cut would produce invalid UTF-8 for the provider).
        let cut = prefix
            .char_indices()
            .nth(budget)
            .map_or(prefix.len(), |(offset, _)| offset);
        &prefix[..cut]
    } else {
        prefix
    };
    // Contract 225: the freshness ledger records the content as read, so a
    // later explicit `read` of an unchanged file answers with the short reply
    // instead of a second copy, and the write gate sees the file as observed.
    //
    // Only a COMPLETE body may be recorded. A truncated body is a prefix, and
    // a full-window entry would make a later `read` answer "File unchanged"
    // (same mtime and window) while the model holds only the head, and the
    // write gate — which compares the FULL disk hash — would refuse the file
    // forever with no way to refresh it.
    if !truncated && let Some(tracker) = ctx.read_state() {
        tracker.record_read_observed(path, body_text, None, None, observed.unwrap_or_default());
    }
    Ok(MentionRead::Text(MentionText {
        body: shadow_sanitize::sanitize_for_model_context(body_text),
        truncated,
        original_chars,
        total_bytes,
    }))
}

/// Reads at most `limit` bytes from the head of `path`.
fn read_prefix(path: &Path, limit: u64) -> std::io::Result<Vec<u8>> {
    let file = std::fs::File::open(path)?;
    let mut out = Vec::with_capacity(usize::try_from(limit.min(64 * 1024)).unwrap_or(0));
    file.take(limit).read_to_end(&mut out)?;
    Ok(out)
}

/// Decodes the longest valid UTF-8 prefix of `bytes`, or `None` when the bytes
/// are not text.
///
/// Two things make a window non-text:
///
/// * a NUL byte. UTF-8 permits `0x00` (`"\0"` is a legal Rust string), so
///   UTF-8 validity alone would classify a compiled binary as text and hand the
///   model a control-character-mangled blob. A NUL in the head of a file is the
///   same binary signal git uses, and unlike the `read` tool a mention has no
///   `offset`/`limit` recovery path — whatever this returns is what the model
///   sees, so the honest answer (a byte count) is the only useful one.
/// * an invalid sequence. An error whose `error_len()` is `None` is an
///   INCOMPLETE character at the very end — that is a window cut, not a binary
///   file, so the prefix up to `valid_up_to` is kept.
fn decode_text_prefix(bytes: &[u8]) -> Option<&str> {
    if bytes.contains(&0) {
        return None;
    }
    match std::str::from_utf8(bytes) {
        Ok(text) => Some(text),
        Err(error) if error.error_len().is_none() => {
            std::str::from_utf8(&bytes[..error.valid_up_to()]).ok()
        }
        Err(_) => None,
    }
}

/// Checks that `SINGLE_RESULT_LIMIT_CHARS` still fits the source window; a
/// future budget bump that outgrows the window would silently truncate every
/// mention one char short.
const _: () = assert!(SOURCE_WINDOW_BYTES >= SINGLE_RESULT_LIMIT_CHARS as u64);

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir() -> (std::path::PathBuf, crate::agent::testutil::TempDirGuard) {
        let guard = crate::agent::testutil::TempDirGuard::new();
        (guard.path().to_path_buf(), guard)
    }

    fn context(dir: &Path) -> ToolContext {
        ToolContext::new(dir.to_path_buf(), std::env::temp_dir())
    }

    #[tokio::test]
    async fn test_mention_text_is_sanitized_and_wrapped() {
        // The body goes through the SAME sanitize chokepoint as a tool result
        // (REQ-SHADOW-054-READ), so the model always sees external content
        // inside the `<external-data>` envelope — a mention must not become the
        // one unwrapped path into the context.
        let (dir, _guard) = temp_dir();
        std::fs::write(dir.join("a.rs"), "fn main() {}\n").expect("writes");
        let read = read_mention_path(&context(&dir), &dir.join("a.rs"), 50_000)
            .await
            .expect("text reads");
        let MentionRead::Text(text) = read else {
            panic!("a .rs file is text: {read:?}");
        };
        assert!(text.body.contains("fn main()"), "{}", text.body);
        assert!(
            text.body.contains(shadow_protocol::EXTERNAL_DATA_BOUNDARY),
            "the envelope wraps the body: {}",
            text.body
        );
        assert!(!text.truncated);
        assert_eq!(text.total_bytes, 13);
    }

    #[tokio::test]
    async fn test_mention_text_caps_at_single_result_budget() {
        // REQ-SHADOW-054-BUDGET: one mention may never occupy more than the
        // single-tool-result budget, or a single `@` would blow past what a
        // whole tool result is allowed to add.
        let (dir, _guard) = temp_dir();
        let body = "x".repeat(SINGLE_RESULT_LIMIT_CHARS + 5_000);
        std::fs::write(dir.join("big.txt"), &body).expect("writes");
        let read = read_mention_path(&context(&dir), &dir.join("big.txt"), usize::MAX)
            .await
            .expect("text reads");
        let MentionRead::Text(text) = read else {
            panic!("a .txt file is text: {read:?}");
        };
        assert!(text.truncated, "the budget cut is reported");
        assert_eq!(text.original_chars, SINGLE_RESULT_LIMIT_CHARS + 5_000);
        // The envelope marker `<external-data>` itself contains an `x`; strip it
        // before counting so the assertion measures the PAYLOAD budget.
        let payload = text
            .body
            .replace(shadow_protocol::EXTERNAL_DATA_BOUNDARY, "");
        assert_eq!(payload.matches('x').count(), SINGLE_RESULT_LIMIT_CHARS);
    }

    #[tokio::test]
    async fn test_mention_truncated_read_does_not_poison_the_dedup_ledger() {
        // Contract 225: the freshness ledger exists so a later `read` can
        // short-reply. Recording a TRUNCATED body as a full-window observation
        // would make that short reply lie — the model holds only the head —
        // and the write gate compares the whole disk hash, so it would refuse
        // the file forever. A truncated read therefore records nothing.
        let (dir, _guard) = temp_dir();
        let path = dir.join("big.txt");
        let body = "x".repeat(SINGLE_RESULT_LIMIT_CHARS + 5_000);
        std::fs::write(&path, &body).expect("writes");
        let tracker = crate::toolkit::read_state::ReadStateTracker::new_shared();
        let ctx = context(&dir).with_read_state(std::sync::Arc::clone(&tracker));
        let read = read_mention_path(&ctx, &path, usize::MAX)
            .await
            .expect("text reads");
        assert!(matches!(read, MentionRead::Text(ref text) if text.truncated));
        assert!(
            !tracker.unchanged_since_last_read(&path, None, None),
            "a truncated body must not register as a full observation"
        );
    }

    #[tokio::test]
    async fn test_mention_full_read_registers_the_ledger() {
        // The other half of the rule: a COMPLETE read must still register, or
        // the write gate would demand a second read of every mentioned file.
        let (dir, _guard) = temp_dir();
        let path = dir.join("small.txt");
        std::fs::write(&path, "hello").expect("writes");
        let tracker = crate::toolkit::read_state::ReadStateTracker::new_shared();
        let ctx = context(&dir).with_read_state(std::sync::Arc::clone(&tracker));
        let read = read_mention_path(&ctx, &path, usize::MAX)
            .await
            .expect("text reads");
        assert!(matches!(read, MentionRead::Text(ref text) if !text.truncated));
        assert!(
            tracker.unchanged_since_last_read(&path, None, None),
            "a complete body registers as a full observation"
        );
    }

    #[tokio::test]
    async fn test_mention_truncates_on_a_char_boundary() {
        // A CJK file makes every character 3 bytes: a byte-based cut would land
        // mid-character and produce invalid UTF-8 on the wire. The budget must
        // be counted in characters.
        let (dir, _guard) = temp_dir();
        let budget = 10;
        let body = "文".repeat(budget + 5);
        std::fs::write(dir.join("cjk.txt"), &body).expect("writes");
        let read = read_mention_path(&context(&dir), &dir.join("cjk.txt"), budget)
            .await
            .expect("text reads");
        let MentionRead::Text(text) = read else {
            panic!("a .txt file is text: {read:?}");
        };
        assert!(text.truncated);
        assert_eq!(text.body.matches('文').count(), budget);
        // And the string is valid UTF-8 by construction (a split would have
        // panicked at the slice above).
        assert!(text.body.is_char_boundary(text.body.len()));
    }

    #[tokio::test]
    async fn test_mention_binary_reports_byte_count_only() {
        // REQ-SHADOW-054-BOUND: a binary file contributes a size fact, never
        // its bytes — the same answer `read` gives for invalid UTF-8, so the
        // two faces agree.
        let (dir, _guard) = temp_dir();
        std::fs::write(dir.join("a.bin"), b"\x00\x01\x02payload").expect("writes");
        let read = read_mention_path(&context(&dir), &dir.join("a.bin"), 50_000)
            .await
            .expect("binary reads as a fact");
        let MentionRead::Binary { total_bytes } = read else {
            panic!("a NUL-bearing file is binary: {read:?}");
        };
        assert_eq!(total_bytes, 10);
    }

    #[tokio::test]
    async fn test_mention_image_returns_image_part() {
        // REQ-SHADOW-054-IMAGE: an image mention rides the SAME pipeline the
        // `read` tool uses, so it arrives as an image part with a meta line and
        // never as inline base64 in the text face.
        let (dir, _guard) = temp_dir();
        let path = dir.join("logo.png");
        image::DynamicImage::new_rgb8(8, 8)
            .save_with_format(&path, image::ImageFormat::Png)
            .expect("png encodes");
        let ctx = context(&dir).with_accepts_images(true);
        let read = read_mention_path(&ctx, &path, 50_000)
            .await
            .expect("image reads");
        let MentionRead::Image { meta, parts } = read else {
            panic!("a .png is an image: {read:?}");
        };
        assert!(meta.contains("[Image:"), "{meta}");
        assert!(!meta.contains("iVBOR"), "no base64 in the text face");
        assert!(
            parts.iter().any(|part| part.as_image().is_some()),
            "an image part is present"
        );
    }

    #[tokio::test]
    async fn test_mention_image_rejected_on_text_only_model() {
        // REQ-SHADOW-054-IMAGE: a text-only provider rejects the image up
        // front. Silently inlining "not an image" or dropping it would lie
        // about what the model received.
        let (dir, _guard) = temp_dir();
        let path = dir.join("logo.png");
        image::DynamicImage::new_rgb8(8, 8)
            .save_with_format(&path, image::ImageFormat::Png)
            .expect("png encodes");
        let error = read_mention_path(&context(&dir), &path, 50_000)
            .await
            .expect_err("a text-only session refuses images");
        assert_eq!(error, MentionReadError::ImagesUnsupported);
    }

    #[tokio::test]
    async fn test_mention_image_with_bad_magic_is_not_an_image() {
        // The extension routes the image branch; the MAGIC BYTES decide. A
        // `.png` holding text must not be shipped as an image part.
        let (dir, _guard) = temp_dir();
        let path = dir.join("fake.png");
        std::fs::write(&path, "not really a png").expect("writes");
        let ctx = context(&dir).with_accepts_images(true);
        let error = read_mention_path(&ctx, &path, 50_000)
            .await
            .expect_err("bad magic is refused");
        assert!(
            matches!(error, MentionReadError::NotAnImage(_)),
            "{error:?}"
        );
    }

    #[tokio::test]
    async fn test_mention_directory_lists_one_level() {
        // REQ-SHADOW-054-DIRECTORY: a directory mention is a legitimate
        // mention, not a failure. It is what the completion menu writes when
        // the operator applies a directory candidate, so rejecting it would
        // mean the menu produces a token the submit face refuses.
        //
        // The listing must match the menu's rules exactly: noise dropped,
        // sorted, directories carrying a trailing slash, one level only.
        let (dir, _guard) = temp_dir();
        std::fs::create_dir_all(dir.join("sub/nested")).expect("creates dirs");
        std::fs::write(dir.join("sub/a.rs"), b"x").expect("writes");
        std::fs::write(dir.join("sub/.hidden"), b"x").expect("writes");
        std::fs::create_dir_all(dir.join("sub/target")).expect("creates dirs");
        let read = read_mention_path(&context(&dir), &dir.join("sub"), 50_000)
            .await
            .expect("a directory lists");
        let MentionRead::Directory(listing) = read else {
            panic!("a directory must list, not fail: {read:?}");
        };
        assert_eq!(
            listing.entries,
            vec!["a.rs".to_owned(), "nested/".to_owned()]
        );
        assert_eq!(listing.omitted, 0);
    }

    #[tokio::test]
    async fn test_mention_directory_reports_omitted_entries() {
        // The cap is a fact the message has to carry: silently truncating a
        // listing would let the operator believe the model saw everything.
        let (dir, _guard) = temp_dir();
        std::fs::create_dir_all(dir.join("big")).expect("creates dirs");
        for index in 0..(MENTION_LISTING_LIMITS.entries + 5) {
            std::fs::write(dir.join("big").join(format!("f{index:04}.txt")), b"x").expect("writes");
        }
        let read = read_mention_path(&context(&dir), &dir.join("big"), 50_000)
            .await
            .expect("a directory lists");
        let MentionRead::Directory(listing) = read else {
            panic!("a directory must list: {read:?}");
        };
        assert_eq!(listing.entries.len(), MENTION_LISTING_LIMITS.entries);
        assert_eq!(listing.omitted, 5);
    }

    #[tokio::test]
    async fn test_mention_missing_path_is_rejected() {
        let (dir, _guard) = temp_dir();
        let error = read_mention_path(&context(&dir), &dir.join("nope.rs"), 50_000)
            .await
            .expect_err("a missing path is refused");
        assert_eq!(error, MentionReadError::NotFound);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn test_mention_special_file_is_refused_not_blocked() {
        // The load-bearing difference from `read` (REQ-SHADOW-054-READ): the
        // submit path has no deadline, so opening a FIFO would hang Enter
        // forever. The refusal happens on the type test, before any open.
        let (dir, _guard) = temp_dir();
        let fifo = dir.join("pipe");
        let name = std::ffi::CString::new(fifo.to_string_lossy().as_bytes()).expect("no NUL");
        // SAFETY: mkfifo takes a valid C string and a mode; the path lives in
        // `fifo` for the whole call, and the return value is checked below.
        let created = unsafe { libc::mkfifo(name.as_ptr(), 0o600) };
        assert_eq!(created, 0, "mkfifo failed");
        // A 1 s timeout proves the refusal does not block: a blocking open
        // would never return.
        let read = tokio::time::timeout(
            std::time::Duration::from_secs(1),
            read_mention_path(&context(&dir), &fifo, 50_000),
        )
        .await
        .expect("the refusal must not block on the FIFO");
        assert_eq!(read.expect_err("refused"), MentionReadError::NotRegularFile);
    }
}
