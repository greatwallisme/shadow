//! Contract 034 scenarios: CLI stability, versioned breaking changes,
//! session migration, upstream compatibility.

use serde_json::json;
use shadow_contract::UpstreamChange;
use shadow_contract::migration::session_migrations;
use shadow_contract::{BreakingChange, ChangeLog, Surface};
use shadow_contract::{baseline, cli_surface, migrate_header, migrate_session_lines};
use shadow_contract::{regression_report, upstream_regression};
use shadow_protocol::CURRENT_SESSION_VERSION;

#[test]
fn test_regression_report_detects_drift() {
    // Regression-engine semantics: the frozen snapshot must compare
    // compatible with itself; drift in any direction must be reported.
    // (The lifecycle-selected freeze gate `test_cli_contract_stable` is
    // the live-surface comparison in `shadow-cli/tests/cli_contract.rs`.)
    let frozen = cli_surface();
    let report = regression_report(&frozen, &frozen);
    assert!(report.compatible, "drift: {:?}", report.drift);

    // A removed flag is drift.
    let mut drifted = frozen.clone();
    drifted.commands[0].flags.pop();
    let report = regression_report(&frozen, &drifted);
    assert!(!report.compatible);
    assert!(report.drift.iter().any(|d| d.contains("flags changed")));

    // An added command is drift (must ship via versioned release).
    let mut added = frozen.clone();
    added.commands.push(shadow_contract::CliCommand {
        name: "brand-new".to_owned(),
        flags: vec![],
    });
    let report = regression_report(&frozen, &added);
    assert!(!report.compatible);
    assert!(report.drift.iter().any(|d| d.contains("command added")));
}

#[test]
fn test_session_version22_registration_and_roundtrip() {
    // Contract 219: the v22 additive step is registered (identity on the
    // header) and the changelog names it; a `tool_call_started` line and a
    // duration-bearing `tool_result` line ride migration VERBATIM (no data
    // transform), and a synthetic header one past CURRENT_SESSION_VERSION is refused with
    // UnknownVersion.
    assert_eq!(CURRENT_SESSION_VERSION, 36);
    let migrations = shadow_contract::migration::session_migrations();
    let step = migrations
        .iter()
        .find(|step| step.change.version == 22)
        .expect("the v22 step is registered");
    assert!(
        step.automatic.contains("tool_call_started"),
        "the step describes the additive kind: {}",
        step.automatic
    );
    let lines = [
        r#"{"format":"shadow-session","version":22,"session_id":"s","created_at":"2026-01-01T00:00:00Z","parent_id":null,"model":"m"}"#.to_owned(),
        r#"{"seq":1,"ts":"2026-01-01T00:00:01Z","turn_id":"t1","kind":{"type":"tool_call_started","call_id":"c1","tool_name":"bash"}}"#.to_owned(),
        r#"{"seq":2,"ts":"2026-01-01T00:00:02Z","turn_id":"t1","kind":{"type":"tool_result","call_id":"c1","ok":true,"reference":"ok","duration_ms":1500}}"#.to_owned(),
    ];
    let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
    let migrated = migrate_session_lines(&refs).expect("a v22 file loads");
    assert_eq!(migrated.len(), 3, "header + two events, nothing dropped");
    assert_eq!(migrated[1], lines[1], "the started line survives verbatim");
    assert_eq!(migrated[2], lines[2], "the duration line survives verbatim");
    let event: shadow_protocol::Event =
        serde_json::from_str(&migrated[1]).expect("the started line deserializes");
    assert_eq!(
        event.kind.min_session_version(),
        22,
        "the start family is v22 vocabulary"
    );
    let future = json!({
        "format": "shadow-session",
        "version": 37,
        "session_id": "s",
        "created_at": "2026-01-01T00:00:00Z",
        "parent_id": null,
        "model": "m"
    })
    .to_string();
    let refused = migrate_header(&future).expect_err("v37 must be refused with UnknownVersion");
    assert!(matches!(
        &refused,
        shadow_contract::migration::MigrationError::UnknownVersion { .. }
    ));
}

#[test]
fn test_session_version23_registration_and_roundtrip() {
    // Contract 217: the v23 additive step is registered (identity on the
    // header) and the changelog names it; a `skill_activated` line and a
    // `skill_tool_denied` line ride migration VERBATIM (no data
    // transform), and a synthetic header one past CURRENT_SESSION_VERSION is refused with
    // UnknownVersion.
    assert_eq!(CURRENT_SESSION_VERSION, 36);
    let migrations = shadow_contract::migration::session_migrations();
    let step = migrations
        .iter()
        .find(|step| step.change.version == 23)
        .expect("the v23 step is registered");
    assert!(
        step.automatic.contains("skill_activated") && step.automatic.contains("skill_tool_denied"),
        "the step describes the additive kinds: {}",
        step.automatic
    );
    assert_eq!(
        shadow_contract::shipped_changelog().latest_version(Surface::Session),
        36
    );
    let lines = [
        r#"{"format":"shadow-session","version":23,"session_id":"s","created_at":"2026-01-01T00:00:00Z","parent_id":null,"model":"m"}"#.to_owned(),
        r#"{"seq":1,"ts":"2026-01-01T00:00:01Z","turn_id":"t1","kind":{"type":"skill_activated","skill":"refactor","source":"read","allowed_tools":["read","grep"]}}"#.to_owned(),
        // Contract 234's v33 step REWRITES the retired `skill_tool_denied`
        // kind into a neutral `debug_trace` instead of dropping the line:
        // seq continuity is a load-time invariant, so a retired kind must
        // leave the row count unchanged.
        r#"{"seq":2,"ts":"2026-01-01T00:00:02Z","turn_id":"t1","kind":{"type":"skill_tool_denied","call_id":"c1","tool_name":"bash","skill":"refactor"}}"#.to_owned(),
    ];
    let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
    let migrated = migrate_session_lines(&refs).expect("a v23 file loads at v33");
    assert_eq!(migrated.len(), 3, "header + two events, nothing dropped");
    assert!(
        !migrated[2].contains("\"type\":\"skill_tool_denied\""),
        "the retired KIND is gone from the wire form: {}",
        migrated[2]
    );
    assert!(
        migrated[2].contains("\"type\":\"debug_trace\""),
        "the rewrite lands in the neutral trace kind: {}",
        migrated[2]
    );
    let rewritten: serde_json::Value =
        serde_json::from_str(&migrated[2]).expect("the rewritten row still parses");
    assert_eq!(
        rewritten.get("seq").and_then(serde_json::Value::as_u64),
        Some(2),
        "the row keeps its seq (continuity is a load invariant): {rewritten}"
    );
    assert_eq!(
        migrated[1], lines[1],
        "the activation line survives verbatim"
    );
    assert_ne!(
        migrated[2], lines[2],
        "the retired denial line is rewritten, not carried verbatim"
    );
    let event: shadow_protocol::Event =
        serde_json::from_str(&migrated[1]).expect("the activation line deserializes");
    assert_eq!(
        event.kind.min_session_version(),
        23,
        "the skill family is v23 vocabulary"
    );
    let future = json!({
        "format": "shadow-session",
        "version": 37,
        "session_id": "s",
        "created_at": "2026-01-01T00:00:00Z",
        "parent_id": null,
        "model": "m"
    })
    .to_string();
    let refused = migrate_header(&future).expect_err("v37 must be refused with UnknownVersion");
    assert!(matches!(
        &refused,
        shadow_contract::migration::MigrationError::UnknownVersion { .. }
    ));
}

