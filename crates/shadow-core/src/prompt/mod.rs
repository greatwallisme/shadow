//! Default system-prompt baseline and single-source composition
//! (contract 158).
//!
//! The agent never runs on an empty system prompt: the compiled-in baseline
//! (markdown asset, codex `default.md` form) is always present, and every
//! entry point (`run` / interactive / rpc) assembles its prompt through
//! [`compose_system_prompt`] — the one composition function for the whole
//! harness. Layer order is fixed and the output is byte-stable for identical
//! inputs (the prefix-stability first law, §7.1):
//!
//! ```text
//! baseline (with {{TOOLS}} expanded to "- name: usage" pairs)
//! <user-instructions> … </user-instructions>      (config layer)
//! <project-context> … </project-context>          (159 AGENTS.md chain)
//! <memory> … </memory>                            (160 memory index)
//! <available_skills> … </available_skills>       (171 skills listing)
//! Current working directory: {cwd}
//! Today's date: {YYYY-MM-DD}
//! ```
//!
//! This composite is layer 1 of the three-tier context structure — the
//! stable prefix. Layer 2 (the conversation) appends naturally; layer 3
//! (lazy instruction injection / compaction verbatim / task-list
//! reminders, contracts 172-174) rides the tail-append channel and never
//! touches this prefix.
//!
//! Snapshot discipline (the shared invariant, also binding 160/171): content
//! layers are read from disk once at session assembly; mid-session disk
//! changes do not flow back into the assembled session and take effect next
//! session. The only exemption is 159's AGENTS.md fingerprint rebuild.

use chrono::NaiveDate;

/// The compiled-in baseline markdown (byte-identical copy of
/// `specs/assets/shadow-158-baseline.md`; the asset/compiled-copy equality
/// guard pins the two together).
const BASELINE_MD: &str = include_str!("baseline.md");

/// The standalone `{{TOOLS}}` marker line the baseline's tools section uses.
const TOOLS_MARKER: &str = "{{TOOLS}}";

/// Description lines longer than this are cut at the boundary with an
/// ellipsis (pi keeps each tool to one readable line).
const TOOL_USAGE_MAX_CHARS: usize = 120;

/// The suffix appended when a usage line is truncated.
const ELLIPSIS: &str = "…";

/// Which baseline text the composer expands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BaselineSource {
    /// The compiled-in markdown asset (production).
    Bundled,
    /// A test-injected static baseline; `{{TOOLS}}` expansion and layer
    /// wrapping run the exact same path as production.
    Custom(&'static str),
}

impl BaselineSource {
    /// The baseline text to compose over.
    #[must_use]
    fn text(self) -> &'static str {
        match self {
            Self::Bundled => BASELINE_MD,
            Self::Custom(text) => text,
        }
    }
}

/// The content layers composed over the baseline. Every layer is optional;
/// an empty layer is omitted together with its markers (no empty sections).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PromptLayers<'a> {
    /// Trusted `[project] instructions` joined with newlines (the config
    /// layer; untrusted projects contribute nothing here — the trust gate
    /// stays upstream of composition).
    pub user_instructions: &'a str,
    /// The AGENTS.md chain injection (contract 159's reserved parameter).
    pub project_context: &'a str,
    /// The memory index injection (contract 160's reserved parameter).
    pub memory: &'a str,
    /// The skills listing injection (contract 171's reserved parameter).
    pub skills: &'a str,
    /// The session's working directory (environment tail line 1).
    pub cwd: &'a str,
    /// The session-frozen date (environment tail line 2). Date granularity
    /// is day-level — a timestamp would break the same-day cross-session
    /// prefix for no perceptibility gain.
    pub date: NaiveDate,
}

/// Renders the tool listing in pi's paired form: one `- {name}: {usage}`
/// line per tool. A bare comma-separated name list answers "what exists"
/// but not "how to use"; the paired form answers both in one readable
/// block. The usage line is the first sentence of the tool's description,
/// truncated with an ellipsis when it exceeds [`TOOL_USAGE_MAX_CHARS`]
/// characters.
#[must_use]
pub fn render_tool_listing(names: &[&str], descriptions: &[&str]) -> String {
    let mut out = String::new();
    for (name, description) in names.iter().zip(descriptions.iter()) {
        let usage = first_sentence(description);
        let usage = truncate_chars(&usage, TOOL_USAGE_MAX_CHARS);
        out.push_str("- ");
        out.push_str(name);
        out.push_str(": ");
        out.push_str(&usage);
        out.push('\n');
    }
    out
}

