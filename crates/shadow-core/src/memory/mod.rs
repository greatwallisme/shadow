//! Cross-session memory recall: index injection layer, turn-end auto
//! extraction and the turn-end dream attempt, plus the exit drain
//! (contract 160 / 180, the 2026-09-23 revision).
//!
//! The full automatic loop this module wires: at session assembly
//! [`memory_layer`] renders the `MEMORY.md` index into the system prompt's
//! `<memory>` layer (first line = the absolute store directory, so the model
//! can resolve the index's relative links with `read`); after every main
//! session turn the entry points call [`MemoryRecaller::observe`], which —
//! per completed turn (the CC Stop shape: once per user request, tool usage
//! or not) — fire-and-forgets a PERFECT-FORK extraction agent over the same
//! provider/system-prompt/message prefix (provider prompt cache shared)
//! behind the prose and direct-write gates, and attempts the turn-end dream
//! behind its hours / throttle / session-count gates; on exit the entry
//! points `await` [`MemoryRecaller::drain`] under a configurable deadline so
//! no extraction task is orphaned. `/dream` and `/remember` (the interactive
//! host commands) write through the same [`shadow_memory::MemoryStore`] the
//! layer reads.
//!
//! Snapshot discipline (the 158/159/160 shared invariant): the index is read
//! from disk ONCE at assembly; mid-session writes — `/remember`, extractor
//! output — land on disk and reach the prompt next session.
//!
//! Security posture: the store is operator-gated at open time (untrusted
//! projects get zero reads, zero injection, zero extraction writes), but its
//! CONTENT derives from external material — the extractor distills web
//! pages, files and tool output into topic files, and that text re-enters
//! the model context with system-level trust across sessions. Every render
//! face therefore applies the same injection hygiene the skills/agents
//! listings get ([`sanitize_memory_text`]: invisible-character strip +
//! angle-bracket neutralization) — memory is never wrapped as an external
//! data block, it is internal content kept tag-safe. The other boundary is
//! the extractor's tool surface: a dedicated registry
//! (read/grep/glob/write/edit only) plus [`ExtractionGate`] confining
//! write/edit to the store directory — bash and everything else never enter
//! the child's tool table.

use std::fmt::Write as _;
use std::fs::OpenOptions;
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use shadow_memory::MemoryStore;
use shadow_protocol::{Event, EventKind};
use shadow_provider::Provider;
use tokio::sync::Mutex;

use crate::agent::{AgentLoop, DebugEmitter};
use crate::subagent::ChildBoundary;
use crate::toolkit::{
    PermissionGate, SandboxGate, Tool, ToolContext, ToolDefinition, ToolError, ToolOutput,
    ToolRegistry,
};

/// The `[memory]` settings single source: resolved by `shadow-config` from
/// the merged configuration table, carried here as one typed value so the
/// recaller never re-derives a cadence number from literals (the user's hard
/// rule, pinned by the structural guard).
pub use shadow_config::MemorySettings;

/// The extraction prompt template compiled in from the crate-internal
/// markdown asset (byte-identical copy of the reviewed finalization asset
/// `specs/assets/shadow-160-extract-prompt.md`; the asset/copy equality
/// guard pins the two together — the same two-copy discipline the 158
/// baseline uses).
pub const EXTRACT_PROMPT_TEMPLATE: &str = include_str!("../prompt/assets/memory-extract.md");

// The recall selector's system prompt and request template live in the
// texts single source (`crate::prompt::texts`) since review fix PR-10/D7 —
// this module consumes [`crate::prompt::texts::recall_selection_request`]
// and the exported selector prompt const.

/// The per-session byte budget for injected recalled memories (contract 160
/// revision; the CC `MAX_SESSION_BYTES` value verbatim —
/// packages/agent/attachments.ts): past it the prefetch does not START at
/// all (a pre-spawn gate, CC line 2485 — not a post-hoc drop), and the count
/// resets naturally when compaction removes old injections from the live
/// context.
const RECALL_MAX_SESSION_BYTES: usize = 60 * 1024;

/// The per-topic-file body cap for recall injection (contract 160 revision;
/// the CC `MAX_MEMORY_BYTES` value verbatim): a selected file larger than
/// 4KiB is truncated at a character boundary with a pointer note — partial
/// content with a read pointer beats dropping the file entirely (CC
/// `readMemoriesForSurfacing` semantics).
const RECALL_MAX_FILE_BYTES: usize = 4 * 1024;

/// The per-file recall line cap (contract 160 second revision, the CC
/// `MAX_MEMORY_LINES` value verbatim): a body over 200 lines is cut to its
/// first 200 BEFORE the byte cap applies — the same line-then-byte order the
/// CC `readFileInRange` line range enforces.
const RECALL_MAX_FILE_LINES: usize = 200;

/// Topic files injected per recall round (contract 025's ≤5 per round).
const RECALL_MAX_TOPICS: usize = 5;

/// Settle-diagnostic text budget: a parse-reason diagnostic echoes
/// model-authored bytes (`MalformedLine` carries the offending frontmatter
/// line verbatim), so the reason clips on a char boundary like every other
/// carried fragment — the timeline/stderr/session faces never render an
/// unbounded line.
const DIAGNOSTIC_MAX_CHARS: usize = 200;

/// The dream reflection prompt template compiled in from the crate-internal
/// markdown asset (contract 180; byte-identical copy of the reviewed
/// finalization asset `specs/assets/shadow-180-dream-prompt.md`, the same
/// two-copy discipline the extract prompt uses). The template markers the
/// assembler fills: the store directory, the session-transcript directory,
/// the activity-log digest directory (the projection's output, the
/// prompt's primary recent-signal source) and the index line cap.
pub const DREAM_PROMPT_TEMPLATE: &str = include_str!("../prompt/assets/dream.md");

/// The three template markers the assembler fills: the analysis-window
/// message count, the absolute store directory, and the topic manifest.
const MARKER_N: &str = "{{N}}";
const MARKER_MEMORY_DIR: &str = "{{MEMORY_DIR}}";
const MARKER_MANIFEST: &str = "{{MANIFEST}}";
const MARKER_INSTRUCTIONS: &str = "{{INSTRUCTIONS}}";

// The `<memory>` layer directory header now lives in the prompt texts
// single source (contract 160).
use crate::prompt::texts::MEMORY_DIR_HEADER;

/// The single memory-content hygiene face (see [`sanitize_memory_text`]),
/// exported for the entry points that render a memory diagnostic on stderr
/// (the extraction trail). A trail line can carry the model's own tool-call
/// text — arbitrary control characters and tag shapes — so the stderr face
/// must run the same neutralization the injection faces do.
#[must_use]
pub fn sanitize_trail_text(text: &str) -> String {
    sanitize_memory_text(text)
}

/// The memory channel's injection hygiene (contract 160 revision, review
/// MEM-2): memory text derives from external content and re-enters the model
/// context with system-level trust across sessions, so every render face
/// strips invisible characters and neutralizes ASCII angle brackets (the
/// skills/agents listings' exact treatment — `<` can never assemble a
/// tag-looking sequence). Applied at RENDER time — the index layer, the
/// extraction manifest and the recall body all funnel through here — not at
/// any single write path, so model-written and hand-written files are
/// covered equally. Memory is NOT wrapped as an external data block: it is
/// internal content kept structurally safe.
fn sanitize_memory_text(text: &str) -> String {
    // 2026-09-26 review fix (AG-10 single-source completion): the trusted
    // channels share ONE composition. The 2026-10-05 批3b修订 narrowed the
    // shared cleaner to escape-family (contract 158) — the memory producer
    // KEEPS full neutralization on top (contract 158's "producer-side
    // existing neutralization rides along as defense in depth"): memory
    // bodies are model/user-written text where a forged `</memory>` or any
    // tag shape must not survive, and code fragments are not the payload.
    // Running it after the shared cleaner is safe: the escape products
    // carry no angle brackets.
    shadow_sanitize::sanitize_trusted_content_neutralized(text)
}

/// Renders the `<memory>` prompt layer from the store (contract 160; 180
/// revision): first line the absolute store directory, then the `MEMORY.md`
/// index through the READ-TIME dual-cap truncation with a WARNING line when
/// a cap fired (the CC `truncateEntrypointContent` face — the model can see
/// the index overflow and tell the user, instead of silently losing its
/// tail; the write-time `write_index_capped` stays the hard backstop). An
/// empty index yields an empty layer: the section is omitted entirely by the
/// composer, never rendered empty. The truncation warning (when a cap fired)
/// rides the same single read — the assembly caller takes it from
/// [`MemoryLayerAssembly`] instead of re-reading the index (contract 180
/// revision, single-read fix: two reads could disagree when an extraction
/// fork rewrites the index between them).
#[must_use]
pub fn memory_layer_with_truncation(store: &MemoryStore) -> MemoryLayerAssembly {
    let index = store.read_index();
    if index.is_empty() {
        return MemoryLayerAssembly {
            layer: String::new(),
            warning: None,
        };
    }
    // The literacy section rides the layer head (contract 160 revision):
    // the main agent learns HOW to use the memory system from the same
    // injection that shows it the index.
    // MEM-N5 (contract 180 批3b修订): the store directory is an on-disk
    // path the operator does not fully control (Unix paths legally contain
    // `<`, `>`, invisible characters) — it rides the same injection
    // sanitation as the index body, so a hostile directory name cannot
    // inject a tag-shaped sequence into the `<memory>` layer.
    let mut layer = format!(
        "{}{}\n",
        MEMORY_DIR_HEADER,
        sanitize_memory_text(&store.dir().display().to_string())
    );
    layer.push_str(crate::prompt::texts::MEMORY_LITERACY_SECTION);
    layer.push_str("\n\n");
    let truncation = shadow_memory::truncate_index(&index.join("\n"));
    // Index lines are model/user-written text (the literacy section teaches
    // the model to write them by hand): they ride the injection hygiene face
    // before entering the system prompt (review MEM-2). The truncation
    // counts stay computed from the ORIGINAL — the WARNING reports what the
    // index on disk looked like, not the sanitized projection.
    layer.push_str(&sanitize_memory_text(&truncation.content));
    layer.push('\n');
    let warning_text = truncation.warning();
    let warning = (!warning_text.is_empty()).then_some(warning_text.clone());
    if let Some(warning) = &warning {
        layer.push_str(warning);
        layer.push('\n');
    }
    MemoryLayerAssembly { layer, warning }
}

/// (review MEM-N7 batch 4a: the standalone truncation-warning accessor was
/// retired — the warning rides the [`MemoryLayerAssembly`] the production
/// entry point already consumes, run-side stderr surfacing included.)
/// The result of one memory-layer assembly (contract 180 revision): the
/// injected layer text and the truncation warning captured from the SAME
/// read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryLayerAssembly {
    /// The full `<memory>` layer text (empty when the index is empty).
    pub layer: String,
    /// The truncation warning when a cap fired, `None` otherwise.
    pub warning: Option<String>,
}

/// Renders the manifest injected into the extraction prompt: every topic
/// file's frontmatter header, so the fork starts knowing what exists without
/// spending an `ls` round.
#[must_use]
pub fn manifest(store: &MemoryStore) -> String {
    manifest_of(&store.topic_files())
}

/// The manifest body for an ALREADY-LISTED topic set (the recall path
/// lists once and threads the set through gate → manifest → selection
/// instead of re-walking the store directory per face).
fn manifest_of(topics: &[PathBuf]) -> String {
    let mut lines = Vec::new();
    for path in topics {
        // Frontmatter lives in the file head, so a bounded probe usually
        // settles the entry without pulling the whole body into memory. A
        // probe without a closed frontmatter block (huge frontmatter, a
        // multi-byte char split at the boundary, any I/O or encoding
        // failure) falls back to the whole-file read — the exact
        // historical behavior — so the output is byte-identical either way.
        let content = match read_head(path, MEMORY_MANIFEST_PROBE_BYTES) {
            Some(head) if shadow_frontmatter::split(&head).is_some() => head,
            _ => {
                let Ok(full) = std::fs::read_to_string(path) else {
                    continue;
                };
                full
            }
        };
        if let Some((frontmatter, _)) = shadow_frontmatter::split(&content) {
            // The manifest rides the extraction fork's prompt: same
            // injection hygiene face as the index layer (review MEM-2) —
            // the block covers stem + frontmatter so a hostile file NAME is
            // neutralized together with its content.
            lines.push(sanitize_memory_text(&format!(
                "--- {} ---\n{}",
                file_stem(path),
                frontmatter
            )));
        }
    }
    lines.join("\n")
}

/// The head probe bound for the manifest's frontmatter-only read: a topic
/// file's frontmatter is a few lines, so 8 KiB settles every real entry
/// without pulling the body in.
const MEMORY_MANIFEST_PROBE_BYTES: u64 = 8 * 1024;

/// Reads at most `max` bytes of `path` as UTF-8; `None` on any I/O or
/// encoding failure (the caller falls back to the whole-file read whose
/// error handling is the historical behavior).
fn read_head(path: &Path, max: u64) -> Option<String> {
    let file = std::fs::File::open(path).ok()?;
    let mut bytes = Vec::new();
    file.take(max).read_to_end(&mut bytes).ok()?;
    String::from_utf8(bytes).ok()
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
/// the store, and `instructions` is the session's FROZEN `<project-context>`
/// layer (contract 186 assembly snapshot — never re-read mid-session). The
/// instruction layer rides the prompt as the dedup checklist (2026-10-14):
/// the fork already carries the same bytes in its inherited system prompt,
/// but the "last ~N messages" framing steers attention away from it, so the
/// extraction prompt repeats the layer at the tail with an explicit
/// do-not-re-extract rule.
#[must_use]
pub fn extraction_prompt(message_count: usize, store: &MemoryStore, instructions: &str) -> String {
    // MEM-N5 review round 2: {{MEMORY_DIR}} stays RAW — the template uses it
    // as the directory the child must WRITE to — a sanitized spelling
    // (fullwidth brackets, stripped invisibles) no longer resolves on disk
    // and the extraction gate exempts only the REAL store dir, so every
    // write would target a nonexistent path. The injection risk is bounded
    // here: the child's tool table is gate-confined to the real store
    // regardless of what the prompt says. The DISPLAY face (the `<memory>`
    // layer head) keeps the hygiene.
    let n = message_count.to_string();
    let memory_dir = store.dir().display().to_string();
    let manifest = manifest(store);
    let instructions = instructions_slot(instructions);
    fill_markers(
        EXTRACT_PROMPT_TEMPLATE,
        &[
            (MARKER_N, n.as_str()),
            (MARKER_MEMORY_DIR, memory_dir.as_str()),
            (MARKER_MANIFEST, manifest.as_str()),
            (MARKER_INSTRUCTIONS, instructions.as_str()),
        ],
    )
}

/// Fills every template marker in ONE left-to-right pass: at each step only
/// the EARLIEST-occurring marker expands and an inserted value is never
/// re-scanned. The chained `.replace` form this replaces rescans the whole
/// accumulated string per step, so a value inserted by an early step could
/// expand at a later one — store-derived manifest text (model-written
/// frontmatter) carrying the literal `{{INSTRUCTIONS}}`, or a marker-shaped
/// store path, would pull another slot's content into the wrong position
/// (2026-10-14 review). Both prompt faces share this single fill.
fn fill_markers(template: &str, slots: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    loop {
        let mut best: Option<(usize, usize)> = None;
        for (index, (marker, _)) in slots.iter().enumerate() {
            if let Some(pos) = rest.find(marker) {
                let better = match best {
                    None => true,
                    Some((_, best_pos)) => pos < best_pos,
                };
                if better {
                    best = Some((index, pos));
                }
            }
        }
        let Some((index, pos)) = best else {
            out.push_str(rest);
            return out;
        };
        let (marker, value) = slots[index];
        out.push_str(&rest[..pos]);
        out.push_str(value);
        rest = &rest[pos + marker.len()..];
    }
}

/// The byte cap for the instruction-layer excerpt in the extraction prompt:
/// the slot is a dedup checklist, not full context (the fork's inherited
/// system prompt already carries the same bytes). 12 KiB covers real
/// instruction chains; a longer chain is cut at a character boundary with a
/// truncation note.
const EXTRACTION_INSTRUCTIONS_MAX_BYTES: usize = 12 * 1024;

/// Renders the `{{INSTRUCTIONS}}` slot. The layer bytes are reused VERBATIM:
/// they are the same trust-gated (159), delimiter-escaped (033
/// `prefix_inject`) bytes the parent system prompt already carries, so a
/// second hygiene pass would only diverge the excerpt from the context it
/// summarizes. An empty layer (no instruction files, untrusted project)
/// renders an explicit none-loaded line so the section never reads as a
/// template bug.
fn instructions_slot(instructions: &str) -> String {
    let trimmed = instructions.trim();
    if trimmed.is_empty() {
        return "(no instruction files loaded)".to_owned();
    }
    if trimmed.len() <= EXTRACTION_INSTRUCTIONS_MAX_BYTES {
        return trimmed.to_owned();
    }
    let mut end = EXTRACTION_INSTRUCTIONS_MAX_BYTES;
    while end > 0 && !trimmed.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n[instruction layer truncated]", &trimmed[..end])
}

/// The extraction agent's executable tool set: the write/edit family plus
/// the free read family plus bash (the read-only pipeline / store-confined
/// rm surface, gated at the [`ExtractionGate`]). Every OTHER parent tool
/// stays in the child's wire table — wrapped to refuse execution by
/// [`ChildDeniedTool`] — so the child's request carries the parent's tool
/// table byte-for-byte (see [`restricted_child_registry`]).
const EXTRACTION_TOOLS: [&str; 6] = ["read", "grep", "glob", "write", "edit", "bash"];

/// The gate texts the write/edit family produces: `gate_permission` evaluates
/// `"<tool> <path>"` — anything not matching this shape is denied outright.
const WRITING_TOOLS: [&str; 3] = ["write", "edit", "apply_patch"];

/// Builds the memory children's tool table (contract 160/180 single
/// source): the FULL parent table with the restriction moved to the
/// execution face — [`EXTRACTION_TOOLS`] pass through as the parent's own
/// objects, every other tool is wrapped by [`ChildDeniedTool`] to refuse
/// `run`. Both forked children (the extraction child and the dream
/// reflection child) narrow through this one builder; the recall selector
/// builds its own read/grep/glob table separately (it never forks the
/// parent prefix, so no cache prefix rides on its table).
///
/// Why the table may no longer NARROW (the 2026-10-16 wire-parity
/// revision): the wire tool table serializes from the registry
/// (`ToolRegistry::schema`), and a six-tool child table forks the provider
/// cache prefix at the tools section — the anthropic adapter's breakpoint 2
/// sits on the table and a linear prefix cache diverges there too — so the
/// child's first round cold-prefills the ENTIRE inherited session prefix.
/// The dream fork and every turn-end extraction paid that tax (the
/// turn-end pass's 120 s budget largely spent before its first action);
/// keeping the table byte-identical lets the fork ride the parent's warm
/// cache instead — the same shape as the CC reference, which restricts its
/// memory forks through a permission callback over an unchanged table.
fn restricted_child_registry(registry: &ToolRegistry) -> ToolRegistry {
    let child_registry = ToolRegistry::new();
    // ONE consistent image of the parent table ([`ToolRegistry::snapshot`]):
    // a two-phase names()/get() walk could interleave with a concurrent
    // extension re-registration and capture a torn table — the exact
    // intermittent cache-prefix break this mirror exists to prevent.
    for (name, tool) in registry.snapshot() {
        let tool: Arc<dyn Tool> = if EXTRACTION_TOOLS.contains(&name.as_str()) {
            tool
        } else {
            Arc::new(ChildDeniedTool { inner: tool })
        };
        // Review fix TS-10's provenance discipline on the mirror path: an
        // extension-sourced tool enters through the tier-arbitrated channel
        // so its tier entry lands in the child registry too — otherwise it
        // would read as built-in here and contract 206's `is_builtin` faces
        // would misfire. (No refusal is possible: each name registers once
        // into a fresh registry.)
        match registry.extension_tier(&name) {
            Some(tier) => {
                child_registry.register_extension(tool, tier);
            }
            None => child_registry.register(tool),
        }
    }
    child_registry
}

/// The wire-parity denial wrapper: the definition passes through untouched
/// so the serialized table matches the parent's request byte-for-byte, and
/// `run` refuses with a fixed denial the model reads as a failed tool
/// result. This wrapper is the ONLY denial face for out-of-set tools — the
/// permission gate is consulted solely inside the state-changing tools' own
/// run paths (write/edit/apply_patch build the `"<tool> <path>"` gate text;
/// bash/ssh gate their command lines), so a call to any other tool always
/// reaches here. In-set write/edit/bash lines still evaluate their gate
/// texts as the second layer. Denials here are failed tool RESULTS and
/// intentionally stay out of the gate's denial trail — the same shape as
/// the pre-parity unknown-tool refusal this wrapper replaced.
#[derive(Debug)]
struct ChildDeniedTool {
    inner: Arc<dyn Tool>,
}

impl Tool for ChildDeniedTool {
    fn definition(&self) -> &ToolDefinition {
        self.inner.definition()
    }

    fn run<'a>(
        &'a self,
        _ctx: &'a ToolContext,
        _args: serde_json::Value,
    ) -> futures::future::BoxFuture<'a, Result<ToolOutput, ToolError>> {
        Box::pin(async move {
            Ok(ToolOutput::error(format!(
                "{} is not available in this memory pass (read, grep, glob, \
                 read-only bash, and store-confined write/edit only)",
                self.inner.definition().name
            )))
        })
    }
}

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
        shadow_protocol::lock::lock(&self.denials).clone()
    }

    /// Records one denial, then returns the deny verdict.
    fn deny(&self, command: &str) -> shadow_execpolicy::PermissionVerdict {
        shadow_protocol::lock::lock(&self.denials).push(command.to_owned());
        shadow_execpolicy::PermissionVerdict {
            decision: shadow_execpolicy::Decision::Deny,
            kind: shadow_execpolicy::PermissionKind::FileSystem,
        }
    }
}

