//! LSP diagnostics buffer (contract 204): pending registry, delivered-set
//! dedup, caps and the `<new-diagnostics>` block formatting — the CC
//! `shell/3068.js` pending registry + `shell/3069.js` delivered LRU shape.
//!
//! Pipeline: `publishDiagnostics` pushes land in `pending` (per server+URI,
//! latest push replaces that server's entry for the URI); the turn boundary
//! drains everything not yet delivered into one block (severity-sorted,
//! per-file 10 / per-round 30 caps, 4000-char block cap) and records the
//! delivered fingerprints; a file edit clears BOTH the pending entries and
//! the delivered fingerprints for that URI so the post-fix push injects
//! afresh (the CC dedup-trap fix, `3118.js:351-361`).

use std::collections::{HashMap, HashSet, VecDeque};

use serde_json::json;

use crate::protocol::{PublishDiagnostics, Severity};

/// Per-file cap (contract 204 已定决策, CC `maxDiagnosticsPerFile`).
pub const MAX_PER_FILE: usize = 10;
/// Per-round total cap (contract 204 已定决策, CC `maxTotalDiagnostics`).
pub const MAX_PER_ROUND: usize = 30;
/// The whole block's character cap (contract 204 已定决策, CC 4000).
pub const MAX_BLOCK_CHARS: usize = 4000;
/// Delivered-set LRU cap (contract 204 已定决策, CC `deliveredDiagnosticsByUri` 500).
pub const MAX_DELIVERED_URIS: usize = 500;

/// The truncation marker appended when the block hits the char cap.
const TRUNCATED_MARKER: &str = "\n...[truncated]";

/// The block's fixed wrapper: every drain output is `header + lines +
/// footer`, with [`TRUNCATED_MARKER`] appended after the footer when the
/// line budget stopped the drain early.
const BLOCK_HEADER: &str = "<new-diagnostics>The following new diagnostic issues were detected:\n\n";
const BLOCK_FOOTER: &str = "</new-diagnostics>";

/// One buffered diagnostic waiting for the next turn boundary.
#[derive(Debug, Clone)]
struct PendingEntry {
    server: String,
    diagnostic: crate::protocol::Diagnostic,
}

/// The JSON normalization fingerprint of one diagnostic (contract 204
/// 去重决策): all fields, object keys sorted — structurally equal
/// diagnostics from re-pushes dedup regardless of key order.
fn canonical(diagnostic: &crate::protocol::Diagnostic) -> String {
    let severity = diagnostic
        .severity
        .map_or(json!(null), |severity| json!(severity.label()));
    let value = json!({
        "range": {
            "start": {
                "line": diagnostic.range.start.line,
                "character": diagnostic.range.start.character,
            },
            "end": {
                "line": diagnostic.range.end.line,
                "character": diagnostic.range.end.character,
            },
        },
        "severity": severity,
        "code": diagnostic.code,
        "source": diagnostic.source,
        "message": diagnostic.message,
    });
    sort_json_keys(&value).to_string()
}

/// Recursively sorts object keys so equal shapes stringify identically.
fn sort_json_keys(value: &serde_json::Value) -> serde_json::Value {
    match value {
        serde_json::Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let mut sorted = serde_json::Map::new();
            for key in keys {
                sorted.insert(key.clone(), sort_json_keys(&map[key]));
            }
            serde_json::Value::Object(sorted)
        }
        serde_json::Value::Array(items) => {
            serde_json::Value::Array(items.iter().map(sort_json_keys).collect())
        }
        other => other.clone(),
    }
}

/// The turn-boundary diagnostics buffer.
#[derive(Debug, Default)]
pub struct DiagnosticsBuffer {
    /// Pending entries per URI (insertion order preserved by the drain's
    /// per-file grouping).
    pending: HashMap<String, Vec<PendingEntry>>,
    /// Delivered fingerprints per URI (LRU-bounded at [`MAX_DELIVERED_URIS`]).
    delivered: HashMap<String, HashSet<String>>,
    /// Delivered recency (oldest at the front) for the URI LRU.
    delivered_order: VecDeque<String>,
    /// Diagnostics dropped by the per-file / per-round caps (observability).
    overflow: u64,
}