/// Expands `{{TOOLS}}` in the baseline with the registry's paired listing.
/// The marker must occur exactly once: zero occurrences would ship the raw
/// listing nowhere (and a second occurrence would leak a literal marker to
/// the model) — both are composition errors. Trailing newlines are trimmed
/// off the expanded baseline so every appended segment joins on exactly one
/// blank line, never a run of them.
fn expand_tools(baseline: &str, listing: &str) -> Result<String, String> {
    if baseline.matches(TOOLS_MARKER).count() != 1 {
        return Err(format!(
            "baseline must contain the tools marker {TOOLS_MARKER} exactly once"
        ));
    }
    let listing_trimmed = listing.trim_end_matches('\n');
    let expanded = baseline.replacen(TOOLS_MARKER, listing_trimmed, 1);
    Ok(expanded.trim_end().to_owned())
}

/// Composes the full system prompt: baseline with the tool listing expanded,
/// then the non-empty content layers each wrapped in their markers, then the
/// two environment tail lines. Layers are separated by single blank lines;
/// apart from the markers and separators the composer adds and changes
/// nothing — layer text passes through byte-faithful (CRLF and long lines
/// included).
///
/// # Errors
///
/// Returns an error when the baseline does not contain the `{{TOOLS}}`
/// marker exactly once (nothing would have been expanded).
pub fn compose_system_prompt(
    baseline: BaselineSource,
    layers: &PromptLayers<'_>,
    tools: &[(&str, &str)],
) -> Result<String, String> {
    let names: Vec<&str> = tools.iter().map(|(name, _)| *name).collect();
    let descriptions: Vec<&str> = tools.iter().map(|(_, usage)| *usage).collect();
    let listing = render_tool_listing(&names, &descriptions);
    let mut out = expand_tools(baseline.text(), &listing)?;

    // Content layers in fixed order; each empty layer is omitted together
    // with its markers.
    let marked: [(&str, &str); 4] = [
        ("user-instructions", layers.user_instructions),
        ("project-context", layers.project_context),
        ("memory", layers.memory),
        ("available_skills", layers.skills),
    ];
    for (tag, content) in marked {
        if content.is_empty() {
            continue;
        }
        out.push_str("\n\n<");
        out.push_str(tag);
        out.push_str(">\n");
        out.push_str(content);
        out.push_str("\n</");
        out.push_str(tag);
        out.push('>');
    }

    // Environment tail: always the final two lines (cwd unconditionally;
    // the date rides every production assembly).
    out.push_str("\n\nCurrent working directory: ");
    out.push_str(layers.cwd);
    out.push_str("\nToday's date: ");
    out.push_str(&layers.date.format("%Y-%m-%d").to_string());
    out.push('\n');
    Ok(out)
}

/// The first sentence of a tool description: everything up to the first
/// sentence-terminating punctuation (`.` `!` `?`; a terminal `.` is kept as
/// part of the sentence). Text without a terminator is the whole
/// description.
fn first_sentence(text: &str) -> String {
    let trimmed = text.trim();
    match trimmed.find(['.', '!', '?']) {
        Some(idx) => trimmed[..=idx].to_owned(),
        None => trimmed.to_owned(),
    }
}

/// Truncates to at most `max_chars` Unicode scalar values, appending an
/// ellipsis when anything was cut.
fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let cut: String = text.chars().take(max_chars).collect();
    format!("{cut}{ELLIPSIS}")
}

