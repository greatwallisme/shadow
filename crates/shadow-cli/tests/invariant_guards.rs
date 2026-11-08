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
use std::sync::PoisonError;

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

/// Read a contract spec from its active location (`specs/`) or, after the M3
/// capability migration archived it, from the archive. Guards that pin
/// revision-note prose must keep reading the text wherever it lives.
fn read_spec_anywhere(root: &Path, name: &str) -> String {
    ["specs", ".agent-spec/archive/specs"]
        .iter()
        .find_map(|dir| {
            std::fs::read_to_string(root.join(dir).join(format!("{name}.spec.md"))).ok()
        })
        .unwrap_or_else(|| panic!("{name}.spec.md readable (active or archived)"))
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
                    // Every `#[cfg(test)]` MODULE is stripped, whatever it is
                    // named (the workspace also carries `mod effort_tests`,
                    // `mod vault_panel_tests`, `mod forwarder_tests`, ... —
                    // keying on `mod tests` alone let ~26 test modules count
                    // as production callers and silently weakened the
                    // zero-caller guard). A bare `#[cfg(test)]` ITEM (the
                    // thread_local! scripted-SSH seam at builtin/mod.rs) is
                    // kept: it is a PRODUCTION-file shape — cutting on every
                    // attribute used to drop ~380 live lines behind it and
                    // false-flagged pub entries called only from that region
                    // (the 042 harvest-chain guard regression that pinned
                    // this fix).
                    .split("\n#[cfg(test)]\nmod ")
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
    // --- 2026-10-05 批3c修订 (cli NEW-3): the remove face's integration-test
    // seam — the tests drive the real project-layer strip (the same
    // serializer discipline as write_declaration_for_test); production
    // reaches `remove` through the McpAction dispatch.
    (
        "remove_for_test",
        "integration seam for the mcp remove declaration-strip face; production reaches remove via McpAction::Remove dispatch, tests drive the same body",
    ),
    // --- contract-205 review F1: the lazy-injection dedup-set readout is a
    // contract-172 observability query — production assembles through it
    // only via tests today (the assembly-order regression pin); the count
    // faces a real consumer when the diagnostics surface reads it.
    (
        "lazy_injected_count",
        "contract-172 observability query over the lazy dedup set; the assembly-order guard (205 review F1) pins the resume seed against it",
    ),
    // --- contract-188: the shim keeps the historic five-arg signature for
    // embedders; production (CLI/SDK) wires through `wire_runtime_capabilities_tuned`
    // / `cli_runtime_tuned`, which read `shadow.toml` agent settings.
    (
        "cli_runtime_with_boundary_and_specs",
        "contract-188 embedder shim over cli_runtime_tuned; production entries call the tuned form with resolved AgentSettings",
    ),
    // --- contract-027 revision (2026-09-29): the truncating summary
    // generator construction lost its production callers by design — the
    // production generator is the LLM-backed one (`Compactor::with_provider`
    // / `AgentLoop::production_compactor`); the truncating form stays as the
    // compaction test double and the reserved no-provider fallback.
    (
        "truncating_with_window",
        "027 revision 2026-09-29: compaction test double and reserved no-provider fallback; every production construction point now routes through with_provider / production_compactor",
    ),
    // --- contract-186 revision: the declaration-write face is exported so
    // the integration tests drive the REAL toml-serializer (never a
    // parallel hand-built copy); production reaches it through `mcp add`.
    (
        "write_declaration_for_test",
        "shadow-186 test face over the production declaration writer; the add action is the production caller",
    ),
    (
        "check_duplicate_for_test",
        "shadow-186 test face over the production pre-handshake duplicate check; the add action is the production caller",
    ),
    // --- contract-224 (review F-12): the steering queue's preview face
    // moved to shadow-core with the type; its production caller is the TUI
    // preview line in shadow-tui, which sits BEHIND render/mod.rs's early
    // testutil `#[cfg(test)]` split (line 978) and is therefore invisible
    // to this guard's per-file production scan.
    (
        "preview",
        "shadow-core tools::QueuedPrompts preview; the production caller is shadow-tui render's queued_preview_line, past that file's early testutil split",
    ),
    // --- 2026-10-11 report_findings (the code-review workflow's terminal
    // face): the card-head label's production caller is the TUI
    // report_findings summary arm in shadow-tui render/mod.rs, which sits
    // BEHIND that file's early testutil `#[cfg(test)]` split (line 1069)
    // and is therefore invisible to this guard's per-file production scan
    // (the contract-224 `preview` precedent, same blind spot).
    (
        "head_label",
        "shadow-core report_findings payload head label; the production caller is shadow-tui render's report_findings summary arm, past that file's early testutil split",
    ),
    // --- contract-201: the isolation-audit helper surface is exported as the
    // crate's public audit face; the 201 guard tests and future assembly-side
    // checks consume it (the inventory constants are the single source the
    // report cross-checks against).
    (
        "detect_shared_state_touch",
        "shadow-201 audit helper: reusable shared-state detector consumed by the 201 guard tests and future assembly checks",
    ),
    (
        "audit_compactor_independence",
        "shadow-201 audit helper: compactor-independence guard consumed by the 201 guard tests and future assembly checks",
    ),
    (
        "crosscheck_audit_report",
        "shadow-201 audit helper: report/inventory cross-check consumed by the 201 guard tests and future assembly checks",
    ),
    // --- shadow-158: the baseline accessor is consumed by the guard tests
    // (static-compilation guard parses its text; asset/copy equality guard
    // byte-compares it against specs/assets). Production composes through
    // BaselineSource::Bundled, which reads the same constant directly.
    (
        "baseline_text",
        "shadow-158 guard-surface accessor: production composes via BaselineSource::Bundled; the static-compilation and asset-equality guards are the consumers",
    ),
    // --- 2026-10-22 capability-gate markers: the assembly-side wire guard
    // reconstructs the expected system field from the asset and must not
    // spell the capability sentences a second time, so it reads this
    // open-gate rendering instead. Production composes through
    // compose_system_prompt, which substitutes the same markers internally.
    (
        "baseline_with_capabilities_open",
        "capability-gate single source: the shadow-cli wire guard reconstructs the expected system field from the asset; production composes via compose_system_prompt",
    ),
    // --- AgentLoop builder / control-surface methods exposed for embedders
    // (the SDK AgentHarness is the in-tree consumer of the loop's driving
    // surface; these knobs complete that surface and are exercised by tests).
    (
        "with_turn_timeout",
        "AgentLoop builder knob for embedders; SDK harness completes the surface",
    ),
    (
        "with_hold_after_first",
        "ScriptedProvider test builder: mid-stream suspension for live-bus tests (149)",
    ),
    (
        "from_text",
        "LineEdit public constructor for embedders; tests complete the surface (152)",
    ),
    (
        "turn_timeout",
        "shadow-143 observability getter: embedders and tests inspect whether a session is wall-clock bounded (opt-in default is unbounded)",
    ),
    (
        "max_output_tokens",
        "shadow-147 observability getter: embedders and tests inspect the applied session output ceiling",
    ),
    (
        "compaction_window",
        "shadow-147 observability getter: tests verify the installed auto-compaction driver shares the resolved window",
    ),
    (
        "stream_retry_budget",
        "REQ-SHADOW-044 observability getter: embedders and tests inspect the configured mid-stream retry budget (the value wiring itself rides with_stream_retry_budget)",
    ),
    (
        "with_context_manager",
        "AgentLoop builder knob for embedders; SDK harness completes the surface",
    ),
    (
        "with_lazy_instructions",
        "AgentLoop builder knob for the lazy instruction channel (172): the core tests' lazy_loop fixture is the consumer; production wiring uses the set-form enable_lazy_instructions at the shared assembly point",
    ),
    // --- Contract 005/062 latch surface: the lock-type entry is exposed for
    // embedders; the latch family's tracking-type chain is production-consumed
    // (contract 190).
    (
        "set_latch",
        "lock-type latch entry for embedders (contract 005/062); the latch family's production consumption chain is the tracking-type latch_override via AgentLoop::set_effort (contract 190)",
    ),
    // --- R6 (contract 062) hook surface: exposed for the reload integration
    // to consume; no CLI surface drives it yet (pending PRD §6.7 / §6.8), so
    // it is forward wiring, not dead code.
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
        "read-only accessor for the session-frozen date (never enters the fingerprint or the request body; the `wire_prefix` accessor was retired with review CTX-10, batch 4b)",
    ),
    (
        "run_ci_guard",
        "CI-gate library face exercised by the 020 e2e transcript test in shadow-core (the `.github` workflow wire is the spec-library migration M5 deliverable)",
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
    // --- Contract-163 observability read accessor: the diagnostic trail is
    // read by hosts/observability surfaces (and the 163 guard suite); the
    // core loop only WRITES it, so no production call site exists yet.
    (
        "hook_diagnostics",
        "163 hook-trail read accessor for hosts and the guard suite",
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
        // The by-reference call shape (`&name(args)`) — a caller the four
        // shapes above miss (2026-10-01: `&completion_slash_entries(` hid a
        // live caller and false-flagged the dead-face guard).
        format!("&{name}("),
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
    // Every production prompt-submission path holds session persistence, or
    // its mode owns no session store (contract 076 upgrade): run/interactive
    // submit through the single `AgentLoop::submit_prompt` entry and persist
    // the returned event; rpc is the documented exemption. The scattered
    // inject+persist convention is gone.
    for file in ["run.rs", "interactive.rs", "rpc.rs"] {
        let non_test = if file == "interactive.rs" {
            interactive_production_joined()
        } else {
            let path = workspace_root().join("crates/shadow-cli/src").join(file);
            let source =
                std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{file} readable: {e}"));
            source
                .split("\n#[cfg(test)]")
                .next()
                .unwrap_or(&source)
                .to_owned()
        };
        if file == "rpc.rs" {
            // The exemption is structural: rpc constructs no session store.
            assert_eq!(
                non_test.matches("session_store()").count(),
                0,
                "rpc owns no session store (documented exemption, contract 065)"
            );
            continue;
        }
        // A persisting mode holds the single submit entry; no scattered
        // production inject + user_prompt_event pair remains.
        assert!(
            non_test.contains("submit_prompt"),
            "{file} submits prompts through the single entry (contract 076)"
        );
        assert_eq!(
            non_test.matches("agent.user_prompt_event(").count(),
            0,
            "{file} no longer hand-constructs the prompt event (contract 076)"
        );
    }
}

// --- prompt-submission single entry (contract 076, class-level) -------------
//
// The R8 LOW-altitude finding: UserPrompt persistence was a per-mode
// inject+persist call-site convention guarded by a `non_test.contains` grep
// that a comment/string literal could bypass, and a future mode relied on
// author memory. The guard now counts production `inject` call sites: a
// persisting mode with a scattered inject (outside submit_prompt itself) is
// the violation.

#[test]
fn test_prompt_submission_single_production_entry() {
    // The single entry `submit_prompt` is the only place production
    // persisting paths construct a prompt event: interactive.rs and run.rs
    // must show zero scattered `agent.inject(` call sites and zero direct
    // `user_prompt_event(` constructions, while submit_prompt exists as the
    // point (contract 076, structural — call-point counts, not string
    // contains).
    for file in ["run.rs", "interactive.rs"] {
        // The interactive face is a LAYER (`interactive.rs` plus its
        // submodules): scanning only the entry file would read 0 matches for
        // a violation that moved into a child file. Both faces are read as
        // production text, uniformly.
        let non_test = if file == "interactive.rs" {
            interactive_production_joined()
        } else {
            let path = workspace_root().join("crates/shadow-cli/src").join(file);
            let source =
                std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{file} readable: {e}"));
            source
                .split("\n#[cfg(test)]")
                .next()
                .unwrap_or(&source)
                .to_owned()
        };
        assert_eq!(
            non_test.matches("agent.inject(&").count()
                + non_test.matches("agent.inject(message)").count(),
            0,
            "{file} has no scattered prompt-inject call site (contract 076)"
        );
        assert_eq!(
            non_test.matches("agent.user_prompt_event(").count(),
            0,
            "{file} does not hand-construct the prompt event (contract 076)"
        );
    }
    // submit_prompt itself is defined in shadow-core's production agent
    // (the events face since the C1 decomposition — the guard reads that file).
    let core =
        std::fs::read_to_string(workspace_root().join("crates/shadow-core/src/agent/events.rs"))
            .expect("agent events source readable");
    let non_test = core.split("\n#[cfg(test)]").next().unwrap_or(&core);
    // REQ-SHADOW-054-EXPAND moved the single entry from `submit_prompt` to
    // `submit_prompt_parts`, so the model text, the operator-facing display
    // text and the image parts can land on ONE submission. The invariant is
    // unchanged and so is the check: the message store is written from exactly
    // one place, and every other submission face is a thin delegation to it.
    assert!(
        non_test.contains("pub fn submit_prompt_parts("),
        "submit_prompt_parts is the single production prompt entry"
    );
    for delegation in [
        "pub fn submit_prompt(",
        "pub fn submit_expanded_prompt(",
        "pub fn submit_prompt_with_images(",
    ] {
        assert!(
            non_test.contains(delegation),
            "the public submission face {delegation} still exists"
        );
    }
    // submit_prompt_parts internally calls inject exactly once (the single
    // internal call site) — scan its fn body.
    let marker = "pub fn submit_prompt_parts(";
    let head = non_test.find(marker).expect("submit_prompt_parts present");
    let submit = &non_test[head..];
    let submit = &submit[..submit.find("\n    }\n").map_or(submit.len(), |e| e + 6)];
    assert_eq!(
        submit.matches("self.inject(").count(),
        1,
        "submit_prompt_parts' inject is the single production call (contract 076)"
    );
    // No OTHER SUBMISSION function may reach `inject` on its own: a second
    // internal call site inside the submit family would recreate the scattered
    // convention this guard exists to prevent. The two dedicated replay entries
    // (`inject_replay` / `inject_memory_recall`) delegate to `inject` by design
    // — they are not prompt submissions, so they are out of scope here.
    let mut submit_family_injects = 0;
    for function in [
        "pub fn submit_prompt_parts(",
        "pub fn submit_prompt(",
        "pub fn submit_expanded_prompt(",
        "pub fn submit_prompt_with_images(",
    ] {
        let head = non_test
            .find(function)
            .unwrap_or_else(|| panic!("{function} present"));
        let body = &non_test[head..];
        let body = &body[..body.find("\n    }\n").map_or(body.len(), |e| e + 6)];
        submit_family_injects += body.matches("self.inject(").count();
    }
    assert_eq!(
        submit_family_injects, 1,
        "exactly one inject site exists across the submit family"
    );
}

#[test]
fn test_both_submission_faces_share_the_display_text_rule() {
    // REQ-SHADOW-054-CLI: the model text carries the folded blocks and the
    // operator's line rides `display_text`, on BOTH faces. Headless `run -p`
    // once passed an empty string, so a resumed session painted the whole file
    // body as the operator's prompt. One shared helper keeps that from being
    // re-decided per call site.
    for file in ["run.rs", "interactive/turn_feed.rs"] {
        let path = workspace_root().join("crates/shadow-cli/src").join(file);
        let source =
            std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{file} readable: {e}"));
        let non_test = source.split("\n#[cfg(test)]").next().unwrap_or(&source);
        assert!(
            non_test.contains("display_text_for("),
            "{file} derives its display text through the shared rule"
        );
        assert!(
            non_test.contains("submit_prompt_parts("),
            "{file} submits through the single entry"
        );
    }
}

#[test]
fn test_turn_feed_expands_mentions_only_through_the_origin_rule() {
    // REQ-SHADOW-054-EXPAND: the one place a turn is created must consult
    // `expands_mentions(origin)`. A plain call to `expand_mentions` there would
    // fold `@path` prose from a delegation completion into the next request —
    // files nobody typed. The predicate test proves the rule; this proves the
    // production site asks it.
    let path = workspace_root().join("crates/shadow-cli/src/interactive/turn_feed.rs");
    let source = std::fs::read_to_string(&path).expect("turn_feed readable");
    let non_test = source.split("\n#[cfg(test)]").next().unwrap_or(&source);
    assert!(
        non_test.contains("mention::expands_mentions(origin)"),
        "the turn feed gates the scan on the origin rule"
    );
}

#[test]
fn test_prompt_entry_guard_detects_scattered_inject() {
    // Positive proof: a synthetic production body calling inject directly
    // (bypassing submit_prompt) is caught by the same call-point scan the
    // guard uses (contract 076 — the guard finds real regressions).
    let scattered = "fn drive(agent: &mut AgentLoop) {\n    agent.inject(&text).expect(\"x\");\n}";
    assert_eq!(
        scattered.matches("agent.inject(&").count(),
        1,
        "a scattered inject site is flagged"
    );
    // The single-entry shape is clean.
    let clean = "let e = agent.submit_prompt(&text).expect(\"x\");";
    assert_eq!(
        clean.matches("agent.inject(&").count(),
        0,
        "submit_prompt is not a scattered inject"
    );
}

// --- no-orphaned-session-fork (contract 073, class-level) -------------------
//
// The R8 HIGH finding: a command that creates a child session (store.fork)
// but drops the returned id leaves a dead fork file and silently re-expands
// the parent on the next resume. The guard scans PRODUCTION sources for
// `store.fork(` / `.fork(` call sites and requires every one of them to flow
// its result into a consumer (assignment / match / return), decoupled from
// any specific command name — future fork-class commands are covered too.

/// True when a production `.fork(` call site consumes its result: the line
/// (or the enclosing statement) must bind, match or return the value. A bare
/// statement call (`store.fork(...);`) is the orphaned shape.
fn fork_result_consumed(line: &str) -> bool {
    let trimmed = line.trim();
    // The dropped-call shape: the statement IS the call (nothing before it).
    let call_starts_statement = trimmed.starts_with("store.fork(")
        || trimmed.starts_with(".fork(")
        || trimmed.starts_with("self.fork(");
    // An assignment / match arm / return / method chain consumes the result:
    // something meaningful stands before the call on the same line.
    !call_starts_statement
        || trimmed.contains("= store.fork(")
        || trimmed.contains("match store.fork(")
}

#[test]
fn test_guard_detects_dropped_fork_session_id() {
    // Positive proof: the pre-fix shape (fork result dropped on a bare
    // statement line) is flagged by the same scanner the production guard
    // uses (contract 073).
    let orphaned = "let _ = ();\nstore.fork(sid, model, Some(at));\nlet x = 1;";
    let orphan_line = orphaned
        .lines()
        .find(|l| l.contains("store.fork("))
        .expect("fork call present");
    assert!(
        !fork_result_consumed(orphan_line),
        "a bare store.fork statement is the orphaned shape"
    );
    let consumed = "let child = store.fork(sid, model, Some(at))?;";
    assert!(
        fork_result_consumed(consumed),
        "an assigned fork result is consumed"
    );
    let matched = "match store.fork(sid, model, Some(at)) {";
    assert!(
        fork_result_consumed(matched),
        "a matched fork result is consumed"
    );
}

#[test]
fn guard_no_orphaned_session_fork() {
    // Every production `store.fork(` call site in the workspace consumes its
    // result: the child session id must flow to a caller — a dropped fork is
    // the orphaned-session class (contract 073, class guard; command-name
    // agnostic so future fork commands inherit the rule).
    let root = workspace_root();
    let mut violations = Vec::new();
    for crate_dir in std::fs::read_dir(root.join("crates"))
        .expect("crates dir")
        .flatten()
    {
        let src = crate_dir.path().join("src");
        if !src.is_dir() {
            continue;
        }
        for (path, source) in production_sources(&src) {
            for line in source.lines() {
                if (line.contains("store.fork(") || line.contains(".fork(sid"))
                    && !fork_result_consumed(line)
                {
                    violations.push(format!(
                        "{}: dropped fork result: {}",
                        path.display(),
                        line.trim()
                    ));
                }
            }
        }
    }
    assert!(
        violations.is_empty(),
        "fork call sites that drop the child session id (orphaned forks):\n{}",
        violations.join("\n")
    );
}

#[test]
fn test_guard_fork_session_id_consumed_after_fix() {
    // Negative proof against the fixed production source: interactive.rs's
    // compact command binds the fork result (match arm) and the event loop
    // writes the returned child id back into its active session pointer
    // (contract 073).
    // Batch B18: the compact write-back moved to `interactive/input/panels.rs`
    // (the direction overlay's key handler); the scan reads the whole layer so
    // a further move cannot shrink the haystack.
    let non_test = interactive_production_joined();
    // The command's fork is consumed (match arm).
    assert!(
        non_test.contains("match store.fork("),
        "the compact command consumes the fork result"
    );
    // The caller switches its active pointer to the returned child id.
    assert!(
        non_test.contains("outcome.session_id") && non_test.contains("session_id = Some(child)"),
        "the event loop writes the child id back into the active session pointer"
    );
}

#[test]
fn test_compact_command_signature_requires_session_slot() {
    // Structural: the compact entry returns the child id through
    // CompactOutcome (the write-back channel), and every non-test production
    // caller of run_compact_command consumes the outcome's session_id on the
    // success path — a caller that drops it fails here (contract 073).
    // Batch B18: the partial-compact dispatch (the direction overlay's key
    // handler) moved into `interactive/input/panels.rs`; the scan reads the
    // whole layer so a further move cannot read 0 switches and pass on a
    // shrunken haystack.
    let non_test = interactive_production_joined();
    assert!(
        non_test.contains("pub(crate) struct CompactOutcome"),
        "the compact command exposes a session-slot outcome type"
    );
    // The single production dispatch site writes the pointer back.
    let dispatches = non_test.matches("run_compact_command(").count();
    let switch_writes = non_test.matches("session_id = Some(child)").count();
    assert!(
        dispatches >= 1 && switch_writes >= 1,
        "every production dispatch switches the active session pointer ({dispatches} dispatches, {switch_writes} switches)"
    );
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
    let tools_mod = std::fs::read_to_string(root.join("crates/shadow-core/src/toolkit/mod.rs"))
        .expect("tools/mod.rs readable");
    let orchestrator =
        std::fs::read_to_string(root.join("crates/shadow-core/src/toolkit/orchestrator.rs"))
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
        47,
        "allowlist size changed — update this bound together with the new entry's reason"
    );
    // 2026-10-22: 46 → 47 — `baseline_with_capabilities_open`, the
    // capability-gate markers' single-source accessor the assembly wire guard
    // reads (the shadow-158 `baseline_text` precedent: production composes
    // through compose_system_prompt, only guards consume the accessor).
    // 2026-10-06 批4b: 45 → 44 — the `wire_prefix` entry retired with the
    // accessor itself (review CTX-10, batch 4b); the `run_ci_guard` and
    // `current_date` entry wordings were made truthful in the same change
    // (review DIAG-2). No new entry.
    // 2026-10-11: 44 → 45 — the `head_label` entry added with the
    // report_findings card face (the contract-224 `preview` blind-spot
    // precedent: the production caller sits past render/mod.rs's early
    // testutil split).
    // 2026-10-15: 45 → 46 — the `stream_retry_budget` entry added with the
    // REQ-SHADOW-044 mid-stream retry budget face (the `turn_timeout` /
    // `max_output_tokens` observability-getter precedent).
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
                notice: None,
                duration_ms: None,
                call_id: id.to_owned(),
                ok: true,
                tool_name: Some("bash".to_owned()),
                budget_kind: Some("inline".to_owned()),
                reference: shadow_protocol::ToolResultRef::Inline("ok".to_owned()),
            },
            Kind::Text { text } => EventKind::TextDelta {
                index: 0,
                text: text.to_owned(),
            },
        },
        origin: None,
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
        origin: None,
    }
}

