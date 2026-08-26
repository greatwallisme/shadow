//! Tests for the cross-session memory recall wiring (contract 160).

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use shadow_memory::{MemoryStore, MemoryType};
use shadow_protocol::{Event, EventKind};
use shadow_provider::{
    ChatRequest, Provider, ProviderCapability, ProviderChunk, ProviderError, Streaming,
};

use super::{
    ExtractionGate, MemoryRecaller, MemorySettings, extraction_prompt, manifest, memory_layer,
};
use crate::agent::AgentLoop;
use crate::subagent::ChildBoundary;
use crate::tools::{PermissionGate, ToolContext, ToolRegistry};

/// A provider whose per-call responses are programmed as chunk vectors —
/// text endings make quiet turns, tool calls make working turns.
#[derive(Debug, Default)]
struct Scripted {
    calls: AtomicUsize,
    responses: Vec<Vec<ProviderChunk>>,
}

impl Scripted {
    fn new(responses: Vec<Vec<ProviderChunk>>) -> Self {
        Self {
            calls: AtomicUsize::new(0),
            responses,
        }
    }

    /// A single quiet text response (the extractor's "done" shape).
    fn quiet(text: &str) -> Vec<ProviderChunk> {
        vec![
            ProviderChunk::Text {
                text: text.to_owned(),
            },
            terminal_usage(),
        ]
    }

    /// The prompt's full two-step save: round 1 writes the topic file,
    /// round 2 the `MEMORY.md` index line, round 3 the quiet report.
    fn writing(store_dir: &Path) -> Vec<Vec<ProviderChunk>> {
        let rounds = [
            (
                store_dir.join("user-role.md"),
                MEMORY_TOPIC_MARKDOWN.to_owned(),
            ),
            (
                store_dir.join("MEMORY.md"),
                format!("- [user-role](user-role.md) — {}\n", "tester"),
            ),
        ];
        let mut out: Vec<Vec<ProviderChunk>> = rounds
            .into_iter()
            .enumerate()
            .map(|(idx, (path, contents))| {
                vec![
                    ProviderChunk::ToolCall {
                        call_id: format!("c{}", idx + 1),
                        tool_name: "write".to_owned(),
                        arguments: serde_json::json!({
                            "path": path.to_string_lossy(),
                            "content": contents,
                        }),
                    },
                    terminal_usage(),
                ]
            })
            .collect();
        out.push(Self::quiet("saved"));
        out
    }
}

fn terminal_usage() -> ProviderChunk {
    ProviderChunk::Usage {
        prompt_cache_hit_tokens: 0,
        prompt_cache_miss_tokens: 10,
        completion_tokens: 1,
    }
}

impl Provider for Scripted {
    fn capability(&self) -> &ProviderCapability {
        static CAP: std::sync::OnceLock<ProviderCapability> = std::sync::OnceLock::new();
        CAP.get_or_init(ProviderCapability::deepseek)
    }

    fn model(&self) -> &'static str {
        "test-model"
    }

    fn name(&self) -> &'static str {
        "scripted"
    }

    fn stream_chat(
        &self,
        _request: ChatRequest,
    ) -> futures::future::BoxFuture<'_, Result<Streaming, ProviderError>> {
        let idx = self.calls.fetch_add(1, Ordering::SeqCst);
        let response: Vec<_> = match self.responses.get(idx) {
            Some(round) => round.iter().map(|chunk| Ok(chunk.clone())).collect(),
            None => Vec::new(),
        };
        Box::pin(async move {
            let stream = futures::stream::iter(response);
            Ok(Box::pin(stream) as Streaming)
        })
    }
}

