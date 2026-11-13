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
use shadow_core::builtin::listing;
use shadow_skills::Skill;
use shadow_tui::complete::{
    CompletionItem, CompletionState, MentionToken, at_mention_at, fuzzy_score, mention_escape,
    rank_files, slash_query,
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
/// sources. Contract 183 revision: no MCP source — the `/mcp` panel is the
/// only server surface, so the menu never lists server entries.
#[must_use]
pub fn build_sources(command_entries: &[(String, String)], skills: &[Skill]) -> CompletionSources {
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
    CompletionSources { slash }
}

/// The global skills directory (contract 142 wiring, 171 Option-fix):
/// mirrors the global config layer's platform base (contract 008) so
/// `~/.shadow/skills` (unix) / `%USERPROFILE%\.shadow\skills` (windows)
/// is discovered alongside the project tree. The home base resolves from
/// the `shadow_protocol::platform` single source — no local `HOME` /
/// `USERPROFILE` read may reappear here. `None` when no home base is
/// determinable — NEVER a cwd-relative fallback (`shadow/skills` would
/// resolve against the process CWD, letting a repository-supplied directory
/// impersonate the operator's global skills; the same defect 159 removed
/// from the instructions loader).
#[must_use]
pub fn global_skills_dir() -> Option<PathBuf> {
    global_skills_dir_from(shadow_protocol::platform::home_dir())
}

/// The pure core of [`global_skills_dir`]: joins `home/.shadow/skills`,
/// and no base at all yields `None` rather than a relative path.
#[must_use]
fn global_skills_dir_from(home: Option<PathBuf>) -> Option<PathBuf> {
    Some(home?.join(".shadow").join("skills"))
}

/// Whether one typed drill prefix stays inside the project (contract 142
/// revision 2026-10-29b): every segment must be an ordinary name, so `..`,
/// an absolute path, or a Windows drive/UNC root cannot turn the completion
/// menu into a listing of a tree the operator did not open.
#[must_use]
fn base_is_project_relative(base: &str) -> bool {
    let trimmed = base.trim_end_matches('/');
    !trimmed.is_empty()
        && !trimmed.starts_with('/')
        && !trimmed.starts_with('\\')
        && !trimmed.contains(':')
        && trimmed
            .split('/')
            .all(|segment| !segment.is_empty() && segment != ".." && segment != ".")
}

/// Total-entries cap of one file scan (contract 142 decision): the scan
/// stops as soon as the cap is reached, keeping every keystroke refresh
/// bounded without debounce.
pub const SCAN_ENTRY_CAP: usize = 100;

/// How many raw directory entries one scan reads before giving up
/// (contract 142 revision 2026-10-29b).
///
/// This bound exists so a directory with 100k entries is not re-read on every
/// keystroke. It is deliberately far above [`SCAN_ENTRY_CAP`]: the visible cap
/// is applied AFTER the skip filter, so skipped entries (dotfiles, `target/`)
/// must not be able to starve the listing, and sorting before the visible cap
/// is what makes the survivor set deterministic instead of "whichever 100 the
/// filesystem handed back first".
pub const SCAN_RAW_LIMIT: usize = 10_000;

/// The menu's limits on the shared one-level listing.
const MENU_LIMITS: listing::ListingLimits = listing::ListingLimits {
    entries: SCAN_ENTRY_CAP,
    raw: SCAN_RAW_LIMIT,
};

/// Lists the immediate children of `root` (contract 142 revision
/// 2026-10-29): relative paths with `/` separators, directories carrying a
/// trailing slash, hidden and build directories skipped, capped at
/// [`SCAN_ENTRY_CAP`] entries.
///
/// ONE LEVEL ONLY — no recursion. The pre-revision scan was a depth-first
/// walk, so on a repository whose first subdirectory alone holds more than
/// [`SCAN_ENTRY_CAP`] entries the cap filled inside it and every later
/// TOP-LEVEL entry vanished from the menu (measured on this repo: `doc/`,
/// `docs/`, `knowledge/`, `specs/`, `scripts/` were all unreachable at the
/// root while `crates/` itself still listed). Depth was never what made a
/// deep path reachable — the `@base/` drill-down below does that, because
/// the base directory becomes the scan root — so listing one level keeps
/// every directory discoverable at the level where it lives.
///
/// The walk itself lives in `shadow_core::builtin::listing` because the `@`
/// mention fold lists a directory through the SAME rules (REQ-SHADOW-054):
/// a menu that offered an entry the folded listing omits would make the
/// drill-down lie, and two implementations would drift the first time either
/// changed.
///
/// `Err` carries the I/O failure so a drill into an unreadable directory can
/// be REPORTED instead of silently rendering as "no candidates".
fn scan_project_files(root: &Path) -> Result<Vec<String>, ScanError> {
    listing::list_entries(root, MENU_LIMITS)
        .map(|listed| listed.names)
        .map_err(|source| ScanError {
            root: root.to_path_buf(),
            source,
        })
}

/// A directory a scan could not read (contract 142 revision 2026-10-29b):
/// carried out of [`scan_project_files`] so the menu refresh can tell the
/// operator the drill failed instead of showing an empty menu that looks
/// identical to a typo.
#[derive(Debug)]
pub struct ScanError {
    /// The directory that could not be listed.
    pub root: PathBuf,
    /// The underlying failure.
    pub source: std::io::Error,
}

impl std::fmt::Display for ScanError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "cannot list {}: {}", self.root.display(), self.source)
    }
}

