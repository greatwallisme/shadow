//! Cross-platform `file://` URL construction and decoding — the single
//! source both shadow-core (tool results, spill paths, checkpoint restore)
//! and shadow-lsp (rootUri, didOpen URIs, display paths) consume. Two
//! hand-rolled formulas drifting apart was a review finding (contract 202/203
//! 评审 B2/B3): every `file://` face routes through here.

use std::borrow::Cow;
use std::path::Path;

/// Renders an absolute `file://` URL for a path on any platform.
///
/// Windows drive letters become `/C:/...` and Windows separators are
/// normalized to `/`, so the URL is valid on linux, macOS and windows alike.
/// The separator normalization is WINDOWS-ONLY: on POSIX a `\` is an
/// ordinary filename character (a file literally named `a\b.txt` is legal),
/// so rewriting it would render a URL pointing at a different, nonexistent
/// path. Spaces and the URL-significant characters (`#`, `%`, `?`) are
/// percent-encoded — a `#` in a workspace path would otherwise truncate the
/// URI into a fragment and hand the server a wrong root. Control characters
/// and the always-unsafe `|`/`"` are encoded too, so the emitted URI is
/// parseable by third parties (LSP servers) that reject raw CTLs.
#[must_use]
pub fn file_url(path: &Path) -> String {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| std::path::PathBuf::from("."))
            .join(path)
    };
    // Windows-only separator normalization: on POSIX `\` is a legal filename
    // byte and must survive verbatim (the round trip re-reads it as the same
    // path).
    #[cfg(windows)]
    let mut raw = abs.to_string_lossy().replace('\\', "/");
    #[cfg(not(windows))]
    let mut raw = abs.to_string_lossy().into_owned();
    if !raw.starts_with('/') {
        raw.insert(0, '/');
    }
    let mut encoded = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            ' ' => encoded.push_str("%20"),
            '#' => encoded.push_str("%23"),
            '%' => encoded.push_str("%25"),
            '?' => encoded.push_str("%3F"),
            '|' => encoded.push_str("%7C"),
            '"' => encoded.push_str("%22"),
            c if c.is_control() => {
                let _ = std::fmt::Write::write_fmt(&mut encoded, format_args!("%{:02X}", c as u32));
            }
            c => encoded.push(c),
        }
    }
    format!("file://{encoded}")
}

/// The inverse of [`file_url`]: strips the scheme, restores the Windows
/// drive form (`/C:/...` → `C:/...`) and percent-decodes (`%20` → space).
/// Without the decode half, a server-returned `my%20docs` URI would be
/// compared literally against filesystem paths and never match. A non
/// `file://` input is returned unchanged, borrowed where no decoding is
/// needed.
#[must_use]
pub fn file_path(url: &str) -> Cow<'_, str> {
    let body = url.strip_prefix("file://").unwrap_or(url);
    // Windows drive form produced by `file_url`: "/C:/..." → "C:/...".
    let bytes = body.as_bytes();
    let body = if bytes.len() >= 3
        && bytes[0] == b'/'
        && bytes[1].is_ascii_alphabetic()
        && bytes[2] == b':'
    {
        &body[1..]
    } else {
        body
    };
    if !body.contains('%') {
        return Cow::Borrowed(body);
    }
    let mut decoded: Vec<u8> = Vec::with_capacity(body.len());
    let raw = body.as_bytes();
    let mut i = 0;
    while i < raw.len() {
        if raw[i] == b'%'
            && i + 3 <= raw.len()
            && raw[i + 1].is_ascii_hexdigit()
            && raw[i + 2].is_ascii_hexdigit()
        {
            let hex = std::str::from_utf8(&raw[i + 1..i + 3]).unwrap_or_default();
            if let Ok(byte) = u8::from_str_radix(hex, 16) {
                decoded.push(byte);
                i += 3;
                continue;
            }
        }
        decoded.push(raw[i]);
        i += 1;
    }
    Cow::Owned(String::from_utf8_lossy(&decoded).into_owned())
}

#[cfg(test)]
mod tests {
    use super::{file_path, file_url};
    use std::path::Path;

    #[test]
    #[cfg(not(windows))]
    fn test_uri_file_url_keeps_posix_backslash_filename_verbatim() {
        // On POSIX a `\` is an ordinary filename byte: rewriting it to `/`
        // would render a URL pointing at a different, nonexistent path, and
        // the round trip would no longer name the original file.
        let path = Path::new("/tmp/a\\b.txt");
        assert_eq!(file_url(path), "file:///tmp/a\\b.txt");
        assert_eq!(file_path(&file_url(path)), "/tmp/a\\b.txt");
    }

    #[test]
    fn test_uri_file_url_encodes_ctl_and_always_unsafe() {
        // Control characters and the always-unsafe `|`/`"` must be
        // percent-encoded so third-party URI parsers (LSP servers) do not
        // reject or truncate the emitted URL; the decode half restores them.
        let path = Path::new("/home/u/a|b\"c\td");
        let url = file_url(path);
        assert_eq!(url, "file:///home/u/a%7Cb%22c%09d");
        assert_eq!(file_path(&url), "/home/u/a|b\"c\td");
    }

    #[test]
    fn test_uri_file_url_encodes_url_significant_characters() {
        assert_eq!(
            file_url(Path::new("/home/u/my docs/c#2")),
            "file:///home/u/my%20docs/c%232"
        );
        assert_eq!(
            file_url(Path::new("/home/u/50%off?a")),
            "file:///home/u/50%25off%3Fa"
        );
        // Non-ASCII passes through as UTF-8 (the encoder's documented scope).
        assert_eq!(
            file_url(Path::new("/home/用户/主.rs")),
            "file:///home/用户/主.rs"
        );
    }

    #[test]
    fn test_uri_file_path_decodes_and_restores() {
        assert_eq!(file_path("file:///a%20b/c.rs"), "/a b/c.rs");
        assert_eq!(
            file_path("file:///C:/repo/src/main.rs"),
            "C:/repo/src/main.rs"
        );
        // Trailing single `%` and bad hex stay literal instead of panicking.
        assert_eq!(file_path("file:///a%zz"), "/a%zz");
        assert_eq!(file_path("file:///a%2"), "/a%2");
        // A non-file input passes through borrowed.
        assert_eq!(file_path("untitled:Untitled-1"), "untitled:Untitled-1");
    }

    #[test]
    fn test_uri_round_trip() {
        for raw in [
            "/home/u/my docs/c#2.rs",
            "/home/用户/主.rs",
            "/opt/50%off?a/q.rs",
        ] {
            assert_eq!(file_path(&file_url(Path::new(raw))), raw, "{raw}");
        }
    }

    #[test]
    fn test_uri_drive_form_is_produced_and_consumed() {
        // The DECODE side is platform-neutral: a server running anywhere may
        // hand back a file:///C:/... URI and it folds to a usable path.
        assert_eq!(
            file_path("file:///C:/repo/src/main.rs"),
            "C:/repo/src/main.rs"
        );
        // The wire form for a drive-shaped POSIX path is preserved verbatim.
        assert_eq!(file_url(Path::new("/C:/repo/x.rs")), "file:///C:/repo/x.rs");
    }

    #[cfg(windows)]
    #[test]
    fn test_uri_windows_absolute_path_encodes_to_drive_form() {
        // The encoder's leading-slash insertion only fires on a host where
        // `C:\...` IS an absolute path (the join-cwd branch would swallow it
        // on POSIX hosts).
        assert_eq!(
            file_url(Path::new("C:\\repo\\src\\main.rs")),
            "file:///C:/repo/src/main.rs"
        );
    }
}
