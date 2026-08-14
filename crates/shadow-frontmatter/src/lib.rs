//! Shared markdown frontmatter block splitting.
//!
//! Every markdown-bearing crate (agents, skills, instructions, memory) opens
//! its topic files with the same `---` delimited frontmatter block. The
//! block-splitting rules — CRLF tolerance, a closing `---` on the final line
//! without a trailing newline — live here once so the same file parses
//! identically everywhere. Field parsing stays with each crate: the field
//! sets differ by domain.

/// The byte length of the leading `---` frontmatter line plus its terminator,
/// tolerating CRLF line endings so a Windows checkout parses identically.
#[must_use]
pub fn open_len(content: &str) -> Option<usize> {
    let after = content.strip_prefix("---")?;
    if after.starts_with('\n') {
        Some(3 + 1)
    } else if after.starts_with("\r\n") {
        Some(3 + 2)
    } else {
        None
    }
}

/// Finds the closing `---` line in the frontmatter body, returning its start
/// offset and terminator length (`\n` or `\r\n`). A closing `---` on the
/// final line without a trailing newline still closes the block (an optional
/// CR may precede the EOF).
#[must_use]
pub fn find_close(rest: &str) -> Option<(usize, usize)> {
    if let Some(pos) = rest.find("\n---\n") {
        return Some((pos, "\n---\n".len()));
    }
    if let Some(pos) = rest.find("\n---\r\n") {
        return Some((pos, "\n---\r\n".len()));
    }
    let trimmed = rest.trim_end_matches('\r');
    if trimmed.ends_with("\n---") {
        let start = trimmed.len() - "\n---".len();
        return Some((start, trimmed.len() - start));
    }
    None
}

/// Splits a markdown document into `(frontmatter, body)`. Returns `None`
/// when no well-formed frontmatter block is present.
#[must_use]
pub fn split(content: &str) -> Option<(&str, &str)> {
    let open = open_len(content)?;
    let rest = &content[open..];
    let (end, sep_len) = find_close(rest)?;
    Some((&rest[..end], &rest[end + sep_len..]))
}

#[cfg(test)]
mod tests {
    use super::split;

    #[test]
    fn test_split_unix() {
        let (front, body) = split("---\nname: x\n---\nbody text").expect("splits");
        assert_eq!(front, "name: x");
        assert_eq!(body, "body text");
    }

    #[test]
    fn test_split_crlf() {
        let (front, body) = split("---\r\nname: x\r\n---\r\nbody").expect("splits");
        assert_eq!(front, "name: x\r");
        assert_eq!(body, "body");
    }

    #[test]
    fn test_split_close_at_eof() {
        // A closing --- on the final line without a trailing newline still
        // closes the block.
        let (front, body) = split("---\nname: x\n---").expect("splits");
        assert_eq!(front, "name: x");
        assert_eq!(body, "");
    }

    #[test]
    fn test_split_missing_open() {
        assert!(split("name: x\n---\nbody").is_none());
    }

    #[test]
    fn test_split_missing_close() {
        assert!(split("---\nname: x\nbody without close").is_none());
    }

    #[test]
    fn test_split_empty_frontmatter_rejected() {
        // An empty frontmatter block (`---` immediately followed by `---`)
        // never matches the close pattern, which requires a newline before
        // the closing delimiter. This matches the historical behavior of
        // every consumer crate; unification must not change semantics.
        assert!(split("---\n---\nbody").is_none());
    }
}
