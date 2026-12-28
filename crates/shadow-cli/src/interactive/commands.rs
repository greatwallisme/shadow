//! The compact / dream / remember command cluster.
//!
//! These faces are the `/compact`, `/partial-compact`, `/dream` and
//! `/remember` command bodies plus the outcome types they hand back. They sit
//! on the session boundary: each one may FORK the store and repoint the active
//! session, which is why the outcome structs carry the child id explicitly
//! (contract 073 — the caller writes the pointer back, never the command).
//!
//! THE BODIES ARE MOVED VERBATIM (opt-cli §四 target). Only the four-space
//! de-indent is mechanical; nothing was reordered or re-worded.

use shadow_core::agent::AgentLoop;

use super::carry_over_and_repoint;

/// The outcome of a successful `/compact`: the compaction events for the
/// render model and the session the compacted continuation must write into —
/// the forked child when a store is present, the input id otherwise. The
/// caller switches its active session pointer to `session_id` (contract 073):
/// dropping the child id would orphan the fork and silently re-expand the
/// parent on the next resume.
#[derive(Debug)]
pub(crate) struct CompactOutcome {
    pub events: Vec<shadow_protocol::Event>,
    pub session_id: Option<String>,
    /// Set when the task-store carry to the child failed after the
    /// compaction itself succeeded: the round is NOT failed over a task
    /// list, but the operator must hear that the list did not move
    /// (contract 174 revision).
    pub task_carry_warning: Option<String>,
}

/// The typed `/dream` result (contract 180 revision): the human-readable
/// timeline text and the ok face SPLIT at the source, so the event's `ok`
/// comes from the outcome type, never a string-prefix guess over the
/// rendered text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DreamReport {
    /// The timeline text.
    pub text: String,
    /// True when the pass settled successfully.
    pub ok: bool,
}

/// The detached manual dream pass (contract 160, the 2026-10-14 revision):
/// the interactive `/dream` no longer awaits the pass inline — the idle
/// event loop stays live, so the operator keeps typing, submits new turns
/// and stops the pass with Esc while it runs. The loop polls the handle in
/// its select; the stop marker ends the pass at its next round boundary
/// with a full settle.
pub(crate) struct DreamBackground {
    /// The cooperative stop marker the Esc arm sets.
    pub(super) stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// The spawned pass; the idle select's completion arm polls it.
    pub(super) task: tokio::task::JoinHandle<
        Result<shadow_core::memory::DreamOutcome, shadow_memory::MemoryError>,
    >,
    /// The started half of the lifecycle pair — persisted together with the
    /// finished half when the pass settles, so the session file never holds
    /// an unpaired half from a process that left mid-pass.
    pub(super) started: shadow_protocol::Event,
    /// The session the pass started under (the 2026-10-15 review): a /clear
    /// or /resume mid-pass swaps the live session id, and the settled pair
    /// must land in the session the pass actually ran on.
    pub(super) session_id: Option<String>,
}

