//! Interactive completion assembly (contract 142).
//!
//! The pure matching lives in `shadow-tui::complete`; this module assembles
//! the candidate universe the interactive loop needs: the project file scan,
//! the slash-candidate sources (dispatcher registry plus invocable skills),
//! the insertion semantics for an applied candidate, and the menu navigation
//! key classification. Everything here is pure or filesystem-read only — no
//! provider, no protocol decisions.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crossterm::event::{Event, KeyCode, KeyEventKind};
use shadow_skills::Skill;
use shadow_tui::complete::{
    CompletionItem, CompletionState, at_query, fuzzy_score, rank_files, slash_query,
};

/// How an applied menu item reaches the prompt (contract 142): commands
/// fall through to submission on Enter, skills insert their label (the
/// body expands at submission), files insert like files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ItemKind {
    /// A registered slash command (`/name`).
    Command,
    /// A discovered SKILL.md: apply inserts only the `/name ` label — the
    /// body expands at submission through [`expand_skill_line`] (contract
    /// 142 revision; the reference semantics: the SKILL.md body never
    /// enters the input box). The body rides in an `Arc` so a
    /// per-keystroke menu refresh clones pointers, never KB-scale skill
    /// bodies, and the submit path resolves the expansion from the SAME
    /// entry.
    Skill {
        /// Frontmatter name.
        name: Arc<str>,
        /// Body with the frontmatter stripped.
        body: Arc<str>,
    },
    /// A project file or directory path.
    File,
    /// A wired MCP server (contract 183): apply leaves `/mcp:<name>` in the
    /// input line as editable text — no submit, no model turn (the host
    /// renders the info panel when the line is submitted).
    McpServer,
}

/// The candidate universe for slash menus (contract 142): the dispatcher
/// registry plus every `user_invocable` skill. Built once at startup.
#[derive(Debug, Clone, Default)]
pub struct CompletionSources {
    /// Slash candidates, label `/name`, best-effort registry order.
    pub slash: Vec<(CompletionItem, ItemKind)>,
}

/// Builds the slash sources (contract 142): every registered command (with
/// its menu description, contract 142 revision) plus every
/// `user_invocable != false` skill; a skill that opts out of user
/// invocation never appears in the menu — and is equally unreachable at
/// submission, since [`expand_skill_line`] resolves against these same
/// sources. `mcp` carries the wired-server reports (contract 183): each
/// becomes a `/mcp:<name>` entry with the single-source description string.
#[must_use]
pub fn build_sources(
    command_entries: &[(String, String)],
    skills: &[Skill],
    mcp: &[shadow_mcp::McpServerReport],
) -> CompletionSources {
    let mut slash: Vec<(CompletionItem, ItemKind)> = command_entries
        .iter()
        .map(|(name, description)| {
            (
                CompletionItem {
                    label: format!("/{name}"),
                    description: description.clone(),
                },
                ItemKind::Command,
            )
        })
        .collect();
    for skill in skills.iter().filter(|skill| skill.user_invocable) {
        slash.push((
            CompletionItem {
                label: format!("/{}", skill.name),
                description: skill.description.clone(),
            },
            ItemKind::Skill {
                name: Arc::from(skill.name.as_str()),
                body: Arc::from(skill.body.as_str()),
            },
        ));
    }
    for report in mcp {
        let (label, description) = report.completion_entry();
        slash.push((CompletionItem { label, description }, ItemKind::McpServer));
    }
    CompletionSources { slash }
}

/// The global skills directory (contract 142 wiring, 171 Option-fix):
/// mirrors the global config layer's platform base (contract 008) so
/// `~/.shadow/skills` (unix) / `%USERPROFILE%\.shadow\skills` (windows)
/// is discovered alongside the project tree. `None` when no home base is
/// determinable — NEVER a cwd-relative fallback (`shadow/skills` would
/// resolve against the process CWD, letting a repository-supplied directory
/// impersonate the operator's global skills; the same defect 159 removed
/// from the instructions loader). Empty environment values count as unset.
#[must_use]
pub fn global_skills_dir() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        global_skills_dir_from(
            std::env::var_os("USERPROFILE")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from),
        )
    }
    #[cfg(not(target_os = "windows"))]
    {
        global_skills_dir_from(
            std::env::var_os("HOME")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from),
        )
    }
}