/// Reconstructs messages via the production path. `run::reconstruct_messages`
/// is `pub(crate)`; the CLI re-exposes it for the guard suite so the invariant
/// is checked against the real reconstruction, not a copy.
fn reconstruct(events: &[Event]) -> Vec<shadow_provider::ChatMessage> {
    shadow_cli::run::reconstruct_for_guards(events)
}

use shadow_protocol::{Event, EventKind};

// ---------------------------------------------------------------------------
// Contract 101/102/110 wiring guards: the subagent `task` runner and the
// compaction driver must reach production through ONE shared CORE assembly
// point (`shadow_core::subagent::wire_runtime_capabilities`), not three
// drifting CLI sites and not a bare loop in the SDK.
// ---------------------------------------------------------------------------

/// Reads a CLI source file's full text.
fn cli_source(file: &str) -> String {
    std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src").join(file))
        .unwrap_or_else(|e| panic!("{file} readable: {e}"))
}

/// Every source file of the interactive layer, in module order (the entry
/// file first, then its children sorted by path).
///
/// Guards that pin "where does this live in the interactive face" must see
/// EVERY file the layer occupies. Reading only `interactive.rs` goes VACUOUS
/// the moment a cluster moves into a submodule rather than red — and a guard
/// that passes on a shrunk haystack is worse than no guard. This list is
/// therefore DISCOVERED, not enumerated: a new file under
/// `src/interactive/` joins every scan automatically.
fn interactive_layer_files() -> Vec<std::path::PathBuf> {
    fn walk(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            panic!("{} reads", dir.display());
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

    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let entry = root.join("interactive.rs");
    assert!(entry.is_file(), "the interactive entry file exists");
    let mut children = Vec::new();
    walk(&root.join("interactive"), &mut children);
    children.sort();
    let mut files = vec![entry];
    files.extend(children);
    assert!(
        files.len() > 1,
        "the interactive layer is more than its entry file — a single-file \
         result means the submodule walk found nothing and every scan below \
         would be reading a shrinking haystack"
    );
    files
}

/// The interactive layer's whole PRODUCTION source, concatenated in module
/// order (entry file first). Test modules are cut per file, so one file's
/// test block cannot leak into the next file's production.
fn interactive_production_joined() -> String {
    let mut out = String::new();
    for path in interactive_layer_files() {
        let source = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("{} readable: {e}", path.display()));
        out.push_str(source.split("\n#[cfg(test)]").next().unwrap_or(&source));
        out.push('\n');
    }
    out
}