/// The text one applied file candidate inserts (REQ-SHADOW-054-APPLY).
///
/// The `@` is KEPT: the submit face reads it back to decide which files to fold
/// into the message, so dropping it would silently turn the mention into plain
/// prose. A directory keeps its trailing slash with no separator — that slash
/// IS the drill-down. Every character the mention grammar reserves for itself
/// (whitespace, a terminator, a backslash, an `@` after `/`) is escaped, so a
/// candidate such as `报告（2026）.md` or `src/@scope/x.ts` parses back to the
/// SAME path at submit time rather than a prefix.
#[must_use]
fn file_insert_text(path: &str) -> String {
    let escaped = mention_escape(path);
    if path.ends_with('/') {
        return format!("@{escaped}");
    }
    format!("@{escaped} ")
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

/// One open completion menu: the ranked candidates, what each candidate
/// applies as, and the buffer range the ranking was computed for.
///
/// The anchor is what lets an apply REFUSE a stale menu (contract 142
/// revision 2026-10-29b): the menu stays open and keeps claiming Tab while
/// the caret moves, so without it a Tab would write the chosen label into
/// whichever token the caret had wandered into.
#[derive(Debug, Clone)]
pub struct MenuState {
    /// Ranked candidates and the selection index.
    pub state: CompletionState,
    /// What each candidate applies as (parallel to `state.items`).
    pub kinds: Vec<ItemKind>,
    /// The mention range this ranking belongs to; `None` for slash menus,
    /// which apply by rewriting the whole buffer.
    pub anchor: Option<std::ops::Range<usize>>,
}

/// The result of one menu refresh: the menu itself plus, when a drill could
/// not be scanned, the failure to REPORT (contract 142 revision 2026-10-29b).
///
/// The two travel together because an unreadable drill root and a query that
/// simply matched nothing both produce no menu — without the error the
/// operator cannot tell a permission failure from a typo, and drilling is now
/// the only way to reach anything below the project root.
#[derive(Debug)]
pub struct Refreshed {
    /// The menu to show, or `None` when nothing matches.
    pub menu: Option<MenuState>,
    /// The directory the drill could not read, when there was one.
    pub scan_error: Option<ScanError>,
}

/// The menu refresh, with a scan failure carried out instead of swallowed.
#[must_use]
pub fn refresh_detailed(
    prompt: &str,
    caret: usize,
    sources: &CompletionSources,
    cwd: &Path,
) -> Refreshed {
    let no_menu = Refreshed {
        menu: None,
        scan_error: None,
    };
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
            return no_menu;
        }
        let items = matched
            .iter()
            .map(|(_, item, _)| item.clone())
            .collect::<Vec<_>>();
        let kinds = matched.into_iter().map(|(_, _, kind)| kind).collect();
        return Refreshed {
            menu: Some(MenuState {
                state: CompletionState::new(items),
                kinds,
                anchor: None,
            }),
            scan_error: None,
        };
    }
    if let Some(mention) = at_mention_at(prompt, caret) {
        let anchor = mention.start..mention.end;
        let query = mention.path;
        // `@src/foo` drills into the base directory (contract 142): the
        // segments before the last `/` become the scan root, so a deep path
        // is reachable no matter how many entries the repo root has, and
        // candidates re-carry the full prefix.
        let (base, tail) = match query.rsplit_once('/') {
            Some((base, tail)) => (format!("{base}/"), tail.to_owned()),
            None => (String::new(), query.clone()),
        };
        // The base is TYPED TEXT, so `../` would walk the menu out of the
        // project (contract 142 revision 2026-10-29b). A completion menu is
        // project-scoped: a drill that escapes cwd yields no menu at all
        // rather than a listing of somebody else's tree.
        if !base.is_empty() && !base_is_project_relative(&base) {
            return no_menu;
        }
        let scan_root = if base.is_empty() {
            cwd.to_path_buf()
        } else {
            cwd.join(&base)
        };
        let scanned = match scan_project_files(&scan_root) {
            Ok(scanned) => scanned,
            Err(error) => {
                return Refreshed {
                    menu: None,
                    scan_error: Some(error),
                };
            }
        };
        let ranked: Vec<String> = rank_files(&scanned, &tail)
            .into_iter()
            .map(|path| format!("{base}{path}"))
            .collect();
        if ranked.is_empty() {
            return no_menu;
        }
        let items = ranked
            .iter()
            .map(|path| CompletionItem {
                label: path.clone(),
                description: String::new(),
            })
            .collect::<Vec<_>>();
        let kinds = vec![ItemKind::File; items.len()];
        return Refreshed {
            menu: Some(MenuState {
                state: CompletionState::new(items),
                kinds,
                anchor: Some(anchor),
            }),
            scan_error: None,
        };
    }
    no_menu
}

