//! Shared sensitive-key redaction traversal (contract 041 single source).
//!
//! Every surface that can surface credential-shaped values — the audit
//! pipeline, the config display guard, session export — delegates its
//! recursive key-matching replacement to [`redact_tree`], so the traversal
//! structure lives in exactly one place instead of per-crate copies. The
//! sensitive-key *set* is the [`crate::SENSITIVE_KEYS`] array; callers that
//! add policy on top (the config security-key whitelist) pass their own
//! predicate over the dotted key path.

use serde_json::Value;

/// The workspace-wide redaction marker.
pub const REDACTED: &str = "<redacted>";

/// Recursively replaces any node whose dotted key path matches `sensitive`
/// with [`REDACTED`].
///
/// `sensitive` receives the dotted path of each key (e.g.
/// `provider.deepseek.api_key`) plus the node's own value, and returns true
/// when the node must be redacted. The value argument lets a caller exempt
/// non-secret value shapes at security-key paths — the config display face
/// keeps a full `vault://` reference visible while masking every other
/// value there (REQ-SHADOW-040). Array elements recurse with the enclosing
/// key's path.
///
/// Inputs are kept in the caller's own tree type: the config crate feeds a
/// TOML tree converted to JSON, the audit crate feeds its JSON tree directly.
#[must_use]
pub fn redact_tree<F>(value: &Value, sensitive: &F) -> Value
where
    F: Fn(&str, &Value) -> bool,
{
    redact_walk(
        value,
        sensitive,
        &mut String::new(),
        0,
        &mut LeafStrings::Identity,
    )
}

/// [`redact_tree`] with a caller transform applied to every string leaf in
/// the SAME walk: sensitive replacements flow through the hook too. A
/// caller that used to re-walk the redacted tree to scrub string values
/// (the audit pipeline) gets both passes in one traversal instead of
/// holding an intermediate copy per nesting level (2026-10-12 P0-4
/// residual: the old two-pass `sanitize_value` re-entered the walk at
/// every object depth, keeping ~depth+1 concurrent copies of a large
/// payload alive).
///
/// Byte-identical to the two-pass composition: the predicate sees the same
/// nodes with the same dotted paths, and the two-pass form applied the
/// string map to the `<redacted>` markers as well — this walk feeds the
/// marker through the hook the same way.
#[must_use]
pub fn redact_tree_mapped<F>(
    value: &Value,
    sensitive: &F,
    map_string: &mut dyn FnMut(&str) -> String,
) -> Value
where
    F: Fn(&str, &Value) -> bool,
{
    redact_walk(
        value,
        sensitive,
        &mut String::new(),
        0,
        &mut LeafStrings::Custom(map_string),
    )
}

/// The string-leaf transform hook behind [`redact_tree`] /
/// [`redact_tree_mapped`]: `Identity` clones the leaf verbatim (the
/// historical behavior, zero extra cost), `Custom` runs the caller's
/// mapper.
enum LeafStrings<'a> {
    Identity,
    Custom(&'a mut dyn FnMut(&str) -> String),
}

impl LeafStrings<'_> {
    fn apply(&mut self, text: &str) -> String {
        match self {
            Self::Identity => text.to_owned(),
            Self::Custom(map) => map(text),
        }
    }
}

/// The single redaction walk (contract 041). The dotted path is carried in
/// one reusable buffer — a leaf sees the exact string `path.join(".")`
/// would have built, without a per-key allocation. `key_depth` counts the
/// KEY COMPONENTS already on the buffer (arrays add none): the separator
/// belongs BETWEEN components, so an empty component still gets one —
/// `{"": {"x": 1}}` must show the predicate `".x"`, the string
/// `["", "x"].join(".")` builds, not `"x"` (a prefix-length test would
/// drop that leading dot and silently move the shared predicate's input).
fn redact_walk<F>(
    value: &Value,
    sensitive: &F,
    prefix: &mut String,
    key_depth: usize,
    leaf_strings: &mut LeafStrings<'_>,
) -> Value
where
    F: Fn(&str, &Value) -> bool,
{
    match value {
        Value::Object(map) => {
            let mut out = serde_json::Map::new();
            let base = prefix.len();
            for (key, value) in map {
                if key_depth > 0 {
                    prefix.push('.');
                }
                prefix.push_str(key);
                if sensitive(prefix.as_str(), value) {
                    out.insert(key.clone(), Value::String(leaf_strings.apply(REDACTED)));
                } else {
                    out.insert(
                        key.clone(),
                        redact_walk(value, sensitive, prefix, key_depth + 1, leaf_strings),
                    );
                }
                prefix.truncate(base);
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| redact_walk(item, sensitive, prefix, key_depth, leaf_strings))
                .collect(),
        ),
        Value::String(text) => Value::String(leaf_strings.apply(text)),
        other => other.clone(),
    }
}