impl PermissionGate for ExtractionGate {
    fn evaluate(&self, command: &str) -> shadow_execpolicy::PermissionVerdict {
        // Arm 1 — `"<writing-tool> <path>"` texts (the write/edit family's
        // evaluation convention): the target must resolve inside the store.
        // `split_once(' ')` hands the FULL remainder (spaces included) as
        // the target, so a store directory containing spaces evaluates
        // correctly — the gate never over-denies a legitimate in-store
        // write. Arm 2 — raw bash commands against the child shell surface
        // (read-only pipelines + store-confined `.md` rm, the 2026-09-23
        // user decision; a bash line whose first word collides with a
        // writing tool's name cannot take arm 1's shape with an in-store
        // target and execute meaningfully, so the order is safe). Anything
        // else is denied with a diagnostic.
        if let Some((tool, target)) = command.split_once(' ')
            && WRITING_TOOLS.contains(&tool)
            && path_within(target, &self.root)
        {
            return shadow_execpolicy::PermissionVerdict {
                decision: shadow_execpolicy::Decision::Allow,
                kind: shadow_execpolicy::PermissionKind::FileSystem,
            };
        }
        if child_shell::is_allowed_child_shell(command, &self.root) {
            return shadow_execpolicy::PermissionVerdict {
                decision: shadow_execpolicy::Decision::Allow,
                kind: shadow_execpolicy::PermissionKind::Command,
            };
        }
        self.deny(command)
    }
}

/// The children's sandbox: the parent boundary wrapped so the store
/// directory itself stays reachable (writing the store is the children's
/// whole job) — free-standing so the spawned dream pass can build it from
/// owned inputs.
fn child_sandbox_for(facts: &ExtractionFacts) -> Option<Arc<dyn SandboxGate>> {
    facts.sandbox.clone().map(|sandbox| {
        let store_dir = facts.store_dir.clone();
        // The transcript directory is the store's parent (`.shadow/`) — the
        // same derivation the dream pass uses for its prompt's grep target;
        // a store mounted directly under a root falls back to itself.
        let transcript_dir = store_dir
            .parent()
            .map_or_else(|| store_dir.clone(), Path::to_path_buf);
        Arc::new(StoreExemptSandbox {
            inner: sandbox,
            store_dir,
            transcript_dir,
        }) as Arc<dyn SandboxGate>
    })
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
    // 2026-10-06 批4a SB-12 (decision #25): the containment check is
    // single-sourced on shadow-protocol::pathing::path_within. The
    // canonicalize/resolve IO work above stays local (it is this boundary's
    // symlink-closing job). On fully-canonical paths the protocol face's
    // lexical normalization is an identity; on the canonicalize-FAILURE
    // fallback the normalization is a deliberate TIGHTENING (review A3):
    // a not-yet-existing `root/sub/../../x` spelling used to pass raw
    // component starts_with while actually landing outside the root —
    // a real escape — and is now denied.
    shadow_protocol::pathing::path_within(&resolved, &root)
}

/// One line of the exit drain's diagnostic trail, TYPED (operator report
/// 2026-10-23). The two kinds are not the same operator problem and must not
/// share a label:
///
/// - [`Self::Denied`] — the extraction gate refused a tool call (the
///   contract-160 "denials leave a trace" promise). Something the model
///   tried to do was blocked.
/// - [`Self::Settled`] — the post-run index settle reported something about
///   the store (a file kept-but-not-indexed, an index-cap eviction). No
///   permission was involved; the store was adjusted or a file was refused.
///
/// The pre-typing shape carried both in one `Vec<String>` and the CLI printed
/// every entry as `memory extraction denied: <line>`, so a perfectly
/// legitimate settle diagnostic ("this file has no frontmatter block") read
/// as a permission denial the operator could not act on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MemoryTrailLine {
    /// A gate-denied tool request, verbatim evaluation text.
    Denied(String),
    /// One settle diagnostic about the store's index rebuild.
    Settled(String),
}

impl MemoryTrailLine {
    /// The line body, without its kind's label.
    #[must_use]
    pub fn text(&self) -> &str {
        match self {
            Self::Denied(text) | Self::Settled(text) => text,
        }
    }
}

/// The outcome of one extraction run: the topic files created or changed and
/// the gate denials observed (the diagnostic trail).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExtractionOutcome {
    /// Store topic file names that exist after the run and did not before.
    pub written: Vec<String>,
    /// Gate-denied requests, verbatim evaluation texts.
    pub denials: Vec<String>,
    /// Oldest index lines the post-run settle's rebuild evicted under the
    /// write-time caps (surfaced, review MEM-5).
    pub index_pruned: usize,
    /// One line per store file the post-run settle refused (kept on disk,
    /// not indexed) — the keep-and-diagnose trail (review MEM-3/MEM-4).
    pub diagnostics: Vec<String>,
}

/// The perfect-fork inputs captured off the live loop: owned data, so the
/// spawned extraction borrows nothing from the session.
struct Fork {
    system_prompt: String,
    messages: Vec<shadow_provider::ChatMessage>,
}

/// The dream reflection prompt assembled from the compiled template
/// (contract 180): the store directory, the session-transcript directory and
/// the index line cap ride the markers (the CC feedback loop — the prompt
/// names the same caps the read-time truncation enforces).
#[must_use]
pub fn dream_prompt(store: &MemoryStore, transcript_dir: &Path, logs_dir: &Path) -> String {
    // MEM-N5 review round 2: both paths stay RAW — {{TRANSCRIPT_DIR}}
    // is the grep root and {{MEMORY_DIR}} the write root, so a
    // sanitized spelling would break both operations (see
    // extraction_prompt). Display-face-only hygiene. {{LOGS_DIR}} joins
    // them as the digest root (the projection's output, the prompt's
    // primary reading source).
    let memory_dir = store.dir().display().to_string();
    let transcript_dir = transcript_dir.display().to_string();
    let logs_dir = logs_dir.display().to_string();
    let index_max_lines = shadow_memory::INDEX_MAX_LINES.to_string();
    fill_markers(
        super::memory::DREAM_PROMPT_TEMPLATE,
        &[
            ("{{MEMORY_DIR}}", memory_dir.as_str()),
            ("{{TRANSCRIPT_DIR}}", transcript_dir.as_str()),
            ("{{LOGS_DIR}}", logs_dir.as_str()),
            ("{{INDEX_MAX_LINES}}", index_max_lines.as_str()),
        ],
    )
}

/// Which entry point started a dream pass (the wire value of the
/// `DreamStarted.trigger` field).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DreamTrigger {
    /// The user ran `/dream`.
    Manual,
    /// The session-exit arm fired (`auto_dream_on_exit`).
    Exit,
    /// The turn-end arm fired (`auto_dream_on_turn_end`, contract 180
    /// 2026-09-23 revision — the CC onyx_plover gate chain analog).
    TurnEnd,
}

impl DreamTrigger {
    /// The wire string.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::Exit => "exit",
            Self::TurnEnd => "turn_end",
        }
    }
}

/// The outcome of one LLM dream pass (contract 180): settle statistics plus
/// the reflection agent's consolidation summary for the timeline report.
/// Non-success outcomes carry their CAUSE ([`DreamSkip`]) so the consumers
/// render distinct, truthful messages instead of folding every failure into
/// "busy" (contract 180 revision, 2026-09-03 cause-typing fix).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DreamOutcome {
    /// Topic files that exist after the pass and did not before.
    pub topics_added: usize,
    /// Topic files whose CONTENT changed during the pass (merged, corrected,
    /// normalized). A file the pass merely re-read does not count: the report
    /// used to claim every pre-existing file as "updated", which made a pass
    /// that wrote nothing look like a full consolidation.
    pub topics_updated: usize,
    /// Topic files present before the pass and gone after it (a merge or a
    /// retirement the reflection performed). Surfaced so the operator can see
    /// real consolidation instead of inferring it from a shrinking file
    /// count.
    pub topics_removed: usize,
    /// Index lines the settle's rebuild evicted under the write-time caps
    /// (contract 180 keep-and-diagnose revision, review MEM-5 — the eviction
    /// is surfaced, not silent). The settle rebuilds from a NAME-SORTED topic
    /// listing, so the dropped slice is the alphabetically first entries, not
    /// the oldest.
    pub index_pruned: usize,
    /// One line per store file the settle refused (kept on disk, not
    /// indexed) — the keep-and-diagnose trail the report faces append
    /// verbatim (review MEM-3/MEM-4).
    pub diagnostics: Vec<String>,
    /// Settle outcome (contract 180 second revision): `true` when the settle
    /// legalized the store — a full pass OR an internally abandoned pass
    /// that ran its settle; `false` when the pass never ran (locked /
    /// rejected / raced) and the store is untouched.
    pub ok: bool,
    /// The reflection agent's summary (empty when the pass failed).
    pub summary: String,
    /// Why a pass was skipped or abandoned. `Some([`DreamSkip::TimedOut`])`
    /// still ran the settle — the cause distinguishes the report wording,
    /// never the `ok` face.
    pub skip: Option<DreamSkip>,
    /// The written topic file stems (added or content-updated against the
    /// pre-pass snapshot) — the banner and stale-notice faces consume the
    /// names, never a recount (contract 180 2026-09-23).
    pub topics: Vec<String>,
}

impl DreamOutcome {
    /// The report-tail rendering shared by every host face (single source:
    /// the interactive `/dream` timeline and the exit-dream stderr trail
    /// append the same text). Empty when there is nothing to report. The
    /// list is naturally bounded by the topic-file scan ceiling — every
    /// refused file is rendered, never tallied away.
    #[must_use]
    pub fn diagnostics_suffix(&self) -> String {
        let mut tail = String::new();
        if self.index_pruned > 0 {
            let _ = write!(
                tail,
                "; index cap dropped {} leading line(s) — the rebuild is \
                 name-sorted, so these are the alphabetically first topics \
                 (their files remain)",
                self.index_pruned
            );
        }
        for diagnostic in &self.diagnostics {
            let _ = write!(tail, "\n  dream: {diagnostic}");
        }
        tail
    }
}

/// Why a dream pass did not run (contract 180 revision, cause typing):
/// consumers distinguish a held lock (transient busy) from a rejected
/// prompt (a real error) — they are not the same operator problem.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DreamSkip {
    /// Another pass holds the consolidate lock (transient; retry later).
    Locked,
    /// The dream prompt failed to inject into the forked child (a real
    /// error, not busy).
    InjectRejected,
    /// A stale-lock break lost the recreate race (another staleness breaker
    /// won; transient).
    LockRace,
    /// The pass overran its cooperative cutoff (contract 180 second
    /// revision): the internal deadline elapsed or the caller's stop marker
    /// fired — the reflection stopped at the next round boundary, the
    /// settle still ran, and the lock released through the RAII guard.
    TimedOut,
}

/// The cooperative cutoffs one dream pass observes INSIDE its own future
/// (contract 180 second revision, user decision 2026-09-03): the reflection
/// loop checks both at every round head and self-terminates — it runs the
/// settle and returns a [`DreamSkip::TimedOut`] cause instead of relying on
/// an outer `timeout` that would drop the future and skip the cleanup.
/// Exit arms arm a deadline; the interactive arm arms a stop marker (Ctrl-C /
/// hangup) and no deadline — a manual pass may run as long as it likes.
#[derive(Debug, Clone, Default)]
pub struct DreamLimits {
    /// The wall-clock instant after which the reflection stops starting new
    /// rounds (`None` — no internal budget; the exit arms derive it from
    /// `dream_timeout_secs`).
    pub deadline: Option<tokio::time::Instant>,
    /// The caller's cooperative stop flag (the TUI shutdown arm sets it and
    /// returns to its render select — the pass observes it at the next round
    /// boundary).
    pub stop: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
}

impl DreamLimits {
    /// The abandonment cause when a cutoff fired between rounds: the internal
    /// deadline or the stop marker both end the reflection NOW — the settle
    /// still runs and the lock releases through the guard.
    fn fired(&self) -> bool {
        self.stop
            .as_ref()
            .is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Relaxed))
            || self
                .deadline
                .is_some_and(|instant| tokio::time::Instant::now() >= instant)
    }
}

/// The settle's full outcome (contract 180 revision, keep-and-diagnose):
/// the report counts plus one diagnostic per refused file. Refused files
/// STAY on disk — the settle's job is making the INDEX legal, not policing
/// the disk, and its deletion is the user's call. Refusal drops the file
/// from the INDEX layer only: the recall selector and the extraction
/// manifest scan the topic directory directly (`topic_files`), so refusal
/// is NOT quarantine and the file's bytes stay one selector reply away
/// from context — keeping it is a byte-preservation decision, not a safety
/// claim (review round 5dafde2).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DreamSettleReport {
    /// Topic files that exist after the settle and did not before (the
    /// dream face's count; the extraction settle does not consume it and
    /// leaves all three counters at zero).
    pub added: usize,
    /// Topic files whose CONTENT differs from the pre-pass snapshot (the
    /// dream face's count; zero under the extraction settle).
    pub updated: usize,
    /// Topic files the pass retired: present in the pre-pass snapshot and
    /// gone at settle time (the dream face's count; zero under the
    /// extraction settle, which never deletes).
    pub removed: usize,
    /// Index lines the write-time cap dropped during the rebuild (surfaced —
    /// the write-side counterpart of the read-time WARNING). The rebuild is
    /// name-sorted, so these are the alphabetically first topics, not the
    /// oldest.
    pub index_pruned: usize,
    /// One line per refused file, `<file>: <reason>` — unparsable
    /// frontmatter, an unsafe topic name, a name/file mismatch, or a
    /// duplicate topic name (the other file keeps the index line). Empty
    /// when every file settled.
    pub diagnostics: Vec<String>,
}

/// Deterministic settle after the LLM reflection pass (contract 180;
/// keep-and-diagnose revision, review MEM-3/MEM-4/MEM-8): the reflection
/// wrote topic files; the settle makes the store INDEX legal again and
/// NORMALIZES the surviving files (canonical frontmatter, single-line
/// description) before the index rebuild — the explicit consolidation
/// pass, where rewriting is the semantics the user asked for. See
/// [`settle_core`] for the shared mechanics and [`extraction_settle`] for
/// the automatic, file-preserving face.
///
/// `baseline` is the PRE-PASS file snapshot (taken before the reflection
/// ran, contract 180 revision): the added/updated split compares the settled
/// store against it, never against the settle's own read (which would make
/// `added` permanently zero).
///
/// # Errors
///
/// Returns an error when the final index write fails.
pub fn dream_settle(
    store: &MemoryStore,
    baseline: &[(PathBuf, String)],
) -> Result<DreamSettleReport, shadow_memory::MemoryError> {
    settle_core(store, Some(baseline), true)
}