/// The pure core of [`global_skills_dir`]: joins `home/.shadow/skills`,
/// and no base at all yields `None` rather than a relative path.
#[must_use]
fn global_skills_dir_from(home: Option<PathBuf>) -> Option<PathBuf> {
    Some(home?.join(".shadow").join("skills"))
}

/// Entries the file scan never descends into (contract 142 decision): hidden
/// entries plus the common build/dependency directories.
fn scan_skipped(name: &str) -> bool {
    name.starts_with('.') || name == "target" || name == "node_modules"
}

/// Total-entries cap of one file scan (contract 142 decision): the scan
/// stops as soon as the cap is reached, keeping every keystroke refresh
/// bounded without debounce.
pub const SCAN_ENTRY_CAP: usize = 100;

/// Maximum directory depth of one file scan (contract 142 decision).
pub const SCAN_MAX_DEPTH: usize = 8;

/// Scans the project tree from `root` (contract 142): relative paths with
/// `/` separators, directories carrying a trailing slash, hidden and build
/// directories skipped, capped at [`SCAN_ENTRY_CAP`] entries and
/// [`SCAN_MAX_DEPTH`] levels. Deterministic: entries are visited in
/// sorted order.
#[must_use]
fn scan_project_files(root: &Path) -> Vec<String> {
    let mut out = Vec::new();
    scan_dir(root, root, 0, &mut out);
    out
}

fn scan_dir(root: &Path, dir: &Path, depth: usize, out: &mut Vec<String>) {
    if out.len() >= SCAN_ENTRY_CAP {
        return;
    }
    let Ok(dir_entries) = std::fs::read_dir(dir) else {
        return;
    };
    // Bound the RAW collection too (contract 142, 2026-08-22 revision): a
    // single directory with 100k entries must not be materialized and
    // sorted per keystroke — the first SCAN_ENTRY_CAP OS-ordered entries
    // are enough, the cap bounds work as well as output.
    let mut entries: Vec<std::fs::DirEntry> = Vec::new();
    for entry in dir_entries {
        if entries.len() >= SCAN_ENTRY_CAP {
            break;
        }
        if let Ok(entry) = entry {
            entries.push(entry);
        }
    }
    entries.sort_by_key(std::fs::DirEntry::file_name);
    for entry in entries {
        if out.len() >= SCAN_ENTRY_CAP {
            return;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if scan_skipped(&name) {
            continue;
        }
        let full = entry.path();
        let rel = match full.strip_prefix(root) {
            Ok(rel) => rel.to_string_lossy().into_owned(),
            Err(_) => full.to_string_lossy().into_owned(),
        }
        .replace('\\', "/");
        let is_dir = entry.file_type().is_ok_and(|t| t.is_dir());
        if is_dir {
            out.push(format!("{rel}/"));
            if depth + 1 < SCAN_MAX_DEPTH {
                scan_dir(root, &entry.path(), depth + 1, out);
            }
        } else {
            out.push(rel);
        }
    }
}

/// The text one applied file candidate inserts (contract 142): a directory
/// keeps its `@` and gains a trailing slash for continued drill-down; a file
/// completes the mention with a trailing space, quoted when the path
/// contains spaces.
#[must_use]
fn file_insert_text(path: &str) -> String {
    if path.ends_with('/') {
        return format!("@{path}");
    }
    if path.contains(' ') {
        format!("\"{path}\" ")
    } else {
        format!("{path} ")
    }
}

/// The expanded submission text for one skill (contract 142 revision,
/// mirroring the reference implementation): the SKILL.md body with
/// frontmatter stripped, wrapped in a `<skill>` block, the operator's
/// arguments appended after the closing tag.
#[must_use]
fn skill_submission_text(name: &str, body: &str, args: &str) -> String {
    let args = args.trim();
    if args.is_empty() {
        format!("<skill name=\"{name}\">\n{body}\n</skill>")
    } else {
        format!("<skill name=\"{name}\">\n{body}\n</skill> {args}")
    }
}

/// The submit-time skill expansion (contract 142 revision): a line whose
/// slash token names a user-invocable skill expands to the `<skill>` block
/// (arguments included) — the same block the pre-revision apply step used
/// to build in the input box, assembled once at submission so the input
/// line only ever carries the label. Resolves against the SAME completion
/// sources the menu uses: one registry, and a `user_invocable = false`
/// skill (never in the sources) is equally unreachable by typing its name.
#[must_use]
pub fn expand_skill_line(line: &str, sources: &CompletionSources) -> Option<String> {
    let trimmed = line.trim();
    let token = trimmed.strip_prefix('/')?;
    let (name, args) = token.split_once(char::is_whitespace).unwrap_or((token, ""));
    sources.slash.iter().find_map(|(_, kind)| match kind {
        ItemKind::Skill { name: skill, body } if skill.as_ref() == name => {
            Some(skill_submission_text(skill, body, args))
        }
        _ => None,
    })
}

/// What applying the selected item did to the prompt (contract 142): `Text`
/// means the prompt changed and the line stays unsubmitted; `Submit` means
/// the prompt now holds a command line the caller submits immediately.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApplyOutcome {
    /// The prompt changed; nothing is submitted.
    Text,
    /// The prompt holds a command line to submit now.
    Submit(String),
}

