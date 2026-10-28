//! The session-lifecycle cluster: `--continue` resolution, the `/resume`
//! argument grammar, the resume picker rows, the `/rewind` checkpoint picker,
//! and the interrupted-tail reader.
//!
//! Everything here is a PURE function of the session store plus the model it
//! repoints — no prompt construction, no turn driving. That is what makes the
//! cluster movable: its inputs and outputs are data (summaries, ids, row
//! strings), so the caller keeps every ordering constraint while this module
//! keeps only the grammar.
//!
//! THE BODIES ARE MOVED VERBATIM (opt-cli §四 target). The only mechanical
//! edits are a four-space de-indent, `pub(crate)` on the items the parent
//! re-exports through its `pub(crate) use` line, and the explicit `use super::{..}`
//! imports the de-indent made necessary. Nothing was reordered or re-worded:
//! the resume/rewind semantics are contract-bearing (192/194), and a silent
//! drift here would be a silent behaviour change.

use shadow_tui::complete::fuzzy_score;
use shadow_tui::render::Model;

use shadow_core::agent::AgentLoop;

use super::{
    REWIND_LABEL_CODE, REWIND_LABEL_CODE_AND_CONVERSATION, REWIND_LABEL_CONVERSATION,
    SESSION_SIZE_LIMIT_MB, carry_then_refold, resume_into_session,
};

/// The `--continue` target (contract 192): the newest resumable session —
/// the head of the mtime-ordered summaries. `None` is the caller's
/// classified startup error (headless and interactive both report it).
#[must_use]
pub(crate) fn continue_target(summaries: &[shadow_rollout::SessionSummary]) -> Option<String> {
    // Degraded rows never answer `--continue` (contract 194): resuming an
    // oversized or corrupt file is refused by construction, so the target
    // is the newest resumable session.
    summaries
        .iter()
        .find(|summary| summary.degraded.is_none())
        .map(|summary| summary.session_id.clone())
}

/// The degraded-Enter gate (contract 194): the notice refusing the
/// selected row's resume, when it refuses — a degraded row's content is
/// never read, so no resume action can open it. `None` means the
/// selection is healthy and the host resumes it.
#[must_use]
pub(crate) fn picker_refusal_notice(
    resume_all: &[shadow_rollout::SessionSummary],
    selected: Option<&str>,
) -> Option<String> {
    let id = selected?;
    let reason = resume_all
        .iter()
        .find(|summary| summary.session_id == id)
        .and_then(|summary| summary.degraded)?;
    let id8: String = id.chars().take(8).collect();
    let detail = match reason {
        shadow_rollout::SessionDegraded::Oversized => {
            format!("exceeds the {SESSION_SIZE_LIMIT_MB} MB size limit")
        }
        shadow_rollout::SessionDegraded::Corrupt => {
            format!("has a {} event line", reason.reason())
        }
        shadow_rollout::SessionDegraded::TooNew => {
            format!(
                "was written by a newer shadow ({}); upgrade shadow to resume it",
                reason.reason()
            )
        }
    };
    Some(format!("cannot resume {id8}: the session file {detail}"))
}

/// The `/resume` argument grammar's outcome (contract 192): a UUID (or a
/// title) that names exactly one session resolves directly; an ambiguous
/// title becomes the picker's prefilled filter; nothing matches is the
/// caller's error notice; a PRESENT session the store cannot serve is the
/// store's own classified refusal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ResumeMatch {
    /// Resume this session id directly.
    Exact(String),
    /// Open the picker with this filter text; the hit list rides along so
    /// the run face's candidate listing consumes the SAME list the
    /// classification saw — one scan, and the report can never assert a
    /// multiplicity its own pass did not witness (77ec1b2 review F-5).
    Ambiguous { title: String, hits: Vec<String> },
    /// The exact reference names a session file that EXISTS but cannot be
    /// served (too-new version, corruption, I/O): the store's own classified
    /// refusal rides back verbatim — folding these into "no session
    /// matches" reported a falsehood and hid the upgrade remedy (RO-9's
    /// too-new vocabulary; 77ec1b2 review F-3). Only the oversized /
    /// header-only shapes resolve Exact to `store.resume` (the CLI-13
    /// verdict — contract 194 revision note).
    Refused { reason: String },
    /// Nothing resumable matches the argument.
    NotFound,
}