/// Deterministic settle after the extraction fork stops (contract 160
/// revision, review R-2; round 5dafde2 split it off [`dream_settle`]):
/// the fork's hand-written index lines are REPLACED by the rebuild (never
/// trusted) and refused files are kept and diagnosed — but topic files are
/// NOT rewritten. Normalization is the /dream pass's explicit consolidation
/// semantics; this face runs automatically every N turns, and a rewrite
/// here would silently strip unknown frontmatter keys and hand formatting
/// from the user's bytes. The index rebuild is the whole job: `MEMORY.md`
/// is a derived projection of the topic files (contract 025/109), and the
/// rebuild re-derives it from the parsed-and-validated entries only.
///
/// `added`/`updated` stay zero — the extraction face never consumes them,
/// so no pre-pass content snapshot is taken for their sake.
///
/// # Errors
///
/// Returns an error when the final index write fails (the caller degrades
/// it into a trail line — the fork's own index lines then survive on disk
/// until the next settle replaces them).
pub fn extraction_settle(
    store: &MemoryStore,
) -> Result<DreamSettleReport, shadow_memory::MemoryError> {
    settle_core(store, None, false)
}

/// The STARTUP index repair (operator report 2026-10-23): re-derives
/// `MEMORY.md` from the topic files before any session reads it, so a store
/// left mid-write by an abandoned pass is repaired on the next launch.
///
/// Why this exists — the measured defect: the dream pass's reflection can be
/// cut off by its OUTER backstop (`dream_timeout_secs` + settle grace), and
/// that arm drops the pass future mid-flight, so [`dream_settle`] never runs
/// while the reflection has ALREADY written topic files. The result on disk
/// is a store whose files exist and whose index does not list them — the
/// operator's store held `project_git_history_rewrite.md` on disk with no
/// `MEMORY.md` line for it, invisible to the layer injected into the main
/// agent's system prompt. 16 of the 18 recorded dream attempts had ended
/// exactly that way.
///
/// This face is [`extraction_settle`]'s (index-only, topic files never
/// rewritten) plus a startup-appropriate error posture: a failure is
/// reported by the caller as one stderr warning and NEVER blocks the
/// session — a memory index is not worth refusing to start over. Pure
/// directory scan and parse, zero LLM calls, and the write is skipped
/// entirely when the index already matches (see
/// `MemoryStore::write_index_capped`), so a healthy store pays one scan and
/// no write.
///
/// The consolidate lock is deliberately NOT taken: this face writes only
/// the index derivation, and blocking session start on another process's
/// dream pass would be a worse failure than a stale index for one session.
/// [`repair_index_after_backstop`] is the second caller — same mechanism,
/// the abort-time face.
///
/// # Errors
///
/// Returns the classifyable store error (an unreadable directory degrades to
/// an empty scan inside the store itself) so the caller can name the cause
/// on stderr.
pub fn repair_index_on_startup(
    store: &MemoryStore,
) -> Result<DreamSettleReport, shadow_memory::MemoryError> {
    settle_core(store, None, false)
}

/// The backstop arm's index repair, as a fragment appended to the dream
/// report text: when the outer `timeout_at` discarded a pass mid-flight its
/// own settle never ran, while the reflection may already have written
/// topic files ([`repair_index_on_startup`] documents the measured shape).
/// Called by the turn-end arm and the exit arm — the two faces that wrap
/// [`run_dream`] in that outer timeout.
///
/// Index-only, never a topic-file rewrite: the pass was CUT OFF, not
/// consolidated, and normalization is the completed pass's semantics. A
/// failure is reported in the fragment (the abort already happened; there is
/// nothing left to fail).
#[must_use]
pub fn repair_index_after_backstop(store: &MemoryStore) -> String {
    match repair_index_on_startup(store) {
        Ok(report) => {
            let mut fragment = String::from("; index repaired from the topic files");
            if report.index_pruned > 0 {
                let _ = write!(
                    fragment,
                    "; index cap evicted {} oldest line(s) (topic files remain)",
                    report.index_pruned
                );
            }
            for diagnostic in &report.diagnostics {
                let _ = write!(fragment, "\n  dream: {diagnostic}");
            }
            fragment
        }
        Err(error) => format!("; index repair failed after the abort ({error})"),
    }
}

/// The settle's shared mechanics (contract 180; keep-and-diagnose): parse
/// every scanned file through the single frontmatter rules, validate every
/// indexed topic name through the single sanitizer, rebuild the index from
/// the surviving entries (`shadow_memory::index_line` — the cross-crate
/// single source) under the write-time caps.
///
/// Refusal is KEEP-AND-DIAGNOSE: a file that fails to parse stays on disk
/// untouched and merely gets NO index line (one diagnostic per refusal). The
/// former remove-on-refusal behavior silently destroyed user-written memories
/// over a one-line typo (review MEM-3/MEM-4). An unusable FRONTMATTER name no
/// longer refuses the file: when the file stem validates unchanged it becomes
/// the index coordinate with a correction diagnostic (2026-10-14 revision —
/// the stem is a real in-store name, so the fallback can never escape the
/// store); only a file whose stem is itself unusable keeps the refusal. The
/// refusal drops the file from the index layer only — recall and the
/// manifest scan the directory — so it is a byte-preservation decision,
/// never a safety claim. The
/// duplicate-name arm is defense-in-depth kept from the pre-revision
/// shape: while the name == file-stem check is enforced it is unreachable
/// through the public surface (two distinct files cannot both carry the
/// same stem-matched name), and it still guarantees one index line per
/// topic name should that invariant ever loosen.
///
/// `normalize_files` (the dream face) round-trip rewrites each surviving
/// file whose on-disk bytes differ from its canonical form — the 103/118
/// validate-before-write invariant: nothing is written until every indexed
/// entry validated. A failed rewrite releases the name it had claimed in
/// the dedup set, so the honest outcome is "no line" for both files rather
/// than a false "the other file keeps the index line" for the loser
/// (review round 5dafde2).
fn settle_core(
    store: &MemoryStore,
    baseline: Option<&[(PathBuf, String)]>,
    normalize_files: bool,
) -> Result<DreamSettleReport, shadow_memory::MemoryError> {
    // The pre-settle store read — the same single source the dream pass's
    // baseline uses (97afaf5 review F19: the scan loop existed here as a
    // byte-identical second copy that drifts the moment one side changes).
    let (before, scan_dropped) = snapshot_topic_files(store);
    let mut report = DreamSettleReport::default();
    // MEM-6 (batch 4c2, third-party review): the scan ceiling's drop is
    // diagnosed, never silent — a settle rebuild that quietly wrote an
    // index missing the beyond-cap files' lines looked like successful
    // housekeeping while it was losing recall coverage.
    if scan_dropped > 0 {
        report.diagnostics.push(format!(
            "topic scan hit the {}-file ceiling; {scan_dropped} file(s) beyond it are not indexed — consolidate (/dream) or prune",
            shadow_memory::SCAN_MAX_FILES
        ));
    }
    let mut entries: Vec<(String, shadow_memory::MemoryEntry)> = Vec::new();
    let mut seen: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for (path, content) in &before {
        let file = file_stem(path);
        // The diagnostic LABEL rides the hygiene face: a control-character /
        // tag-bearing file name passes the `.md` scan filter, and the line
        // reaches the timeline, stderr and the session file. The RAW stem
        // stays the name-mismatch comparison operand — sanitizing there
        // could manufacture a false match (review MEM-2, diagnostics face).
        let label = sanitize_memory_text(&file);
        // The parse reason rides the diagnostic: "unparsable frontmatter"
        // alone told the operator nothing about WHY a file that reads clean
        // was refused (an unknown type word, a colon-less line — the error
        // text names it). The reason text can carry model-authored bytes
        // (MalformedLine echoes the offending line), so it passes the same
        // hygiene face as the label.
        let parse_result = shadow_memory::MemoryEntry::from_markdown(content);
        if let Err(error) = &parse_result {
            report.diagnostics.push(format!(
                "{label}: unparsable frontmatter ({}; kept on disk, not indexed)",
                activity_log::clip_with(
                    &sanitize_memory_text(&error.to_string()),
                    DIAGNOSTIC_MAX_CHARS
                )
            ));
        }
        let Ok(mut parsed) = parse_result else {
            continue;
        };
        // The frontmatter `name` is model-filled text, so the file STEM is
        // the index coordinate of last resort (2026-10-14 revision): when
        // the frontmatter name is unusable (unsafe characters, or simply
        // not the file name) but the stem validates UNCHANGED, the entry is
        // indexed under the stem instead of being dropped from the index —
        // the file already sits inside the store, so its own name can never
        // escape it, and a one-field typo no longer makes a memory
        // index-invisible. The stem must validate to itself: a trim-altered
        // stem would point the index line at a
        // nonexistent file. With no usable stem the historical
        // keep-and-diagnose refusal stands. Either way the rejected
        // frontmatter value rides the diagnostic through the same hygiene
        // face as the label, and each name is validated EXACTLY ONCE with
        // the validated value riding the entry (review MEM-8: no second
        // sanitization pass, no silent-empty fallback).
        let front = shadow_memory::safe_topic_name(&parsed.name);
        let stem = shadow_memory::safe_topic_name(&file).filter(|stem| stem == &file);
        let name = match (&front, &stem) {
            (Some(front), _) if front == &file => file.clone(),
            (_, Some(stem)) => {
                let rejected = sanitize_memory_text(&parsed.name);
                let cause = if front.is_none() {
                    format!("frontmatter name `{rejected}` is not a safe path component")
                } else {
                    format!("frontmatter name `{rejected}` does not match the file name")
                };
                report
                    .diagnostics
                    .push(format!("{label}: {cause}; indexed under the file stem"));
                stem.clone()
            }
            (_, None) => {
                let rejected = sanitize_memory_text(&parsed.name);
                let cause = if front.is_none() {
                    format!("topic name `{rejected}` is not a safe path component")
                } else {
                    format!("frontmatter name `{rejected}` does not match the file name")
                };
                report.diagnostics.push(format!(
                    "{label}: {cause} and the file stem is unusable as a fallback (kept on disk, not indexed)"
                ));
                continue;
            }
        };
        // The corrected name rides the entry: the dream face's normalization
        // rewrite then repairs the file's frontmatter to match, while the
        // extraction face (no rewrite) only derives the index from it.
        parsed.name.clone_from(&name);
        if !seen.insert(name.clone()) {
            report.diagnostics.push(format!(
                "{label}: duplicate topic name `{name}` (the other file keeps the index line)"
            ));
            continue;
        }
        if normalize_files {
            let rendered = parsed.to_markdown();
            // Byte-identical files skip the write (no mtime churn); only a
            // real divergence is normalized.
            if content != &rendered && std::fs::write(path, rendered).is_err() {
                seen.remove(&name);
                report.diagnostics.push(format!(
                    "{label}: normalization rewrite failed (kept as written, not indexed)"
                ));
                continue;
            }
        }
        // The added/updated split is the dream face's report; the extraction
        // face has no baseline and never consumes the counts (all stay zero).
        // "Updated" compares CONTENT against the pre-pass snapshot: a file the
        // pass only re-read is unchanged, and reporting it as updated made a
        // no-op pass indistinguishable from a real consolidation.
        if let Some(baseline) = baseline {
            match baseline.iter().find(|(before_path, _)| before_path == path) {
                None => report.added += 1,
                Some((_, before_content)) if before_content != content => report.updated += 1,
                Some(_) => {}
            }
        }
        entries.push((name, parsed));
    }
    // Rebuild the index from the surviving entries under the caps — through
    // the single format source, never a hand-written template (review
    // MEM-1).
    let lines: Vec<String> = entries
        .iter()
        .map(|(name, entry)| shadow_memory::index_line(name, &entry.description))
        .collect();
    report.index_pruned = store.write_index_capped(&lines)?;
    // Retirements are a dream-face count: the extraction settle passes no
    // baseline and never deletes, so it stays zero there.
    if let Some(baseline) = baseline {
        report.removed = count_removed(baseline, &before);
    }
    Ok(report)
}

/// The pre-pass store snapshot (contract 180 revision): the topic files
/// with their contents, captured BEFORE the reflection pass runs — the
/// baseline the settle's added/updated split compares against.
fn snapshot_topic_files(store: &MemoryStore) -> (Vec<(PathBuf, String)>, usize) {
    let (files, dropped) = store.topic_files_capped();
    let snapshot = files
        .into_iter()
        .filter_map(|path| {
            std::fs::read_to_string(&path)
                .ok()
                .map(|content| (path.clone(), content))
        })
        .collect();
    (snapshot, dropped)
}

/// Counts the topic files the pass retired: present in the PRE-pass snapshot
/// but absent from the post-pass scan. A merge or a deletion the reflection
/// performed is real consolidation, so it must be visible in the report — the
/// file count silently shrinking was the only witness before.
fn count_removed(baseline: &[(PathBuf, String)], after: &[(PathBuf, String)]) -> usize {
    baseline
        .iter()
        .filter(|(path, _)| !after.iter().any(|(existing, _)| existing == path))
        .count()
}

/// The consolidate lock held RAII-style (contract 180 second revision): the
/// lock file's lifetime binds to the guard's `Drop`, so every exit path —
/// normal return, an error, a cooperative abandonment, the outer-backstop
/// timeout dropping the future, even an unwind — releases the lock. A tail
/// `remove_file` statement (the pre-guard shape) leaked the lock whenever
/// the future was dropped at a non-cooperative point; that shape is retired.
struct ConsolidateLock {
    path: std::path::PathBuf,
}

