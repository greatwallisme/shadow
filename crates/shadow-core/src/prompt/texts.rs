//! Single source for the fixed model-facing text snippets scattered across
//! shadow-core (the centralization contract: every constant prompt fragment
//! that enters the model context lives HERE, not next to its consumer).
//!
//! Two asset classes live under `prompt/`:
//!
//! - `assets/*.md` — SEVEN markdown assets (review NF-6, batch 4b — the
//!   old "two" predated the growth): the 158 baseline (full and minimal
//!   variants), the 160 memory-extraction template, the 180 dream
//!   template, the 027 compact summary, and the 178 partial-compact pair.
//!   The three contracts whose spec pins a byte-identical crate copy
//!   (158 / 160 / 180) ride the asset/copy equality guards; every asset
//!   is covered by the CJK/emoji-free scan guard.
//! - this module — the short inline snippets (lead sentences, guidance
//!   lines, headers, truncation notes) previously defined ad hoc in
//!   `agent`, `compaction`, `memory`, and `prompt/mod` itself.
//!
//! Byte stability is the rule: moving a snippet here changes WHERE it is
//! defined, never WHAT it says — each consumer's spec pins the text, and
//! the guard tests match the literals.
//!
//! The `<system-reminder>` wrapper is deliberately NOT here: it already
//! has a correct cross-crate single source in `shadow-instructions`
//! (a layer BELOW core — re-exporting it here would add a forwarding
//! seam, not remove one).

/// Test-only shared scan target (crate-internal): the CJK Unified Ideograph
/// range both prompt-text guards scan (the English-only model-visible
/// rule). One definition so the asset guard and the texts guard can never
/// drift apart.
#[cfg(test)]
pub(crate) fn has_cjk_char(c: char) -> bool {
    ('\u{4e00}'..='\u{9fff}').contains(&c)
}

/// The task-list reminder's lead sentence (contract 174): the claude-code
/// `messages.ts:3750` reminder-attachment wording verbatim (the tool name
/// adapted to shadow's task-list tool), naming WHY the list reappears so
/// the model reads the tail message as a nudge, not user content.
pub const TASK_REMINDER_LEAD_SENTENCE: &str = "The task tools haven't been used recently. If you're working on tasks that would benefit from tracking progress, consider using TaskCreate to add new tasks and TaskUpdate to update task status (set to in_progress when starting, completed when done). Also consider cleaning up the task list if it has become stale and no longer matches what you are working on. Only use it if it's relevant to the current work. This is just a gentle reminder - please ignore if not applicable. Make sure that you NEVER mention this reminder to the user";

/// The lead-in naming the list that follows the task-list reminder
/// (contract 174): the claude-code `messages.ts:3752` wording verbatim
/// (the tool name adapted), bridging the reminder sentence and the
/// rendered entries.
pub const TASK_LIST_LEAD_IN: &str = "Here are the existing contents of your task list:";

/// The leading sentence a rebuilt summary message opens with (contract
/// 173): the claude-code `prompt.ts:345` compaction summary lead verbatim
/// (the codex `summary_prefix.md` same-shape counterpart). It sits between
/// the `[compacted session summary]` marker line and the summary body so
/// the model knows the conversation continues from a compacted earlier
/// part instead of reading an orphan user text.
pub const SUMMARY_LEAD_SENTENCE: &str = "This session is being continued from a previous conversation that ran out of context. The summary below covers the earlier portion of the conversation.";

/// The summary-generation instruction closing a compaction summary request
/// (contract 027 revision 2026-09-02): the claude-code `getCompactPrompt`
/// family adopted VERBATIM — the no-tools preamble, the 9-section
/// BASE_COMPACT_PROMPT with its `<analysis>` drafting instruction, and the
/// no-tools trailer. Byte-pinned to the `assets/compact-summary.md` crate
/// copy (assembled exactly as CC's `NO_TOOLS_PREAMBLE + BASE + TRAILER`);
/// the asset is the shape source, this constant is the in-binary single
/// source (same discipline as the 158 baseline).
pub const COMPACT_SUMMARY_PROMPT: &str = include_str!("assets/compact-summary.md");