/// The menu navigation keys (contract 142 key semantics): while a menu is
/// open, Up/Down move the selection, Tab applies without submitting, Enter
/// applies (and a command selection then falls through to submission), Esc
/// closes without touching the text. Every other key is ordinary input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyNav {
    /// Move the selection up (wrapping).
    Up,
    /// Move the selection down (wrapping).
    Down,
    /// Apply via Tab: never submits.
    ApplyTab,
    /// Apply via Enter: a command selection falls through to submission.
    ApplyEnter,
    /// Close the menu, keeping the text.
    Close,
}

/// Classifies one terminal event against the menu keys (contract 142):
/// presses only — the enhanced keyboard protocol's releases never navigate.
#[must_use]
pub fn nav_key(event: &Event) -> Option<KeyNav> {
    let Event::Key(key) = event else {
        return None;
    };
    if key.kind != KeyEventKind::Press {
        return None;
    }
    match key.code {
        KeyCode::Up => Some(KeyNav::Up),
        KeyCode::Down => Some(KeyNav::Down),
        KeyCode::Tab => Some(KeyNav::ApplyTab),
        KeyCode::Enter => Some(KeyNav::ApplyEnter),
        KeyCode::Esc => Some(KeyNav::Close),
        _ => None,
    }
}

/// Recomputes the open menu from the prompt (contract 142): a slash token
/// offers commands plus skills through subsequence matching, an `@` token
/// offers ranked project files, anything else closes the menu. `None` means
/// no menu.
#[must_use]
pub fn refresh(
    prompt: &str,
    sources: &CompletionSources,
    cwd: &Path,
) -> Option<(CompletionState, Vec<ItemKind>)> {
    if let Some(query) = slash_query(prompt) {
        let mut matched: Vec<(i64, CompletionItem, ItemKind)> = sources
            .slash
            .iter()
            .filter_map(|(item, kind)| {
                let name = item.label.trim_start_matches('/');
                let score = fuzzy_score(name, &query)?;
                Some((score, item.clone(), kind.clone()))
            })
            .collect();
        matched.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.label.cmp(&b.1.label)));
        if matched.is_empty() {
            return None;
        }
        let items = matched
            .iter()
            .map(|(_, item, _)| item.clone())
            .collect::<Vec<_>>();
        let kinds = matched.into_iter().map(|(_, _, kind)| kind).collect();
        return Some((CompletionState::new(items), kinds));
    }
    if let Some(query) = at_query(prompt) {
        // `@src/foo` drills into the base directory (contract 142): the
        // segments before the last `/` become the scan root, so a deep path
        // is reachable no matter how many entries the repo root has, and
        // candidates re-carry the full prefix.
        let (base, tail) = match query.rsplit_once('/') {
            Some((base, tail)) => (format!("{base}/"), tail.to_owned()),
            None => (String::new(), query.clone()),
        };
        let scan_root = if base.is_empty() {
            cwd.to_path_buf()
        } else {
            cwd.join(&base)
        };
        let ranked: Vec<String> = rank_files(&scan_project_files(&scan_root), &tail)
            .into_iter()
            .map(|path| format!("{base}{path}"))
            .collect();
        if ranked.is_empty() {
            return None;
        }
        let items = ranked
            .iter()
            .map(|path| CompletionItem {
                label: path.clone(),
                description: String::new(),
            })
            .collect::<Vec<_>>();
        let kinds = vec![ItemKind::File; items.len()];
        return Some((CompletionState::new(items), kinds));
    }
    None
}