impl Drop for ConsolidateLock {
    fn drop(&mut self) {
        // Best-effort release: a failed removal leaves the stale window to
        // break the lock later (the same tolerance the tail statement had).
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Runs one LLM dream reflection pass under the consolidate lock (contract
/// 180): perfect fork of the live session (same provider Arc, same message
/// prefix — the provider prompt cache is shared with the parent), restricted
/// registry (read/grep/glob + write/edit confined to the store — bash never
/// enters the child table, the user's 2026-09-02 decision), the dream prompt
/// (CC four-phase alignment), then the deterministic settle. A held lock is
/// reported as busy with the store untouched. The lock release binds to the
/// RAII guard's drop — never a tail statement.
///
/// `limits` carries the cooperative cutoffs (contract 180 second revision):
/// the reflection loop checks the internal deadline and the stop marker at
/// every round head; when one fires the pass stops starting new rounds, runs
/// the settle, and returns a [`DreamSkip::TimedOut`] cause with the real
/// settle outcome. Callers may additionally wrap this future in an outer
/// `tokio::time::timeout` as a pure backstop against a non-cooperative hang —
/// dropping the future still releases the lock through the guard, but the
/// settle is then skipped (the cooperative path is the one that runs it).
///
/// # Errors
///
/// Returns the lock / IO errors from the settle path; turn failures surface
/// in [`DreamOutcome::ok`] rather than as errors (a failed reflection must
/// still release the lock).
pub async fn run_dream(
    recaller: &MemoryRecaller,
    agent: Option<&AgentLoop>,
    trigger: DreamTrigger,
    limits: DreamLimits,
) -> Result<DreamOutcome, shadow_memory::MemoryError> {
    run_dream_owned(
        recaller.dream_inputs(),
        agent.map(MemoryRecaller::fork_of),
        trigger,
        limits,
        Arc::clone(&recaller.pending_stale),
    )
    .await
}

/// The owned dream body every driver shares: everything the pass reads is
/// owned, so the future is `'static` and spawnable. The stale-notice park
/// (97afaf5 review F13) rides the cloned queue handle, not the recaller —
/// the manual pass runs detached and must not borrow the session.
async fn run_dream_owned(
    inputs: DreamInputs,
    fork: Option<Fork>,
    trigger: DreamTrigger,
    limits: DreamLimits,
    pending_stale: Arc<std::sync::Mutex<Vec<MemoryStaleNotice>>>,
) -> Result<DreamOutcome, shadow_memory::MemoryError> {
    let outcome = dream_with_lock(inputs, fork, trigger, limits).await;
    if let Ok(report) = &outcome
        && !report.topics.is_empty()
    {
        park_stale_notice(&pending_stale, &report.topics);
    }
    outcome
}

/// Spawns the manual dream pass DETACHED (contract 160, the 2026-10-14
/// revision): the interactive `/dream` no longer awaits the pass inline —
/// the idle event loop stays live, so the operator keeps typing, submits new
/// turns and interrupts the pass with Esc while it runs. The inputs and the
/// agent fork are captured ON this side of the spawn (the same discipline as
/// the turn-end arm); the returned handle is the completion face the host
/// polls for the typed outcome. The stop marker ends the pass at its next
/// round boundary with a full settle.
#[must_use]
pub fn spawn_manual_dream(
    recaller: &MemoryRecaller,
    agent: Option<&AgentLoop>,
    stop: Arc<std::sync::atomic::AtomicBool>,
) -> tokio::task::JoinHandle<Result<DreamOutcome, shadow_memory::MemoryError>> {
    let inputs = recaller.dream_inputs();
    let fork = agent.map(MemoryRecaller::fork_of);
    let pending_stale = Arc::clone(&recaller.pending_stale);
    tokio::spawn(async move {
        run_dream_owned(
            inputs,
            fork,
            DreamTrigger::Manual,
            DreamLimits {
                deadline: None,
                stop: Some(stop),
            },
            pending_stale,
        )
        .await
    })
}

/// Owned inputs for one dream pass (contract 180 2026-09-23 revision): the
/// turn-end arm fires from `tokio::spawn`, so nothing may borrow the
/// recaller or the live agent across the await — everything the pass reads
/// is cloned once at arm time, and the fork (the live agent's prefix) is
/// captured on the caller's side of the spawn.
#[derive(Clone)]
pub(crate) struct DreamInputs {
    store: MemoryStore,
    provider: Arc<dyn Provider>,
    registry: Arc<ToolRegistry>,
    facts: ExtractionFacts,
    max_turns: u64,
    timeout_secs: u64,
}

impl MemoryRecaller {
    /// Snapshots the dream pass inputs off the recaller.
    fn dream_inputs(&self) -> DreamInputs {
        DreamInputs {
            store: self.store.clone(),
            provider: Arc::clone(&self.provider),
            registry: Arc::clone(&self.registry),
            facts: self.facts.clone(),
            max_turns: self.settings.dream_max_turns,
            timeout_secs: self.settings.dream_timeout_secs,
        }
    }
}

/// The turn-end dream task body (contract 180 2026-09-23 revision; the
/// 2026-09-24 revision arbitrates the lock BEFORE the pair — a locked-busy
/// attempt stays silent, spec 180's zero-events pin, where the pair used
/// to straddle the arbitration and land on every busy skip — and writes
/// the consolidation stamp on every completed attempt, never on a pass the
/// outer backstop discarded or one that errored before its settle — the
/// 2026-09-24 second review revision). The cooperative
/// deadline comes from `dream_timeout_secs`, the outer backstop adds the
/// same settle grace the exit arm uses, and the lifecycle pair rides the
/// wired sink (faces without a session store skip persistence — the pass
/// still runs; the manual/exit arms keep their own stderr faces). The pair
/// is emitted in TRUE order — DreamStarted after the lock is acquired but
/// before the pass (the TUI status bar arms the moment dreaming begins,
/// the CC spinner face), DreamFinished after it (clears the bar and
/// carries the typed report) — with the CC `memory_saved` banner
/// (`Improved N memories`, decoded 5236.js) and the stale notice parked
/// for the next turn head in between when the reflection actually wrote
/// topic files.
async fn run_turn_end_dream(
    inputs: DreamInputs,
    fork: Option<Fork>,
    sink: Option<MemoryEventSink>,
    notices: Arc<std::sync::Mutex<Vec<MemoryStaleNotice>>>,
    trace: Option<DebugEmitter>,
    started_emitted: &Arc<std::sync::atomic::AtomicBool>,
    finished_emitted: &Arc<std::sync::atomic::AtomicBool>,
) {
    let probe = |message: String| {
        if let Some(trace) = trace.as_ref() {
            trace.emit(shadow_protocol::DebugChannel::Memory, message);
        }
    };
    let store = inputs.store.clone();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(inputs.timeout_secs);
    // The lock arbitrates BEFORE the lifecycle pair (spec 180, the
    // locked-busy scenario): a busy lock means another pass is already
    // running — the skip is silent (zero events) and the operator sees the
    // live pass's own pair instead. An IO error on the lock file is the
    // same shape: no attempt ran, so no pair and no stamp.
    let lock = match acquire_consolidate_lock(&store) {
        Ok(LockAcquisition::Acquired(lock)) => lock,
        Ok(LockAcquisition::Busy | LockAcquisition::Race) => {
            probe("turn-end dream: lock busy; silent skip (zero events)".to_owned());
            return;
        }
        Err(error) => {
            probe(format!(
                "turn-end dream: lock io error {error}; silent skip"
            ));
            return;
        }
    };
    let started_ts = crate::agent::session_clock().now();
    if let Some(sink) = sink.as_ref() {
        sink(&[dream_started_event(
            started_ts,
            DreamTrigger::TurnEnd.as_str(),
        )]);
        // The exit drain's close-out pairs the started half only when one
        // is on disk: the flag rises strictly after the append, and the
        // two writes are adjacent sync code (no await between them), so an
        // abort can never split this pair of statements.
        started_emitted.store(true, std::sync::atomic::Ordering::SeqCst);
    }
    probe("turn-end dream: pass started".to_owned());
    let outcome = tokio::time::timeout_at(
        deadline + Duration::from_secs(DREAM_SETTLE_GRACE_SECS),
        dream_pass(
            inputs,
            fork,
            DreamTrigger::TurnEnd,
            DreamLimits {
                deadline: Some(deadline),
                ..DreamLimits::default()
            },
        ),
    )
    .await;
    // Only a completed attempt moves the anchor (contract 180, the
    // 2026-09-24 second review revision): an Elapsed backstop discarded the
    // pass before its settle — stamping it would push every attempt inside
    // the next dream_min_hours away for one hung provider.
    if should_write_stamp_after_backstop(&outcome) {
        write_consolidation_stamp(&store);
    }
    // The BACKSTOP arm's index repair (operator report 2026-10-23): an
    // `Elapsed` here means the outer `timeout_at` DROPPED the pass future,
    // so `dream_settle` never ran — while the reflection before the drop may
    // already have written topic files. Without this the store keeps files
    // whose index lines were never written, and the injected layer (the
    // index) hides them for every later session. Index-only: the pass was
    // cut off, not consolidated.
    let backstop_repair = match &outcome {
        Err(_elapsed) => Some(repair_index_after_backstop(&store)),
        Ok(_) => None,
    };
    drop(lock);
    let (ok, text) = dream_report_text(&outcome);
    let text = match backstop_repair {
        Some(fragment) => format!("{text}{fragment}"),
        None => text,
    };
    let topics = outcome
        .iter()
        .flat_map(Result::iter)
        .flat_map(|report| report.topics.iter())
        .cloned()
        .collect::<Vec<_>>();
    if topics.is_empty() {
        probe(format!("turn-end dream: nothing written ({text})"));
    } else {
        probe(format!(
            "turn-end dream: {} topic(s) written ({text})",
            topics.len()
        ));
        if let Some(sink) = sink.as_ref() {
            sink(&[Event {
                seq: 0,
                ts: crate::agent::session_clock().now(),
                turn_id: "memory".to_owned(),
                kind: EventKind::MemorySaved {
                    verb: "improved".to_owned(),
                    topics: topics
                        .iter()
                        .map(|topic| sanitize_memory_text(topic))
                        .collect(),
                },
                origin: None,
            }]);
        }
        // The model face (CC `memory_update`): park the stale notice — the
        // next turn head drains it through the tail-reminder channel
        // (tail-append growth, cache-prefix law intact). No sink emission:
        // the turn-head face is the event's single persistence point.
        park_stale_notice(&notices, &topics);
    }
    if let Some(sink) = sink.as_ref() {
        sink(&[dream_finished_event(ok, &text)]);
        finished_emitted.store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

/// The outcome of one consolidate-lock acquisition attempt (contract 180):
/// `Acquired` carries the RAII guard; `Busy` is a fresh lock held
/// elsewhere; `Race` is a stale lock that was broken but lost the
/// re-create. Both busy shapes mean no attempt ran — neither may move the
/// consolidation stamp or emit lifecycle events.
enum LockAcquisition {
    Acquired(ConsolidateLock),
    Busy,
    Race,
}

/// The consolidate-lock dance, factored out of [`dream_with_lock`] so the
/// turn-end arm can arbitrate BEFORE its lifecycle pair (spec 180, the
/// locked-busy scenario: the skip must be silent — zero events — and the
/// pair used to straddle this arbitration, landing on every busy skip;
/// 97afaf5 review F5): create-new, treat a fresh existing lock as busy,
/// break and re-create a stale one. IO errors other than the
/// `AlreadyExists` race surface to the caller.
fn acquire_consolidate_lock(store: &MemoryStore) -> std::io::Result<LockAcquisition> {
    let now = Utc::now();
    let lock_path = store.lock_path();
    let create_exclusive = || {
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&lock_path)
            .and_then(|mut file| file.write_all(now.to_rfc3339().as_bytes()))
    };
    match create_exclusive() {
        Ok(()) => Ok(LockAcquisition::Acquired(ConsolidateLock {
            path: lock_path,
        })),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            let fresh = std::fs::read_to_string(&lock_path)
                .ok()
                .and_then(|content| chrono::DateTime::parse_from_rfc3339(&content).ok())
                .is_some_and(|acquired| now.timestamp() - acquired.timestamp() < LOCK_STALE_SECS);
            if fresh {
                return Ok(LockAcquisition::Busy);
            }
            // Breaking a STALE lock is an intentional removal, not a release:
            // the recreate below re-acquires it before the guard exists.
            std::fs::remove_file(&lock_path)?;
            if create_exclusive().is_err() {
                return Ok(LockAcquisition::Race);
            }
            Ok(LockAcquisition::Acquired(ConsolidateLock {
                path: lock_path,
            }))
        }
        Err(e) => Err(e),
    }
}

/// The consolidation stamp write — the hours gate's persistent anchor,
/// shared by the manual/exit body and the turn-end arm so the anchor
/// cannot grow a second shape. Written on every COMPLETED attempt
/// (success, typed skip, cooperative timeout) while the lock is still
/// held: a finished pass IS a consolidation attempt, and the stamp is
/// what spaces attempts `dream_min_hours` apart even when the reflection
/// keeps failing. The transient lock cannot carry this anchor — its RAII
/// drop (the leak fix) deletes it on every exit, so an mtime read off the
/// lock was None in the steady state and the hours gate never blocked
/// (97afaf5 review F1). Busy and race acquisitions never reach this: no
/// attempt ran, so no anchor move. Whether an attempt completed is
/// [`should_write_stamp`]'s decision (the 2026-09-24 second review
/// revision): a pass discarded by the outer backstop or errored before
/// its settle never moves the anchor — no rollback needed, the anchor was
/// never touched.
fn write_consolidation_stamp(store: &MemoryStore) {
    let _ = std::fs::write(store.consolidation_stamp_path(), Utc::now().to_rfc3339());
}

/// The attempt anchor write: the turn-end arm's scan throttle reads this
/// file's mtime, so the throttle survives a process restart. The completion
/// stamp cannot serve here — it deliberately does not move on an abandoned
/// attempt, which is exactly the attempt shape the throttle must space out.
fn write_dream_attempt(store: &MemoryStore) {
    let _ = std::fs::write(store.dream_attempt_path(), Utc::now().to_rfc3339());
}

/// Whether one settled dream attempt may move the consolidation stamp
/// (contract 180, the 2026-09-24 second review revision; 2026-11-02 revision
/// for the timeout arm): only an attempt that either ran out its work or
/// actually consolidated counts. The cooperative timeout reached its settle,
/// but when it changed nothing it burned a full budget without producing a
/// consolidation — moving the hours gate there would defer the next attempt
/// four hours for no gain (the shape this revision removed: 117 of 129
/// recorded passes timed out and moved the anchor anyway). A timed-out pass
/// that DID add, update or merge topics is real work and moves the anchor.
/// An `Err` pass produced zero output and never reached the settle. A
/// busy/race lock skip is likewise not an attempt (no pass ran); the two
/// early-return arms keep that shape unreachable at both call sites today,
/// and this predicate keeps the invariant by construction rather than by
/// caller discipline.
fn should_write_stamp(outcome: &Result<DreamOutcome, shadow_memory::MemoryError>) -> bool {
    match outcome {
        Ok(outcome) => match outcome.skip {
            Some(DreamSkip::Locked | DreamSkip::LockRace) => false,
            Some(DreamSkip::TimedOut) => {
                outcome.topics_added + outcome.topics_updated + outcome.topics_removed > 0
            }
            _ => true,
        },
        Err(_) => false,
    }
}

/// [`should_write_stamp`] behind the turn-end arm's outer backstop: an
/// `Elapsed` means the backstop fired, the pass was discarded mid-flight
/// and its settle never ran — the anchor must not move, or one thoroughly
/// failed dream would push every attempt inside the next `dream_min_hours`
/// away (CC fork-failure updateMtime parity, doc/reference §2.3).
fn should_write_stamp_after_backstop(
    outcome: &Result<Result<DreamOutcome, shadow_memory::MemoryError>, tokio::time::error::Elapsed>,
) -> bool {
    outcome.as_ref().is_ok_and(should_write_stamp)
}

/// Parks one stale notice for the next turn head (the model face, CC
/// `memory_update`) — a queue, not a slot: two passes completing between
/// two drains must both reach the model (97afaf5 review F12). Shared by
/// the turn-end arm and the manual/exit body so the notice shape cannot
/// fork (97afaf5 review F13: the manual `/dream` rewrites left the model's
/// loaded copies stale with no reminder at all).
fn park_stale_notice(queue: &Arc<std::sync::Mutex<Vec<MemoryStaleNotice>>>, topics: &[String]) {
    // Contract 025 批2修订 (third-party review MEM-N1): the topics are raw
    // file STEMS from the store directory (a dream pass has store-write
    // authority, so a hostile stem is a real shape) and this text is the
    // ONE channel that rides straight into the system prompt — it goes
    // through the same trusted-content sanitizer as the recall block heads
    // before joining `inner` or the event payload.
    let sanitized: Vec<String> = topics
        .iter()
        .map(|topic| sanitize_memory_text(topic))
        .collect();
    let inner = format!(
        "Background memory consolidation updated your memory directory: improved {n} \
         memories.\nFiles changed: {list}\nYour loaded copy of {list} is now stale \
         relative to disk — read a file again if you need current contents.",
        n = sanitized.len(),
        list = sanitized.join(", ")
    );
    let notice = MemoryStaleNotice {
        topics: sanitized,
        inner,
    };
    shadow_protocol::lock::lock(queue).push(notice);
}

/// The dream pass under the consolidate lock — the shared body of the
/// manual / exit arms (the turn-end arm arbitrates the lock itself, before
/// its lifecycle pair; see [`acquire_consolidate_lock`]).
async fn dream_with_lock(
    inputs: DreamInputs,
    fork: Option<Fork>,
    trigger: DreamTrigger,
    limits: DreamLimits,
) -> Result<DreamOutcome, shadow_memory::MemoryError> {
    let store = inputs.store.clone();
    let lock = match acquire_consolidate_lock(&store)? {
        LockAcquisition::Acquired(lock) => lock,
        LockAcquisition::Busy => {
            return Ok(DreamOutcome {
                ok: false,
                summary: String::new(),
                skip: Some(DreamSkip::Locked),
                ..DreamOutcome::default()
            });
        }
        LockAcquisition::Race => {
            return Ok(DreamOutcome {
                ok: false,
                summary: String::new(),
                skip: Some(DreamSkip::LockRace),
                ..DreamOutcome::default()
            });
        }
    };
    let outcome = dream_pass(inputs, fork, trigger, limits).await;
    // Same decision as the turn-end arm: only a completed attempt moves the
    // anchor (contract 180, the 2026-09-24 second review revision).
    if should_write_stamp(&outcome) {
        write_consolidation_stamp(&store);
    }
    drop(lock);
    outcome
}

/// The dream pass without the lock (internal to [`dream_with_lock`]).
#[expect(
    clippy::too_many_lines,
    reason = "the pass reads as one narrative: pre-pass snapshot, fork assembly, the budgeted round loop, and the settle that legalizes the store on both the full and the abandoned path; splitting it would hide which state each phase owns"
)]
async fn dream_pass(
    inputs: DreamInputs,
    fork: Option<Fork>,
    trigger: DreamTrigger,
    limits: DreamLimits,
) -> Result<DreamOutcome, shadow_memory::MemoryError> {
    let store = inputs.store.clone();
    // The settle baseline: the store as it stands BEFORE the reflection
    // writes anything (contract 180 revision — the added/updated split
    // compares against this, never against the settle's own read).
    let (baseline, _dream_scan_dropped) = snapshot_topic_files(&store);
    let provider = Arc::clone(&inputs.provider);
    let registry = Arc::clone(&inputs.registry);
    let mut base = ToolContext::new(inputs.facts.cwd.clone(), inputs.facts.spill_dir.clone());
    base.set_timeout(inputs.facts.timeout);
    base.set_sandbox(child_sandbox_for(&inputs.facts));
    base.set_accepts_images(inputs.facts.accepts_images);
    let max_turns = inputs.max_turns;
    // The transcript directory: the session store directory (.shadow/) —
    // the grep target the dream prompt names (narrow grep, never a whole
    // read).
    let transcript_dir = store
        .dir()
        .parent()
        .map_or_else(|| store.dir().to_path_buf(), Path::to_path_buf);
    // The digest projection runs BEFORE the prompt is built so the pass
    // reads the compact activity logs (the CC KAIROS `logs/` layer), never
    // the raw JSONL, for its recent-signal sweep. A degraded projection is
    // diagnosed on the outcome — never a silent fall-back to transcripts.
    let projection = activity_log::project(&store, &transcript_dir, Utc::now());
    let prompt = dream_prompt(&store, &transcript_dir, &projection.logs_dir);
    // Fork inputs: the live session when available (the manual and turn-end
    // arms), the store-only boot otherwise (the exit arm after the agent is
    // gone — the reflection still runs, seeded with the prompt alone).
    let system_prompt = fork
        .as_ref()
        .map(|fork| fork.system_prompt.clone())
        .unwrap_or_default();
    let messages = fork.map(|fork| fork.messages).unwrap_or_default();
    let gate = Arc::new(ExtractionGate::new(&store));
    let child_registry = restricted_child_registry(&registry);
    base.set_permission(Some(Arc::clone(&gate) as Arc<dyn PermissionGate>));
    // The SINGLE child-loop construction path (shadow-148): the 2026-09-26
    // context-face review consolidated this assembly off the hand-rolled
    // copy.
    let mut child = crate::subagent::SubagentRuntime::build_child_loop(
        provider,
        Arc::new(child_registry),
        Arc::new(base),
        None,
        &inputs.facts.boundary,
    );
    if !system_prompt.is_empty() {
        child.set_system_prompt(system_prompt);
    }
    child.restore_messages(messages);
    if child.inject(&prompt).is_err() {
        return Ok(DreamOutcome {
            ok: false,
            summary: String::new(),
            skip: Some(DreamSkip::InjectRejected),
            ..DreamOutcome::default()
        });
    }
    let mut summary = String::new();
    // One transient-failure retry: the ark gateway occasionally closes a
    // turn after a huge reasoning stream with an empty success (observed
    // live 2026-09-02). A single consecutive failure retries the turn once;
    // a second consecutive failure abandons the pass with what the earlier
    // turns wrote (the settle still legalizes the store).
    let mut consecutive_failures = 0u32;
    // The cooperative cutoff (contract 180 second revision): every round
    // head checks the internal deadline and the stop marker — an overrun or
    // a user stop ends the reflection NOW (no new rounds start); the settle
    // below still runs and the lock releases through the RAII guard. The
    // cutoff is the termination the outer `timeout` used to fake by dropping
    // the future — that shape skipped both the settle and the lock release.
    let mut abandoned = false;
    for _ in 0..max_turns {
        if limits.fired() {
            abandoned = true;
            break;
        }
        // Each ROUND is bounded by the remaining budget through the child's
        // OWN whole-turn clock (contract 038/143), never by an outer
        // `timeout_at` around the pass. The round-head check alone let one
        // provider round consume the whole budget and then let the outer
        // backstop drop the future mid-flight — measured on this machine:
        // 117 of 129 recorded passes ended that way, every one at exactly
        // `dream_timeout_secs + settle grace`. A cancelled turn keeps the
        // loop's own shutdown path, so the settle below always runs.
        if let Some(deadline) = limits.deadline {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            child = child.with_turn_timeout(remaining.max(Duration::from_secs(1)));
        }
        // A turn with no tool calls is the reflection finishing with its
        // report; a failed turn counts toward the one-retry budget.
        let turn_result = child.run_turn().await;
        // The round clock fired (or the caller stopped): end the reflection
        // NOW instead of spending the retry on a budget that is gone.
        if limits.fired() {
            abandoned = true;
            break;
        }
        let Ok(turn_events) = turn_result else {
            consecutive_failures += 1;
            if consecutive_failures >= 2 {
                break;
            }
            continue;
        };
        consecutive_failures = 0;
        summary = shadow_protocol::retained_streamed_text(&turn_events).join("");
        if is_quiet_turn(&turn_events) {
            break;
        }
    }
    let settle = dream_settle(&store, &baseline)?;
    let _ = trigger;
    // The written names (added or content-changed against the pre-pass
    // snapshot) — the banner and stale-notice faces consume these, never a
    // recount (contract 180 2026-09-23).
    let (after, _settle_scan_dropped) = snapshot_topic_files(&store);
    let before: std::collections::HashMap<&Path, &str> = baseline
        .iter()
        .map(|(path, content)| (path.as_path(), content.as_str()))
        .collect();
    let topics = after
        .iter()
        .filter(|(path, content)| {
            before
                .get(path.as_path())
                .is_none_or(|old| *old != *content)
        })
        .map(|(path, _)| file_stem(path))
        .collect();
    Ok(DreamOutcome {
        topics_added: settle.added,
        topics_updated: settle.updated,
        topics_removed: settle.removed,
        index_pruned: settle.index_pruned,
        diagnostics: {
            let mut diagnostics = settle.diagnostics;
            if let Some(error) = projection.error {
                diagnostics.push(format!(
                    "activity log projection degraded ({}); the pass reads transcripts only",
                    sanitize_memory_text(&error)
                ));
            }
            diagnostics
        },
        // The settle ran on both paths — the full pass and the abandoned
        // pass legalize the store alike; the skip face carries WHY the
        // reflection stopped (never a fixed false for an abandonment
        // that actually settled, contract 180 second revision).
        ok: true,
        // The reflection summary is model-authored text riding the same
        // timeline/stderr/session faces as the settle diagnostics, whose
        // labels are sanitized at construction — the summary gets the same
        // one-pass hygiene at its single capture point (review MEM-2,
        // round 5dafde2), so every host face inherits the clean form.
        summary: sanitize_memory_text(summary.trim()),
        skip: abandoned.then_some(DreamSkip::TimedOut),
        topics,
    })
}

/// Seconds after which a held consolidate lock is stale and broken (the
/// retired pass's 1h window, carried over — the LLM pass can be long but
/// never an hour).
const LOCK_STALE_SECS: i64 = 3600;

/// The settle grace the turn-end and exit arms' outer backstops add (the
/// single source for both arms — the exit arm consumes this constant and
/// its former run.rs mirror is retired, review C-3): the cooperative pass
/// returns at its internal deadline plus a real settle; the backstop may
/// only fire when the future failed to return at a cooperative point at
/// all.
pub const DREAM_SETTLE_GRACE_SECS: u64 = 30;

/// Slack the exit drain adds on top of the dream pass's own upper bound
/// (`dream_timeout_secs` + [`DREAM_SETTLE_GRACE_SECS`]): the drain's wait
/// is measured from ITS start, so it must be strictly longer than the
/// pass's own backstop for a cooperative finish to always win the race —
/// the close-out pairing below may only fire for a pass that truly could
/// not finish (review H-3: the old single extract deadline was shorter
/// than the pass's bound and aborted healthy passes into dangling
/// DreamStarted halves).
const DRAIN_DREAM_SLACK_SECS: u64 = 5;

/// One tracked turn-end dream task: the handle the exit drain awaits,
/// plus the two lifecycle flags the pass raises as its halves land in the
/// session file. Drain's abort/timeout close-out pairs the started half
/// only when it exists and the pass did not emit its own finished half —
/// an aborted pre-start attempt stays silent (no inverse orphan), and a
/// pass aborted in the instant after its own close-out is not paired
/// twice.
struct DreamInflight {
    handle: tokio::task::JoinHandle<()>,
    started_emitted: Arc<std::sync::atomic::AtomicBool>,
    finished_emitted: Arc<std::sync::atomic::AtomicBool>,
}

/// Minimum words for a user prompt to arm the prose gate (contract 160
/// 2026-09-23; CC `MIN_WORD_COUNT` same value).
const MIN_PROSE_WORDS: usize = 3;

/// The turn-end memory arms' event face (contract 180 2026-09-23): entry
/// points wire persistence (session-store `append_batch`) and — on the
/// interactive face — the live TUI feed here, so the spawned arms'
/// DreamStarted/DreamFinished/MemorySaved events reach the session file and
/// the operator's screen the same way on every face; faces without a store
/// (rpc) leave it unset — the arms run, nothing persists.
pub type MemoryEventSink = Arc<dyn Fn(&[Event]) + Send + Sync>;

/// The post-dream stale notice parked for the next turn head (contract
/// 180 2026-09-23): the background dream task cannot touch the live
/// conversation, so it parks the composed reminder here and the NEXT turn
/// head drains it through the tail-reminder channel (the 174/204 append
/// face — tail-append growth keeps the cache-prefix law intact at every
/// assembly point; the CC `memory_update` model face, decoded 4524.js).
#[derive(Debug, Clone)]
pub struct MemoryStaleNotice {
    /// The rewritten topic file stems.
    pub topics: Vec<String>,
    /// The reminder body WITHOUT the system-reminder wrap (the wrap is
    /// applied at the drain face, the same two-part shape 174/204 use).
    pub inner: String,
}

/// The typed report text for a finished dream pass — the single source the
/// exit arm's stderr face and the turn-end arm's lifecycle summary both
/// consume (cause typing from the contract 180 review, strings preserved).
#[must_use]
pub fn dream_report_text(
    outcome: &Result<Result<DreamOutcome, shadow_memory::MemoryError>, tokio::time::error::Elapsed>,
) -> (bool, String) {
    match outcome {
        Ok(Ok(report)) if !report.ok => match report.skip {
            Some(DreamSkip::Locked | DreamSkip::LockRace) => (
                false,
                "dream skipped (another pass holds the lock)".to_owned(),
            ),
            // An ok=false TimedOut is unreachable by construction (the
            // TimedOut path always runs the settle); the arm exists for
            // exhaustiveness and stays truthful if it ever fires.
            Some(DreamSkip::TimedOut) => (
                false,
                "warning: dream failed (abandoned without a settle)".to_owned(),
            ),
            Some(DreamSkip::InjectRejected) | None => {
                (false, "warning: dream failed (prompt rejected)".to_owned())
            }
        },
        Ok(Ok(report)) => match report.skip {
            Some(DreamSkip::TimedOut) => (
                report.ok,
                format!(
                    "warning: dream timed out; settled ({}, {} updated, {} merged away){}",
                    report.topics_added,
                    report.topics_updated,
                    report.topics_removed,
                    report.diagnostics_suffix()
                ),
            ),
            _ => (
                report.ok,
                format!(
                    "dream consolidated ({} topics added, {} updated, {} merged away){}",
                    report.topics_added,
                    report.topics_updated,
                    report.topics_removed,
                    report.diagnostics_suffix()
                ),
            ),
        },
        Ok(Err(error)) => (false, format!("warning: dream failed ({error})")),
        Err(_) => (
            false,
            "warning: dream abandoned (dream_timeout_secs elapsed)".to_owned(),
        ),
    }
}

/// The DreamStarted/DreamFinished pair (the exit arm's persistence
/// convenience, delegating to the two single-source constructors — the
/// append renumbers seq; the started event keeps its pre-pass timestamp so
/// the record reflects when the pass actually began. The turn-end and
/// manual arms compose [`dream_started_event`] / [`dream_finished_event`]
/// directly across their live pass).
#[must_use]
pub fn report_lifecycle_pair(
    started_ts: chrono::DateTime<Utc>,
    trigger: &str,
    ok: bool,
    summary: &str,
) -> [Event; 2] {
    [
        dream_started_event(started_ts, trigger),
        dream_finished_event(ok, summary),
    ]
}

/// The DreamStarted event (single constructor for the manual / exit /
/// turn-end arms — the append renumbers seq; the started event keeps its
/// pre-pass timestamp so the record reflects when the pass actually began).
#[must_use]
pub fn dream_started_event(started_ts: chrono::DateTime<Utc>, trigger: &str) -> Event {
    Event {
        seq: 0,
        ts: started_ts,
        turn_id: "dream".to_owned(),
        kind: EventKind::DreamStarted {
            trigger: trigger.to_owned(),
        },
        origin: None,
    }
}

/// The DreamFinished event (single constructor, same discipline as
/// [`dream_started_event`]).
#[must_use]
pub fn dream_finished_event(ok: bool, summary: &str) -> Event {
    Event {
        seq: 0,
        ts: crate::agent::session_clock().now(),
        turn_id: "dream".to_owned(),
        kind: EventKind::DreamFinished {
            ok,
            summary: summary.to_owned(),
        },
        origin: None,
    }
}

/// A file's mtime in Unix seconds — the consolidation stamp's read form
/// (the hours gate's anchor; CC `.consolidate-lock`'s persistent
/// counterpart, see [`MemoryStore::consolidation_stamp_path`]); `None`
/// when the file does not exist (never consolidated).
fn file_mtime_secs(path: &Path) -> Option<i64> {
    let modified = std::fs::metadata(path).ok()?.modified().ok()?;
    modified
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .map(|d| d.as_secs() as i64)
}

/// Now in Unix seconds (the hours gate's clock).
fn unix_now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// Counts top-level session files with mtime after `since` (CC
/// `getRecentSessions`: transcripts touched since the last consolidation).
/// Only `<id>.jsonl` regular files count — subagent run logs, `.facts.json`
/// side files and dot files never do; the current session is excluded by
/// name so a live session cannot satisfy its own gate.
fn count_recent_sessions(dir: &Path, since: Option<i64>, exclude_session: Option<&str>) -> u64 {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut count = 0u64;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        let is_session_file = path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("jsonl"));
        if !is_session_file || name.starts_with('.') {
            continue;
        }
        if let Some(exclude) = exclude_session
            && name == shadow_rollout::session_file_name(exclude)
        {
            continue;
        }
        let Ok(modified) = entry.metadata().and_then(|meta| meta.modified()) else {
            continue;
        };
        let mtime = modified
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() as i64);
        // A missing lock (never consolidated) counts every session — CC's
        // zero `since` behaves the same way.
        if since.is_none_or(|since| mtime > since) {
            count += 1;
        }
    }
    count
}

