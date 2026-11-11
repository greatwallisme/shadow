//! The `/add-dir` apply face (contract 232, claude-code parity): validate
//! the target (resolve, canonicalize, directory, already-in-domain
//! rejection), join it through the shared additional-dirs slot, extend the
//! sandbox boundary, compose the additional instruction layer, re-assemble
//! the prompt and hand the watcher arm + the wire snapshot back to the
//! route arm. The dispatch arm holds the session handles and the timeline;
//! this module holds the semantics. The seed face (`--add-dir` flag +
//! `[workspace] additional_directories`) and the resume-restore face share
//! the same join primitive, so the flag, the key and the slash command
//! feed one set through one dedup.

use std::path::{Path, PathBuf};

use shadow_core::agent::AgentLoop;

/// Why a `/add-dir <path>` argument was rejected beyond resolution. The
/// message text is the operator-facing line (the CC `already-in` wording).
#[derive(Debug)]
pub(crate) enum AddDirError {
    /// The path resolution failed (the `/cd` taxonomy verbatim: no-home,
    /// missing, cannot-access, not-a-directory).
    Resolve(crate::cd::CdTargetError),
    /// The canonical target already sits inside the session cwd or a held
    /// additional directory (CC `alreadyInWorkingDirectory` — idempotent
    /// rejection, never a duplicate join).
    AlreadyInDomain(PathBuf),
    /// The target's spelling is not representable as wire text
    /// (2026-10-03 review F-12): the snapshot rides the session JSONL as
    /// `Vec<String>`, so a lossy `to_string_lossy` join would corrupt the
    /// recorded name and silently drop it on the next restore — a
    /// classified rejection at the gate beats a lossy record.
    NotUtf8(PathBuf),
}

impl AddDirError {
    pub(crate) fn message(&self) -> String {
        match self {
            Self::Resolve(error) => error.message(),
            Self::AlreadyInDomain(path) => {
                format!("Already within a working directory: {}", path.display())
            }
            Self::NotUtf8(path) => format!("not a valid UTF-8 path: {}", path.display()),
        }
    }
}

/// Resolves and validates one `/add-dir` argument (contract 232): the
/// `/cd` resolution gate verbatim (`~` expansion, relative resolve,
/// canonicalize, directory), the UTF-8 representability gate, then the
/// domain checks — inside the session cwd or a held additional directory
/// is an idempotent rejection. Containment is shadow-protocol's single
/// lexical predicate (2026-10-03 review F-14: one shape for the CLI gate
/// and the sandbox admission, never two verdicts for one boundary).
pub(crate) fn resolve_add_dir_target(
    session_cwd: &Path,
    held: &[PathBuf],
    arg: &str,
) -> Result<PathBuf, AddDirError> {
    let target = crate::cd::resolve_cd_target(session_cwd, arg).map_err(AddDirError::Resolve)?;
    if target.to_str().is_none() {
        return Err(AddDirError::NotUtf8(target));
    }
    let inside = shadow_protocol::pathing::path_within(&target, session_cwd)
        || held
            .iter()
            .any(|root| shadow_protocol::pathing::path_within(&target, root));
    if inside {
        return Err(AddDirError::AlreadyInDomain(target));
    }
    Ok(target)
}

/// Composes the additional directories' instruction layer (contract 232):
/// each root's AGENTS.md/CLAUDE.md chain via the SHARED assembly helper
/// (`discover_project_context` — the structural guard keeps every
/// instruction discovery behind it), headered by its root so the model can
/// tell which tree a rule belongs to. The global chain is deliberately
/// absent (`None` global = chain only) — the operator's global instructions
/// already ride the assembly chain. Returns the layer text plus per-root
/// load failures as warning lines (a broken root degrades to a warning,
/// never a failed join).
pub(crate) fn compose_additional_layer(roots: &[PathBuf], trusted: bool) -> (String, Vec<String>) {
    let mut warnings = Vec::new();
    let mut blocks = Vec::new();
    for root in roots {
        match crate::run::discover_additional_root_context(root, trusted) {
            Ok(text) if !text.trim().is_empty() => {
                blocks.push(format!(
                    "# Project instructions from {}\n\n{}",
                    root.display(),
                    text.trim_end()
                ));
            }
            Ok(_) => {}
            Err(error) => warnings.push(format!(
                "additional instructions from {} skipped: {error}",
                root.display()
            )),
        }
    }
    (blocks.join("\n\n"), warnings)
}

/// The apply outcome: the joined directory, the full set after the join and
/// the lines the route arm lands as timeline notices.
pub(crate) struct AddDirOutcome {
    /// The canonical directory that joined.
    pub dir: PathBuf,
    /// The full additional set after the join.
    pub dirs: Vec<PathBuf>,
    /// Informational lines (the CC-worded confirmation, then the list).
    pub notices: Vec<String>,
    /// Warning lines (hook failure, instruction-load failure, warm-up).
    pub warnings: Vec<String>,
}