#[test]
fn test_retired_skill_denied_rewrite_carries_no_internal_id() {
    // Operator report 2026-11-06 (bug2.md): the rewritten row lands in the
    // user's session file (and the audit projection), so its message is
    // runtime text. It states the historical fact only; contract ids belong
    // in source comments.
    let lines = [
        r#"{"format":"shadow-session","version":23,"session_id":"s","created_at":"2026-01-01T00:00:00Z","parent_id":null,"model":"m"}"#.to_owned(),
        r#"{"seq":2,"ts":"2026-01-01T00:00:02Z","turn_id":"t1","kind":{"type":"skill_tool_denied","call_id":"c1","tool_name":"bash","skill":"refactor"}}"#.to_owned(),
    ];
    let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
    let migrated = migrate_session_lines(&refs).expect("a v23 file loads");
    let rewritten: serde_json::Value =
        serde_json::from_str(&migrated[1]).expect("the rewritten row parses");
    let message = rewritten
        .get("kind")
        .and_then(|kind| kind.get("message"))
        .and_then(serde_json::Value::as_str)
        .expect("the rewrite carries a message");
    assert!(
        message.contains("refactor") && message.contains("bash") && message.contains("c1"),
        "the historical fact stays (skill / tool / call): {message}"
    );
    for marker in [
        "contract",
        "REQ-SHADOW",
        "第三方评审",
        "评审",
        "批次",
        "合约",
        "契约",
        "§",
    ] {
        assert!(
            !message.contains(marker),
            "the rewrite message carries internal bookkeeping ({marker}): {message}"
        );
    }
}

#[test]
fn test_v21_file_loads_under_v22() {
    // Contract 219: a v21 file (no start records, no durations) loads under
    // the v22 reader — the header rides the identity step, the event
    // survives verbatim, and the additive field's absence deserializes as
    // None (no fake zeros).
    let lines = [
        r#"{"format":"shadow-session","version":21,"session_id":"s","created_at":"2026-01-01T00:00:00Z","parent_id":null,"model":"m"}"#.to_owned(),
        r#"{"seq":1,"ts":"2026-01-01T00:00:01Z","turn_id":"t1","kind":{"type":"tool_result","call_id":"c1","ok":true,"reference":"legacy"}}"#.to_owned(),
    ];
    let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
    let migrated = migrate_session_lines(&refs).expect("a v21 file loads");
    let header: serde_json::Value =
        serde_json::from_str(&migrated[0]).expect("migrated header parses");
    assert_eq!(header["version"], 36, "header rides to the current version");
    assert_eq!(migrated[1], lines[1], "event line preserved verbatim");
    let event: shadow_protocol::Event =
        serde_json::from_str(&migrated[1]).expect("the legacy result reads");
    assert!(
        matches!(
            &event.kind,
            shadow_protocol::EventKind::ToolResult {
                duration_ms: None,
                ..
            }
        ),
        "absent duration reads as None"
    );
}

#[test]
fn test_shipped_changelog_registered() {
    // The change log ships with the real v1 baseline (the session v0→v1
    // migration that exists in migrate_header), not as an empty framework:
    // a reader asking "what broke in v1" gets the actual answer.
    let log = shadow_contract::shipped_changelog();
    assert_eq!(
        log.latest_version(shadow_contract::Surface::Session),
        CURRENT_SESSION_VERSION
    );
    // Contract 165 registered the CLI v3 extension (`audit`); contract 193
    // cleanup registered v6 (`gc`, additive with `--dry-run`); contract 232
    // registered v7 (the global `--add-dir` flag); the 2026-10-09 revision
    // registered v8 (the session flags de-globalized to their placements);
    // REQ-SHADOW-040 registered v9 (the `vault` management command); the
    // 2026-10-13 HLD §2.4 revision registered v10 (`audit --format
    // jsonl|csv`); REQ-SHADOW-047 registered v11 (the `stats` command).
    assert_eq!(log.latest_version(shadow_contract::Surface::Cli), 11);
    assert!(
        log.steps()
            .iter()
            .any(|s| s.change.surface == shadow_contract::Surface::Session),
        "the shipped session migration must be registered"
    );
    // Contract 193: the config surface registers its first post-freeze
    // change — the additive `[features]` section with the
    // `features.checkpointing` switch (config v1→v2).
    assert_eq!(
        log.latest_version(shadow_contract::Surface::Config),
        2,
        "the config schema change is version-registered, never silent"
    );
    assert!(
        log.steps().iter().any(|s| {
            s.change.surface == shadow_contract::Surface::Config && s.change.version == 2
        }),
        "the shipped config registration must be present"
    );
    // Six-surface ledger completion (the structural invariant, not just a
    // comment): every frozen surface — Session, Cli, Sdk, Config,
    // Permission, Mcp — must have a v1 baseline registered so a future
    // breaking change registers as v2 against a real baseline, never as a
    // pretending v1.
    for surface in [
        shadow_contract::Surface::Session,
        shadow_contract::Surface::Cli,
        shadow_contract::Surface::Sdk,
        shadow_contract::Surface::Config,
        shadow_contract::Surface::Permission,
        shadow_contract::Surface::Mcp,
    ] {
        assert!(
            log.latest_version(surface) >= 1,
            "surface {surface:?} must have a v1 baseline registered (six-surface ledger)"
        );
    }
}