/// The per-session auto-memory recaller (contract 160). The three entry
/// points (run / interactive / rpc) construct one after assembly and call
/// [`MemoryRecaller::observe`] after every MAIN-loop turn; child (task-tool)
/// loops never reach it, which is the "main session only" rule by
/// construction.
pub struct MemoryRecaller {
    store: MemoryStore,
    settings: MemorySettings,
    provider: Arc<dyn Provider>,
    registry: Arc<ToolRegistry>,
    facts: ExtractionFacts,
    /// The session state lock: the wrote-flag / cadence / inflight trio
    /// mutate together under one lock so `observe` is single-logical-threaded
    /// even when the entry points drive it from a select loop.
    state: Mutex<RecallState>,
    /// Shared with spawned extraction tasks so they can push their typed
    /// diagnostic trail back without borrowing the recaller (spawned futures
    /// must be 'static). Each line carries its KIND (gate denial vs settle
    /// diagnostic) so the CLI face can label them differently.
    denials: Arc<std::sync::Mutex<Vec<MemoryTrailLine>>>,
    /// Stashed trailing-run markers (the due turn's id, set when a
    /// derivation lands while one is already in flight; the exit drain runs
    /// one merged pass over a fresh fork when any marker exists).
    pending: Mutex<Vec<String>>,
    /// The single in-flight selector slot (contract 160, 2026-11-03
    /// revision): the spawned selector task deposits its settled selection
    /// here on completion, and the request head takes it. One slot, not a
    /// queue — a prompt cannot have two live selections, and a superseded
    /// one is dropped rather than injected late. `Arc` because the spawned
    /// task must reach it without borrowing the recaller.
    prefetch: Arc<std::sync::Mutex<PrefetchSlot>>,
    /// The interactive-face bit (contract 160 2026-09-23): the automatic
    /// arms run here by default; the non-interactive faces need
    /// `auto_extract_noninteractive`.
    interactive: bool,
    /// The sessions directory + current session id (contract 180
    /// 2026-09-23): the dream arm's session-count gate inputs. Settable
    /// after construction because the entry points resolve session identity
    /// after the recaller is built (run creates the session at the first
    /// prompt, interactive at the loop start). Unset on storeless faces
    /// (rpc) — the arm stays inert rather than counting dishonestly.
    session_sources: std::sync::Mutex<Option<(PathBuf, String)>>,
    /// The turn-end memory arms' event sink (see [`MemoryEventSink`]).
    memory_sink: std::sync::Mutex<Option<MemoryEventSink>>,
    /// The post-dream stale notice queue (see [`MemoryStaleNotice`]): the
    /// spawned dream tasks park here; observe drains every parked notice
    /// into the agent's turn-head queue. A queue, not a slot — two passes
    /// completing between two drains must both reach the model (97afaf5
    /// review F12: the slot overwrite dropped the earlier notice).
    pending_stale: Arc<std::sync::Mutex<Vec<MemoryStaleNotice>>>,
    /// The turn-end dream task (97afaf5 review F4): tracked so `drain` can
    /// await it at exit — an untracked task dies with the runtime mid-pass,
    /// stranding a DreamStarted without its DreamFinished in the session
    /// file (the resume projection then shows a dreaming state nothing
    /// will clear) and, on a hard-exit path, leaving the consolidate lock
    /// to its full stale window. The in-flight flags ride the entry (the
    /// H-3 revision) so drain's close-out pairs exactly the dangling half.
    /// Its own lock rather than the recall state's: the arm's bookkeeping is
    /// synchronous filesystem work while the state mutex sits on the
    /// prompt-submit path (97afaf5 review F15).
    dream_task: std::sync::Mutex<Option<DreamInflight>>,
}

/// Manual `Debug` for the recaller: the sink holds an opaque closure that
/// neither implements `Debug` nor has anything secret to hide — the derived
/// shape for every other field, an opaque arm for the sink.
impl std::fmt::Debug for MemoryRecaller {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MemoryRecaller")
            .field("store", &self.store)
            .field("settings", &self.settings)
            .field("facts", &self.facts)
            .field("interactive", &self.interactive)
            .field(
                "session_sources",
                &shadow_protocol::lock::lock(&self.session_sources).clone(),
            )
            // The same inner-value shape as `session_sources` above (2026-09-24
            // review L-5): `lock().map(|_| "wired")` handed the Debug
            // formatter the Result shell, printing `Ok("wired")` whether or
            // not a sink is wired at all.
            .field(
                "memory_sink",
                &shadow_protocol::lock::lock(&self.memory_sink)
                    .as_ref()
                    .map(|_| "wired"),
            )
            .finish_non_exhaustive()
    }
}

/// The mutable recall state.
#[derive(Debug, Default)]
struct RecallState {
    /// Set by any turn whose events wrote inside the store, consumed by the
    /// next due turn (which then skips its derivation — the main agent
    /// already did the remembering). Event `seq` numbers restart per turn
    /// (`next_seq` numbers a turn-local Vec), so a seq cursor can never be a
    /// cross-turn "since" marker; this flag is the CC
    /// `hasMemoryWritesSince` equivalent that actually works here.
    main_wrote: bool,
    /// Turns toward the next derivation. Every completed main-session turn
    /// counts (contract 160 2026-09-23 revision — the CC Stop shape, where
    /// the trigger fires per user request regardless of tool usage); the
    /// counter only ADVANCES for turns that pass the prose and direct-write
    /// gates (CC-exact: the bramble_lintel counter sits after both gates).
    turns: u64,
    /// A user prompt of at least [`MIN_PROSE_WORDS`] words arrived since the
    /// last derivation (CC `hasUserProseAfter`): without fresh prose the
    /// derivation skips — pure tool noise never burns an extraction fork.
    prose_seen: bool,
    inflight: Option<tokio::task::JoinHandle<()>>,
}

