//! Pure completion matching and menu state (contract 142).
//!
//! No I/O and no business decisions: the interactive host assembles the
//! candidate universe (commands, skills, project files) and feeds the typed
//! prompt through these functions to get a filtered, ranked menu. Two
//! matching algorithms coexist deliberately, mirroring the reference
//! implementations: file candidates use a score table over structured path
//! fields, command/skill names use subsequence fuzzy matching.

/// One menu row: the identity the item applies as (`label`) plus a
/// display-only description that never participates in matching.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletionItem {
    /// The applied text (`/name` for commands and skills, a project path for
    /// files).
    pub label: String,
    /// Display-only description column.
    pub description: String,
}

/// The open menu state: filtered candidates plus the selection cursor.
/// The host owns when the menu opens/closes; this type only moves the
/// cursor and reports the selected label.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CompletionState {
    /// Filtered candidates, ranked best-first.
    pub items: Vec<CompletionItem>,
    /// Selection index into [`Self::items`].
    pub selected: usize,
}

impl CompletionState {
    /// Builds a menu over ranked items (selection starts at the top).
    #[must_use]
    pub fn new(items: Vec<CompletionItem>) -> Self {
        Self { items, selected: 0 }
    }

    /// True when nothing is offered (the host closes the menu).
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Moves the selection up one row, wrapping to the bottom.
    pub fn move_up(&mut self) {
        let len = self.items.len();
        if len == 0 {
            return;
        }
        self.selected = if self.selected == 0 {
            len - 1
        } else {
            self.selected - 1
        };
    }

    /// Moves the selection down one row, wrapping to the top.
    pub fn move_down(&mut self) {
        let len = self.items.len();
        if len == 0 {
            return;
        }
        self.selected = (self.selected + 1) % len;
    }

    /// The selected item's label, when anything is offered.
    #[must_use]
    pub fn selected_label(&self) -> Option<&str> {
        self.items
            .get(self.selected)
            .map(|item| item.label.as_str())
    }
}

/// One live `@` mention in the buffer: the token's byte range and the path it
/// resolves to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MentionToken {
    /// Byte offset where the mention starts — always the `@` itself.
    pub start: usize,
    /// Byte offset just past the token's last character — the replace end.
    pub end: usize,
    /// The path the mention resolves to: escapes already unescaped, a drill
    /// segment (a second `@` after a `/`) folded into its prefix. The menu
    /// ranks against it and the submit face reads it — one spelling for both,
    /// so the two consumers cannot disagree about which file a mention names.
    pub path: String,
}

impl MentionToken {
    /// Whether this mention is shaped like a filesystem path at all.
    ///
    /// A bare word (`@handle`: no separator, no dot) is an abbreviation rather
    /// than a path, so the submit face must read no file for it and warn
    /// nothing when nothing exists. `README` / `Makefile` need no dot, so an
    /// EXISTING regular file is a path regardless — this predicate only picks
    /// the "nothing there, stay quiet" arm.
    #[must_use]
    pub fn looks_like_a_path(&self) -> bool {
        self.path.contains('/') || self.path.contains('.')
    }
}

/// Characters that END a mention body because prose puts them right after a
/// path: sentence punctuation (ASCII plus the CJK fullwidth forms an IME
/// produces) and closing brackets / quotes.
///
/// The ASCII colon is deliberately absent: `C:\` opens a Windows path and
/// `@a.rs:12` is a line selector an operator may type — neither may be cut.
const MENTION_TERMINATORS: [char; 23] = [
    ',', ';', '!', '?', ')', ']', '}', '"', '\'', '，', '。', '、', '；', '：', '！', '？', '）',
    '」', '』', '】', '》', '”', '’',
];

/// Characters that may open a mention from their left: the openers prose wraps
/// a path in — `(@a.rs)` / `「@a.rs」`. Whitespace is the common case and is
/// tested separately by the caller.
fn opens_a_mention(ch: char) -> bool {
    matches!(
        ch,
        '(' | '[' | '{' | '<' | '"' | '\'' | '「' | '『' | '【' | '（' | '“' | '‘'
    )
}