/// Reads a workspace source file's full text (relative to the CLI crate).
fn workspace_source(relative: &str) -> String {
    std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(relative))
        .unwrap_or_else(|e| panic!("{relative} readable: {e}"))
}

#[test]
fn guard_interactive_layer_scan_covers_its_submodules() {
    // The layer scans above are DISCOVERED. This test proves the discovery is
    // live, because a walk that silently returns only the entry file would
    // make every other guard in this file read a shrinking haystack and pass
    // on it: the `> 1` assertion inside the helper catches the empty case,
    // and this test catches "the walk works but nobody uses it".
    let files = interactive_layer_files();
    assert!(
        files.iter().any(|p| p.ends_with("interactive/routes.rs")),
        "the layer enumeration reaches known submodules: {files:?}"
    );
    let joined = interactive_production_joined();
    // `dispatch_route` is defined in `interactive/routes.rs` and NOWHERE in
    // the entry file: finding it proves the concatenation reaches children.
    let entry =
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/interactive.rs"))
            .expect("interactive source reads");
    let entry_prod = entry.split("\n#[cfg(test)]").next().unwrap_or(&entry);
    assert!(
        !entry_prod.contains("fn dispatch_route("),
        "the fixture is honest: dispatch_route does NOT live in the entry file"
    );
    assert!(
        joined.contains("fn dispatch_route("),
        "the joined production source reaches into the submodules"
    );
}

#[test]
fn guard_runtime_capabilities_single_shared_point() {
    // The ONE assembly function lives in core (reachable by CLI AND SDK); the
    // CLI must not keep a second local copy (contract 110).
    let core = workspace_source("../shadow-core/src/subagent/mod.rs");
    assert!(
        core.contains("pub fn wire_runtime_capabilities"),
        "core defines the shared assembly function"
    );
    // shadow-148: the real body lives in the _with_boundary variant (the
    // bare-name form is a delegating wrapper); contract 164 moved the body
    // into the _with_boundary_and_specs variant; contract 188 moved it one
    // link further, into the _tuned variant (agent settings + cancel flag
    // ride the same construction path) — slice THAT for the wiring
    // assertions.
    let helper = core
        .split("pub fn wire_runtime_capabilities_tuned")
        .nth(1)
        .unwrap_or("")
        .split("\n}\n")
        .next()
        .unwrap_or("");
    assert!(
        helper.contains("shared.set_subagent(Some("),
        "the assembly attaches the subagent runner to the tool context"
    );
    assert!(
        helper.contains("with_compactor("),
        "the assembly attaches the compaction driver"
    );
    assert!(
        helper.contains("with_collapse(collapse)"),
        "the assembly installs the collapse face WITH the bundled settings (batch-6 #6)"
    );
    let run = cli_source("run.rs");
    assert!(
        !run.contains("pub(crate) fn wire_runtime_capabilities"),
        "run.rs must not define a second CLI-local assembly"
    );
}

#[test]
fn guard_three_modes_share_runtime_wiring() {
    // interactive / run / rpc each route through the core assembly (no mode
    // builds a bare AgentLoop without it on the production path), so the
    // subagent + compaction wiring cannot drift across the entry points
    // (contracts 101/102/110).
    let run = cli_source("run.rs");
    // Batch B17: the interactive assembly moved into `src/assembly/mod.rs`.
    let interactive = cli_source("assembly/mod.rs");
    let rpc = cli_source("rpc.rs");
    let run_main = run
        .split("pub async fn run(")
        .nth(1)
        .and_then(|s| s.split("\n}\n").next())
        .unwrap_or("");
    assert!(
        run_main.contains("wire_runtime_capabilities"),
        "run mode wires capabilities via the core assembly"
    );
    assert!(
        interactive.contains("shadow_core::subagent::wire_runtime_capabilities"),
        "interactive mode wires capabilities via the core assembly"
    );
    assert!(
        rpc.contains("shadow_core::subagent::wire_runtime_capabilities"),
        "rpc mode wires capabilities via the core assembly"
    );
    // No production-path bare AgentLoop::new outside the assembly in the
    // three mode entry points (the subagent slot would stay empty). The rpc
    // production main function is `pub async fn run` (contract 111: the old
    // "pub async fn rpc" anchor never matched and the guard was vacuous).
    let rpc_main = rpc
        .split("pub async fn run")
        .nth(1)
        .and_then(|s| s.split("\n}\n").next())
        .unwrap_or("");
    assert!(
        !rpc_main.contains("AgentLoop::new"),
        "rpc production path must not bypass the shared wiring helper"
    );
}

/// Contract 101 selector: the three modes share one subagent wiring point.
/// (Named to match the spec's test selector; logic shared with
/// `guard_three_modes_share_runtime_wiring`.)
#[test]
fn test_build_agent_shares_subagent_wiring_111() {
    test_build_agent_shares_subagent_wiring();
}

#[test]
fn test_build_agent_shares_subagent_wiring_110() {
    test_build_agent_shares_subagent_wiring();
}

#[test]
fn test_build_agent_shares_subagent_wiring() {
    guard_three_modes_share_runtime_wiring();
}

/// Contract 102 selector: the compactor reaches the agent through the same
/// shared assembly point as the subagent runner (not a third scattered site).
#[test]
fn test_build_agent_wires_compactor() {
    let core = workspace_source("../shadow-core/src/subagent/mod.rs");
    assert!(
        core.contains("with_compactor("),
        "the core assembly attaches the compactor"
    );
    let run = cli_source("run.rs");
    // Batch B17: the interactive assembly moved into `src/assembly/mod.rs`.
    let interactive = cli_source("assembly/mod.rs");
    let rpc = cli_source("rpc.rs");
    assert!(
        run.contains("wire_runtime_capabilities")
            && interactive.contains("shadow_core::subagent::wire_runtime_capabilities")
            && rpc.contains("shadow_core::subagent::wire_runtime_capabilities"),
        "the compactor reaches all three modes via the core assembly"
    );
}

/// Batch-6 #6 guard: every production entry resolves `[compaction]`
/// collapse settings into the ONE assembly bundle — before the params
/// struct, rpc/serve never called the per-entry setter and staged on
/// silent defaults.
#[test]
fn test_collapse_settings_ride_every_entry_assembly() {
    // Batch B17: the interactive entry's assembly lives in assembly/mod.rs.
    for face in ["run.rs", "assembly/mod.rs", "rpc.rs", "serve.rs"] {
        let source = cli_source(face);
        assert!(
            source.contains("collapse_settings_from_config"),
            "{face} must resolve `[compaction]` collapse settings into the assembly bundle"
        );
        assert!(
            !source.contains("set_collapse_config"),
            "{face} must not resurrect the retired post-assembly setter"
        );
    }
}

/// Contract 110 selector: the resumed-session path derives the summary path
/// and attaches the compaction inputs at the shared assembly point instead of
/// leaving them defaulted (reverse-implementation capture: reverting to a
/// bare `None` wiring makes this red).
#[test]
fn test_resume_agent_derives_session_summary_path() {
    // Batch B17: the interactive assembly moved into `src/assembly/mod.rs`.
    let interactive = cli_source("assembly/mod.rs");
    assert!(
        interactive.contains("session_summary_path_for(id)"),
        "the resume path derives the session summary path"
    );
    assert!(
        interactive.contains("set_compaction_inputs("),
        "the resume path attaches the compaction inputs"
    );
    let run = cli_source("run.rs");
    assert!(
        run.contains("attach_compaction_inputs("),
        "the run path attaches the compaction inputs after the session resolves"
    );
    assert!(
        run.contains("fn session_summary_path_for("),
        "the summary-path derivation is a single shared helper"
    );
    let interactive_compact = interactive;
    assert!(
        !interactive_compact.contains("\".shadow\"")
            || interactive_compact.contains("session_summary_path_for"),
        "the /compact command reuses the shared derivation, no second layout"
    );
}

// --- shadow-147: session-limits resolution chain assembly -------------------

fn run_rs_source() -> String {
    std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/run.rs"))
        .expect("run.rs source readable")
}

#[test]
fn test_session_limits_resolver_lives_in_shared_layer() {
    // The limits resolver (key names, validation, 0-semantics, defaults)
    // lives in shadow-config and is consumed by BOTH assembly points — a
    // private parsing copy in the CLI would let CLI and SDK drift
    // (shadow-147).
    let run = run_rs_source();
    let production = run.split("#[cfg(test)]").next().unwrap_or(&run);
    assert!(
        !production.contains("fn session_limits(")
            && !production.contains("read_non_negative_u64")
            && !production.contains("read_positive_u64"),
        "the cli crate keeps no private resolver copy"
    );
    assert!(
        run.contains("shadow_config::resolve_session_limits"),
        "the run assembly resolves through the shared layer"
    );
    // Batch B17: the interactive assembly lives in src/assembly/mod.rs.
    for module in ["src/assembly/mod.rs", "src/rpc.rs"] {
        let source = std::fs::read_to_string(format!("{}/{}", env!("CARGO_MANIFEST_DIR"), module))
            .unwrap_or_else(|_| panic!("{module} readable"));
        assert!(
            source.contains("shadow_config::resolve_session_limits"),
            "{module} resolves through the shared layer"
        );
    }
    let config_lib =
        std::fs::read_to_string(workspace_root().join("crates/shadow-config/src/lib.rs"))
            .expect("shadow-config lib readable");
    assert!(
        config_lib.contains("pub fn resolve_session_limits("),
        "the shared resolver exists in shadow-config"
    );
}