/// Resolves one `/resume` argument (contract 192): a well-formed UUID is
/// matched against the store directly — an exact reference is explicit
/// operator intent, so a file the summaries skipped (header-only, oversized)
/// still resolves Exact and any refusal surfaces from `store.resume` itself
/// (the picker refuses degraded rows at the list stage instead; the two
/// faces intentionally differ — contract 194 revision note), while a
/// present-but-unreadable file refuses with the store's own message. Anything
/// else is an EXACT title match over the resumable list, unique hits resuming
/// and multi-hits prefilling the picker.
#[must_use]
pub(crate) fn resolve_resume_arg(store: &shadow_rollout::SessionStore, arg: &str) -> ResumeMatch {
    if uuid::Uuid::parse_str(arg).is_ok() {
        // The classification read is a DELIBERATE second pass over the
        // session file (review 6f5c037 F-7): refusing a bad exact reference
        // at the selection stage — with the store's own vocabulary (F-3) —
        // requires the store to have looked at the file, and otherwise only
        // the seed-time `store.resume` would. The verdict is all this pass
        // keeps; the seed re-reads through `store.resume`, landing on a
        // warm file. Threading the loaded session through the face structs
        // to save that one parse was weighed and declined — the read is
        // load-bearing here, not dead weight (the contract-118 single-load
        // rule covers the assembly's repeated `store.load`, not this
        // selection-stage check).
        return match store.session_title(arg) {
            // A UUID with a file but zero events still resumes: the empty
            // session is a legal resume target (the operator may be
            // re-entering a session created moments ago).
            Ok(_) => ResumeMatch::Exact(arg.to_owned()),
            // No file: the refusal is literally true.
            Err(shadow_rollout::SessionError::NotFound { .. }) => ResumeMatch::NotFound,
            // A file the store cannot serve: carry the store's own
            // classified message (VersionTooNew / Corrupt / I/O) — never
            // the false "no session matches".
            Err(error) => ResumeMatch::Refused {
                reason: error.to_string(),
            },
        };
    }
    let hits = resume_title_hits(store, arg);
    match hits.len() {
        1 => ResumeMatch::Exact(hits.into_iter().next().unwrap_or_default()),
        0 => ResumeMatch::NotFound,
        _ => ResumeMatch::Ambiguous {
            title: arg.to_owned(),
            hits,
        },
    }
}

/// The EXACT-title hit list over the resumable summaries (contract 192):
/// the single title filter both [`resolve_resume_arg`]'s classification and
/// the run face's candidate listing consume — one matcher, never two.
pub(crate) fn resume_title_hits(store: &shadow_rollout::SessionStore, title: &str) -> Vec<String> {
    store
        .session_summaries()
        .into_iter()
        .filter(|summary| summary.title.as_ref().is_some_and(|t| t.title == title))
        .map(|summary| summary.session_id)
        .collect()
}

/// The single no-match refusal (contract 192): one wording for the TUI
/// command arm, the interactive startup face and the run face — a lexer
/// verdict never wears two sentences (77ec1b2 review F-5).
#[must_use]
pub(crate) fn resume_no_match_message(raw: &str) -> String {
    format!("no session matches `{raw}`")
}

/// The interactive startup face a `--resume <value>` resolves to (contract
/// 192): a direct resume, or a picker pre-open carrying the filter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum StartupResume {
    /// Resume this session id directly.
    Resume(String),
    /// Pre-open the picker with this filter text (the same channel the
    /// bare `--resume` face uses).
    PickerPrefill(String),
}

/// Resolves the interactive startup `--resume <value>` through the SAME
/// `/resume` lexer ([`resolve_resume_arg`]): exact ids resume, ambiguous
/// titles prefill the picker, and no match / a store refusal is the
/// caller's classified startup error.
pub(crate) fn resolve_startup_resume(
    store: &shadow_rollout::SessionStore,
    raw: &str,
) -> Result<StartupResume, String> {
    match resolve_resume_arg(store, raw) {
        ResumeMatch::Exact(id) => Ok(StartupResume::Resume(id)),
        // The prefill rides the picker's fuzzy channel (the same channel
        // the bare `--resume` face uses), so the panel may list fuzzy rows
        // beyond the exact-title hits the run face's candidate listing
        // names — the two faces answer different questions by design (the
        // UI-less face classifies, the interactive face filters
        // progressively; review 6f5c037 F-5, contract 192 revision note).
        ResumeMatch::Ambiguous { title, .. } => Ok(StartupResume::PickerPrefill(title)),
        ResumeMatch::Refused { reason } => Err(reason),
        ResumeMatch::NotFound => Err(resume_no_match_message(raw)),
    }
}