/// True when the byte at `offset` sits behind an odd number of backslashes —
/// the standard escape-parity test (`\\@` is a literal backslash then a real
/// mention; `\@` is a literal `@`).
fn is_escaped(text: &str, offset: usize) -> bool {
    text[..offset]
        .chars()
        .rev()
        .take_while(|ch| *ch == '\\')
        .count()
        % 2
        == 1
}

/// Whether a backslash before `ch` is an ESCAPE rather than a literal
/// backslash.
///
/// Only the characters the grammar reserves need one: whitespace (a token
/// boundary), a [`MENTION_TERMINATORS`] entry (prose punctuation that ends a
/// path), the escape introducer itself, and `@` (dropped as a drill segment
/// after a `/`). Every other `\X` stays BOTH characters — that is what keeps a
/// Windows path (`@C:\Users\me\a.rs`) and a Unix file name carrying a backslash
/// (`@a\b.txt`) naming the file the operator meant.
fn is_reserved_after_backslash(ch: char) -> bool {
    ch == '\\' || ch == '@' || ch.is_whitespace() || MENTION_TERMINATORS.contains(&ch)
}

/// Consumes one mention body starting just past its `@`; returns the byte end
/// and the resolved path.
///
/// `\X` contributes `X` when `X` is one of the characters the grammar reserves
/// (see [`is_reserved_after_backslash`]), which is how a path carrying a space,
/// a `@` or a backslash stays ONE mention; any other `\X` stays both characters
/// so a platform path separator is not eaten. A `@` directly after a `/` is a
/// drill segment (`@crates/x/` + `@comp`) and contributes nothing — that is
/// exactly the shape a directory apply leaves behind.
fn consume_mention_body(text: &str, body_start: usize) -> (usize, String) {
    let mut path = String::new();
    let mut chars = text[body_start..].char_indices().peekable();
    let mut end = text.len();
    while let Some((offset, ch)) = chars.next() {
        let absolute = body_start + offset;
        if ch.is_whitespace() || MENTION_TERMINATORS.contains(&ch) {
            end = absolute;
            break;
        }
        if ch == '\\' {
            // An escape needs a character after it; a trailing backslash with
            // nothing left contributes itself (the operator is mid-typing).
            match chars.peek() {
                Some((_, escaped)) if is_reserved_after_backslash(*escaped) => {
                    path.push(*escaped);
                    chars.next();
                }
                // Not an escape: the backslash is path text (a Windows
                // separator, or a file name carrying one).
                _ => path.push('\\'),
            }
            continue;
        }
        if ch == '@' && path.ends_with('/') {
            continue;
        }
        path.push(ch);
    }
    (end, path)
}