/// Redacts every node whose LEAF key is in [`crate::SENSITIVE_KEYS`]
/// (contract 191): the ASCII-case-insensitive leaf match the audit free-text
/// and config display guards apply, single-sourced here so the config-reload
/// diff summary consumes THIS instead of re-declaring the predicate. See
/// [`redact_tree`] for the traversal contract.
#[must_use]
pub fn redact_sensitive_leaves(value: &Value) -> Value {
    redact_tree(value, &|path, _value| {
        let leaf = path.rsplit('.').next().unwrap_or(path);
        crate::is_sensitive_key(&leaf.to_ascii_lowercase())
    })
}

/// Removes every node whose LEAF key is in [`crate::SENSITIVE_KEYS`]
/// (contract 191): the DebugTrace request-body face — a credential-shaped
/// FIELD must not appear in a trace at all (neither its name nor its value),
/// a strictly stronger guarantee than [`redact_sensitive_leaves`]'s value
/// replacement, which the display faces keep (a redacted CONFIG diff still
/// shows the key existed). The traversal is the shared [`walk_tree`] (batch
/// 4c2, PR-5) — the strip face is one predicate over the same walk, not a
/// second tree implementation.
#[must_use]
pub fn strip_sensitive_leaves(value: &Value) -> Value {
    walk_tree(value, &mut Vec::new(), &|leaf| {
        crate::is_sensitive_key(&leaf.to_ascii_lowercase())
    })
}

/// The one traversal for BOTH sensitive-leaf faces (batch 4c2, third-party
/// review PR-5): `strip` drops the node, `redact` replaces its value with
/// [`REDACTED`]. Two outcomes of one discipline — the old `walk` copy inside
/// `strip_sensitive_leaves` was a second implementation of the same tree
/// walk, a drift surface under the 041/081 single-source rules.
fn walk_tree<'a>(
    value: &'a Value,
    path: &mut Vec<&'a str>,
    sensitive: &dyn Fn(&str) -> bool,
) -> Value {
    match value {
        Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for (key, item) in map {
                path.push(key.as_str());
                let leaf = path.last().copied().unwrap_or("");
                if !sensitive(leaf) {
                    out.insert(key.clone(), walk_tree(item, path, sensitive));
                }
                path.pop();
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| walk_tree(item, path, sensitive))
                .collect(),
        ),
        other => other.clone(),
    }
}

// REQ-SHADOW-041: the value-level wash moved here from shadow-audit so the
// sensitive-key LIST and the free-text VALUE scrub share one home — the
// hooks notice tail (the newest consumer) cannot grow a second scrub, and
// audit keeps its public name as a re-export.
/// The sensitive keys as lowercase strings, longest first (a longer key must
/// win so `api_key` is matched before `key`, and a replaced marker is never
/// re-scanned inside an already-matched key).
///
/// The table is cached process-wide in a `OnceLock`: the sanitize loop
/// consults it at every byte position, so it is sorted exactly once instead
/// of being re-allocated and re-sorted per position.
fn sensitive_keys_longest_first() -> &'static [&'static str] {
    static CACHE: std::sync::OnceLock<Vec<&'static str>> = std::sync::OnceLock::new();
    CACHE.get_or_init(|| {
        let mut keys: Vec<&'static str> = crate::SENSITIVE_KEYS.to_vec();
        keys.sort_by_key(|k| std::cmp::Reverse(k.len()));
        keys
    })
}

/// The case-folded set of first bytes any sensitive key can start with, as
/// a `u128` bitmask. The sanitize loop consults it at every byte position:
/// a byte outside the set cannot start a match, so it skips the whole
/// key-table walk — the per-position hot cost on large free-text payloads.
fn sensitive_key_first_bytes() -> u128 {
    static CACHE: std::sync::OnceLock<u128> = std::sync::OnceLock::new();
    *CACHE.get_or_init(|| {
        let mut mask = 0u128;
        for key in sensitive_keys_longest_first() {
            let first = key.as_bytes()[0].to_ascii_lowercase();
            mask |= 1u128 << first;
        }
        mask
    })
}