/// The operator-instructions header inside a summary request's trailing
/// instruction message (contract 027 revision): the claude-code
/// `getCompactPrompt` mid-prompt insertion shape verbatim.
pub const COMPACT_ADDITIONAL_INSTRUCTIONS_HEADER: &str = "Additional Instructions:";

/// The text that replaces a stripped image content part in the media-strip
/// request-view projection (contract 198). Model-visible — the constant
/// lives here, never inline at the projection site.
pub const COMPACTION_IMAGE_STRIP_PLACEHOLDER: &str = "[image removed to reduce request size]";

/// The instruction head of the `from`-direction PARTIAL compaction summary
/// request (contract 199): structurally isomorphic to
/// [`COMPACT_SUMMARY_PROMPT`] — the no-tools sentinel, a direction-specific
/// task body, and the Additional Instructions slot the request builder
/// appends. Byte-pinned to the crate asset copy (same discipline as the 158
/// baseline).
pub const PARTIAL_COMPACT_FROM_PROMPT: &str = include_str!("assets/partial-compact-from.md");

/// The instruction head of the `up_to`-direction PARTIAL compaction summary
/// request (contract 199).
pub const PARTIAL_COMPACT_UP_TO_PROMPT: &str = include_str!("assets/partial-compact-up-to.md");

/// The marker line heading a collapsed span's projection message (contract
/// 200). Model-visible — the constant lives here, never inline at the
/// projection site.
pub const COLLAPSE_MARKER: &str = "[collapsed context]";

/// The placeholder a time-based micro-compaction round writes over an aged
/// tool result's body (PRD §7.6 item 7: "replace old tool_result content
/// with placeholder text"). Model-visible, so it lives here — never inline
/// at the elision site.
///
/// The wording carries the three facts the model needs to act correctly:
/// content EXISTED (not an empty result), it was removed by CONTEXT
/// COMPACTION (not by the tool), and re-running the tool recovers it. It
/// deliberately carries no counts, timestamps or thresholds: those are
/// internal bookkeeping, and the event stream — not the conversation —
/// is where they belong.
pub const MICRO_ELIDED_TOOL_OUTPUT: &str = "[tool output elided by context compaction]";

/// The instruction appended to a span's staging summary request (contract
/// 200): a small synchronous one-shot at the turn boundary. Model-visible —
/// constant here, never inline at the staging site.
pub const COLLAPSE_STAGE_PROMPT: &str = "Summarize the tool work in the messages that follow for later reference: keep every file path, command, identifier and result value the conversation may still need; drop narration.";

/// Post-processing of a generated summary body before it enters the
/// rebuilt context (contract 027 revision 2026-09-02): CC's
/// `formatCompactSummary` same-shape — the `<analysis>` drafting block is
/// stripped (it improves generation quality but carries no information
/// once written), a `<summary>` block is rewritten to a `Summary:`
/// section header, and collapsed whitespace is normalized.
#[must_use]
pub fn format_compact_summary(summary: &str) -> String {
    let mut formatted = summary.to_owned();
    if let Some(start) = formatted.find("<analysis>")
        && let Some(end_rel) = formatted[start..].find("</analysis>")
    {
        let end = start + end_rel + "</analysis>".len();
        formatted.replace_range(start..end, "");
    }
    if let Some(start) = formatted.find("<summary>")
        && let Some(end_rel) = formatted[start..].find("</summary>")
    {
        let end = start + end_rel + "</summary>".len();
        let content = formatted[start + "<summary>".len()..start + end_rel]
            .trim()
            .to_owned();
        formatted.replace_range(start..end, &format!("Summary:\n{content}"));
    }
    // One-pass collapse (batch 4c2, third-party review C-15): the old loop
    // ran `contains` + `replace` per iteration, shrinking three-plus
    // newlines one pair at a time — O(n^2) on a summary full of blank
    // runs. The single walk carries a newline-run counter and emits at
    // most two per run, in linear time; CRLF pairs never accumulate a run
    // (the `\r` resets it), matching the old literal-`\n\n\n` match byte
    // for byte.
    let mut collapsed = String::with_capacity(formatted.len());
    let mut run = 0usize;
    for ch in formatted.chars() {
        if ch == '\n' {
            run += 1;
            if run <= 2 {
                collapsed.push('\n');
            }
        } else {
            run = 0;
            collapsed.push(ch);
        }
    }
    collapsed.trim().to_owned()
}