/// Maps a settled dream outcome to the typed report faces (contract 180
/// revision): the single wording source shared by the synchronous driver
/// and the detached pass's completion arm. A `TimedOut` skip under a
/// deadline-less manual pass can only mean the operator's stop fired, so
/// the canceled face rides the INNER settle outcome as the ok face (review
/// finding 8's typed fix).
pub(crate) fn dream_report_from(
    outcome: Result<shadow_core::memory::DreamOutcome, shadow_memory::MemoryError>,
) -> DreamReport {
    // Whether the operator's stop actually ended the pass (an internal
    // abandonment that ran the settle): only then does the report carry the
    // canceled face — a pass that won the race against the marker is a
    // normal consolidation.
    let stop_fired = outcome
        .as_ref()
        .ok()
        .is_some_and(|report| report.skip == Some(shadow_core::memory::DreamSkip::TimedOut));
    match outcome {
        Ok(report) if !report.ok => match report.skip {
            Some(
                shadow_core::memory::DreamSkip::Locked | shadow_core::memory::DreamSkip::LockRace,
            ) => DreamReport {
                text: "dream: busy (another consolidation holds the lock)".to_owned(),
                ok: false,
            },
            // Unreachable by construction (the TimedOut path always runs the
            // settle, hence ok=true); the arm exists for exhaustiveness and
            // stays truthful if it ever fires.
            Some(shadow_core::memory::DreamSkip::TimedOut) => DreamReport {
                text: "dream: failed (abandoned without a settle)".to_owned(),
                ok: false,
            },
            Some(shadow_core::memory::DreamSkip::InjectRejected) | None => DreamReport {
                text: "dream: failed (the reflection prompt was rejected)".to_owned(),
                ok: false,
            },
        },
        Ok(report) if stop_fired => DreamReport {
            // The pass self-terminated and settled: canceled for the
            // operator, ok = the inner settle outcome (true when the store
            // was legalized — the counts are real).
            text: format!(
                "dream: canceled (the pass settled: {} topics added, {} updated){}",
                report.topics_added,
                report.topics_updated,
                report.diagnostics_suffix()
            ),
            ok: report.ok,
        },
        Ok(report) => {
            let summary = if report.summary.is_empty() {
                String::new()
            } else {
                format!(": {}", report.summary.lines().next().unwrap_or(""))
            };
            DreamReport {
                text: format!(
                    "dream: consolidated ({} topics added, {} updated){summary}{}",
                    report.topics_added,
                    report.topics_updated,
                    report.diagnostics_suffix()
                ),
                ok: true,
            }
        }
        Err(error) => DreamReport {
            text: format!("dream: failed ({error})"),
            ok: false,
        },
    }
}

/// Runs the `/remember <text>` path for the interactive session (contract
/// 160): one manual entry (type=project) through the SAME `MemoryStore::append`
/// the extractor's writes land in — topic file plus capped index line in one
/// call. The topic slug is the text's first words projected to the
/// safe-topic charset (see [`remember_slug`]), the description its first
/// line; the full text is the body. Empty text is a usage error reported by
/// the caller; the write reaches the prompt NEXT session (snapshot
/// discipline).
pub(crate) fn run_remember_command(
    recaller: Option<&shadow_core::memory::MemoryRecaller>,
    text: &str,
) -> String {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return "usage: /remember <text>".to_owned();
    }
    let Some(recaller) = recaller else {
        return "remember: memory is disabled ([memory] enabled = false)".to_owned();
    };
    let description: String = trimmed
        .lines()
        .next()
        .unwrap_or(trimmed)
        .chars()
        .take(80)
        .collect();
    let name = remember_slug(trimmed, recaller.store());
    // A same-slug rerun overwrites the topic file deterministically (the
    // remember command's append semantics mirror the extractor's update
    // step), so no disambiguation counter is needed.
    let entry = shadow_memory::MemoryEntry {
        name,
        description,
        kind: shadow_memory::MemoryType::Project,
        body: trimmed.to_owned(),
    };
    match recaller.store().append(&entry) {
        Ok(0) => format!(
            "remember: saved {} (visible in the next session's memory layer)",
            entry.name
        ),
        // The write-side cap is surfaced, never silent (review MEM-5): the
        // evicted topic files stay on disk, only their index lines went.
        Ok(pruned) => format!(
            "remember: saved {} (index cap reached: {pruned} oldest index line(s) evicted; their topic files remain on disk)",
            entry.name
        ),
        Err(error) => format!("remember: failed ({error})"),
    }
}

