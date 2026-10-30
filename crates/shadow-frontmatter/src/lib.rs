//! Shared markdown frontmatter block splitting.
//!
//! Every markdown-bearing crate (agents, skills, instructions, memory) opens
//! its topic files with the same `---` delimited frontmatter block. The
//! block-splitting rules — BOM stripping, CRLF tolerance, delimiter trailing
//! whitespace, earliest closing `---` across mixed line endings, and a
//! closing `---` on the final line without a trailing newline — live here
//! once so the same file parses identically everywhere. Field parsing stays
//! with each crate: the field
//! sets differ by domain. The shared VALUE syntaxes are the bracket list
//! ([`parse_list`]) and the textual boolean ([`parse_bool`]): the same
//! `[a, b]` / `[a b]` shape appears in skills (`paths`, `allowed-tools`) and
//! agents (`tools`), and both crates must read it identically (skills audit
//! SK-7 / agents audit AG-3 convergence); the boolean literal set used to be
//! hand-rolled three times with two different vocabularies (agents audit
//! AG-7) and is single-sourced here as the superset.
//!
//! Two byte-level contracts every CONSUMER must know (review NF-4, batch
//! 4b — the rules were pinned by tests but never stated here):
//!
//! 1. A CRLF file leaves a trailing `\r` on the split block's content (the
//!    `\r` belongs to the LINE, not the delimiter — the closing-delimiter
//!    consumption covers the delimiter's own line only). Field parsers
//!    MUST trim a trailing `\r` from values (`"name: x\r"` is the pinned
//!    split output under CRLF); never assume LF-only bytes.
//! 2. Only LF and CRLF are line breaks. A lone `\r` (classic Mac) is NOT a
//!    line ending — a CR-only file parses as one line and its frontmatter
//!    will not close.

/// The byte length of the frontmatter opening line: an optional UTF-8 BOM,
/// the `---` delimiter, ignored trailing spaces/tabs, and its terminator
/// (`\n` or `\r\n`). Stripping the BOM and tolerating CRLF keep BOM-writing
/// editors and Windows checkouts parsing identically.
fn open_len(content: &str) -> Option<usize> {
    let body_start = content.strip_prefix('\u{feff}').unwrap_or(content);
    let bom = content.len() - body_start.len();
    let after = body_start.strip_prefix("---")?;
    let spaced = after.trim_start_matches([' ', '\t']);
    let ws = after.len() - spaced.len();
    let terminator = if spaced.starts_with('\n') {
        1
    } else if spaced.starts_with("\r\n") {
        2
    } else {
        return None;
    };
    Some(bom + 3 + ws + terminator)
}

/// Finds the closing `---` line, returning the offset of the newline that
/// precedes it and the length consumed through its terminator. The earliest
/// qualifying line wins by position — never by LF-before-CRLF pattern
/// priority, which would let a later LF `---` in the body beat an earlier
/// CRLF close and swallow the body (audit FM-1). Trailing spaces/tabs after
/// the delimiter are ignored, and a close on the final line without a
/// trailing newline still closes the block: trailing CR/whitespace before
/// the EOF is consumed and never reaches the body.
fn find_close(rest: &str) -> Option<(usize, usize)> {
    for (start, _) in rest.match_indices('\n') {
        let Some(after_delim) = rest[start + 1..].strip_prefix("---") else {
            continue;
        };
        let after_ws = after_delim.trim_start_matches([' ', '\t']);
        let ws = after_delim.len() - after_ws.len();
        // The consumed length spells out its parts — the newline preceding the
        // delimiter, the `---` itself, the ignored trailing spaces/tabs, then
        // the close line's own terminator — instead of deriving it from a
        // suffix-offset identity that reads like algebra (audit FM-1 lived in
        // this function). An EOF close consumes everything left in `rest`;
        // any form holding a `\n` fails the `all` arm, so the LF/CRLF arms
        // below are never swallowed by it. The `\n` exclusion is load-
        // bearing and INTENTIONAL: adding it to the `all` set would let the
        // EOF arm swallow a multi-line document's entire remainder into the
        // frontmatter — a test below pins this boundary.
        // NF-3 (batch 4c2): the `is_empty()` disjunct was redundant — `all`
        // over an empty iterator is already true.
        let sep_len = if after_ws.bytes().all(|b| matches!(b, b'\r' | b' ' | b'\t')) {
            rest.len() - start
        } else if after_ws.starts_with('\n') {
            1 + 3 + ws + 1
        } else if after_ws.starts_with("\r\n") {
            1 + 3 + ws + 2
        } else {
            continue;
        };
        return Some((start, sep_len));
    }
    None
}