/// The outcome of one push (the manager's observability face).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PushOutcome {
    /// At least one NEW diagnostic entered the pending set.
    Buffered(usize),
    /// Every diagnostic in the push was already delivered (the classic
    /// server re-push) — nothing will inject.
    Unchanged,
}

impl DiagnosticsBuffer {
    /// An empty buffer.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Records one `publishDiagnostics` push: replaces that server's
    /// pending entry set for the URI (a newer push supersedes an older
    /// pending one) and returns how many NEW entries were buffered.
    pub fn push(&mut self, server: &str, notification: &PublishDiagnostics) -> PushOutcome {
        let fingerprints: HashSet<String> =
            notification.diagnostics.iter().map(canonical).collect();
        // The delivered-set lookup for this URI (creating the slot also
        // refreshes LRU recency — a re-pushed URI is an active URI).
        let delivered_for_uri = self.delivered_entry(&notification.uri);
        let fresh: Vec<PendingEntry> = notification
            .diagnostics
            .iter()
            .zip(fingerprints.iter())
            .filter(|(_, fingerprint)| !delivered_for_uri.contains(*fingerprint))
            .map(|(diagnostic, _)| PendingEntry {
                server: server.to_owned(),
                diagnostic: diagnostic.clone(),
            })
            .collect();
        let fresh_count = fresh.len();
        // Replace (not append): the latest state per server+URI wins —
        // keeping superseded entries would inject findings the server
        // already retracted.
        self.pending
            .entry(notification.uri.clone())
            .or_default()
            .retain(|entry| entry.server != server);
        if !fresh.is_empty() {
            self.pending
                .entry(notification.uri.clone())
                .or_default()
                .extend(fresh);
        }
        if self
            .pending
            .get(&notification.uri)
            .is_none_or(Vec::is_empty)
        {
            self.pending.remove(&notification.uri);
        }
        if fresh_count == 0 {
            PushOutcome::Unchanged
        } else {
            PushOutcome::Buffered(fresh_count)
        }
    }

    /// Clears the pending entries and delivered fingerprints for one URI
    /// (the edit hook's pre-sync step, contract 204).
    pub fn clear_uri(&mut self, uri: &str) {
        self.pending.remove(uri);
        if self.delivered.remove(uri).is_some() {
            self.delivered_order.retain(|key| key != uri);
        }
    }

    /// Full reset (`/clear`, contract 204): pending, delivered and the LRU
    /// order all clear; the overflow counter restarts.
    pub fn clear(&mut self) {
        self.pending.clear();
        self.delivered.clear();
        self.delivered_order.clear();
        self.overflow = 0;
    }

    /// Diagnostics dropped by the caps since the last reset.
    #[must_use]
    pub fn overflow_count(&self) -> u64 {
        self.overflow
    }