/// Derives the `/remember` topic slug from the text's first three words:
/// each word keeps only the characters `safe_topic_name` accepts (ASCII
/// alphanumerics, `-`, `_`), words with an empty projection drop out. Text
/// with NO projectable word (pure CJK, pure punctuation) falls back to a
/// `manual-<N>` counter derived from the store's existing files — every
/// such entry gets its OWN topic file instead of collapsing onto one shared
/// name that each later `/remember` would overwrite (the pre-fix behavior
/// silently destroyed earlier CJK memories).
fn remember_slug(text: &str, store: &shadow_memory::MemoryStore) -> String {
    let slug: String = text
        .split_whitespace()
        .take(3)
        .filter_map(|word| {
            let projected: String = word
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
                .collect();
            (!projected.is_empty()).then_some(projected)
        })
        .take(3)
        .collect::<Vec<_>>()
        .join("-");
    if let Some(name) = shadow_memory::safe_topic_name(&slug)
        && !name.is_empty()
    {
        return name;
    }
    // No projectable word: number after the highest existing manual-N stem.
    let next = store
        .topic_files()
        .iter()
        .filter_map(|path| path.file_stem().and_then(|stem| stem.to_str()))
        .filter_map(|stem| stem.strip_prefix("manual-"))
        .filter_map(|suffix| suffix.parse::<u32>().ok())
        .max()
        .unwrap_or(0)
        + 1;
    format!("manual-{next}")
}

/// Runs the `/compact` path for the interactive session (contract 066, 027
/// revision): one explicit compaction round over the live conversation with
/// the operator's optional focus text, the Compaction event (carrying the
/// summary body) appended to the session, and — when a session store is
/// present — a fork at ZERO so the compacted continuation is a child session
/// that inherits NO parent events: the child's first event IS the compaction
/// boundary, the parent file stays untouched and fully resumable, and the
/// child's seq numbering restarts at 1. On success the returned
/// [`CompactOutcome`] carries the child id; the caller must write it back
/// into its active session pointer (contract 073). Unit-testable so the
/// terminal-bound event loop is not the only driver.
pub(crate) async fn run_compact_command(
    agent: &mut AgentLoop,
    store: Option<&shadow_rollout::SessionStore>,
    session_id: Option<&str>,
    instructions: Option<&str>,
    compactor: &shadow_core::compaction::Compactor,
    round_cancel: Option<&shadow_core::agent::RoundCancel>,
) -> Result<CompactOutcome, String> {
    // The child this round forked, recorded as soon as it exists: a cancelled
    // or failed round must not leave it behind (see the discard at the tail).
    let mut forked_child = None;
    let result = compact_round(
        agent,
        store,
        session_id,
        instructions,
        compactor,
        round_cancel,
        &mut forked_child,
    )
    .await;
    if result.is_err()
        && let (Some(store), Some(child)) = (store, forked_child.as_deref())
    {
        // Best effort: the round's own error is what the operator must read,
        // and the retention sweep is the backstop for whatever survives here.
        let _ = store.discard_session(child);
    }
    result
}