/// Applies one `/add-dir` round (contract 232): the slot join with the
/// awaited `dir_added` fire (a hook failure NEVER rolls the join back, the
/// 230 cwd_changed shape), the sandbox root extension, the additional
/// instruction layer recomposition and the prompt re-assembly (the same
/// rebuild path `/reload` and `/cd` ride, so the prefix drift attributes as
/// a system-prompt change). `None` layers degrade the rebuild to a warning
/// — the reload face's own discipline.
pub(crate) async fn apply_session_add_dir(
    agent: &AgentLoop,
    target: PathBuf,
    layers: Option<&crate::run::SessionPromptLayers>,
    project_trusted: bool,
) -> AddDirOutcome {
    let mut warnings = Vec::new();
    let dirs = match agent.add_working_dir(target.clone()).await {
        Ok(dirs) => dirs,
        Err(reason) => {
            // The join stands (the slot append precedes the fire); the hook
            // failure surfaces as a warning line.
            let dirs = agent.tool_context().additional_dirs().get();
            warnings.push(format!("dir_added hook: {reason}"));
            dirs
        }
    };
    // The sandbox boundary reads the SAME slot (2026-10-03 review F-8: one
    // source — the gate holds the slot clone, no paired second write).
    let (layer, layer_warnings) = compose_additional_layer(&dirs, project_trusted);
    warnings.extend(layer_warnings);
    agent.tool_context().additional_context().set(layer);

    let mut notices = vec![format!(
        "Added {} as a working directory for this session.",
        target.display()
    )];
    notices.extend(working_dirs_lines(&agent.tool_context().cwd().get(), &dirs));
    if let Some(layers) = layers {
        let prompt = crate::run::rebuild_prompt_for_late_toolset(agent, layers);
        agent.toolset_changed_rebuild(prompt);
        let (warm_infos, warm_warnings) = crate::run::warm_up_rebuilt_prefix(agent).await;
        notices.extend(warm_infos);
        warnings.extend(warm_warnings);
    } else {
        warnings.push("prompt rebuild skipped: no assembly-time layer snapshot".to_owned());
    }
    AddDirOutcome {
        dir: target,
        dirs,
        notices,
        warnings,
    }
}

/// The working-directory list lines (the approved notice shape): the
/// session cwd first, marked; every additional directory after.
pub(crate) fn working_dirs_lines(cwd: &Path, dirs: &[PathBuf]) -> Vec<String> {
    let mut lines = vec!["Working directories:".to_owned()];
    lines.push(format!("  \u{b7} {} (cwd)", cwd.display()));
    for dir in dirs {
        lines.push(format!("  \u{b7} {}", dir.display()));
    }
    lines
}

/// Builds the full-set snapshot event (the resume-time single truth): the
/// host-written metadata face, the `rename_session` shape — `seq` is
/// positional carry-along only, `append_batch` renumbers at the write
/// boundary.
#[must_use]
pub(crate) fn workspace_dirs_snapshot_event(dirs: &[PathBuf]) -> shadow_protocol::Event {
    shadow_protocol::Event {
        seq: 0,
        ts: shadow_core::agent::session_clock().now(),
        turn_id: "workspace".to_owned(),
        kind: shadow_protocol::EventKind::WorkspaceDirsChanged {
            dirs: dirs
                .iter()
                .map(|path| path.to_string_lossy().into_owned())
                .collect(),
        },
        origin: None,
    }
}

/// Persists the full-set snapshot (2026-10-03 review F-16 fold): baseline
/// read, change check and append in ONE face, so no write site can forget
/// the dedup baseline — and the baseline read is the store's raw chain
/// scan, not a full `resume` load (F-10). The failure is a warning, never
/// a session error — the wire record is the RESUME convenience, the
/// in-memory set is already live. One classified refusal (F-2): a file
/// whose header predates the snapshot vocabulary would have the line
/// silently omitted by the append projection, so the face refuses with the
/// reason instead of reporting a success the next resume will not honor.
pub(crate) fn persist_workspace_dirs_snapshot(
    store: &shadow_rollout::SessionStore,
    session_id: &str,
    dirs: &[PathBuf],
) -> Result<(), String> {
    if dirs.is_empty() {
        return Ok(());
    }
    match store.session_wire_version(session_id) {
        Some(version) if version >= shadow_protocol::SESSION_VERSION_WORKSPACE_DIRS => {}
        Some(version) => {
            return Err(format!(
                "session file speaks wire v{version}; the workspace-dirs snapshot needs \
                 v{} — the set will not survive resume",
                shadow_protocol::SESSION_VERSION_WORKSPACE_DIRS
            ));
        }
        None => {
            return Err(
                "session file unreadable; the workspace-dirs snapshot cannot be recorded"
                    .to_owned(),
            );
        }
    }
    let words: Vec<String> = dirs
        .iter()
        .map(|path| path.to_string_lossy().into_owned())
        .collect();
    if store
        .last_workspace_dirs_snapshot(session_id)
        .is_some_and(|recorded| recorded == words)
    {
        return Ok(());
    }
    store
        .append_batch(session_id, &[workspace_dirs_snapshot_event(dirs)])
        .map_err(|e| format!("workspace dirs snapshot failed: {e}"))
}

/// Joins one raw entry (a flag value or a config-key value) into the set:
/// resolution + domain validation, then the slot insert. Returns the
/// canonical target, or the operator-facing rejection (surfaced as a
/// warning line — a bad seed never blocks startup). The sandbox boundary
/// needs no separate write: it reads the same slot (2026-10-03 review
/// F-8).
pub(crate) fn join_seed_entry(
    context: &shadow_core::ToolContext,
    raw: &str,
) -> Result<PathBuf, String> {
    let cwd = context.cwd().get();
    let held = context.additional_dirs().get();
    let target = resolve_add_dir_target(&cwd, &held, raw).map_err(|e| e.message())?;
    let _ = context.additional_dirs().insert(target.clone());
    Ok(target)
}

/// Seeds the additional set at assembly (contract 232): the `--add-dir`
/// flag values first, then the `[workspace] additional_directories` key —
/// one dedup'd set, the instruction layer composed once over it. Bad
/// entries surface as warnings and never block startup. The context-facing
/// primitive: the serve assembly drives THIS face over its shared tool
/// context (no agent exists at driver assembly), and every session cloned
/// from it inherits the set.
pub(crate) fn seed_additional_dirs_ctx(
    context: &shadow_core::ToolContext,
    flag_dirs: &[String],
    config_dirs: &[String],
    project_trusted: bool,
) -> Vec<String> {
    let mut warnings = Vec::new();
    for raw in flag_dirs.iter().chain(config_dirs.iter()) {
        if let Err(message) = join_seed_entry(context, raw) {
            warnings.push(format!("add-dir: {message}"));
        }
    }
    let dirs = context.additional_dirs().get();
    if !dirs.is_empty() {
        let (layer, layer_warnings) = compose_additional_layer(&dirs, project_trusted);
        warnings.extend(layer_warnings);
        context.additional_context().set(layer);
    }
    warnings
}