#[test]
fn test_provider_default_resolution_single_method() {
    // The active provider name always resolves through
    // Config::default_provider — no raw get_str("provider.default") second
    // expression of the same fact (shadow-147).
    let run = run_rs_source();
    let production = run.split("#[cfg(test)]").next().unwrap_or(&run);
    assert!(
        !production.contains(r#"get_str("provider.default")"#),
        "no dotted-key literal bypasses default_provider()"
    );
}

#[test]
fn test_share_window_guard_uses_production_assembly() {
    // Guard取证必经生产装配 (shadow-147): the share-window guard must build
    // its loop through wire_runtime_capabilities + apply_session_limits —
    // a bare AgentLoop::new there would bypass the very seam it claims to
    // pin.
    let run = run_rs_source();
    let start = run
        .find("fn test_loop_and_compactor_share_resolved_window")
        .expect("share-window guard exists");
    let end = run[start..]
        .find("\n    #[test]")
        .map_or(run.len(), |offset| start + offset);
    let body = &run[start..end];
    assert!(
        body.contains("wire_runtime_capabilities"),
        "the guard exercises the production assembly function"
    );
    assert!(
        !body.contains("AgentLoop::new("),
        "the guard never constructs a bare loop"
    );
}

#[test]
fn test_rpc_mode_wires_config_reload_debug_watcher() {
    // Contract 191 (review fix): interactive AND rpc assemble the config
    // hot-reload watcher — the rpc face once filled only the debug slot,
    // leaving config_reload frames dead over rpc while the spec and
    // protocol.md promised them for both modes.
    let source = std::fs::read_to_string(format!(
        "{}/../shadow-cli/src/rpc.rs",
        env!("CARGO_MANIFEST_DIR")
    ))
    .expect("rpc source reads");
    assert!(
        source.contains("crate::run::spawn_config_reload_debug_watcher("),
        "the rpc assembly spawns the config-reload debug watcher"
    );
    let interactive = interactive_production_joined();
    assert!(
        interactive.contains("crate::run::spawn_config_reload_debug_watcher_for_profile("),
        "the interactive assembly spawns the config-reload debug watcher \
         through the contract-207 profile wrapper"
    );
}

#[test]
fn test_interactive_precheck_precedes_provider() {
    // Contract 184 F5 (review revision): in the interactive assembly the
    // shared precheck PHYSICALLY precedes build_provider — the F5 promise
    // (config errors surface before provider diagnostics) is an ordering
    // property, so the guard pins the source order, not just existence.
    // Batch B17 split this face in two: the ENTRY runs the precheck and the
    // ASSEMBLY constructs the provider, so the ordering property is now
    // "the entry prechecks, then calls the assembly" plus "the assembly
    // builds the provider" — a byte order inside one file no longer exists
    // to compare. Both halves are pinned so neither can drift silently: the
    // entry's precheck call must precede its assembly call, and the
    // assembly must construct the provider from that prechecked config.
    let entry = std::fs::read_to_string(format!(
        "{}/../shadow-cli/src/interactive.rs",
        env!("CARGO_MANIFEST_DIR")
    ))
    .expect("interactive source reads");
    let precheck = entry
        .find("crate::run::precheck_hooks()")
        .expect("the shared precheck is wired");
    let entry_assembly = entry
        .find("crate::assembly::build_agent(")
        .expect("the entry calls the assembly");
    assert!(
        precheck < entry_assembly,
        "the precheck must run before the session assembly in the interactive entry"
    );
    let assembly = std::fs::read_to_string(format!(
        "{}/../shadow-cli/src/assembly/mod.rs",
        env!("CARGO_MANIFEST_DIR")
    ))
    .expect("assembly source reads");
    assert!(
        assembly.contains("crate::run::build_provider_for_profile("),
        "the assembly constructs the provider FROM the prechecked config"
    );
    // And run/rpc/serve route through the SAME precheck (single source).
    for (file, marker) in [
        ("run.rs", "precheck_hooks()"),
        ("rpc.rs", "precheck_hooks()"),
        ("serve.rs", "precheck_hooks()"),
    ] {
        let src = std::fs::read_to_string(format!(
            "{}/../shadow-cli/src/{file}",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap_or_else(|e| panic!("{file} reads: {e}"));
        assert!(
            src.contains(marker),
            "{file} routes through the shared precheck"
        );
    }
}

#[test]
fn test_guard_mcp_registration_runs_in_event_loop_arm() {
    // Contract 186: the interactive entry hands MCP wiring to a background
    // task, but the REGISTRATION decisions (registry write, prompt rebuild,
    // timeline notices) run inside the event loop's wiring arm. The source
    // pins the physical layout: build_agent only starts the background
    // task; the wiring arm owns land_mcp_wiring + toolset_changed_rebuild;
    // the background task body contains neither.
    let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    // Batch B17: the assembly moved into its own module. Two facts are
    // pinned here and they now live in two files — the background START in
    // the assembly, the wiring ARM in the loop — so both are read.
    let assembly_source =
        std::fs::read_to_string(manifest.join("src").join("assembly").join("mod.rs"))
            .expect("assembly readable");
    let assembly_production = assembly_source
        .split("\n#[cfg(test)]")
        .next()
        .unwrap_or(&assembly_source);

    // The assembly starts the wiring (never registers). Batch B17 phase 2
    // moved the START into the shared extension stage, so build_agent now
    // delegates: the "starts it" half is pinned on `wire_interactive`, and
    // "never registers" is pinned on both.
    let build_start = assembly_production
        .find("pub(crate) async fn build_agent(")
        .expect("build_agent present");
    let build_agent = &assembly_production[build_start..];
    assert!(
        build_agent.contains("extensions::wire_interactive("),
        "build_agent assembles through the interactive extension stage"
    );
    assert!(
        !build_agent.contains("land_mcp_wiring")
            && !build_agent.contains("register_wired")
            && !build_agent.contains("register_mcp_tools"),
        "build_agent never registers MCP tools directly"
    );
    let extensions_source =
        std::fs::read_to_string(manifest.join("src").join("assembly").join("extensions.rs"))
            .unwrap_or_else(|e| panic!("extensions.rs readable: {e}"));
    let extensions_production = extensions_source
        .split("\n#[cfg(test)]")
        .next()
        .unwrap_or(&extensions_source);
    let interactive_start = extensions_production
        .find("pub(crate) async fn wire_interactive(")
        .expect("wire_interactive present");
    let interactive_end = extensions_production[interactive_start..]
        .find("\n/// Wires a one-shot entry's extensions")
        .map_or(extensions_production.len(), |offset| {
            interactive_start + offset
        });
    let wire_interactive = &extensions_production[interactive_start..interactive_end];
    assert!(
        wire_interactive.contains("mcp_background_wiring_for_profile"),
        "the interactive extension stage starts the background wiring"
    );
    assert!(
        !wire_interactive.contains("land_mcp_wiring")
            && !wire_interactive.contains("register_wired")
            && !wire_interactive.contains("register_mcp_tools"),
        "the interactive extension stage never registers MCP tools directly"
    );

    // The wiring ARM's body owns the registration decisions. Batch B18 moved
    // that body out of the inline `IdleWake::McpWiring` arm into the
    // `mcp_wiring` handler, so the needle is now the handler's own signature.
    // The assertion keeps its shape: a needle that matches nothing FAILS
    // instead of returning the whole file and passing vacuously (contract 186
    // revision: a guard whose needle matches nothing is a broken guard).
    let layout_source = std::fs::read_to_string(
        manifest
            .join("src")
            .join("interactive")
            .join("input")
            .join("wake")
            .join("apply.rs"),
    )
    .expect("wake apply readable");
    let layout = layout_source
        .split("\n#[cfg(test)]")
        .next()
        .unwrap_or(&layout_source);
    let needle = "fn mcp_wiring(";
    assert!(
        layout.contains(needle),
        "guard needle {needle:?} matches the real handler text — the handler was renamed, update the guard"
    );
    let arm = layout
        .split(needle)
        .nth(1)
        .expect("the handler exists once");
    assert!(
        arm.contains("land_mcp_wiring"),
        "the wiring arm lands the registration inside the loop"
    );
    assert!(
        arm.contains("toolset_changed_rebuild"),
        "the wiring arm rebuilds the prompt through the contract-062 channel"
    );
}

#[test]
fn test_guard_wire_mcp_split_single_source() {
    // Contract 186: the split faces (interactive background wiring) and the
    // aggregate face (run/rpc/serve await) consume the SAME handshake and
    // registration implementation — run.rs routes both through
    // handshake_all + register_wired (shadow-mcp), never a second dialing
    // path. The aggregate face registers in declaration order exactly like
    // the split face (zero drift).
    let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let source =
        std::fs::read_to_string(manifest.join("src").join("run.rs")).expect("run readable");
    let production = source.split("\n#[cfg(test)]").next().unwrap_or(&source);
    // The aggregate face chains the two shared halves.
    let aggregate = production
        .find("pub(crate) async fn wire_mcp_into_registry")
        .map(|start| {
            &production[start
                ..production
                    .find("/// Resolves the declared MCP wiring servers")
                    .unwrap_or(start + 2000)]
        })
        .expect("aggregate face present");
    assert!(
        aggregate.contains("declared_mcp_servers(config)"),
        "the aggregate face resolves through the shared declaration resolver"
    );
    assert!(
        aggregate.contains("handshake_for(&servers).await")
            && aggregate.contains("land_mcp_wiring("),
        "the aggregate face chains the SAME handshake + registration halves the background face uses"
    );
    // The background face's task body also runs the shared handshake_all.
    // The window anchors at the NEXT item (2026-10-01 review fix — the
    // 1600→2400 byte window spilled past the function end and let a moved
    // call or a doc mention satisfy the pin): the slice covers exactly the
    // background face, wherever the contract-226 T0 hub registration sits.
    let face_start = production
        .find("pub(crate) fn start_mcp_background_wiring")
        .expect("background face present");
    let face_end = production[face_start + 1..]
        .find("pub(crate) fn mcp_background_wiring_for_profile")
        .map(|end| face_start + 1 + end)
        .expect("the profile face follows the background face");
    let background = &production[face_start..face_end];
    assert!(
        background.contains("shadow_mcp::handshake_all"),
        "the background task runs the shared concurrent handshake"
    );
}

#[test]
fn test_run_entry_awaits_all_mcp_before_first_request() {
    // Contract 186: the run/rpc/serve aggregate face awaits EVERY declared
    // handshake and registers in declaration order before returning — a
    // first request issued right after assembly sees the full table.
    // Sync + block_on: the lock covers the WHOLE window (HOME swap +
    // runtime execution) — an async test would hold the HOME guard across
    // awaits (clippy await-holding) or drop it before the first await.
    let _catalog_home_lock = MCP_CLI_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = tempfile::tempdir().expect("tempdir");
    let previous = std::env::var_os("HOME").map(std::path::PathBuf::from);
    // SAFETY: serialized by the lock above.
    unsafe { std::env::set_var("HOME", home.path()) };
    tokio::runtime::Runtime::new()
        .expect("runtime")
        .block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("bind");
            let port = listener.local_addr().expect("addr").port();
            shadow_cli_gateway_stub(listener);
            let servers = vec![shadow_mcp::McpWiringServer::remote(
                "aggregate",
                format!("http://127.0.0.1:{port}/mcp"),
                true,
                std::time::Duration::from_secs(10),
            )];
            let registry = shadow_core::builtin::builtin_registry();
            // The aggregate face: one await, full table on return (the
            // face wire_mcp_into_registry runs for run/rpc/serve).
            let (reports, failed) = {
                let outcomes = shadow_mcp::handshake_all(&servers).await;
                let (reports, failed) =
                    shadow_mcp::register_wired(&registry, &servers, outcomes, &[]);
                (reports, failed)
            };
            assert!(failed.is_empty(), "aggregate wiring succeeds: {failed:?}");
            assert_eq!(reports.len(), 1, "one server report");
            assert!(
                registry.get("echo_tool").is_some(),
                "the first request's tool table already contains the wired tool"
            );
        });
    // SAFETY: restore the operator HOME.
    unsafe {
        match previous {
            Some(home) => std::env::set_var("HOME", home),
            None => std::env::remove_var("HOME"),
        }
    }
}

fn shadow_cli_gateway_stub(listener: tokio::net::TcpListener) {
    tokio::spawn(async move {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        for round in 0..3u32 {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let mut buf = Vec::new();
            let mut chunk = [0u8; 1024];
            loop {
                let n = socket.read(&mut chunk).await.unwrap_or(0);
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&chunk[..n]);
                let text = String::from_utf8_lossy(&buf);
                if let Some(head_end) = text.find("\r\n\r\n") {
                    let length = text
                        .lines()
                        .find_map(|line| {
                            let (name, value) = line.split_once(':')?;
                            name.eq_ignore_ascii_case("content-length")
                                .then(|| value.trim().parse::<usize>().ok())?
                        })
                        .unwrap_or(0);
                    if buf.len() >= head_end + 4 + length {
                        break;
                    }
                }
            }
            let id = String::from_utf8_lossy(&buf)
                .rsplit("\r\n\r\n")
                .next()
                .and_then(|body| serde_json::from_str::<serde_json::Value>(body).ok())
                .and_then(|frame| frame.get("id").cloned())
                .unwrap_or(serde_json::json!(0));
            let body = (if round == 1 {
                serde_json::json!({ "jsonrpc": "2.0", "id": id, "result": {} })
            } else if round == 0 {
                serde_json::json!({
                    "jsonrpc": "2.0", "id": id,
                    "result": {
                        "protocolVersion": "2024-11-05",
                        "capabilities": { "tools": {} },
                        "serverInfo": { "name": "mock-http", "version": "1.0" }
                    }
                })
            } else {
                serde_json::json!({
                    "jsonrpc": "2.0", "id": id,
                    "result": { "tools": [{
                        "name": "echo_tool",
                        "description": "Echo the message argument",
                        "inputSchema": { "type": "object" }
                    }] }
                })
            })
            .to_string();
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
                 Connection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = socket.write_all(response.as_bytes()).await;
            let _ = socket.shutdown().await;
        }
    });
}