async fn compact_round(
    agent: &mut AgentLoop,
    store: Option<&shadow_rollout::SessionStore>,
    session_id: Option<&str>,
    instructions: Option<&str>,
    compactor: &shadow_core::compaction::Compactor,
    round_cancel: Option<&shadow_core::agent::RoundCancel>,
    forked_child: &mut Option<String>,
) -> Result<CompactOutcome, String> {
    let mut summary_path = None;
    let mut file_state = shadow_core::compaction::FileState::default();
    let mut child_session = session_id.map(str::to_owned);
    if let (Some(store), Some(sid)) = (store, session_id) {
        // A disk summary (session memory) wins over the full strategy; the CLI
        // derives the path from the session directory like `session_summary_path`.
        let path = crate::run::session_summary_path_for(sid);
        summary_path = path.exists().then_some(path);
        // The manual round restores recent files exactly like the auto driver
        // (contract 179 revision 2026-09-02, b5a00b6 review C5): the state
        // comes from the SAME event-derived source the loop was seeded with,
        // not an empty default that would leave the restore nothing to read.
        file_state = shadow_core::compaction::file_state_from_events(
            &store.load(sid).map_err(|e| e.to_string())?.events,
        );
        // Fork at ZERO (contract 027 revision): the compacted continuation is
        // a fresh file whose first event is the Compaction boundary itself —
        // the parent's history is already folded into the summary, so
        // re-inheriting it would resurrect the very events the round
        // summarized (and made resume replay them verbatim).
        // The fork header's model comes from the loop's own provider — the
        // same single source `build_agent` used, never a literal name.
        match store.fork(sid, agent.model(), Some(0)) {
            Ok(child) => {
                child_session = Some(child.clone());
                *forked_child = Some(child);
            }
            Err(e) => return Err(format!("session fork failed: {e} (session {sid})")),
        }
    }
    // Contract 229 review fix: the TUI face announces the manual round —
    // the awaited `pre_compact` fire plus the pending `compact-<n>` id the
    // round's events reuse, the same face the rpc/SDK manual round runs.
    let mut pre_events = Vec::new();
    agent.announce_manual_compaction(&mut pre_events).await;
    let round_events = match agent
        .compact_session(
            compactor,
            &file_state,
            summary_path.as_deref(),
            instructions,
            round_cancel,
        )
        .await
    {
        Ok(events) => events,
        Err(error) => {
            // Contract 229 error face (`manual_compaction_round`'s arm,
            // mirrored): the `pre_compact` face ALREADY fired, so its
            // notices and failure records must not vanish with the round.
            // They go through the same emit anchor the successful batch
            // uses, and they are persisted into the PARENT — under contract
            // 073 the parent identity stands on a failed round, so its own
            // stream is where the audit trail belongs (the child fork is
            // left for the retention sweep). The 2026-11-02 cancel path made
            // this routine rather than exceptional: Esc now unwinds a
            // manual round on demand.
            let mut wired = Vec::new();
            let batch = std::mem::take(&mut pre_events);
            agent.emit_events_through_anchor(&mut wired, batch).await;
            if let (Some(store), Some(sid)) = (store, session_id)
                && !wired.is_empty()
                && let Err(persist) = store.append_batch(sid, &wired)
            {
                return Err(format!(
                    "{error} (the pre_compact records could not be persisted: {persist})"
                ));
            }
            return Err(error.to_string());
        }
    };
    // Contract 229 review fix: the pre-face records lead the batch — the
    // round's events renumber behind them (compact_session allocated its
    // seqs from an empty stream; the pre records occupy that range). This
    // mirrors `AgentLoop::manual_compaction_round`'s sequence (the rpc/SDK
    // face) — that face threads default compactor/file-state/summary args,
    // this one its own, so the announce → compact → renumber order is kept
    // in lockstep by cross-reference (review N7, batch 4b).
    let mut events = pre_events;
    let base = events.len() as u64 + 1;
    let mut renumbered = round_events;
    for (index, event) in renumbered.iter_mut().enumerate() {
        event.seq = base.saturating_add(u64::try_from(index).unwrap_or(u64::MAX));
    }
    // Contract 184 F3: the manual compaction face dispatches hooks too — the
    // round's `Compaction` events run through the emit anchor so a
    // `post_compact` hook fires exactly as on the automatic rounds. The
    // anchor's additions (hook failure records) join the persisted batch.
    let mut wired = Vec::with_capacity(events.len() + renumbered.len());
    agent
        .emit_events_through_anchor(&mut wired, std::mem::take(&mut events))
        .await;
    agent
        .emit_events_through_anchor(&mut wired, renumbered)
        .await;
    let events = wired;
    // Persist the compaction events into the child BEFORE the caller's
    // pointer switches: on failure the pointer stays on the parent, so no
    // half-switched state exists (contract 073).
    if let (Some(store), Some(child)) = (store, child_session.as_deref())
        && let Err(e) = store.append_batch(child, &events)
    {
        return Err(format!(
            "failed to persist compaction events to session {child}: {e}"
        ));
    }
    // Contract 174 revision: a compaction fork CONTINUES the work — the
    // task store carries to the child id and the live identity cell
    // re-points. Both happen AFTER every failable step succeeded: a failed
    // round keeps the parent identity with no half-switched state
    // (contract 073), otherwise task tools would write the abandoned
    // child's store while persistence stayed on the parent.
    let mut task_carry_warning = None;
    if let (Some(sid), Some(child)) = (session_id, forked_child.as_deref())
        && let Err(e) =
            carry_over_and_repoint(agent, &agent.tool_context().task_root().clone(), sid, child)
    {
        task_carry_warning = Some(e.to_string());
    } else {
        // Contract 225 fork disposition: the compacted conversation's old
        // freshness observations are void — the model re-reads before its
        // next write. Only on the switched identity (a failed round keeps
        // the parent, contract 073).
        agent.tool_context().clear_read_state();
    }
    Ok(CompactOutcome {
        events,
        session_id: child_session,
        task_carry_warning,
    })
}