/// The picker row's relative-time label (contract 192): seconds under a
/// minute read `now`, then minutes / hours / days — the mtime face both
/// reference harnesses show.
#[must_use]
pub(crate) fn relative_time(now: std::time::SystemTime, then: std::time::SystemTime) -> String {
    let Ok(secs) = now.duration_since(then).map(|d| d.as_secs()) else {
        return "now".to_owned();
    };
    match secs {
        0..=59 => "now".to_owned(),
        60..=3599 => format!("{}m ago", secs / 60),
        3600..=86_399 => format!("{}h ago", secs / 3600),
        _ => format!("{}d ago", secs / 86_400),
    }
}

/// Builds one picker row from a session summary (contract 192): the title
/// line is resolved title, else first-prompt fallback, else `(untitled)`;
/// the metadata line is `time · N msg · model · id8` with the fork marker
/// `↳parent8` appended for tree children. A degraded row (contract 194)
/// swaps the resumability facts for the reason annotation:
/// `time · <reason note> · id8`.
#[must_use]
pub(crate) fn resume_picker_row(
    summary: &shadow_rollout::SessionSummary,
    now: std::time::SystemTime,
) -> shadow_tui::render::ResumePickerRow {
    let title_line = summary
        .title
        .as_ref()
        .map(|title| title.title.clone())
        .or_else(|| summary.first_prompt.clone())
        .unwrap_or_else(|| "(untitled)".to_owned());
    let id8: String = summary.session_id.chars().take(8).collect();
    let meta_line = if let Some(reason) = summary.degraded {
        // The degraded row's annotation (contract 194): the reason rides
        // the metadata line in place of the resumability facts the row
        // does not carry.
        let note = match reason {
            shadow_rollout::SessionDegraded::Oversized => format!(
                "{} ({} MB > {SESSION_SIZE_LIMIT_MB} MB limit)",
                reason.reason(),
                summary.size.div_ceil(1024 * 1024),
            ),
            shadow_rollout::SessionDegraded::Corrupt => {
                format!("{} event line", reason.reason())
            }
            shadow_rollout::SessionDegraded::TooNew => format!(
                "{} (written by a newer shadow; upgrade to resume)",
                reason.reason()
            ),
        };
        format!("{} · {note} · {id8}", relative_time(now, summary.modified))
    } else {
        let mut meta_line = format!(
            "{} · {} msg · {} · {}",
            relative_time(now, summary.modified),
            summary.event_count,
            summary.model,
            id8,
        );
        if let Some(parent) = &summary.parent_id {
            let parent8: String = parent.chars().take(8).collect();
            meta_line.push_str(" ↳");
            meta_line.push_str(&parent8);
        }
        meta_line
    };
    shadow_tui::render::ResumePickerRow {
        session_id: summary.session_id.clone(),
        title_line,
        meta_line,
        degraded: summary.degraded.is_some(),
    }
}

/// The visible picker rows for one filter pass (contract 192): a
/// case-insensitive subsequence match over the title line AND the session
/// id (the id is a legitimate search key), newest-first as the summaries
/// arrived. An empty filter passes everything.
#[must_use]
pub(crate) fn filtered_resume_rows(
    all: &[shadow_rollout::SessionSummary],
    filter: &str,
    now: std::time::SystemTime,
) -> Vec<shadow_tui::render::ResumePickerRow> {
    let needle = filter.to_lowercase();
    all.iter()
        .filter(|summary| {
            if needle.is_empty() {
                return true;
            }
            let title_line = summary
                .title
                .as_ref()
                .map(|title| title.title.clone())
                .or_else(|| summary.first_prompt.clone())
                .unwrap_or_default();
            // The 142 completion matcher's rule, single-sourced (contract
            // 192): `fuzzy_score` is case-insensitive and accepts exactly
            // the ordered-subsequence matches, so the filter semantics are
            // unchanged — no private re-derivation.
            fuzzy_score(&title_line, &needle).is_some()
                || fuzzy_score(&summary.session_id, &needle).is_some()
        })
        .map(|summary| resume_picker_row(summary, now))
        .collect()
}

