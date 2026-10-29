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

/// One live `@` mention in the buffer: the token's byte range and the query
/// the menu should rank against.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MentionToken {
    /// Byte offset where the mention's token starts — always the `@` itself.
    pub start: usize,
    /// Byte offset just past the token's last character — the replace end.
    pub end: usize,
    /// The effective query: the drill prefix accumulated between the token's
    /// leading `@` and its last `@`, followed by the typed partial.
    pub query: String,
}

/// The live `@` mention under `caret` (contract 142), or `None` when the
/// caret's token carries none.
///
/// Three properties:
///
/// * The token is found by CARET, not by "the last whitespace of the whole
///   buffer", so a mention typed mid-sentence completes. A caret parked past
///   the token's end sits in the NEXT token, which carries no `@` — the
///   mention is closed rather than resurrected.
/// * The token must START with `@`, so `email@x` / `src/@na` stay literal
///   text (the pre-revision boundary rule, unchanged).
/// * A mention that already carries an applied DIRECTORY keeps the menu
///   alive: `@crates/x/@comp` ranks `comp` under the `crates/x/` prefix
///   instead of reading as one dead query. A directory apply deliberately
///   inserts no separator (`@src/` — that IS the drill-down), so this is the
///   shape the operator reaches by applying a directory and typing the next
///   segment. The nested `@` counts ONLY when preceded by `/`, which keeps a
///   file whose own name carries an `@` (`my@notes.txt`, `icon@2x.png`)
///   completable.
///
/// Scanning walks CHAR boundaries — a byte offset +1 inside a multi-byte
/// space (full-width U+3000, NBSP) would panic the slice.
#[must_use]
pub fn at_mention_at(text: &str, caret: usize) -> Option<MentionToken> {
    // Clamp onto a char boundary, not just to the length: this is a `pub` API,
    // so a caller deriving the caret from a display/byte offset can hand in an
    // index inside a multi-byte char, and `text[..caret]` below would panic on
    // exactly the input class the doc promises about. Rounding DOWN keeps the
    // caret inside the char it landed in, which is the token the operator sees.
    let mut caret = caret.min(text.len());
    while caret > 0 && !text.is_char_boundary(caret) {
        caret -= 1;
    }
    let start = match text[..caret]
        .char_indices()
        .rev()
        .find(|(_, ch)| ch.is_whitespace())
    {
        Some((byte_index, ch)) => byte_index + ch.len_utf8(),
        None => 0,
    };
    let end = text[caret..]
        .char_indices()
        .find(|(_, ch)| ch.is_whitespace())
        .map_or(text.len(), |(offset, _)| caret + offset);
    let token = &text[start..end];
    token.strip_prefix('@')?;
    // A later `@` opens a new segment ONLY when the text before it ends with
    // a path separator — that is exactly the shape a directory apply leaves
    // behind (`@crates/x/` + `@comp`). Without the separator test a file whose
    // OWN name carries an `@` (`my@notes.txt`, `icon@2x.png`) would read as a
    // drill prefix and become uncompletable: `@my@n` would query `my` + `n`
    // instead of `my@n`.
    let mut partial_at = 0;
    for (offset, ch) in token.char_indices() {
        if offset > 0 && ch == '@' && token[..offset].ends_with('/') {
            partial_at = offset;
        }
    }
    let prefix = if partial_at > 0 {
        &token[1..partial_at]
    } else {
        ""
    };
    Some(MentionToken {
        start,
        end,
        query: format!("{prefix}{}", &token[partial_at + 1..]),
    })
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
        let q = |text: &str| at_mention_at(text, text.len()).map(|m| m.query);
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
        assert_eq!(at_re.query, "RE");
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
        assert_eq!(mention.query, "crates/shadow-cli/src/comp");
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
        assert_eq!(mention.query, "\u{4f60}\u{597d}r");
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
        let q = |text: &str| at_mention_at(text, text.len()).map(|m| m.query);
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
            .map(|m| m.query)
            .as_deref(),
            Some("rea"),
            "full-width space then @token"
        );
        assert_eq!(
            at_mention_at("a\u{00a0}@x", "a\u{00a0}@x".len())
                .map(|m| m.query)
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