#[test]
fn test_breaking_change_versioned() {
    // A breaking change without an automatic migration is rejected.
    let mut log = ChangeLog::new();
    let err = log.register(
        BreakingChange {
            version: 1,
            surface: Surface::Cli,
            description: "rename --json".to_owned(),
        },
        "   ",
    );
    assert!(err.is_err());

    // A properly versioned change registers with its migration and old
    // versions migrate automatically (represented by the step).
    log.register(
        BreakingChange {
            version: 2,
            surface: Surface::Cli,
            description: "--json becomes --report".to_owned(),
        },
        "cli: --json aliases to --report; no user action needed",
    )
    .expect("valid registration");
    log.register(
        BreakingChange {
            version: 1,
            surface: Surface::Session,
            description: "initial".to_owned(),
        },
        "session: v0 -> v1 defaults",
    )
    .expect("valid registration");
    assert_eq!(log.latest_version(Surface::Cli), 2);
    assert_eq!(log.steps().len(), 2);

    // Version regression on the same surface is rejected.
    let err = log.register(
        BreakingChange {
            version: 2,
            surface: Surface::Cli,
            description: "duplicate v2".to_owned(),
        },
        "valid migration text",
    );
    assert!(err.is_err());
}

#[test]
fn test_session_format_migration() {
    // A v0 header (no model, version 0) migrates to current with defaults,
    // and events are preserved verbatim.
    let header = json!({
        "format": "shadow-session",
        "version": 0,
        "session_id": "s-1",
        "created_at": "2026-08-15T00:00:00Z",
        "parent_id": null,
    })
    .to_string();
    let events = vec![
        header.as_str(),
        r#"{"seq":1,"ts":"2026-08-15T00:00:01Z","turn_id":"t1","kind":{"type":"user_prompt","text":"hi"}}"#,
    ];
    let migrated = migrate_session_lines(&events).expect("migration succeeds");
    assert_eq!(migrated.len(), 2);
    let header_value: serde_json::Value =
        serde_json::from_str(&migrated[0]).expect("header is json");
    assert_eq!(
        header_value["version"].as_u64(),
        Some(u64::from(CURRENT_SESSION_VERSION))
    );
    assert_eq!(header_value["model"].as_str(), Some(""));
    // Events preserved verbatim, none lost.
    assert_eq!(migrated[1], events[1]);

    // Migration steps recorded on direct header migration.
    let direct = migrate_header(&header).expect("header migrates");
    assert!(!direct.applied.is_empty());
}

#[test]
fn test_unknown_version_rejected() {
    let future = u64::from(CURRENT_SESSION_VERSION) + 1;
    let header = json!({
        "format": "shadow-session",
        "version": future,
        "session_id": "s-future",
        "created_at": "2026-08-15T00:00:00Z",
    })
    .to_string();
    let err = migrate_header(&header).expect_err("future version must be rejected");
    assert!(err.to_string().contains("newer than supported"));
}