/// Opens the picker from the store's fresh list (contract 192): the
/// summaries load ONCE per open and the returned Vec stays with the loop
/// for the filter passes — the picker never re-scans the store per
/// keystroke.
pub(crate) fn open_resume_picker(
    store: &shadow_rollout::SessionStore,
    model: &mut Model,
    prefill: Option<&str>,
) -> Vec<shadow_rollout::SessionSummary> {
    let all = store.session_summaries();
    let filter = prefill.unwrap_or_default();
    let rows = filtered_resume_rows(all.as_slice(), filter, std::time::SystemTime::now());
    model.resume_picker = Some(shadow_tui::render::ResumePickerPanel {
        rows,
        filter: filter.to_owned(),
        selected: 0,
        preview: None,
    });
    all
}

/// Re-applies the filter after an edit (contract 192): rows rebuild from
/// the SAME open-time list, the cursor clamps, the preview clears (it
/// belonged to a selection the new filter may have dropped).
pub(crate) fn refresh_resume_rows(model: &mut Model, all: &[shadow_rollout::SessionSummary]) {
    if let Some(panel) = model.resume_picker.as_mut() {
        panel.rows = filtered_resume_rows(all, &panel.filter, std::time::SystemTime::now());
        panel.clamp_selection();
        panel.preview = None;
    }
}

/// A checkpoint row's title line (contract 193): a restore record reads
/// as the restore-point annotation; a turn checkpoint reads as its
/// prompt's first line (a multi-line paste collapses to the head line).
pub(crate) fn rewind_title_line(checkpoint: &shadow_rollout::CheckpointFact) -> String {
    if checkpoint.source == shadow_protocol::FILE_CHECKPOINT_SOURCE_RESTORE {
        return "restore point (state before a rewind)".to_owned();
    }
    checkpoint.following_prompt.as_deref().map_or_else(
        || "(no prompt followed)".to_owned(),
        |text| text.lines().next().map_or_else(String::new, str::to_owned),
    )
}

/// Loads the session's checkpoints (contract 193), NEWEST-first — the
/// rewind target the operator wants is usually the most recent. The facts
/// are the store's checkpoint projection (the fork parent prefix
/// included); newest-first is presentation only, the rewind resolution
/// selects by seq.
#[must_use]
pub(crate) fn load_rewind_checkpoints(
    facts: &[shadow_rollout::CheckpointFact],
) -> Vec<shadow_rollout::CheckpointFact> {
    let mut checkpoints = facts.to_vec();
    checkpoints.reverse();
    checkpoints
}

/// The visible rewind rows for one filter pass (contract 193): a
/// case-insensitive subsequence match over the title line, newest-first
/// as the checkpoints arrived (reversed). An empty filter passes
/// everything. The title line is built once per row, for the filter and
/// the render alike.
#[must_use]
pub(crate) fn filtered_rewind_rows(
    all: &[shadow_rollout::CheckpointFact],
    filter: &str,
    now: std::time::SystemTime,
) -> Vec<shadow_tui::render::RewindPickerRow> {
    let needle = filter.to_lowercase();
    all.iter()
        .filter_map(|checkpoint| {
            let title = rewind_title_line(checkpoint);
            if !needle.is_empty() && fuzzy_score(&title, &needle).is_none() {
                return None;
            }
            let files_label = if checkpoint.files.is_empty() {
                "no files".to_owned()
            } else {
                format!("{} files", checkpoint.files.len())
            };
            Some(shadow_tui::render::RewindPickerRow {
                seq: checkpoint.seq,
                title_line: title,
                meta_line: format!(
                    "{} · {files_label} · {}",
                    relative_time(now, checkpoint.ts.into()),
                    checkpoint.source
                ),
            })
        })
        .collect()
}