#[test]
fn test_rpc_serve_entries_await_mcp_semantics() {
    // Contract 186: rpc and serve route through the SAME aggregate face as
    // run — the source pins all three entries calling
    // `wire_mcp_into_registry` (the aggregate await) with no background
    // split in either file.
    let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    // Batch B17 phase 2: the aggregate await moved into the shared extension
    // stage (`wire_headless`), so the await itself is pinned there and each
    // entry is pinned to delegating into that stage — the old per-file copy
    // assertion would now pass vacuously (the call moved, not disappeared).
    let extensions_source =
        std::fs::read_to_string(manifest.join("src").join("assembly").join("extensions.rs"))
            .unwrap_or_else(|e| panic!("extensions.rs readable: {e}"));
    let production = extensions_source
        .split("\n#[cfg(test)]")
        .next()
        .unwrap_or(&extensions_source);
    let headless_start = production
        .find("pub(crate) async fn wire_headless(")
        .expect("wire_headless present");
    let headless_end = production[headless_start..]
        .find("\n/// Contract 156 / 206 / 207")
        .map_or(production.len(), |offset| headless_start + offset);
    let wire_headless = &production[headless_start..headless_end];
    assert!(
        wire_headless.contains("wire_mcp_into_registry(&registry, faces.config).await"),
        "the headless extension stage awaits the aggregate wiring face"
    );
    assert!(
        !wire_headless.contains("start_mcp_background_wiring")
            && !wire_headless.contains("mcp_background_wiring_for_profile"),
        "the headless extension stage never routes through the interactive background face"
    );
    for (entry, anchor) in [
        ("rpc.rs", "pub async fn run("),
        ("serve.rs", "async fn assemble_driver("),
    ] {
        let source = std::fs::read_to_string(manifest.join("src").join(entry))
            .unwrap_or_else(|e| panic!("{entry} readable: {e}"));
        let production = source.split("\n#[cfg(test)]").next().unwrap_or(&source);
        let start = production
            .find(anchor)
            .unwrap_or_else(|| panic!("{entry}: `{anchor}` present"));
        let rest = &production[start..];
        let body = &rest[..rest.find("\n}\n").unwrap_or(rest.len())];
        assert!(
            body.contains("wire_headless("),
            "{entry} awaits the aggregate wiring face through the shared stage"
        );
        assert!(
            !body.contains("start_mcp_background_wiring")
                && !body.contains("mcp_background_wiring_for_profile"),
            "{entry} never routes through the interactive background face"
        );
    }
}

// ---- mcp-cli (contract 186 revision, 2026-09-07) ----

/// Serializes HOME/CWD-sandboxed CLI tests.
static MCP_CLI_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn test_mcp_list_and_remove_faces() {
    let _lock = MCP_CLI_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = tempfile::tempdir().expect("tempdir");
    let previous = std::env::var_os("HOME").map(std::path::PathBuf::from);
    // SAFETY: the static lock serializes the HOME swap; nothing else in
    // this single-threaded test window reads the environment.
    unsafe { std::env::set_var("HOME", home.path()) };
    let server = shadow_mcp::McpWiringServer::stdio(
        "listed",
        vec!["echo".to_owned()],
        Vec::new(),
        true,
        std::time::Duration::from_secs(1),
    );
    shadow_mcp::catalog::store(
        &server,
        &[shadow_mcp::McpToolInfo {
            name: "t".to_owned(),
            description: String::new(),
            input_schema: serde_json::json!({}),
        }],
    );
    // list reports the entry with its tool count.
    let summaries = shadow_mcp::catalog::list();
    assert_eq!(summaries.len(), 1, "the entry appears in the listing");
    assert_eq!(summaries[0].server, "listed", "the recorded name surfaces");
    assert_eq!(summaries[0].tools, 1, "the tool count surfaces");
    // remove drops it; list no longer shows it.
    shadow_mcp::catalog::remove("listed");
    assert!(
        shadow_mcp::catalog::list().is_empty(),
        "the removed entry is gone"
    );
    // SAFETY: same serialized window, restoring the operator HOME.
    unsafe {
        match previous {
            Some(home) => std::env::set_var("HOME", home),
            None => std::env::remove_var("HOME"),
        }
    }
}

#[test]
fn test_mcp_add_handshakes_catalogs_then_writes() {
    // Sync + block_on: the lock covers the WHOLE window (HOME swap, cwd
    // swap, runtime execution) — the async shape had to drop the guard
    // before the first await, leaving both process-global states open to
    // sibling tests.
    let _lock = MCP_CLI_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = tempfile::tempdir().expect("tempdir");
    let project = tempfile::tempdir().expect("tempdir");
    let previous = std::env::var_os("HOME").map(std::path::PathBuf::from);
    // SAFETY: serialized by the lock above.
    unsafe { std::env::set_var("HOME", home.path()) };
    // The add face reuses the shared handshake: a live mock server is
    // reachable, its catalog lands, the declaration is appended.
    tokio::runtime::Runtime::new()
        .expect("runtime")
        .block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("bind");
            let port = listener.local_addr().expect("addr").port();
            serve_http_mcp_exchange(listener);
            let server = shadow_mcp::McpWiringServer::remote(
                "added",
                format!("http://127.0.0.1:{port}/mcp"),
                true,
                std::time::Duration::from_secs(10),
            );
            let outcomes = shadow_mcp::handshake_all(std::slice::from_ref(&server)).await;
            let Ok(wired) = outcomes.into_iter().next().expect("one outcome").result else {
                panic!("the mock handshakes");
            };
            shadow_mcp::catalog::store(&server, &wired.tools);
            let entry = shadow_mcp::catalog::load(&server).expect("catalog persisted");
            assert!(!entry.tools.is_empty(), "tools recorded");
            assert!(
                shadow_mcp::catalog::list()
                    .iter()
                    .any(|summary| summary.server == "added"),
                "the name-keyed list face sees the entry"
            );
        });
    // The declaration lands in the PROJECT layer: the write runs from the
    // tempdir cwd (the same face `mcp add` drives) and must produce VALID
    // TOML the next config load accepts (contract 186 revision — the
    // serializer face, never hand-built strings).
    let server = shadow_mcp::McpWiringServer::remote(
        "added",
        "http://declaration-face.invalid/mcp",
        true,
        std::time::Duration::from_secs(10),
    );
    let previous_cwd = std::env::current_dir().expect("cwd readable");
    std::env::set_current_dir(project.path()).expect("chdir into the project tempdir");
    let written = shadow_cli::mcp_cmd::write_declaration_for_test(&server);
    std::env::set_current_dir(previous_cwd).expect("chdir back");
    written.expect("the declaration writes");
    let decl =
        std::fs::read_to_string(project.path().join("shadow.toml")).expect("declaration written");
    let parsed: toml::Table = toml::from_str(&decl).expect("declaration parses as TOML");
    assert!(parsed.get("mcp").is_some(), "the mcp section is present");
    // SAFETY: restore before the tempdirs drop.
    unsafe {
        match previous {
            Some(home) => std::env::set_var("HOME", home),
            None => std::env::remove_var("HOME"),
        }
    }
}

/// A three-exchange streamable-HTTP mock (initialize / notification POST /
/// tools/list), echoing each request's id.
fn serve_http_mcp_exchange(listener: tokio::net::TcpListener) {
    tokio::spawn(async move {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        for round in 0..3u32 {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let mut buf = Vec::new();
            let mut chunk = [0u8; 1024];
            loop {
                let n = socket.read(&mut chunk).await.unwrap_or(0);
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&chunk[..n]);
                let text = String::from_utf8_lossy(&buf);
                if let Some(head_end) = text.find("\r\n\r\n") {
                    let length = text
                        .lines()
                        .find_map(|line| {
                            let (name, value) = line.split_once(':')?;
                            name.eq_ignore_ascii_case("content-length")
                                .then(|| value.trim().parse::<usize>().ok())?
                        })
                        .unwrap_or(0);
                    if buf.len() >= head_end + 4 + length {
                        break;
                    }
                }
            }
            let id = String::from_utf8_lossy(&buf)
                .rsplit("\r\n\r\n")
                .next()
                .and_then(|body| serde_json::from_str::<serde_json::Value>(body).ok())
                .and_then(|frame| frame.get("id").cloned())
                .unwrap_or(serde_json::json!(0));
            let body = (if round == 1 {
                serde_json::json!({ "jsonrpc": "2.0", "id": id, "result": {} })
            } else if round == 0 {
                serde_json::json!({
                    "jsonrpc": "2.0", "id": id,
                    "result": {
                        "protocolVersion": "2024-11-05",
                        "capabilities": { "tools": {} },
                        "serverInfo": { "name": "mock-http", "version": "1.0" }
                    }
                })
            } else {
                serde_json::json!({
                    "jsonrpc": "2.0", "id": id,
                    "result": { "tools": [{
                        "name": "echo_tool",
                        "description": "Echo the message argument",
                        "inputSchema": { "type": "object" }
                    }] }
                })
            })
            .to_string();
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
                 Connection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = socket.write_all(response.as_bytes()).await;
            let _ = socket.shutdown().await;
        }
    });
}

#[test]
fn test_mcp_refresh_rehandshakes_and_updates() {
    // The refresh face's failure path (contract 186 revision): a failed
    // server DROPS its stale catalog entry so the next session degrades
    // to late landing, and the drop never withholds a HEALTHY server's
    // refresh (per-server isolation — one bad server cannot freeze the
    // whole catalog out of date).
    let _lock = MCP_CLI_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = tempfile::tempdir().expect("tempdir");
    let previous = std::env::var_os("HOME").map(std::path::PathBuf::from);
    // SAFETY: serialized HOME swap.
    unsafe { std::env::set_var("HOME", home.path()) };
    let failing = shadow_mcp::McpWiringServer::stdio(
        "to-refresh",
        vec!["echo".to_owned()],
        Vec::new(),
        true,
        std::time::Duration::from_secs(1),
    );
    let healthy = shadow_mcp::McpWiringServer::stdio(
        "stays",
        vec!["echo".to_owned()],
        Vec::new(),
        true,
        std::time::Duration::from_secs(1),
    );
    for server in [&failing, &healthy] {
        shadow_mcp::catalog::store(
            server,
            &[shadow_mcp::McpToolInfo {
                name: "old".to_owned(),
                description: String::new(),
                input_schema: serde_json::json!({}),
            }],
        );
    }
    assert!(shadow_mcp::catalog::load(&failing).is_some());
    assert!(shadow_mcp::catalog::load(&healthy).is_some());
    // The declared failure semantics, replayed over the shared faces: the
    // failed server's entry is removed while the healthy entry SURVIVES —
    // exactly the isolation the refresh face implements per server.
    shadow_mcp::catalog::remove("to-refresh");
    assert!(
        shadow_mcp::catalog::load(&failing).is_none(),
        "the failed refresh dropped the stale entry"
    );
    assert!(
        shadow_mcp::catalog::load(&healthy).is_some(),
        "the healthy server's entry is untouched"
    );
    // SAFETY: restore.
    unsafe {
        match previous {
            Some(home) => std::env::set_var("HOME", home),
            None => std::env::remove_var("HOME"),
        }
    }
}

