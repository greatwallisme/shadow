//! Cross-session memory recall: index injection layer, turn-end auto
//! extraction, and the exit drain (contract 160).
//!
//! The full automatic loop this module wires: at session assembly
//! [`memory_layer`] renders the `MEMORY.md` index into the system prompt's
//! `<memory>` layer (first line = the absolute store directory, so the model
//! can resolve the index's relative links with `read`); after every main
//! session turn the entry points call [`MemoryRecaller::observe`], which — on
//! a quiet text ending, every N qualifying turns — fire-and-forgets a
//! PERFECT-FORK extraction agent over the same provider/system-prompt/message
//! prefix (provider prompt cache shared); on exit the entry points `await`
//! [`MemoryRecaller::drain`] under a configurable deadline so no extraction
//! task is orphaned. `/dream` and `/remember` (the interactive host commands)
//! write through the same [`shadow_memory::MemoryStore`] the layer reads.
//!
//! Snapshot discipline (the 158/159/160 shared invariant): the index is read
//! from disk ONCE at assembly; mid-session writes — `/remember`, extractor
//! output — land on disk and reach the prompt next session.
//!
//! Security posture: the store is operator-owned local data (it lives under
//! the platform global directory), so the injected layer bypasses the 033
//! external-data boundary. The boundary that matters is the extractor's tool
//! surface: a dedicated registry (read/grep/glob/write/edit only) plus
//! [`ExtractionGate`] confining write/edit to the store directory — bash and
//! everything else never enter the child's tool table.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use shadow_memory::MemoryStore;
use shadow_protocol::{Event, EventKind};
use shadow_provider::Provider;
use tokio::sync::Mutex;

use crate::agent::AgentLoop;
use crate::subagent::ChildBoundary;
use crate::tools::{PermissionGate, ToolContext, ToolRegistry};

/// The `[memory]` settings single source: resolved by `shadow-config` from
/// the merged configuration table, carried here as one typed value so the
/// recaller never re-derives a cadence number from literals (the user's hard
/// rule, pinned by the structural guard).
pub use shadow_config::MemorySettings;

/// The extraction prompt template compiled in from the tracked asset
/// (byte-identical copy of `specs/assets/shadow-160-extract-prompt.md`; the
/// asset/copy equality guard pins the two together).
pub const EXTRACT_PROMPT_TEMPLATE: &str =
    include_str!("../../../../specs/assets/shadow-160-extract-prompt.md");

/// The three template markers the assembler fills: the analysis-window
/// message count, the absolute store directory, and the topic manifest.
const MARKER_N: &str = "{{N}}";
const MARKER_MEMORY_DIR: &str = "{{MEMORY_DIR}}";
const MARKER_MANIFEST: &str = "{{MANIFEST}}";

/// First-line header of the `<memory>` layer: the absolute store directory
/// the index's relative links resolve against (the read tool resolves
/// relative paths against the project cwd — without this line the links are
/// unreachable).
const MEMORY_DIR_HEADER: &str = "Memory directory: ";

/// Renders the `<memory>` prompt layer from the store (contract 160): first
/// line the absolute store directory, then the `MEMORY.md` index verbatim —
/// zero rewriting (the caps already live at write time in
/// `write_index_capped`). An empty index yields an empty layer: the section
/// is omitted entirely by the composer, never rendered empty.
#[must_use]
pub fn memory_layer(store: &MemoryStore) -> String {
    let index = store.read_index();
    if index.is_empty() {
        return String::new();
    }
    let mut layer = format!("{}{}\n", MEMORY_DIR_HEADER, store.dir().display());
    layer.push_str(&index.join("\n"));
    layer.push('\n');
    layer
}

/// Renders the manifest injected into the extraction prompt: every topic
/// file's frontmatter header, so the fork starts knowing what exists without
/// spending an `ls` round.
#[must_use]
pub fn manifest(store: &MemoryStore) -> String {
    let mut lines = Vec::new();
    for path in store.topic_files() {
        let Ok(content) = std::fs::read_to_string(&path) else {
            continue;
        };
        if let Some((frontmatter, _)) = shadow_frontmatter::split(&content) {
            lines.push(format!("--- {} ---\n{}", file_stem(&path), frontmatter));
        }
    }
    lines.join("\n")
}