/// The outcome of a successful partial compaction (contract 199): the child
/// session the continuation writes into and the pieces the caller needs to
/// present the completion — the notice positions by the pivot's rollout seq
/// (the caller already holds it), the notice text is host-owned words.
pub(crate) struct PartialCompactOutcome {
    pub session_id: Option<String>,
    pub notice: String,
    /// Set when the task-store carry to the child failed after the pivot
    /// itself succeeded (the same shape [`CompactOutcome::task_carry_warning`]
    /// carries for `/compact`): the caller folds the child's on-disk truth
    /// so display and store leave in lockstep (contract 174 revision).
    pub task_carry_warning: Option<String>,
}

/// Opens the `/compact select` pivot picker (contract 199): the active
/// session's stamped reconstruction becomes chronological rows
/// (seq · role · first line). Fewer than two live messages is an error —
/// one side of any pivot would be empty.
pub(crate) fn open_compact_pivot_picker(
    store: Option<&shadow_rollout::SessionStore>,
    session_id: Option<&str>,
    model: &mut shadow_tui::render::Model,
) {
    let (Some(store), Some(sid)) = (store, session_id) else {
        model.error_notice("partial compact needs an active session".to_owned());
        return;
    };
    let loaded = match store.load(sid) {
        Ok(loaded) => loaded,
        Err(e) => {
            model.error_notice(format!("Error compacting conversation: {e}"));
            return;
        }
    };
    let (messages, seqs) = crate::run::reconstruct_messages_stamped(&loaded.events);
    if messages.len() < 2 {
        model.error_notice("partial compact needs at least two messages".to_owned());
        return;
    }
    let rows = messages
        .iter()
        .zip(&seqs)
        .map(|(message, seq)| shadow_tui::render::RewindPickerRow {
            seq: *seq,
            title_line: pivot_preview(message),
            meta_line: format!("#{} · {}", seq, message.role),
        })
        .collect();
    model.compact_pivot = Some(shadow_tui::render::RewindPickerPanel {
        rows,
        filter: String::new(),
        selected: 0,
    });
}

/// The pivot row's preview: the message's first line, width-clamped to 60
/// display cells (contract 199 row shape; CJK-safe — the clamp counts
/// terminal cells via shadow-tui's width single source, never codepoints,
/// so a CJK first line cannot render double-wide past the picker row).
fn pivot_preview(message: &shadow_provider::ChatMessage) -> String {
    let first_line = message
        .content_text()
        .lines()
        .next()
        .unwrap_or_default()
        .to_owned();
    shadow_tui::render::truncate_width(&first_line, 60)
}