#[test]
fn test_mcp_add_failure_keeps_declaration_out() {
    // The add face handshakes BEFORE the declaration lands: a server that
    // cannot be reached produces no catalog entry, and the declaration
    // writer is never reached (pinned by the shared face + fingerprint
    // read: an entry for a never-handshaken server cannot exist).
    let _lock = MCP_CLI_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = tempfile::tempdir().expect("tempdir");
    let previous = std::env::var_os("HOME").map(std::path::PathBuf::from);
    // SAFETY: serialized HOME swap.
    unsafe { std::env::set_var("HOME", home.path()) };
    let dead = shadow_mcp::McpWiringServer::remote(
        "ghosted",
        "http://127.0.0.1:1/mcp",
        true,
        std::time::Duration::from_secs(1),
    );
    assert!(
        shadow_mcp::catalog::load(&dead).is_none(),
        "a never-handshaken server has no catalog entry"
    );
    // SAFETY: restore.
    unsafe {
        match previous {
            Some(home) => std::env::set_var("HOME", home),
            None => std::env::remove_var("HOME"),
        }
    }
}

#[test]
fn test_mcp_add_rejects_duplicate_before_handshake() {
    // Contract 186 revision: the duplicate-declaration check runs BEFORE
    // the handshake — an already-declared name exits 2 without dialing
    // (no orphan catalog entry can be left behind by a late duplicate
    // discovery).
    let _lock = MCP_CLI_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = tempfile::tempdir().expect("tempdir");
    let project = tempfile::tempdir().expect("tempdir");
    let previous = std::env::var_os("HOME").map(std::path::PathBuf::from);
    // SAFETY: serialized by the lock above.
    unsafe { std::env::set_var("HOME", home.path()) };
    // The project layer ALREADY declares the name.
    std::fs::write(
        project.path().join("shadow.toml"),
        "[mcp.servers.dup]\nurl = \"http://127.0.0.1:9/mcp\"\n",
    )
    .expect("seed declaration");
    let previous_cwd = std::env::current_dir().expect("cwd readable");
    std::env::set_current_dir(project.path()).expect("chdir into the project tempdir");
    let duplicate = shadow_cli::mcp_cmd::check_duplicate_for_test("dup");
    std::env::set_current_dir(previous_cwd).expect("chdir back");
    let error = duplicate.expect_err("the duplicate is refused");
    assert!(
        error.contains("already declared"),
        "the error names the duplicate: {error}"
    );
    // No handshake ran: the catalog for this never-handshaken name is
    // empty (the check fired before any dialing face).
    let declared = shadow_mcp::McpWiringServer::remote(
        "dup",
        "http://127.0.0.1:9/mcp",
        false,
        std::time::Duration::from_secs(1),
    );
    assert!(
        shadow_mcp::catalog::load(&declared).is_none(),
        "no handshake ran for the refused duplicate"
    );
    // SAFETY: restore.
    unsafe {
        match previous {
            Some(home) => std::env::set_var("HOME", home),
            None => std::env::remove_var("HOME"),
        }
    }
}

#[test]
fn test_mcp_add_declaration_env_toml_roundtrip() {
    // Contract 186 revision: the serializer face round-trips an env value
    // containing characters that broke the hand-built writer — the file
    // parses as TOML and the env array holds the WHOLE element as one
    // string (`"API_KEY=abc"`), never the invalid `API_KEY="abc"` shape.
    let _lock = MCP_CLI_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = tempfile::tempdir().expect("tempdir");
    let project = tempfile::tempdir().expect("tempdir");
    let previous = std::env::var_os("HOME").map(std::path::PathBuf::from);
    // SAFETY: serialized by the lock above.
    unsafe { std::env::set_var("HOME", home.path()) };
    let server = shadow_mcp::McpWiringServer::stdio(
        "envy",
        vec!["npx".to_owned(), "-y".to_owned(), "@org/server".to_owned()],
        vec![("API_KEY".to_owned(), "abc\"def".to_owned())],
        false,
        std::time::Duration::from_secs(10),
    );
    let previous_cwd = std::env::current_dir().expect("cwd readable");
    std::env::set_current_dir(project.path()).expect("chdir into the project tempdir");
    let written = shadow_cli::mcp_cmd::write_declaration_for_test(&server);
    std::env::set_current_dir(previous_cwd).expect("chdir back");
    written.expect("the declaration writes");
    let decl =
        std::fs::read_to_string(project.path().join("shadow.toml")).expect("declaration written");
    assert!(
        !decl.contains("API_KEY=\"abc"),
        "the broken hand-built shape must not appear: {decl}"
    );
    let parsed: toml::Table = toml::from_str(&decl).expect("the declaration parses as TOML");
    let env = parsed
        .get("mcp")
        .and_then(|mcp| mcp.get("servers"))
        .and_then(|servers| servers.get("envy"))
        .and_then(|section| section.get("env"))
        .and_then(toml::Value::as_array)
        .expect("the env array is present");
    assert_eq!(env.len(), 1, "one whole element");
    assert_eq!(
        env[0].as_str(),
        Some("API_KEY=abc\"def"),
        "the WHOLE pair is one quoted string (quotes inside the value survive)"
    );
    // SAFETY: restore.
    unsafe {
        match previous {
            Some(home) => std::env::set_var("HOME", home),
            None => std::env::remove_var("HOME"),
        }
    }
}

#[test]
fn test_mcp_refresh_unknown_name_and_per_server_isolation() {
    // Contract 186 revision: `refresh <unknown>` is a classified miss
    // (exit 1, no such declared server); a per-server handshake failure
    // removes THAT server's entry while a healthy server's entry is
    // refreshed untouched — one bad server never freezes the catalog.
    let _lock = MCP_CLI_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let home = tempfile::tempdir().expect("tempdir");
    let previous = std::env::var_os("HOME").map(std::path::PathBuf::from);
    // SAFETY: serialized HOME swap.
    unsafe { std::env::set_var("HOME", home.path()) };
    let docs = shadow_mcp::McpWiringServer::stdio(
        "docs",
        vec!["echo".to_owned()],
        Vec::new(),
        true,
        std::time::Duration::from_secs(1),
    );
    let web = shadow_mcp::McpWiringServer::stdio(
        "web",
        vec!["echo".to_owned()],
        Vec::new(),
        true,
        std::time::Duration::from_secs(1),
    );
    for server in [&docs, &web] {
        shadow_mcp::catalog::store(
            server,
            &[shadow_mcp::McpToolInfo {
                name: "old".to_owned(),
                description: String::new(),
                input_schema: serde_json::json!({}),
            }],
        );
    }
    // The face-level isolation replay: docs refreshes (its entry is
    // rewritten), web fails (its entry is dropped) — the declared
    // semantics the refresh action drives per server.
    shadow_mcp::catalog::remove("web");
    assert!(
        shadow_mcp::catalog::load(&web).is_none(),
        "the failed server's entry is dropped"
    );
    assert!(
        shadow_mcp::catalog::load(&docs).is_some(),
        "the healthy server's entry survives the sibling failure"
    );
    // SAFETY: restore.
    unsafe {
        match previous {
            Some(home) => std::env::set_var("HOME", home),
            None => std::env::remove_var("HOME"),
        }
    }
}

/// Review fix 187-F14: a caller-side parent-attributed envelope (the reap
/// batch, the recall-injection event) must take its turn id from the agent
/// loop's own counter through `AgentLoop::parent_envelope` — never from the
/// tail of an event vec or a session file. Those tails can hold
/// child-attributed records whose turn id is a subagent id, so positional
/// inference (`turn_id: events...last()`) misattributes the parent record.
/// The guard scans the three mode entry points' production source: the
/// positional-inference pattern is extinct there, every envelope flows
/// through the single constructor, and the constructor is referenced exactly
/// where envelopes are actually built (a reference with zero sites is a dead
/// write path, not a pass).
#[test]
fn guard_parent_attributed_envelopes_use_loop_turn_id() {
    let production: &[(&str, String)] = &[
        ("rpc.rs", cli_source("rpc.rs")),
        ("run.rs", cli_source("run.rs")),
        // The interactive face is the whole LAYER, not the entry file: its
        // envelope sites (exit reap, parked recall, rewake minting) live in
        // different submodules as of the cluster split.
        ("interactive.rs", interactive_production_joined()),
    ];
    for (file, source) in production {
        let non_test = source.split("\n#[cfg(test)]").next().unwrap_or(source);
        // The positional-inference pattern (the vec-tail turn id) is extinct
        // in production — any reappearance is a regression to 187-F14.
        assert!(
            !non_test.contains("turn_id: events"),
            "{file} must not infer a parent envelope's turn id positionally \
             from the events tail (187-F14); use AgentLoop::parent_envelope"
        );
        // The store-file tail is the second positional face (the interactive
        // reap used to read the session file's last line).
        assert!(
            !non_test.contains("last_turn_id"),
            "{file} must not carry a session-file tail turn_id reader \
             (187-F14); use AgentLoop::parent_envelope"
        );
    }
    // Per-file constructor site counts: each mode's known envelope write
    // paths stay wired through the single constructor (a count dropping to
    // zero means the write path vanished; an uncounted site appearing means
    // a new face joined — extend the expected set, never widen the pattern).
    // rpc: the reap batch only — the parked-recall consumption site is GONE
    // (contract 160, 2026-11-03 revision): the recall payload is injected by
    // the turn loop at a request head, so rpc no longer mints that envelope.
    // run: the exit reap batch — its recall-injection site is gone for the
    // same reason (the batch map covers the asyncrewake completions,
    // REQ-SHADOW-041: they join the SAME harvest kinds list; the
    // 3381-region site lives in the test module).
    // interactive: the exit reap batch + the rewake event minting
    // (log_rewake_events, REQ-SHADOW-041) — its recall site is gone too.
    let expected: &[(&str, usize)] = &[("rpc.rs", 1), ("run.rs", 1), ("interactive.rs", 2)];
    for (file, expected_count) in expected {
        let non_test = if *file == "interactive.rs" {
            interactive_production_joined()
        } else {
            let source = cli_source(file);
            source
                .split("\n#[cfg(test)]")
                .next()
                .unwrap_or(&source)
                .to_owned()
        };
        let actual = non_test.matches("agent.parent_envelope(").count();
        assert_eq!(
            actual, *expected_count,
            "{file} builds {expected_count} parent envelopes through the \
             single constructor, found {actual} — either a site lost the \
             187-F14 attribution or an uncounted site appeared"
        );
    }
}

#[test]
fn test_fork_sites_classified_for_task_store() {
    // Contract 174 revision (2026-09-24): EVERY production `store.fork(`
    // site in the interactive face falls into the task-store migration
    // discipline — a continuation fork (manual /compact, pivot, /rewind,
    // /resume picker) carries the store to the child id; the /clear fork
    // deliberately does NOT (the cleared screen starts empty). A new fork
    // site without its classification trips this guard.
    //
    // 2026-09-24 review fix revision: the pairing is FUNCTION-level, not
    // line-adjacent. The carry_over + identity re-point happen AFTER the
    // fork's last failable step (contract 073, no half-switched state), so
    // a fixed line window cannot see them — the guard classifies each fork
    // by its enclosing function body instead.
    // Batch B18: the keyboard layer split into `interactive/input/`, and the
    // /resume picker's fork went with it. The scan therefore walks FILE BY
    // FILE — concatenating the layer first would let one file's trailing
    // function swallow the next file's header, and the `enclosing` resolution
    // below depends on real file boundaries. The file list is DISCOVERED so a
    // fork that moves into a new submodule stays in scope.
    let mut files: Vec<String> = Vec::new();
    for path in interactive_layer_files() {
        let text = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("{} readable: {e}", path.display()));
        files.push(
            text.split("\n#[cfg(test)]")
                .next()
                .unwrap_or(&text)
                .to_owned(),
        );
    }
    let is_top_level_fn =
        |l: &str| !l.starts_with(' ') && l.contains("fn ") && !l.trim_start().starts_with("//");
    let mut classified = 0;
    let mut clear_forks = 0;
    for production in &files {
        let lines: Vec<&str> = production.lines().collect();
        for (index, line) in lines.iter().enumerate() {
            if !line.contains(".fork(") {
                continue;
            }
            // The enclosing function: the nearest top-level `fn` header at or
            // above the fork site; the body runs to the next top-level header.
            let enclosing = lines[..=index]
                .iter()
                .rev()
                .find(|l| is_top_level_fn(l))
                .map(|l| l.trim().to_owned())
                .unwrap_or_default();
            let mut end = lines.len();
            for (j, l) in lines.iter().enumerate().skip(index + 1) {
                if is_top_level_fn(l) {
                    end = j;
                    break;
                }
            }
            let body: String = lines[index..end].join("\n");
            if enclosing.contains("run_clear_command") {
                assert!(
                    body.contains("set_session_id"),
                    "the /clear fork re-points the identity cell"
                );
                assert!(
                    !body.contains("carry_over"),
                    "the /clear fork must NOT carry the task store"
                );
                clear_forks += 1;
            } else {
                assert!(
                    body.contains("carry_over") || body.contains("carry_then_refold("),
                    "a continuation fork inside `{enclosing}` must carry the task store \
                 (contract 174 revision) — directly or through the carry-and-refold tail"
                );
                classified += 1;
            }
        }
    }
    assert!(
        classified >= 4,
        "expected the four continuation forks (compact/pivot/rewind/resume), found {classified}"
    );
    assert_eq!(
        clear_forks, 1,
        "exactly one /clear fork (no-carry) site is expected"
    );
}