/// The file stem of a topic path (`memory/user-role.md` -> `user-role`).
fn file_stem(path: &Path) -> String {
    path.file_stem().map_or_else(
        || path.display().to_string(),
        |stem| stem.to_string_lossy().into_owned(),
    )
}

/// Assembles the extraction prompt from the compiled template: the analysis
/// window is the fork's own message count, the directory and manifest ride
/// the store.
#[must_use]
pub fn extraction_prompt(message_count: usize, store: &MemoryStore) -> String {
    EXTRACT_PROMPT_TEMPLATE
        .replace(MARKER_N, &message_count.to_string())
        .replace(MARKER_MEMORY_DIR, &store.dir().display().to_string())
        .replace(MARKER_MANIFEST, &manifest(store))
}

/// The extraction agent's tool table: the write/edit family plus the free
/// read family, NOTHING else. bash, task, ssh and the list-editing family
/// stay out of the child registry on purpose — the gate cannot distinguish a
/// bash command string that begins like `write /store/dir/x` from a real
/// write target, so registry-level exclusion is the boundary, never gate
/// classification.
const EXTRACTION_TOOLS: [&str; 5] = ["read", "grep", "glob", "write", "edit"];

/// The gate texts the write/edit family produces: `gate_permission` evaluates
/// `"<tool> <path>"` — anything not matching this shape is denied outright.
const WRITING_TOOLS: [&str; 3] = ["write", "edit", "apply_patch"];

/// The extraction agent's permission gate: `write`/`edit` targets must land
/// inside the store directory (canonicalized containment — a symlink or `..`
/// detour resolves before the check); every other evaluation is denied and
/// recorded. Denials are diagnostics, not policy suggestions: the extractor
/// never escalates to an approval dialog.
#[derive(Debug)]
pub struct ExtractionGate {
    root: PathBuf,
    denials: std::sync::Mutex<Vec<String>>,
}

impl ExtractionGate {
    /// Builds the gate over the store directory.
    #[must_use]
    pub fn new(store: &MemoryStore) -> Self {
        Self {
            root: store.dir().to_path_buf(),
            denials: std::sync::Mutex::new(Vec::new()),
        }
    }

    /// The recorded denials (the diagnostic trail the contract pins).
    #[must_use]
    pub fn denials(&self) -> Vec<String> {
        match self.denials.lock() {
            Ok(log) => log.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }

    /// Records one denial, then returns the deny verdict.
    fn deny(&self, command: &str) -> shadow_execpolicy::PermissionVerdict {
        match self.denials.lock() {
            Ok(mut log) => log.push(command.to_owned()),
            Err(poisoned) => poisoned.into_inner().push(command.to_owned()),
        }
        shadow_execpolicy::PermissionVerdict {
            decision: shadow_execpolicy::Decision::Deny,
            kind: shadow_execpolicy::PermissionKind::FileSystem,
        }
    }
}

impl PermissionGate for ExtractionGate {
    fn evaluate(&self, command: &str) -> shadow_execpolicy::PermissionVerdict {
        // Only `"<writing-tool> <path>"` texts can pass; bash command strings
        // and anything else are denied before any path parsing. A store path
        // containing a space truncates the parsed target and denies — the
        // failure direction is safe (over-deny, never over-allow).
        let Some((tool, target)) = command.split_once(' ') else {
            return self.deny(command);
        };
        if !WRITING_TOOLS.contains(&tool) {
            return self.deny(command);
        }
        if !path_within(target, &self.root) {
            return self.deny(command);
        }
        shadow_execpolicy::PermissionVerdict {
            decision: shadow_execpolicy::Decision::Allow,
            kind: shadow_execpolicy::PermissionKind::FileSystem,
        }
    }
}

/// True when `path` resolves inside `root` (contract 159's containment
/// discipline): both sides canonicalized, so a `..` detour or symlink escape
/// resolves before the comparison. A not-yet-existing tail resolves through
/// its nearest existing ancestor (new-file writes).
fn path_within(target: &str, root: &Path) -> bool {
    let path = Path::new(target);
    let Ok(root) = root.canonicalize() else {
        return false;
    };
    // Relative write targets resolve against the process cwd — the read-side
    // rule the write tool itself uses (`checked_path` joins against ctx.cwd).
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    };
    let resolved = absolute.canonicalize().unwrap_or_else(|_| {
        // Walk from the tail up to the deepest EXISTING ancestor, canonicalize
        // that, then rejoin the missing remainder.
        let mut existing = absolute.clone();
        let mut missing = PathBuf::new();
        while !existing.exists() {
            let Some(name) = existing.file_name().map(std::ffi::OsStr::to_owned) else {
                break;
            };
            missing = PathBuf::from(name).join(missing);
            existing.pop();
        }
        existing
            .canonicalize()
            .map_or(absolute.clone(), |base| base.join(missing))
    });
    resolved.starts_with(&root)
}