fn temp_base(tag: &str) -> std::path::PathBuf {
    static COUNTER: AtomicUsize = AtomicUsize::new(0);
    let unique = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir =
        std::env::temp_dir().join(format!("shadow-mem-{tag}-{}-{unique}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp base");
    dir
}

fn store_under(tag: &str) -> MemoryStore {
    MemoryStore::open(&temp_base(tag), Path::new("/root/project/shadow")).expect("store opens")
}

fn settings(every_n: u64) -> MemorySettings {
    MemorySettings {
        auto_extract: true,
        extract_every_n_turns: every_n,
        extract_max_turns: 5,
        extract_drain_timeout_secs: 60,
        auto_dream_on_exit: false,
        enabled: true,
    }
}

/// Assembles the parent loop the recaller forks from.
fn assembled_agent(
    provider: Arc<dyn Provider>,
) -> (AgentLoop, Arc<ToolRegistry>, Arc<ToolContext>) {
    let registry = Arc::new(crate::tooling::builtin_registry());
    let spill = temp_base("spill");
    let context = Arc::new(ToolContext::new(spill.clone(), spill));
    let agent = AgentLoop::new(provider, Arc::clone(&registry), Arc::clone(&context));
    (agent, registry, context)
}

fn recaller_over(
    tag: &str,
    every_n: u64,
    script: impl FnOnce(&Path) -> Vec<Vec<ProviderChunk>>,
) -> (MemoryRecaller, AgentLoop) {
    let store = store_under(tag);
    let provider = Arc::new(Scripted::new(script(store.dir())));
    let (agent, registry, _context) = assembled_agent(Arc::clone(&provider) as Arc<dyn Provider>);
    let recaller = MemoryRecaller::new(
        store,
        settings(every_n),
        provider,
        &agent,
        registry,
        ChildBoundary::default(),
    );
    (recaller, agent)
}

fn quiet_turn_events(seq_base: u64, text: &str) -> Vec<Event> {
    vec![
        Event {
            seq: seq_base,
            ts: chrono::Utc::now(),
            turn_id: format!("t{seq_base}"),
            kind: EventKind::TurnStarted {
                model: "test-model".to_owned(),
                provider: "scripted".to_owned(),
            },
        },
        Event {
            seq: seq_base + 1,
            ts: chrono::Utc::now(),
            turn_id: format!("t{seq_base}"),
            kind: EventKind::TextDelta {
                index: 0,
                text: text.to_owned(),
            },
        },
    ]
}

fn write_call_event(seq: u64, path: &Path, contents: &str) -> Event {
    Event {
        seq,
        ts: chrono::Utc::now(),
        turn_id: format!("t{seq}"),
        kind: EventKind::ToolCall {
            call_id: format!("c{seq}"),
            tool_name: "write".to_owned(),
            arguments: serde_json::json!({
                "path": path.to_string_lossy(),
                "content": contents,
            }),
        },
    }
}

#[tokio::test]
async fn test_quiet_turn_end_auto_extracts_memory() {
    // Contract 160 critical path: a quiet text ending spawns the restricted
    // extractor, which writes one topic file and its index line.
    let (recaller, agent) = recaller_over("auto", 1, Scripted::writing);
    recaller.observe(&agent, &quiet_turn_events(1, "ok")).await;
    recaller.drain(Some(&agent)).await;
    let index = recaller.store().read_index();
    assert!(
        index.iter().any(|line| line.contains("user-role")),
        "index gains the extractor's line: {index:?}"
    );
    assert!(
        recaller
            .store()
            .topic_files()
            .iter()
            .any(|p| file_is(p, "user-role")),
        "topic file lands in the store"
    );
}

fn file_is(path: &Path, stem: &str) -> bool {
    path.file_stem().is_some_and(|s| s == stem)
}

const MEMORY_TOPIC_MARKDOWN: &str =
    "---\nname: user-role\ndescription: tester\nmetadata:\n  type: user\n---\nUses uv.\n";

#[tokio::test]
async fn test_extract_every_n_turns_respected() {
    // Cadence 3: two quiet turns spawn nothing; the third spawns exactly one
    // extraction (the provider's call count pins the spawn count).
    let (recaller, agent) = recaller_over("cadence", 3, Scripted::writing);
    recaller.observe(&agent, &quiet_turn_events(1, "one")).await;
    recaller.observe(&agent, &quiet_turn_events(3, "two")).await;
    assert!(!recaller.is_inflight().await, "turn 1 and 2 spawn nothing");
    let before = recaller.store().read_index().len();
    assert_eq!(before, 0, "no index line before the due turn");
    recaller
        .observe(&agent, &quiet_turn_events(5, "three"))
        .await;
    recaller.drain(Some(&agent)).await;
    assert!(
        recaller.store().read_index().len() == 1,
        "exactly one extraction ran"
    );
}

#[tokio::test]
async fn test_auto_extract_disabled_zero_writes() {
    // auto_extract=false: quiet turns land, zero files, zero spawns.
    let store = store_under("off");
    let provider = Arc::new(Scripted::new(Vec::new()));
    let (agent, registry, _context) = assembled_agent(Arc::clone(&provider) as Arc<dyn Provider>);
    let mut cfg = settings(1);
    cfg.auto_extract = false;
    let recaller = MemoryRecaller::new(
        store,
        cfg,
        provider,
        &agent,
        registry,
        ChildBoundary::default(),
    );
    for seq in [1u64, 3, 5] {
        recaller
            .observe(&agent, &quiet_turn_events(seq, "quiet"))
            .await;
    }
    recaller.drain(Some(&agent)).await;
    assert!(
        recaller.store().topic_files().is_empty(),
        "zero topic files with auto_extract off"
    );
    assert!(recaller.store().read_index().is_empty());
}

#[tokio::test]
async fn test_main_agent_memory_write_skips_extraction() {
    // A segment whose events wrote inside the store skips the derivation AND
    // the cursor still advances (the next quiet segment extracts).
    let (recaller, agent) = recaller_over("skip", 1, Scripted::writing);
    // Turn 1: a write INSIDE the store from the MAIN loop's event stream.
    let wrote = {
        let mut events = quiet_turn_events(1, "saved it myself");
        events.push(write_call_event(
            3,
            &recaller.store().dir().join("mine.md"),
            "x",
        ));
        events
    };
    recaller.observe(&agent, &wrote).await;
    assert!(
        recaller.store().topic_files().is_empty(),
        "main-agent write skips the derivation"
    );
    // Turn 2 (quiet, nothing written): extraction resumes.
    recaller
        .observe(&agent, &quiet_turn_events(5, "resume"))
        .await;
    recaller.drain(Some(&agent)).await;
    assert_eq!(
        recaller.store().read_index().len(),
        1,
        "next quiet segment extracts"
    );
}

#[tokio::test]
async fn test_extractor_out_of_dir_write_denied() {
    // The gate denies an out-of-store write target and any bash text, and
    // records both as diagnostics.
    let store = store_under("gate");
    let gate = ExtractionGate::new(&store);
    let outside = store.dir().join("../outside.md");
    let outside_text = format!("write {}", outside.display());
    let bash_text = "bash rm -rf /".to_owned();
    let read_allow = format!("read {}", store.dir().join("MEMORY.md").display());
    assert_eq!(gate.evaluate(&outside_text).decision, Decision::Deny);
    assert_eq!(gate.evaluate(&bash_text).decision, Decision::Deny);
    assert_eq!(
        gate.evaluate(&read_allow).decision,
        Decision::Deny,
        "read tool is never gated but the extraction gate only allows the writing family"
    );
    let denials = gate.denials();
    assert!(denials.contains(&outside_text));
    assert!(denials.contains(&bash_text));
    let inside = format!("write {}", store.dir().join("new.md").display());
    assert_eq!(gate.evaluate(&inside).decision, Decision::Allow);
    assert!(
        !gate.denials().contains(&inside),
        "allowed writes are not denials"
    );
}

#[tokio::test]
async fn test_inflight_coalesce_and_exit_drain() {
    // A busy extractor stashes the next due segment; drain executes it.
    // Programmed responses: the first extraction burns its whole turn cap
    // on read calls; the drain's trailing run then completes the prompt's
    // two-step save against THIS store.
    let store = store_under("drain");
    let mut responses: Vec<Vec<ProviderChunk>> = Vec::new();
    for round in 0..5 {
        responses.push(vec![
            ProviderChunk::ToolCall {
                call_id: format!("busy-{round}"),
                tool_name: "read".to_owned(),
                arguments: serde_json::json!({ "path": "/proc/version" }),
            },
            terminal_usage(),
        ]);
    }
    responses.extend(Scripted::writing(store.dir()));
    let provider = Arc::new(Scripted::new(responses));
    let (agent, registry, _context) = assembled_agent(Arc::clone(&provider) as Arc<dyn Provider>);
    let recaller = MemoryRecaller::new(
        store,
        settings(1),
        provider,
        &agent,
        registry,
        ChildBoundary::default(),
    );
    // Turn 1 spawns the busy extraction.
    recaller.observe(&agent, &quiet_turn_events(1, "one")).await;
    assert!(recaller.is_inflight().await, "extraction is in flight");
    // Turn 2 (due again) stashes as the trailing segment.
    recaller.observe(&agent, &quiet_turn_events(3, "two")).await;
    recaller.drain(Some(&agent)).await;
    assert!(
        recaller.store().read_index().len() == 1,
        "the drained trailing run wrote the memory"
    );
}

#[tokio::test]
async fn test_memory_layer_absent_and_snapshot_stable() {
    // Empty store: the layer is empty (composer omits the section) and the
    // disk index changing later does not reflow the already-built layer.
    let store = store_under("layer");
    assert_eq!(memory_layer(&store), "", "empty store renders no layer");
    let layered = memory_layer(&store);
    std::fs::write(
        store.index_path(),
        "- [Later](later.md) — appeared mid-session\n",
    )
    .expect("index write");
    assert_eq!(
        layered, "",
        "the previously rendered layer is byte-stable across disk changes"
    );
    let fresh = memory_layer(&store);
    assert!(
        fresh.contains("Later") && fresh.starts_with("Memory directory: "),
        "a fresh render picks the new index with the directory header"
    );
}

#[tokio::test]
async fn test_index_lines_point_to_readable_files() {
    // Every index line's relative target resolves to a real file under the
    // layer's directory header — the read-consumption loop has no dead links.
    let store = store_under("links");
    for name in ["alpha-topic", "beta-topic"] {
        store
            .append(&shadow_memory::MemoryEntry {
                name: name.to_owned(),
                description: format!("{name} hook"),
                kind: MemoryType::Project,
                body: "body text".to_owned(),
            })
            .expect("append");
    }
    let layer = memory_layer(&store);
    let header_dir = layer
        .lines()
        .next()
        .and_then(|line| line.strip_prefix("Memory directory: "))
        .expect("directory header line");
    for line in layer.lines().skip(1) {
        let target = line
            .split("](")
            .nth(1)
            .and_then(|rest| rest.split(')').next())
            .expect("link target");
        let path = Path::new(header_dir).join(target);
        assert!(path.exists(), "index line {line:?} resolves to {path:?}");
    }
}

#[tokio::test]
async fn test_extraction_prompt_contains_all_markers_filled() {
    // The assembled extraction prompt fills all three markers and carries
    // the manifest header for an existing topic.
    let store = store_under("prompt");
    store
        .append(&shadow_memory::MemoryEntry {
            name: "user-role".to_owned(),
            description: "tester".to_owned(),
            kind: MemoryType::User,
            body: "Uses uv.".to_owned(),
        })
        .expect("append");
    let prompt = extraction_prompt(12, &store);
    assert!(!prompt.contains("{{N}}"), "N filled: {prompt}");
    assert!(!prompt.contains("{{MEMORY_DIR}}"));
    assert!(!prompt.contains("{{MANIFEST}}"));
    assert!(prompt.contains("~12 messages"), "message count filled");
    assert!(prompt.contains(&store.dir().display().to_string()));
    assert!(manifest(&store).contains("name: user-role"));
}

#[tokio::test]
async fn test_subagent_turns_do_not_spawn_extraction() {
    // Child (task-tool) loops never construct a recaller — the rule is by
    // construction. What this pins instead: a tool-call turn (the shape a
    // subagent's own turns produce) is NOT quiet and never counts toward
    // the cadence, so observing one spawns nothing even at cadence 1.
    let (recaller, agent) = recaller_over("child", 1, |_| Vec::new());
    let mut events = quiet_turn_events(1, "working");
    events.push(write_call_event(
        3,
        Path::new("/tmp/nowhere-in-store.rs"),
        "x",
    ));
    recaller.observe(&agent, &events).await;
    assert!(
        !recaller.is_inflight().await,
        "a tool-call turn is not quiet and spawns nothing"
    );
    assert!(recaller.store().topic_files().is_empty());
}

use shadow_execpolicy::Decision;

#[tokio::test]
async fn test_memory_index_injected_into_system_prompt() {
    // Contract 160 critical integration shape: a store with two index lines
    // and their topic files renders into the composed system prompt's
    // <memory> section — both lines verbatim, first line the absolute
    // directory header (the read tool's resolution base).
    let store = store_under("inject");
    for name in ["alpha-topic", "beta-topic"] {
        store
            .append(&shadow_memory::MemoryEntry {
                name: name.to_owned(),
                description: format!("{name} hook"),
                kind: MemoryType::Project,
                body: "body text".to_owned(),
            })
            .expect("append");
    }
    let layer = memory_layer(&store);
    let prompt = crate::prompt::compose_system_prompt(
        crate::prompt::BaselineSource::Bundled,
        &crate::prompt::PromptLayers {
            user_instructions: "",
            project_context: "",
            memory: &layer,
            skills: "",
            cwd: "/w",
            date: chrono::NaiveDate::from_ymd_opt(2026, 8, 27).expect("date"),
        },
        &[("read", "Read a file."), ("write", "Write a file.")],
    )
    .expect("composes");
    let start = prompt.find("<memory>\n").expect("memory section");
    let end = prompt.find("\n</memory>").expect("memory close");
    let section = &prompt[start + "<memory>\n".len()..end];
    assert!(
        section.starts_with("Memory directory: "),
        "first line is the directory header: {section}"
    );
    assert!(
        section.contains("alpha-topic") && section.contains("beta-topic"),
        "both index lines ride verbatim: {section}"
    );
    assert!(
        section.contains(&store.dir().display().to_string()),
        "the header carries the absolute store directory"
    );
}

#[test]
fn test_extract_prompt_asset_matches_compiled_structural() {
    // Asset guard: the tracked extraction prompt and the compiled copy are
    // byte-identical, and the asset carries all three placeholder markers
    // (assembly fills N / MEMORY_DIR / MANIFEST — a drifted asset would
    // silently ship unfilled or missing slots).
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let asset_path = manifest_dir.join("../../specs/assets/shadow-160-extract-prompt.md");
    let asset = std::fs::read_to_string(&asset_path)
        .unwrap_or_else(|e| panic!("asset readable ({asset_path:?}): {e}"));
    assert_eq!(
        asset,
        super::EXTRACT_PROMPT_TEMPLATE,
        "specs/assets and the compiled copy are byte-identical"
    );
    for marker in ["{{N}}", "{{MEMORY_DIR}}", "{{MANIFEST}}"] {
        assert!(asset.contains(marker), "asset carries {marker}");
    }
}