/// The immutable extraction inputs: everything a spawned run needs to build
/// its restricted child loop, owned.
///
/// Manual `Debug` (2026-10-14 review): the frozen instruction layer is
/// unbounded — a derived shape would print the whole `<project-context>`
/// chain into every `{recaller:?}` face — so that one field prints as a
/// byte count while every bounded field keeps its derived shape.
#[derive(Clone)]
struct ExtractionFacts {
    cwd: PathBuf,
    spill_dir: PathBuf,
    timeout: Duration,
    boundary: ChildBoundary,
    /// The parent session's sandbox, if any: the extraction child inherits
    /// the boundary for its read family (the 032 shared-pipeline discipline
    /// `child_context_for` applies), wrapped so the store directory itself
    /// stays reachable — the gate confines writes there and the extractor
    /// must be able to read the manifest it just wrote.
    sandbox: Option<Arc<dyn SandboxGate>>,
    /// The absolute store directory the sandbox wrapper exempts.
    store_dir: PathBuf,
    /// The parent session's image-acceptance bit (contract 181): the
    /// extraction/dream child reads images under the same capability gate
    /// as the parent loop (the `child_context_for` inheritance discipline).
    accepts_images: bool,
    /// The session's frozen `<project-context>` layer (contract 186
    /// assembly-time snapshot): injected into the extraction prompt as the
    /// do-not-re-extract checklist (2026-10-14). Frozen, never re-read
    /// mid-session — the dedup reference is what the session's system
    /// prompt carries, not what the disk says at extraction time.
    instructions_context: String,
    /// The session's debug emitter, carried so a side-query that produced
    /// nothing usable can say WHY (contract 160, 2026-11-03 revision: the
    /// selector's one-turn cap turned an empty reply into a silent give-up —
    /// indistinguishable on the operator's side from "no topic matched").
    trace: Option<DebugEmitter>,
}

impl std::fmt::Debug for ExtractionFacts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExtractionFacts")
            .field("cwd", &self.cwd)
            .field("spill_dir", &self.spill_dir)
            .field("timeout", &self.timeout)
            .field("boundary", &self.boundary)
            .field("sandbox", &self.sandbox)
            .field("store_dir", &self.store_dir)
            .field("accepts_images", &self.accepts_images)
            .field(
                "instructions_context",
                &format_args!("<{} bytes>", self.instructions_context.len()),
            )
            .field("trace", &self.trace.is_some())
            .finish()
    }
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
    /// assembled with (same model, same window — the perfect fork). The
    /// parent context's sandbox carries into the extraction facts so the
    /// child's read family runs under the same boundary the main session
    /// opted into (contract 032 inheritance, the `child_context_for`
    /// discipline) — with the store directory exempted, since writing it is
    /// the extractor's whole job.
    #[must_use]
    pub fn new(
        store: MemoryStore,
        settings: MemorySettings,
        provider: Arc<dyn Provider>,
        agent: &AgentLoop,
        registry: Arc<ToolRegistry>,
        boundary: ChildBoundary,
        instructions_context: String,
    ) -> Self {
        let tool_context = agent.tool_context();
        Self {
            facts: ExtractionFacts {
                cwd: tool_context.cwd().get(),
                spill_dir: tool_context.spill_dir().clone(),
                timeout: tool_context.timeout(),
                boundary,
                sandbox: tool_context.sandbox().cloned(),
                store_dir: store.dir().to_path_buf(),
                accepts_images: tool_context.accepts_images(),
                instructions_context,
                trace: Some(agent.debug_emitter()),
            },
            store,
            settings,
            provider,
            registry,
            state: Mutex::new(RecallState::default()),
            pending: Mutex::new(Vec::new()),
            prefetch: Arc::new(std::sync::Mutex::new(PrefetchSlot::default())),
            denials: Arc::new(std::sync::Mutex::new(Vec::new())),
            interactive: false,
            session_sources: std::sync::Mutex::new(None),
            memory_sink: std::sync::Mutex::new(None),
            pending_stale: Arc::new(std::sync::Mutex::new(Vec::new())),
            dream_task: std::sync::Mutex::new(None),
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

    /// A handle to the session provider Arc (the dream pass forks the same
    /// provider the session was assembled with — contract 180).
    #[must_use]
    pub fn provider_handle(&self) -> Arc<dyn Provider> {
        Arc::clone(&self.provider)
    }

    /// A handle to the session registry Arc (the dream child narrows it to
    /// the restricted table).
    #[must_use]
    pub fn registry_handle(&self) -> Arc<ToolRegistry> {
        Arc::clone(&self.registry)
    }

    /// Observes one completed MAIN-session turn (contract 160; 2026-09-23
    /// revision — the CC Stop shape). Called by the entry points right after
    /// a successful `run_turn`; never blocks the return path — both arms
    /// spawn fire-and-forget tasks.
    ///
    /// Two independent arms run per turn, CC's stop-handler sequence
    /// (decoded 3731.js:157-163 — extraction then dream, both attempted per
    /// user request regardless of tool usage):
    ///
    /// - **extraction arm** ([`Self::extraction_arm`]): every turn counts
    ///   toward the cadence, but the counter only advances past the two
    ///   gates (direct-write flag, user prose) — CC-exact gate placement.
    /// - **dream arm** ([`Self::dream_arm`]): the turn-end attempt behind
    ///   the hours / throttle / session-count gates (contract 180
    ///   2026-09-23 revision).
    ///
    /// Non-interactive faces run neither arm unless
    /// `auto_extract_noninteractive` is set (the flag covers both arms
    /// symmetrically — user decision 2026-09-23).
    pub async fn observe(&self, agent: &AgentLoop, events: &[Event]) {
        if !self.settings.enabled || events.is_empty() {
            return;
        }
        if !self.interactive && !self.settings.auto_extract_noninteractive {
            return;
        }
        // The stale-notice drain (contract 180 2026-09-23): completed
        // background dreams parked their notices — hand ALL of them to the
        // agent's turn-head queue so the next turn injects each
        // (tail-append face).
        let parked = std::mem::take(&mut *shadow_protocol::lock::lock(&self.pending_stale));
        for notice in parked {
            agent.queue_memory_notice(notice);
        }
        let mut state = self.state.lock().await;
        if segment_wrote_memory(events, self.store.dir()) {
            state.main_wrote = true;
        }
        let coalesce_marker = self.extraction_arm(agent, &mut state, events);
        // Release the state lock BEFORE the dream arm: its gate scan is
        // synchronous filesystem work (stamp mtime + a sessions-directory
        // listing), and the state mutex sits on the prompt-submit path via
        // `note_user_prompt` — holding it across the scan turns background
        // memory work into input latency (97afaf5 review F15). The arm
        // keeps its own throttle clock and task slot, so it needs no state.
        drop(state);
        // The dream arm is independent of the extraction arm's outcome (CC
        // fires the two as separate calls).
        self.dream_arm(agent);
        if let Some(marker) = coalesce_marker {
            self.pending.lock().await.push(marker);
        }
    }

    /// The turn-end extraction arm (the observe tail through the 2026-09-22
    /// shape, with the quiet-turn requirement retired and the prose gate
    /// added — CC-exact gate placement: the cadence counter sits AFTER the
    /// direct-write and prose gates, so gate-blocked turns never advance it).
    /// Returns the coalesce marker when the due turn was stashed as a
    /// trailing run (the caller releases the state lock before parking it).
    fn extraction_arm(
        &self,
        agent: &AgentLoop,
        state: &mut RecallState,
        events: &[Event],
    ) -> Option<String> {
        if !self.settings.auto_extract {
            return None;
        }
        if state.main_wrote {
            // The main agent already wrote the store since the last
            // derivation: skip this one AND reset the cadence (the turns
            // since were productive).
            state.main_wrote = false;
            state.turns = 0;
            return None;
        }
        if !state.prose_seen {
            // No fresh user prose: nothing to distill. Skips without
            // advancing the cadence (CC bramble_lintel placement).
            return None;
        }
        state.turns = state.turns.saturating_add(1);
        if state.turns < self.settings.extract_every_n_turns {
            return None;
        }
        state.turns = 0;
        state.prose_seen = false;
        // A finished-but-uncollected handle must not block the next spawn:
        // only a genuinely running extraction stashes the trailing run. The
        // stashed marker is the turn's last event id — the drain's trailing
        // run forks the LIVE session anyway, so the marker only needs to
        // record "a due turn happened", not its events.
        if state
            .inflight
            .as_ref()
            .is_some_and(|handle| !handle.is_finished())
        {
            let marker = events
                .last()
                .map(|event| event.turn_id.clone())
                .unwrap_or_default();
            return Some(marker);
        }
        let fork = Self::fork_of(agent);
        let store = self.store.clone();
        let provider = Arc::clone(&self.provider);
        let registry = Arc::clone(&self.registry);
        let mut context = ToolContext::new(self.facts.cwd.clone(), self.facts.spill_dir.clone());
        context.set_timeout(self.facts.timeout);
        context.set_sandbox(self.child_sandbox());
        context.set_accepts_images(self.facts.accepts_images);
        let facts = self.facts.clone();
        let max_turns = self.settings.extract_max_turns;
        let denials = Arc::clone(&self.denials);
        let sink = shadow_protocol::lock::lock(&self.memory_sink).clone();
        let trace = agent.debug_emitter();
        trace.emit(
            shadow_protocol::DebugChannel::Memory,
            format!(
                "extraction arm: derivation due (cadence {})",
                self.settings.extract_every_n_turns
            ),
        );
        let probe =
            move |message: String| trace.emit(shadow_protocol::DebugChannel::Memory, message);
        state.inflight = Some(tokio::spawn(async move {
            let outcome =
                run_extraction(provider, registry, context, facts, &store, &fork, max_turns).await;
            if outcome.written.is_empty() {
                probe("extraction: nothing to save".to_owned());
            } else {
                probe(format!(
                    "extraction: {} topic file(s) written",
                    outcome.written.len()
                ));
                // The CC `memory_saved` banner face (contract 180
                // 2026-09-23, verb "saved" for the extraction arm).
                if let Some(sink) = sink.as_ref() {
                    sink(&[Event {
                        seq: 0,
                        ts: crate::agent::session_clock().now(),
                        turn_id: "memory".to_owned(),
                        kind: EventKind::MemorySaved {
                            verb: "saved".to_owned(),
                            topics: outcome
                                .written
                                .iter()
                                .map(|topic| sanitize_memory_text(topic))
                                .collect(),
                        },
                        origin: None,
                    }]);
                }
            }
            if let Ok(mut log) = denials.lock() {
                log.extend(
                    outcome
                        .denials
                        .iter()
                        .map(|line| MemoryTrailLine::Denied(line.clone())),
                );
                log.extend(
                    extraction_settle_trail(&outcome)
                        .into_iter()
                        .map(MemoryTrailLine::Settled),
                );
            }
        }));
        None
    }

    /// The turn-end dream attempt arm (contract 180 2026-09-23 revision,
    /// user decision: default on; the CC onyx_plover gate chain — decoded
    /// 3719.js — ordered as the spec pins it: arm switch → hours gate →
    /// scan throttle → session-count gate → spawn; the 2026-09-24 revision
    /// moved the hours gate ahead of the throttle stamp). Every gate exit
    /// costs zero LLM calls; the consolidate lock arbitrates concurrent
    /// fires.
    fn dream_arm(&self, agent: &AgentLoop) {
        // The 2C probe face (contract 191): every gate exit is visible
        // under `--debug`, each with its reason (user decision 2026-09-23).
        let trace = agent.debug_emitter();
        let probe = |message: String| trace.emit(shadow_protocol::DebugChannel::Memory, message);
        if !self.settings.auto_dream_on_turn_end {
            probe("dream arm: off (auto_dream_on_turn_end=false)".to_owned());
            return;
        }
        // A live occupant holds the slot (the H-3+M-4 revision): a pass
        // with dream_max_turns of reflection can outrun the scan throttle,
        // and overwriting the slot would drop the flying pass out of
        // drain's view — an orphaned DreamStarted at exit plus a stale
        // lock window. The skip comes FIRST because it is not an attempt:
        // no throttle stamp may burn on it.
        let in_flight = shadow_protocol::lock::lock(&self.dream_task)
            .as_ref()
            .is_some_and(|task| !task.handle.is_finished());
        if in_flight {
            probe("dream arm: previous pass still in flight; skipping".to_owned());
            return;
        }
        // Hours gate: the consolidation stamp's mtime is the last COMPLETED
        // attempt (contract 180, 2026-09-24 revision — the transient lock's
        // mtime died with its RAII drop on every pass, leaving the gate
        // permanently open); a missing stamp means never consolidated
        // (every session counts, the gate passes). FIRST in the chain per
        // the spec's pinned order: the throttle stamp below must only burn
        // on an attempt the hours gate already allowed through (97afaf5
        // review F11 — the stamp used to precede this gate, so a window
        // burned while hours-blocked delayed the first eligible dream by up
        // to dream_scan_throttle_secs).
        let last_consolidated = file_mtime_secs(&self.store.consolidation_stamp_path());
        if let Some(secs) = last_consolidated {
            let age = unix_now_secs().saturating_sub(secs);
            if age
                < i64::try_from(self.settings.dream_min_hours.saturating_mul(3600))
                    .unwrap_or(i64::MAX)
            {
                probe(format!(
                    "dream arm: hours gate blocks (age {age}s < {}s)",
                    self.settings.dream_min_hours.saturating_mul(3600)
                ));
                return;
            }
        }
        // Scan throttle (CC `SCAN_THROTTLE_MS` analog): a window that already
        // scanned does not re-list the sessions directory every turn. The
        // anchor is a FILE, not a process-local clock — the clock reset with
        // every session, so a fresh process re-scanned (and re-attempted a
        // pass that had just burned its whole budget) immediately; the
        // measured shape was one abandoned pass per session. A failed attempt
        // now holds the window exactly like a successful one. The anchor
        // deliberately does NOT move the completion stamp: a failed pass is
        // not a consolidation.
        if let Some(age) = file_mtime_secs(&self.store.dream_attempt_path())
            .map(|secs| unix_now_secs().saturating_sub(secs))
            && age < i64::try_from(self.settings.dream_scan_throttle_secs).unwrap_or(i64::MAX)
        {
            probe(format!(
                "dream arm: scan throttle window holds (attempt {age}s ago)"
            ));
            return;
        }
        write_dream_attempt(&self.store);
        // Session-count gate: top-level session files touched since the last
        // consolidation, current session excluded (CC `getRecentSessions`).
        // Without a wired sessions directory the arm stays inert — the gate
        // would have nothing honest to count.
        let Some((sessions_dir, current_session)) =
            shadow_protocol::lock::lock(&self.session_sources).clone()
        else {
            probe("dream arm: no sessions dir wired; arm inert".to_owned());
            return;
        };
        let recent =
            count_recent_sessions(&sessions_dir, last_consolidated, Some(&current_session));
        if recent < self.settings.dream_min_sessions {
            probe(format!(
                "dream arm: sessions gate blocks ({recent} < {})",
                self.settings.dream_min_sessions
            ));
            return;
        }
        probe(format!(
            "dream arm: all gates passed ({recent} new sessions) — spawning reflection"
        ));
        let inputs = self.dream_inputs();
        let fork = Self::fork_of(agent);
        let sink = shadow_protocol::lock::lock(&self.memory_sink).clone();
        let notices = Arc::clone(&self.pending_stale);
        // The handle rides its own slot (97afaf5 review F4): drain awaits
        // it at exit, so the pass outlives the last turn instead of dying
        // with the runtime. The lifecycle flags ride beside it (the H-3
        // revision): drain's close-out pairs exactly the halves the pass
        // left dangling.
        let started_emitted = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let finished_emitted = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let spawned = {
            let (started, finished) = (Arc::clone(&started_emitted), Arc::clone(&finished_emitted));
            tokio::spawn(async move {
                run_turn_end_dream(
                    inputs,
                    Some(fork),
                    sink,
                    notices,
                    Some(trace),
                    &started,
                    &finished,
                )
                .await;
            })
        };
        let tracked = DreamInflight {
            handle: spawned,
            started_emitted,
            finished_emitted,
        };
        *shadow_protocol::lock::lock(&self.dream_task) = Some(tracked);
    }

    /// Records a user prompt for the prose gate (contract 160 2026-09-23,
    /// CC `hasUserProseAfter`): a prompt carrying at least
    /// [`MIN_PROSE_WORDS`] words arms the next due derivation. Entry points
    /// call this right where they submit a prompt — the one channel real
    /// user input reaches the recaller through.
    pub async fn note_user_prompt(&self, text: &str) {
        if !self.settings.enabled {
            return;
        }
        if text.split_whitespace().count() < MIN_PROSE_WORDS {
            return;
        }
        self.state.lock().await.prose_seen = true;
    }

    /// Marks the recaller as driving an interactive session (contract 160
    /// 2026-09-23): the interactive face runs both automatic arms by
    /// default; run / rpc / serve need `auto_extract_noninteractive`.
    #[must_use]
    pub fn with_interactive(mut self, interactive: bool) -> Self {
        self.interactive = interactive;
        self
    }

    /// Wires the sessions directory and the current session id (contract
    /// 180 2026-09-23): the dream arm's session-count gate reads the
    /// directory; the id keeps the live session from counting itself. Faces
    /// without a session store (rpc) leave both unset — the arm stays inert
    /// rather than counting dishonestly.
    #[must_use]
    pub fn with_session_sources(
        self,
        sessions_dir: Option<PathBuf>,
        current_session: Option<String>,
    ) -> Self {
        // The builder form delegates to the post-construction form — one
        // write path for the slot (97afaf5 review F18: the two bodies were
        // byte-identical and drifted apart exactly when one changed).
        self.set_session_sources(sessions_dir, current_session);
        self
    }

    /// Post-construction form of [`Self::with_session_sources`] — the entry
    /// points resolve session identity only after the recaller is built
    /// (run creates the session at the first prompt, interactive at the
    /// loop start).
    pub fn set_session_sources(
        &self,
        sessions_dir: Option<PathBuf>,
        current_session: Option<String>,
    ) {
        *shadow_protocol::lock::lock(&self.session_sources) = sessions_dir.zip(current_session);
    }

    /// Wires the turn-end memory arms' event sink (see [`MemoryEventSink`]):
    /// faces holding a session store persist the spawned arms' lifecycle
    /// and banner events the same way the manual and exit arms do.
    pub fn set_memory_event_sink(&self, sink: MemoryEventSink) {
        *shadow_protocol::lock::lock(&self.memory_sink) = Some(sink);
    }

    /// Drains every in-flight / trailing extraction at exit (contract 160):
    /// awaits the current run, then executes the stashed trailing markers as
    /// one merged run over a FRESH fork of the still-alive session (the entry
    /// points drain before dropping the agent). The extraction side runs
    /// under the configured extract deadline; the turn-end dream pass gets
    /// its own budget — its own upper bound (dream timeout + settle grace)
    /// plus slack — because the pass's bound is longer than the extract
    /// deadline and a healthy pass must never be aborted by the shorter
    /// wait (the H-3 revision). Past either budget the task is aborted —
    /// including the timeout race, where the handle would otherwise be
    /// dropped detached and outlive the drain — and the dream close-out
    /// pairs a dangling DreamStarted with `DreamFinished{ok:false}` so the
    /// session file never keeps an unpaired half. Returns the session's
    /// accumulated diagnostic trail, TYPED (gate denials vs settle
    /// diagnostics — see [`MemoryTrailLine`]); the entry points surface it
    /// on stderr under each kind's own label.
    pub async fn drain(&self, agent: Option<&AgentLoop>) -> Vec<MemoryTrailLine> {
        if !self.settings.enabled {
            return Vec::new();
        }
        let deadline = tokio::time::Instant::now()
            + Duration::from_secs(self.settings.extract_drain_timeout_secs);
        let handle = self.state.lock().await.inflight.take();
        if let Some(mut handle) = handle {
            // Abort on the timeout path too: a timed-out wait drops the
            // handle into `Timeout`, whose drop detaches the task — the
            // "no orphan task outlives the process" promise needs the
            // explicit abort (the H-3 drain rewrite). Past the deadline
            // there is no wait at all: the abort is immediate.
            let settled = tokio::time::Instant::now() < deadline
                && tokio::time::timeout_at(deadline, &mut handle).await.is_ok();
            if !settled {
                handle.abort();
            }
        }
        // The turn-end dream task under its OWN budget (97afaf5 review F4;
        // the H-3 revision): the pass's upper bound is its cooperative
        // dream timeout plus the settle grace, so the drain waits that
        // span plus slack — a stuck pass resolves under its own backstop
        // with its own pair, and only a pass that could not finish at all
        // reaches the close-out, which pairs the started half it left in
        // the session file (the resume projection would otherwise dream
        // forever: only DreamFinished clears the status).
        let dream = shadow_protocol::lock::lock(&self.dream_task).take();
        if let Some(DreamInflight {
            mut handle,
            started_emitted,
            finished_emitted,
        }) = dream
        {
            let dream_deadline = tokio::time::Instant::now()
                + Duration::from_secs(
                    self.settings.dream_timeout_secs
                        + DREAM_SETTLE_GRACE_SECS
                        + DRAIN_DREAM_SLACK_SECS,
                );
            let completed = if tokio::time::Instant::now() >= dream_deadline {
                handle.abort();
                false
            } else {
                match tokio::time::timeout_at(dream_deadline, &mut handle).await {
                    Ok(Ok(())) => true,
                    Ok(Err(_)) => false,
                    Err(_elapsed) => {
                        handle.abort();
                        false
                    }
                }
            };
            if !completed
                && started_emitted.load(std::sync::atomic::Ordering::SeqCst)
                && !finished_emitted.load(std::sync::atomic::Ordering::SeqCst)
                && let Some(sink) = shadow_protocol::lock::lock(&self.memory_sink).clone()
            {
                sink(&[dream_finished_event(
                    false,
                    "warning: dream abandoned at exit",
                )]);
            }
        }
        let has_pending = !self.pending.lock().await.is_empty();
        if has_pending && let Some(agent) = agent {
            let fork = Self::fork_of(agent);
            let store = self.store.clone();
            let provider = Arc::clone(&self.provider);
            let registry = Arc::clone(&self.registry);
            let mut context =
                ToolContext::new(self.facts.cwd.clone(), self.facts.spill_dir.clone());
            context.set_timeout(self.facts.timeout);
            context.set_sandbox(self.child_sandbox());
            context.set_accepts_images(self.facts.accepts_images);
            let facts = self.facts.clone();
            let max_turns = self.settings.extract_max_turns;
            let outcome = tokio::time::timeout_at(
                deadline,
                run_extraction(provider, registry, context, facts, &store, &fork, max_turns),
            )
            .await;
            if let Ok(outcome) = outcome
                && let Ok(mut log) = self.denials.lock()
            {
                log.extend(
                    outcome
                        .denials
                        .iter()
                        .map(|line| MemoryTrailLine::Denied(line.clone())),
                );
                log.extend(
                    extraction_settle_trail(&outcome)
                        .into_iter()
                        .map(MemoryTrailLine::Settled),
                );
            }
        }
        self.pending.lock().await.clear();
        shadow_protocol::lock::lock(&self.denials).clone()
    }

    /// The extraction child's sandbox: the parent session's boundary wrapped
    /// with the store directory exempted (the extractor's writes live there
    /// — the `ExtractionGate` confines them — and it must be able to read
    /// back what it wrote). `None` when the parent runs unsandboxed.
    fn child_sandbox(&self) -> Option<Arc<dyn SandboxGate>> {
        child_sandbox_for(&self.facts)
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

    /// Starts the per-turn recall selector (contract 160 revision,
    /// 2026-09-02; the CC `startRelevantMemoryPrefetch` shape; re-pointed by
    /// the 2026-11-03 revision): a multi-word user prompt spawns the selector
    /// side-query — a minimal child over the SAME provider that picks up to
    /// five topic files from the manifest.
    /// Single-word prompts skip (not enough context for a meaningful
    /// selection). Returns `false` when memory is off, the prompt is a single
    /// word, or the SESSION CAP has already been reached — the cap is a
    /// PRE-SPAWN gate (CC line 2485: past `MAX_SESSION_BYTES` the prefetch
    /// does not start at all, saving the selector round entirely), counted
    /// from the LIVE context of `agent` so resume inherits the budget and
    /// compaction resets it. A TRUE return means a selector is now in flight:
    /// the turn loop takes its payload at the next request head, and the
    /// turn's close-out aborts it if it has not settled. Superseding an
    /// in-flight selector is deliberate (the latest prompt wins).
    #[must_use]
    pub fn start_recall_prefetch(&self, agent: &AgentLoop, user_prompt: &str) -> bool {
        if !self.settings.enabled {
            return false;
        }
        // The CC single-word gate: prompts without whitespace lack the
        // context a selection would need.
        if !user_prompt.trim().contains(' ') {
            return false;
        }
        // One listing serves the whole prefetch: the gate, the manifest
        // and the selection resolution all walk the same topic set, so it
        // is read once here and threaded through.
        let topics = self.store.topic_files();
        if topics.is_empty() {
            return false;
        }
        // The PRE-SPAWN cap check stays as a cost gate (it saves the whole
        // selector round); the AUTHORITATIVE check rides the injection
        // instant, because the context may cross the ceiling between spawn
        // and injection.
        if scan_surfaced_state(agent.messages()).recall_bytes >= RECALL_MAX_SESSION_BYTES {
            return false;
        }
        let mut slot = shadow_protocol::lock::lock(&self.prefetch);
        // The LATEST submission wins (contract 160, 2026-11-03 revision): a
        // selector still running belongs to a prompt that has just been
        // superseded — the rpc face can carry two `agent.inject` calls
        // before one `agent.run`, and the interactive face can still hold a
        // leaked selector from a turn that ended on its error arm. Abort it
        // and start over rather than injecting a selection chosen for words
        // nobody is asking about any more.
        if let Some(handle) = slot.handle.take() {
            handle.abort();
        }
        slot.settled = None;
        // The ticket this selector deposits under. A close-out (or a newer
        // submission) bumps it, so a selector already past its last await
        // cannot resurrect its payload after `abort()` failed to preempt it.
        slot.generation = slot.generation.wrapping_add(1);
        let generation = slot.generation;
        let provider = Arc::clone(&self.provider);
        let registry = Arc::clone(&self.registry);
        let prompt = user_prompt.to_owned();
        // MEM-N4 (contract 160 批3b修订, user verdict = inherit): the
        // selector's read family is confined by the SAME parent-wrapped
        // sandbox the extractor/dream children get — a sandboxed session
        // cannot have its boundary bypassed through the recall path. The
        // WHOLE facts bundle threads through (timeout / cwd / boundary /
        // sandbox ride together — the same face every other child takes),
        // replacing the interim SelectorRuntime subset struct (review
        // round 2, reuse finding).
        let facts = self.facts.clone();
        // The slot is shared with the spawned task: the selection deposits
        // itself here instead of being awaited at the request head.
        let deposited = Arc::clone(&self.prefetch);
        slot.handle = Some(tokio::spawn(async move {
            let selection = run_recall_selector(provider, registry, &prompt, facts, topics).await;
            let mut slot = shadow_protocol::lock::lock(&deposited);
            if slot.generation == generation {
                slot.settled = Some(selection);
            }
        }));
        true
    }

    /// Whether a selection has settled and is waiting to be taken (tests
    /// poll this instead of stealing the payload they then assert on).
    #[must_use]
    pub fn recall_settled(&self) -> bool {
        shadow_protocol::lock::lock(&self.prefetch)
            .settled
            .is_some()
    }

    /// Closes out the turn's recall state (contract 160, 2026-11-03
    /// revision): an unsettled selection is ABORTED, not left to land after
    /// the turn — a payload for a finished turn is stale, and injecting it
    /// on the next turn would answer a prompt nobody is asking any more.
    /// Idempotent: a second call finds an empty slot and does nothing.
    ///
    /// `abort()` cannot preempt a task that is already past its last await,
    /// so the ticket is bumped too: the deposit checks it and drops a
    /// selection whose turn has closed.
    pub fn finish_recall_prefetch(&self) {
        let mut slot = shadow_protocol::lock::lock(&self.prefetch);
        if let Some(handle) = slot.handle.take() {
            handle.abort();
        }
        slot.settled = None;
        slot.generation = slot.generation.wrapping_add(1);
    }

    /// Takes the settled selection, filtered against the LIVE context
    /// (contract 160, 2026-11-03 revision): `None` while the selector runs,
    /// when it selected nothing, when every topic already surfaced, and when
    /// the session byte ceiling is reached. Sync and non-blocking — the
    /// caller is the turn loop's request head, which must never wait on a
    /// model call to assemble a request.
    ///
    /// The cap and the surfaced set are decided HERE (the injection
    /// instant), not at spawn: the context grows while the selector runs, so
    /// a spawn-time verdict can be stale by the time the payload lands.
    fn recall_injection(
        &self,
        messages: &[shadow_provider::ChatMessage],
    ) -> Option<RecallInjection> {
        let selection = {
            let mut slot = shadow_protocol::lock::lock(&self.prefetch);
            slot.settled.take()?
        };
        if selection.selected.is_empty() {
            return None;
        }
        let state = scan_surfaced_state(messages);
        if state.recall_bytes >= RECALL_MAX_SESSION_BYTES {
            return None;
        }
        let fresh: Vec<(&RecallCandidate, String)> = selection
            .selected
            .iter()
            .map(|candidate| (candidate, sanitize_memory_text(&candidate.stem)))
            .filter(|(_, stem)| !state.surfaced.contains(stem))
            .collect();
        if fresh.is_empty() {
            return None;
        }
        let mut body = String::from(shadow_instructions::REMINDER_OPEN);
        body.push_str("recalled memory:\n\n");
        let mut stems = Vec::new();
        for (candidate, stem) in &fresh {
            // The block head rides the same hygiene face as the body (review
            // MEM-2, round 5dafde2): the stem is the RAW on-disk file name —
            // a tag-shaped or control-character name passes the `.md` scan
            // filter and would forge tag shapes inside the reminder wrapper
            // unsanitized. The same sanitized form drives the surfaced
            // filter above and the event payload below.
            body.push_str("- ");
            body.push_str(stem);
            body.push('\n');
            body.push_str(RECALL_BLOCK_SEPARATOR);
            body.push('\n');
            let capped = truncate_recall_body(&candidate.body);
            // The topic body is the third memory render face (review MEM-2 /
            // R-3): sanitized after the caps, so the truncation annotations
            // below stay our own trusted text.
            body.push_str(&sanitize_memory_text(&capped.content));
            if let Some(fired) = capped.cap {
                // The CC `readMemoriesForSurfacing` annotation 分型: the
                // marker names the cap that fired — byte limit vs first-N
                // lines — never a generic "truncated" (contract 160 second
                // revision).
                let reason = match fired {
                    RecallCapFired::Bytes => "4096 byte limit".to_owned(),
                    RecallCapFired::Lines => {
                        format!("first {RECALL_MAX_FILE_LINES} lines")
                    }
                };
                body.push_str("\n\n> This memory file was truncated (");
                body.push_str(&reason);
                body.push_str("). Use the read tool to view the complete file.");
            }
            body.push_str("\n\n");
            stems.push(stem.clone());
        }
        body.push_str(shadow_instructions::REMINDER_CLOSE);
        Some(RecallInjection { stems, body })
    }
}

/// The port the turn loop drives: the recaller IS the `RecallSource`.
///
/// Implemented on the recaller itself rather than on a wrapper so the
/// assembly installs `Arc<MemoryRecaller>` into the context's observer slot
/// — one object, one lifecycle, no second handle to keep in sync.
impl RecallSource for MemoryRecaller {
    fn try_take(&self, messages: &[shadow_provider::ChatMessage]) -> Option<RecallInjection> {
        self.recall_injection(messages)
    }
}

/// Which CC cap cut a recall body (contract 160 second revision, the
/// annotation 分型): a body either exceeded the line cap (its first 200
/// lines were kept) or the byte cap cut inside those lines — the two never
/// both fire on one body, so the marker names the one that did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RecallCapFired {
    Lines,
    Bytes,
}

/// The outcome of the per-file recall body cap (contract 160 revision): the
/// content to inject and which cap fired, when one did.
#[derive(Debug, Clone, PartialEq, Eq)]
struct RecallBodyCap {
    content: String,
    cap: Option<RecallCapFired>,
}

/// Caps one topic-file body at [`RECALL_MAX_FILE_LINES`] lines and then
/// [`RECALL_MAX_FILE_BYTES`] bytes on a UTF-8 character boundary (contract
/// 160 second revision; the CC `readFileInRange` line-range +
/// truncateOnByteLimit face — line cap first, byte cap inside the kept
/// lines): partial frontmatter-plus-opening context with a read pointer
/// beats dropping the file or corrupting a multi-byte char. CJK bodies are
/// the common case — the raw byte cap can land inside a character.
fn truncate_recall_body(raw: &str) -> RecallBodyCap {
    let over_lines = raw.lines().count() > RECALL_MAX_FILE_LINES;
    let kept: std::borrow::Cow<'_, str> = if over_lines {
        std::borrow::Cow::Owned(
            raw.lines()
                .take(RECALL_MAX_FILE_LINES)
                .collect::<Vec<_>>()
                .join("\n"),
        )
    } else {
        std::borrow::Cow::Borrowed(raw)
    };
    if kept.len() <= RECALL_MAX_FILE_BYTES {
        return RecallBodyCap {
            content: kept.into_owned(),
            cap: over_lines.then_some(RecallCapFired::Lines),
        };
    }
    let mut cap = RECALL_MAX_FILE_BYTES;
    while cap > 0 && !kept.is_char_boundary(cap) {
        cap -= 1;
    }
    RecallBodyCap {
        content: kept[..cap].to_owned(),
        // The byte cap takes the annotation when both would have fired (CC
        // picks the byte reason over the line reason on truncatedByBytes).
        cap: Some(RecallCapFired::Bytes),
    }
}