/// Applies the selected candidate to the prompt (contract 142 revision
/// 2026-10-29b): a FILE replaces exactly the mention the caret sits in, a
/// skill/command rewrites the buffer with its label and reports
/// [`ApplyOutcome::Submit`] (Enter falls through to submission; submission
/// — not apply — expands a skill's body). `None` when nothing is selected or
/// when the buffer no longer holds the mention this selection was ranked for.
///
/// The menu carries the mention range it was built for (its `anchor`), and
/// the apply is REFUSED when the caret's current mention does not match it: a
/// caret moved off the token (Left/Right/Home/End, Ctrl+A/E/U) leaves a menu
/// that is still open and still claims Tab, and applying it blind wrote the
/// chosen label into whichever token the caret had wandered into — measured
/// as `"@a @b"` becoming `"bbb.md  @b"` after a Home.
///
/// Takes the [`LineEdit`] itself, not a `&mut String`: every arm rewrites
/// the buffer through one editor operation, so the caret is re-anchored
/// inside the same call (the 142 review defect — a `&mut String` bypass
/// left the caret at the old tail and the next insert landed mid-buffer,
/// invisible above the input bar's fold — cannot recur through this
/// signature).
pub fn apply_selection(
    prompt: &mut crate::editing::LineEdit,
    menu: &MenuState,
) -> Option<ApplyOutcome> {
    let label = menu.state.selected_label()?.to_owned();
    match menu.kinds.get(menu.state.selected)? {
        ItemKind::File => {
            // Replace exactly the mention's byte range: the pre-revision form
            // truncated from the last `@` to the END of the buffer, so a
            // mention applied mid-sentence silently ate every character to
            // its right.
            let insert = file_insert_text(&label);
            let MentionToken { start, end, .. } = at_mention_at(prompt.text(), prompt.cursor())?;
            // The menu must belong to THIS mention. A caret that wandered off
            // the anchored token means the ranking no longer describes what
            // is under the caret, so the apply is refused rather than
            // spliced into the wrong place.
            if menu
                .anchor
                .as_ref()
                .is_some_and(|anchor| *anchor != (start..end))
            {
                return None;
            }
            prompt.replace_range(start, end, &insert);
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

    /// Creates a guarded fixture root for `tag`.
    ///
    /// The guard is a real one: cleanup happens in `Drop`, so a failing
    /// assertion (which unwinds past the end-of-body delete) leaks nothing.
    /// It used to return `(PathBuf, ())`, which read as a guard at every call
    /// site while being nothing at all.
    fn temp_root(tag: &str) -> (PathBuf, shadow_testkit::TempDir) {
        let guard = shadow_testkit::TempDir::new(&format!("shadow-completion-{tag}"));
        (guard.path().to_path_buf(), guard)
    }

    fn write(path: &Path, rel: &str) {
        let full = path.join(rel);
        fs::create_dir_all(full.parent().expect("parent")).expect("creates dirs");
        fs::write(full, b"x").expect("writes file");
    }

    fn menu_of(label: &str, kind: ItemKind) -> MenuState {
        MenuState {
            state: CompletionState::new(vec![CompletionItem {
                label: label.to_owned(),
                description: String::new(),
            }]),
            kinds: vec![kind],
            anchor: None,
        }
    }

    /// The menu of one refresh, or `None` — the shape every pre-existing test
    /// asserts on (the scan-failure face is exercised separately).
    fn refresh(
        prompt: &str,
        caret: usize,
        sources: &CompletionSources,
        cwd: &Path,
    ) -> Option<MenuState> {
        refresh_detailed(prompt, caret, sources, cwd).menu
    }

    fn sources_with(names: &[&str]) -> CompletionSources {
        let entries: Vec<(String, String)> = names
            .iter()
            .map(|n| ((*n).to_owned(), String::new()))
            .collect();
        build_sources(&entries, &[])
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
        let menu = refresh("@Re", "@Re".len(), &sources, &dir).expect("the @ token opens the menu");
        assert_eq!(menu.state.selected_label(), Some("README.md"));
        assert!(menu.kinds.iter().all(|kind| *kind == ItemKind::File));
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
        let menu = refresh("@main", "@main".len(), &sources, &dir).expect("menu opens");
        let labels: Vec<&str> = menu.state.items.iter().map(|i| i.label.as_str()).collect();
        assert_eq!(
            labels,
            vec!["main.rs", "main.rs.bak", "my_main_helper.rs"],
            "exact > prefix > substring: {labels:?}"
        );
    }

    #[test]
    fn test_tab_applies_file_candidate_with_trailing_space() {
        // Tab applies the selection without submitting (contract 142): the
        // partial mention is replaced by the completed mention plus a space.
        // The `@` survives (REQ-SHADOW-054-APPLY): it is what tells the submit
        // face that this token names a file to fold in.
        let mut prompt = LineEdit::from_text("@Re");
        let outcome = apply_selection(&mut prompt, &menu_of("README.md", ItemKind::File));
        assert_eq!(outcome, Some(ApplyOutcome::Text));
        assert_eq!(prompt.text(), "@README.md ");
        assert_eq!(prompt.cursor(), "@README.md ".len(), "caret at the tail");
    }

    #[test]
    fn test_directory_candidate_appends_slash() {
        // A directory application keeps the `@` and adds the trailing slash
        // so the operator drills down (contract 142).
        let mut prompt = LineEdit::from_text("see @src");
        let outcome = apply_selection(&mut prompt, &menu_of("src/", ItemKind::File));
        assert_eq!(outcome, Some(ApplyOutcome::Text));
        assert_eq!(prompt.text(), "see @src/");
        assert_eq!(prompt.cursor(), prompt.text().len(), "caret at the tail");
    }

    #[test]
    fn test_space_path_escaped_on_apply() {
        // A path with spaces is applied with the spaces ESCAPED (REQ-SHADOW-
        // 054-APPLY). Quoting was the pre-054 shape; it put a second path
        // spelling on the line while the mention grammar only understands the
        // backslash form, so a quoted apply produced a mention the submit face
        // could not read back.
        let mut prompt = LineEdit::from_text("@my");
        let _ = apply_selection(&mut prompt, &menu_of("my notes.txt", ItemKind::File));
        assert_eq!(prompt.text(), "@my\\ notes.txt ");
        // The round trip is the point: what the apply writes, the grammar reads
        // back as the SAME path.
        let mention = shadow_tui::complete::mentions_in(prompt.text())
            .into_iter()
            .next()
            .expect("the applied text is a mention");
        assert_eq!(mention.path, "my notes.txt");
    }

    #[test]
    fn test_special_char_path_round_trips_on_apply() {
        // REQ-SHADOW-054-APPLY: the apply output must re-parse to the SAME
        // path for every character the grammar reserves. A name carrying a
        // terminator (the fullwidth `）` an IME produces, or ASCII `)`/`,`),
        // a backslash, or an `@` after a slash would otherwise resolve to a
        // prefix (or be dropped silently as a bare word), so the file the
        // operator picked never reaches the model.
        for path in [
            "foo(1).txt",
            "报告（2026）.md",
            "notes, final.md",
            "src/@scope/x.ts",
        ] {
            let mut prompt = LineEdit::from_text("@");
            let _ = apply_selection(&mut prompt, &menu_of(path, ItemKind::File));
            let mention = shadow_tui::complete::mentions_in(prompt.text())
                .into_iter()
                .next()
                .unwrap_or_else(|| panic!("{path:?} applies as a mention"));
            assert_eq!(mention.path, path, "{:?}", prompt.text());
        }
    }

    #[test]
    fn test_second_mention_after_directory_opens_its_own_menu() {
        // The operator's report (2026-10-29): a directory apply leaves
        // `@crates/x/` with NO separator (the drill-down discipline), so the
        // next `@` used to glue onto the same token and the menu never opened
        // — `@crates/x/@comp` read as one query for `crates/x/@comp`.
        // The token's LAST `@` now opens the mention, so the second one
        // completes against the whole line.
        let (dir, _guard) = temp_root("second-at");
        write(&dir, "crates/shadow-cli/src/completion.rs");
        let sources = sources_with(&[]);
        let line = "@crates/shadow-cli/src/@comp";
        let menu =
            refresh(line, line.len(), &sources, &dir).expect("the second @ opens its own menu");
        assert_eq!(
            menu.state.selected_label(),
            Some("crates/shadow-cli/src/completion.rs")
        );
        assert!(menu.kinds.iter().all(|kind| *kind == ItemKind::File));
    }

    #[test]
    fn test_mid_sentence_mention_completes_and_keeps_its_tail() {
        // The caret locates the token (contract 142 revision 2026-10-29), so
        // a mention typed mid-sentence completes; applying it replaces ONLY
        // the mention's range — the pre-revision form truncated to the end of
        // the buffer and destroyed everything to the right of the `@`.
        let (dir, _guard) = temp_root("mid-sentence");
        write(&dir, "README.md");
        let sources = sources_with(&[]);
        let mut prompt = LineEdit::from_text("see @RE and keep this tail");
        // Caret right after "RE" (byte 7).
        let caret = "see @RE".len();
        prompt.replace_range(caret, caret, "");
        let menu =
            refresh(prompt.text(), prompt.cursor(), &sources, &dir).expect("mid-sentence menu");
        assert_eq!(menu.state.selected_label(), Some("README.md"));
        let _ = apply_selection(&mut prompt, &menu);
        assert_eq!(prompt.text(), "see @README.md  and keep this tail");
        assert_eq!(
            prompt.cursor(),
            "see @README.md ".len(),
            "caret lands after the insertion, before the preserved tail"
        );
    }

    #[test]
    fn test_mention_closes_once_caret_leaves_the_token() {
        // A caret parked past the token's end belongs to the NEXT token, which
        // carries no `@` — the mention is closed rather than resurrected from
        // a token the caret has left.
        let (dir, _guard) = temp_root("caret-left");
        write(&dir, "README.md");
        let sources = sources_with(&[]);
        let line = "see @README trailing";
        assert!(
            refresh(line, line.len(), &sources, &dir).is_none(),
            "caret on the token to the right of the mention"
        );
        assert!(
            refresh(line, "see @RE".len(), &sources, &dir).is_some(),
            "caret inside the mention keeps it live"
        );
    }

    #[test]
    fn test_root_listing_reaches_every_top_level_directory() {
        // Contract 142 revision 2026-10-29: the scan lists ONE level. The
        // pre-revision depth-first walk filled the 100-entry cap inside the
        // first alphabetically-early subdirectory, so later TOP-LEVEL entries
        // were unreachable from the root (measured on this repository: `doc/`,
        // `docs/`, `knowledge/`, `specs/`, `scripts/` all missed while
        // `crates/` listed).
        let (dir, _guard) = temp_root("root-listing");
        // An alphabetically early subtree that alone exceeds the cap — the
        // exact shape that starved the old walk.
        for i in 0..(SCAN_ENTRY_CAP + 20) {
            write(&dir, &format!("aaa/f{i:04}.txt"));
        }
        write(&dir, "doc/note.md");
        write(&dir, "specs/capability.spec.md");
        let scanned = scan_project_files(&dir).expect("root is readable");
        assert_eq!(
            scanned,
            vec!["aaa/".to_owned(), "doc/".to_owned(), "specs/".to_owned()],
            "every top-level entry listed, exactly one level deep: {scanned:?}"
        );
    }

    #[test]
    fn test_directory_drill_down_still_reaches_deep_paths() {
        // The drill-down is what makes a deep path reachable now that the
        // scan is one level: `@base/` roots the NEXT listing at `base`, so
        // nested levels are reached one step at a time.
        let (dir, _guard) = temp_root("drill");
        write(&dir, "src/agent/loop.rs");
        let sources = sources_with(&[]);
        let root = refresh("@src", "@src".len(), &sources, &dir).expect("level 1");
        assert_eq!(root.state.selected_label(), Some("src/"));
        let level2 = refresh("@src/", "@src/".len(), &sources, &dir).expect("level 2");
        assert_eq!(level2.state.selected_label(), Some("src/agent/"));
        let level3 = refresh("@src/agent/", "@src/agent/".len(), &sources, &dir).expect("level 3");
        assert_eq!(level3.state.selected_label(), Some("src/agent/loop.rs"));
    }

    #[test]
    fn test_apply_refuses_a_menu_whose_mention_the_caret_left() {
        // A caret moved off the anchored token (Left/Right/Home/End, Ctrl+A/E/U)
        // leaves the menu open and still claiming Tab (contract 142 revision
        // 2026-10-29b). Applying it blind wrote the label ranked for `@b`
        // over `@a` — measured as `"@a @b"` becoming `"bbb.md  @b"`.
        let mut prompt = LineEdit::from_text("@a @b");
        let anchored = MenuState {
            state: CompletionState::new(vec![CompletionItem {
                label: "bbb.md".to_owned(),
                description: String::new(),
            }]),
            kinds: vec![ItemKind::File],
            anchor: Some(3..5),
        };
        prompt.line_home();
        assert_eq!(
            apply_selection(&mut prompt, &anchored),
            None,
            "a stale menu must refuse rather than overwrite another token"
        );
        assert_eq!(prompt.text(), "@a @b", "the buffer is untouched");
    }

    #[test]
    fn test_apply_refuses_when_the_caret_sits_in_no_mention() {
        // The other half of the same defect: with the caret parked in a token
        // that carries no `@`, the old fallback INSERTED the path at the caret
        // — measured as `"@RE extra"` becoming `"@RE extraREADME.md "`.
        let mut prompt = LineEdit::from_text("@RE extra");
        prompt.line_end();
        let anchored = menu_of("README.md", ItemKind::File);
        assert_eq!(
            apply_selection(&mut prompt, &anchored),
            None,
            "an apply with no live mention is refused, never spliced in"
        );
        assert_eq!(prompt.text(), "@RE extra");
    }

    #[test]
    fn test_root_listing_is_deterministic_above_the_cap() {
        // The raw collection is sorted BEFORE the visible cap and BEFORE the
        // skip filter (contract 142 revision 2026-10-29b): otherwise which
        // entries survive depends on readdir order, so the same directory
        // listed a different subset on a different filesystem.
        let (dir, _guard) = temp_root("deterministic");
        for i in 0..(SCAN_ENTRY_CAP + 30) {
            write(&dir, &format!("f{i:04}.txt"));
        }
        // Skipped entries must not eat visible slots either.
        for i in 0..50 {
            write(&dir, &format!(".hidden{i:03}"));
        }
        let scanned = scan_project_files(&dir).expect("root is readable");
        assert_eq!(scanned.len(), SCAN_ENTRY_CAP, "{scanned:?}");
        assert_eq!(
            scanned.first().map(String::as_str),
            Some("f0000.txt"),
            "the ALPHABETICALLY first entries survive, not the OS-order first"
        );
        assert!(
            scanned.iter().all(|path| !path.starts_with('.')),
            "no skipped entry leaks into the listing: {scanned:?}"
        );
    }

    #[test]
    fn test_unreadable_drill_root_is_reported_not_silent() {
        // A drill into a directory that cannot be read used to return an empty
        // listing, so the menu closed identically to a typo (contract 142
        // revision 2026-10-29b). The failure now rides out of the refresh.
        let (dir, _guard) = temp_root("unreadable");
        write(&dir, "docs/note.md");
        let sources = sources_with(&[]);
        // `docs/` exists; `docss/` does not — the shape a typo produces.
        let refreshed = refresh_detailed("@docss/", "@docss/".len(), &sources, &dir);
        assert!(refreshed.menu.is_none(), "no candidates for a missing dir");
        let error = refreshed.scan_error.expect("the failure is carried out");
        assert!(
            error.root.ends_with("docss"),
            "the failing directory is named: {error}"
        );
        assert!(error.to_string().contains("docss"), "{error}");
    }

    #[test]
    fn test_temp_root_guard_cleans_its_directory() {
        // The helper returns a REAL guard, not the `(PathBuf, ())` it used to.
        // That shape read as a guard at twelve call sites while doing nothing,
        // so a failing assertion leaked the directory. A guard is only proven
        // by dropping it and observing the removal — asserting that some
        // cleanup call exists in the body would stay green even if the guard
        // owned nothing.
        let path = {
            let (dir, guard) = temp_root("guard-witness");
            write(&dir, "probe.txt");
            assert!(dir.join("probe.txt").exists(), "fixture premise");
            let path = dir.clone();
            drop(guard);
            path
        };
        assert!(
            !path.exists(),
            "the guard must remove its own directory on drop, not rely on an              end-of-body delete that unwinding skips"
        );
    }

    #[test]
    fn test_temp_root_guard_cleans_after_a_panic() {
        // A failing assertion unwinds past any end-of-body delete, which is
        // exactly the path that leaked. Cleanup has to ride `Drop`.
        let leaked = std::sync::Arc::new(std::sync::Mutex::new(None));
        let capture = std::sync::Arc::clone(&leaked);
        let result = std::panic::catch_unwind(move || {
            let (dir, _guard) = temp_root("guard-panic");
            write(&dir, "probe.txt");
            *capture.lock().expect("lock") = Some(dir);
            std::panic::panic_any("simulated assertion failure");
        });
        assert!(result.is_err(), "the simulated failure propagates");
        let path = leaked.lock().expect("lock").clone().expect("path captured");
        assert!(!path.exists(), "the guard cleaned up during unwind");
    }

    #[test]
    fn test_drill_prefix_cannot_escape_the_project_root() {
        // The base is typed text, so `../` must not walk the menu out of the
        // project (contract 142 revision 2026-10-29b).
        let (base, _guard) = temp_root("escape");
        let project = base.join("proj");
        let outside = base.join("outside");
        fs::create_dir_all(&project).expect("proj");
        fs::create_dir_all(&outside).expect("outside");
        fs::write(outside.join("SECRET.txt"), b"x").expect("writes probe");
        let sources = sources_with(&[]);
        let line = "@../outside/";
        assert!(
            refresh(line, line.len(), &sources, &project).is_none(),
            "a ../ drill yields no menu"
        );
    }

    #[test]
    fn test_no_match_yields_empty_menu() {
        // No candidate means no menu (contract 142): the loop renders
        // nothing instead of an empty popup.
        let (dir, _guard) = temp_root("no-match");
        write(&dir, "README.md");
        assert!(
            refresh(
                "@zzz_no_such",
                "@zzz_no_such".len(),
                &sources_with(&[]),
                &dir
            )
            .is_none()
        );
        assert!(
            refresh(
                "plain prompt",
                "plain prompt".len(),
                &sources_with(&["status"]),
                &dir
            )
            .is_none()
        );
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
        let scanned = scan_project_files(&dir).expect("root is readable");
        assert!(
            scanned.iter().all(|path| {
                !path.starts_with(".git")
                    && !path.starts_with("target")
                    && !path.starts_with("node_modules")
            }),
            "hidden and build dirs excluded: {scanned:?}"
        );
        // The 2026-10-29 revision made the scan one level deep: the skipped
        // entries would have been the only deeper ones anyway, so `src/`
        // must be listed and `src/i.md` must NOT (its level is the drill-down
        // scan's job, not the root listing's).
        assert!(scanned.contains(&"src/".to_owned()), "{scanned:?}");
        assert!(
            !scanned.contains(&"src/i.md".to_owned()),
            "the root listing stops at one level: {scanned:?}"
        );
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
        let menu =
            refresh("@src/agent/lo", "@src/agent/lo".len(), &sources, &dir).expect("menu opens");
        assert_eq!(menu.state.selected_label(), Some("src/agent/loop.rs"));
        assert!(menu.kinds.iter().all(|kind| *kind == ItemKind::File));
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
        );
        let menu = refresh("/", "/".len(), &sources, Path::new(".")).expect("menu opens");
        let labels: Vec<&str> = menu.state.items.iter().map(|i| i.label.as_str()).collect();
        assert!(
            labels.contains(&"/status") && labels.contains(&"/deploy"),
            "{labels:?}"
        );
        assert!(!labels.contains(&"/internal"), "opted-out skill hidden");
        assert_eq!(menu.kinds.len(), labels.len());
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
        );
        let menu = refresh("/cmp", "/cmp".len(), &sources, Path::new(".")).expect("menu opens");
        assert_eq!(menu.state.selected_label(), Some("/compact"));
        assert_eq!(menu.kinds.first(), Some(&ItemKind::Command));
    }

    #[test]
    fn test_command_description_rides_the_menu_entry() {
        // Contract 142 revision: a dispatcher entry's description becomes
        // the menu row's description column (the pre-revision assembly
        // dropped it — every built-in rendered description-less).
        let sources = build_sources(
            &[("compact".to_owned(), "Fold the conversation".to_owned())],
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
        let menu = MenuState {
            state: CompletionState::new(vec![CompletionItem {
                label: "/deploy".to_owned(),
                description: String::new(),
            }]),
            kinds: vec![ItemKind::Skill {
                name: Arc::from("deploy"),
                body: Arc::from("Ship the release."),
            }],
            anchor: None,
        };
        let outcome = apply_selection(&mut prompt, &menu);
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
        let sources = build_sources(&[], &skills);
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
        let sources = build_sources(&[], &skills);
        assert_eq!(expand_skill_line("/internal", &sources), None);
        assert_eq!(expand_skill_line("/nope", &sources), None);
        assert_eq!(expand_skill_line("plain prompt", &sources), None);
        assert_eq!(expand_skill_line("deploy", &sources), None);
        // A COMMAND entry never resolves through the skill path even when
        // its label shares the name space.
        let sources = build_sources(&[("status".to_owned(), String::new())], &[]);
        assert_eq!(expand_skill_line("/status", &sources), None);
    }

    #[test]
    fn test_escape_closes_menu_without_text_change() {
        // Esc closes the menu and never mutates the prompt (contract 142
        // key semantics).
        let prompt = String::from("/cmp");
        assert_eq!(nav_key(&press(KeyCode::Esc)), Some(KeyNav::Close));
        let mut untouched = LineEdit::from_text(prompt.as_str());
        let empty = MenuState {
            state: CompletionState::default(),
            kinds: Vec::new(),
            anchor: None,
        };
        let _ = apply_selection(&mut untouched, &empty);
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
            license: None,
            compatibility: None,
            metadata: std::collections::BTreeMap::default(),
            allowed_tools: Vec::new(),
            paths: Vec::new(),
            user_invocable: invocable,
            disable_model_invocation: false,
            source_path: PathBuf::from(format!("/tmp/{name}/SKILL.md")),
            body: format!("body of {name}"),
        }
    }

    #[test]
    fn test_completion_sources_exclude_mcp_servers() {
        // Contract 183 revision: the menu carries no MCP entries — `/mcp`
        // (the panel) is the only server surface, so no query can fabricate
        // a `/mcp:` label, while the `/mcp` command itself stays reachable.
        let sources = build_sources(
            &[("mcp".to_owned(), "List wired MCP servers".to_owned())],
            &[],
        );
        for query in ["d", "m", "mcp"] {
            let line = format!("/{query}");
            // A closed menu (no match at all) proves the absence too.
            if let Some(menu) = refresh(&line, line.len(), &sources, Path::new(".")) {
                assert!(
                    !menu
                        .state
                        .items
                        .iter()
                        .any(|item| item.label.starts_with("/mcp:")),
                    "query {query} fabricated an MCP entry: {:?}",
                    menu.state.items
                );
            }
        }
        let menu = refresh("/mcp", "/mcp".len(), &sources, Path::new(".")).expect("menu opens");
        assert!(
            menu.state.items.iter().any(|item| item.label == "/mcp"),
            "the /mcp command stays discoverable: {:?}",
            menu.state.items
        );
    }
}