pub(crate) async fn run_partial_compact_command(
    agent: &mut AgentLoop,
    store: Option<&shadow_rollout::SessionStore>,
    session_id: Option<&str>,
    direction: shadow_core::compaction::PartialDirection,
    pivot_seq: u64,
    round_cancel: Option<&shadow_core::agent::RoundCancel>,
) -> Result<PartialCompactOutcome, String> {
    // The child this round forked, recorded as soon as it exists: a cancelled
    // or failed round must not leave it behind (see the discard below).
    let mut forked_child = None;
    let result = partial_compact_round(
        agent,
        store,
        session_id,
        direction,
        pivot_seq,
        round_cancel,
        &mut forked_child,
    )
    .await;
    if result.is_err()
        && let (Some(store), Some(child)) = (store, forked_child.as_deref())
    {
        // Best effort: the round's own error is what the operator must read,
        // and the retention sweep is the backstop for whatever survives here.
        let _ = store.discard_session(child);
    }
    result
}

#[expect(
    clippy::too_many_lines,
    reason = "the failable-step chain plus the 225 fork ledger-clear read as one atomic sequence"
)]
async fn partial_compact_round(
    agent: &mut AgentLoop,
    store: Option<&shadow_rollout::SessionStore>,
    session_id: Option<&str>,
    direction: shadow_core::compaction::PartialDirection,
    pivot_seq: u64,
    round_cancel: Option<&shadow_core::agent::RoundCancel>,
    forked_child: &mut Option<String>,
) -> Result<PartialCompactOutcome, String> {
    let (Some(store), Some(sid)) = (store, session_id) else {
        return Err("partial compact needs an active session".to_owned());
    };
    let loaded = store.load(sid).map_err(|e| e.to_string())?;
    let (messages, seqs) = crate::run::reconstruct_messages_stamped(&loaded.events);
    if !seqs.contains(&pivot_seq) {
        return Err(format!("pivot #{pivot_seq} is not a live message"));
    }
    let file_state = shadow_core::compaction::file_state_from_events(&loaded.events);
    // Fork at ZERO (contract 027 revision, /compact same shape): the child's
    // first events ARE the kept-domain replay.
    let fork = store.fork(sid, agent.model(), Some(0));
    let child = fork.map_err(|e| format!("session fork failed: {e} (session {sid})"))?;
    *forked_child = Some(child.clone());
    // The round: engine + hook dispatch through the emit anchor (the
    // manual-compaction face fires post_compact exactly like /compact).
    let compactor = agent.production_compactor();
    let engine_events = agent
        .compact_partial_session(
            &compactor,
            &file_state,
            messages,
            &seqs,
            direction,
            pivot_seq,
            round_cancel,
        )
        .await
        .map_err(|e| e.to_string())?;
    let mut wired = Vec::with_capacity(engine_events.len());
    agent
        .emit_events_through_anchor(&mut wired, engine_events)
        .await;
    // The child replay: kept-domain parent events, renumbered 1..n. A
    // `from` child keeps everything ≤ pivot (the engine round's Compaction
    // event lands at the END, so a same-file second partial replays kept →
    // boundary); an `up_to` child keeps the tail MINUS old Compaction
    // boundaries — the new summary replaces them.
    let copied: Vec<shadow_protocol::Event> = loaded
        .events
        .iter()
        .enumerate()
        .filter(|(_, event)| match direction {
            shadow_core::compaction::PartialDirection::From => event.seq <= pivot_seq,
            shadow_core::compaction::PartialDirection::UpTo => {
                event.seq > pivot_seq
                    && !matches!(event.kind, shadow_protocol::EventKind::Compaction { .. })
            }
        })
        .map(|(index, event)| {
            let mut copy = event.clone();
            copy.seq = u64::try_from(index + 1).unwrap_or(u64::MAX);
            copy
        })
        .collect();
    let child_pivot = match direction {
        shadow_core::compaction::PartialDirection::From => copied.len() as u64,
        // The kept tail is everything AFTER the marker: the transform's
        // `> pivot` rule with pivot 0 keeps it all.
        shadow_core::compaction::PartialDirection::UpTo => 0,
    };
    let mut child_events = copied;
    let mut compaction_event = wired
        .into_iter()
        .next()
        .ok_or_else(|| "the engine produced no compaction event".to_owned())?;
    compaction_event.seq = u64::try_from(child_events.len() + 1).unwrap_or(u64::MAX);
    compaction_event.kind = match compaction_event.kind {
        shadow_protocol::EventKind::Compaction {
            reason,
            strategy,
            tokens_before,
            tokens_after,
            summary,
            cleared,
            ..
        } => shadow_protocol::EventKind::Compaction {
            reason,
            strategy,
            tokens_before,
            tokens_after,
            summary,
            mode: Some(direction.as_str().to_owned()),
            pivot_seq: Some(child_pivot),
            // The child inherits the parent round's cleared record verbatim:
            // the fork IS the partial round, so a dropped field would make
            // the child's audit trail disagree with the parent's.
            cleared,
        },
        other => other,
    };
    child_events.push(compaction_event);
    store
        .append_batch(&child, &child_events)
        .map_err(|e| format!("failed to persist partial compaction to session {child}: {e}"))?;
    // Contract 174 revision: a pivot fork CONTINUES the work — the task
    // store carries to the child id and the identity cell re-points, but
    // only AFTER the persist succeeded: a failed round keeps the parent
    // identity with no half-switched state (contract 073). A carry failure
    // rides out structurally so the caller folds the child's on-disk truth
    // (display and store in lockstep) alongside the operator notice.
    let task_carry_warning: Option<String> = match carry_over_and_repoint(
        agent,
        &agent.tool_context().task_root().clone(),
        sid,
        &child,
    ) {
        // Contract 225 fork disposition: old freshness observations are
        // void on the switched identity (contract 073 keeps the parent
        // — and its ledger — on a failed round).
        Ok(()) => {
            agent.tool_context().clear_read_state();
            None
        }
        Err(e) => Some(e.to_string()),
    };
    let carry_note = task_carry_warning
        .as_deref()
        .map(|e| format!(" — WARNING: the task list did not move ({e})"))
        .unwrap_or_default();
    let notice = format!(
        "partial compact ({}) complete: pivot #{} — the kept side stays verbatim; the summary continues the conversation{}",
        direction.as_str(),
        pivot_seq,
        carry_note
    );
    Ok(PartialCompactOutcome {
        session_id: Some(child),
        notice,
        task_carry_warning,
    })
}