/// The one in-flight selector (contract 160, 2026-11-03 revision): the
/// spawned side-query deposits its settled selection here, and the request
/// head takes it. The handle is kept only so the turn's close-out can abort
/// a still-running selector — the result is never awaited on the request
/// path (that would put a model call in front of every provider request).
#[derive(Default)]
struct PrefetchSlot {
    /// The running selector, when one is in flight.
    handle: Option<tokio::task::JoinHandle<()>>,
    /// The settled selection waiting to be taken (at most one).
    settled: Option<RecallSelection>,
    /// The deposit ticket: a spawned selector writes `settled` only while
    /// this still equals the value it started under. The close-out and every
    /// new submission bump it, which is what makes `abort()`'s inability to
    /// preempt a running poll harmless.
    generation: u64,
}

impl std::fmt::Debug for PrefetchSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PrefetchSlot")
            .field("running", &self.is_running())
            .field("settled", &self.settled.is_some())
            .finish_non_exhaustive()
    }
}

impl PrefetchSlot {
    fn is_running(&self) -> bool {
        self.handle
            .as_ref()
            .is_some_and(|handle| !handle.is_finished())
    }
}

/// The memory recall port (contract 160, 2026-11-03 revision).
///
/// One method, sync and non-blocking: the turn loop calls it before EVERY
/// provider request assembly, so a selection that settled during the
/// previous request's round trip rides the very next one. `None` covers all
/// three "nothing to inject" causes (still running, selected nothing, every
/// topic already surfaced) — the caller must never distinguish them by
/// waiting.
pub trait RecallSource: Send + Sync + std::fmt::Debug {
    /// Takes the settled selection's injection payload, filtered against
    /// `messages` (already-surfaced topics and the session byte budget are
    /// both decided HERE — the injection instant, not the spawn instant).
    fn try_take(&self, messages: &[shadow_provider::ChatMessage]) -> Option<RecallInjection>;
}

/// The injected payload one settled prefetch produced: the topic stems (the
/// event's audit face) and the full reminder body (the message the caller
/// pushes as a tail user message — replayed verbatim on resume through the
/// persisted `MemoryRecallInjected` event).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecallInjection {
    /// The injected topic file stems, in injection order.
    pub stems: Vec<String>,
    /// The full `<system-reminder>` body.
    pub body: String,
}

/// One selector candidate: the topic stem and its full file content.
#[derive(Debug, Clone, PartialEq, Eq)]
struct RecallCandidate {
    stem: String,
    body: String,
}

/// The selector's raw outcome: candidates picked from the manifest.
#[derive(Debug, Default)]
struct RecallSelection {
    selected: Vec<RecallCandidate>,
}

/// The per-session recall bookkeeping scanned from the LIVE context
/// (contract 160 revision, 2026-09-03: the CC `collectSurfacedMemories`
/// shape — scan the agent's current messages for past recall injections
/// instead of tracking an accumulating side state). Scanning the context
/// rather than a Mutex means resume inherits the surfaced set and byte
/// count automatically (the rebuilt message list contains the recall
/// bodies) and compaction resets both naturally (old injections leave the
/// context, so re-surfacing is valid again — CC's own rationale).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct SurfacedState {
    surfaced: std::collections::BTreeSet<String>,
    recall_bytes: usize,
}