/// Applies the selected candidate to the prompt (contract 142): files
/// replace the trailing `@token` with the insert text, skills and commands
/// replace the buffer with their label and report
/// [`ApplyOutcome::Submit`] (Enter falls through to submission; submission
/// — not apply — expands a skill's body). `None` when nothing is selected.
///
/// Takes the [`LineEdit`] itself, not a `&mut String`: every arm rewrites
/// the buffer through one editor operation, so the caret is re-anchored
/// inside the same call (the 142 review defect — a `&mut String` bypass
/// left the caret at the old tail and the next insert landed mid-buffer,
/// invisible above the input bar's fold — cannot recur through this
/// signature).
pub fn apply_selection(
    prompt: &mut crate::editing::LineEdit,
    state: &CompletionState,
    kinds: &[ItemKind],
) -> Option<ApplyOutcome> {
    let label = state.selected_label()?.to_owned();
    match kinds.get(state.selected)? {
        ItemKind::File => {
            prompt.replace_text(&truncate_at_token(prompt.text(), '@'));
            prompt.insert(&file_insert_text(&label));
            Some(ApplyOutcome::Text)
        }
        ItemKind::Skill { name, .. } => {
            // Contract 142 revision: apply inserts ONLY the label (with a
            // trailing space for arguments) — the body never enters the
            // input box; submission expands it through `expand_skill_line`.
            // `Submit` makes Enter apply AND submit the line through the
            // same fall-through the command kind uses; Tab ignores the
            // outcome and leaves the label editable.
            let label = format!("/{name} ");
            prompt.replace_text(&label);
            Some(ApplyOutcome::Submit(label))
        }
        ItemKind::Command => {
            prompt.replace_text(&label);
            Some(ApplyOutcome::Submit(label))
        }
        // An MCP entry applies as plain text (contract 183): the line
        // `/mcp:<name>` stays editable (the operator may append a server
        // name) and only the submit router decides the host panel.
        ItemKind::McpServer => {
            prompt.replace_text(&label);
            Some(ApplyOutcome::Text)
        }
    }
}

/// The prompt truncated back to the last `@` token start (line head or after
/// whitespace), so a file application replaces the whole partial mention.
/// Returns the kept prefix instead of mutating: the caller applies it through
/// [`crate::editing::LineEdit::replace_text`], keeping the caret in sync.
fn truncate_at_token(prompt: &str, trigger: char) -> String {
    let chars: Vec<char> = prompt.chars().collect();
    let cut = chars
        .iter()
        .enumerate()
        .filter(|(index, ch)| **ch == trigger && (*index == 0 || chars[index - 1].is_whitespace()))
        .map(|(index, _)| index)
        .next_back();
    match cut {
        Some(index) => chars[..index].iter().collect(),
        None => prompt.to_owned(),
    }
}

/// The pure core of [`global_skills_dir`]'s test battery lives here so the
/// Option semantics (no home → None, never a cwd-relative path) are pinned
/// on every platform — the env-reading wrapper differs per OS, the pure
/// core does not.
#[cfg(test)]
mod global_dir_tests {
    use super::global_skills_dir_from;

    #[test]
    fn test_global_skills_dir_none_without_any_base() {
        // No HOME (or USERPROFILE): None — NEVER a bare "shadow/skills"
        // relative path that would resolve against the process CWD (a
        // repo-supplied directory impersonating the operator's globals; the
        // 159 defect shape, removed here too).
        assert_eq!(global_skills_dir_from(None), None);
    }

    #[test]
    fn test_global_skills_dir_home_shape() {
        let home = std::path::PathBuf::from("/home/op");
        assert_eq!(
            global_skills_dir_from(Some(home.clone())),
            Some(home.join(".shadow").join("skills"))
        );
    }