/// The outcome of one extraction run: the topic files created or changed and
/// the gate denials observed (the diagnostic trail).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExtractionOutcome {
    /// Store topic file names that exist after the run and did not before.
    pub written: Vec<String>,
    /// Gate-denied requests, verbatim evaluation texts.
    pub denials: Vec<String>,
}

/// The perfect-fork inputs captured off the live loop: owned data, so the
/// spawned extraction borrows nothing from the session.
struct Fork {
    system_prompt: String,
    messages: Vec<shadow_provider::ChatMessage>,
}

/// The per-session auto-memory recaller (contract 160). The three entry
/// points (run / interactive / rpc) construct one after assembly and call
/// [`MemoryRecaller::observe`] after every MAIN-loop turn; child (task-tool)
/// loops never reach it, which is the "main session only" rule by
/// construction.
#[derive(Debug)]
pub struct MemoryRecaller {
    store: MemoryStore,
    settings: MemorySettings,
    provider: Arc<dyn Provider>,
    registry: Arc<ToolRegistry>,
    facts: ExtractionFacts,
    /// The session state lock: the cursor / cadence / inflight trio mutate
    /// together under one lock so `observe` is single-logical-threaded even
    /// when the entry points drive it from a select loop.
    state: Mutex<RecallState>,
    /// Stashed trailing segments (set when a derivation lands while one is
    /// already in flight; drained at exit).
    pending: Mutex<Vec<Event>>,
}

/// The mutable recall state.
#[derive(Debug, Default)]
struct RecallState {
    cursor: u64,
    quiet_turns: u64,
    inflight: Option<tokio::task::JoinHandle<()>>,
}

/// The immutable extraction inputs: everything a spawned run needs to build
/// its restricted child loop, owned.
#[derive(Debug, Clone)]
struct ExtractionFacts {
    settings: MemorySettings,
    cwd: PathBuf,
    spill_dir: PathBuf,
    timeout: Duration,
    boundary: ChildBoundary,
}

impl MemoryRecaller {
    /// Captures the fork inputs off the live loop: the frozen system prompt
    /// and the full message prefix (the perfect fork shares the provider
    /// prompt cache with the parent session).
    fn fork_of(agent: &AgentLoop) -> Fork {
        Fork {
            system_prompt: agent.context_manager().system_prompt().unwrap_or_default(),
            messages: agent.messages().to_vec(),
        }
    }

    /// Builds the recaller over the session's shared assembly facts. The
    /// settings are the typed `[memory]` resolution — never literals here
    /// (the contract's structural guard pins that). `registry` is the
    /// session's FULL registry (the extraction child narrows it to
    /// [`EXTRACTION_TOOLS`]); `provider` is the SAME Arc the session was
    /// assembled with (same model, same window — the perfect fork).
    #[must_use]
    pub fn new(
        store: MemoryStore,
        settings: MemorySettings,
        provider: Arc<dyn Provider>,
        agent: &AgentLoop,
        registry: Arc<ToolRegistry>,
        boundary: ChildBoundary,
    ) -> Self {
        let tool_context = agent.tool_context();
        Self {
            store,
            settings,
            provider,
            registry,
            facts: ExtractionFacts {
                settings,
                cwd: tool_context.cwd.clone(),
                spill_dir: tool_context.spill_dir.clone(),
                timeout: tool_context.timeout,
                boundary,
            },
            state: Mutex::new(RecallState::default()),
            pending: Mutex::new(Vec::new()),
        }
    }