/// The recall injection body marker: every injected reminder body carries
/// this exact heading, so the live-context scan can identify recall
/// messages among the user messages (resume rebuilds them byte-for-byte
/// through the persisted event, so the marker survives resume verbatim).
const RECALL_BODY_MARKER: &str = "recalled memory:";
/// The block separator the recall injection writes under each stem line
/// (contract 160 批3b修订 MEM-N6): a PRODUCER-controlled spelling with a
/// sentinel suffix, so the block-head shape is no longer reproducible by
/// topic-body text — a bare markdown horizontal rule (or a frontmatter
/// fence) inside a body no longer forges a block head that would suppress
/// the real topic. A body containing the exact sentinel verbatim stays an
/// accepted residual (it must quote the producer spelling byte-for-byte).
const RECALL_BLOCK_SEPARATOR: &str = "--- recalled-memory";

/// Extracts the per-message recall body (the text between the marker and
/// the reminder close) from one user message, when it is a recall
/// injection.
fn recall_body_of(message: &shadow_provider::ChatMessage) -> Option<&str> {
    if message.role != "user" {
        return None;
    }
    let content = message.content.as_ref()?;
    let start = content.find(RECALL_BODY_MARKER)?;
    let body = &content[start + RECALL_BODY_MARKER.len()..];
    let end = body.find(shadow_instructions::REMINDER_CLOSE)?;
    Some(&body[..end])
}

/// Scans the live context for past recall injections (the CC
/// `collectSurfacedMemories` single source): the surfaced topic stems and
/// the cumulative injected byte count both derive from the same walk.
/// `body_len_of` measures the WHOLE message (the wire bytes the provider
/// already saw), matching the CC `totalBytes += mem.content.length` intent
/// at the message grain.
fn scan_surfaced_state(messages: &[shadow_provider::ChatMessage]) -> SurfacedState {
    let mut state = SurfacedState::default();
    for message in messages {
        let Some(body) = recall_body_of(message) else {
            continue;
        };
        // Only BLOCK-HEAD stems count as surfaced (contract 160 second
        // revision, phantom-stem fix; 2026-10-05 批3b修订 MEM-N6): the
        // injection writes one "- <stem>\n<separator>\n<body>" block per
        // topic and the separator is the SENTINEL spelling — a bare
        // markdown horizontal rule in a topic body ("`- deploy-steps`
        // followed by `---`") is no longer the same byte shape and cannot
        // forge a head that would suppress the real topic. (Pre-批3b
        // sessions carry the bare `---` form: their injections stop being
        // recognized after the upgrade and the affected topics may re-surface
        // once — an accepted migration edge.) (CC collectSurfacedMemories
        // parses attachment metadata; the separator anchor is the
        // single-message injection analogue.)
        let lines: Vec<&str> = body.lines().collect();
        let mut new_stem = false;
        for (index, line) in lines.iter().enumerate() {
            let Some(stem) = line.strip_prefix("- ") else {
                continue;
            };
            let is_block_head = lines
                .get(index + 1)
                .is_some_and(|next| next.trim() == RECALL_BLOCK_SEPARATOR);
            if is_block_head && state.surfaced.insert(stem.trim().to_owned()) {
                new_stem = true;
            }
        }
        if new_stem {
            // The wire bytes the provider saw, counted ONCE per message
            // (contract 160 second revision) — never once per stem, which
            // would inflate the session cap by a multi-topic message's own
            // length once per topic it carries.
            state.recall_bytes += message.content.as_ref().map_or(0, String::len);
        }
    }
    state
}

/// Runs the recall selector (contract 160 revision): a minimal child loop
/// over the SAME provider with a read-only table (read/grep/glob), seeded
/// with the manifest and the query; its single text reply lists up to five
/// filenames, resolved back to full (per-file capped) bodies. The child
/// inherits the SESSION facts — cwd, the boundary window and the TURN
/// budget — rather than process defaults (contract 160 revision,
/// 2026-09-03). Reply parsing (contract 160 second revision): a line must
/// land EXACTLY on a legal stem — whole-line equality first, then a
/// format-normalization pass (list numbering / surrounding backticks /
/// markdown-link label / trailing `.md`) that still must equal a legal
/// stem; a stem that is a substring of another (auth vs auth-cache) is
/// never pulled in by a reply that did not list it. Failures degrade to an
/// empty selection — a broken recall never breaks the turn.
async fn run_recall_selector(
    provider: Arc<dyn Provider>,
    _registry: Arc<ToolRegistry>,
    query: &str,
    facts: ExtractionFacts,
    topics: Vec<PathBuf>,
) -> RecallSelection {
    // No tool table (contract 160, 2026-11-03 revision): the selector picks
    // from the manifest's name+description alone. Handing it read/grep/glob
    // bought a second round trip on every recall and a tool-schema prefix on
    // a request no later request shares — for a judgement its prompt never
    // asked it to make by reading files. `registry` stays in the signature
    // because the child-loop builder takes it; the table it receives is
    // empty, so the model answers in ONE turn.
    let child_registry = ToolRegistry::new();
    // The selector gets the session cwd (the store and the project it
    // indexes live under it) and the SESSION per-call tool timeout —
    // process defaults would read the wrong tree under serve/`cd`, and a
    // turn-level wall clock must never double as a single tool-call timeout
    // (contract 160 second revision, timeout layering): a stuck grep dies
    // at the per-call budget, not after the operator's whole-turn window.
    // The parent-wrapped sandbox rides the same slot the extractor/dream
    // children use (contract 160 批3b修订 MEM-N4): a sandboxed session's
    // read boundary is not bypassable through the recall selector.
    let sandbox = child_sandbox_for(&facts);
    let ExtractionFacts {
        cwd,
        timeout,
        boundary,
        trace,
        ..
    } = facts;
    let probe = |message: String| {
        if let Some(trace) = trace.as_ref() {
            trace.emit(shadow_protocol::DebugChannel::Memory, message);
        }
    };
    let mut context = ToolContext::new(cwd, std::env::temp_dir());
    context.set_timeout(timeout);
    context.set_sandbox(sandbox);
    let manifest = manifest_of(&topics);
    if manifest.is_empty() {
        return RecallSelection::default();
    }
    // The example reply keeps the model on the bare-stem format — without
    // it, common free-form shapes ("1. x", backticks, links) silently match
    // nothing (contract 160 second revision, finding 11). The builder is
    // single-sourced in the texts module (review fix PR-10/D7).
    let prompt = crate::prompt::texts::recall_selection_request(query, &manifest);
    // The SINGLE child-loop construction path (shadow-148): the selector was
    // the one remaining hand-rolled assembly, and the only one still doing
    // the window rebuild BEFORE the output override — the exact stale-half
    // shape the 144 revision bans (2026-09-26 review fix F2). The boundary's
    // timeout rides as a TURN timeout, the contract-160 face, never a
    // per-call one.
    let mut child = crate::subagent::SubagentRuntime::build_child_loop(
        Arc::clone(&provider),
        Arc::new(child_registry),
        Arc::new(context),
        None,
        &boundary,
    )
    // The reply is at most five filenames; the ceiling stops the model from
    // spending a full output budget on prose the parser would discard anyway.
    // One-shot request (`with_skip_cache_write`): the adapter places no
    // MESSAGE-level cache marker, so the volatile tail (this prompt, this
    // reply) is never written. The shared static-core section keeps its
    // breakpoint — selectors reuse that prefix across calls, so it is a real
    // entry, not a dead one.
    .with_max_output_tokens(Some(SELECTOR_MAX_OUTPUT_TOKENS))
    .with_skip_cache_write();
    child.set_system_prompt(crate::prompt::texts::SELECT_MEMORIES_SYSTEM_PROMPT.to_owned());
    if child.inject(&prompt).is_err() {
        return RecallSelection::default();
    }
    let mut reply = String::new();
    for _ in 0..RECALL_SELECTOR_MAX_TURNS {
        match child.run_turn().await {
            Ok(turn_events) => {
                reply = shadow_protocol::retained_streamed_text(&turn_events).join("");
                if reply.trim().is_empty() {
                    // The turn cap is 1, so `continue` leaves the loop the
                    // same way a `break` would — the prompt simply gets no
                    // recall. That is a legitimate outcome (the model chose
                    // silence), so it is not an error; it is, however,
                    // indistinguishable from a broken selector unless it is
                    // traced.
                    probe("recall selector returned no text; no topic selected".to_owned());
                    continue;
                }
                break;
            }
            Err(error) => {
                probe(format!(
                    "recall selector failed ({error}); no topic selected"
                ));
                return RecallSelection::default();
            }
        }
    }
    // Resolve the reply lines back to listed stems against the LEGAL stem
    // set (the SAME listing the gate and the manifest used): exact
    // whole-line membership first, a single normalization pass second —
    // substring matching would resolve auth-cache into auth as well
    // (review finding 10), while a formatted reply must not silently
    // select nothing (review finding 11).
    let valid: std::collections::BTreeSet<String> =
        topics.iter().map(|path| file_stem(path)).collect();
    let mut listed: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for raw in reply.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if valid.contains(line) {
            listed.insert(line.to_owned());
            continue;
        }
        if let Some(normalized) = normalize_reply_stem(line)
            && valid.contains(&normalized)
        {
            listed.insert(normalized);
        }
    }
    // Resolve the picked filenames back to full bodies: a name survives only
    // when its file is a parseable store topic (never an arbitrary path the
    // reply invented).
    let mut selected = Vec::new();
    for path in &topics {
        let stem = file_stem(path);
        if !listed.contains(&stem) {
            continue;
        }
        if selected.iter().any(|c: &RecallCandidate| c.stem == stem) {
            continue;
        }
        if let Ok(content) = std::fs::read_to_string(path) {
            selected.push(RecallCandidate {
                stem,
                body: content,
            });
        }
        if selected.len() >= RECALL_MAX_TOPICS {
            break;
        }
    }
    RecallSelection { selected }
}

/// Normalizes one non-exact reply line into a candidate stem (contract 160
/// second revision): strips a markdown-link label, surrounding backticks,
/// list markers / numbering and a trailing `.md` suffix. The result is only
/// ever matched as a WHOLE legal stem — this is formatting tolerance, never
/// substring matching. Topic stems are safe slugs without spaces, so the
/// space-anchored list-marker strips cannot eat a real stem.
fn normalize_reply_stem(line: &str) -> Option<String> {
    let mut stem = line.trim().trim_matches('`').trim();
    // "[label](target)" — the label is the filename the model meant.
    if let Some(rest) = stem.strip_prefix('[')
        && let Some((label, _)) = rest.split_once("](")
    {
        stem = label.trim().trim_matches('`').trim();
    }
    // "- x" / "* x" list markers — the space guard keeps the strip off a
    // slug stem (safe names never carry a space).
    if let Some(after_marker) = stem.strip_prefix(['-', '*'])
        && after_marker.starts_with(' ')
    {
        stem = after_marker.trim_start();
    }
    // "1. x" / "1) x" / "1、x" numbering — digits count as a list number
    // only when a separator and a space follow (again slug-safe).
    let after_digits = stem.trim_start_matches(|c: char| c.is_ascii_digit());
    if after_digits.len() < stem.len()
        && after_digits
            .strip_prefix(['.', ')', '、'])
            .is_some_and(|rest| rest.starts_with(' '))
    {
        stem = after_digits
            .trim_start_matches(['.', ')', '、'])
            .trim_start();
    }
    // Trailing ".md" — the manifest lists filenames, so a reply may echo
    // one verbatim.
    if let Some(stripped) = stem.strip_suffix(".md") {
        stem = stripped.trim_end();
    }
    let stem = stem.trim_matches('`').trim();
    (!stem.is_empty()).then(|| stem.to_owned())
}

/// The recall selector's turn cap. One turn: the selector has no tool table
/// (2026-11-03 revision), so its single reply IS the answer. A second turn
/// could only repeat itself.
const RECALL_SELECTOR_MAX_TURNS: usize = 1;

/// The selector's output ceiling (contract 160, 2026-11-03 revision): five
/// filenames plus slack. Anything longer is prose the parser discards.
const SELECTOR_MAX_OUTPUT_TOKENS: u64 = 200;

/// The parent sandbox with the store directory exempted: every path check
/// delegates to the parent boundary (the extraction child's read family runs
/// under the SAME isolation the main session opted into — contract 032
/// inheritance), except a path inside the store directory, which the
/// extractor must reach to write memories and read its own manifest back.
/// `exec` rides the contract-032 exec-mount injection face (the 2026-09-24
/// review revision): bash IS in the restricted registry since the 160
/// 2026-09-23 revision, so the wrapper forwards every execution through
/// `exec_with_mounts`, declaring the store read-write (the gate-confined
/// `rm <store>/*.md` face) and the transcript directory read-only (the
/// narrow grep target the prompts name) — a jailed deployment reaches the
/// same bash surface the direct one does, instead of failing with
/// permission denied on gate-approved commands.
#[derive(Debug)]
struct StoreExemptSandbox {
    inner: Arc<dyn SandboxGate>,
    store_dir: PathBuf,
    /// The session store's parent (`.shadow/`): the transcript directory
    /// the dream/extraction prompts grep, declared read-only per execution.
    transcript_dir: PathBuf,
}

impl SandboxGate for StoreExemptSandbox {
    fn exec(
        &self,
        command: &str,
        cwd: &Path,
        timeout: std::time::Duration,
    ) -> futures::future::BoxFuture<'_, Result<crate::toolkit::SandboxedOutput, String>> {
        self.exec_with_mounts(command, cwd, timeout, &[], &[])
    }

    fn exec_with_mounts(
        &self,
        command: &str,
        cwd: &Path,
        timeout: std::time::Duration,
        extra_writable: &[PathBuf],
        extra_readonly: &[PathBuf],
    ) -> futures::future::BoxFuture<'_, Result<crate::toolkit::SandboxedOutput, String>> {
        // The exemption is a mount declaration, never a dropped check: the
        // store and transcript directories ride EVERY execution, and a
        // caller's own declared mounts are forwarded concatenated — the
        // 032 discipline that an implementor never silently narrows the
        // caller's face. Owned before the future (the trait's returned
        // future is tied to `&self` alone) so nothing borrowed outlives it.
        let mut writable = vec![self.store_dir.clone()];
        writable.extend(extra_writable.iter().cloned());
        let mut readonly = vec![self.transcript_dir.clone()];
        readonly.extend(extra_readonly.iter().cloned());
        let command = command.to_owned();
        let cwd = cwd.to_owned();
        let inner = Arc::clone(&self.inner);
        Box::pin(async move {
            inner
                .exec_with_mounts(&command, &cwd, timeout, &writable, &readonly)
                .await
        })
    }

    fn check_path(&self, path: &Path) -> Result<(), String> {
        if path_within(&path.display().to_string(), &self.store_dir) {
            return Ok(());
        }
        self.inner.check_path(path)
    }
}

/// True when the turn ended without any tool call. Since the 2026-09-23
/// revision this is ONLY the dream reflection loop's report-turn detector
/// — the extraction cadence keys on every completed turn (the CC Stop
/// shape); the old "quiet turn" trigger reading of CC was wrong (the Stop
/// handler fires per user request, tool usage or not, decoded
/// 3731.js:157-163). Cancelled / failed turns never reach `observe`.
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
/// context (inheriting the parent's sandbox with the store exempted), forks
/// the parent prefix, and drives up to `max_turns` turns. The outcome diffs
/// the topic set before/after and collects gate denials.
/// The settle lines one extraction outcome contributes to the drain trail
/// (single source for the spawned-run and trailing-run arms): the eviction
/// count when it fired, then one line per refused file. Empty on a clean
/// settle. The lines are BARE (no prefix): the trail is typed, so the entry
/// point's label names the kind ("memory store settled with a diagnostic") —
/// a second in-line `extraction settle:` prefix would read as a doubled
/// label on the same stderr line.
fn extraction_settle_trail(outcome: &ExtractionOutcome) -> Vec<String> {
    let mut trail = Vec::new();
    if outcome.index_pruned > 0 {
        trail.push(format!(
            "index cap evicted {} oldest line(s) (topic files remain)",
            outcome.index_pruned
        ));
    }
    trail.extend(outcome.diagnostics.iter().cloned());
    trail
}

async fn run_extraction(
    provider: Arc<dyn Provider>,
    registry: Arc<ToolRegistry>,
    mut base: ToolContext,
    facts: ExtractionFacts,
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
    let child_registry = restricted_child_registry(&registry);
    base.set_permission(Some(Arc::clone(&gate) as Arc<dyn PermissionGate>));
    let context = base;
    let prompt = extraction_prompt(fork.messages.len(), store, &facts.instructions_context);
    // The SINGLE child-loop construction path (shadow-148): the 2026-09-26
    // context-face review consolidated this assembly off the hand-rolled
    // copy.
    let mut child = crate::subagent::SubagentRuntime::build_child_loop(
        provider,
        Arc::new(child_registry),
        Arc::new(context),
        None,
        &facts.boundary,
    );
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
    // The fork's writes are settled the moment it stops (contract 160
    // revision, review R-2): the index rebuilt from the surviving entries —
    // the extractor's hand-written index lines are REPLACED, never trusted —
    // and refused files kept and diagnosed. Without this, a bad write
    // persisted across sessions until the next /dream. The settle is the
    // INDEX-ONLY face (`extraction_settle`): topic files are never rewritten
    // here, so the fork's own file bytes (and any user content around them)
    // survive untouched. The extraction contract stays non-`Result`: a
    // settle failure degrades into a trail line — the fork's index lines
    // then survive on disk until the next settle replaces them — it never
    // aborts the run's outcome.
    let (index_pruned, diagnostics) = match extraction_settle(store) {
        Ok(settle) => (settle.index_pruned, settle.diagnostics),
        Err(error) => (0, vec![format!("settle failed: {error}")]),
    };
    ExtractionOutcome {
        written: after.difference(&before).cloned().collect(),
        denials: gate.denials(),
        index_pruned,
        diagnostics,
    }
}

mod activity_log;
mod child_shell;

#[cfg(test)]
mod tests;