/// Splits a markdown document into `(frontmatter, body)`. Returns `None`
/// when no well-formed frontmatter block is present. Two empty-block shapes
/// are intentionally not unified (shadow-220): adjacent delimiters with no
/// newline between them (`---\n---`) are rejected — the close line needs a
/// preceding newline — while `---\n\n---` yields `("", "")`.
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
/// (`[src lib]` is two patterns); otherwise on commas. A quoted span groups
/// one whole entry — neither whitespace nor commas inside it separate
/// (`["a b"]` is one entry, contract 017 批3b修订) — and the delimiter kind
/// is chosen by whether an UNQUOTED comma exists. Bare (unwrapped) values
/// parse the same way, so `paths: docs` and `paths: [docs]` are equivalent;
/// empty entries are dropped.
///
/// Quoting rules: a quote opens a span only at a segment start (mid-token it
/// is a literal, so `don't.md` stays one entry); inside a span the matching
/// quote closes it, and a DOUBLED quote is an escaped literal quote
/// (`['it''s']` is one entry `it's`), shell-style. A closing quote is glued
/// to any bare prefix or suffix (`a"b"` is one entry `ab`).
#[must_use]
pub fn parse_list(value: &str) -> Vec<String> {
    fn flush(entries: &mut Vec<String>, current: &mut String) {
        let trimmed = current.trim();
        if !trimmed.is_empty() {
            entries.push(trimmed.to_owned());
        }
        current.clear();
    }
    // NF-2 (batch 4c2): the old trim_matches stripped brackets GREEDILY
    // and never checked pairing — `[[a]]` silently became `a` and `a]`
    // lost its bracket. One PAIRED pair strips, at most; anything else
    // stays literal so a malformed value surfaces instead of being fixed
    // in passing.
    let trimmed = value.trim();
    let inner = if let Some(head) = trimmed.strip_prefix('[')
        && let Some(body) = head.strip_suffix(']')
    {
        body
    } else {
        trimmed
    }
    .trim();
    // The pre-scan mirrors the main loop's opener rule: a quote opens a
    // span only while the current segment is fresh (both `,` and whitespace
    // reset it), so an apostrophe mid-token (`it's, "b"`) never enters a
    // quote state and its comma still counts as a delimiter. A doubled
    // quote inside a span is an escaped literal, not a close.
    let has_unquoted_comma = {
        let chars: Vec<char> = inner.chars().collect();
        let mut in_quote = None;
        let mut fresh = true;
        let mut found = false;
        let mut i = 0;
        while i < chars.len() {
            let ch = chars[i];
            match in_quote {
                Some(q) => {
                    if ch == q {
                        if i + 1 < chars.len() && chars[i + 1] == q {
                            i += 1; // doubled quote: escaped literal, skip it
                        } else {
                            in_quote = None;
                        }
                    }
                }
                None if (ch == '"' || ch == '\'') && fresh => in_quote = Some(ch),
                None if ch == ',' => {
                    found = true;
                    break;
                }
                None if ch.is_whitespace() => fresh = true,
                None => fresh = false,
            }
            i += 1;
        }
        found
    };
    let delim = if has_unquoted_comma { ',' } else { ' ' };

    let mut entries = Vec::new();
    let mut current = String::new();
    // Open quote of the span being consumed: its content accumulates
    // verbatim (no delimiter acts inside it) and closes on the matching
    // quote unless that quote is immediately doubled (an escaped literal
    // that pushes ONE quote char and stays inside the span). A closing
    // quote does NOT flush yet — trailing bare text glues onto the quoted
    // part (`"a" b` still splits, but `a"b"` is one entry `ab`), and the
    // next delimiter (or the end) flushes the whole segment.
    let mut open_quote: Option<char> = None;
    let chars: Vec<char> = inner.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        match open_quote {
            Some(q) => {
                if ch == q {
                    if i + 1 < chars.len() && chars[i + 1] == q {
                        current.push(q); // doubled quote: one literal quote
                        i += 1; // consume the escape pair
                    } else {
                        open_quote = None;
                    }
                } else {
                    current.push(ch);
                }
            }
            // A whitespace-mode delimiter is ANY whitespace (the pre-scan
            // already treats it so); comma-mode is the single comma.
            None if (delim == ' ' && ch.is_whitespace()) || ch == delim => {
                flush(&mut entries, &mut current);
            }
            // A quote flushes any bare prefix so the span becomes its own
            // entry (`"a" b` is two entries).
            // A quote opens a span only at a segment START — mid-token it
            // is a literal character, so `don't.md` stays one entry (an
            // apostrophe in a filename must not swallow the rest of the
            // value into an unterminated span).
            None if (ch == '"' || ch == '\'') && current.trim().is_empty() => {
                flush(&mut entries, &mut current);
                open_quote = Some(ch);
            }
            None => current.push(ch),
        }
        i += 1;
    }
    flush(&mut entries, &mut current);
    entries
}