/// The agent-facing seed (the run/interactive assemblies): delegates to the
/// context primitive over the loop's shared tool context.
pub(crate) fn seed_additional_dirs(
    agent: &AgentLoop,
    flag_dirs: &[String],
    config_dirs: &[String],
    project_trusted: bool,
) -> Vec<String> {
    seed_additional_dirs_ctx(
        agent.tool_context(),
        flag_dirs,
        config_dirs,
        project_trusted,
    )
}

/// Restores the additional set from a resume's loaded events (contract
/// 232): slot REPLACE (2026-10-03 review F-1 — the target session's
/// recorded truth, never a union with the previous session's leftovers),
/// then the instruction layer composed over the surviving roots with the
/// caller's project-trust stance (`compose_layer = false` for the
/// pure-state faces whose caller recomposes over the seeded union). The
/// layer is SET unconditionally — an empty restore must also clear a
/// stale layer, the same truth the slot follows.
pub(crate) fn restore_additional_dirs(
    agent: &AgentLoop,
    events: &[shadow_protocol::Event],
    project_trusted: bool,
    compose_layer: bool,
) -> Vec<String> {
    restore_additional_dirs_ctx(agent.tool_context(), events, project_trusted, compose_layer)
}

/// The context-facing restore (the serve face): slot replace + layer over
/// a bare tool context.
pub(crate) fn restore_additional_dirs_ctx(
    context: &shadow_core::ToolContext,
    events: &[shadow_protocol::Event],
    project_trusted: bool,
    compose_layer: bool,
) -> Vec<String> {
    let (dirs, mut warnings) = restore_workspace_dirs(events);
    // The boundary reads the same slot (F-8) — no paired gate write.
    let _ = context.additional_dirs().replace(dirs.clone());
    if compose_layer {
        let (layer, layer_warnings) = compose_additional_layer(&dirs, project_trusted);
        warnings.extend(layer_warnings);
        context.additional_context().set(layer);
    }
    warnings
}

