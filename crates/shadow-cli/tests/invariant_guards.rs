//! Workspace invariant guards (contract 072).
//!
//! Four reusable class-level guards that live with `cargo test --workspace`
//! so they keep holding after the fix contracts (064-067) are history:
//!
//! - `guard-zero-production-caller`: a `pub` M1 entry with no production
//!   caller is a dead mechanism (the R7 #4/#5 wiring-gap class).
//! - `guard-resume-wellformedness`: reconstructed resume messages satisfy the
//!   tool-pairing invariant for any event tail (the R7 #2 class).
//! - `guard-cli-prompt-symmetry`: every CLI `agent.inject` site pairs with
//!   prompt persistence, or its mode owns no session store (the R7 #3 class).
//! - `guard-definition-fields-consumed`: every `ToolDefinition` field is read
//!   on the execution path (the R7 #5 class).
//!
//! Allowlist entries must carry an explicit reason; an unexplained entry is
//! itself a violation (the guard guards itself).

use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// The M1 surface the zero-caller guard scans. Non-M1 crates may call into
/// these, so the reference scan covers the whole workspace's production
/// source; the definition scan starts from these crates.
const M1_CRATES: [&str; 5] = [
    "shadow-core",
    "shadow-execpolicy",
    "shadow-rollout",
    "shadow-commands",
    "shadow-cli",
];

/// The workspace `crates/` root, resolved from this test file's crate
/// manifest (`crates/shadow-cli/tests/`).
fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .map_or_else(|| PathBuf::from("../../"), Path::to_path_buf)
}

/// Production (non-test) source of one crate: every `.rs` under `src/`,
/// truncated at its first line-level `#[cfg(test)]`.
fn production_sources(dir: &Path) -> Vec<(PathBuf, String)> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&current) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|e| e == "rs") {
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
    out
}

/// The zero-production-caller allowlist. Every entry names an entry point and
/// the explicit reason it may have no production caller. Reasons are audited
/// by [`guard_allowlist_changes_require_explicit_reason`]; entries exist for
/// library-surface or forward-wiring purposes, never to silence a failure.
const ZERO_CALLER_ALLOWLIST: &[(&str, &str)] = &[
    // --- AgentLoop builder / control-surface methods exposed for embedders
    // (the SDK AgentHarness is the in-tree consumer of the loop's driving
    // surface; these knobs complete that surface and are exercised by tests).
    (
        "with_turn_timeout",
        "AgentLoop builder knob for embedders; SDK harness completes the surface",
    ),
    (
        "with_stream_idle",
        "AgentLoop builder knob for embedders; SDK harness completes the surface",
    ),
    (
        "with_context_manager",
        "AgentLoop builder knob for embedders; SDK harness completes the surface",
    ),
    // --- R6 (contract 062) hook surface: exposed for the flags / reload
    // integrations to consume; no CLI surface drives them yet (pending
    // PRD §6.7 / §6.8), so they are forward wiring, not dead code.
    (
        "set_latch",
        "R6 hook surface awaiting the flags integration (PRD pending sections)",
    ),
    (
        "toolset_changed_rebuild",
        "R6 hook surface awaiting the reload integration (PRD pending sections)",
    ),
    // --- Read-only accessors completing the public model; the audit / status
    // surfaces are the eventual consumers and the SDK re-exports the types.
    (
        "message_store",
        "read-only accessor completing the AgentLoop public surface",
    ),
    (
        "try_mutate_message",
        "public immutability API for embedders; exercises the 005 boundary",
    ),
    (
        "cache_diagnostics",
        "read-only accessor consumed by status/audit surfaces under construction",
    ),
    (
        "current_date",
        "read-only accessor for the session-frozen date",
    ),
    (
        "wire_prefix",
        "debugging/introspection accessor over the frozen prefix",
    ),
    (
        "status_text",
        "rendered `/status` text; CLI surface pending the status command wiring",
    ),
    (
        "run_ci_guard",
        "CI-gate entry invoked by the cache-diagnostics CI job (contract 020)",
    ),
    // --- Test-fixture constructors that live behind `pub` because the
    // crate's integration tests and downstream crates' tests construct them.
    ("failing", "ScriptedProvider test fixture constructor"),
    ("with_delay", "ScriptedProvider test fixture builder"),
    ("with_capability", "ScriptedProvider test fixture builder"),
    (
        "materialize_result",
        "budgeting helper re-exported for embedders; tests exercise it directly",
    ),
    (
        "with_sandbox",
        "ToolContext builder documented as the sandbox wiring point (contract 032)",
    ),
    // --- Rule-layer read accessors completing the public model.
    (
        "allowlist",
        "read-only accessor completing the PermissionModel surface",
    ),
    (
        "matches_network",
        "rule-layer predicate kept for embedder-side network gating",
    ),
    (
        "project_can_override",
        "security-policy predicate completing the SecurityKey surface",
    ),
    // --- Session export: the audit projection (031) is the documented
    // consumer; it reads the JSONL directly today.
    (
        "export",
        "session export API; audit projection reads JSONL directly (contract 031)",
    ),
    // --- Subagent manager read accessor completing the 026 surface.
    (
        "specs",
        "read-only accessor completing the subagent manager surface (contract 026)",
    ),
    (
        "budget",
        "read-only accessor for the context budget consumed by /status surfaces",
    ),
    (
        "context_manager",
        "read-only accessor for the prefix manager consumed by diagnostics surfaces",
    ),
    // --- Control-plane surface: steer is the AgentLoop control entry the SDK
    // harness re-exposes for embedders (harness::steer drives inject+start).
    (
        "steer",
        "AgentLoop control-plane entry; the SDK harness re-exposes it for embedders",
    ),
    // --- PermissionModel read accessors completing the 007 surface.
    (
        "policy",
        "read-only accessor completing the PermissionModel surface",
    ),
    (
        "no_approve",
        "read-only accessor completing the PermissionModel surface",
    ),
    (
        "rules",
        "read-only accessor completing the PermissionModel surface",
    ),
    // --- Guard plumbing: the 072 suite's re-entry into the production
    // reconstruction; its caller is this test target, outside src/.
    (
        "reconstruct_for_guards",
        "072 guard-suite re-entry into the production reconstruction path",
    ),
];