#[test]
fn test_upstream_baseline_owners_exist_and_cover_adapters() {
    // The baseline is only a real gate when its owner paths point at code
    // that exists and every shipped adapter is claimed by an entry: an
    // adapter without a baseline entry is untracked drift by definition.
    let entries = baseline();
    for entry in &entries {
        let owner = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join(&entry.owner);
        assert!(
            owner.exists(),
            "baseline owner path does not exist: {} (provider {})",
            entry.owner,
            entry.provider
        );
    }
    let provider_src =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../crates/shadow-provider/src");
    let tracked: Vec<&str> = entries.iter().map(|e| e.provider.as_str()).collect();
    // The adapter set is enumerated from the filesystem (contract N-4,
    // 2026-10-05 批3c修订): a fixed-name triple let a future adapter escape
    // the coverage gate — the exact drift this test exists to catch.
    let mut adapters: Vec<String> = std::fs::read_dir(&provider_src)
        .expect("provider src dir reads")
        .filter_map(std::result::Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .filter_map(|path| {
            path.file_name()
                .map(|name| name.to_string_lossy().into_owned())
        })
        .collect();
    adapters.sort();
    assert!(
        !adapters.is_empty(),
        "the provider adapter enumeration must not come back empty"
    );
    for adapter in &adapters {
        assert!(
            tracked.contains(&adapter.as_str()),
            "provider adapter `{adapter}` has no upstream baseline entry"
        );
        assert!(
            provider_src.join(adapter).exists(),
            "baseline references adapter dir that is missing: {adapter}"
        );
    }
}

#[test]
fn test_upstream_change_mapped() {
    // A provider API field change maps to its owner module in the baseline.
    let entries = baseline();
    assert!(
        entries
            .iter()
            .any(|b| b.provider == "anthropic" && b.owner.contains("shadow-provider"))
    );

    let change = UpstreamChange {
        provider: "openai".to_owned(),
        detail: "field renamed: finish_reason -> stop_reason".to_owned(),
    };
    let report = upstream_regression(&entries, &[change]);
    assert!(report.passed);
    assert!(
        report
            .dispositions
            .iter()
            .any(|d| d.contains("mapped") && d.contains("shadow-provider/src/openai"))
    );
}

#[test]
fn test_upstream_regression_fails() {
    // Drift on a provider absent from the baseline is unmapped: the
    // upstream compatibility gate fails and exits non-zero (the harness
    // treats `passed == false` as a failing gate).
    let entries = baseline();
    let change = UpstreamChange {
        provider: "brand-new-provider".to_owned(),
        detail: "behavior drift: streaming chunks coalesced".to_owned(),
    };
    let report = upstream_regression(&entries, &[change]);
    assert!(!report.passed);
    assert!(report.dispositions.iter().any(|d| d.contains("unmapped")));
}

#[test]
fn test_session_version_two_registered_and_v1_loads() {
    // Contract 137: the v2 session extension (additive reasoning_delta event
    // kind) is registered in the shipped changelog; a v1 header still loads
    // and migrates forward through the additive identity steps with its
    // header content preserved.
    let log = shadow_contract::shipped_changelog();
    assert!(
        log.steps()
            .iter()
            .any(|step| { step.change.surface == Surface::Session && step.change.version == 2 }),
        "the session v2 extension is registered"
    );
    let v1 = json!({
        "format": "shadow-session",
        "version": 1,
        "session_id": "s",
        "created_at": "2026-01-01T00:00:00Z",
        "parent_id": null,
        "model": "m"
    })
    .to_string();
    let migrated = migrate_header(&v1).expect("v1 header migrates");
    assert_eq!(
        migrated.applied.first(),
        Some(&2),
        "the v1->v2 additive step applies first"
    );
    assert_eq!(migrated.header["model"], "m", "header content is preserved");
}

#[test]
fn test_session_version_three_registered_and_v2_loads_216() {
    test_session_version_three_registered_and_v2_loads();
}

#[test]
fn test_session_version_three_registered_and_v2_loads() {
    // Contracts 141/150/169/155/027-rev/181/184(+revision)/187/190/192/193/199:
    // the session surface is at v16 (additive bash_exec, then turn_usage event
    // kinds, then the permission_request `text` field, then the
    // reasoning_text/assistant_text whole-block kinds, then the compaction
    // `summary` field, then the tool_result image reference form, then the
    // hook_failed record, then the hook_context_injected record, then the
    // subagent observability origin field and kinds, then the usage-kind
    // attribution deduplication of review fix 187-F23, then the cache
    // observability kind and usage fields of contract 190, then the
    // resume-surface metadata kinds of contract 192, then the
    // file_checkpoint kind of contract 193, then the compaction
    // mode/pivot_seq fields of contract 199, then the additive
    // summary/preview fields of contract 204's 2026-09-17 revision); a v2 header
    // still loads and migrates through the identity steps, and the
    // changelog registers the shipped extensions. Versions are pinned to
    // literals: these ARE the v2->..->v22 steps.
    assert_eq!(CURRENT_SESSION_VERSION, 36);
    assert_eq!(
        shadow_contract::shipped_changelog().latest_version(Surface::Session),
        36
    );
    let v2 = json!({
        "format": "shadow-session",
        "version": 2,
        "session_id": "s",
        "created_at": "2026-01-01T00:00:00Z",
        "parent_id": null,
        "model": "m"
    })
    .to_string();
    let migrated = migrate_header(&v2).expect("v2 header migrates");
    assert_eq!(
        migrated.applied,
        vec![
            3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25,
            26, 27, 28, 29, 30, 31, 32, 33, 34, 35, 36
        ],
        "the v2->..->v36 identity steps apply"
    );
    assert_eq!(migrated.header["version"], 36);
    assert_eq!(migrated.header["model"], "m", "header content is preserved");
}

/// One sample kind per post-v1 vocabulary step (the serde roundtrip face
/// of the version registration test).
fn versioned_kinds() -> Vec<shadow_protocol::EventKind> {
    vec![
        shadow_protocol::EventKind::StreamRetried {
            attempt: 1,
            max_retries: 3,
        },
        shadow_protocol::EventKind::WorkspaceDirsChanged {
            dirs: vec!["/tmp/additional".to_owned()],
        },
        shadow_protocol::EventKind::SkillActivated {
            skill: "refactor".to_owned(),
            source: "read".to_owned(),
            allowed_tools: vec!["read".to_owned(), "grep".to_owned()],
        },
        shadow_protocol::EventKind::ReasoningText {
            text: "thought".to_owned(),
        },
        shadow_protocol::EventKind::AssistantText {
            index: 0,
            text: "reply".to_owned(),
        },
        shadow_protocol::EventKind::SessionTitleSet {
            title: "fix login bug".to_owned(),
            source: "user".to_owned(),
        },
        shadow_protocol::EventKind::SessionClosed {
            reason: "quit".to_owned(),
        },
        shadow_protocol::EventKind::FileCheckpoint {
            source: shadow_protocol::FILE_CHECKPOINT_SOURCE_TURN.to_owned(),
            files: vec![shadow_protocol::FileCheckpointEntry {
                path: "src/lib.rs".to_owned(),
                hash: Some("deadbeef".to_owned()),
                mode: Some(0o644),
            }],
        },
    ]
}

#[test]
fn test_session_version_registration_ledger_roundtrip_216() {
    test_session_version_registration_ledger_roundtrip();
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one assertion block per shipped schema version; the registration ledger test reads as a linear ledger"
)]
fn test_session_version_registration_ledger_roundtrip() {
    // Contracts 155 + 027-rev + 181 + 184(+revision) + 190 + 192: v6 registers
    // the two whole-block kinds, v7 the compaction `summary` field, v8 the
    // tool_result image reference form, v9 the hook_failed record and v10
    // the hook_context_injected record, the v11 subagent-observability
    // step (origin field + usage/cache-guard kinds), the v12 usage-kind
    // attribution-dedup step (review fix 187-F23), the v13 cache
    // observability step (cache_break_alert kind + turn_usage diagnostic
    // fields) and the v14 resume-surface step (session_title_set +
    // session_closed kinds) and the v15 checkpointing step (the
    // file_checkpoint kind) and the v16 partial-compaction step (the
    // compaction mode/pivot_seq fields) in BOTH the migration registry and
    // the versioning changelog (pinned to literals — these ARE the v5->v6
    // ... v19->v20 steps) and the v21 stream-retry step in BOTH registries
    // (pinned to literals — these ARE the v5->v6
    // ... v19->v20->v21->v22 steps); the kinds roundtrip through serde snake_case
    // tagging; a synthetic header one past CURRENT_SESSION_VERSION is refused with VersionTooNew
    // (protection, not silent skip).
    assert_eq!(CURRENT_SESSION_VERSION, 36);
    let migrations = shadow_contract::migration::session_migrations();
    assert!(
        migrations.iter().any(|step| step.change.version == 6),
        "migration registry carries the v6 additive step"
    );
    assert!(
        migrations.iter().any(|step| step.change.version == 7),
        "migration registry carries the v7 compaction-summary step"
    );
    assert!(
        migrations.iter().any(|step| step.change.version == 8),
        "migration registry carries the v8 image-reference step"
    );
    assert!(
        migrations.iter().any(|step| step.change.version == 9),
        "migration registry carries the v9 hook_failed step"
    );
    assert!(
        migrations.iter().any(|step| step.change.version == 10),
        "migration registry carries the v10 hook_context_injected step"
    );
    assert!(
        migrations.iter().any(|step| step.change.version == 11),
        "migration registry carries the v11 subagent-observability step"
    );
    assert!(
        migrations.iter().any(|step| step.change.version == 12),
        "migration registry carries the v12 usage-attribution-dedup step"
    );
    assert!(
        migrations.iter().any(|step| step.change.version == 13),
        "migration registry carries the v13 cache-observability step"
    );
    assert!(
        migrations.iter().any(|step| step.change.version == 14),
        "migration registry carries the v14 resume-surface step"
    );
    assert!(
        migrations.iter().any(|step| step.change.version == 15),
        "migration registry carries the v15 checkpointing step"
    );
    assert!(
        migrations.iter().any(|step| step.change.version == 16),
        "migration registry carries the v16 partial-compaction step"
    );
    assert!(
        migrations.iter().any(|step| step.change.version == 17),
        "migration registry carries the v17 lsp_diagnostics step"
    );
    assert!(
        migrations.iter().any(|step| step.change.version == 18),
        "migration registry carries the v18 lsp_diagnostics summary/preview step"
    );
    assert!(
        migrations.iter().any(|step| step.change.version == 19),
        "migration registry carries the v19 startup_profile header step"
    );
    assert!(
        migrations.iter().any(|step| step.change.version == 20),
        "migration registry carries the v20 fan-out attribution origin step"
    );
    assert!(
        migrations.iter().any(|step| step.change.version == 21),
        "migration registry carries the v21 stream_retried step"
    );
    assert!(
        migrations.iter().any(|step| step.change.version == 22),
        "migration registry carries the v22 tool_call_started step"
    );
    assert!(
        migrations.iter().any(|step| step.change.version == 23),
        "migration registry carries the v23 skill-boundary step"
    );
    assert_eq!(
        shadow_contract::shipped_changelog().latest_version(Surface::Session),
        36,
        "changelog latest session version is the literal 36"
    );
    for kind in versioned_kinds() {
        let event = shadow_protocol::Event {
            seq: 1,
            ts: chrono::Utc::now(),
            turn_id: "turn-1".to_owned(),
            kind: kind.clone(),
            origin: None,
        };
        let json = serde_json::to_string(&event).expect("serializes");
        let tag = event.kind.type_name();
        assert!(json.contains(&format!(r#""type":"{tag}""#)), "{json}");
        let back: shadow_protocol::Event =
            serde_json::from_str(&json).expect("roundtrip deserializes");
        assert_eq!(back.kind, kind);
    }
    let future = json!({
        "format": "shadow-session",
        "version": 37,
        "session_id": "s",
        "created_at": "2026-01-01T00:00:00Z",
        "parent_id": null,
        "model": "m"
    })
    .to_string();
    let refused = migrate_header(&future)
        .expect_err("v37 must be refused with UnknownVersion, not silently loaded");
    assert!(
        matches!(
            &refused,
            shadow_contract::migration::MigrationError::UnknownVersion {
                found: 37,
                current: 36
            }
        ),
        "wrong refusal shape: {refused:?}"
    );
}

#[test]
fn test_session_version_v13_216() {
    test_session_version_v13();
}

#[test]
fn test_session_version_v13() {
    // Contract 190: the wire stepped to v13 — the migration chain carries
    // the v12->v13 step (the cache_break_alert kind plus the turn_usage
    // diagnostic fields) and a v12 header migrates applying exactly that
    // step. Contracts 192/193/199/204 later stepped the constant to v14/v15/v16/v17/v18
    // (the resume-surface metadata kinds / the file_checkpoint kind / the
    // compaction mode/pivot_seq fields / the 205 startup_profile header
    // field / the fan-out attribution origin field rides v20 / the
    // stream_retried kind rides v21); the v13
    // step itself is unchanged and a v12 header must still apply exactly
    // [13, 14, 15, 16, 17, 18, 19, 20, 21, 22] — the identity tail (the 204
    // lsp_diagnostics kind rides v17, its notice fields v18, the 205
    // header field rides v19, the origin field rides v20, the 216
    // stream-retry face rides v21, the 219 start-observability face
    // rides v22).
    assert_eq!(CURRENT_SESSION_VERSION, 36);
    let migrations = shadow_contract::migration::session_migrations();
    assert!(
        migrations.iter().any(|step| step.change.version == 13),
        "migration chain contains the v12->v13 step"
    );
    let v12 = json!({
        "format": "shadow-session",
        "version": 12,
        "session_id": "s",
        "created_at": "2026-01-01T00:00:00Z",
        "parent_id": null,
        "model": "m"
    })
    .to_string();
    let migrated = migrate_header(&v12).expect("v12 header migrates");
    assert_eq!(
        migrated.applied,
        vec![
            13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31, 32, 33, 34,
            35, 36
        ],
        "exactly the v13..v36 steps apply (v33 is the destructive skill_tool_denied rewrite)"
    );
    assert_eq!(migrated.header["version"], 36);
}

#[test]
fn test_v7_session_migrates_to_v8_untouched_216() {
    test_v7_session_migrates_to_v8_untouched();
}

#[test]
fn test_v7_session_migrates_to_v8_untouched() {
    // Contract 181 + 184 + 187 + 190 + 192 + 193: a v7 session file (no image
    // fields, no hook records, no subagent records) migrates to the current
    // version through the registered identity steps — every event
    // preserved verbatim, the additive forms deserializing cleanly when
    // absent (the additive default).
    assert_eq!(CURRENT_SESSION_VERSION, 36);
    let v7_header = json!({
        "format": "shadow-session",
        "version": 7,
        "session_id": "s",
        "created_at": "2026-01-01T00:00:00Z",
        "parent_id": null,
        "model": "m"
    })
    .to_string();
    let event_line = r#"{"seq":1,"ts":"2026-01-01T00:00:01Z","turn_id":"t1","kind":{"type":"tool_result","call_id":"c1","ok":true,"reference":"plain text result"}}"#;
    let lines = vec![v7_header.as_str(), event_line];
    let migrated = migrate_session_lines(&lines).expect("v7 file migrates");
    assert_eq!(migrated.len(), 2, "header + event, nothing dropped");
    let header: serde_json::Value =
        serde_json::from_str(&migrated[0]).expect("migrated header parses");
    assert_eq!(
        header["version"], 36,
        "header bumped to the current version"
    );
    assert_eq!(migrated[1], event_line, "event line preserved verbatim");
    // The image reference form itself roundtrips (absent in v7 lines, but
    // the v8 reader must accept it cleanly when present).
    let image_line = r#"{"seq":2,"ts":"2026-01-01T00:00:02Z","turn_id":"t1","kind":{"type":"tool_result","call_id":"c2","ok":true,"reference":{"type":"image","media_type":"image/png","data":"aGVsbG8="}}}"#;
    let event: shadow_protocol::Event =
        serde_json::from_str(image_line).expect("image reference deserializes");
    assert!(
        matches!(event.kind, shadow_protocol::EventKind::ToolResult { .. }),
        "tool_result with image reference parses"
    );
}

#[test]
fn test_v10_session_reads_unchanged() {
    // Contract 187: a v10 session file (no origin keys) loads through the
    // registered identity steps with every event byte-identical — the
    // additive origin field deserializes to None when absent, and the
    // v10->v11 step is header-identity only.
    let v10_header = json!({
        "format": "shadow-session",
        "version": 10,
        "session_id": "s",
        "created_at": "2026-01-01T00:00:00Z",
        "parent_id": null,
        "model": "m"
    })
    .to_string();
    let event_line = r#"{"seq":1,"ts":"2026-01-01T00:00:01Z","turn_id":"t1","kind":{"type":"steer","instruction":"go"}}"#;
    let lines = vec![v10_header.as_str(), event_line];
    let migrated = migrate_session_lines(&lines).expect("v10 file loads");
    assert_eq!(migrated.len(), 2, "header + event, nothing dropped");
    let header: serde_json::Value =
        serde_json::from_str(&migrated[0]).expect("migrated header parses");
    assert_eq!(header["version"], 36, "header rides to the current version");
    assert_eq!(migrated[1], event_line, "event line preserved verbatim");
    // The zero-migration read face: the line parses with origin absent.
    let event: shadow_protocol::Event = serde_json::from_str(event_line).expect("event reads");
    assert_eq!(event.origin, None, "absent origin reads as None");
}

#[test]
fn test_header_version_truncation_rejected() {
    // A corrupt or forged version that does not fit u32 must be REJECTED,
    // never truncated: `4294967296 as u32` folds to 0 and would run the
    // whole v0->current migration chain on a file the guard exists to
    // refuse (contract 034: a version the build does not understand is
    // refused with UnknownVersion — and 2^32 is as unknown as any other).
    for version in [u64::from(u32::MAX) + 1, u64::from(u32::MAX) + 2] {
        let header = json!({
            "format": "shadow-session",
            "version": version,
            "session_id": "s",
            "created_at": "2026-01-01T00:00:00Z",
            "parent_id": null,
            "model": "m"
        })
        .to_string();
        let refused = migrate_header(&header)
            .expect_err("an out-of-u32-range version must be refused, not truncated");
        assert!(
            matches!(
                &refused,
                shadow_contract::migration::MigrationError::UnknownVersion { found, .. }
                    if *found == version
            ),
            "the raw out-of-range version is reported: {refused:?}"
        );
    }
}

#[test]
fn test_header_malformed_version_rejected() {
    // A PRESENT non-integer version (negative, float, string, bool) is a
    // malformed header, never a silent v0 fold: `unwrap_or(0)` would run
    // the whole migration chain on a file whose version the build cannot
    // even read (contract 034: no fold, no truncate). A MISSING (or null)
    // version stays the v0 legacy and still migrates.
    for version in [
        serde_json::Value::from(-1),
        serde_json::Value::from(1.5),
        serde_json::Value::from("23"),
        serde_json::Value::from(true),
    ] {
        let header = json!({
            "format": "shadow-session",
            "version": version,
            "session_id": "s",
            "created_at": "2026-01-01T00:00:00Z",
            "parent_id": null,
            "model": "m"
        })
        .to_string();
        let refused = migrate_header(&header)
            .expect_err("a malformed version must be refused, not folded to v0");
        assert!(
            matches!(
                &refused,
                shadow_contract::migration::MigrationError::BadHeader(_)
            ),
            "the malformed version is a BadHeader: {refused:?}"
        );
    }
    let legacy = json!({
        "format": "shadow-session",
        "session_id": "s",
        "created_at": "2026-01-01T00:00:00Z",
        "parent_id": null
    })
    .to_string();
    let migrated = migrate_header(&legacy).expect("a MISSING version is the v0 legacy");
    assert!(
        !migrated.applied.is_empty(),
        "the v0 legacy still rides the migration chain"
    );
}

#[test]
fn test_shipped_changelog_matches_migration_registry() {
    // The two session ledgers — the user-facing changelog and the
    // migration table — must carry the SAME version set, the SAME step
    // kinds, AND the SAME descriptions. `ChangeLog::register` records the
    // `HeaderIdentity` constant, so a `StepKind::EventRewrite` step
    // shipping in the migration table WITHOUT growing the registration
    // face turns THIS assertion red — the (version, kind, description)
    // triple comparison is the mirror's enforcement, not just a
    // version-set check. Descriptions joined the comparison after the v4
    // texts silently forked for days ("turn_usage" vs "turn_usage +
    // permission_granted") — review N-2, batch 4b.
    let changelog: Vec<(u32, shadow_contract::StepKind, String)> =
        shadow_contract::shipped_changelog()
            .steps()
            .iter()
            .filter(|step| step.change.surface == Surface::Session)
            .map(|step| {
                (
                    step.change.version,
                    step.kind,
                    step.change.description.clone(),
                )
            })
            .collect();
    let registry: Vec<(u32, shadow_contract::StepKind, String)> =
        shadow_contract::migration::session_migrations()
            .iter()
            .map(|step| {
                (
                    step.change.version,
                    step.kind,
                    step.change.description.clone(),
                )
            })
            .collect();
    let expected: Vec<u32> = (1..=CURRENT_SESSION_VERSION).collect();
    let registry_versions: Vec<u32> = registry.iter().map(|(version, _, _)| *version).collect();
    assert_eq!(
        registry_versions, expected,
        "the migration table is the full chain"
    );
    assert_eq!(
        changelog, registry,
        "the two session ledgers must not diverge (versions, step kinds, and descriptions alike)"
    );
}

#[test]
fn test_upstream_excluded_area_reported_ignored() {
    // A change inside an excluded area is intentionally ignored (and does
    // not fail the gate), per the regression doc — `/v1/responses` is the
    // openai baseline's PRD §1.3 exclusion.
    let entries = baseline();
    let change = UpstreamChange {
        provider: "openai".to_owned(),
        detail: "/v1/responses endpoint appeared upstream".to_owned(),
    };
    let report = upstream_regression(&entries, &[change]);
    assert!(report.passed);
    assert!(
        report
            .dispositions
            .iter()
            .any(|d| d.contains("intentionally ignored") && d.contains("/v1/responses")),
        "the excluded-area change is ignored: {:?}",
        report.dispositions
    );

    // A change OUTSIDE the exclusion still maps to the owner.
    let tracked = UpstreamChange {
        provider: "openai".to_owned(),
        detail: "field renamed: finish_reason -> stop_reason".to_owned(),
    };
    let report = upstream_regression(&entries, &[tracked]);
    assert!(report.passed);
    assert!(
        report
            .dispositions
            .iter()
            .any(|d| d.contains("mapped") && d.contains("shadow-provider/src/openai")),
        "the tracked change maps: {:?}",
        report.dispositions
    );
}

#[test]
fn test_wire_v27_migration_and_probe() {
    // Contract 227: the v27 additive step is registered (identity on the
    // header) and names the lua_run_report kind; the changelog's session
    // surface rides to 29; a synthetic header one past CURRENT_SESSION_VERSION is refused with
    // UnknownVersion.
    assert_eq!(CURRENT_SESSION_VERSION, 36);
    let migrations = shadow_contract::migration::session_migrations();
    let step = migrations
        .iter()
        .find(|step| step.change.version == 27)
        .expect("the v27 step is registered");
    assert!(
        step.automatic.contains("lua_run_report"),
        "the step names the additive kind: {}",
        step.automatic
    );
    assert_eq!(
        shadow_contract::shipped_changelog().latest_version(Surface::Session),
        36
    );
    let future = json!({
        "format": "shadow-session",
        "version": 37,
        "session_id": "s",
        "created_at": "2026-01-01T00:00:00Z",
        "parent_id": null,
        "model": "m"
    })
    .to_string();
    let refused = migrate_header(&future).expect_err("v37 must be refused with UnknownVersion");
    assert!(matches!(
        &refused,
        shadow_contract::migration::MigrationError::UnknownVersion { .. }
    ));
}

#[test]
fn test_v28_registered_in_migration_chain() {
    // Contract 232: the v28 additive step is registered (identity on the
    // header) in BOTH registries — the migration chain AND the changelog.
    assert_eq!(CURRENT_SESSION_VERSION, 36);
    let migrations = shadow_contract::migration::session_migrations();
    let step = migrations
        .iter()
        .find(|step| step.change.version == 28)
        .expect("the v28 step is registered");
    assert!(
        step.automatic.contains("workspace_dirs_changed"),
        "the step names the additive kind: {}",
        step.automatic
    );
    let changelog = shadow_contract::shipped_changelog();
    let entry = changelog
        .steps()
        .iter()
        .find(|step| step.change.version == 28 && step.change.surface == Surface::Session)
        .expect("the v28 changelog entry is registered");
    assert!(
        entry.change.description.contains("workspace_dirs_changed"),
        "the changelog entry names the additive kind: {}",
        entry.change.description
    );
}

#[test]
fn test_v29_registered_in_migration_chain() {
    // REQ-SHADOW-036: the v29 additive step (the `tool_result` `notice`
    // field) is registered (identity on the header) in BOTH registries —
    // the migration chain AND the changelog.
    assert_eq!(CURRENT_SESSION_VERSION, 36);
    let migrations = shadow_contract::migration::session_migrations();
    let step = migrations
        .iter()
        .find(|step| step.change.version == 29)
        .expect("the v29 step is registered");
    assert!(
        step.automatic.contains("notice field"),
        "the step names the additive field: {}",
        step.automatic
    );
    let header = json!({
        "format": "shadow-session",
        "version": 29,
        "session_id": "s",
        "created_at": "2026-01-01T00:00:00Z",
        "parent_id": null,
        "model": "m"
    })
    .to_string();
    let migrated = migrate_header(&header).expect("a v29 file migrates forward");
    assert!(
        migrated.applied.contains(&30),
        "the v29 file rides the v30 identity step: {:?}",
        migrated.applied
    );
}

#[test]
fn test_v30_registered_in_migration_chain() {
    // REQ-SHADOW-041: the v30 step (the `hook_rewake` asyncrewake
    // completion kind) is registered (identity on the header) in BOTH
    // registries — the migration chain AND the changelog — and an older
    // reader refuses a v34 file as version-too-new (a classified
    // rejection, never a mid-stream deserialize failure).
    assert_eq!(CURRENT_SESSION_VERSION, 36);
    let migrations = shadow_contract::migration::session_migrations();
    let step = migrations
        .iter()
        .find(|step| step.change.version == 30)
        .expect("the v30 step is registered");
    assert!(
        step.automatic.contains("hook_rewake"),
        "the step names the additive kind: {}",
        step.automatic
    );
    assert_eq!(
        shadow_contract::shipped_changelog().latest_version(Surface::Session),
        36
    );
    let header = json!({
        "format": "shadow-session",
        "version": 37,
        "session_id": "s",
        "created_at": "2026-01-01T00:00:00Z",
        "parent_id": null,
        "model": "m"
    })
    .to_string();
    let refused = migrate_header(&header).expect_err(
        "a v37 header refuses (the same classified path an older reader takes against v36)",
    );
    assert!(
        matches!(
            refused,
            shadow_contract::migration::MigrationError::UnknownVersion {
                found: 37,
                current: 36
            }
        ),
        "the too-new file refuses as version-too-new: {refused:?}"
    );
}

#[test]
fn test_v32_registered_in_migration_chain() {
    // REQ-SHADOW-047: the v32 step (the `resource_alert` runtime
    // observability kind) is registered (identity on the header) in BOTH
    // registries — the migration chain AND the changelog — and an older
    // reader refuses a v34 file as version-too-new (a classified rejection,
    // never a mid-stream deserialize failure).
    assert_eq!(CURRENT_SESSION_VERSION, 36);
    let migrations = shadow_contract::migration::session_migrations();
    let step = migrations
        .iter()
        .find(|step| step.change.version == 32)
        .expect("the v32 step is registered");
    assert!(
        step.automatic.contains("resource_alert"),
        "the step names the additive kind: {}",
        step.automatic
    );
    assert_eq!(
        shadow_contract::shipped_changelog().latest_version(Surface::Session),
        36
    );
    let header = json!({
        "format": "shadow-session",
        "version": 37,
        "session_id": "s",
        "created_at": "2026-01-01T00:00:00Z",
        "parent_id": null,
        "model": "m"
    })
    .to_string();
    let refused = migrate_header(&header).expect_err(
        "a v37 header refuses (the same classified path an older reader takes against v36)",
    );
    assert!(
        matches!(
            refused,
            shadow_contract::migration::MigrationError::UnknownVersion {
                found: 37,
                current: 36
            }
        ),
        "the too-new file refuses as version-too-new: {refused:?}"
    );
}

// --- contract N-5 (批4c1): registry/baseline uniqueness + continuity guards ---

#[test]
fn test_session_migration_versions_are_contiguous_and_unique() {
    // contract N-5 (批4c1): the migration ledger reads as `1..=CURRENT`
    // with every version exactly once — a skip (a version registered out
    // of order or dropped) or a duplicate would silently strand readers:
    // migrate_header walks the chain by version match, so a gap turns a
    // legal old session into "no migration path" and a duplicate makes
    // the walk order-dependent.
    let mut versions: Vec<u32> = session_migrations()
        .iter()
        .map(|step| step.change.version)
        .collect();
    assert!(
        !versions.is_empty(),
        "the migration ledger must not come up empty"
    );
    versions.sort_unstable();
    for (index, version) in versions.iter().enumerate() {
        assert_eq!(
            version,
            &(index as u32 + 1),
            "session migration versions must be contiguous from 1, got {versions:?}"
        );
    }
    let top = *versions.last().expect("non-empty");
    assert_eq!(
        top, CURRENT_SESSION_VERSION,
        "the ledger's head must be the current session version"
    );
}

#[test]
fn test_upstream_baselines_have_unique_providers() {
    // contract N-5 (批4c1): `regression` resolves a change with
    // `find` (first match wins), so a duplicated provider in the baseline
    // table would silently shadow its earlier owner module — uniqueness is
    // pinned here instead of being left to convention.
    let baselines = baseline();
    assert!(
        !baselines.is_empty(),
        "the baseline table must not come up empty"
    );
    let mut providers: Vec<String> = baselines
        .iter()
        .map(|entry| entry.provider.clone())
        .collect();
    providers.sort_unstable();
    let count = providers.len();
    providers.dedup();
    assert_eq!(
        providers.len(),
        count,
        "baseline providers must be unique: {providers:?}"
    );
}

#[test]
fn test_cli_surface_has_unique_command_names() {
    // contract N-5 (批4c1): the frozen command table matches by name — a
    // duplicated command name would silently compare against whichever
    // copy `find` lands on, masking real drift on the other entry.
    let contract = cli_surface();
    assert!(
        !contract.commands.is_empty(),
        "the CLI snapshot must not come up empty"
    );
    let mut names: Vec<String> = contract.commands.iter().map(|c| c.name.clone()).collect();
    names.sort_unstable();
    let count = names.len();
    names.dedup();
    assert_eq!(
        names.len(),
        count,
        "frozen command names must be unique: {names:?}"
    );
}