    #[test]
    fn test_global_skills_dir_windows_shape() {
        // The windows caller passes USERPROFILE as the base: the pure core
        // yields <USERPROFILE>/.shadow/skills.
        let profile = std::path::PathBuf::from(r"C:\Users\op");
        assert_eq!(
            global_skills_dir_from(Some(profile.clone())),
            Some(profile.join(".shadow").join("skills"))
        );
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use crossterm::event::{KeyEvent, KeyModifiers};

    use super::*;
    use crate::editing::LineEdit;

    fn press(code: KeyCode) -> Event {
        Event::Key(KeyEvent::new_with_kind(
            code,
            KeyModifiers::NONE,
            KeyEventKind::Press,
        ))
    }

    fn temp_root(tag: &str) -> (PathBuf, ()) {
        let dir =
            std::env::temp_dir().join(format!("shadow-completion-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("creates temp root");
        (dir, ())
    }

    fn write(path: &Path, rel: &str) {
        let full = path.join(rel);
        fs::create_dir_all(full.parent().expect("parent")).expect("creates dirs");
        fs::write(full, b"x").expect("writes file");
    }

    fn sources_with(names: &[&str]) -> CompletionSources {
        let entries: Vec<(String, String)> = names
            .iter()
            .map(|n| ((*n).to_owned(), String::new()))
            .collect();
        build_sources(&entries, &[], &[])
    }

    #[test]
    fn test_at_token_triggers_file_completion() {
        // An `@` token opens the file menu over the scanned project tree
        // (contract 142): README.md ranks ahead of the nested src/lib.rs for
        // the query "Re".
        let (dir, _guard) = temp_root("at-trigger");
        write(&dir, "README.md");
        write(&dir, "src/lib.rs");
        let sources = sources_with(&["status"]);
        let (state, kinds) = refresh("@Re", &sources, &dir).expect("the @ token opens the menu");
        assert_eq!(state.selected_label(), Some("README.md"));
        assert!(kinds.iter().all(|kind| *kind == ItemKind::File));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_file_candidate_scoring_order() {
        // The score table drives the ranking (contract 142): exact name >
        // prefix > substring, and the list never exceeds 20 entries.
        let (dir, _guard) = temp_root("scoring");
        write(&dir, "main.rs");
        write(&dir, "main.rs.bak");
        write(&dir, "my_main_helper.rs");
        let sources = sources_with(&[]);
        let (state, _) = refresh("@main", &sources, &dir).expect("menu opens");
        let labels: Vec<&str> = state.items.iter().map(|i| i.label.as_str()).collect();
        assert_eq!(
            labels,
            vec!["main.rs", "main.rs.bak", "my_main_helper.rs"],
            "exact > prefix > substring: {labels:?}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_tab_applies_file_candidate_with_trailing_space() {
        // Tab applies the selection without submitting (contract 142): the
        // partial mention is replaced by the completed path plus a space.
        let mut prompt = LineEdit::from_text("@Re");
        let state = CompletionState::new(vec![CompletionItem {
            label: "README.md".to_owned(),
            description: String::new(),
        }]);
        let outcome = apply_selection(&mut prompt, &state, &[ItemKind::File]);
        assert_eq!(outcome, Some(ApplyOutcome::Text));
        assert_eq!(prompt.text(), "README.md ");
        assert_eq!(prompt.cursor(), "README.md ".len(), "caret at the tail");
    }

    #[test]
    fn test_directory_candidate_appends_slash() {
        // A directory application keeps the `@` and adds the trailing slash
        // so the operator drills down (contract 142).
        let mut prompt = LineEdit::from_text("see @src");
        let state = CompletionState::new(vec![CompletionItem {
            label: "src/".to_owned(),
            description: String::new(),
        }]);
        let outcome = apply_selection(&mut prompt, &state, &[ItemKind::File]);
        assert_eq!(outcome, Some(ApplyOutcome::Text));
        assert_eq!(prompt.text(), "see @src/");
        assert_eq!(prompt.cursor(), prompt.text().len(), "caret at the tail");
    }

    #[test]
    fn test_space_path_quoted_on_apply() {
        // A path with spaces is applied quoted (contract 142): the mention
        // survives as one token.
        let mut prompt = LineEdit::from_text("@my");
        let state = CompletionState::new(vec![CompletionItem {
            label: "my notes.txt".to_owned(),
            description: String::new(),
        }]);
        let _ = apply_selection(&mut prompt, &state, &[ItemKind::File]);
        assert_eq!(prompt.text(), "\"my notes.txt\" ");
    }

    #[test]
    fn test_no_match_yields_empty_menu() {
        // No candidate means no menu (contract 142): the loop renders
        // nothing instead of an empty popup.
        let (dir, _guard) = temp_root("no-match");
        write(&dir, "README.md");
        assert!(refresh("@zzz_no_such", &sources_with(&[]), &dir).is_none());
        assert!(refresh("plain prompt", &sources_with(&["status"]), &dir).is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_hidden_and_build_dirs_excluded() {
        // Hidden entries and the build/dependency directories never enter
        // the scan (contract 142 decision).
        let (dir, _guard) = temp_root("hidden");
        write(&dir, ".git/HEAD");
        write(&dir, "target/debug/shadow");
        write(&dir, "node_modules/pkg/index.js");
        write(&dir, "src/i.md");
        let scanned = scan_project_files(&dir);
        assert!(
            scanned.iter().all(|path| {
                !path.starts_with(".git")
                    && !path.starts_with("target")
                    && !path.starts_with("node_modules")
            }),
            "hidden and build dirs excluded: {scanned:?}"
        );
        assert!(scanned.contains(&"src/i.md".to_owned()));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_at_scoped_query_scans_base_directory() {
        // `@src/agent/lo` drills into the base directory (contract 142): the
        // scan roots at src/agent/, so repo-root clutter cannot crowd the
        // deep candidate out through the entry cap — the pre-fix whole-tree
        // scan filled its 100-entry cap with the a*.txt files and offered
        // nothing.
        let (dir, _guard) = temp_root("scoped");
        for i in 0..120 {
            write(&dir, &format!("a{i:03}.txt"));
        }
        write(&dir, "src/agent/loop.rs");
        let sources = sources_with(&[]);
        let (state, kinds) = refresh("@src/agent/lo", &sources, &dir).expect("menu opens");
        assert_eq!(state.selected_label(), Some("src/agent/loop.rs"));
        assert!(kinds.iter().all(|kind| *kind == ItemKind::File));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_slash_opens_menu_listing_commands_and_skills() {
        // The slash menu merges the dispatcher registry with invocable
        // skills; a `user_invocable = false` skill never appears
        // (contract 142).
        let skills = vec![
            skill("deploy", "ship it", true),
            skill("internal", "hidden", false),
        ];
        let sources = build_sources(
            &[
                ("status".to_owned(), String::new()),
                ("help".to_owned(), String::new()),
            ],
            &skills,
            &[],
        );
        let (state, kinds) = refresh("/", &sources, Path::new(".")).expect("menu opens");
        let labels: Vec<&str> = state.items.iter().map(|i| i.label.as_str()).collect();
        assert!(
            labels.contains(&"/status") && labels.contains(&"/deploy"),
            "{labels:?}"
        );
        assert!(!labels.contains(&"/internal"), "opted-out skill hidden");
        assert!(kinds.len() == labels.len());
    }

    #[test]
    fn test_fuzzy_subsequence_matches_command_names() {
        // Subsequence matching over the name field (contract 142): `cmp`
        // reaches `compact`, descriptions never match.
        let sources = build_sources(
            &[
                ("compact".to_owned(), String::new()),
                ("status".to_owned(), String::new()),
            ],
            &[],
            &[],
        );
        let (state, kinds) = refresh("/cmp", &sources, Path::new(".")).expect("menu opens");
        assert_eq!(state.selected_label(), Some("/compact"));
        assert_eq!(kinds.first(), Some(&ItemKind::Command));
    }

    #[test]
    fn test_command_description_rides_the_menu_entry() {
        // Contract 142 revision: a dispatcher entry's description becomes
        // the menu row's description column (the pre-revision assembly
        // dropped it — every built-in rendered description-less).
        let sources = build_sources(
            &[("compact".to_owned(), "Fold the conversation".to_owned())],
            &[],
            &[],
        );
        let entry = sources
            .slash
            .iter()
            .find(|(item, _)| item.label == "/compact")
            .expect("compact entry");
        assert_eq!(entry.0.description, "Fold the conversation");
    }

    #[test]
    fn test_skill_apply_inserts_label_only() {
        // Contract 142 revision: applying a skill inserts ONLY the label
        // plus a space for arguments — the KB-scale body never enters the
        // input box (the pre-revision apply dumped the whole `<skill>`
        // block into the line). Enter submits through the Submit outcome;
        // Tab ignores it and leaves the label editable.
        let mut prompt = LineEdit::from_text("/dep");
        let state = CompletionState::new(vec![CompletionItem {
            label: "/deploy".to_owned(),
            description: String::new(),
        }]);
        let kinds = vec![ItemKind::Skill {
            name: Arc::from("deploy"),
            body: Arc::from("Ship the release."),
        }];
        let outcome = apply_selection(&mut prompt, &state, &kinds);
        assert_eq!(outcome, Some(ApplyOutcome::Submit("/deploy ".to_owned())));
        assert_eq!(prompt.text(), "/deploy ");
        assert_eq!(prompt.cursor(), prompt.text().len(), "caret at the tail");
        // The operator appends arguments to the LABEL, never inside a block.
        prompt.insert("prod");
        assert_eq!(prompt.text(), "/deploy prod");
    }

    #[test]
    fn test_skill_submission_expands_xml_block() {
        // The expansion moved to submission (contract 142 revision): the
        // submitted `/name args` line resolves against the same sources the
        // menu uses and expands to the `<skill>` block with the arguments
        // appended — the persisted user_prompt is the expansion, never the
        // command line.
        let skills = vec![skill("deploy", "ship it", true)];
        let sources = build_sources(&[], &skills, &[]);
        assert_eq!(
            expand_skill_line("/deploy prod fast", &sources).as_deref(),
            Some("<skill name=\"deploy\">\nbody of deploy\n</skill> prod fast")
        );
        assert_eq!(
            expand_skill_line("/deploy", &sources).as_deref(),
            Some("<skill name=\"deploy\">\nbody of deploy\n</skill>")
        );
        // Whitespace-tolerant: trailing space from the label insert, args
        // collapsed to the trimmed form.
        assert_eq!(
            expand_skill_line("  /deploy   prod  ", &sources).as_deref(),
            Some("<skill name=\"deploy\">\nbody of deploy\n</skill> prod")
        );
    }

    #[test]
    fn test_skill_expansion_resolve_rules() {
        // Single-registry resolution (contract 142 revision): only
        // user-invocable skills in the sources expand; unknown names,
        // non-slash lines and opted-out skills never do.
        let skills = vec![
            skill("deploy", "ship it", true),
            skill("internal", "hidden", false),
        ];
        let sources = build_sources(&[], &skills, &[]);
        assert_eq!(expand_skill_line("/internal", &sources), None);
        assert_eq!(expand_skill_line("/nope", &sources), None);
        assert_eq!(expand_skill_line("plain prompt", &sources), None);
        assert_eq!(expand_skill_line("deploy", &sources), None);
        // A COMMAND entry never resolves through the skill path even when
        // its label shares the name space.
        let sources = build_sources(&[("status".to_owned(), String::new())], &[], &[]);
        assert_eq!(expand_skill_line("/status", &sources), None);
    }

    #[test]
    fn test_escape_closes_menu_without_text_change() {
        // Esc closes the menu and never mutates the prompt (contract 142
        // key semantics).
        let prompt = String::from("/cmp");
        assert_eq!(nav_key(&press(KeyCode::Esc)), Some(KeyNav::Close));
        let mut untouched = LineEdit::from_text(prompt.as_str());
        let _ = apply_selection(&mut untouched, &CompletionState::default(), &[]);
        assert_eq!(untouched.text(), prompt, "no selection changes nothing");
    }

    #[test]
    fn test_nav_key_presses_only() {
        // Only key presses navigate (contract 142): releases from the
        // enhanced keyboard protocol and non-key events never do.
        assert_eq!(nav_key(&press(KeyCode::Up)), Some(KeyNav::Up));
        assert_eq!(nav_key(&press(KeyCode::Down)), Some(KeyNav::Down));
        assert_eq!(nav_key(&press(KeyCode::Tab)), Some(KeyNav::ApplyTab));
        assert_eq!(nav_key(&press(KeyCode::Enter)), Some(KeyNav::ApplyEnter));
        let release = Event::Key(KeyEvent::new_with_kind(
            KeyCode::Up,
            KeyModifiers::NONE,
            KeyEventKind::Release,
        ));
        assert_eq!(nav_key(&release), None);
        assert_eq!(nav_key(&Event::Resize(10, 10)), None);
    }

    /// Builds a minimal in-memory skill for source assembly tests.
    fn skill(name: &str, description: &str, invocable: bool) -> Skill {
        Skill {
            name: name.to_owned(),
            description: description.to_owned(),
            when_to_use: None,
            version: None,
            allowed_tools: Vec::new(),
            paths: Vec::new(),
            user_invocable: invocable,
            disable_model_invocation: false,
            source_path: PathBuf::from(format!("/tmp/{name}/SKILL.md")),
            body: format!("body of {name}"),
        }
    }

    fn mcp_report(
        name: &str,
        transport: &'static str,
        tools: &[&str],
    ) -> shadow_mcp::McpServerReport {
        shadow_mcp::McpServerReport {
            name: name.to_owned(),
            transport,
            trusted: false,
            tools: tools.iter().map(|t| (*t).to_owned()).collect(),
        }
    }

    #[test]
    fn test_completion_sources_include_mcp_servers() {
        // Contract 183: every wired server becomes a `/mcp:<name>` entry
        // with the single-source description; server entry order preserved.
        let reports = vec![
            mcp_report("docs-rs", "stdio", &["a"; 8]),
            mcp_report("ctx", "http", &["b"; 5]),
        ];
        let sources = build_sources(&[("status".to_owned(), String::new())], &[], &reports);
        let labels: Vec<&str> = sources
            .slash
            .iter()
            .map(|(item, _)| item.label.as_str())
            .collect();
        assert!(labels.contains(&"/mcp:docs-rs"), "{labels:?}");
        assert!(labels.contains(&"/mcp:ctx"), "{labels:?}");
        let ctx_entry = sources
            .slash
            .iter()
            .find(|(item, _)| item.label == "/mcp:docs-rs")
            .expect("docs-rs entry");
        assert_eq!(ctx_entry.0.description, "MCP · stdio · 8 tools");
        let ctx_entry = sources
            .slash
            .iter()
            .find(|(item, _)| item.label == "/mcp:ctx")
            .expect("ctx entry");
        assert_eq!(ctx_entry.0.description, "MCP · http · 5 tools");
    }

    #[test]
    fn test_mcp_entry_fuzzy_reachable() {
        // The acceptance shape itself: `/d` reaches docs-rs, `/c` reaches
        // context7 through the same subsequence matcher every other entry
        // uses (no special-casing).
        let reports = vec![
            mcp_report("docs-rs", "stdio", &[]),
            mcp_report("context7", "stdio", &[]),
        ];
        let sources = build_sources(&[], &[], &reports);
        for (query, expected) in [("d", "/mcp:docs-rs"), ("c", "/mcp:context7")] {
            let (state, kinds) = refresh(&format!("/{query}"), &sources, Path::new("."))
                .unwrap_or_else(|| panic!("menu opens for {query}"));
            let labels: Vec<&str> = state.items.iter().map(|i| i.label.as_str()).collect();
            assert!(
                labels.contains(&expected),
                "query {query} must reach {expected}: {labels:?}"
            );
            assert!(kinds.iter().any(|k| matches!(k, ItemKind::McpServer)));
        }
    }

    #[test]
    fn test_mcp_entry_apply_is_local_text() {
        // Selecting an MCP entry leaves `/mcp:<name>` editable in the input
        // line — no submit, no model turn (contract 183 decision).
        let reports = vec![mcp_report("docs-rs", "stdio", &[])];
        let sources = build_sources(&[], &[], &reports);
        let (state, kinds) = refresh("/mcp:doc", &sources, Path::new("."))
            .expect("menu opens for the literal prefix");
        let mut prompt = LineEdit::from_text("/mcp:doc");
        let outcome = apply_selection(&mut prompt, &state, &kinds);
        assert_eq!(outcome, Some(ApplyOutcome::Text));
        assert_eq!(prompt.text(), "/mcp:docs-rs");
    }
}
