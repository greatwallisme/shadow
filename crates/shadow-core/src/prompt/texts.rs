//! Single source for the fixed model-facing text snippets scattered across
//! shadow-core (the centralization contract: every constant prompt fragment
//! that enters the model context lives HERE, not next to its consumer).
//!
//! Two asset classes live under `prompt/`:
//!
//! - `assets/*.md` — the two full markdown prompts (the 158 baseline and
//!   the 160 memory-extraction template), each a byte-identical crate
//!   copy of its reviewed specs/assets finalization asset, pinned by the
//!   asset/copy equality guards.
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
    while formatted.contains("\n\n\n") {
        formatted = formatted.replace("\n\n\n", "\n\n");
    }
    formatted.trim().to_owned()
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
  (`- [Title](file.md) — one-line hook`, under ~150 characters). Never write
  memory content directly into `MEMORY.md` — lines after 200 are truncated.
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
        // Contract-131 one-shot human-review preview scenes (terminal ASCII
        // frames rendered by TestBackend; preview_report has no production
        // caller and nothing there reaches the model context).
        (
            "shadow-tui/src/render/mod.rs",
            "131 human-review preview scenes, not model-visible",
        ),
    ];

    /// True when the byte contains a CJK Unified Ideograph (U+4E00..=U+9FFF).
    /// Char-level scan on the UTF-8 text via `chars()` — no byte-range
    /// heuristics that misfire on multi-byte sequences.
    fn has_cjk(text: &str) -> bool {
        text.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))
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

    /// The single string-literal extraction: one line, inside double quotes,
    /// not a comment. A line containing CJK anywhere else (identifier-shaped
    /// doc prose in tests is excluded by the production split; comments are
    /// filtered here) is not a prompt-text hit.
    fn cjk_string_literals(production: &str) -> Vec<String> {
        let mut hits = Vec::new();
        for line in production.lines() {
            let trimmed = line.trim_start();
            if trimmed.starts_with("//") {
                continue;
            }
            // Extract every double-quoted span on the line; CJK inside one
            // is a model-visible CJK literal.
            let bytes: Vec<char> = trimmed.chars().collect();
            let mut in_string = false;
            let mut current = String::new();
            for ch in bytes {
                match ch {
                    '"' => {
                        if in_string && has_cjk(&current) {
                            hits.push(current.clone());
                        }
                        in_string = !in_string;
                        current.clear();
                    }
                    _ => {
                        if in_string {
                            current.push(ch);
                        }
                    }
                }
            }
        }
        hits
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