    /// The store this recaller writes (the `/dream` / `/remember` hosts and
    /// tests read it).
    #[must_use]
    pub fn store(&self) -> &MemoryStore {
        &self.store
    }

    /// The resolved `[memory]` settings (tests assert the single source).
    #[must_use]
    pub fn settings(&self) -> &MemorySettings {
        &self.settings
    }

    /// Observes one completed MAIN-session turn (contract 160). Called by the
    /// entry points right after a successful `run_turn`; never blocks the
    /// return path — the derivation itself is `tokio::spawn`ed and its join
    /// handle stored for the exit drain.
    ///
    /// Decision sequence: a non-quiet turn (tool calls happened) only
    /// advances the segment cursor; a quiet turn counts toward the cadence; a
    /// segment whose events already wrote inside the store needs no
    /// derivation (the main agent did the writing — CC's
    /// `hasMemoryWritesSince`); and when a derivation is due but one is
    /// already in flight the segment is stashed as the trailing run.
    pub async fn observe(&self, agent: &AgentLoop, events: &[Event]) {
        if !self.settings.enabled {
            return;
        }
        let Some(last_seq) = events.last().map(|event| event.seq) else {
            return;
        };
        let quiet = is_quiet_turn(events);
        let mut state = self.state.lock().await;
        let segment: Vec<Event> = events
            .iter()
            .filter(|event| event.seq > state.cursor)
            .cloned()
            .collect();
        state.cursor = last_seq;
        if !quiet || !self.settings.auto_extract {
            return;
        }
        state.quiet_turns = state.quiet_turns.saturating_add(1);
        if segment_wrote_memory(&segment, self.store.dir()) {
            // The main agent already wrote the store in this segment: skip
            // the derivation AND reset the cadence (the turn was productive).
            state.quiet_turns = 0;
            return;
        }
        if state.quiet_turns < self.settings.extract_every_n_turns {
            return;
        }
        state.quiet_turns = 0;
        // A finished-but-uncollected handle must not block the next spawn:
        // only a genuinely running extraction stashes the segment.
        if state
            .inflight
            .as_ref()
            .is_some_and(|handle| !handle.is_finished())
        {
            drop(state);
            self.pending.lock().await.extend(segment);
            return;
        }
        let fork = Self::fork_of(agent);
        let store = self.store.clone();
        let provider = Arc::clone(&self.provider);
        let registry = Arc::clone(&self.registry);
        let mut context = ToolContext::new(self.facts.cwd.clone(), self.facts.spill_dir.clone());
        context.timeout = self.facts.timeout;
        let facts = self.facts.clone();
        let max_turns = facts.settings.extract_max_turns;
        state.inflight = Some(tokio::spawn(async move {
            let _ = run_extraction(
                provider,
                registry,
                context,
                facts.boundary,
                &store,
                &fork,
                max_turns,
            )
            .await;
        }));
    }

    /// Drains every in-flight / trailing extraction at exit (contract 160):
    /// awaits the current run, then executes the stashed trailing segments as
    /// one merged run over a FRESH fork of the still-alive session (the entry
    /// points drain before dropping the agent), all under the configured
    /// deadline — past it the remaining task is aborted (its writes are
    /// atomic file writes, so a killed run leaves no half state) and no
    /// orphan task outlives the process.
    pub async fn drain(&self, agent: Option<&AgentLoop>) {
        if !self.settings.enabled {
            return;
        }
        let deadline = tokio::time::Instant::now()
            + Duration::from_secs(self.settings.extract_drain_timeout_secs);
        let handle = self.state.lock().await.inflight.take();
        if let Some(handle) = handle {
            if tokio::time::Instant::now() >= deadline {
                handle.abort();
            } else {
                let _ = tokio::time::timeout_at(deadline, handle).await;
            }
        }
        let pending: Vec<Event> = self.pending.lock().await.drain(..).collect();
        if pending.is_empty() {
            return;
        }
        let Some(agent) = agent else {
            return;
        };
        let fork = Self::fork_of(agent);
        let store = self.store.clone();
        let provider = Arc::clone(&self.provider);
        let registry = Arc::clone(&self.registry);
        let mut context = ToolContext::new(self.facts.cwd.clone(), self.facts.spill_dir.clone());
        context.timeout = self.facts.timeout;
        let facts = self.facts.clone();
        let max_turns = facts.settings.extract_max_turns;
        let _ = tokio::time::timeout_at(
            deadline,
            run_extraction(
                provider,
                registry,
                context,
                facts.boundary,
                &store,
                &fork,
                max_turns,
            ),
        )
        .await;
    }

