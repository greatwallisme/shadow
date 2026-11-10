//! The idle wake layer (opt-cli §2.4, batch B18).
//!
//! `event_loop`'s middle third: the `select!` that decides WHY the loop woke,
//! and the handlers that act on the answer. The select arms are the original
//! arms VERBATIM — their ORDER is the wake discipline (the completion
//! debounce before the key feed, the shutdown watch on every idle wait), and
//! every arm keeps the comment naming the hot-spin defect its precondition
//! fixed (97afaf5 F2 and its siblings), so the drift this layer prevents
//! stays readable where it would recur.
//!
//! The three heavy handlers (auto-reload apply, MCP wiring landing, the
//! rewake/delegation drain) live in [`apply`].

use crossterm::event::Event;

use super::super::{
    BACKGROUND_BAND_TICK, DreamReport, IdleWake, dream_report_from, surface_diag_alert,
};
use super::KeyCtx;

pub(in crate::interactive) mod apply;

/// What the wake asks the loop to do next.
pub(in crate::interactive) enum Wake {
    /// Nothing to dispatch: the loop head redraws and waits again.
    Reenter,
    /// A terminal event arrived; the key layer owns it now.
    Event(Event),
    /// The session ends here.
    Exit,
}

/// Waits for the next wake and applies its non-key effects.
///
/// Takes the whole [`KeyCtx`] because the arms touch most of it; the
/// destructuring is scoped to the select so the caller keeps its bag.
/// Returns `None` when the select itself decided the session is over (the
/// shutdown watch fired, or the memory sink's sender was dropped). Both were
/// `return Ok(())` in the inline loop; `None` is the same exit, named once.
#[allow(
    clippy::too_many_lines,
    reason = "the idle select: every arm is one wake source and the arm ORDER is the discipline, so shortening it means merging arms — a behaviour change, not a tidy-up"
)]
pub(in crate::interactive) async fn select(ctx: &mut KeyCtx<'_>) -> Option<IdleWake> {
    // Reborrows rather than a destructuring `let`: the bag's fields are
    // already `&mut T`, so a pattern binding would hand every name a
    // `&mut &mut T` and the arm bodies (moved verbatim) would stop
    // compiling. One reborrow per field keeps the original shapes.
    let agent = &mut *ctx.agent;
    let model = &mut *ctx.model;
    let store = ctx.store;
    let session_id = &mut *ctx.session_id;
    let router = &mut *ctx.router;
    let completion_dirty = &mut *ctx.completion_dirty;
    let last_key_at = &mut *ctx.last_key_at;
    let memory_rx = &mut *ctx.memory_rx;
    let diag_alerts_open = &mut *ctx.diag_alerts_open;
    let diag_alert_rx = &mut *ctx.diag_alert_rx;
    let notify_rx = &mut *ctx.notify_rx;
    let question_rx = &mut *ctx.question_rx;
    let shutdown_rx = ctx.shutdown_rx.clone();
    let mcp_background = &mut *ctx.mcp_background;
    let reload_signal_rx = &mut *ctx.reload_signal_rx;
    let additional_signal_rx = &mut *ctx.additional_signal_rx;
    let rx = &mut *ctx.rx;
    let dream = &mut *ctx.dream;
    // Contract 230 revision + the off-thread pass: the branch arm awaits the
    // POLLER's "label moved" signal. Borrowed here (not inside the arm) so
    // the arm body holds no other field's borrow.
    let branch = ctx.branch;
    // REQ-SHADOW-049-STATUS: the IDE cache's change clock (the same re-borrow
    // discipline as `branch` — the arm body holds no other field's borrow).
    let ide_cache = ctx.ide_cache;
    let ide_seen = ide_cache.version();
    // REQ-SHADOW-041: the completion wake source, re-read PER ITERATION — a
    // /reload swaps the runner mid-session and an old handle would go silent
    // forever. `None` (no hooks) retires the arm.
    let rewake_notify = agent.rewake_notify();
    // 2026-10-19: the detached-delegation completion wake, re-read PER
    // ITERATION for the same reason (a /reload swaps the runner).
    let delegation_notify = agent
        .tool_context()
        .subagent()
        .and_then(|runner| runner.completion_notify_internal());
    // Whether a DETACHED delegation is live right now (2026-10-22). Gates the
    // band's idle clock below: with no detached child the arm retires
    // entirely, so an idle session pays no wake and no extra paint.
    let band_running = agent
        .tool_context()
        .subagent()
        .is_some_and(|runner| !runner.running_delegations().is_empty());
    let idle = tokio::select! {
        () = async {
            let mut shutdown_rx = shutdown_rx.clone();
            let _ = shutdown_rx.changed().await;
        } => {
        // The 2026-10-14 detached-dream discipline: the hangup asks a
        // running pass to stop before the session closes — best-effort
        // (the 2026-10-15 review truthing): the settle lands only when
        // the funnel's drains outlast the round; otherwise the
        // teardown drops the pass and its lock releases through the
        // Drop guard.
        if let Some(bg) = dream.as_ref() {
            bg.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        return None;
    }
    // Contract 152's quiet-period refresh needs a WAKE SOURCE: with
    // only the receive arm below, the loop parked on rx.recv() for
    // up to an hour after the last keystroke and the live menu never
    // rendered (the "fuzzy matching is dead" regression). Armed ONLY
    // while dirty, anchored on the same instant the head-of-loop
    // check compares against.
    () = tokio::time::sleep_until(tokio::time::Instant::from_std(
        *last_key_at + std::time::Duration::from_millis(120),
    )),
      if *completion_dirty =>
    {
        IdleWake::Debounce
    }
    recv = tokio::time::timeout(
        if router.exit_pending {
            std::time::Duration::from_secs(3)
        } else {
            std::time::Duration::from_hours(1)
        },
        rx.recv(),
    ) => IdleWake::Event(recv),
    // Late park while no turn runs (contract 169 revision): an ask
    // parked in a turn that completed in the same wake window. The
    // idle loop consumes the signal so a stale dialog never survives
    // into the next turn; the slot is denied on the next turn's
    // reset, and a still-live park resolves via its dropped-sender
    // semantics when the turn future unwinds.
    signal = notify_rx.recv() => {
        // The gate's sender outlives the interactive session, so the
        // channel never closes while this loop runs; a `None` would
        // mean teardown, which the shutdown arm already owns.
        signal.expect("gate sender outlives the interactive session");
        IdleWake::Approval
    }
    // The question dialog's late-park arm (contract 189): same
    // window discipline as the approval arm above.
    signal = question_rx.recv() => {
        signal.expect("question gate sender outlives the session");
        IdleWake::Question
    }
    // REQ-SHADOW-047-CLI: a diagnostics alert outside any turn —
    // see `surface_diag_alert`. The gate flag retires the arm when
    // the channel closes — a closed receiver is instantly ready and
    // would spin the idle loop hot (the 97afaf5 F2 lesson).
    alert = diag_alert_rx.recv(), if *diag_alerts_open => {
        match alert {
            Some(alert) => surface_diag_alert(model, &alert),
            None => *diag_alerts_open = false,
        }
        IdleWake::DiagAlert
    }
    // The turn-end memory arms' live arm (contract 180 2026-09-23):
    // drain every queued banner/lifecycle event onto the model —
    // the dream status and the Saved/Improved banner render even
    // while idle.
    memory_event = memory_rx.recv() => {
        match memory_event {
            Some(event) => {
                model.apply(event);
                while let Ok(more) = memory_rx.try_recv() {
                    model.apply(more);
                }
            }
            // The sink sender lives in the recaller wiring, which
            // outlives the loop; a None means teardown already won.
            None => return None,
        }
        IdleWake::Memory
    }
    // The detached manual dream's completion arm (the 2026-10-14
    // revision): the pass settles (or the operator's Esc stop fired
    // and it settled) — land the finished half, the report notice
    // and the persisted pair, then free the slot. The arm future
    // borrows the handle through `&mut` and NEVER takes the slot:
    // taking on first poll would read `dream = None` for the whole
    // await and blind the idle Esc arm (the field bug the tmux
    // smoke caught — the stop marker sat unreachable mid-pass).
    joined = async {
        match dream.as_mut() {
            Some(bg) => Some((&mut bg.task).await),
            None => None,
        }
    }, if dream.is_some() => {
        let report = match joined {
            Some(Ok(inner)) => dream_report_from(inner),
            // A panicked pass degrades to the failed face — the
            // lifecycle pair still closes (the started half is on
            // hand), never an open dreaming... segment.
            Some(Err(join)) => DreamReport {
                text: format!("dream: failed ({join})"),
                ok: false,
            },
            // Unreachable: the precondition armed only with a slot.
            None => DreamReport {
                text: "dream: failed (the pass vanished)".to_owned(),
                ok: false,
            },
        };
        let finished = shadow_core::memory::dream_finished_event(report.ok, &report.text);
        // Taking here is safe: the arm future that borrowed the slot
        // was dropped when the select resolved, and the Esc arm only
        // reads the slot between polls.
        let bg = dream.take();
        // The pair belongs to the session the pass STARTED under (the
        // 2026-10-15 review): a /clear or /resume mid-pass swaps the
        // live session id, and persisting against the swapped id
        // would land the lifecycle in a session the pass never ran
        // on. The timeline projection stays with the live session —
        // a switched session gets the report as a plain notice, since
        // its timeline holds no DreamStarted segment for the finished
        // half to clear.
        let started_session = bg.as_ref().and_then(|bg| bg.session_id.clone());
        if started_session.as_deref() == session_id.as_deref() {
            model.apply(finished.clone());
            model.flush_text();
        } else {
            model.info_notice(report.text.clone());
            model.flush_text();
        }
        let started = bg.map_or_else(
            || {
                shadow_core::memory::dream_started_event(
                    shadow_core::agent::session_clock().now(),
                    "manual",
                )
            },
            |bg| bg.started,
        );
        let paired_session = started_session.or_else(|| session_id.clone());
        if let (Some(store), Some(session_id)) =
            (store.as_ref(), paired_session.as_deref())
            && let Err(error) = store.append_batch(session_id, &[started, finished])
        {
            model.error_notice(format!("Error persisting dream events: {error}"));
        }
        IdleWake::Memory
    }
    // The arm future must CONSTRUCT safely even after the task was
    // consumed (tokio::select! builds every arm expression before
    // the preconditions gate polling): a taken handle rides
    // `pending()`, which never fires, and the precondition skips
    // polling it entirely. The await is wrapped so a JoinHandle is
    // never polled after completion (tokio panics on that): the
    // winning wake TAKES the handle inside the arm body, so the
    // next select sees `None`.
    outcome = async {
        match mcp_background.outcomes.as_mut() {
            Some(task) => Some(task.await.unwrap_or_default()),
            None => None,
        }
    }, if !mcp_background.is_empty() => {
        // The task handle is consumed so the select condition goes
        // quiet and the handle is never polled again.
        mcp_background.outcomes = None;
        IdleWake::McpWiring(outcome)
    }
    // The extension watcher's detection signal (contract 228): the
    // apply runs in the wake handler below, never in the thread.
    // The arm future rides `pending()` when retired so a consumed
    // receiver can never resolve instantly and spin the loop (the
    // 97afaf5 F2 shape; the precondition skips polling entirely).
    reload_signal = async {
        match reload_signal_rx.as_mut() {
            Some(rx) => rx.recv().await,
            None => std::future::pending().await,
        }
    }, if reload_signal_rx.is_some() => {
        if reload_signal.is_none() {
            // The detection thread is gone (creation failure —
            // inotify limits, unreadable cwd — or channel close):
            // warn once and retire the arm.
            model.warn_notice(
                "extension watcher unavailable; skill/agent/config auto-apply disabled"
                    .to_owned(),
            );
            *reload_signal_rx = None;
            IdleWake::Debounce
        } else {
            IdleWake::AutoReload
        }
    }
    // Contract 232: the additional roots' combined signal — any
    // per-root watcher forwards into one channel, so ONE arm wakes
    // the same auto-apply face no matter how many roots joined.
    additional_signal = async {
        match additional_signal_rx.as_mut() {
            Some(rx) => rx.recv().await,
            None => std::future::pending().await,
        }
    }, if additional_signal_rx.is_some() => {
        if additional_signal.is_none() {
            // Every forwarder is gone (all senders dropped with the
            // loop): retire the arm rather than spin.
            *additional_signal_rx = None;
            IdleWake::Debounce
        } else {
            IdleWake::AutoReload
        }
    }
    // REQ-SHADOW-041: the asyncrewake completion wake. Read PER
    // ITERATION — a /reload swaps the runner mid-session and an old
    // handle would go silent forever. Payload-free on purpose: the
    // drain face is the single authority over WHAT arrived.
    () = async {
        match rewake_notify.as_ref() {
            Some(notify) => notify.notified().await,
            None => std::future::pending().await,
        }
    }, if rewake_notify.is_some() => {
        IdleWake::Rewake
    }
    // 2026-10-19: a detached `task` delegation finished while idle.
    // Same per-iteration re-read as the rewake arm (a /reload swaps
    // the runner). It resolves to the SAME `Rewake` disposition: the
    // arm drains both sources, so one submission path serves them.
    () = async {
        match delegation_notify.as_ref() {
            Some(notify) => notify.notified().await,
            None => std::future::pending().await,
        }
    }, if delegation_notify.is_some() => {
        IdleWake::Rewake
    }
    // The background-delegation band's idle clock (2026-10-22): the
    // idle loop otherwise draws only on keys, so without a wake the
    // pinned band would freeze (its elapsed clock and its very
    // existence) until the operator typed something. The relay is
    // hooked to no event — a detached child's records never reach
    // this process's model — so a slow poll is the only way the band
    // can appear, age and disappear while the session sits idle.
    // Armed ONLY while a background delegation is live (the same
    // gated-arm discipline as the debounce above): no children, no
    // wake, no wasted paint.
    () = tokio::time::sleep(BACKGROUND_BAND_TICK), if band_running => {
        IdleWake::BandTick
    }
    // Contract 230 revision (2026-11-03): the footer's branch label is
    // derived from the repository HEAD, so it needs its own clock — the
    // idle loop otherwise repaints only on keys, and a `git switch` in
    // another terminal stayed invisible until the operator typed.
    //
    // The clock lives on the POLLER thread (review pass 2026-11-03): this
    // arm only awaits the poller's "the label moved" signal, so the idle
    // select never touches the filesystem and never spawns `git` — a hung
    // mount stalls the poller alone. Only a real MOVE wakes the loop: an
    // idle session must stay byte-silent and paint-free (the profile face
    // measures exactly that quiet window), and a per-beat repaint would be
    // pure cost with no visible change.
    () = branch.moved() => {
        IdleWake::BranchTick
    }
    // REQ-SHADOW-049-STATUS: the IDE selection cache's own clock. The pump
    // tasks write from their own tasks, so without this arm a selection (or a
    // connection ending) never wakes the idle loop — it parked on the keyboard
    // and the footer kept drawing the previous file/range until the operator
    // pressed a key (the "status bar still shows the closed file" report).
    // `ide_seen` is the version read at the same point the frame reads the
    // cache, so a write that landed between that read and this wait resolves
    // immediately instead of being missed.
    () = ide_cache.wait_for_change(ide_seen) => {
        IdleWake::IdeChanged
    }
    };
    Some(idle)
}