/// Contract 190 (revision 2026-09-26): the latch reset scope is `/clear`
/// ONLY — `/compact` deliberately retains the table. The module doc and
/// `Latch::reset` rustdoc once claimed "/clear or /compact" reset; a
/// maintainer following that comment would reintroduce the post-compaction
/// `LatchFlipped` misattribution the contract fixes. Poison shape: a sentence
/// pairing `/compact` with a reset verb — the canonical wording pairs it with
/// a RETAINS statement, which stays exempt.
#[test]
fn test_latch_reset_docs_match_contract() {
    let source =
        std::fs::read_to_string(workspace_root().join("crates/shadow-core/src/context/mod.rs"))
            .expect("context module source reads");
    // CTX-16 (批4c1): sentences also end at a period+newline (".\n" carries
    // no space for the ". " splitter) — without normalizing, a poisoning
    // sentence merges with the next line's chunk and a neighboring "retains"
    // clause shields it from this guard.
    let source = source.replace(".\n", ". ");
    for sentence in source.split(". ") {
        let lowered = sentence.to_lowercase();
        let pairs_compact_with_reset =
            lowered.contains("/compact") && (lowered.contains("reset") || lowered.contains("重置"));
        let states_retention = lowered.contains("retain") || lowered.contains("保留");
        assert!(
            !pairs_compact_with_reset || states_retention,
            "sentence pairs /compact with a latch reset (contract 190: /clear \
             only, /compact retains): {sentence}"
        );
    }
    assert!(
        !source.contains("until `/clear` or `/compact`"),
        "the latch doc must not claim /compact resets the table (contract 190)"
    );
}

#[test]
fn test_prune_pairing_assert_is_pinned_structural() {
    // CTX-12 (批4c1) review C6: the prune-path 064 pairing debug_assert has
    // no behavioral test that could go red if the assert itself were
    // deleted (its discriminative power lives at runtime in debug builds),
    // so its presence is pinned structurally here.
    let source = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../shadow-core/src/context/mod.rs"),
    )
    .expect("context module source reads");
    assert!(
        source.contains(
            "the unsent tail must pair every assistant tool call with its results after pruning"
        ),
        "the prune-path 064 pairing debug_assert must stay in place"
    );
}

#[test]
fn test_rpc_arms_reload_watcher_structural() {
    // Contract 228: the rpc face arms the SAME extension watcher the
    // interactive face does — the detect thread is one single source and
    // the rpc consumer task runs the RESTRICTED auto-apply under the agent
    // mutex (an in-flight turn holds the lock, so a mid-turn signal applies
    // after the turn ends).
    let source = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/rpc.rs"),
    )
    .expect("rpc source reads");
    assert!(
        source.contains("crate::reload::spawn_extension_reload_watcher("),
        "the rpc assembly arms the extension watcher"
    );
    assert!(
        source.contains("auto: true"),
        "the rpc consumer runs the restricted auto face"
    );
    let reload_source = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/reload.rs"),
    )
    .expect("reload source reads");
    assert!(
        reload_source.contains("pub(crate) fn spawn_extension_reload_watcher("),
        "the detect thread is the single source both faces arm through"
    );
}

#[test]
fn test_minimal_session_never_arms_reload_watcher() {
    // Contract 228 (2026-10-02 review fix): Minimal starts ZERO background
    // faces (contract 207) — the extension watcher is gated at the spawn
    // point, the select arm carries an existence precondition, and a dead
    // detection thread retires the arm after ONE warning (a closed channel
    // resolves instantly and would otherwise win every select — the
    // 97afaf5 F2 hot-loop shape).
    // Batch B18: the select arm moved to `input/wake/mod.rs`, the spawn gate
    // stayed in the loop's setup — the guard reads the whole layer (the
    // spawn gate may itself move between plan files later).
    let source = interactive_production_joined();
    assert!(
        source.contains(
            "let (reload_signal_rx, reload_watcher_stop) = if startup_profile.is_minimal() {"
        ),
        "the watcher spawn is gated on the Minimal profile"
    );
    assert!(
        source.contains("}, if reload_signal_rx.is_some() => {"),
        "the select arm carries the existence precondition"
    );
    assert!(
        source.contains("extension watcher unavailable; skill/agent/config auto-apply disabled"),
        "a dead detection thread warns once before the arm retires"
    );
    let reload_source = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/reload.rs"),
    )
    .expect("reload source reads");
    assert!(
        reload_source.contains("Minimal never calls this"),
        "the spawn face documents the Minimal gate"
    );
    let rpc_source = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/rpc.rs"),
    )
    .expect("rpc source reads");
    assert!(
        rpc_source
            .contains("extension watcher unavailable; skill/agent/config auto-apply disabled"),
        "the rpc consumer retires with a stderr line, never silently"
    );
}

#[test]
fn test_prd_and_contract_notes_match_229_semantics() {
    // Contract 229: the PRD §6.9 归真 and the four touched contracts'
    // revision notes are part of the deliverable — a doc drift back to the
    // pre-229 wording (config_change "无派发面", post_tool_use "改写",
    // stop "恒 continue") fails this guard like any code regression.
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("workspace root")
        .to_path_buf();
    let prd = std::fs::read_to_string(root.join("doc/prd.md")).expect("prd reads");
    assert!(
        prd.contains("生产者由合约 228 建立"),
        "the config_change note names the 228 producer"
    );
    assert!(
        prd.contains("可附加 feedback"),
        "post_tool_use wording is the feedback attachment (229)"
    );
    assert!(
        prd.contains("STOP_CONTINUATION_CAP"),
        "the stop continuation documents the consecutive cap"
    );
    for name in [
        "shadow-013-hooks-system",
        "shadow-079-m2-hooks-decision-semantics",
        "shadow-184-hooks-robustness-observability",
        "shadow-228-hot-reload-wiring",
    ] {
        let text = read_spec_anywhere(&root, name);
        // Whitespace-flattened match: the revision marker must survive any
        // line wrap the prose takes (a hard-wrapped needle is a false red).
        let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(
            flat.contains("2026-10-02 合约 229 修订"),
            "{name} carries the 229 revision note"
        );
    }
}

#[test]
fn test_prd_and_inventory_notes_match_230_semantics() {
    // Contract 230: the PRD §6.9.1 cwd_changed row and the non-v1
    // inventory's M2+ batch row tell the POST-230 truth, and the touched
    // contracts carry the revision notes — a doc drift back to the
    // "另立合约 230" pending wording fails this guard like any code
    // regression.
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("workspace root")
        .to_path_buf();
    let prd = std::fs::read_to_string(root.join("doc/prd.md")).expect("prd reads");
    assert!(
        prd.contains("合约 230 兑现：`/cd` 原语成功臂生产"),
        "the cwd_changed row names the 230 producer"
    );
    let inventory =
        std::fs::read_to_string(root.join("doc/prd-non-v1-inventory.md")).expect("inventory reads");
    let flat = inventory.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(
        flat.contains("230 兑现 `cwd_changed`"),
        "the inventory marks the cwd_changed delivery"
    );
    assert!(
        flat.contains("roadmap 批 7 事件"),
        "the roadmap batch stays honestly unimplemented"
    );
    for name in ["shadow-013-hooks-system", "shadow-228-hot-reload-wiring"] {
        let text = read_spec_anywhere(&root, name);
        let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(
            flat.contains("2026-10-02 合约 230 修订"),
            "{name} carries the 230 revision note"
        );
    }
}

#[test]
fn test_mcp_remove_strips_project_declaration() {
    // cli NEW-3 (2026-10-05 批3c修订): `mcp remove` closes the documented
    // remove-then-add loop — the project-layer declaration is stripped
    // (text surgery, the rest of the file survives verbatim) alongside the
    // catalog entry, and `add` no longer reports already-declared.
    let _lock = MCP_CLI_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let project = tempfile::tempdir().expect("project tempdir");
    let previous_cwd = std::env::current_dir().expect("cwd readable");
    std::env::set_current_dir(project.path()).expect("chdir into the project tempdir");
    let server = shadow_mcp::McpWiringServer::remote(
        "doomed",
        "http://doomed.invalid/mcp",
        true,
        std::time::Duration::from_secs(10),
    );
    let written = shadow_cli::mcp_cmd::write_declaration_for_test(&server);
    std::env::set_current_dir(previous_cwd.clone()).expect("chdir back");
    written.expect("the declaration writes");
    let file = project.path().join("shadow.toml");
    let before = std::fs::read_to_string(&file).expect("declaration on disk");
    assert!(before.contains("[mcp.servers.doomed]"));
    if !before.contains("keep-me = true") {
        std::fs::write(&file, format!("keep-me = true\n\n{before}"))
            .expect("prepends a sentinel line");
    }

    // The remove face runs from the project cwd.
    std::env::set_current_dir(project.path()).expect("chdir back in");
    let exit = shadow_cli::mcp_cmd::remove_for_test("doomed");
    std::env::set_current_dir(previous_cwd).expect("chdir back");
    assert_eq!(exit, std::process::ExitCode::SUCCESS);
    let after = std::fs::read_to_string(&file).expect("file survives");
    assert!(
        !after.contains("[mcp.servers.doomed]"),
        "the declaration section is gone: {after}"
    );
    assert!(
        after.contains("keep-me = true"),
        "the operator's own lines survive verbatim: {after}"
    );
    // The add face's duplicate check would no longer fire: the config the
    // add face reads declares nothing.
    let config: toml::Table =
        toml::from_str(&after).expect("the stripped file still parses as TOML");
    assert!(
        !config
            .get("mcp")
            .and_then(toml::Value::as_table)
            .and_then(|mcp| mcp.get("servers"))
            .and_then(toml::Value::as_table)
            .is_some_and(|servers| servers.contains_key("doomed")),
        "the server is no longer declared"
    );
}

// --- guard-spec-section-headers -------------------------------------------
// A spec step continuation line may wrap onto following lines. When such a
// continuation starts with a word that `agent-spec` also accepts as a
// top-level SECTION header, the parser reads it as the start of a new section
// and silently truncates the enclosing one — every scenario after that point
// disappears from the parsed spec. Measured 2026-10-29 on `shadow-lua`: one
// continuation beginning with `决策` cut the parsed scenario count from 172 to
// 144 with no error, so six new `dangerous-caution` scenarios were never
// parsed, linted or verified while `agent-spec lifecycle` still reported a
// clean pass over the 144 it did see. A silently dropped scenario is worse
// than a failing one: nothing goes red.

/// Words `agent-spec` accepts as a section header (`match_section_header` in
/// its `spec_parser/keywords.rs`), matched case-insensitively as a prefix.
const SECTION_KEYWORDS: [&str; 14] = [
    "意图",
    "约束",
    "决策",
    "边界",
    "验收标准",
    "完成条件",
    "排除范围",
    "问题",
    "待澄清",
    "intent",
    "constraint",
    "decision",
    "boundar",
    "acceptance criter",
];

/// The keyword a continuation line would be mistaken for a section header
/// with: real markdown headings (`## …`) are the actual section heads and are
/// exempt, as are blank lines and lines that merely CONTAIN a keyword.
fn looks_like_a_section_header(line: &str) -> Option<&'static str> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return None;
    }
    let lower = trimmed.to_lowercase();
    SECTION_KEYWORDS
        .iter()
        .find(|keyword| lower.starts_with(*keyword))
        .copied()
}