#[cfg(test)]
mod tests {
    use super::pivot_preview;

    /// A pivot preview over the cap clamps on the DISPLAY-cell grid: 60
    /// CJK chars are 60 codepoints but 120 cells, so the width clamp cuts
    /// to 29 glyphs (58 cells) + the ellipsis = 59 cells — the former
    /// char-count form returned all 60 glyphs = 120 cells and blew the
    /// rewind picker row sideways.
    #[test]
    fn test_pivot_preview_truncates_by_display_cells_for_cjk() {
        let message = shadow_provider::ChatMessage {
            role: "user".to_owned(),
            content: Some("\u{4ff5}".repeat(60)),
            content_parts: None,
            tool_call_id: None,
            tool_calls: None,
            reasoning_content: None,
        };
        let preview = pivot_preview(&message);
        assert_eq!(
            preview.chars().count(),
            30,
            "29 glyphs + the ellipsis: {preview:?}"
        );
        assert!(
            preview.ends_with('\u{2026}'),
            "the clamp is marked: {preview:?}"
        );
        // An exact-fit ASCII first line passes through untouched (the
        // ellipsis is a clip marker, never a standing suffix).
        let ascii = shadow_provider::ChatMessage {
            role: "user".to_owned(),
            content: Some("x".repeat(60)),
            content_parts: None,
            tool_call_id: None,
            tool_calls: None,
            reasoning_content: None,
        };
        assert_eq!(
            pivot_preview(&ascii),
            "x".repeat(60),
            "a first line that fits the 60-cell budget renders verbatim"
        );
    }
}