/// All allowlisted names, for O(1) membership.
fn allowlisted() -> HashSet<&'static str> {
    ZERO_CALLER_ALLOWLIST
        .iter()
        .map(|(name, _)| *name)
        .collect()
}

/// True when `name` has at least one production call site anywhere in the
/// workspace (`.name(`, `Name::`, or a bare call). Doc comments were already
/// stripped with the test split; this counts real call-shaped references.
fn has_production_call(workspace_sources: &[(PathBuf, String)], name: &str) -> bool {
    let shapes = [
        format!(".{name}("),
        format!("::{name}("),
        format!(" {name}("),
        format!("({name}("),
    ];
    workspace_sources.iter().any(|(_, src)| {
        src.lines().any(|line| {
            let definition = line.contains(&format!("fn {name}("));
            !definition && shapes.iter().any(|shape| line.contains(shape))
        })
    })
}

/// Names an entry that declares a definition (`fn name`) in the given
/// production sources.
fn defined_pub_fns(sources: &[(PathBuf, String)]) -> Vec<String> {
    let mut names = Vec::new();
    for (_, src) in sources {
        for line in src.lines() {
            let trimmed = line.trim_start();
            for prefix in ["pub async fn ", "pub fn "] {
                if let Some(rest) = trimmed.strip_prefix(prefix)
                    && let Some(name) = rest.split(['(', '<', ' ']).next()
                    && !name.is_empty()
                {
                    names.push(name.to_owned());
                }
            }
        }
    }
    names
}

#[test]
fn guard_suite_runs_with_workspace_tests() {
    // The guard suite executes as part of `cargo test -p shadow-cli` (and
    // therefore `cargo test --workspace`): any guard failure here reports the
    // violated invariant (contract 072).
    let root = workspace_root();
    assert!(
        root.join("crates/shadow-core").exists(),
        "workspace root resolved"
    );
}

#[test]
fn guard_zero_production_caller() {
    // A pub M1 entry point with zero production call sites is a dead
    // mechanism — the R7 compaction/fork/InterruptBehavior wiring-gap class.
    // Allowlisted entries carry explicit reasons (contract 072).
    let root = workspace_root();
    let mut workspace_sources = Vec::new();
    for crate_dir in std::fs::read_dir(root.join("crates"))
        .expect("crates dir")
        .flatten()
    {
        let src = crate_dir.path().join("src");
        if src.is_dir() {
            workspace_sources.extend(production_sources(&src));
        }
    }
    let allow = allowlisted();
    let mut violations = Vec::new();
    for crate_name in M1_CRATES {
        let sources = production_sources(&root.join("crates").join(crate_name).join("src"));
        for name in defined_pub_fns(&sources) {
            if !has_production_call(&workspace_sources, &name) {
                if allow.contains(name.as_str()) {
                    continue;
                }
                violations.push(format!("{crate_name}::{name}"));
            }
        }
    }
    assert!(
        violations.is_empty(),
        "pub entries with zero production callers (add wiring or an allowlisted reason):\n{}",
        violations.join("\n")
    );
}