    /// Whether any pending entry waits for the next boundary.
    #[must_use]
    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    /// Drains everything pending into the `<new-diagnostics>` block:
    /// severity-sorted, capped, dedup-recorded. Returns
    /// `(servers, block_body)` — `None` when nothing new waits.
    pub fn drain_block(&mut self) -> Option<(String, String)> {
        if self.pending.is_empty() {
            return None;
        }
        // Group by file (sorted for deterministic output), flattening
        // server boundaries per file (contract 204 跨 server 合并).
        let mut by_file: std::collections::BTreeMap<String, Vec<PendingEntry>> =
            std::collections::BTreeMap::new();
        let mut servers: Vec<String> = Vec::new();
        let mut total = 0_usize;
        let uris: Vec<String> = self.pending.keys().cloned().collect();
        for uri in uris {
            let Some(entries) = self.pending.remove(&uri) else {
                continue;
            };
            for entry in entries {
                if !servers.contains(&entry.server) {
                    servers.push(entry.server.clone());
                }
                total += 1;
                by_file.entry(uri.clone()).or_default().push(entry);
            }
        }
        if total == 0 {
            return None;
        }
        // Severity sort within each file (Error > Warning > Info > Hint),
        // then the per-file cap; the round cap trims across files in
        // sorted-file order. The whole block runs on a LINE budget sized so
        // the wrapped body never exceeds [`MAX_BLOCK_CHARS`] (review round
        // C5): a line that does not fit stops the drain WITHOUT being
        // recorded as delivered — the server's identical re-push revives it,
        // the same revival semantics the cap drops already have — and it is
        // not counted in the overflow counter (which tracks cap drops).
        let budget = MAX_BLOCK_CHARS
            - BLOCK_HEADER.chars().count()
            - BLOCK_FOOTER.chars().count()
            - TRUNCATED_MARKER.chars().count();
        let mut lines = String::new();
        let mut written = 0_usize;
        let mut emitted = 0_usize;
        let mut truncated = false;
        let mut delivered_now: Vec<(String, String)> = Vec::new();
        'files: for (uri, mut entries) in by_file {
            entries.sort_by_key(|entry| entry.diagnostic.severity.map_or(Severity::Hint, |s| s));
            let kept_count = entries.len().min(MAX_PER_FILE);
            let mut entries_iter = entries.into_iter();
            let kept: Vec<PendingEntry> = entries_iter.by_ref().take(kept_count).collect();
            // The per-file cap drop: never delivered (revivable), counted.
            self.overflow += entries_iter.count() as u64;
            for entry in kept {
                if emitted >= MAX_PER_ROUND {
                    self.overflow += 1;
                    break 'files;
                }
                let line = format!(
                    "{}:{}: {}\n",
                    crate::manager::path_for_uri(&uri),
                    format_position(&entry.diagnostic),
                    format_diagnostic(&entry.diagnostic),
                );
                let line_chars = line.chars().count();
                if written + line_chars > budget {
                    // Block budget exhausted (review round C5): this entry
                    // and everything after it stay revivable.
                    truncated = true;
                    break 'files;
                }
                lines.push_str(&line);
                written += line_chars;
                delivered_now.push((uri.clone(), canonical(&entry.diagnostic)));
                emitted += 1;
            }
        }
        if emitted == 0 {
            return None;
        }
        // Record the delivered fingerprints (LRU-bounded).
        for (uri, fingerprint) in delivered_now {
            let delivered_for_uri = self.delivered_entry(&uri);
            delivered_for_uri.insert(fingerprint);
        }
        let mut body = format!("{BLOCK_HEADER}{lines}{BLOCK_FOOTER}");
        if truncated {
            body.push_str(TRUNCATED_MARKER);
        }
        servers.sort();
        Some((servers.join(", "), body))
    }

    /// The delivered set for one URI, creating the slot and refreshing the
    /// LRU recency when new — and on every re-push too (review round C7,
    /// true LRU: "a re-pushed URI is an active URI" now holds, so an active
    /// file cannot be evicted ahead of one-shot dead files; the O(n) refresh
    /// at the 500 cap is the deliberate trade — pushes land at second
    /// cadence, not per frame).
    fn delivered_entry(&mut self, uri: &str) -> &mut HashSet<String> {
        if !self.delivered.contains_key(uri) {
            self.delivered_order.push_back(uri.to_owned());
            self.delivered.insert(uri.to_owned(), HashSet::new());
            if self.delivered_order.len() > MAX_DELIVERED_URIS
                && let Some(oldest) = self.delivered_order.pop_front()
            {
                self.delivered.remove(&oldest);
            }
        } else if let Some(position) = self.delivered_order.iter().position(|key| key == uri) {
            let refreshed = self
                .delivered_order
                .remove(position)
                .expect("position just found");
            self.delivered_order.push_back(refreshed);
        }
        self.delivered
            .get_mut(uri)
            .expect("slot just created or already present")
    }
}