/// Escapes a path so [`mentions_in`] reads it back as the SAME path
/// (REQ-SHADOW-054-APPLY).
///
/// A completion candidate is written into the operator's line and the submit
/// face parses that line with this same module, so the writer and the reader
/// must agree on every reserved character. Both ride
/// [`is_reserved_after_backslash`], so the two cannot drift: escape exactly the
/// characters the reader un-escapes.
#[must_use]
pub fn mention_escape(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for ch in path.chars() {
        if is_reserved_after_backslash(ch) {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

/// Every `@` mention in `text`, in buffer order (REQ-SHADOW-054-TOKEN).
///
/// One scanner backs both public faces: [`at_mention_at`] is this list filtered
/// by the caret, so the completion menu and the submit-time expansion cannot
/// disagree about where a mention starts, where it ends, or which path it
/// names.
///
/// Scanning walks CHAR boundaries — a byte offset +1 inside a multi-byte space
/// (full-width U+3000, NBSP) would panic the slice.
#[must_use]
pub fn mentions_in(text: &str) -> Vec<MentionToken> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(offset) = text[from..].find('@') {
        let at = from + offset;
        from = at + 1;
        let opened = at == 0
            || text[..at]
                .chars()
                .next_back()
                .is_some_and(|prev| prev.is_whitespace() || opens_a_mention(prev));
        if !opened || is_escaped(text, at) {
            continue;
        }
        let (end, path) = consume_mention_body(text, at + 1);
        out.push(MentionToken {
            start: at,
            end,
            path,
        });
        // The body consumed everything up to `end`; a mention inside it was
        // already folded (a drill segment) or is a literal `@` in a file name.
        from = end.max(from);
    }
    out
}

/// The live `@` mention under `caret` (contract 142), or `None` when no
/// mention covers it.
///
/// `caret` is inclusive on BOTH ends: a caret parked right after the last
/// character is still "in" the mention the operator just typed, while a caret
/// past it sits in the next token and closes the mention rather than
/// resurrecting it.
#[must_use]
pub fn at_mention_at(text: &str, caret: usize) -> Option<MentionToken> {
    // Clamp onto a char boundary, not just to the length: this is a `pub` API,
    // so a caller deriving the caret from a display/byte offset can hand in an
    // index inside a multi-byte char. Rounding DOWN keeps the caret inside the
    // char it landed in, which is the token the operator sees.
    let mut caret = caret.min(text.len());
    while caret > 0 && !text.is_char_boundary(caret) {
        caret -= 1;
    }
    mentions_in(text)
        .into_iter()
        .find(|mention| mention.start <= caret && caret <= mention.end)
}

/// The query after a `/` trigger (contract 142): the whole buffer is one
/// slash token (`/`, `/cmp`); once a space is typed the operator left the
/// name field, so the menu hides.
#[must_use]
pub fn slash_query(text: &str) -> Option<String> {
    let trimmed = text.trim_start();
    let rest = trimmed.strip_prefix('/')?;
    if rest.contains(char::is_whitespace) {
        return None;
    }
    Some(rest.to_owned())
}

/// Case-insensitive subsequence fuzzy score (contract 142): every query
/// character must appear in order inside the name; lower is better.
/// Word-boundary hits weigh -10, consecutive runs -5 per carried character,
/// each skipped gap character +2 — so for `dep`, `deploy` (-20: three
/// consecutive hits) outranks `deep` (-25: the p lands one gap later).
#[must_use]
pub fn fuzzy_score(name: &str, query: &str) -> Option<i64> {
    if query.is_empty() {
        // An empty query offers everything, neutrally ranked.
        return Some(0);
    }
    let name_chars: Vec<char> = name.to_lowercase().chars().collect();
    let mut score = 0i64;
    let mut search_from = 0usize;
    let mut prev_hit: Option<usize> = None;
    for qc in query.to_lowercase().chars() {
        let hit = search_from + name_chars[search_from..].iter().position(|&nc| nc == qc)?;
        let boundary = hit == 0 || !name_chars[hit - 1].is_alphanumeric();
        match prev_hit {
            Some(prev) if prev + 1 == hit => score -= 5,
            Some(prev) => score += 2 * (hit - prev - 1) as i64,
            None => {}
        }
        if boundary {
            score -= 10;
        }
        prev_hit = Some(hit);
        search_from = hit + 1;
    }
    Some(score)
}

/// File-candidate score for one query (contract 142): exact file name 100 >
/// file-name prefix 80 > file-name substring 50 > full-path substring 30,
/// with a +10 directory bonus so drill-down targets surface first. Zero
/// means no match.
#[must_use]
pub fn score_path(path: &str, query: &str) -> i64 {
    if query.is_empty() {
        return 1;
    }
    let lowered = path.to_lowercase();
    let query_lowered = query.to_lowercase();
    let file_name = lowered.rsplit('/').next().unwrap_or(&lowered);
    let is_dir = path.ends_with('/');
    let base = if file_name == query_lowered {
        100
    } else if file_name.starts_with(&query_lowered) {
        80
    } else if file_name.contains(&query_lowered) {
        50
    } else if lowered.contains(&query_lowered) {
        30
    } else {
        return 0;
    };
    base + if is_dir { 10 } else { 0 }
}

/// How many file candidates survive ranking (contract 142 decision).
pub const MAX_FILE_CANDIDATES: usize = 20;

/// Ranks project paths against one `@` query: matched paths only, best
/// score first (stable for equal scores), capped at
/// [`MAX_FILE_CANDIDATES`].
#[must_use]
pub fn rank_files(paths: &[String], query: &str) -> Vec<String> {
    let mut scored: Vec<(i64, &String)> = paths
        .iter()
        .filter_map(|path| {
            let score = score_path(path, query);
            (score > 0).then_some((score, path))
        })
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(b.1)));
    scored.truncate(MAX_FILE_CANDIDATES);
    scored.into_iter().map(|(_, path)| path.clone()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_at_query_trigger_boundaries() {
        // The trigger fires only for an @ token at line head or after
        // whitespace (contract 142): mid-word @ stays literal text.
        let q = |text: &str| at_mention_at(text, text.len()).map(|m| m.path);
        assert_eq!(q("@Re").as_deref(), Some("Re"));
        assert_eq!(q("see @rea").as_deref(), Some("rea"));
        assert_eq!(q("src/@na"), None);
        assert_eq!(q("email@x"), None, "a mid-word @ never triggers");
        assert_eq!(q("plain"), None);
        assert_eq!(q("@").as_deref(), Some(""));
    }

    #[test]
    fn test_at_mention_located_by_caret_not_by_buffer_tail() {
        // Contract 142 revision 2026-10-29: the mention is the token under
        // the CARET. The pre-revision form read the buffer's last token, so a
        // mention typed mid-sentence could never open the menu and one typed
        // at the head was invisible to a caret parked elsewhere.
        let text = "see @RE and keep this";
        let at_re = at_mention_at(text, "see @RE".len()).expect("caret inside the mention");
        assert_eq!(at_re.path, "RE");
        assert_eq!((at_re.start, at_re.end), (4, 7));
        assert!(
            at_mention_at(text, text.len()).is_none(),
            "a caret on the token to the right belongs to a token with no @"
        );
    }

    #[test]
    fn test_second_at_carries_the_applied_prefix_as_drill() {
        // A directory apply inserts `@src/` with no separator (that IS the
        // drill-down), so a following `@` lands in the same token. The
        // leading `@` still gates the trigger, and the text between the two
        // `@`s becomes the drill prefix of the query.
        let text = "@crates/shadow-cli/src/@comp";
        let mention = at_mention_at(text, text.len()).expect("the token still starts with @");
        assert_eq!(mention.path, "crates/shadow-cli/src/comp");
        assert_eq!((mention.start, mention.end), (0, text.len()));
    }

    #[test]
    fn test_non_boundary_caret_never_panics() {
        // `at_mention_at` is a `pub` API, so a caller that derives the caret
        // from a display/byte offset can pass an index INSIDE a multi-byte
        // char. The doc promises no char-boundary panic; the pre-revision
        // clamping only capped the length, so `text[..caret]` panicked.
        // Byte 2 is inside the CJK char `\u{4f60}` (bytes 1..4): the caret
        // rounds DOWN to 1, which still sits inside the mention.
        let text = "@\u{4f60}\u{597d}r";
        let mention = at_mention_at(text, 2).expect("the token still carries @");
        assert_eq!(mention.path, "\u{4f60}\u{597d}r");
        assert_eq!((mention.start, mention.end), (0, text.len()));
        // And every byte offset in the string must be safe.
        for caret in 0..=text.len() + 3 {
            let _ = at_mention_at(text, caret);
        }
    }

    #[test]
    fn test_at_inside_a_file_name_is_not_a_drill_prefix() {
        // A nested `@` opens a new segment only when the text before it ends
        // with `/`. Without that test a file whose own name carries an `@`
        // read as "prefix + partial" and became uncompletable: `@my@n` asked
        // for `my` + `n` and matched nothing, where the pre-revision query
        // `my@n` scored `my@notes.txt` 80.
        let q = |text: &str| at_mention_at(text, text.len()).map(|m| m.path);
        assert_eq!(q("@my@n").as_deref(), Some("my@n"));
        assert_eq!(q("@icon@2x").as_deref(), Some("icon@2x"));
        assert_eq!(
            q("@img/@icon@2").as_deref(),
            Some("img/icon@2"),
            "a real drill segment still prefixes, and the @ inside the file name still stays"
        );
    }

    #[test]
    fn test_at_query_multibyte_boundary_safe() {
        // A multi-byte whitespace character (CJK full-width space) before the
        // @ token must slice on a CHAR boundary — byte+1 would panic
        // (contract 142 review fix; this is the IME path).
        assert_eq!(
            at_mention_at(
                "\u{4f60}\u{597d}\u{3000}@rea",
                "\u{4f60}\u{597d}\u{3000}@rea".len()
            )
            .map(|m| m.path)
            .as_deref(),
            Some("rea"),
            "full-width space then @token"
        );
        assert_eq!(
            at_mention_at("a\u{00a0}@x", "a\u{00a0}@x".len())
                .map(|m| m.path)
                .as_deref(),
            Some("x"),
            "NBSP"
        );
        assert_eq!(at_mention_at("\u{3000}", "\u{3000}".len()), None);
    }

    #[test]
    fn test_slash_query_hides_after_space() {
        // The name field ends at the first space (contract 142): the menu
        // hides once the operator starts typing arguments.
        assert_eq!(slash_query("/").as_deref(), Some(""));
        assert_eq!(slash_query("/cmp").as_deref(), Some("cmp"));
        assert_eq!(slash_query("/model x"), None);
        assert_eq!(slash_query("say /hi"), None);
    }

    #[test]
    fn test_mentions_in_returns_every_mention_in_order() {
        // REQ-SHADOW-054-TOKEN: the row carries all its mentions, in buffer
        // order. The submit-time expansion reads THIS list, so a mention that
        // only the caret-search can see would be silently dropped from the
        // context.
        let text = "见 @a.rs 与 @b/c.rs 两处";
        let mentions = mentions_in(text);
        let paths: Vec<&str> = mentions.iter().map(|m| m.path.as_str()).collect();
        assert_eq!(paths, vec!["a.rs", "b/c.rs"], "{mentions:?}");
        assert_eq!((mentions[0].start, mentions[0].end), (4, 9));
        assert_eq!(
            &text[mentions[1].start..mentions[1].end],
            "@b/c.rs",
            "the range covers the @ through the token end"
        );
    }

    #[test]
    fn test_mentions_in_and_at_mention_agree_on_the_same_token() {
        // Both faces ride ONE scanner (REQ-SHADOW-054-TOKEN): the menu's
        // mention and the submit face's mention must be the same bytes, or the
        // menu could complete a path the submit face then refuses to read.
        let text = "explain @src/a.rs and @lib/b.rs, thanks";
        for mention in mentions_in(text) {
            let under_caret = at_mention_at(text, mention.start + 1)
                .expect("a mention start is inside its own mention");
            assert_eq!(under_caret, mention);
        }
        // A caret in the prose between them belongs to neither.
        assert!(at_mention_at(text, "explain".len()).is_none());
    }

    #[test]
    fn test_escaped_space_keeps_one_path() {
        // REQ-SHADOW-054-TOKEN: `\ ` is a literal space inside the path, so an
        // applied path carrying a space stays ONE mention. The alternative
        // (quoting) would put two path spellings in one line while the submit
        // face only understands this one.
        let mentions = mentions_in("@my\\ notes.txt and");
        assert_eq!(mentions.len(), 1, "{mentions:?}");
        assert_eq!(mentions[0].path, "my notes.txt");
        assert_eq!(
            &"@my\\ notes.txt and"[mentions[0].start..mentions[0].end],
            "@my\\ notes.txt"
        );
    }

    #[test]
    fn test_escaped_at_is_literal() {
        // `\@` is a literal at-sign: the operator escapes an abbreviation that
        // must not be read as a mention, and the submit face must agree.
        assert!(mentions_in("\\@handle").is_empty());
        assert_eq!(mentions_in("@a\\@b.md")[0].path, "a@b.md");
        // A real mention after an escaped one still works.
        let mentions = mentions_in("\\@handle then @a.rs");
        assert_eq!(mentions.len(), 1, "{mentions:?}");
        assert_eq!(mentions[0].path, "a.rs");
    }

    #[test]
    fn test_escaped_backslash_is_literal() {
        // `\\` is one literal backslash — the parity rule, not a greedy
        // "escape the next character" rule.
        let mentions = mentions_in("@dir\\\\x.rs");
        assert_eq!(mentions[0].path, "dir\\x.rs");
    }

    #[test]
    fn test_mention_escape_round_trips_every_reserved_character() {
        // REQ-SHADOW-054-APPLY: what the completion menu writes into the line
        // must be what the submit face reads back. Whitespace, a terminator,
        // the escape introducer and an `@` after a slash are all characters
        // the grammar reserves for itself, so each has to survive the round
        // trip as ordinary path text.
        for path in [
            "a b.txt",
            "foo(1).txt",
            "报告（2026）.md",
            "a,b;c!.md",
            "a\\b.txt",
            "src/@scope/x.ts",
            "my dir/notes, final.md",
        ] {
            let text = format!("@{}", mention_escape(path));
            let mentions = mentions_in(&text);
            assert_eq!(mentions.len(), 1, "{path:?} -> {text:?}: {mentions:?}");
            assert_eq!(mentions[0].path, path, "{text:?}");
        }
    }

    #[test]
    fn test_unrecognised_backslash_stays_a_path_separator() {
        // A `\X` where `X` is not one of the characters the grammar reserves is
        // NOT an escape: on Windows `@C:\Users\me\a.rs` must name the file the
        // operator typed, and on Unix a name carrying a backslash must too.
        // Only whitespace, a terminator, a backslash and `@` are escapable.
        let mentions = mentions_in("@C:\\Users\\me\\a.rs");
        assert_eq!(mentions.len(), 1, "{mentions:?}");
        assert_eq!(mentions[0].path, "C:\\Users\\me\\a.rs");
        // The reserved set still escapes, so the round-trip writer keeps
        // working for a path whose real name has a space or a terminator.
        // `(` is an OPENER, not a terminator, so only the closing `)` is
        // escaped — which is exactly what `mention_escape` emits.
        assert_eq!(mentions_in("@a\\ b.txt")[0].path, "a b.txt");
        assert_eq!(mentions_in("@a(1\\).txt")[0].path, "a(1).txt");
    }

    #[test]
    fn test_bare_at_word_is_not_a_path() {
        // REQ-SHADOW-054-BOUND: `@handle` is an abbreviation, not a path. The
        // token face says so, and the submit face then only expands it when a
        // regular file by that name actually exists — `@README` lives in every
        // repository, `@handle` does not, and the difference is not spellable
        // as a lexeme test. Nothing there therefore stays silent.
        let mentions = mentions_in("@handle");
        assert_eq!(mentions.len(), 1);
        assert!(!mentions[0].looks_like_a_path());
        assert!(
            !mentions_in("@README")[0].looks_like_a_path(),
            "a dotless bare word is never path-SHAPED; existence decides"
        );
        assert!(mentions_in("@src/a")[0].looks_like_a_path());
        assert!(mentions_in("@a.rs")[0].looks_like_a_path());
    }

    #[test]
    fn test_cjk_path_mention_spans_whole_path() {
        // A CJK path is a path: nothing in the scanner may treat a non-ASCII
        // char as a boundary.
        let mentions = mentions_in("@文档/设计.md 看看");
        assert_eq!(mentions.len(), 1, "{mentions:?}");
        assert_eq!(mentions[0].path, "文档/设计.md");
    }

    #[test]
    fn test_fullwidth_space_separates_mentions() {
        // IME input produces U+3000; it ends the previous token exactly like an
        // ASCII space, so `甲　@a.rs` is one mention and `@a.rs　@b.rs` is two.
        let text = "甲\u{3000}@a.rs";
        let mentions = mentions_in(text);
        assert_eq!(mentions.len(), 1, "{mentions:?}");
        assert_eq!(mentions[0].start, "甲\u{3000}".len());
        assert_eq!(mentions_in("@a.rs\u{3000}@b.rs").len(), 2);
    }

    #[test]
    fn test_email_like_at_is_not_a_mention() {
        // The `@` must open a word; an address-shaped `a@b.com` never triggers
        // (the pre-142 boundary rule, preserved through the rewrite).
        assert!(mentions_in("mail me at a@b.com").is_empty());
    }

    #[test]
    fn test_mentions_in_empty_line_is_empty() {
        assert!(mentions_in("").is_empty());
        assert!(mentions_in("   ").is_empty());
    }

    #[test]
    fn test_fuzzy_subsequence_scores() {
        // Subsequence matching with word-boundary weighting (contract 142):
        // `dep` hits deploy via three consecutive characters, outranking
        // deep where the p lands one gap later.
        assert_eq!(fuzzy_score("deploy", "deploy"), Some(-35));
        assert!(fuzzy_score("deploy", "dep").is_some());
        assert_eq!(fuzzy_score("deploy", "xyz"), None);
        // `filter_commands` retired (tui TU-10, third-party review
        // 2026-10-07): a zero-consumer parallel ranking face — the cli
        // completion assembles its own menu from `fuzzy_score` directly.
    }

    #[test]
    fn test_score_path_table() {
        // The reference score table (contract 142): exact name > prefix >
        // substring > full-path, directory bonus additive.
        assert_eq!(score_path("main.rs", "main.rs"), 100);
        assert_eq!(score_path("main.rs", "main"), 80);
        assert_eq!(score_path("my_main_helper.rs", "main"), 50);
        assert_eq!(score_path("src/lib/main.rs", "lib/main"), 30);
        assert_eq!(score_path("src/", ""), 1, "empty query matches neutrally");
        // A scanned directory entry carries the trailing slash, so its
        // full-path branch matches its own prefix query plus the dir bonus.
        // A scanned directory entry carries the trailing slash, so its
        // file-name slot is empty and the match lands on the full-path
        // branch plus the dir bonus.
        assert_eq!(score_path("src/", "src"), 40);
        assert_eq!(score_path("src", "src/"), 0, "no path ends before a /");
        assert_eq!(score_path("README.md", "zzz"), 0);
    }

    #[test]
    fn test_rank_files_order_and_cap() {
        // Ranking is best-first and capped (contract 142): exact name beats
        // prefix beats substring, and the list never exceeds 20 entries.
        let paths: Vec<String> = [
            "my_main_helper.rs",
            "main.rs.bak",
            "main.rs",
            "docs/main.md",
        ]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
        let ranked = rank_files(&paths, "main");
        // Scores: "main" is the FILE-NAME PREFIX of main.rs / main.rs.bak /
        // docs/main.md alike (80 — exact equality would need a bare
        // `main`), so those three tie and break alphabetically;
        // my_main_helper.rs only contains (50).
        assert_eq!(
            ranked,
            vec![
                "docs/main.md".to_owned(),
                "main.rs".to_owned(),
                "main.rs.bak".to_owned(),
                "my_main_helper.rs".to_owned(),
            ]
        );
        let many: Vec<String> = (0..50).map(|i| format!("file{i}.rs")).collect();
        assert_eq!(rank_files(&many, "file").len(), MAX_FILE_CANDIDATES);
    }

    #[test]
    fn test_completion_state_wraps() {
        // The selection cursor wraps in both directions (contract 142 key
        // semantics: Up/Down loop with wraparound).
        let mut state = CompletionState::new(vec![
            CompletionItem {
                label: "/status".to_owned(),
                description: String::new(),
            },
            CompletionItem {
                label: "/help".to_owned(),
                description: String::new(),
            },
        ]);
        state.move_down();
        assert_eq!(state.selected_label(), Some("/help"));
        state.move_down();
        assert_eq!(state.selected_label(), Some("/status"), "wraps to top");
        state.move_up();
        assert_eq!(state.selected_label(), Some("/help"), "wraps to bottom");
        let mut empty = CompletionState::default();
        empty.move_down();
        assert!(empty.is_empty());
    }
}