/// First-line header of the `<memory>` layer (contract 160): the absolute
/// store directory the index's relative links resolve against (the read
/// tool resolves relative paths against the project cwd — without this
/// line the links are unreachable).
pub const MEMORY_DIR_HEADER: &str = "Memory directory: ";

/// The main agent's memory-literacy section (contract 160 revision,
/// 2026-09-02; the CC `buildMemoryLines` shape): the behavioral instructions
/// that let the MAIN agent use the memory system itself — saving (the two
/// step rule), the explicit-save gate, the drift caveat, and the
/// plan/task/memory split — instead of leaving every write to the turn-end
/// extraction fork.
pub const MEMORY_LITERACY_SECTION: &str = "\
## Auto memory

You have a persistent, file-based memory system. The directory and current
index are injected above. Build this memory up over time so future sessions
know who the user is, how they like to collaborate, and the context behind
their work.

- If the user explicitly asks you to remember something, save it immediately
  as the type that fits best. If they ask you to forget something, find and
  remove the entry.
- Saving a memory is two steps: write the topic file (frontmatter `name`,
  `description`, `type`), then add ONE index line to `MEMORY.md`
  (`topic-name — one-line hook`, no link syntax). Never write memory content
  directly into `MEMORY.md` — it is regenerated from the topic files'
  `description` frontmatter, so a hand-written line does not survive; to change
  an entry, change that file's `description`. Index lines are truncated after
  200 lines.
- `type` is a closed vocabulary: exactly one of `user` (who the user is),
  `feedback` (how to approach work), `project` (context not derivable from
  the repo), or `reference` (pointers to external systems). Any other word
  (e.g. `finding`, `note`, `todo`) makes the file unparsable: it is kept on
  disk but never indexed, so recall cannot see it.
- The frontmatter `name` is a machine coordinate, not a title: lowercase
  ASCII letters, digits, `-` and `_` only (no spaces), exactly equal to the
  file name without `.md` (`feedback_authoritative_docs.md` →
  `name: feedback_authoritative_docs`). A spaced or mismatched name is
  corrected to the file's own name with a warning — keep them equal so the
  index stays predictable.
- These exclusions apply even when the user explicitly asks you to save:
  anything derivable from the repo, fix recipes, ephemeral task state. Save
  only what was surprising or non-obvious.
- Memory records become stale. Before acting on one, verify it against the
  current state; if a recalled memory conflicts with what you observe now,
  trust what you observe and update or remove the stale memory.
- Use a plan for approach alignment on non-trivial work, tasks for
  in-conversation progress, and memory only for what should outlive
  the current conversation.";

/// The intro sentence opening the skills layer (contract 171): pi's
/// `skills.ts:341` header line verbatim, so the model reads the listing as
/// a capability catalogue rather than unexplained lines.
pub const SKILLS_LAYER_INTRO: &str =
    "The following skills provide specialized instructions for specific tasks.";

/// The note appended when the skill listing is cut at the cap.
pub const SKILL_LISTING_TRUNCATION_NOTE: &str = "[skills listing truncated]";

/// The note appended when the agents listing is cut at the cap (review fix
/// PR-4): the layer formerly borrowed the skills wording, so an overflow
/// announced a skills truncation that never happened — a definite falsehood
/// in the model-visible agents catalogue.
pub const AGENTS_LISTING_TRUNCATION_NOTE: &str = "[agents listing truncated]";

/// The note appended when the `{{TOOLS}}` listing is cut at the cap
/// (review fix PR-2/D2): same cap family as skills/agents, its own wording.
pub const TOOL_LISTING_TRUNCATION_NOTE: &str = "[tool listing truncated]";

/// Consumption guidance line 1: how the model loads a matching skill
/// (pi's wording, skills.ts:342).
pub const SKILL_GUIDANCE_READ: &str =
    "Use the read tool to load a skill's SKILL.md when the task matches its description.";

/// Consumption guidance line 2: how paths referenced inside a SKILL.md
/// resolve (pi's wording, skills.ts:343).
pub const SKILL_GUIDANCE_PATHS: &str = "Resolve relative paths inside a SKILL.md against the skill's directory (the parent directory of SKILL.md) and use that absolute path in tool commands.";