/// `L:C` from the 1-based range start.
fn format_position(diagnostic: &crate::protocol::Diagnostic) -> String {
    format!(
        "L{}:{}",
        diagnostic.range.start.line, diagnostic.range.start.character
    )
}

/// `[Severity] message [code] (source)` per the CC template.
fn format_diagnostic(diagnostic: &crate::protocol::Diagnostic) -> String {
    let mut line = String::new();
    let _ = std::fmt::Write::write_fmt(
        &mut line,
        format_args!(
            "[{}] {}",
            diagnostic.severity.map_or("Diagnostic", Severity::label),
            diagnostic.message
        ),
    );
    if let Some(code) = &diagnostic.code {
        let _ = std::fmt::Write::write_fmt(&mut line, format_args!(" [{code}]"));
    }
    if let Some(source) = &diagnostic.source {
        let _ = std::fmt::Write::write_fmt(&mut line, format_args!(" ({source})"));
    }
    line
}

#[cfg(test)]
mod tests {
    use super::{
        DiagnosticsBuffer, MAX_BLOCK_CHARS, MAX_DELIVERED_URIS, MAX_PER_FILE, MAX_PER_ROUND,
        PushOutcome,
    };
    use crate::protocol::{Diagnostic, PublishDiagnostics, Range, Severity};

    fn diagnostic(line: u32, severity: Severity, message: &str) -> Diagnostic {
        Diagnostic {
            range: Range {
                start: crate::protocol::Position { line, character: 1 },
                end: crate::protocol::Position { line, character: 9 },
            },
            severity: Some(severity),
            code: Some("E0308".to_owned()),
            source: Some("rustc".to_owned()),
            message: message.to_owned(),
        }
    }

    fn push(
        buffer: &mut DiagnosticsBuffer,
        uri: &str,
        diagnostics: Vec<Diagnostic>,
        version: u64,
    ) -> PushOutcome {
        buffer.push(
            "rust",
            &PublishDiagnostics {
                uri: uri.to_owned(),
                version: Some(version),
                diagnostics,
            },
        )
    }

    #[test]
    fn test_lsp_diagnostics_severity_sorted_in_block() {
        let mut buffer = DiagnosticsBuffer::new();
        let uri = "file:///a.rs";
        push(
            &mut buffer,
            uri,
            vec![
                diagnostic(3, Severity::Hint, "hint text"),
                diagnostic(1, Severity::Error, "error text"),
                diagnostic(2, Severity::Warning, "warning text"),
            ],
            1,
        );
        let (_, block) = buffer.drain_block().expect("drains");
        let error_index = block.find("error text").expect("error present");
        let warning_index = block.find("warning text").expect("warning present");
        let hint_index = block.find("hint text").expect("hint present");
        assert!(
            error_index < warning_index && warning_index < hint_index,
            "{block}"
        );
        assert!(block.starts_with("<new-diagnostics>"));
        assert!(block.contains("L1:1"));
        assert!(block.contains("E0308") && block.contains("(rustc)"));
    }

    #[test]
    fn test_lsp_diagnostics_capped_per_file() {
        let mut buffer = DiagnosticsBuffer::new();
        let uri = "file:///a.rs";
        let diagnostics = (0..14)
            .map(|index| diagnostic(index as u32 + 1, Severity::Warning, &format!("w{index}")))
            .collect();
        push(&mut buffer, uri, diagnostics, 1);
        let (_, block) = buffer.drain_block().expect("drains");
        let entries = block.lines().filter(|line| line.contains("a.rs:L")).count();
        assert_eq!(entries, MAX_PER_FILE, "{block}");
        assert_eq!(buffer.overflow_count(), 4, "the extra four were counted");
    }