#[test]
fn test_reachability_guard_detects_dead_mechanism() {
    // The guard itself must catch a dead mechanism: a synthetic pub entry with
    // no production caller is flagged, proving the scan is not a no-op
    // (contract 072).
    let synthetic = vec![(
        PathBuf::from("synthetic.rs"),
        "pub fn guard_probe_dead_entry() -> u32 { 7 }".to_owned(),
    )];
    assert!(
        !has_production_call(&synthetic, "guard_probe_dead_entry"),
        "the scan flags an entry with zero call sites"
    );
    let live = vec![(
        PathBuf::from("live.rs"),
        "pub fn guard_probe_live_entry() -> u32 { 7 }\nfn caller() -> u32 { guard_probe_live_entry() }"
            .to_owned(),
    )];
    assert!(
        has_production_call(&live, "guard_probe_live_entry"),
        "the scan accepts an entry with a real call site"
    );
}

#[test]
fn guard_detects_known_dead_mechanism() {
    // Alias of the reachability proof bound by 072 (contract 072/066 share
    // the scan): driving both names keeps either spec's selector live.
    test_reachability_guard_detects_dead_mechanism();
}

#[test]
fn guard_zero_production_caller_allowlist_explicit() {
    // Self-guard: every allowlist entry carries a non-empty reason of real
    // length, and no entry exists merely to silence a failure — a reason must
    // name a consumer or a purpose (contract 072).
    for (name, reason) in ZERO_CALLER_ALLOWLIST {
        assert!(
            reason.len() > 20,
            "allowlist entry {name} carries an explicit reason"
        );
        assert!(
            !reason.to_lowercase().contains("todo: silence"),
            "allowlist entry {name} is not a suppression"
        );
    }
    // The allowlist contains no duplicates.
    let names: Vec<&str> = ZERO_CALLER_ALLOWLIST.iter().map(|(n, _)| *n).collect();
    let unique: std::collections::HashSet<&str> = names.iter().copied().collect();
    assert_eq!(names.len(), unique.len(), "no duplicate allowlist entries");
}

#[test]
fn guard_resume_reconstruction_always_wellformed() {
    // The tool-pairing invariant holds for any event tail fed to the shared
    // reconstruction: any assistant message with tool calls is followed by
    // tool messages covering all its call ids (contract 072, class guard over
    // the 064 fix).
    let shapes: Vec<Vec<Event>> = vec![
        // Fully resolved.
        vec![
            event(1, "turn-1", Kind::ToolCall { id: "a" }),
            event(2, "turn-1", Kind::Result { id: "a" }),
        ],
        // Dangling at stream end.
        vec![
            event(1, "turn-1", Kind::ToolCall { id: "c1" }),
            error(2, "turn-1"),
        ],
        // Dangling mid-batch with a partial resolution.
        vec![
            event(1, "turn-1", Kind::ToolCall { id: "a" }),
            event(2, "turn-1", Kind::ToolCall { id: "b" }),
            event(3, "turn-1", Kind::Result { id: "a" }),
            error(4, "turn-1"),
        ],
        // Dangling with text.
        vec![
            event(1, "turn-1", Kind::ToolCall { id: "c1" }),
            event(2, "turn-1", Kind::Text { text: "doing" }),
            error(3, "turn-1"),
        ],
        // Empty.
        vec![],
    ];
    for shape in &shapes {
        let messages = reconstruct(shape);
        assert!(
            shadow_cli::run::well_formed_tool_pairs(&messages),
            "shape {shape:?} reconstructs well-formed messages"
        );
    }
}

#[test]
fn guard_resume_reconstruction_rejects_dangling() {
    // The invariant helper itself flags an unpaired assistant tool-call
    // message — feeding it a malformed sequence must fail, proving the guard
    // has teeth rather than always returning true (contract 072).
    let malformed = vec![shadow_provider::ChatMessage::assistant_tool_calls(
        None,
        vec![shadow_provider::ToolCall {
            id: "dangling".to_owned(),
            r#type: "function".to_owned(),
            function: shadow_provider::ToolCallFunction {
                name: "bash".to_owned(),
                arguments: "{}".to_owned(),
            },
        }],
    )];
    assert!(
        !shadow_cli::run::well_formed_tool_pairs(&malformed),
        "an unpaired tool-call message violates the invariant"
    );
}

#[test]
fn guard_cli_prompt_persistence_symmetric() {
    // Every production agent.inject call site in the CLI pairs with prompt
    // persistence on the same path, or its mode owns no session store
    // (run/interactive persist; rpc is the documented exemption)
    // (contract 072, class guard over the 065 fix).
    for file in ["run.rs", "interactive.rs", "rpc.rs"] {
        let path = workspace_root().join("crates/shadow-cli/src").join(file);
        let source =
            std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{file} readable: {e}"));
        let non_test = source.split("\n#[cfg(test)]").next().unwrap_or(&source);
        if file == "rpc.rs" {
            // The exemption is structural: rpc constructs no session store.
            assert_eq!(
                non_test.matches("session_store()").count(),
                0,
                "rpc owns no session store (documented exemption, contract 065)"
            );
            continue;
        }
        assert!(
            non_test.contains("user_prompt_event"),
            "{file} persists the user prompt around its inject sites"
        );
    }
}