/// The guidance appended to the agents listing (contract 164 review fix
/// F1): the claude-code `AgentTool/prompt.ts` dispatch wording, adapted to
/// shadow's tool name and envelope (the request shape stays the spec's
/// three-source-same `{"agent": ..., "prompt": ...}` form).
pub const AGENTS_GUIDANCE_INVOKE: &str = "When using the task tool, specify the agent parameter to select which agent to use: {\"agent\": \"<name>\", \"prompt\": \"<the task>\"}. If omitted, the general-purpose agent is used.";

/// The one-shot session-title instruction (contract 192): the CC
/// `sessionTitle.ts` shape — short plain-text title, no preamble — so the
/// reply cleans to a display line without JSON parsing at the consumer.
pub const SESSION_TITLE_PROMPT: &str = "You name coding-agent sessions. Reply with a 3-7 word title for the conversation excerpt below. Reply with the title only: no quotes, no explanation, no punctuation at the end.";

/// The per-turn recall selector's system prompt (contract 160 revision,
/// 2026-09-02; the CC `SELECT_MEMORIES_SYSTEM_PROMPT` criteria verbatim):
/// the small model picks at most five clearly-useful topic files from the
/// manifest — uncertain means excluded, an empty return is fine. Relocated
/// verbatim from the memory module (review fix PR-10/D7): this module is
/// the single source for constant model-facing fragments, and the former
/// inline const made the module doc's single-source claim false.
pub const SELECT_MEMORIES_SYSTEM_PROMPT: &str = "You are selecting memories that will be useful to the assistant as it processes the user's query. You will be given the user's query and a list of available memory files with their filenames and descriptions.\n\nReturn a list of filenames for the memories that will clearly be useful (up to 5). Only include memories that you are certain will be helpful based on their name and description.\n- If you are unsure if a memory will be useful in processing the user's query, then do not include it in your list. Be selective and discerning.\n- If there are no memories in the list that would clearly be useful, feel free to return an empty list.\n";

/// Builds the recall selector's request body (contract 160 revision): the
/// selector prompt, then the query and the manifest, then the reply
/// contract — the example reply keeps the model on the bare-stem format
/// (without it, common free-form shapes silently match nothing; contract
/// 160 second revision, finding 11). Single-sourced here with the selector
/// prompt (review fix PR-10/D7); bytes identical to the former inline
/// `format!` at the memory call site.
#[must_use]
pub fn recall_selection_request(query: &str, manifest: &str) -> String {
    format!(
        "{SELECT_MEMORIES_SYSTEM_PROMPT}\n\n## User query\n\n{query}\n\n## Available memory files\n\n{manifest}\n\nReply with up to five filenames, one per line, nothing else. Reply with nothing when none are clearly useful.\n\nExample reply:\nuser-role\nauth-cache"
    )
}

#[cfg(test)]
mod tests {
    use super::{COMPACT_ADDITIONAL_INSTRUCTIONS_HEADER, COMPACT_SUMMARY_PROMPT};
    use std::path::{Path, PathBuf};

    /// File-level exemptions: files whose CJK literals are NOT model-visible
    /// prompt text. Every entry carries its reason (the 072 allowlist
    /// discipline — the exemption list is audited and size-pinned by its
    /// own guard below).
    const CJK_EXEMPT_FILES: &[(&str, &str)] = &[
        // The generated shadow.toml sample: operator-facing config docs
        // (comments inside the raw string), never sent to the model.
        (
            "shadow-cli/src/lib.rs",
            "SAMPLE_CONFIG operator config-doc comments, not model-visible",
        ),
        // Operator-facing elision-row docs and revision comments (the
        // contract-131 preview scenes retired in batch 4a; nothing here is
        // model-visible prompt text).
        (
            "shadow-tui/src/render/mod.rs",
            "operator-facing elision docs/comments, not model-visible",
        ),
    ];

