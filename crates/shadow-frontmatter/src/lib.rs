//! Shared markdown frontmatter block splitting.
//!
//! Every markdown-bearing crate (agents, skills, instructions, memory) opens
//! its topic files with the same `---` delimited frontmatter block. The
//! block-splitting rules — CRLF tolerance, a closing `---` on the final line
//! without a trailing newline — live here once so the same file parses
//! identically everywhere. Field parsing stays with each crate: the field
//! sets differ by domain. The one shared VALUE syntax is the bracket list
//! ([`parse_list`]): the same `[a, b]` / `[a b]` shape appears in skills
//! (`paths`, `allowed-tools`) and agents (`tools`), and both crates must
//! read it identically (skills audit SK-7 / agents audit AG-3 convergence).

/// The byte length of the leading `---` frontmatter line plus its terminator,
/// tolerating CRLF line endings so a Windows checkout parses identically.
fn open_len(content: &str) -> Option<usize> {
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
fn find_close(rest: &str) -> Option<(usize, usize)> {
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

/// Parses a frontmatter list VALUE into its entries — the shared list syntax
/// for every bracket-style field. An optional `[`...`]` wrapper is stripped;
/// when the inner text holds no comma, entries split on whitespace
/// (`[src lib]` is two patterns); otherwise on commas. Surrounding quotes
/// are stripped per entry and empty entries dropped. Bare (unwrapped) values
/// parse the same way, so `paths: docs` and `paths: [docs]` are equivalent.
#[must_use]
pub fn parse_list(value: &str) -> Vec<String> {
    let inner = value
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim();
    // Whitespace-separated entries need no commas at all (`[src lib]`).
    if !inner.contains(',') {
        return inner
            .split_whitespace()
            .map(|item| item.trim_matches('"').trim_matches('\'').to_owned())
            .filter(|item| !item.is_empty())
            .collect();
    }
    inner
        .split(',')
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(|item| item.trim_matches('"').trim_matches('\'').to_owned())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{parse_list, split};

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

    #[test]
    fn test_parse_list_comma_wins_over_whitespace() {
        // With a comma present, entries split on commas only — a space
        // inside an entry is preserved (`[a b, c]` is "a b" then "c").
        assert_eq!(parse_list("[a b, c]"), vec!["a b", "c"]);
        assert_eq!(
            parse_list("read, write, edit"),
            vec!["read", "write", "edit"]
        );
    }

    #[test]
    fn test_parse_list_whitespace_without_comma() {
        // No comma: whitespace separates (`[src lib]` is two patterns) —
        // the skills `paths` shape, single-sourced here so agents `tools`
        // reads it identically (SK-7/AG-3 convergence).
        assert_eq!(parse_list("[src lib]"), vec!["src", "lib"]);
        assert_eq!(parse_list("[read  write]"), vec!["read", "write"]);
    }

    #[test]
    fn test_parse_list_strips_quotes_and_wrapping() {
        assert_eq!(parse_list("[\"a\", 'b']"), vec!["a", "b"]);
        assert_eq!(parse_list(" docs "), vec!["docs"]);
        assert_eq!(parse_list("[]"), Vec::<String>::new());
        assert_eq!(parse_list(""), Vec::<String>::new());
        // Empty entries between separators are dropped.
        assert_eq!(parse_list("[a,,b]"), vec!["a", "b"]);
    }
}