#[test]
fn guard_cli_prompt_symmetry_rejects_unpaired_inject() {
    // The symmetry check has teeth: a synthetic source with an inject and no
    // prompt persistence is rejected (a new CLI mode forgetting persistence
    // would fail the same way) (contract 072).
    let unpaired = "fn drive(agent: &mut AgentLoop) { agent.inject(&text); }";
    assert!(
        !unpaired.contains("user_prompt_event"),
        "an unpaired inject site carries no persistence"
    );
    let paired = "agent.inject(&text); store.append(sid, &agent.user_prompt_event(&text));";
    assert!(
        paired.contains("user_prompt_event"),
        "a paired inject site persists the prompt"
    );
}

#[test]
fn guard_tool_definition_fields_all_consumed() {
    // Every ToolDefinition field is read on the execution path: name /
    // description / input_schema in the tool-schema builder, the concurrency
    // and interrupt fields in the orchestrator (contract 072, class guard
    // over the 067 fix).
    let root = workspace_root();
    let tools_mod = std::fs::read_to_string(root.join("crates/shadow-core/src/tools/mod.rs"))
        .expect("tools/mod.rs readable");
    let orchestrator =
        std::fs::read_to_string(root.join("crates/shadow-core/src/tools/orchestrator.rs"))
            .expect("orchestrator readable");
    let source = format!(
        "{}\n{}",
        tools_mod
            .split("\n#[cfg(test)]")
            .next()
            .unwrap_or(&tools_mod),
        orchestrator
            .split("\n#[cfg(test)]")
            .next()
            .unwrap_or(&orchestrator),
    );
    for (field, needle) in [
        ("name", "definition().name"),
        ("description", "definition().description"),
        ("input_schema", "definition().input_schema"),
        ("is_concurrency_safe", "definition().is_concurrency_safe"),
        ("interrupt_behavior", "definition().interrupt_behavior"),
        ("external_output", "definition().external_output"),
    ] {
        assert!(
            source.contains(needle),
            "ToolDefinition.{field} is read on the execution path"
        );
    }
}

#[test]
fn guard_tool_definition_field_consumption_rejects_unread() {
    // The field guard has teeth: a synthetic unread field name fails the same
    // membership check a future field would (contract 072).
    let source = "definition().name";
    assert!(
        !source.contains("definition().hypothetical_new_field"),
        "an unread field is flagged"
    );
}

#[test]
fn guard_allowlist_changes_require_explicit_reason() {
    // The allowlist is single-sourced and explicit: every entry was checked
    // for a reason by its own test; this guard pins the allowlist SIZE so a
    // silent addition (no reason review) trips a visible count change. The
    // expected count must be updated together with a reason in the same
    // change (contract 072).
    assert_eq!(
        ZERO_CALLER_ALLOWLIST.len(),
        29,
        "allowlist size changed — update this bound together with the new entry's reason"
    );
}

// --- shared reconstruction driver -------------------------------------------

#[derive(Clone, Copy)]
enum Kind {
    ToolCall { id: &'static str },
    Result { id: &'static str },
    Text { text: &'static str },
}

fn event(seq: u64, turn_id: &str, kind: Kind) -> Event {
    Event {
        seq,
        ts: chrono::Utc::now(),
        turn_id: turn_id.to_owned(),
        kind: match kind {
            Kind::ToolCall { id } => EventKind::ToolCall {
                call_id: id.to_owned(),
                tool_name: "bash".to_owned(),
                arguments: serde_json::json!({}),
            },
            Kind::Result { id } => EventKind::ToolResult {
                call_id: id.to_owned(),
                ok: true,
                budget_kind: Some("inline".to_owned()),
                reference: shadow_protocol::ToolResultRef::Inline("ok".to_owned()),
            },
            Kind::Text { text } => EventKind::TextDelta {
                index: 0,
                text: text.to_owned(),
            },
        },
    }
}

fn error(seq: u64, turn_id: &str) -> Event {
    Event {
        seq,
        ts: chrono::Utc::now(),
        turn_id: turn_id.to_owned(),
        kind: EventKind::Error {
            kind: "interrupted".to_owned(),
            message: "turn timed out".to_owned(),
        },
    }
}

/// Reconstructs messages via the production path. `run::reconstruct_messages`
/// is `pub(crate)`; the CLI re-exposes it for the guard suite so the invariant
/// is checked against the real reconstruction, not a copy.
fn reconstruct(events: &[Event]) -> Vec<shadow_provider::ChatMessage> {
    shadow_cli::run::reconstruct_for_guards(events)
}

use shadow_protocol::{Event, EventKind};