    /// True when the text contains a CJK Unified Ideograph (U+4E00..=U+9FFF).
    /// Char-level scan on the UTF-8 text via `chars()` — no byte-range
    /// heuristics that misfire on multi-byte sequences. The char predicate
    /// is single-sourced in the module-level test support so the sibling
    /// asset guard scans the same set.
    fn has_cjk(text: &str) -> bool {
        text.chars().any(super::has_cjk_char)
    }

    /// Production (non-test) source of one crate: every `.rs` under `src/`
    /// EXCEPT whole-file test modules (`tests.rs` — the workspace's
    /// `#[cfg(test)] mod tests;` convention), truncated at its first
    /// line-level `#[cfg(test)]`.
    fn production_sources(dir: &Path, out: &mut Vec<(PathBuf, String)>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                production_sources(&path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                if path.file_name().is_some_and(|n| n == "tests.rs") {
                    continue;
                }
                let Ok(source) = std::fs::read_to_string(&path) else {
                    continue;
                };
                let production = source
                    .split("\n#[cfg(test)]")
                    .next()
                    .unwrap_or(&source)
                    .to_owned();
                out.push((path, production));
            }
        }
    }

    /// The single string-literal extraction: a char-level scan over the
    /// whole production text (review fix PR-9). The former per-line scan
    /// reset `in_string` on every line, so continuation lines of a
    /// multi-line literal (the `"\` continuation form
    /// `MEMORY_LITERACY_SECTION` itself uses) were scanned as code and
    /// their CJK slipped through the guard. Line comments and block
    /// comments are skipped only outside strings (a `//` inside a literal
    /// is content); `\"` / `\\` escapes keep the pairing honest; char
    /// literals are consumed so a stray `'` cannot desync the quote state
    /// (a lifetime like `'a` carries no closing quote and passes through).
    fn cjk_string_literals(production: &str) -> Vec<String> {
        let mut hits = Vec::new();
        let mut chars = production.chars().peekable();
        let mut in_string = false;
        let mut current = String::new();
        // The char before the scan position (review round hardening): an
        // r/b prefix is only a raw-string introducer at an identifier
        // boundary — the 'r' inside `xor"…"` is an identifier's tail, not a
        // prefix, and consuming from it would blind the scan to the string
        // that follows.
        let mut prev: Option<char> = None;
        while let Some(ch) = chars.next() {
            if in_string {
                match ch {
                    '\\' => {
                        if let Some(escaped) = chars.next() {
                            current.push('\\');
                            current.push(escaped);
                        }
                    }
                    '"' => {
                        if has_cjk(&current) {
                            hits.push(current.clone());
                        }
                        in_string = false;
                        current.clear();
                    }
                    _ => current.push(ch),
                }
            } else if ch == '"' {
                in_string = true;
                current.clear();
            } else if ch == '/' && chars.peek() == Some(&'/') {
                chars.next();
                for skipped in chars.by_ref() {
                    if skipped == '\n' {
                        break;
                    }
                }
            } else if ch == '/' && chars.peek() == Some(&'*') {
                chars.next();
                while let Some(skipped) = chars.next() {
                    if skipped == '*' && chars.peek() == Some(&'/') {
                        chars.next();
                        break;
                    }
                }
            } else if (ch == 'r' || ch == 'b')
                && !prev.is_some_and(|p| p.is_alphanumeric() || p == '_')
            {
                // Raw / byte string prefixes (r"…", r#"…"#, b"…", br#"…"#):
                // their quotes are delimiters, not string content — consume
                // through the terminator so embedded quotes cannot desync
                // the state machine.
                let mut lookahead = chars.clone();
                let mut skip = 0usize; // chars between the prefix and the quote
                let mut hashes = 0usize; // '#' count framing the terminator
                if ch == 'b' && lookahead.peek() == Some(&'r') {
                    lookahead.next();
                    skip += 1;
                }
                while lookahead.peek() == Some(&'#') {
                    lookahead.next();
                    skip += 1;
                    hashes += 1;
                }
                if lookahead.peek() == Some(&'"') {
                    for _ in 0..skip {
                        chars.next();
                    }
                    chars.next();
                    consume_raw_string(&mut chars, hashes, &mut hits);
                }
            } else if ch == '\'' {
                // Char literal — consume it whole so its quote cannot
                // desync the string state. Shapes: '' (empty), 'x'
                // (simple), '\x' (escape). A lifetime ('a, 'static) has no
                // closing quote: when neither a closing quote nor an
                // escape follows, only the apostrophe was real and it
                // passes through.
                let mut lookahead = chars.clone();
                let a = lookahead.next();
                let b = lookahead.next();
                match (a, b) {
                    (Some('\''), _) => {
                        chars.next();
                    }
                    (Some(escaped), Some('\'')) => {
                        chars.next();
                        chars.next();
                        let _ = escaped;
                    }
                    (Some('\\'), _) => {
                        chars.next();
                        let escaped = chars.next();
                        if escaped != Some('\'') && chars.peek() == Some(&'\'') {
                            chars.next();
                        }
                    }
                    _ => {}
                }
            }
            prev = Some(ch);
        }
        hits
    }

    /// Consumes a raw-string body through its closing-quote terminator (a
    /// `"` followed by `hashes` '#' characters) and scans the body for CJK
    /// (review round fix): a raw string carries no escapes, so its body is
    /// ordinary literal text — discarding it re-created the blind spot the
    /// former per-line scanner covered for `r#"中文"#` constants.
    fn consume_raw_string(
        chars: &mut std::iter::Peekable<std::str::Chars<'_>>,
        hashes: usize,
        hits: &mut Vec<String>,
    ) {
        let mut current = String::new();
        loop {
            match chars.next() {
                Some('"') => {
                    let mut closed = 0usize;
                    while chars.peek() == Some(&'#') && closed < hashes {
                        chars.next();
                        closed += 1;
                    }
                    if closed == hashes {
                        if has_cjk(&current) {
                            hits.push(current);
                        }
                        break;
                    }
                    // A quote that fails the terminator framing is body
                    // text; the consumed '#' run shapes nothing the CJK
                    // scan reads.
                    current.push('"');
                }
                None => {
                    if has_cjk(&current) {
                        hits.push(current);
                    }
                    break;
                }
                Some(ch) => current.push(ch),
            }
        }
    }

    #[test]
    fn test_no_cjk_in_model_visible_text_structural() {
        // Structural guard (user's hard rule: model-visible prompt text is
        // English-only): no CJK inside any double-quoted string literal in
        // production sources across the workspace. Exempted files are the
        // audited entries of CJK_EXEMPT_FILES (operator docs / human-review
        // scenes — surfaces that never reach the model context).
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().nth(2);
        let Some(root) = root else {
            panic!("workspace root resolvable from shadow-core manifest");
        };
        let mut violations: Vec<String> = Vec::new();
        let Ok(crates_dir) = std::fs::read_dir(root.join("crates")) else {
            panic!("crates dir readable");
        };
        for crate_dir in crates_dir.flatten() {
            let src = crate_dir.path().join("src");
            if !src.is_dir() {
                continue;
            }
            let mut sources = Vec::new();
            production_sources(&src, &mut sources);
            for (path, production) in sources {
                let relative = path
                    .strip_prefix(root.join("crates"))
                    .map_or_else(|_| path.display().to_string(), |p| p.display().to_string());
                if CJK_EXEMPT_FILES
                    .iter()
                    .any(|(exempt, _)| relative == *exempt)
                {
                    continue;
                }
                for hit in cjk_string_literals(&production) {
                    violations.push(format!("{}: {hit}", path.display()));
                }
            }
        }
        assert!(
            violations.is_empty(),
            "CJK found in model-visible production string literals:\n{}",
            violations.join("\n")
        );
    }

    #[test]
    fn test_cjk_exempt_files_still_exist_and_pin_count() {
        // Self-guard: every exemption points at a real file (a stale entry
        // silently widens the guard's blind spot), every entry carries a
        // real reason, and the count is pinned so a silent addition trips a
        // visible change (the 072 allowlist discipline).
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().nth(2);
        let Some(root) = root else {
            panic!("workspace root resolvable");
        };
        for (exempt, reason) in CJK_EXEMPT_FILES {
            assert!(
                root.join("crates").join(exempt).exists(),
                "exempt file {exempt} exists"
            );
            assert!(
                reason.len() > 20,
                "exemption {exempt} carries an explicit reason"
            );
        }
        assert_eq!(
            CJK_EXEMPT_FILES.len(),
            2,
            "exemption count changed — update this pin together with the new entry's reason"
        );
    }

    #[test]
    fn test_cjk_guard_detects_violations() {
        // The guard has teeth: a synthetic CJK string literal is flagged,
        // a plain literal passes, and a CJK COMMENT is not a hit (comments
        // are skipped — the rule binds model-visible text, not prose).
        assert!(
            !cjk_string_literals("const X: &str = \"中文提示词\";").is_empty(),
            "a CJK string literal is flagged"
        );
        assert!(
            cjk_string_literals("const X: &str = \"plain\";").is_empty(),
            "plain literals pass"
        );
        assert!(
            cjk_string_literals("// 中文注释不出模型").is_empty(),
            "comments are not model-visible text"
        );
    }

    #[test]
    fn test_cjk_guard_detects_multiline_literal_violations() {
        // The PR-9 fix has teeth for the escape shape the former per-line
        // scan missed: a `"\` multi-line literal's continuation lines ride
        // the string state, so CJK there is flagged (the
        // MEMORY_LITERACY_SECTION shape itself).
        let literal = "pub const X: &str = \"\\\n第一行提示词\n第二行提示词\";";
        assert!(
            !cjk_string_literals(literal).is_empty(),
            "CJK on a multi-line literal's continuation lines is flagged"
        );
        assert!(
            cjk_string_literals("let x = 1; // 中文注释不触发\nlet y = 2;").is_empty(),
            "inline comment CJK stays out"
        );
        assert!(
            cjk_string_literals("/* 中文块注释不触发 */ let y = \"ok\";").is_empty(),
            "block comment CJK stays out"
        );
        assert!(
            cjk_string_literals("let c: char = '\"'; let s = \"中文\";")
                .first()
                .is_some_and(|hit| hit == "中文"),
            "a char-literal quote does not desync the pairing"
        );
    }

    #[test]
    fn test_cjk_guard_scans_raw_string_bodies_and_prefix_boundary() {
        // Review round fix: a raw string's body is ordinary literal text —
        // consuming through the terminator must still scan it, or an
        // r#"…"# prompt constant re-creates the blind spot the per-line
        // scanner covered. The prefix is only an introducer at an
        // identifier boundary: the 'r' tail of `xor` does not open a raw
        // string, so the plain literal after it stays scanned.
        assert!(
            !cjk_string_literals("pub const X: &str = r#\"中文提示词\"#;").is_empty(),
            "CJK inside a raw-string body is flagged"
        );
        assert!(
            cjk_string_literals("pub const Y: &str = r#\"ascii only\"#;").is_empty(),
            "a clean raw string stays out"
        );
        assert!(
            !cjk_string_literals("let tail = xor\"中文内容\";").is_empty(),
            "an identifier-ending-in-r does not blind the next literal"
        );
    }

    #[test]
    fn test_recall_selection_request_shape() {
        // The relocated builder (PR-10/D7) keeps the exact bytes the memory
        // call site used to format inline: selector prompt head, query and
        // manifest sections, and the bare-stem example reply.
        let request = super::recall_selection_request("how do I X", "- a.md: A\n- b.md: B");
        assert!(
            request.starts_with(super::SELECT_MEMORIES_SYSTEM_PROMPT),
            "the selector prompt heads the request"
        );
        assert!(request.contains("## User query\n\nhow do I X"));
        assert!(request.contains("## Available memory files\n\n- a.md: A"));
        assert!(request.contains("Example reply:\nuser-role\nauth-cache"));
    }

    #[test]
    fn test_texts_are_english_only() {
        // Every constant in this module is English-only model-facing text.
        use super::*;
        for (name, text) in [
            ("TASK_REMINDER_LEAD_SENTENCE", TASK_REMINDER_LEAD_SENTENCE),
            ("SUMMARY_LEAD_SENTENCE", SUMMARY_LEAD_SENTENCE),
            ("COMPACT_SUMMARY_PROMPT", COMPACT_SUMMARY_PROMPT),
            (
                "COMPACT_ADDITIONAL_INSTRUCTIONS_HEADER",
                COMPACT_ADDITIONAL_INSTRUCTIONS_HEADER,
            ),
            ("MEMORY_DIR_HEADER", MEMORY_DIR_HEADER),
            (
                "SKILL_LISTING_TRUNCATION_NOTE",
                SKILL_LISTING_TRUNCATION_NOTE,
            ),
            ("SKILL_GUIDANCE_READ", SKILL_GUIDANCE_READ),
            ("SKILL_GUIDANCE_PATHS", SKILL_GUIDANCE_PATHS),
            ("AGENTS_GUIDANCE_INVOKE", AGENTS_GUIDANCE_INVOKE),
            (
                "AGENTS_LISTING_TRUNCATION_NOTE",
                AGENTS_LISTING_TRUNCATION_NOTE,
            ),
            ("TOOL_LISTING_TRUNCATION_NOTE", TOOL_LISTING_TRUNCATION_NOTE),
            (
                "SELECT_MEMORIES_SYSTEM_PROMPT",
                SELECT_MEMORIES_SYSTEM_PROMPT,
            ),
            ("MICRO_ELIDED_TOOL_OUTPUT", MICRO_ELIDED_TOOL_OUTPUT),
        ] {
            assert!(!has_cjk(text), "{name} is English-only");
        }
    }

    #[test]
    fn test_compact_summary_prompt_asset_shape() {
        // The verbatim-CC family shape (contract 027 revision 2026-09-02):
        // the assembled prompt carries the no-tools preamble FIRST, the
        // 9-section structure, and the no-tools trailer LAST; the constant
        // is byte-pinned to the asset copy via include_str! (one load, no
        // second copy to drift).
        let prompt = COMPACT_SUMMARY_PROMPT;
        assert!(
            prompt.starts_with("CRITICAL: Respond with TEXT ONLY."),
            "preamble opens the prompt"
        );
        assert!(
            prompt.ends_with("Tool calls will be rejected and you will fail the task."),
            "trailer closes the prompt"
        );
        for section in [
            "1. Primary Request and Intent:",
            "2. Key Technical Concepts:",
            "3. Files and Code Sections:",
            "4. Errors and fixes:",
            "5. Problem Solving:",
            "6. All user messages:",
            "7. Pending Tasks:",
            "8. Current Work:",
            "9. Optional Next Step:",
        ] {
            assert!(
                prompt.contains(section),
                "9-section header present: {section}"
            );
        }
        assert!(
            prompt.contains("wrap your analysis in <analysis> tags"),
            "analysis drafting instruction present"
        );
        assert!(
            prompt.contains("<summary>"),
            "summary block instruction present"
        );
        // The mid-prompt insertion header matches CC's assembly exactly.
        let with_extra =
            format!("{prompt}\n\n{COMPACT_ADDITIONAL_INSTRUCTIONS_HEADER}\nfocus on test output");
        assert!(
            with_extra.contains("\n\nAdditional Instructions:\nfocus on test output"),
            "operator instructions insert mid-prompt with the CC shape"
        );
    }

    #[test]
    fn test_compaction_summary_strips_analysis_and_formats() {
        // CC's formatCompactSummary same-shape: analysis block dropped,
        // summary block rewritten to a `Summary:` header, whitespace
        // collapsed, no XML tags surviving into rebuilt context.
        let raw = "<analysis>\nscratch thoughts\nmore scratch\n</analysis>\n<summary>\n1. Primary Request and Intent:\n   do the thing\n\n2. Key Technical Concepts:\n   - rust\n</summary>";
        let formatted = super::format_compact_summary(raw);
        assert!(!formatted.contains("<analysis>"), "analysis stripped");
        assert!(!formatted.contains("scratch"), "analysis content stripped");
        assert!(
            formatted.starts_with("Summary:\n1. Primary Request and Intent:"),
            "summary block becomes the header: {formatted}"
        );
        assert!(formatted.contains("- rust"), "summary content kept");
        assert!(!formatted.contains("<summary>"), "no XML tag survives");
    }

    #[test]
    fn test_compaction_summary_plain_text_passthrough() {
        // A model that answered without the XML blocks is passed through
        // trimmed and unchanged otherwise (the blocks are best-effort).
        let plain = "1. Primary Request and Intent:\n  plain answer\n";
        assert_eq!(super::format_compact_summary(plain), plain.trim());
    }
}