/// Parses a boolean VALUE literal — the shared textual boolean syntax
/// (agents audit AG-7). Accepts `true` / `yes` / `on` / `1` and
/// `false` / `no` / `off` / `0`, case-insensitive, surrounding whitespace
/// tolerated. The set is the former `shadow.toml` superset: the three
/// hand-rolled parsers agreed on `true|yes|1` and disagreed on `on|off`,
/// which made `memory: on` legal in toml and a parse error in an agent
/// file. Field membership stays with each consuming crate.
#[must_use]
pub fn parse_bool(value: &str) -> Option<bool> {
    // NF-5 (batch 4c2): per-candidate `eq_ignore_ascii_case` — the old
    // `to_ascii_lowercase` built a temporary String on every call. The
    // accepted set is byte-for-byte identical.
    for candidate in ["true", "yes", "on", "1"] {
        if value.trim().eq_ignore_ascii_case(candidate) {
            return Some(true);
        }
    }
    for candidate in ["false", "no", "off", "0"] {
        if value.trim().eq_ignore_ascii_case(candidate) {
            return Some(false);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{parse_bool, parse_list, split};

    #[test]
    fn test_parse_list_strips_exactly_one_paired_bracket() {
        // Batch 4c2 (NF-2): the greedy unpaired strip silently fixed
        // malformed values — `[[a]]` became `a`, `a]` lost its bracket. One
        // paired pair strips at most; the rest stays literal.
        assert_eq!(parse_list("[a, b]"), vec!["a", "b"]);
        assert_eq!(parse_list("[[a]]"), vec!["[a]"]);
        assert_eq!(parse_list("a]"), vec!["a]"]);
        assert_eq!(parse_list("[a"), vec!["[a"]);
        assert_eq!(parse_list("plain"), vec!["plain"]);
    }

    #[test]
    fn test_parse_bool_accepts_without_allocating_shape() {
        // Batch 4c2 (NF-5): the accepted set is byte-identical to the old
        // lowercase match (regression guard for the eq_ignore_ascii_case
        // rewrite).
        for truthy in ["true", "TRUE", "Yes", "ON", "1"] {
            assert_eq!(parse_bool(truthy), Some(true), "{truthy}");
        }
        for falsy in ["false", "FALSE", "No", "OFF", "0"] {
            assert_eq!(parse_bool(falsy), Some(false), "{falsy}");
        }
        assert_eq!(parse_bool("maybe"), None);
        assert_eq!(parse_bool("  true  "), Some(true));
    }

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
        // the closing delimiter. The historical behavior of every consumer
        // crate; the blank-line variant (`---\n\n---`) does parse — the
        // asymmetry is frozen by shadow-220, unification is out of scope.
        assert!(split("---\n---\nbody").is_none());
    }

    #[test]
    fn test_split_close_earliest_across_line_endings() {
        // The close is the earliest `---` line by position, not by
        // LF-before-CRLF pattern priority: a CRLF close followed by a body
        // LF `---` must not swallow the body into the frontmatter (FM-1).
        let (front, body) = split("---\r\nname: x\r\n---\r\nbody\n---\nmore").expect("splits");
        assert_eq!(front, "name: x\r");
        assert_eq!(body, "body\n---\nmore");

        let (front, body) = split("---\nfoo\n---\r\nbar\n---\nbaz").expect("splits");
        assert_eq!(front, "foo");
        assert_eq!(body, "bar\n---\nbaz");
    }

    #[test]
    fn test_split_crlf_close_followed_by_content_keeps_body() {
        // The find_close EOF arm (`after_ws` all `\r`/space/tab) must NOT
        // swallow a body that follows a CRLF close. `\n` is deliberately
        // excluded from that set; this pins the boundary so a future
        // "tolerant" change that adds it turns the test red instead of
        // silently folding a whole document into the frontmatter.
        let (front, body) = split("---\nname\n---\r\nbody").expect("splits");
        assert_eq!(front, "name");
        assert_eq!(body, "body");
    }

    #[test]
    fn test_split_cr_only_rejected() {
        // A lone `\r` is NOT a line ending (module contract). A CR-only
        // document has no frontmatter block; this negative is pinned so a
        // future "tolerant" change that accepts lone CR starts mis-splitting
        // CR-only bodies instead of staying None.
        assert!(split("---\rname\r---\rbody").is_none());
    }

    #[test]
    fn test_split_close_cr_at_eof_consumed() {
        // A lone CR before the EOF belongs to the close and never reaches
        // the body, as the find_close doc promises (FM-2).
        let (front, body) = split("---\nname: x\n---\r").expect("splits");
        assert_eq!(front, "name: x");
        assert_eq!(body, "");
    }

    #[test]
    fn test_split_bom_tolerated() {
        // A UTF-8 BOM in front of the opening delimiter is stripped instead
        // of failing the whole block detection (FM-3).
        let (front, body) = split("\u{feff}---\nname: x\n---\nbody").expect("splits");
        assert_eq!(front, "name: x");
        assert_eq!(body, "body");

        let (front, body) = split("\u{feff}---\r\nname: x\r\n---\r\nbody").expect("splits");
        assert_eq!(front, "name: x\r");
        assert_eq!(body, "body");
    }

    #[test]
    fn test_split_delimiter_trailing_whitespace() {
        // Trailing spaces/tabs on the delimiter lines are ignored, in LF and
        // CRLF files and at the EOF close (FM-4).
        let (front, body) = split("--- \nname: x\n---\nbody").expect("splits");
        assert_eq!(front, "name: x");
        assert_eq!(body, "body");

        let (front, body) = split("---\nname: x\n---\t\nbody").expect("splits");
        assert_eq!(front, "name: x");
        assert_eq!(body, "body");

        let (front, body) = split("---\r\nname: x\r\n--- \r\nbody").expect("splits");
        assert_eq!(front, "name: x\r");
        assert_eq!(body, "body");

        let (front, body) = split("---\nname: x\n---  ").expect("splits");
        assert_eq!(front, "name: x");
        assert_eq!(body, "");
    }

    #[test]
    fn test_split_empty_frontmatter_blank_line_variant() {
        // The blank-line empty block yields an empty frontmatter and body —
        // unlike the adjacent-delimiter shape above. The asymmetry is
        // historical; shadow-220 freezes both sides as-is.
        assert_eq!(split("---\n\n---"), Some(("", "")));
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
    fn test_parse_list_whitespace_delimiter_is_any_whitespace() {
        // No comma: ANY whitespace separates, not just a literal space. An
        // editor that swaps the space for a tab (`[src<TAB>lib]`) must still
        // yield two patterns — otherwise the skills `paths` face receives one
        // never-matching glob containing an embedded tab.
        assert_eq!(parse_list("[src\tlib]"), vec!["src", "lib"]);
        assert_eq!(parse_list("[a\nb]"), vec!["a", "b"]);
        assert_eq!(parse_list("[src lib]"), vec!["src", "lib"]);
    }

    #[test]
    fn test_parse_list_doubled_quote_is_escaped_literal() {
        // A doubled quote inside a span is an escaped literal (shell-style):
        // `['it''s']` is ONE entry `it's`, not `it` + `s`. The same shape
        // with double quotes, and a mixed comma list holding an escaped
        // apostrophe.
        assert_eq!(parse_list("['it''s']"), vec!["it's"]);
        assert_eq!(parse_list("[\"a\"\"b\"]"), vec!["a\"b"]);
        assert_eq!(parse_list("['it''s, x']"), vec!["it's, x"]);
    }

    #[test]
    fn test_parse_list_quotes_group_entries() {
        // Contract 017 批3b修订 (third-party review NF-1): a quoted span is
        // one whole entry — neither whitespace nor commas inside it split,
        // and a comma that lives only inside quotes does not switch the
        // delimiter kind.
        assert_eq!(parse_list("[\"a b\"]"), vec!["a b"]);
        assert_eq!(parse_list("[\"a,b\", c]"), vec!["a,b", "c"]);
        assert_eq!(parse_list("\"a b\""), vec!["a b"]);
        // Mixed bare + quoted forms keep working.
        assert_eq!(parse_list("[a \"b c\" d]"), vec!["a", "b c", "d"]);
        // Review round 2: an unpaired quote MID-TOKEN is a literal
        // character — an apostrophe in a filename must not open a span
        // that swallows the rest of the value.
        assert_eq!(parse_list("[don't.md]"), vec!["don't.md"]);
        assert_eq!(parse_list("[it's, \"b\"]"), vec!["it's", "b"]);
        // Back-compat: bare and unquoted-comma shapes are unchanged.
        assert_eq!(parse_list("[src lib]"), vec!["src", "lib"]);
        assert_eq!(parse_list("[a b, c]"), vec!["a b", "c"]);
        assert_eq!(parse_list("[\"a\", 'b']"), vec!["a", "b"]);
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

    #[test]
    fn test_parse_bool_superset_literal_set() {
        // The single-sourced set is the former toml superset (AG-7): `on`/
        // `off` used to be legal only in shadow.toml and a parse error in
        // agent and skill files.
        for truthy in ["true", "TRUE", "yes", "Yes", "on", "ON", "1"] {
            assert_eq!(parse_bool(truthy), Some(true), "{truthy}");
        }
        for falsy in ["false", "FALSE", "no", "No", "off", "OFF", "0"] {
            assert_eq!(parse_bool(falsy), Some(false), "{falsy}");
        }
    }

    #[test]
    fn test_parse_bool_whitespace_and_junk() {
        assert_eq!(parse_bool(" on "), Some(true));
        assert_eq!(parse_bool("\toff\n"), Some(false));
        for junk in ["", "   ", "2", "maybe", "enabled", "trueish"] {
            assert_eq!(parse_bool(junk), None, "{junk}");
        }
    }
}