/// The compiled-in baseline text (exposed for the static-compilation guard
/// and the asset/copy equality guard).
#[must_use]
pub fn baseline_text() -> &'static str {
    BASELINE_MD
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A minimal baseline with all five sections so the section-shape
    /// assertions have something cheap to parse.
    const TEST_BASELINE: &str =
        "# Shadow\n\n## Available tools\n\n{{TOOLS}}\n\n## Working principles\n\n- Be precise.\n";

    fn test_layers() -> PromptLayers<'static> {
        PromptLayers {
            user_instructions: "",
            project_context: "",
            memory: "",
            skills: "",
            cwd: "/tmp/proj",
            date: NaiveDate::from_ymd_opt(2026, 8, 26).expect("valid date"),
        }
    }

    fn test_tools() -> Vec<(&'static str, &'static str)> {
        vec![("read", "Read the full contents of a file.")]
    }

    #[test]
    fn test_compose_baseline_present_without_config() {
        // Empty config layers still compose a non-empty prompt with the
        // identity and tool-discipline sections (no more empty system
        // prompts).
        let prompt = compose_system_prompt(
            BaselineSource::Bundled,
            &PromptLayers {
                date: NaiveDate::from_ymd_opt(2026, 8, 26).expect("valid date"),
                ..test_layers()
            },
            &test_tools(),
        )
        .expect("composes");
        assert!(!prompt.is_empty());
        assert!(prompt.contains("# Shadow"));
        assert!(prompt.contains("## Working principles"));
    }

    #[test]
    fn test_compose_layer_order_fixed() {
        // Four content layers plus the environment tail, in fixed order.
        let layers = PromptLayers {
            user_instructions: "USER",
            project_context: "PROJECT",
            memory: "MEMORY",
            skills: "SKILLS",
            ..test_layers()
        };
        let prompt = compose_system_prompt(
            BaselineSource::Custom(TEST_BASELINE),
            &layers,
            &test_tools(),
        )
        .expect("composes");
        let baseline_end = prompt.find("USER").expect("first layer present");
        let positions = [
            prompt.find("USER").expect("user layer"),
            prompt.find("PROJECT").expect("project layer"),
            prompt.find("MEMORY").expect("memory layer"),
            prompt.find("SKILLS").expect("skills layer"),
            prompt.find("Current working directory").expect("tail"),
        ];
        assert_eq!(positions[0], baseline_end);
        assert!(
            positions.windows(2).all(|pair| pair[0] < pair[1]),
            "layer order fixed: {positions:?}"
        );
        assert!(prompt.ends_with("Today's date: 2026-08-26\n"));
    }

    #[test]
    fn test_compose_deterministic_bytes() {
        // Identical inputs compose byte-identical outputs.
        let layers = PromptLayers {
            user_instructions: "u",
            project_context: "p",
            memory: "m",
            skills: "s",
            ..test_layers()
        };
        let first = compose_system_prompt(BaselineSource::Bundled, &layers, &test_tools())
            .expect("composes");
        let second = compose_system_prompt(BaselineSource::Bundled, &layers, &test_tools())
            .expect("composes");
        assert_eq!(first.as_bytes(), second.as_bytes());
    }

    #[test]
    fn test_compose_embeds_registry_tool_names() {
        // The builtin registry's full tool set renders into the tools
        // section of the composed prompt.
        let registry = crate::tooling::builtin_registry();
        let tools: Vec<(String, String)> = registry
            .names()
            .map(|name| {
                let definition = registry
                    .get(name)
                    .expect("registered tool has definition")
                    .definition();
                (definition.name.clone(), definition.description.clone())
            })
            .collect();
        let refs: Vec<(&str, &str)> = tools
            .iter()
            .map(|(name, usage)| (name.as_str(), usage.as_str()))
            .collect();
        let prompt = compose_system_prompt(BaselineSource::Bundled, &test_layers(), &refs)
            .expect("composes");
        for name in registry.names() {
            let expected = format!("- {name}: ");
            assert!(
                prompt.contains(&expected),
                "tool {name} missing from tools section"
            );
        }
    }

    #[test]
    fn test_compose_tools_listing_paired_with_usage() {
        // pi form: every tool is a `- name: usage-first-sentence` line; a
        // bare comma-separated name list never appears; usage lines over
        // 120 chars truncate with an ellipsis.
        let long = "Start a very long sentence that keeps going and going well past the one-hundred-and-twenty character boundary for sure it does exceed it.";
        assert!(long.chars().count() > TOOL_USAGE_MAX_CHARS);
        let tools = [
            ("read", "Read the full contents of a file. Extra sentence."),
            ("long_tool", long),
        ];
        let listing = render_tool_listing(
            &tools.iter().map(|(n, _)| *n).collect::<Vec<_>>(),
            &tools.iter().map(|(_, d)| *d).collect::<Vec<_>>(),
        );
        let lines: Vec<&str> = listing.lines().collect();
        assert_eq!(lines[0], "- read: Read the full contents of a file.");
        let truncated = lines[1];
        let usage = truncated
            .strip_prefix("- long_tool: ")
            .expect("paired form");
        assert!(usage.ends_with(ELLIPSIS));
        assert_eq!(
            usage.chars().count(),
            TOOL_USAGE_MAX_CHARS + ELLIPSIS.chars().count()
        );
        // No bare comma-list form: every line is paired.
        assert!(
            listing
                .lines()
                .all(|line| line.starts_with("- ") && line.contains(": "))
        );
    }

    #[test]
    fn test_compose_env_tail_cwd_and_date_lines() {
        // Environment tail: cwd line + day-granularity date line; the same
        // frozen date composes identical bytes.
        let prompt = compose_system_prompt(
            BaselineSource::Custom(TEST_BASELINE),
            &test_layers(),
            &test_tools(),
        )
        .expect("composes");
        assert!(prompt.contains("\nCurrent working directory: /tmp/proj\n"));
        let date_line = prompt
            .lines()
            .find(|line| line.starts_with("Today's date: "))
            .expect("date line present");
        assert_eq!(date_line, "Today's date: 2026-08-26");
        let again = compose_system_prompt(
            BaselineSource::Custom(TEST_BASELINE),
            &test_layers(),
            &test_tools(),
        )
        .expect("composes");
        assert_eq!(prompt, again);
    }

    #[test]
    fn test_compose_empty_layers_omit_sections() {
        // Empty layers are omitted together with their markers: no empty
        // sections, no stray marker pairs.
        let prompt = compose_system_prompt(
            BaselineSource::Custom(TEST_BASELINE),
            &test_layers(),
            &test_tools(),
        )
        .expect("composes");
        for tag in [
            "user-instructions",
            "project-context",
            "memory",
            "available_skills",
        ] {
            let open = format!("<{tag}>");
            let close = format!("</{tag}>");
            assert!(!prompt.contains(&open), "empty layer {tag} must be absent");
            assert!(!prompt.contains(&close));
        }
        // No double blank lines (empty-section residue).
        assert!(!prompt.contains("\n\n\n"));
    }

    #[test]
    fn test_compose_layer_text_byte_fidelity() {
        // Layer text passes through byte-faithful: CRLF line endings and
        // very long lines survive composition untouched.
        let crlf = "line one\r\nline two\r\n";
        let long_line = "x".repeat(5000);
        let memory = format!("{crlf}{long_line}");
        let layers = PromptLayers {
            memory: &memory,
            ..test_layers()
        };
        let prompt = compose_system_prompt(
            BaselineSource::Custom(TEST_BASELINE),
            &layers,
            &test_tools(),
        )
        .expect("composes");
        assert!(prompt.contains(&memory), "layer text byte-faithful");
        let start = prompt.find("<memory>\n").expect("memory opens");
        let end = prompt.find("\n</memory>").expect("memory closes");
        assert_eq!(&prompt[start + "<memory>\n".len()..end], memory);
    }

    #[test]
    fn test_baseline_contains_instruction_precedence() {
        // The compiled baseline declares the precedence order: system >
        // user > project instruction files > memory.
        let baseline = baseline_text();
        assert!(baseline.contains("this system prompt"));
        assert!(baseline.contains("then the current user request"));
        assert!(baseline.contains("project instruction files"));
        assert!(baseline.contains("then memory notes"));
    }

    #[test]
    fn test_compose_markers_and_tools_placeholder_shape() {
        // All four layers present: marker pairs well-formed, the tools
        // marker replaced, the tail exactly the two env lines.
        let layers = PromptLayers {
            user_instructions: "u",
            project_context: "p",
            memory: "m",
            skills: "s",
            ..test_layers()
        };
        let prompt = compose_system_prompt(
            BaselineSource::Custom(TEST_BASELINE),
            &layers,
            &test_tools(),
        )
        .expect("composes");
        assert!(!prompt.contains(TOOLS_MARKER), "placeholder replaced");
        for tag in [
            "user-instructions",
            "project-context",
            "memory",
            "available_skills",
        ] {
            assert!(prompt.contains(&format!("<{tag}>\n")));
            assert!(prompt.contains(&format!("\n</{tag}>")));
        }
        let cwd_lines = prompt
            .lines()
            .filter(|line| line.starts_with("Current working directory: "))
            .count();
        assert_eq!(cwd_lines, 1, "exactly one cwd tail line");
    }

    #[test]
    fn test_compose_rejects_baseline_without_marker() {
        // A baseline without {{TOOLS}} fails composition instead of
        // shipping a literal marker to the model.
        let bad = "# no marker here\n";
        let result =
            compose_system_prompt(BaselineSource::Custom(bad), &test_layers(), &test_tools());
        result.expect_err("missing marker fails composition");
    }

    #[test]
    fn test_baseline_markdown_compiled_in_structural() {
        // Static-compilation guard: the module source references the
        // markdown asset through include_str! (no runtime string-building
        // of the baseline), and the asset carries the section headers the
        // contract's five-part structure requires.
        let module_source = include_str!("mod.rs");
        assert!(
            module_source.contains("include_str!(\"baseline.md\")"),
            "baseline loads via include_str! of the markdown asset"
        );
        let baseline = baseline_text();
        for section in [
            "# Shadow",
            "## Available tools",
            "## Working principles",
            "## Final answer",
            "## Instruction precedence",
        ] {
            assert!(
                baseline.contains(section),
                "baseline section {section} missing"
            );
        }
    }
}