    #[test]
    fn test_lsp_diagnostics_capped_per_round() {
        let mut buffer = DiagnosticsBuffer::new();
        // Four files, 20 warnings each: the per-file cap keeps 10 per file,
        // and the ROUND cap trims the total to 30 (the fourth file's tail
        // drops first, in sorted-file order).
        for name in ["a.rs", "b.rs", "c.rs", "d.rs"] {
            let uri = format!("file:///{name}");
            let diagnostics = (0..20)
                .map(|index| {
                    diagnostic(
                        index as u32 + 1,
                        Severity::Warning,
                        &format!("{name}-{index}"),
                    )
                })
                .collect();
            push(&mut buffer, &uri, diagnostics, 1);
        }
        let (_, block) = buffer.drain_block().expect("drains");
        let emitted = block.lines().filter(|line| line.contains(":L")).count();
        assert_eq!(emitted, MAX_PER_ROUND, "{block}");
        assert!(
            block.contains("a.rs") && block.contains("c.rs"),
            "the sorted-file head survives the round cap: {block}"
        );
    }

    #[test]
    fn test_lsp_diagnostics_block_truncated_at_4000() {
        let mut buffer = DiagnosticsBuffer::new();
        let long_message = "x".repeat(600);
        let diagnostics: Vec<Diagnostic> = (0..MAX_PER_FILE)
            .map(|index| diagnostic(index as u32 + 1, Severity::Error, &long_message))
            .collect();
        push(&mut buffer, "file:///a.rs", diagnostics, 1);
        let (_, block) = buffer.drain_block().expect("drains");
        assert!(
            block.chars().count() <= MAX_BLOCK_CHARS,
            "{} chars",
            block.chars().count()
        );
        assert!(block.ends_with("...[truncated]"));
    }

    #[test]
    fn test_lsp_diagnostics_budget_truncated_entries_stay_revivable() {
        // Review round C5: an entry cut by the block budget is NOT recorded
        // as delivered — the server's identical re-push buffers it afresh.
        // (The pre-fix behavior marked it delivered at drain time, so it
        // could never inject again.)
        let mut buffer = DiagnosticsBuffer::new();
        let uri = "file:///a.rs";
        let long_message = "x".repeat(600);
        let diagnostics: Vec<Diagnostic> = (0..MAX_PER_FILE)
            .map(|index| diagnostic(index as u32 + 1, Severity::Error, &long_message))
            .collect();
        push(&mut buffer, uri, diagnostics.clone(), 1);
        let (_, block) = buffer.drain_block().expect("drains");
        assert!(
            block.ends_with("...[truncated]"),
            "the budget stop marks the block: {block}"
        );
        assert!(block.chars().count() <= MAX_BLOCK_CHARS);
        let emitted = block
            .lines()
            .filter(|line| line.contains("a.rs:L"))
            .count();
        assert!(
            emitted < MAX_PER_FILE,
            "the budget stopped before the file cap: {emitted}"
        );
        assert_eq!(
            push(&mut buffer, uri, diagnostics, 2),
            PushOutcome::Buffered(MAX_PER_FILE - emitted),
            "the un-shown entries stay revivable"
        );
    }

    #[test]
    fn test_lsp_delivered_lru_refreshes_on_repush() {
        // Review round C7: the delivered set is a TRUE LRU — a re-pushed
        // (active) URI refreshes its recency instead of being evicted as the
        // oldest insertion.
        let mut buffer = DiagnosticsBuffer::new();
        let a = "file:///a.rs";
        let b = "file:///b.rs";
        let c = "file:///c.rs";
        for uri in [a, b, c] {
            assert_eq!(
                push(&mut buffer, uri, vec![diagnostic(1, Severity::Error, uri)], 1),
                PushOutcome::Buffered(1)
            );
            buffer.drain_block().expect("drains");
        }
        // a is the active URI: two identical re-pushes refresh its recency
        // (each lands in the delivered hit path).
        for version in [2_u64, 3] {
            assert_eq!(
                push(
                    &mut buffer,
                    a,
                    vec![diagnostic(1, Severity::Error, a)],
                    version
                ),
                PushOutcome::Unchanged,
                "the identical re-push dedups"
            );
        }
        // Fill past the cap: exactly the least-recently-used URI (b) falls
        // out; the refreshed a and the touched c survive. The survivors are
        // asserted BEFORE b's re-push: that push refills the freed slot and
        // evicts the new front on its own.
        for index in 0..(MAX_DELIVERED_URIS - 2) {
            let uri = format!("file:///u{index:03}.rs");
            push(
                &mut buffer,
                &uri,
                vec![diagnostic(1, Severity::Warning, "bulk")],
                1,
            );
        }
        assert_eq!(
            push(&mut buffer, a, vec![diagnostic(1, Severity::Error, a)], 4),
            PushOutcome::Unchanged,
            "a survived the eviction via its recency refreshes"
        );
        assert_eq!(
            push(&mut buffer, c, vec![diagnostic(1, Severity::Error, c)], 2),
            PushOutcome::Unchanged,
            "c survived the eviction"
        );
        assert_eq!(
            push(&mut buffer, b, vec![diagnostic(1, Severity::Error, b)], 2),
            PushOutcome::Buffered(1),
            "b was evicted as least-recently-used"
        );
    }