/// Sanitizes inline `key=value` / `key: value` / `"key": "value"` /
/// `Authorization: Bearer <token>` secrets in free text, plus URL userinfo
/// (`scheme://user:secret@host`) which carries a credential without any
/// key=value shape at all.
///
/// A key is matched only at a word boundary (the character before it is not
/// alphanumeric or `_`), so `monkey=banana` / `turnkey=value` / `hockey=stick`
/// are not over-redacted, while `api_key = sk`, `"api_key": "sk"` and
/// `Authorization: Bearer sk` all redact their value (contract 049).
#[must_use]
pub fn sanitize_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    // The mask is loop-invariant: read it once, not once per byte.
    let first_bytes = sensitive_key_first_bytes();
    let mut i = 0usize;
    while i < text.len() {
        // URL userinfo: `scheme://<user>:<secret>@` — a credential shape
        // with no key=value form, so the key table can never catch it. The
        // `://` marker joins the redaction (at position 0 it is what
        // identifies the shape; a scheme-less `user:pass@host` prefix is
        // covered by the key scan instead). The user half alone
        // (`://user@`) is not a credential and stays verbatim.
        if let Some(end) = userinfo_secret_end(text, i) {
            out.push_str(crate::REDACTED);
            i = end;
            continue;
        }
        // First-byte pre-filter: a byte that cannot start any sensitive key
        // skips the key-table scan. Pure short-circuit — the scan itself
        // and its matching semantics are unchanged.
        let folded = text.as_bytes()[i].to_ascii_lowercase();
        if folded.is_ascii()
            && first_bytes & (1u128 << folded) != 0
            && let Some((key, key_bytes)) = sensitive_key_at(&text[i..])
        {
            {
                let before_ok = i == 0
                    || !(text.as_bytes()[i - 1].is_ascii_alphanumeric()
                        || text.as_bytes()[i - 1] == b'_');
                if before_ok {
                    let bytes = text.as_bytes();
                    // Skip a closing quote (the JSON key form `"api_key"` or
                    // the shell/single-quoted form `'api_key'` — batch 4c2,
                    // third-party review AU-8: the closing quote broke the
                    // separator scan and the whole secret stayed plain), then
                    // spaces, then the `=` / `:` separator.
                    let mut j = i + key_bytes;
                    if bytes.get(j) == Some(&b'"') || bytes.get(j) == Some(&b'\'') {
                        j += 1;
                    }
                    while j < bytes.len() && (bytes[j] == b' ' || bytes[j] == b'\t') {
                        j += 1;
                    }
                    if j < bytes.len() && (bytes[j] == b'=' || bytes[j] == b':') {
                        let mut k = j + 1;
                        while k < bytes.len() && (bytes[k] == b' ' || bytes[k] == b'\t') {
                            k += 1;
                        }
                        let value_end = redact_value_end(text, k, key);
                        out.push_str(&text[i..k]);
                        // A valueless key (`key:` at line end with no
                        // continuation) gets no marker: there is no secret to
                        // hide and a bare marker would corrupt the text shape.
                        if value_end > k {
                            out.push_str(REDACTED);
                        }
                        i = value_end;
                        continue;
                    }
                }
            }
        }
        let ch = text[i..].chars().next().expect("char boundary");
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// When the position `i` in the sanitize walk sits ON or one byte AFTER the
/// start of a `://` scheme marker that introduces a URL userinfo credential
/// (`scheme://<user>:<secret>@`), returns the byte index just past the `@`
/// so the caller can emit one [`crate::REDACTED`] in place of the marker plus
/// credential. `None` otherwise.
///
/// The walk advances one char at a time, so the marker's `/` byte is seen at
/// `i` when the scheme starts AT `i - 2`, and the marker's first `:` is seen
/// at `i` when the scheme starts AT `i` — only these two offsets can begin a
/// marker spanning `i`, which keeps the probe O(1) per position instead of
/// rescanning the tail. Only the credential run (which always contains the
/// `:`, distinguishing it from a bare `://user@` login hint) is replaced; the
/// trailing `@` survives verbatim. Non-ASCII or control bytes, or another
/// `/`, inside the userinfo end the match so a crafted string cannot smuggle
/// a partial redaction.
fn userinfo_secret_end(text: &str, i: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    // scheme_start is where the scheme letters begin; the marker `://` then
    // occupies scheme_start..scheme_start+3.
    let scheme_start = if bytes.get(i) == Some(&b'/')
        && bytes.get(i + 1) == Some(&b'/')
        && i >= 2
        && bytes[i - 1] == b':'
    {
        // `://` spans i-1..i+2; scheme letters end just before the `:`.
        i - 2
    } else if bytes.get(i) == Some(&b':')
        && bytes.get(i + 1) == Some(&b'/')
        && bytes.get(i + 2) == Some(&b'/')
    {
        i
    } else {
        return None;
    };
    // The scheme must be a real scheme: ASCII letters only, at least one, and
    // it must begin the scan run. The old predicate checked every byte from
    // the START OF THE TEXT up to `scheme_start` (inclusive of position 0), so
    // it only held when the URL was the very first thing in the string — a URL
    // mid-sentence, inside quotes or parentheses was silently never scrubbed
    // and its password rode into error messages and logs verbatim.
    //
    // Walk back from `scheme_start` over ASCII letters; the run must be
    // non-empty and must end where the scheme legitimately may start (text
    // start, or a non-alphanumeric delimiter). A digit or `_` immediately
    // before the run means it is not a scheme but the tail of a longer token
    // (`a1://b:c@d`), which is not a URL we may redact.
    let mut run_start = scheme_start;
    while run_start > 0 && bytes[run_start - 1].is_ascii_alphabetic() {
        run_start -= 1;
    }
    let scheme_letters = scheme_start - run_start;
    let boundary_ok = run_start == 0
        || !(bytes[run_start - 1].is_ascii_alphanumeric() || bytes[run_start - 1] == b'_');
    if scheme_letters == 0 || !boundary_ok {
        return None;
    }
    let userinfo_start = scheme_start + 3;
    let at = bytes[userinfo_start..].iter().position(|b| *b == b'@')? + userinfo_start;
    let userinfo = &bytes[userinfo_start..at];
    if userinfo.is_empty() || !userinfo.contains(&b':') {
        return None;
    }
    if !userinfo
        .iter()
        .all(|b| b.is_ascii_graphic() && *b != b'@' && *b != b'/')
    {
        return None;
    }
    Some(at + 1)
}

/// True when `text` starts with a sensitive key (case-insensitive), returned
/// as `(key, byte_length)`. The key must end at a word boundary so a longer
/// word is not misread as a key.
fn sensitive_key_at(text: &str) -> Option<(&'static str, usize)> {
    let bytes = text.as_bytes();
    for key in sensitive_keys_longest_first() {
        let key_bytes = key.as_bytes();
        if bytes.len() >= key_bytes.len()
            && bytes[..key_bytes.len()].eq_ignore_ascii_case(key_bytes)
        {
            let after = bytes.get(key_bytes.len());
            let after_ok = after.is_none_or(|b| !b.is_ascii_alphanumeric() && *b != b'_');
            if after_ok {
                return Some((key, key_bytes.len()));
            }
        }
    }
    None
}

/// The byte index where a redacted value ends, starting at `start`.
///
/// A JSON-quoted value runs to its closing quote, honoring backslash
/// escapes (`\"` is not a terminator, `\\` does not truncate) so a value
/// like `"sk-a\"b"` is redacted whole; an authorization-style header
/// (`Authorization: Bearer <token>`, `Cookie: <value>`) runs to the end of
/// the line so the token after `Bearer ` is redacted too; any other value
/// runs to the next whitespace / structural delimiter — except that the
/// value region continues onto indented YAML-style continuation lines
/// (`key:\n  value`, folded `key: value\n  cont`, blank-line-separated
/// `key:\n\n  cont`, block scalars `key: |\n  body`) instead of leaving
/// the secret in plaintext on a later line. Continuation swallowing stops
/// at the first following line that does not start with whitespace
/// indentation (the next key) or at end of input.
fn redact_value_end(text: &str, start: usize, key: &str) -> usize {
    let bytes = text.as_bytes();
    if bytes.get(start) == Some(&b'"') {
        // Scan for the closing quote; a backslash escapes the next byte, so
        // `\"` inside the value is not a terminator. A trailing lone `\`
        // before end of input simply ends the scan (no panic).
        let mut i = start + 1;
        while i < bytes.len() {
            match bytes[i] {
                b'\\' => i += 2,
                b'"' => return i + 1,
                _ => i += 1,
            }
        }
        return text.len();
    }
    let to_line_end = matches!(key, "authorization" | "bearer" | "cookie");
    let mut end = start;
    let mut at_eol = false;
    while end < bytes.len() {
        let b = bytes[end];
        if to_line_end {
            if b == b'\n' || b == b'\r' {
                at_eol = true;
                break;
            }
        } else if b == b'\n' || b == b'\r' {
            // A line terminator ends the inline value region. Any following
            // indented line joins the value (YAML continuation semantics,
            // empty or not); a non-indented line (the next key) does not.
            at_eol = true;
            break;
        } else if b == b' ' || b == b'\t' || b == b'"' || b == b'}' || b == b']' || b == b',' {
            break;
        }
        end += 1;
    }
    if at_eol {
        return yaml_continuation_end(bytes, end);
    }
    end
}

/// The end of a YAML-style continuation value: from a line terminator at
/// `nl` (with the inline value region having started at `start`), the
/// following line joins the value region when it starts with whitespace
/// indentation (the continuation body); a line that does not start with
/// whitespace (the next key) or end of input ends the region. Blank lines
/// between the key line and an indented continuation are stepped over
/// (`key:\n\n  cont` still belongs to the value). Returns `nl` itself when
/// no continuation line follows (empty value, next key, or only blank
/// lines).
fn yaml_continuation_end(bytes: &[u8], nl: usize) -> usize {
    let mut i = nl;
    // End of the value region consumed so far: `nl` until at least one
    // continuation line has been included.
    let mut end = nl;
    loop {
        // Step over the line terminator at i.
        if i >= bytes.len() {
            return end;
        }
        i += if bytes[i] == b'\r' && bytes.get(i + 1) == Some(&b'\n') {
            2
        } else {
            1
        };
        // A blank line does not join the value but does not end it either
        // (`key:\n\n  cont` still belongs to the value); an indented line
        // joins; anything else (the next key) or end of input ends it.
        if i >= bytes.len() {
            return end;
        }
        if bytes[i] == b'\n' || bytes[i] == b'\r' {
            continue;
        }
        if bytes[i] != b' ' && bytes[i] != b'\t' {
            return end;
        }
        // Consume the indented line body; another terminator may introduce
        // a further continuation line.
        while i < bytes.len() && bytes[i] != b'\n' && bytes[i] != b'\r' {
            i += 1;
        }
        end = i;
        if i >= bytes.len() {
            return end;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use serde_json::Value;
    use serde_json::json;

    use super::{REDACTED, redact_tree};

    /// The SENSITIVE_KEYS leaf predicate used by the audit surface.
    fn sensitive_leaf(path: &str, _value: &Value) -> bool {
        let leaf = path.rsplit('.').next().unwrap_or(path);
        crate::is_sensitive_key(&leaf.to_ascii_lowercase())
    }

    #[test]
    fn test_sanitize_text_redacts_url_userinfo() {
        // URL userinfo carries a credential with no key=value shape — the
        // key table can never see it, so the scrub owns a dedicated branch.
        // The `://` scheme marker joins the redaction: at position 0 the
        // marker is what identifies the shape, and a leading scheme-less
        // `alice:s3cret@host` form is covered by the key scan instead.
        let scrubbed =
            super::sanitize_text("https://alice:s3cret@api.corp/v1?q=1: unexpected status 401");
        assert!(
            !scrubbed.contains("s3cret"),
            "the password is redacted: {scrubbed}"
        );
        assert!(
            scrubbed.ends_with("api.corp/v1?q=1: unexpected status 401"),
            "everything after the `@` survives verbatim: {scrubbed}"
        );
        // A bare user (`://user@`) is a login hint, not a credential: it
        // must not be redacted.
        let bare = super::sanitize_text("https://deploy@api.corp/v1");
        assert_eq!(bare, "https://deploy@api.corp/v1");
    }

    #[test]
    fn test_sanitize_text_redacts_userinfo_anywhere_in_the_text() {
        // The defect: `userinfo_secret_end` required every byte BEFORE the
        // scheme to be ASCII-alphabetic (`bytes[..scheme_start]
        // .iter().all(u8::is_ascii_alphabetic)`), which only holds when the
        // URL starts the string. A URL mid-sentence, inside quotes, or in
        // parentheses was therefore never scrubbed — the credential rode into
        // error messages, config dumps and logs verbatim.
        for (case, text) in [
            (
                "mid-sentence",
                "request to https://alice:s3cret@api.corp/v1 failed",
            ),
            ("double-quoted", "url=\"https://alice:s3cret@api.corp/v1\""),
            ("single-quoted", "url='https://alice:s3cret@api.corp/v1'"),
            ("parenthesised", "(https://alice:s3cret@api.corp/v1)"),
            ("after-colon", "endpoint: https://alice:s3cret@api.corp/v1"),
            ("member-scheme", "http://alice:s3cret@api.corp/v1"),
            ("uppercase-scheme", "HTTPS://alice:s3cret@api.corp/v1"),
            ("plus-in-scheme", "svn+ssh://alice:s3cret@api.corp/v1"),
        ] {
            let scrubbed = super::sanitize_text(text);
            assert!(
                !scrubbed.contains("s3cret"),
                "{case}: the credential must be redacted: {scrubbed}"
            );
            assert!(
                scrubbed.contains("api.corp/v1"),
                "{case}: everything after the `@` survives: {scrubbed}"
            );
        }
    }

    #[test]
    fn test_userinfo_probe_rejects_a_non_scheme_letter_run() {
        // The other direction: the guard must still refuse when the letters
        // before `://` are not a scheme (they run into a non-alphabetic byte
        // other than the marker itself), so ordinary text cannot be turned
        // into a false redaction.
        assert!(
            super::userinfo_secret_end("a1://b:c@d", 2).is_none(),
            "a digit inside the scheme run is not a scheme"
        );
        assert!(
            super::userinfo_secret_end("x_y://b:c@d", 3).is_none(),
            "an underscore-joined run is one identifier, not a scheme"
        );
        // Over-redaction is the safe direction: a scheme at a real delimiter
        // (`x y://b:c@d`, where `y://` starts after a space) IS a URL and must
        // still be scrubbed.
        assert!(
            super::userinfo_secret_end("x y://b:c@d", 3).is_some(),
            "a scheme after a delimiter is a real URL"
        );
    }

    #[test]
    fn test_sanitize_text_covers_refresh_and_id_token_names() {
        // Compound OAuth token names were exact-list misses: the leaf match
        // is whole-word, so `refresh_token` never hit `token`.
        let scrubbed =
            super::sanitize_text("{\"refresh_token\": \"r3fresh\", \"id_token\": \"1d\"}");
        assert!(
            !scrubbed.contains("r3fresh") && !scrubbed.contains("1d"),
            "both compound names redact: {scrubbed}"
        );
    }

    #[test]
    fn test_sanitize_text_userinfo_non_ascii_does_not_smuggle() {
        // A non-ASCII byte inside the userinfo ends the match (the predicate
        // refuses to half-redact): the userinfo is left verbatim rather than
        // a PARTIAL redaction surviving — a cut credential is a lie, a whole
        // one is just unmatched text the key scan may still cover.
        let scrubbed = super::sanitize_text("https://alice:s3cr\u{e9}t@api.corp/v1");
        assert_eq!(scrubbed, "https://alice:s3cr\u{e9}t@api.corp/v1");
    }

    #[test]
    fn test_redact_tree_replaces_sensitive_leaves() {
        let value = json!({
            "provider": { "deepseek": { "api_key": "sk-secret" }, "model": "deepseek-v4-flash" },
            "tool_call": { "args": { "token": "tok" }, "keep": "ok" },
            "list": [{ "password": "pw" }],
        });
        let redacted = redact_tree(&value, &sensitive_leaf);
        assert_eq!(redacted["provider"]["deepseek"]["api_key"], REDACTED);
        assert_eq!(redacted["provider"]["model"], "deepseek-v4-flash");
        assert_eq!(redacted["tool_call"]["args"]["token"], REDACTED);
        assert_eq!(redacted["tool_call"]["keep"], "ok");
        assert_eq!(redacted["list"][0]["password"], REDACTED);
    }

    #[test]
    fn test_redact_tree_dotted_path_predicate() {
        // The config surface predicates on the full dotted path (provider.*
        // credential leaves), not just the leaf name.
        let value = json!({
            "provider": { "openai": { "api_key_env": "DEMO_KEY" } },
            "other": { "api_key_env": "KEEP" },
        });
        let redacted = redact_tree(&value, &|path, _value| {
            let leaf = path.rsplit('.').next().unwrap_or(path);
            path.starts_with("provider.") && crate::PROVIDER_CREDENTIAL_LEAVES.contains(&leaf)
        });
        assert_eq!(redacted["provider"]["openai"]["api_key_env"], REDACTED);
        assert_eq!(redacted["other"]["api_key_env"], "KEEP");
    }

    #[test]
    fn test_redaction_traversal_single_source() {
        // Both the config display guard and the audit pipeline delegate their
        // recursive key-matching walk to this shared traversal; neither
        // maintains its own recursive implementation (contract 041).
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .expect("workspace root");
        for rel in [
            "crates/shadow-config/src/lib.rs",
            "crates/shadow-audit/src/lib.rs",
        ] {
            let source = std::fs::read_to_string(root.join(rel)).expect("source readable");
            let non_test = source.split("#[cfg(test)]").next().unwrap_or(&source);
            assert!(
                non_test.contains("shadow_protocol::redact_tree"),
                "{rel} must delegate to the shared traversal"
            );
        }
    }

    #[test]
    fn test_provider_credential_leaves_single_source() {
        // The provider credential-class leaf vocabulary and its match
        // predicate live HERE (the 2026-09-22 review fix, contracts
        // 052/019): execpolicy's security-key classification and config's
        // reload-scope restart gate both call the protocol predicate
        // instead of a private literal list or a re-derived suffix match,
        // so a credential class cannot join one face and miss the other —
        // in vocabulary OR in matching semantics.
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .expect("workspace root");
        for rel in [
            "crates/shadow-execpolicy/src/security.rs",
            "crates/shadow-config/src/reload/report.rs",
        ] {
            let source = std::fs::read_to_string(root.join(rel)).expect("source readable");
            let non_test = source.split("#[cfg(test)]").next().unwrap_or(&source);
            assert!(
                non_test.contains("is_provider_credential_key"),
                "{rel} must call the protocol credential-leaf single-source predicate"
            );
            // Only the provider-family-unique leaves can be blanket-banned:
            // `api_key`/`api_key_env` legitimately appear as quoted literals
            // in the `web.search.*` family list (contract 156 — a separate
            // prefix family with its own `base_url` leaf), so a private
            // provider list made only of those two is caught by the
            // positive predicate assertion above, not here.
            for leaf in ["auth_file", "keyring"] {
                assert!(
                    !non_test.contains(&format!("\"{leaf}\"")),
                    "{rel} must not carry a private credential-leaf literal ({leaf})"
                );
            }
            // EP-1 (2026-10-04 third-party review): `base_url` is a
            // credential leaf under `provider.*`. A private `base_url`
            // literal in a consumer cannot be blanket-banned because the
            // `web.search.*` family legitimately quotes its own `base_url`
            // leaf (contract 156, same prior as api_key/api_key_env above);
            // the provider-family guarantee rides the positive predicate
            // assertion plus the provider.classification tests in the
            // consumers.
        }
    }

    #[test]
    fn test_redact_sensitive_leaves_leaf_vocabulary() {
        // Contract 191: the SENSITIVE_KEYS leaf match, single-sourced for
        // the DebugTrace reporting surfaces. Case-insensitive on the leaf
        // (the audit convention), array elements recurse with the enclosing
        // key, and non-sensitive leaves pass through verbatim.
        let value = json!({
            "model": "deepseek-v4-flash",
            "messages": [{ "role": "user", "content": "hi" }],
            "tools": [{ "name": "t", "parameters": { "API_KEY": "sk-secret" } }],
            "headers": { "Authorization": "Bearer tok" },
            "nested": [{ "safe": "keep", "token": "drop" }],
        });
        let redacted = super::redact_sensitive_leaves(&value);
        assert_eq!(redacted["model"], "deepseek-v4-flash");
        assert_eq!(redacted["messages"][0]["content"], "hi");
        assert_eq!(redacted["tools"][0]["parameters"]["API_KEY"], REDACTED);
        assert_eq!(redacted["headers"]["Authorization"], REDACTED);
        assert_eq!(redacted["nested"][0]["safe"], "keep");
        assert_eq!(redacted["nested"][0]["token"], REDACTED);
    }

    #[test]
    fn test_redact_tree_mapped_applies_the_string_hook() {
        // The mapped walk feeds EVERY string leaf through the hook —
        // surviving values and the `<redacted>` marker alike — while
        // non-strings pass through untouched and the predicate still sees
        // the same nodes. The identity form stays equal to `redact_tree`.
        let leaf_vocabulary = |path: &str, _value: &serde_json::Value| {
            let leaf = path.rsplit('.').next().unwrap_or(path);
            crate::is_sensitive_key(&leaf.to_ascii_lowercase())
        };
        let value = json!({
            "note": "plain",
            "nested": { "token": "secret", "keep": "visible" },
            "list": ["text", 1, null, false],
        });
        let mapped = super::redact_tree_mapped(&value, &leaf_vocabulary, &mut |text: &str| {
            format!("[{text}]")
        });
        assert_eq!(mapped["note"], "[plain]");
        assert_eq!(mapped["nested"]["token"], format!("[{REDACTED}]"));
        assert_eq!(mapped["nested"]["keep"], "[visible]");
        assert_eq!(mapped["list"][0], "[text]");
        assert_eq!(mapped["list"][1], 1);
        assert!(mapped["list"][2].is_null());
        assert_eq!(mapped["list"][3], false);
        let mut expected = value.clone();
        expected["nested"]["token"] = json!(REDACTED);
        assert_eq!(super::redact_tree(&value, &leaf_vocabulary), expected);
    }

    #[test]
    fn test_redact_walk_paths_reach_deep_leaves_dotted() {
        // The reusable path buffer must hand the predicate the exact dotted
        // path `join(".")` built — deep leaves included. The buffer is an
        // allocation detail, never a semantics change.
        let seen = std::cell::RefCell::new(Vec::new());
        let recorder = |path: &str, _value: &serde_json::Value| {
            seen.borrow_mut().push(path.to_owned());
            false
        };
        let value = json!({ "a": { "b": { "c": "leaf" } }, "top": 1 });
        let _untouched = super::redact_tree(&value, &recorder);
        let seen = seen.into_inner();
        for expected in ["a", "a.b", "a.b.c", "top"] {
            assert!(
                seen.iter().any(|path| path == expected),
                "predicate never saw {expected:?} (saw {seen:?})"
            );
        }
    }

    #[test]
    fn test_redact_walk_paths_match_join_byte_for_byte() {
        // `join(".")` puts a separator BETWEEN components regardless of
        // emptiness: `["", "x"].join(".")` is ".x" and `["a", "", "b"]` is
        // "a..b". The reusable buffer must reproduce those strings byte for
        // byte — the config display face predicates on the whole component
        // list, so a dropped leading dot would silently move its decisions.
        for (tree, mut expected) in [
            (
                json!({ "": { "x": { "y": 1 } }, "k": "v" }),
                vec!["", ".x", ".x.y", "k"],
            ),
            (json!({ "a": { "": { "b": 1 } } }), vec!["a", "a.", "a..b"]),
        ] {
            let seen = std::cell::RefCell::new(Vec::new());
            let recorder = |path: &str, _value: &serde_json::Value| {
                seen.borrow_mut().push(path.to_owned());
                false
            };
            let _untouched = super::redact_tree(&tree, &recorder);
            let mut seen = seen.into_inner();
            seen.sort();
            expected.sort_unstable();
            assert_eq!(
                seen, expected,
                "predicate paths diverged from join(\".\") for {tree}"
            );
        }
    }

    #[test]
    fn test_strip_sensitive_leaves_removes_fields() {
        // Contract 191 request-body face: a credential-shaped FIELD is
        // removed wholesale — neither the name nor the value survives —
        // while sibling structure passes through untouched.
        let value = json!({
            "model": "m",
            "tools": [{ "parameters": { "properties": { "api_key": { "type": "string" }, "q": {} } } }],
            "headers": { "Authorization": "Bearer tok", "accept": "*/*" },
            "list": [{ "token": "drop", "keep": 1 }],
        });
        let stripped = super::strip_sensitive_leaves(&value);
        assert_eq!(stripped["model"], "m");
        let tool = &stripped["tools"][0]["parameters"]["properties"];
        assert!(tool.get("api_key").is_none(), "field removed, not redacted");
        assert_eq!(tool["q"], json!({}));
        assert!(stripped["headers"].get("Authorization").is_none());
        assert_eq!(stripped["headers"]["accept"], "*/*");
        assert!(stripped["list"][0].get("token").is_none());
        assert_eq!(stripped["list"][0]["keep"], 1);
    }

    #[test]
    fn test_is_sensitive_key_covers_prefixed_credential_names() {
        // The exact SENSITIVE_KEYS vocabulary alone misses the shapes real
        // credential names take (a product/vendor prefix + terminal class
        // word). The predicate must catch them while leaving lookalikes
        // (`keyboard`, `tokenize`, a bare unrelated word) clean.
        for name in [
            "api_token",
            "github_token",
            "db_password",
            "aws_secret_access_key",
            "my_service_api_key",
            "x-api-key",
        ] {
            assert!(crate::is_sensitive_key(name), "{name} classifies");
        }
        for name in [
            "keyboard",
            "monkey",
            "tokenize",
            "keynote",
            "secretary",
            "passw0rd",
        ] {
            assert!(
                !crate::is_sensitive_key(name),
                "{name} is not a credential name"
            );
        }
        // The historical exact vocabulary still classifies unchanged.
        for name in ["token", "api_key", "secret", "authorization"] {
            assert!(crate::is_sensitive_key(name), "{name} stays sensitive");
        }
    }

    #[test]
    fn test_is_sensitive_key_redacts_prefixed_leaves_in_trees() {
        // End-to-end through the redact walk: a prefixed credential leaf is
        // replaced, a lookalike leaf survives.
        let value = json!({
            "mcp": { "servers": { "s": { "env": { "API_TOKEN": "sk-live", "GITHUB_TOKEN": "ghp_x", "region": "us" } } } }
        });
        let redacted = super::redact_sensitive_leaves(&value);
        let env = &redacted["mcp"]["servers"]["s"]["env"];
        assert_eq!(env["API_TOKEN"], json!(crate::REDACTED));
        assert_eq!(env["GITHUB_TOKEN"], json!(crate::REDACTED));
        assert_eq!(env["region"], json!("us"));
    }
}