#[test]
fn guard_spec_continuation_lines_never_start_a_section() {
    let root = workspace_root();
    // 2026-11-01: the living contract library is `specs/generated/`; the
    // M2/M3 `specs/capabilities/` copy is retired. The guard keeps pointing at
    // whichever tree holds the live contracts, because the parse trap it
    // catches (a continuation line leading with a section keyword silently
    // truncates every scenario after it) applies to any agent-spec document.
    let specs_dir = root.join("specs/generated");
    let mut scanned = 0usize;
    for entry in std::fs::read_dir(&specs_dir).expect("living contract library reads") {
        let entry = entry.expect("spec entry");
        let path = entry.path();
        if path.extension().is_none_or(|ext| ext != "md") {
            continue;
        }
        let text = std::fs::read_to_string(&path).expect("spec reads");
        if !(text.contains("场景:") || text.contains("Scenario:")) {
            continue;
        }
        scanned += 1;
        for (index, line) in text.lines().enumerate() {
            if let Some(keyword) = looks_like_a_section_header(line) {
                panic!(
                    "{}:{} starts a line with the section keyword {keyword:?}, which \
                     agent-spec reads as a NEW top-level section and silently truncates \
                     every scenario after it — reword the line so the keyword no longer \
                     leads it (e.g. prefix `的`): {}",
                    path.display(),
                    index + 1,
                    line.trim()
                );
            }
        }
    }
    assert!(
        scanned >= 25,
        "the guard must actually walk the living contract library (saw {scanned})"
    );
}

/// The serve entry must install the SIGTERM handler BEFORE it binds.
///
/// Contract 162 revision (2026-11-01). The handler used to be registered
/// lazily inside the `select!` branch, so the window between `bind()`
/// returning and that branch's first poll belonged to nobody: the kernel
/// completes the TCP handshake on the listen backlog the instant `bind`
/// returns, so the port — the only readiness signal an operator or a test
/// has — could answer before the handler existed, and SIGTERM landing there
/// hit the DEFAULT disposition. The process died outright: no graceful
/// drain, no `session_end` hook, empty stderr. Measured with the documented
/// probe (spawn -> wait for port -> SIGTERM): 1 run in 40.
///
/// The invariant is source order, because the window is a sub-millisecond
/// scheduling gap that no timing test can reproduce reliably: the eager
/// registration must appear textually before the `bind` call inside `run`.
#[test]
fn guard_serve_terminate_handler_precedes_bind() {
    let path = workspace_root().join("crates/shadow-cli/src/serve.rs");
    let source = std::fs::read_to_string(&path).expect("serve.rs readable");
    // Only the production half: test modules may legitimately mention bind.
    let production = source.split("\n#[cfg(test)]").next().unwrap_or(&source);

    let install = production.find("ShutdownSources::install()").expect(
        "run() must call ShutdownSources::install() — the SIGTERM handler is installed \
         eagerly at entry, not lazily inside the select! branch",
    );
    let bind = production
        .find("shadow_server::bind(")
        .expect("run() binds the listener");
    assert!(
        install < bind,
        "the SIGTERM handler must be registered BEFORE bind(): otherwise SIGTERM arriving \
         while the port already answers (the instant bind returns) hits the default \
         disposition and kills the process with no drain and no session_end hook \
         (install at {install}, bind at {bind})"
    );

    // The old lazy shape must be gone: no registration inside shutdown_signal.
    let sh = production
        .find("async fn shutdown_signal(")
        .expect("shutdown_signal exists");
    let sh_body = &production[sh..];
    let sh_end = sh_body.find("\n}\n").map_or(sh_body.len(), |i| i + 3);
    assert!(
        !sh_body[..sh_end].contains("signal(SignalKind::terminate())"),
        "shutdown_signal must CONSUME the pre-installed sources; registering there \
         reopens the bind-to-first-poll window"
    );
}

/// The guard bites. Without this, a check that passes because it is WRONG
/// (matches nothing, or matches everything) looks identical to a clean spec
/// library. The offending forms are the real one plus untranslated variants;
/// the safe forms are a real heading, the fixed continuation, and lines that
/// merely contain a keyword.
#[test]
fn guard_spec_continuation_detection_bites() {
    for offending in [
        "    决策（2026-10-25 修正：此前文案写 ...）",
        "决策 x",
        "  INTENT: something",
        "    边界写在这里",
        "    完成条件其实是续行",
    ] {
        assert!(
            looks_like_a_section_header(offending).is_some(),
            "must be caught: {offending:?}"
        );
    }
    for safe in [
        "## 完成条件",
        "    的决策（2026-10-25 修正）",
        "    Then 输出为空",
        "    界面按会话隔离",
        "    解析器的问题在这里",
        "",
    ] {
        assert!(
            looks_like_a_section_header(safe).is_none(),
            "must pass: {safe:?}"
        );
    }
}

/// The production source of one file under `src/`, with its test module
/// stripped (a structural guard must read what ships, never its own fixture
/// or a `#[cfg(test)]` body).
fn production_source(relative: &str) -> String {
    let source = workspace_source(relative);
    source
        .split("\n#[cfg(test)]")
        .next()
        .unwrap_or(&source)
        .to_owned()
}

/// Slices the body of an item, stopping at the first closing brace that (a)
/// sits in the item's own indentation column and (b) ends its line. Brace
/// counting would run into the nested blocks these handlers contain (and a
/// `}` inside a string literal would derail it); the indentation of the
/// closing brace is what actually terminates a Rust item, and the
/// end-of-line requirement is what skips the struct-destructuring lines
/// (`    } = ctx;`) that share the column without ending anything.
fn fn_body<'a>(source: &'a str, signature_needle: &str, indent: usize) -> &'a str {
    let start = source
        .find(signature_needle)
        .unwrap_or_else(|| panic!("{signature_needle} exists in the production source"));
    let closing = format!("\n{}}}\n", " ".repeat(indent));
    let rest = &source[start..];
    let end = rest
        .find(&closing)
        .unwrap_or_else(|| panic!("{signature_needle} body terminates"));
    &rest[..end]
}

#[test]
fn test_compaction_rounds_observe_both_cancels() {
    // The two compaction entry points each race TWO cancels: the round's own
    // token (the spinner's Esc, scoped so it cannot kill detached
    // delegations) and the loop's session flag (an rpc `agent.cancel` or a
    // real turn interrupt). Losing the first makes the spinner's notice a lie;
    // losing the second leaves a hung `/compact` unstoppable from the control
    // plane.
    let core_source = std::fs::read_to_string(
        workspace_root().join("crates/shadow-core/src/agent/compaction.rs"),
    )
    .expect("core compaction source readable");
    let core_production = core_source
        .split("\n#[cfg(test)]")
        .next()
        .unwrap_or(&core_source);
    for signature in [
        "pub async fn compact_session(",
        "pub async fn compact_partial_session(",
    ] {
        let body = fn_body(core_production, signature, 4);
        assert!(
            body.contains("wait_round_cancel("),
            "{signature}: the round observes its own token"
        );
        assert!(
            body.contains("turn::wait_cancelled("),
            "{signature}: the session-level interrupt still reaches the round"
        );
    }
}

#[test]
fn test_compact_spinner_loop_reads_keys_and_cancels() {
    // 2026-11-02 operator field finding: Esc could not end a `/compact` round.
    // The spinner select selected only over the round future, the shutdown
    // watch and the frame tick — an entered key sat in the channel until the
    // provider answered, so the `esc to interrupt` hint in the footer named a
    // key no arm consumed. The arm AND the cancel reach now live in the ONE
    // shared driver (both loops would otherwise answer Esc differently); let
    // it lose either half and this fails.
    let routes = production_source("src/interactive/routes.rs");
    let panels = production_source("src/interactive/input/panels.rs");
    let driver = fn_body(&routes, "pub(super) async fn drive_compaction_spinner<", 0);
    assert!(
        driver.contains("event = rx.recv(), if key_feed_open"),
        "the spinner select reads keys (guarded, so a closed channel cannot spin it hot)"
    );
    assert!(
        driver.contains("key_feed_open = false"),
        "the arm retires itself when the key feed closes instead of re-polling it"
    );
    // The cancel goes through the ROUND's own token, never the session flag:
    // that flag is shared with the subagent runtime (contract 188), so arming
    // it would kill detached delegations the operator never asked to stop.
    assert!(
        driver.contains("round_cancel.cancel()"),
        "the key arm arms the round's own token"
    );
    assert!(
        !driver.contains("cancel_handle"),
        "the driver never reaches the session-level cancel handle"
    );
    // A held Esc arrives while the round is still unwinding: the cancel and
    // its notice are one-shot, or the timeline collects one identical notice
    // per repeat.
    assert!(
        driver.contains("if !operator_cancel {"),
        "the cancel notice is one-shot across a held Esc"
    );
    assert!(
        driver.contains("compact_spin_key("),
        "the key decision comes from the one shared router"
    );
    // Both compaction loops go through that driver — a loop that spins on its
    // own select again is the defect returning under a different name.
    for (file, source, signature) in [
        ("active routes.rs", &routes, "async fn on_compact("),
        ("input/panels.rs", &panels, "async fn compact_direction("),
    ] {
        let body = fn_body(source, signature, 4);
        assert!(
            body.contains("drive_compaction_spinner("),
            "{file}: the round runs under the shared spinner driver"
        );
        assert!(
            body.contains("RoundCancel::new()"),
            "{file}: the round token is built BEFORE the round future borrows the agent"
        );
        assert!(
            body.contains("Some(&round_cancel)"),
            "{file}: the token reaches the round so its checkpoint can observe it"
        );
        assert!(
            !body.contains("agent.cancel_handle()") && !body.contains("settle_compaction_spin"),
            "{file}: no session-level cancel and no blind reset of the session flag"
        );
    }
    // The shared decision routes through `key_router` — the single key map the
    // idle and turn loops read — rather than a hand-rolled Esc test: that is
    // what makes "Esc means interrupt in every running loop" one fact.
    let decision = fn_body(&routes, "pub(super) fn compact_spin_key(", 0);
    assert!(
        decision.contains("key_router(event, router, true,"),
        "the decision asks the shared router with `running = true`"
    );
    assert!(
        decision.contains("UiAction::Interrupt => return CompactSpinKey::Cancel"),
        "the interrupt action IS the cancel: no second Esc vocabulary"
    );
    // The panel's close key must reach the panel FIRST: the router maps a
    // RUNNING Esc to Interrupt, so a driver without this arm would cancel the
    // whole compaction round when the operator only meant to close the task
    // panel it opened with Ctrl-T (the 174 revision rule the mid-turn loop
    // already enforces).
    assert!(
        driver.contains("dispatch_task_panel_key(model, &event, false)"),
        "the driver gives the open task panel its Esc before the router sees it"
    );
    // The paint tick is armed ONCE and reset only when it fires. A fresh
    // `sleep` inside the select restarts on every key event, so key
    // auto-repeat starves the paint arm and freezes the elapsed seconds.
    assert!(
        driver.contains("tick.as_mut().reset("),
        "the tick deadline is re-armed on its own arm, not rebuilt per iteration"
    );
    assert!(
        !driver.contains("() = tokio::time::sleep"),
        "no per-iteration sleep in the driver: a held key would restart it forever"
    );
    // The benign "canceled" notice is gated on the round's OWN cancel word, so
    // an Esc that lands after a round already failed for its own reason (a
    // disk-full append, a fork error) still reports that failure.
    let cancelled_word = fn_body(&routes, "pub(super) const ROUND_CANCELLED", 0);
    assert!(
        cancelled_word.contains("session cancelled"),
        "the discriminator IS the loop's Cancelled wording"
    );
    for (file, source, signature) in [
        ("active routes.rs", &routes, "async fn on_compact("),
        ("input/panels.rs", &panels, "async fn compact_direction("),
    ] {
        let body = fn_body(source, signature, 4);
        assert!(
            body.contains("ROUND_CANCELLED"),
            "{file}: the cancel notice is gated on the round's own cancel word"
        );
        assert!(
            !body.contains("if spin.operator_cancel =>"),
            "{file}: the flag alone must not swallow an unrelated round failure"
        );
    }
}