/// Opens the `/rewind` picker (contract 193): checkpointing disabled (no
/// engine) renders the unavailable notice and opens NOTHING; a store or
/// session problem is an error notice; zero checkpoints opens the picker
/// WITH its empty state (the "no checkpoints yet" line). Returns the
/// open-time state for the loop only when the picker actually opened.
pub(crate) fn open_rewind_picker(
    agent: &AgentLoop,
    store: Option<&shadow_rollout::SessionStore>,
    session_id: Option<&str>,
    model: &mut Model,
) -> Option<Vec<shadow_rollout::CheckpointFact>> {
    let engine = agent.tool_context().file_history();
    if engine.is_none() {
        model.warn_notice(
            "rewind unavailable: checkpointing is disabled (features.checkpointing = false)"
                .to_owned(),
        );
        return None;
    }
    // FH-7 (2026-10-05 批3c修订): a present-but-disabled engine would open
    // an empty picker — the apply face already refuses; the open face now
    // agrees.
    if !engine.expect("engine checked above").is_enabled() {
        model.warn_notice(
            "rewind unavailable: checkpointing is disabled (features.checkpointing = false)"
                .to_owned(),
        );
        return None;
    }
    let Some(store) = store else {
        model.error_notice("Error rewinding: no session store".to_owned());
        return None;
    };
    let Some(sid) = session_id else {
        model.error_notice("rewind: no active session".to_owned());
        return None;
    };
    let facts = match store.checkpoint_facts(sid) {
        Ok(facts) => facts,
        Err(e) => {
            model.error_notice(format!("Error rewinding: {e}"));
            return None;
        }
    };
    let checkpoints = load_rewind_checkpoints(&facts);
    let rows = filtered_rewind_rows(&checkpoints, "", std::time::SystemTime::now());
    model.rewind_picker = Some(shadow_tui::render::RewindPickerPanel {
        rows,
        filter: String::new(),
        selected: 0,
    });
    Some(checkpoints)
}

/// Re-applies the filter after an edit (contract 193): rows rebuild from
/// the SAME open-time list, the cursor clamps.
pub(crate) fn refresh_rewind_rows(model: &mut Model, all: &[shadow_rollout::CheckpointFact]) {
    if let Some(panel) = model.rewind_picker.as_mut() {
        panel.rows = filtered_rewind_rows(all, &panel.filter, std::time::SystemTime::now());
        panel.clamp_selection();
    }
}

/// The three-choice option labels (contract 193): a checkpoint with files
/// offers the full triple; an empty-file checkpoint (a pure conversation
/// restore point) only offers the conversation arm — there is no file
/// state to restore (the CC menu discipline).
#[must_use]
pub(crate) fn rewind_choice_options(has_files: bool) -> Vec<String> {
    if has_files {
        vec![
            REWIND_LABEL_CODE_AND_CONVERSATION.to_owned(),
            REWIND_LABEL_CONVERSATION.to_owned(),
            REWIND_LABEL_CODE.to_owned(),
        ]
    } else {
        vec![REWIND_LABEL_CONVERSATION.to_owned()]
    }
}

/// The rewind halves one execution performs (contract 193's three
/// choices; the option label is the single source, this is its parse).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RewindMode {
    /// Restore files only.
    Code,
    /// Fork the conversation only.
    Conversation,
    /// Restore files AND fork the conversation.
    CodeAndConversation,
}