/// Restores the additional set from a session's event stream (contract
/// 232): the LAST `workspace_dirs_changed` snapshot is the single truth.
/// Entries that no longer resolve on disk are dropped (a deleted directory
/// cannot mount and every tool call would boundary-reject) — each drop
/// lands in the returned warning lines (2026-10-03 review F-6). Pre-v28
/// sessions carry no snapshot and restore empty — the pure-additive kind
/// needs no vintage gate.
#[must_use]
pub(crate) fn restore_workspace_dirs(
    events: &[shadow_protocol::Event],
) -> (Vec<PathBuf>, Vec<String>) {
    let last = events.iter().rev().find_map(|event| match &event.kind {
        shadow_protocol::EventKind::WorkspaceDirsChanged { dirs } => Some(dirs),
        _ => None,
    });
    let Some(words) = last else {
        return (Vec::new(), Vec::new());
    };
    let mut dirs = Vec::new();
    let mut warnings = Vec::new();
    for word in words {
        match Path::new(word).canonicalize() {
            Ok(path) => dirs.push(crate::cd::strip_windows_verbatim(path)),
            Err(_) => warnings.push(format!(
                "additional directory dropped on resume: {word} no longer resolves"
            )),
        }
    }
    (dirs, warnings)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A wired agent for the apply-face tests (the reload-face harness
    /// shape: ScriptedProvider over the built-in registry; the permission
    /// gate rides the same PolicyGate the assemblies wire).
    fn wired_agent(cwd: &Path) -> shadow_core::agent::AgentLoop {
        let provider: std::sync::Arc<dyn shadow_provider::Provider> = std::sync::Arc::new(
            shadow_core::agent::ScriptedProvider::new("test-model", Vec::new()),
        );
        let registry = std::sync::Arc::new(shadow_core::builtin::builtin_registry());
        let mut context = shadow_core::ToolContext::new(cwd.to_path_buf(), std::env::temp_dir());
        context.set_permission(Some(std::sync::Arc::new(shadow_core::PolicyGate::new(
            shadow_execpolicy::PermissionModel::new(
                shadow_execpolicy::ApprovalPolicy::Ask,
                shadow_execpolicy::rules::RuleFile::default(),
            ),
        ))));
        let runner = shadow_core::subagent::cli_runtime_tuned(
            std::sync::Arc::<dyn shadow_provider::Provider>::clone(&provider),
            std::sync::Arc::clone(&registry),
            std::sync::Arc::new(context.clone()),
            shadow_core::subagent::ChildBoundary::default(),
            Vec::new(),
            shadow_config::AgentSettings::default(),
        );
        context.set_subagent(Some(std::sync::Arc::new(runner)));
        shadow_core::agent::AgentLoop::new(provider, registry, std::sync::Arc::new(context))
    }

    fn temp_root(tag: &str) -> (PathBuf, tempfile::TempDir) {
        let dir = tempfile::tempdir().expect("temp root");
        let _ = tag;
        (dir.path().to_path_buf(), dir)
    }

    fn write_tree(path: &Path, content: &str) {
        std::fs::create_dir_all(path).expect("tree dirs");
        std::fs::write(path.join("AGENTS.md"), content).expect("tree file");
    }

    const AGENTS_V1: &str = "additional-tree guidance\n";

    #[test]
    fn test_additional_layer_no_ancestor_recollect_232() {
        test_additional_layer_no_ancestor_recollect();
    }

    #[test]
    fn test_additional_layer_no_ancestor_recollect() {
        // Contract 232 批2修订 (third-party review NI-1): the additional
        // layer collects ONLY the root's own document — a sibling root in
        // the same repository never re-collects the ancestors the main
        // chain already carries (duplicate injection), and a root outside
        // any repository never walks up to the filesystem root.
        let root = tempfile::tempdir().expect("repo root");
        let repo = root.path();
        std::fs::create_dir_all(repo.join("crates/a")).expect("a dir");
        std::fs::create_dir_all(repo.join("crates/b")).expect("b dir");
        std::fs::write(repo.join("AGENTS.md"), "REPO-ROOT-RULE\n").expect("repo doc");
        std::fs::write(repo.join("crates").join("AGENTS.md"), "CRATES-RULE\n").expect("crates doc");
        std::fs::write(repo.join("crates/b").join("AGENTS.md"), "B-RULE\n").expect("b doc");
        let (layer, warnings) = compose_additional_layer(&[repo.join("crates/b")], true);
        assert!(warnings.is_empty(), "no load failures: {warnings:?}");
        assert!(
            layer.contains("B-RULE"),
            "the root's own doc rides: {layer}"
        );
        assert!(
            !layer.contains("REPO-ROOT-RULE") && !layer.contains("CRATES-RULE"),
            "ancestors stay out of the additional layer (the main chain owns them): {layer}"
        );
        // The un-rooted face: a tree with no .git anywhere must not collect
        // from ABOVE the additional root either.
        let orphan = tempfile::tempdir().expect("orphan root");
        let deep = orphan.path().join("x").join("y");
        std::fs::create_dir_all(&deep).expect("deep dirs");
        std::fs::write(orphan.path().join("AGENTS.md"), "ORPHAN-TOP\n").expect("top doc");
        std::fs::write(deep.join("AGENTS.md"), "DEEP-RULE\n").expect("deep doc");
        let (layer2, _) = compose_additional_layer(&[deep], true);
        assert!(
            layer2.contains("DEEP-RULE") && !layer2.contains("ORPHAN-TOP"),
            "no filesystem-root walk from an un-rooted additional root: {layer2}"
        );
    }

    #[test]
    fn test_add_dir_route_resolves_relative_and_canonical() {
        // The target sits OUTSIDE the session cwd (inside it the domain
        // check rejects — that face has its own scenario).
        let (root, _guard) = temp_root("canonical");
        let session_cwd = root.join("session");
        std::fs::create_dir_all(&session_cwd).expect("session cwd");
        let target = root.join("sibling");
        std::fs::create_dir_all(&target).expect("sibling");
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&target, session_cwd.join("link")).expect("symlink creates");
            let via_link =
                resolve_add_dir_target(&session_cwd, &[], "link").expect("link resolves");
            let via_name =
                resolve_add_dir_target(&session_cwd, &[], "../sibling").expect("name resolves");
            assert_eq!(via_link, via_name, "both spellings canonicalize the same");
            assert_eq!(via_link, target, "the canonical form is the real path");
        }
        #[cfg(not(unix))]
        {
            let via_name =
                resolve_add_dir_target(&session_cwd, &[], "../sibling").expect("name resolves");
            assert_eq!(via_name, target);
        }
    }

    #[test]
    fn test_add_dir_route_expands_home_prefix() {
        let (root, _guard) = temp_root("home");
        std::fs::create_dir_all(&root).expect("root");
        let resolved = resolve_add_dir_target(&root, &[], "~").expect("home resolves");
        let home = shadow_protocol::platform::home_dir().expect("home present");
        assert_eq!(resolved, home, "bare ~ joins the home directory");
    }

    #[test]
    fn test_add_dir_route_rejects_missing_target() {
        let (root, _guard) = temp_root("missing");
        let error =
            resolve_add_dir_target(&root, &[], "missing").expect_err("a missing path rejects");
        assert!(
            error.message().contains("no such directory"),
            "the /cd taxonomy wording: {}",
            error.message()
        );
    }

    #[test]
    fn test_add_dir_route_rejects_file_target() {
        let (root, _guard) = temp_root("file");
        let file = root.join("f.txt");
        std::fs::write(&file, "x").expect("file writes");
        let error = resolve_add_dir_target(&root, &[], "f.txt").expect_err("a file target rejects");
        assert!(
            error.message().starts_with("Not a directory: "),
            "the CC wording: {}",
            error.message()
        );
    }

    #[test]
    fn test_add_dir_route_rejects_inside_current_cwd() {
        let (root, _guard) = temp_root("inside");
        let child = root.join("child");
        std::fs::create_dir_all(&child).expect("child dir");
        let error =
            resolve_add_dir_target(&root, &[], "child").expect_err("an in-cwd join rejects");
        assert!(
            error
                .message()
                .starts_with("Already within a working directory: "),
            "the CC wording: {}",
            error.message()
        );
    }

    #[test]
    fn test_add_dir_route_rejects_duplicate() {
        let (root, _guard) = temp_root("dup");
        let held = root.join("held");
        std::fs::create_dir_all(&held).expect("held dir");
        let error =
            resolve_add_dir_target(&root, std::slice::from_ref(&held), &held.to_string_lossy())
                .expect_err("a duplicate join rejects");
        assert!(
            error
                .message()
                .starts_with("Already within a working directory: "),
            "{}",
            error.message()
        );
    }

    #[test]
    fn test_add_dir_bare_shows_listing_without_change() {
        // The bare form's face: the list lines (cwd marked) and ZERO change —
        // the held set passes through untouched.
        let (root, _guard) = temp_root("bare");
        let held = root.join("held");
        std::fs::create_dir_all(&held).expect("held dir");
        let lines = working_dirs_lines(&root, std::slice::from_ref(&held));
        assert_eq!(lines[0], "Working directories:");
        assert!(lines[1].contains("(cwd)"), "{}", lines[1]);
        assert!(
            lines[2].contains(&held.to_string_lossy().to_string()),
            "{}",
            lines[2]
        );
    }

    #[tokio::test]
    async fn test_add_dir_route_adds_directory_and_lists() {
        let (root, _guard) = temp_root("adds");
        let target = root.join("extra");
        std::fs::create_dir_all(&target).expect("extra dir");
        let agent = wired_agent(&root);
        let outcome = apply_session_add_dir(&agent, target.clone(), None, true).await;
        assert!(
            outcome.notices.iter().any(|line| line.contains("Added ")
                && line.contains("as a working directory for this session.")),
            "the CC-worded confirmation: {:?}",
            outcome.notices
        );
        let list_at = outcome
            .notices
            .iter()
            .position(|line| line == "Working directories:")
            .expect("the list header");
        assert!(
            outcome.notices[list_at + 1].contains("(cwd)"),
            "the cwd line is marked"
        );
        assert!(
            outcome.notices[list_at + 2].contains(&target.to_string_lossy().to_string()),
            "the joined directory lists"
        );
        assert_eq!(
            agent.tool_context().additional_dirs().get(),
            vec![target],
            "the slot holds the canonical target"
        );
        assert!(
            outcome
                .warnings
                .iter()
                .any(|line| line.contains("prompt rebuild skipped")),
            "None layers degrade to the warning: {:?}",
            outcome.warnings
        );
    }

    #[tokio::test]
    async fn test_add_dir_appends_instruction_layer_on_rebuild() {
        let (root, _guard) = temp_root("layer");
        let additional = root.join("tree-b");
        write_tree(&additional, AGENTS_V1);
        let agent = wired_agent(&root);
        // Freeze a real prompt first (the environment memo fills via the
        // /cd face), then apply with layers so the rebuild composes.
        agent
            .set_working_dir(root.clone())
            .await
            .expect("memo fills");
        agent.set_system_prompt("base".to_owned());
        let layers = crate::run::SessionPromptLayers::default();
        let outcome = apply_session_add_dir(&agent, additional.clone(), Some(&layers), true).await;
        assert!(
            outcome.warnings.is_empty(),
            "a clean apply warns nothing: {:?}",
            outcome.warnings
        );
        let prompt = agent
            .context_manager()
            .system_prompt()
            .expect("the prompt set");
        assert!(
            prompt.contains("additional-tree guidance"),
            "the additional layer rides the rebuilt prompt: {prompt}"
        );
        assert!(
            prompt.contains(&additional.to_string_lossy().to_string()),
            "the layer names its root"
        );
    }

    #[tokio::test]
    async fn test_add_dir_extends_tools_reach_in_sandbox() {
        // The tool-reach face: through the ToolContext's wired gate, a path
        // in the added directory passes check_path on an isolated stance —
        // exactly what `checked_path` consults before any tool I/O. The
        // additional tree sits OUTSIDE the boot mount (inside it the
        // admission would be trivially true).
        let boot = tempfile::tempdir().expect("boot mount");
        let additional = tempfile::tempdir().expect("additional tree");
        std::fs::write(additional.path().join("f.txt"), "x").expect("file");
        let config = shadow_sandbox::SandboxConfig {
            mode: shadow_sandbox::Mode::Bubblewrap,
            writable: vec![boot.path().to_path_buf()],
            readonly: Vec::new(),
            image: None,
        };
        if let Ok(sandbox) = shadow_sandbox::Sandbox::init(config).await {
            let mut context =
                shadow_core::ToolContext::new(boot.path().to_path_buf(), std::env::temp_dir());
            // The gate holds the CONTEXT's slot (2026-10-03 review F-8): a
            // plain slot insert IS the boundary extension — no second write
            // face exists to forget.
            let gate: std::sync::Arc<shadow_sandbox::CoreSandboxGate> = std::sync::Arc::new(
                shadow_sandbox::CoreSandboxGate::new(sandbox, context.additional_dirs().clone()),
            );
            context.set_sandbox(Some(std::sync::Arc::clone(&gate)
                as std::sync::Arc<dyn shadow_core::toolkit::SandboxGate>));
            let file = additional.path().join("f.txt");
            assert!(
                context.sandbox().expect("gate").check_path(&file).is_err(),
                "before the join the additional tree is outside the mounts"
            );
            let _ = context
                .additional_dirs()
                .insert(additional.path().to_path_buf());
            assert!(
                context.sandbox().expect("gate").check_path(&file).is_ok(),
                "the join admits the additional tree"
            );
        }
    }

    #[test]
    fn test_add_dir_discovers_additional_root_skills() {
        // The discovery union: each root scans the same shape, first-seen
        // name wins, and the cwd tree (always scanned first) outranks a
        // shadowing additional root.
        let (root, _guard) = temp_root("skills");
        let additional = root.join("tree-b");
        std::fs::create_dir_all(additional.join(".shadow/skills/extra")).expect("skill dirs");
        std::fs::write(
            additional.join(".shadow/skills/extra/SKILL.md"),
            "---\nname: extra-skill\ndescription: from the additional tree\n---\nbody\n",
        )
        .expect("skill file");
        let rescan =
            crate::run::skills_rescan_roots(&[root.clone(), additional.clone()], None, true);
        assert!(
            rescan
                .skills
                .iter()
                .any(|skill| skill.name == "extra-skill"),
            "the additional-root skill joins the discovery set: {:?}",
            rescan
                .skills
                .iter()
                .map(|s| s.name.clone())
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn test_add_dir_flag_seeds_startup_dirs() {
        // The seed trees live OUTSIDE the session cwd (inside it the domain
        // check correctly rejects them — the same rule the slash command
        // enforces).
        let session = tempfile::tempdir().expect("session root");
        let seeds = tempfile::tempdir().expect("seeds root");
        let a = seeds.path().join("seed-a");
        let b = seeds.path().join("seed-b");
        std::fs::create_dir_all(&a).expect("a");
        std::fs::create_dir_all(&b).expect("b");
        let context =
            shadow_core::ToolContext::new(session.path().to_path_buf(), std::env::temp_dir());
        let warnings = seed_additional_dirs_ctx(
            &context,
            &[a.to_string_lossy().into_owned()],
            &[b.to_string_lossy().into_owned()],
            true,
        );
        assert!(warnings.is_empty(), "{warnings:?}");
        let dirs = context.additional_dirs().get();
        assert_eq!(dirs.len(), 2, "both seeds join one dedup'd set");
        assert!(
            dirs.contains(&a) && dirs.contains(&b),
            "flag and config key land in the same slot: {dirs:?}"
        );
    }

    #[test]
    fn test_add_dir_flag_bad_dir_warns_not_blocks() {
        let (root, _guard) = temp_root("badseed");
        let good = root.join("good");
        std::fs::create_dir_all(&good).expect("good");
        let context = shadow_core::ToolContext::new(root.clone(), std::env::temp_dir());
        let warnings = seed_additional_dirs_ctx(
            &context,
            &["no-such-directory-232".to_owned()],
            &["also-missing-232".to_owned()],
            true,
        );
        assert_eq!(warnings.len(), 2, "each bad entry warns once: {warnings:?}");
        assert!(
            warnings.iter().all(|line| line.starts_with("add-dir: ")),
            "the warning line names the face: {warnings:?}"
        );
        assert!(
            context.additional_dirs().get().is_empty(),
            "bad entries never land"
        );
    }

    #[test]
    fn test_add_dir_flag_loads_additional_instructions() {
        let session = tempfile::tempdir().expect("session root");
        let seeds = tempfile::tempdir().expect("seeds root");
        let additional = seeds.path().join("tree-b");
        write_tree(&additional, AGENTS_V1);
        let context =
            shadow_core::ToolContext::new(session.path().to_path_buf(), std::env::temp_dir());
        let warnings = seed_additional_dirs_ctx(
            &context,
            &[additional.to_string_lossy().into_owned()],
            &[],
            true,
        );
        assert!(warnings.is_empty(), "{warnings:?}");
        assert!(
            context
                .additional_context()
                .get()
                .contains("additional-tree guidance"),
            "the seed composes the instruction layer: {:?}",
            context.additional_context().get()
        );
    }

    #[test]
    fn test_workspace_dirs_event_persists_and_resume_restores() {
        // The resume truth: the snapshot lands in the session JSONL and the
        // LAST one wins on restore.
        let (root, _guard) = temp_root("persist");
        let store_root = root.join(".shadow");
        let store = shadow_rollout::SessionStore::new(store_root);
        let session_id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let a = root.join("a");
        let b = root.join("b");
        std::fs::create_dir_all(&a).expect("a");
        std::fs::create_dir_all(&b).expect("b");
        persist_workspace_dirs_snapshot(&store, &session_id, std::slice::from_ref(&a))
            .expect("the first snapshot lands");
        persist_workspace_dirs_snapshot(&store, &session_id, &[a.clone(), b.clone()])
            .expect("the second snapshot lands");
        let loaded = store.resume(&session_id).expect("resumes");
        let (restored, warnings) = restore_workspace_dirs(&loaded.events);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(restored, vec![a, b], "the last snapshot is the truth");
    }

    #[test]
    fn test_fork_inherits_workspace_dirs() {
        // The fork inheritance: the child's parent prefix carries the
        // snapshot lines, so the replayed stream restores the set.
        let (root, _guard) = temp_root("fork");
        let store_root = root.join(".shadow");
        let store = shadow_rollout::SessionStore::new(store_root);
        let parent = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let dir = root.join("inherited");
        std::fs::create_dir_all(&dir).expect("dir");
        persist_workspace_dirs_snapshot(&store, &parent, std::slice::from_ref(&dir))
            .expect("the snapshot lands");
        let parent_loaded = store.resume(&parent).expect("parent resumes");
        let fork_at = parent_loaded.events.last().map(|event| event.seq);
        let child = store.fork(&parent, "m", fork_at).expect("forks");
        let loaded = store.resume(&child).expect("child resumes");
        let (restored, warnings) = restore_workspace_dirs(&loaded.events);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(
            restored,
            vec![dir],
            "the parent prefix carries the snapshot into the child"
        );
    }

    #[test]
    fn test_resume_pre_v28_session_restores_empty_dirs() {
        // A pre-v28 session carries no snapshot: the restore is EMPTY with
        // zero errors (the pure-additive kind needs no vintage gate).
        let events: Vec<shadow_protocol::Event> = vec![shadow_protocol::Event {
            seq: 1,
            ts: shadow_core::agent::session_clock().now(),
            turn_id: "t".to_owned(),
            kind: shadow_protocol::EventKind::UserPrompt {
                text: "legacy".to_owned(),
                display_text: String::new(),
                ide_summary: String::new(),
                images: Vec::new(),
            },
            origin: None,
        }];
        let (restored, warnings) = restore_workspace_dirs(&events);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert!(restored.is_empty());
    }

    #[test]
    fn test_resume_replaces_set_never_unions_across_switch() {
        // 2026-10-03 review F-1: a session switch installs the TARGET
        // session's recorded truth — the previous session's roots never
        // leak into the next one, and an empty target clears both the slot
        // and the layer.
        let context = shadow_core::ToolContext::new(std::env::temp_dir(), std::env::temp_dir());
        let previous = std::env::temp_dir().join("shadow-switch-previous");
        let _ = context.additional_dirs().insert(previous.clone());
        context.additional_context().set("STALE LAYER".to_owned());
        let (kept, _guard) = temp_root("switch");
        let target = kept.join("target-tree");
        std::fs::create_dir_all(&target).expect("target dir");
        let snapshot = shadow_protocol::Event {
            seq: 1,
            ts: shadow_core::agent::session_clock().now(),
            turn_id: "workspace".to_owned(),
            kind: shadow_protocol::EventKind::WorkspaceDirsChanged {
                dirs: vec![target.to_string_lossy().into_owned()],
            },
            origin: None,
        };
        let warnings =
            restore_additional_dirs_ctx(&context, std::slice::from_ref(&snapshot), true, true);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(
            context.additional_dirs().get(),
            vec![target],
            "the target session's set REPLACES, never unions"
        );
        // The empty recorded set clears BOTH faces — the stale layer cannot
        // survive a switch into a snapshot-less session.
        let _ = context.additional_dirs().insert(previous.clone());
        context.additional_context().set("STALE LAYER".to_owned());
        let warnings = restore_additional_dirs_ctx(&context, &[], true, true);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert!(
            context.additional_dirs().get().is_empty(),
            "an empty restore empties the slot"
        );
        assert!(
            context.additional_context().get().is_empty(),
            "an empty restore clears the layer"
        );
    }

    #[test]
    fn test_restore_warns_on_unresolvable_root() {
        // 2026-10-03 review F-6: a dropped root is an operator-facing
        // warning line, never a silent shrink of the tool domain.
        let (kept, _guard) = temp_root("warn");
        let live = kept.join("live");
        std::fs::create_dir_all(&live).expect("live dir");
        let snapshot = shadow_protocol::Event {
            seq: 1,
            ts: shadow_core::agent::session_clock().now(),
            turn_id: "workspace".to_owned(),
            kind: shadow_protocol::EventKind::WorkspaceDirsChanged {
                dirs: vec![
                    kept.join("vanished").to_string_lossy().into_owned(),
                    live.to_string_lossy().into_owned(),
                ],
            },
            origin: None,
        };
        let (restored, warnings) = restore_workspace_dirs(std::slice::from_ref(&snapshot));
        assert_eq!(restored, vec![live], "the resolvable root survives");
        assert_eq!(
            warnings.len(),
            1,
            "the vanished root warns once: {warnings:?}"
        );
        assert!(
            warnings[0].contains("no longer resolves"),
            "the warning names the failure: {warnings:?}"
        );
    }

    #[test]
    fn test_persist_refuses_pre_v28_header_with_reason() {
        // 2026-10-03 review F-2: a file whose header predates the snapshot
        // vocabulary would have the line silently omitted by the append
        // projection — the persist face refuses with the reason instead of
        // reporting a success the next resume will not honor.
        let (root, _guard) = temp_root("vintage");
        let store = shadow_rollout::SessionStore::new(root.join(".shadow"));
        let session_id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let path = store
            .sessions_dir()
            .join(shadow_rollout::session_file_name(&session_id));
        let body = std::fs::read_to_string(&path).expect("reads");
        std::fs::write(
            &path,
            body.replacen(
                &format!("\"version\":{}", shadow_protocol::CURRENT_SESSION_VERSION),
                "\"version\":27",
                1,
            ),
        )
        .expect("downgrades the header");
        let dir = root.join("late-tree");
        std::fs::create_dir_all(&dir).expect("dir");
        let error =
            persist_workspace_dirs_snapshot(&store, &session_id, std::slice::from_ref(&dir))
                .expect_err("a pre-v28 file refuses the snapshot");
        assert!(
            error.contains("wire v27"),
            "the refusal names the vintage: {error}"
        );
    }

    #[test]
    fn test_persist_idempotent_on_unchanged_set() {
        // The F-16 fold keeps the dedup baseline: the same set never
        // rewrites the same truth (one snapshot line, not two).
        let (root, _guard) = temp_root("dedup");
        let store = shadow_rollout::SessionStore::new(root.join(".shadow"));
        let session_id = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let dir = root.join("held");
        std::fs::create_dir_all(&dir).expect("dir");
        persist_workspace_dirs_snapshot(&store, &session_id, std::slice::from_ref(&dir))
            .expect("the first write lands");
        persist_workspace_dirs_snapshot(&store, &session_id, std::slice::from_ref(&dir))
            .expect("the unchanged set is a no-op");
        let loaded = store.resume(&session_id).expect("resumes");
        let snapshots = loaded
            .events
            .iter()
            .filter(|event| {
                matches!(
                    &event.kind,
                    shadow_protocol::EventKind::WorkspaceDirsChanged { .. }
                )
            })
            .count();
        assert_eq!(snapshots, 1, "one truth line, not two");
    }

    #[cfg(unix)]
    #[test]
    fn test_add_dir_rejects_non_utf8_target() {
        // 2026-10-03 review F-12: the snapshot rides the JSONL as text, so
        // a non-UTF-8 directory is a classified rejection at the gate —
        // never a lossy record that silently vanishes on the next restore.
        // The raw bytes reach the gate through a symlink: the ARG is wire
        // text, but `canonicalize` resolves through the link into an
        // OsString the JSONL could not faithfully carry.
        use std::os::unix::ffi::OsStrExt;
        let (root, _guard) = temp_root("utf8");
        let raw = root.join(std::ffi::OsStr::from_bytes(b"bad-\xff-name"));
        std::fs::create_dir_all(&raw).expect("creates the raw-named dir");
        std::os::unix::fs::symlink(&raw, root.join("link")).expect("symlink creates");
        let error = resolve_add_dir_target(&root, &[], "link")
            .err()
            .unwrap_or_else(|| panic!("the raw target rejects"));
        assert!(
            error.message().contains("not a valid UTF-8 path"),
            "the gate names the failure: {}",
            error.message()
        );
    }

    #[test]
    fn test_flag_wired_at_assembly_faces() {
        // The assembly guard (the 193 sweep-wiring shape): the three
        // production assembly faces consume the seed face — run.rs /
        // interactive.rs drive the agent form, serve.rs drives the shared
        // context form — and rpc never does.
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
        let read = |name: &str| {
            std::fs::read_to_string(manifest.join("src").join(name)).expect("source readable")
        };
        let run_src = read("run.rs");
        // The seed call lives somewhere in the interactive LAYER: reading only
        // the entry file would go vacuous once the assembly moved into a
        // submodule.
        let interactive_src = {
            fn walk(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
                let Ok(entries) = std::fs::read_dir(dir) else {
                    return;
                };
                let mut subdirs = Vec::new();
                for entry in entries {
                    let path = entry.expect("dir entry reads").path();
                    if path.is_dir() {
                        subdirs.push(path);
                    } else if path.extension().is_some_and(|ext| ext == "rs") {
                        out.push(path);
                    }
                }
                subdirs.sort();
                for sub in subdirs {
                    walk(&sub, out);
                }
            }
            let mut files = vec![manifest.join("src/interactive.rs")];
            let mut children = Vec::new();
            walk(&manifest.join("src/interactive"), &mut children);
            children.sort();
            files.extend(children);
            assert!(
                files.len() > 1,
                "the interactive layer is more than its entry file"
            );
            let mut text = String::new();
            for path in files {
                let source = std::fs::read_to_string(&path)
                    .unwrap_or_else(|e| panic!("{} readable: {e}", path.display()));
                text.push_str(&source);
                text.push('\n');
            }
            text
        };
        let serve_src = read("serve.rs");
        assert!(
            run_src.contains("seed_additional_dirs(\n        &agent,")
                || run_src.contains("crate::add_dir::seed_additional_dirs("),
            "run.rs seeds the set"
        );
        assert!(
            interactive_src.contains("crate::add_dir::seed_additional_dirs("),
            "interactive seeds the set"
        );
        assert!(
            serve_src.contains("seed_additional_dirs_ctx("),
            "serve seeds the shared context"
        );
        assert!(
            !read("rpc.rs").contains("add_dir"),
            "rpc never wires the face (the /cd discipline)"
        );
    }

    #[test]
    fn test_docs_record_add_dir_semantics() {
        // The doc-truth guard: protocol.md records the wire kind, 013 the
        // 23-event vocabulary, 228 the additional-root scan.
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .expect("workspace root")
            .to_path_buf();
        let protocol = std::fs::read_to_string(manifest.join("docs/protocol/protocol.md"))
            .expect("protocol.md readable");
        assert!(
            protocol.contains("workspace_dirs_changed"),
            "protocol.md records the wire kind"
        );
        let read_spec = |name: &str| -> String {
            ["specs", ".agent-spec/archive/specs"]
                .iter()
                .find_map(|dir| {
                    std::fs::read_to_string(manifest.join(dir).join(format!("{name}.spec.md"))).ok()
                })
                .unwrap_or_else(|| panic!("{name}.spec.md readable (active or archived)"))
        };
        assert!(
            read_spec("shadow-013-hooks-system").contains("23"),
            "013 carries the 23-event revision note"
        );
        assert!(
            read_spec("shadow-228-hot-reload-wiring").contains("232"),
            "228 carries the additional-root revision note"
        );
    }
}

#[cfg(test)]
mod watcher_tests {
    const SKILL_V1: &str = "---\nname: w-skill\ndescription: v1\n---\nbody\n";
    const SKILL_V2: &str = "---\nname: w-skill\ndescription: v2\n---\nbody\n";

    #[tokio::test]
    async fn test_add_dir_watches_additional_root() {
        // Contract 232: one extension watcher per added root, each
        // forwarder feeding ONE shared combiner channel (the exact arm
        // pattern) — an added-tree touch signals, an UNADDED tree's touch
        // stays silent inside the polling window. Both trees exist BEFORE
        // the spawns: an event raised on a directory notify has not
        // subscribed yet would never surface (the fresh-dir create races
        // the inotify registration, the 230 reroot-test discipline).
        let added = tempfile::tempdir().expect("added tree");
        let unadded = tempfile::tempdir().expect("unadded tree");
        std::fs::create_dir_all(added.path().join(".shadow/skills/w")).expect("dirs");
        std::fs::create_dir_all(unadded.path().join(".shadow/skills/u")).expect("dirs");
        std::fs::write(added.path().join(".shadow/skills/w/SKILL.md"), SKILL_V1).expect("seed");
        std::fs::write(unadded.path().join(".shadow/skills/u/SKILL.md"), SKILL_V1).expect("seed");
        // The combiner channel + one per-root watcher + forwarder: the
        // route arm's exact shape.
        let (tx, mut combined) = tokio::sync::mpsc::unbounded_channel::<()>();
        let (mut rx, _stop) =
            crate::reload::spawn_extension_reload_watcher(added.path().to_path_buf());
        tokio::spawn(async move {
            while rx.recv().await.is_some() {
                let _ = tx.send(());
            }
        });
        // The detection thread registers its inotify watch asynchronously:
        // settle past the spawn window (the 019 wiring-test discipline).
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        // An UNADDED tree's event reaches nothing (no watcher armed there).
        std::fs::write(unadded.path().join(".shadow/skills/u/SKILL.md"), SKILL_V1)
            .expect("unadded touch");
        tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
        assert!(
            combined.try_recv().is_err(),
            "the unadded tree stays silent"
        );
        // The ADDED tree's event rides the combiner.
        std::fs::write(added.path().join(".shadow/skills/w/SKILL.md"), SKILL_V2)
            .expect("added touch");
        let signal =
            tokio::time::timeout(std::time::Duration::from_secs(10), combined.recv()).await;
        assert_eq!(signal, Ok(Some(())), "the added root signals");
    }
}