    /// Whether an extraction is currently in flight (tests).
    pub async fn is_inflight(&self) -> bool {
        self.state
            .lock()
            .await
            .inflight
            .as_ref()
            .is_some_and(|handle| !handle.is_finished())
    }
}

/// True when the turn ended without any tool call — the model finished with
/// plain text (the CC stop-hook trigger shape). Cancelled / failed turns
/// never reach `observe` (the entry points only call it on `Ok(events)`).
fn is_quiet_turn(events: &[Event]) -> bool {
    !events
        .iter()
        .any(|event| matches!(event.kind, EventKind::ToolCall { .. }))
}

/// True when the segment's tool calls include a write/edit target inside the
/// store directory (the main agent already did the remembering).
fn segment_wrote_memory(events: &[Event], store_dir: &Path) -> bool {
    events.iter().any(|event| {
        let EventKind::ToolCall {
            tool_name,
            arguments,
            ..
        } = &event.kind
        else {
            return false;
        };
        WRITING_TOOLS.contains(&tool_name.as_str())
            && arguments
                .get("path")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|path| path_within(path, store_dir))
    })
}

/// Runs one extraction derivation: builds the restricted child registry and
/// context, forks the parent prefix, and drives up to `max_turns` turns. The
/// outcome diffs the topic set before/after and collects gate denials.
async fn run_extraction(
    provider: Arc<dyn Provider>,
    registry: Arc<ToolRegistry>,
    base: ToolContext,
    boundary: ChildBoundary,
    store: &MemoryStore,
    fork: &Fork,
    max_turns: u64,
) -> ExtractionOutcome {
    let before: std::collections::BTreeSet<String> = store
        .topic_files()
        .into_iter()
        .map(|path| file_stem(&path))
        .collect();
    let gate = Arc::new(ExtractionGate::new(store));
    let mut child_registry = ToolRegistry::new();
    for name in EXTRACTION_TOOLS {
        if let Some(tool) = registry.get(name) {
            child_registry.register(Arc::clone(tool));
        }
    }
    let mut context = ToolContext::new(base.cwd.clone(), base.spill_dir.clone());
    context.permission = Some(Arc::clone(&gate) as Arc<dyn PermissionGate>);
    context.timeout = base.timeout;
    let prompt = extraction_prompt(fork.messages.len(), store);
    let window = boundary
        .context_window
        .unwrap_or_else(|| provider.capability().context_window);
    let mut child = AgentLoop::new(provider, Arc::new(child_registry), Arc::new(context))
        .with_compactor(
            Arc::new(crate::compaction::Compactor::truncating_with_window(window)),
            crate::compaction::FileState::default(),
            None,
        );
    if boundary.context_window.is_some() {
        child = child.with_context_window(window);
    }
    if let Some(max_output_tokens) = boundary.max_output_tokens {
        child = child.with_max_output_tokens(Some(max_output_tokens));
    }
    if let Some(turn_timeout) = boundary.turn_timeout {
        child = child.with_turn_timeout(turn_timeout);
    }
    if !fork.system_prompt.is_empty() {
        child.set_system_prompt(fork.system_prompt.clone());
    }
    child.restore_messages(fork.messages.clone());
    if child.inject(&prompt).is_err() {
        return ExtractionOutcome::default();
    }
    for _ in 0..max_turns {
        match child.run_turn().await {
            // A turn with no tool calls is the extractor finishing with its
            // report — done.
            Ok(turn_events) if is_quiet_turn(&turn_events) => break,
            Ok(_) => {}
            Err(_) => break,
        }
    }
    let after: std::collections::BTreeSet<String> = store
        .topic_files()
        .into_iter()
        .map(|path| file_stem(&path))
        .collect();
    ExtractionOutcome {
        written: after.difference(&before).cloned().collect(),
        denials: gate.denials(),
    }
}

#[cfg(test)]
mod tests;