/// Parses a three-choice option label into its halves.
#[must_use]
pub(crate) fn rewind_mode(label: &str) -> RewindMode {
    match label {
        REWIND_LABEL_CODE => RewindMode::Code,
        REWIND_LABEL_CODE_AND_CONVERSATION => RewindMode::CodeAndConversation,
        // The conversation label and any unknown text fall here: the choice
        // list is the only label producer, and the round-trip test pins its
        // parse (a label edit cannot silently change a rewind's meaning).
        _ => RewindMode::Conversation,
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "the rewind consumes the loop's distinct collaborators and the memory rewire rides the same funnel as /clear and /resume — a facade struct would hide which arm touches what"
)]
pub(crate) fn execute_rewind(
    agent: &mut AgentLoop,
    store: Option<&shadow_rollout::SessionStore>,
    session_id: &mut Option<String>,
    model: &mut Model,
    checkpoints: &[shadow_rollout::CheckpointFact],
    target_seq: u64,
    mode: RewindMode,
    recaller: Option<&shadow_core::memory::MemoryRecaller>,
    memory_tx: Option<&tokio::sync::mpsc::UnboundedSender<shadow_protocol::Event>>,
    project_trusted: bool,
    layers: Option<&crate::run::SessionPromptLayers>,
) -> Option<String> {
    let want_code = matches!(mode, RewindMode::Code | RewindMode::CodeAndConversation);
    let want_conversation = matches!(
        mode,
        RewindMode::Conversation | RewindMode::CodeAndConversation
    );
    let Some(store) = store else {
        model.error_notice("Error rewinding: no session store".to_owned());
        return None;
    };
    let Some(sid) = session_id.clone() else {
        model.error_notice("rewind: no active session".to_owned());
        return None;
    };
    let engine = agent.tool_context().file_history().cloned();
    let mut restored_note = String::new();
    if want_code {
        let Some(engine) = engine.as_ref() else {
            model.warn_notice(
                "rewind unavailable: checkpointing is disabled (features.checkpointing = false)"
                    .to_owned(),
            );
            return None;
        };
        if !engine.is_enabled() {
            // The pre-v15 session shape (contract 193 review): this file's
            // schema can no longer carry the checkpoint vocabulary, so the
            // restore-safety floor could not be persisted. Refusing beats a
            // "successful" rewind that silently dropped its own undo path.
            model.warn_notice(
                "code restore unavailable: this session predates file checkpointing (pre-v15), \
                 so the rewind could not be made reversible"
                    .to_owned(),
            );
            return None;
        }
        let (target, witnessed) = shadow_core::filehistory::FileHistory::rewind_plan_from_facts(
            checkpoints
                .iter()
                .map(|checkpoint| (checkpoint.seq, checkpoint.files.as_slice())),
            target_seq,
        );
        // The restore-safety floor (contract 193): snapshot the CURRENT
        // state before touching anything, so this rewind is itself
        // reversible — the record lands in the picker annotated as a
        // restore point.
        let safety = engine.snapshot_event(
            "rewind",
            chrono::Utc::now(),
            shadow_protocol::FileCheckpointSource::Restore,
        );
        if let Err(e) = store.append_batch(&sid, std::slice::from_ref(&safety)) {
            model.warn_notice(format!("persist failed: {e}"));
        }
        let report = engine.restore(&target, &witnessed);
        restored_note = if target.is_empty() {
            "nothing to restore (the checkpoint tracks no files)".to_owned()
        } else {
            report.notice_text()
        };
    }
    let mut refill = None;
    let mut conversation_note = String::new();
    if want_conversation {
        let original_prompt = checkpoints
            .iter()
            .find(|checkpoint| checkpoint.seq == target_seq)
            .and_then(|checkpoint| checkpoint.following_prompt.clone());
        let forked = store
            .fork(&sid, agent.model(), Some(target_seq))
            .map_err(|e| e.to_string())
            .and_then(|child| {
                resume_into_session(
                    agent,
                    store,
                    session_id,
                    model,
                    &child,
                    recaller,
                    memory_tx,
                    project_trusted,
                    layers,
                )
                .map(|_notice| {
                    carry_then_refold(agent, model, &sid, &child, "the rewound session");
                })
            });
        match forked {
            Ok(()) => {
                conversation_note.push_str(" · conversation rewound");
                refill = original_prompt;
            }
            Err(e) => {
                model.error_notice(format!("Error rewinding conversation: {e}"));
            }
        }
    }
    if want_code || want_conversation {
        // Contract 225 fork disposition (the 2026-09-30b review fix): the
        // rewind rewinds the CONVERSATION, so its old reads are void in
        // every arm — the former "restore rewrites the files, changed
        // mtimes force the re-read" exception only covered the code arm
        // with a non-empty checkpoint; the conversation-only arm (and the
        // empty-checkpoint face) never touched the disk and would have
        // let the model write from pre-rewind memory the ledger wrongly
        // called fresh. Unconditional clear, no branch faces.
        agent.tool_context().clear_read_state();
        let mut notice = format!("Rewound (rewind @seq {target_seq}");
        if !restored_note.is_empty() {
            notice.push_str(" · files: ");
            notice.push_str(&restored_note);
        }
        notice.push_str(&conversation_note);
        notice.push(')');
        model.info_notice(notice);
    }
    refill
}

/// True when the session's event tail reads as an interrupted turn
/// (contract 192): the last complete event is neither a turn-completion
/// nor a clean-close record — a session that quit between a prompt and
/// its response ends on the prompt (or mid-stream), and the resumed
/// timeline says so.
#[must_use]
pub(crate) fn resume_tail_interrupted(events: &[shadow_protocol::Event]) -> bool {
    events.last().is_some_and(|event| {
        !matches!(
            event.kind,
            shadow_protocol::EventKind::TurnCompleted { .. }
                | shadow_protocol::EventKind::SessionClosed { .. }
        )
    })
}