    #[test]
    fn test_lsp_diagnostics_deduplicated_across_rounds() {
        let mut buffer = DiagnosticsBuffer::new();
        let uri = "file:///a.rs";
        let diagnostics = vec![diagnostic(1, Severity::Error, "same")];
        assert_eq!(
            push(&mut buffer, uri, diagnostics.clone(), 1),
            PushOutcome::Buffered(1)
        );
        let (_, _) = buffer.drain_block().expect("first drain injects");
        assert_eq!(
            push(&mut buffer, uri, diagnostics, 2),
            PushOutcome::Unchanged,
            "the identical re-push dedups against the delivered set"
        );
        assert!(buffer.drain_block().is_none(), "nothing new to inject");
    }

    #[test]
    fn test_lsp_edit_clears_delivered_for_reinjection() {
        let mut buffer = DiagnosticsBuffer::new();
        let uri = "file:///a.rs";
        let before = vec![diagnostic(1, Severity::Error, "before fix")];
        push(&mut buffer, uri, before, 1);
        buffer.drain_block().expect("first drain injects");
        // The edit hook clears the URI: pending AND delivered fingerprints.
        buffer.clear_uri(uri);
        let after = vec![diagnostic(1, Severity::Error, "after fix")];
        assert_eq!(
            push(&mut buffer, uri, after, 2),
            PushOutcome::Buffered(1),
            "the post-fix push injects afresh"
        );
        let (_, block) = buffer.drain_block().expect("drains");
        assert!(block.contains("after fix"), "{block}");
    }

    #[test]
    fn test_lsp_diagnostics_merged_across_servers() {
        let mut buffer = DiagnosticsBuffer::new();
        let uri = "file:///a.rs";
        buffer.push(
            "rust",
            &PublishDiagnostics {
                uri: uri.to_owned(),
                version: Some(1),
                diagnostics: vec![diagnostic(1, Severity::Error, "from rust")],
            },
        );
        buffer.push(
            "toml",
            &PublishDiagnostics {
                uri: uri.to_owned(),
                version: Some(1),
                diagnostics: vec![diagnostic(2, Severity::Warning, "from toml")],
            },
        );
        let (servers, block) = buffer.drain_block().expect("drains");
        assert_eq!(servers, "rust, toml");
        assert!(
            block.contains("from rust") && block.contains("from toml"),
            "{block}"
        );
    }

    #[test]
    fn test_lsp_clear_resets_diagnostics_state() {
        let mut buffer = DiagnosticsBuffer::new();
        let uri = "file:///a.rs";
        push(
            &mut buffer,
            uri,
            vec![diagnostic(1, Severity::Error, "stale")],
            1,
        );
        buffer.drain_block().expect("drains");
        buffer.clear();
        assert!(!buffer.has_pending());
        assert_eq!(buffer.overflow_count(), 0);
        // Post-reset the same diagnostics inject again (the delivered set
        // cleared too).
        assert_eq!(
            push(
                &mut buffer,
                uri,
                vec![diagnostic(1, Severity::Error, "stale")],
                2
            ),
            PushOutcome::Buffered(1)
        );
    }
}
