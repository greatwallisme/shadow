//! Contract 034 scenarios: CLI stability, versioned breaking changes,
//! session migration, upstream compatibility.

use serde_json::json;
use shadow_contract::UpstreamChange;
use shadow_contract::{BreakingChange, ChangeLog, Surface};
use shadow_contract::{baseline, cli_surface, migrate_header, migrate_session_lines};
use shadow_contract::{regression_report, upstream_regression};
use shadow_protocol::CURRENT_SESSION_VERSION;

#[test]
fn test_cli_contract_stable() {
    // contract_regression: the frozen snapshot must compare compatible with
    // itself; drift in any direction must be reported.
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
    assert_eq!(log.latest_version(Surface::Session), 1);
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
