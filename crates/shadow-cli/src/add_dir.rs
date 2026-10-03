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
}

impl AddDirError {
    pub(crate) fn message(&self) -> String {
        match self {
            Self::Resolve(error) => error.message(),
            Self::AlreadyInDomain(path) => {
                format!("Already within a working directory: {}", path.display())
            }
        }
    }
}

/// True when `target` is `root` itself or lives underneath it (the CC
/// `pathInWorkingPath` containment check, string-normalized).
fn within(target: &Path, root: &Path) -> bool {
    let target = target.to_string_lossy();
    let mut root = root.to_string_lossy().into_owned();
    if root.ends_with(std::path::MAIN_SEPARATOR) {
        root.pop();
    }
    target.as_ref() == root.as_str()
        || target
            .strip_prefix(root.as_str())
            .is_some_and(|rest| rest.starts_with(std::path::MAIN_SEPARATOR))
}

/// Resolves and validates one `/add-dir` argument (contract 232): the
/// `/cd` resolution gate verbatim (`~` expansion, relative resolve,
/// canonicalize, directory), then the domain checks — inside the session
/// cwd or a held additional directory is an idempotent rejection.
pub(crate) fn resolve_add_dir_target(
    session_cwd: &Path,
    held: &[PathBuf],
    arg: &str,
) -> Result<PathBuf, AddDirError> {
    let target = crate::cd::resolve_cd_target(session_cwd, arg).map_err(AddDirError::Resolve)?;
    if within(&target, session_cwd) || held.iter().any(|root| within(&target, root)) {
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
        match crate::run::discover_project_context(root, None, trusted) {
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
    /// Whether the route arm must arm an extension watcher for the new
    /// root (always true on a Full session; the caller skips under
    /// Minimal, where no watcher machinery is armed).
    pub arm_watcher: bool,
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
            let dirs = agent.tool_context().additional_dirs.get();
            warnings.push(format!("dir_added hook: {reason}"));
            dirs
        }
    };
    if let Some(gate) = agent.tool_context().sandbox.as_ref() {
        gate.add_working_root(&target);
    }
    let (layer, layer_warnings) = compose_additional_layer(&dirs, project_trusted);
    warnings.extend(layer_warnings);
    agent.tool_context().additional_context.set(layer);

    let mut notices = vec![format!(
        "Added {} as a working directory for this session.",
        target.display()
    )];
    notices.extend(working_dirs_lines(&agent.tool_context().cwd.get(), &dirs));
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
        arm_watcher: true,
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

/// Reads the LAST recorded snapshot for a session (the dedup baseline the
/// apply face compares against, so an unchanged set never rewrites the same
/// truth). `None` when the store cannot be read or no snapshot exists.
#[must_use]
pub(crate) fn last_workspace_dirs_snapshot(
    store: &shadow_rollout::SessionStore,
    session_id: &str,
) -> Option<Vec<String>> {
    let loaded = store.resume(session_id).ok()?;
    loaded
        .events
        .iter()
        .rev()
        .find_map(|event| match &event.kind {
            shadow_protocol::EventKind::WorkspaceDirsChanged { dirs } => Some(dirs.clone()),
            _ => None,
        })
}

/// Persists the snapshot when the set is non-empty and differs from the
/// last recorded one (an unchanged set never rewrites the same truth). The
/// failure is a warning, never a session error — the wire record is the
/// RESUME convenience, the in-memory set is already live.
pub(crate) fn maybe_persist_snapshot(
    store: &shadow_rollout::SessionStore,
    session_id: &str,
    dirs: &[PathBuf],
    last_recorded: Option<&[String]>,
) -> Result<(), String> {
    if dirs.is_empty() {
        return Ok(());
    }
    let words: Vec<String> = dirs
        .iter()
        .map(|path| path.to_string_lossy().into_owned())
        .collect();
    if last_recorded.is_some_and(|recorded| recorded == words.as_slice()) {
        return Ok(());
    }
    store
        .append_batch(session_id, &[workspace_dirs_snapshot_event(dirs)])
        .map_err(|e| format!("workspace dirs snapshot failed: {e}"))
}

/// Joins one raw entry (a flag value or a config-key value) into the set:
/// resolution + domain validation, then the slot insert and the sandbox
/// root extension. Returns the canonical target, or the operator-facing
/// rejection (surfaced as a warning line — a bad seed never blocks
/// startup).
pub(crate) fn join_seed_entry(
    context: &shadow_core::ToolContext,
    raw: &str,
) -> Result<PathBuf, String> {
    let cwd = context.cwd.get();
    let held = context.additional_dirs.get();
    let target = resolve_add_dir_target(&cwd, &held, raw).map_err(|e| e.message())?;
    context.additional_dirs.insert(target.clone());
    if let Some(gate) = context.sandbox.as_ref() {
        gate.add_working_root(&target);
    }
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
    let dirs = context.additional_dirs.get();
    if !dirs.is_empty() {
        let (layer, layer_warnings) = compose_additional_layer(&dirs, project_trusted);
        warnings.extend(layer_warnings);
        context.additional_context.set(layer);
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
/// 232): slot + sandbox boundary re-join, then the instruction layer
/// composed over the surviving roots with the caller's project-trust
/// stance. The last-snapshot scan itself is [`restore_workspace_dirs`];
/// this is the face every resume path calls so a resumed session's tool
/// domain and prompt layer match the paused one.
pub(crate) fn restore_additional_dirs(
    agent: &AgentLoop,
    events: &[shadow_protocol::Event],
    project_trusted: bool,
) -> Vec<PathBuf> {
    restore_additional_dirs_ctx(agent.tool_context(), events, project_trusted)
}

/// The context-facing restore (the serve face): slot + boundary + layer
/// over a bare tool context.
pub(crate) fn restore_additional_dirs_ctx(
    context: &shadow_core::ToolContext,
    events: &[shadow_protocol::Event],
    project_trusted: bool,
) -> Vec<PathBuf> {
    let restored = restore_workspace_dirs(events);
    for dir in &restored {
        context.additional_dirs.insert(dir.clone());
        if let Some(gate) = context.sandbox.as_ref() {
            gate.add_working_root(dir);
        }
    }
    if !restored.is_empty() {
        let (layer, _warnings) = compose_additional_layer(&restored, project_trusted);
        context.additional_context.set(layer);
    }
    restored
}

/// Restores the additional set from a session's event stream (contract
/// 232): the LAST `workspace_dirs_changed` snapshot is the single truth.
/// Entries that no longer resolve on disk are dropped (a deleted directory
/// cannot mount and every tool call would boundary-reject); the caller
/// surfaces the surviving set. Pre-v28 sessions carry no snapshot and
/// restore empty — the pure-additive kind needs no vintage gate.
#[must_use]
pub(crate) fn restore_workspace_dirs(events: &[shadow_protocol::Event]) -> Vec<PathBuf> {
    let last = events.iter().rev().find_map(|event| match &event.kind {
        shadow_protocol::EventKind::WorkspaceDirsChanged { dirs } => Some(dirs),
        _ => None,
    });
    last.map_or_else(Vec::new, |words| {
        words
            .iter()
            .filter_map(|word| match Path::new(word).canonicalize() {
                Ok(path) => Some(crate::cd::strip_windows_verbatim(path)),
                Err(_) => None,
            })
            .collect()
    })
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
        let registry = std::sync::Arc::new(shadow_core::tooling::builtin_registry());
        let mut context = shadow_core::ToolContext::new(cwd.to_path_buf(), std::env::temp_dir());
        context.permission = Some(std::sync::Arc::new(shadow_core::PolicyGate::new(
            shadow_execpolicy::PermissionModel::new(
                shadow_execpolicy::ApprovalPolicy::Ask,
                shadow_execpolicy::rules::RuleFile::default(),
            ),
        )));
        let runner = shadow_core::subagent::cli_runtime_tuned(
            std::sync::Arc::<dyn shadow_provider::Provider>::clone(&provider),
            std::sync::Arc::clone(&registry),
            std::sync::Arc::new(context.clone()),
            shadow_core::subagent::ChildBoundary::default(),
            Vec::new(),
            shadow_config::AgentSettings::default(),
        );
        context.subagent = Some(std::sync::Arc::new(runner));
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
            agent.tool_context().additional_dirs.get(),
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
            no_approve: false,
        };
        if let Ok(sandbox) = shadow_sandbox::Sandbox::init(config).await {
            let mut context =
                shadow_core::ToolContext::new(boot.path().to_path_buf(), std::env::temp_dir());
            let gate: std::sync::Arc<shadow_sandbox::CoreSandboxGate> =
                std::sync::Arc::new(shadow_sandbox::CoreSandboxGate::new(sandbox));
            context.sandbox =
                Some(std::sync::Arc::clone(&gate)
                    as std::sync::Arc<dyn shadow_core::tools::SandboxGate>);
            let file = additional.path().join("f.txt");
            assert!(
                context
                    .sandbox
                    .as_ref()
                    .expect("gate")
                    .check_path(&file)
                    .is_err(),
                "before the join the additional tree is outside the mounts"
            );
            context
                .sandbox
                .as_ref()
                .expect("gate")
                .add_working_root(&additional.path().to_path_buf());
            assert!(
                context
                    .sandbox
                    .as_ref()
                    .expect("gate")
                    .check_path(&file)
                    .is_ok(),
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
        let dirs = context.additional_dirs.get();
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
            context.additional_dirs.get().is_empty(),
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
                .additional_context
                .get()
                .contains("additional-tree guidance"),
            "the seed composes the instruction layer: {:?}",
            context.additional_context.get()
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
        maybe_persist_snapshot(&store, &session_id, std::slice::from_ref(&a), None)
            .expect("the first snapshot lands");
        maybe_persist_snapshot(&store, &session_id, &[a.clone(), b.clone()], None)
            .expect("the second snapshot lands");
        let loaded = store.resume(&session_id).expect("resumes");
        let restored = restore_workspace_dirs(&loaded.events);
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
        maybe_persist_snapshot(&store, &parent, std::slice::from_ref(&dir), None)
            .expect("the snapshot lands");
        let parent_loaded = store.resume(&parent).expect("parent resumes");
        let fork_at = parent_loaded.events.last().map(|event| event.seq);
        let child = store.fork(&parent, "m", fork_at).expect("forks");
        let loaded = store.resume(&child).expect("child resumes");
        assert_eq!(
            restore_workspace_dirs(&loaded.events),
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
                images: Vec::new(),
            },
            origin: None,
        }];
        assert!(restore_workspace_dirs(&events).is_empty());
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
        let interactive_src = read("interactive.rs");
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
        let spec013 =
            std::fs::read_to_string(manifest.join("specs/shadow-013-hooks-system.spec.md"))
                .expect("013 readable");
        assert!(
            spec013.contains("23"),
            "013 carries the 23-event revision note"
        );
        let spec228 =
            std::fs::read_to_string(manifest.join("specs/shadow-228-hot-reload-wiring.spec.md"))
                .expect("228 readable");
        assert!(
            spec228.contains("232"),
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
