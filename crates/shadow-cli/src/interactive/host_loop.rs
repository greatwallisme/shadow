//! The host-loop cluster: the live-turn flusher and its lane, the torn-TTY
//! watchdog and its fd probe, the idle-wake vocabulary, the frame-dirty draw
//! policy, and the memory-arm handles.
//!
//! These are the pieces that decide WHEN to paint and WHEN to give the
//! terminal back — the loop's host side, as opposed to the turn side
//! ([`super::turn_feed`]) or the command side ([`super::submit`]).
//!
//! THE BODIES ARE MOVED VERBATIM (opt-cli §四 target). Only the four-space
//! de-indent is mechanical. The flush and draw ordering is behaviour
//! (`pty_e2e` pins frame timing), so nothing here was reordered.

use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers};
use shadow_core::agent::AgentLoop;
use shadow_tui::render::Model;

/// The 224 injection consumption point's memory arms (contracts 160/196,
/// review F-4/F-5): each injected line spawns ONE task carrying both side
/// effects (the prompt-history record, the 160 prose gate) so the core
/// request-assembly path never runs the blocking flock/read of
/// `history::record` inline, and the handles land here so the exit drain
/// can join them — a fully detached task would be dropped by runtime
/// teardown and the arm lost. Completed handles linger until exit; awaiting
/// one is immediate.
#[derive(Clone, Default)]
pub(crate) struct MemoryArms(
    pub(crate) std::sync::Arc<std::sync::Mutex<Vec<tokio::task::JoinHandle<()>>>>,
);
impl MemoryArms {
    /// Registers one spawned consumption task.
    pub(crate) fn arm(&self, handle: tokio::task::JoinHandle<()>) {
        shadow_protocol::lock::lock(&self.0).push(handle);
    }

    /// Awaits every registered arm. The exit drain joins BEFORE the 160
    /// extraction drain reads the gate these arms charge.
    pub(crate) async fn join_all(&self) {
        let handles = std::mem::take(&mut *shadow_protocol::lock::lock(&self.0));
        for handle in handles {
            let _ = handle.await;
        }
    }
}

/// Mid-turn streaming persistence (contract 155): the interactive turn loop
/// lands the events the turn has already produced on disk while the turn is
/// still running, so a crash or terminal hangup mid-turn loses at most the
/// throttle window — not the whole turn — and `tail -f` on the session file
/// shows blocks as they stream.
///
/// THE SOURCE (2026-10-21 revision): the PRODUCER-side mirror, read past a
/// landed-seq watermark once per window. The mirror never loses an event and
/// holds every streamed block already folded whole, so the flusher keeps no
/// copy of its own: no bus-seq contiguity rule, no parked gap, no lag
/// re-baseline. A `Lagged` live bus only drops presentation frames; it can
/// no longer stall or truncate persistence.
///
/// THE CURSOR RULE (155 review fix): event seq is TURN-LOCAL and the cursor
/// only advances over what actually LANDED; every tail predicate filters
/// `seq > cursor`, so nothing is ever written twice.
///
/// The flush runs OFF the event loop (a dedicated blocking task owns the
/// fsync), so a slow disk never stalls rendering, keys or live-stream
/// consumption.
#[derive(Debug)]
pub(crate) struct LiveTurnFlusher {
    /// Highest seq that has LANDED (0 = nothing this turn).
    pub(crate) cursor: u64,
    /// When the last flush attempt happened (throttle window + failure
    /// backoff anchor — 155 review fix: an attempt that FAILED also moves
    /// this, so a persistent write error degrades to one retry per window
    /// instead of a per-tick retry storm).
    pub(crate) last_flush: std::time::Instant,
    /// The throttle window between disk flush attempts.
    pub(crate) interval: std::time::Duration,
    /// True after one mid-turn flush attempt failed: mid-turn persistence
    /// degrades for the rest of the turn (the completion tail still lands
    /// everything past the cursor from the returned list — the single
    /// source heals the window).
    pub(crate) degraded: bool,
}

/// Surfaces one diagnostics alert in the interactive session (2026-10-21
/// user decision): the diagnostics log records it, `--debug` adds a trace
/// row, and the timeline keeps ONE row per alert kind refreshed in place —
/// a long climb no longer stacks a row per fire. Nothing reaches the
/// session JSONL: an alert is harness self-observation, not conversation.
/// A notice, never stderr: the TUI owns the alternate screen.
pub(crate) fn surface_diag_alert(model: &mut Model, alert: &shadow_debug::AlertRecord) {
    // The durable record is written by `shadow_debug::fire_alert` through the
    // session sink; this face adds the operator-visible timeline row only.
    crate::diag::log_alert(alert);
    model.note_resource_alert(
        alert.alert,
        alert.duration_ms,
        alert.cpu_milli_pct,
        alert.rss_bytes,
        alert.hot_thread.as_deref(),
    );
}

/// Whether a live-bus event is presentation-only: it renders, but never
/// moves the replay cursor nor enters the flusher. A debug trace rides its
/// own seq counter (contract 191); a subagent's streamed text or reasoning
/// (2026-10-21) carries the parent's tail seq and is persisted on the
/// producer side into the child's run log — the parent session never holds
/// it.
pub(crate) fn is_live_only(event: &shadow_protocol::Event) -> bool {
    use shadow_protocol::EventKind;
    matches!(event.kind, EventKind::DebugTrace { .. })
        || (event.origin.is_some()
            && matches!(
                event.kind,
                EventKind::TextDelta { .. } | EventKind::ReasoningDelta { .. }
            ))
}

/// The lane between the event loop and the off-loop flush task (contract
/// 155 review fix; single-flight since the 2026-09-21 revision): at most
/// one flush is in flight at a time, and the caller must gate on `busy()`
/// before sending — a batch is never detached. A detached batch's fate is
/// unknowable (its write may land after the detach), so the re-queued copy
/// could double-append lines whose write succeeded; waiting one throttle
/// window instead keeps every batch's outcome observed exactly once (and
/// the turn-end arms wait the port out before their tail —
/// `settle_waiting` — so turn end observes it too). Outcomes are drained
/// with `try_recv` (no awaiting) on the event loop, so it is never parked
/// on a slow-disk fsync.
pub(crate) struct FlushLane {
    /// The batch currently in flight, kept so its outcome pairs with the
    /// right events on settle.
    pub(crate) sent: Vec<shadow_protocol::Event>,
    /// The completion port of the in-flight flush; `None` when idle.
    pub(crate) rx: Option<tokio::sync::oneshot::Receiver<bool>>,
}

/// The interactive render loop: reads keys (including a prompt buffer), submits
/// prompts to the agent loop, and redraws the model after every event batch.
/// Ctrl-C interrupts an in-flight turn or quits when idle; `q` / `Esc` quit.
/// Every turn is persisted to the session store and the cancel state is reset
/// so the next prompt keeps working (contract 052). The user prompt is
/// persisted before the turn and a failed turn's terminal events after it,
/// matching the `run` mode's persistence symmetry (contract 065).
/// The single normal-exit arm of the TUI lifecycle (shadow-146): flipping
/// the SAME watch the signals and the hangup probe use releases the blocking
/// Kernel ground truth for the torn-terminal check (shadow-166): a pty
/// ripped out of devtmpfs reports `st_nlink == 0` while every live device
/// node carries exactly one link. One predicate, two callers — the reader
/// fast path and the independent watchdog must never drift apart.
#[cfg(unix)]
pub(crate) fn fd_link_broken(fd: libc::c_int) -> bool {
    // SAFETY: zeroed scratch for a kernel-populated stat plus an fstat on
    // a descriptor this process owns; `st` is a valid local and the
    // pointer is passed explicitly.
    unsafe {
        let mut st: libc::stat = std::mem::zeroed();
        libc::fstat(fd, &raw mut st) == 0 && st.st_nlink == 0
    }
}

// Unix-only: the watchdog's premise is `st_nlink == 0` on a devtmpfs pts, and
// `fd_link_broken` it calls is `cfg(unix)`. Windows has no equivalent
// torn-terminal shape, so the function is absent there rather than a no-op.
#[cfg(unix)]
#[allow(
    clippy::exit,
    reason = "torn-terminal last resort: the pts is unlinked so raw-mode restore has no target; termination beats an immortal burning process"
)]
pub(crate) fn spawn_torn_tty_watchdog(probe: ProbeFd, hangup: tokio::sync::watch::Sender<bool>) {
    std::thread::spawn(move || {
        let fd = probe.raw();
        loop {
            std::thread::sleep(std::time::Duration::from_millis(300));
            if fd_link_broken(fd) {
                let _ = hangup.send(true);
                std::thread::sleep(std::time::Duration::from_millis(200));
                std::process::exit(0);
            }
        }
    });
}

pub(crate) fn request_reader_shutdown(tx: &tokio::sync::watch::Sender<bool>) {
    let _ = tx.send(true);
}

/// Which descriptor kind the tty rule selects — the pure core of
/// [`ProbeFd::open`], mirroring crossterm's own source resolution: a tty
/// stdin IS the event descriptor; anything else falls back to `/dev/tty`
/// so redirected stdin never splits hangup detection from key consumption
/// (shadow-146).
#[cfg(unix)]
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ProbeFdKind {
    Stdin,
    DevTty,
}

/// The shared resolution rule (pure, unit-tested): a tty stdin selects the
/// stdin descriptor itself; any other stdin kind falls back to `/dev/tty`.
#[cfg(unix)]
pub(crate) fn probe_fd_kind(stdin_is_tty: bool) -> ProbeFdKind {
    if stdin_is_tty {
        ProbeFdKind::Stdin
    } else {
        ProbeFdKind::DevTty
    }
}

/// The hangup-probe descriptor (shadow-146): resolved by the same rule
/// crossterm uses for its event source. Holding the opened `/dev/tty` file
/// keeps the fd alive for the lifetime of the reader task.
#[cfg(unix)]
pub(crate) enum ProbeFd {
    Stdin,
    DevTty(std::fs::File),
}

/// Classifies one NON-BLOCKING tty poll for hangup (shadow-146): HUP-family
/// bits mean the terminal died; `EINTR` is transient and retried on the next
/// cycle; any other poll error means the descriptor itself is unusable and
/// the session must leave. Readiness bits (`POLLIN`) are deliberately NOT
/// classified here — keyboard readiness belongs to crossterm's event source.
#[cfg(unix)]
pub(crate) fn hangup_decision(ready: i32, errno: Option<i32>, revents: i16) -> bool {
    if ready < 0 {
        return errno != Some(libc::EINTR);
    }
    revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0
}

/// What woke the idle select inside [`event_loop`]: a terminal event, or the
/// completion debounce deadline that demands a loop-back so the head-of-body
/// refresh turns the dirty flag into a menu (contract 152 revision).
pub(crate) enum IdleWake {
    /// An asyncrewake completion landed while idle (REQ-SHADOW-041): the
    /// wake arm drains, persists every completion as an event, and a
    /// blocking one takes the user submission path as a new turn. A finished
    /// detached `task` delegation resolves here too (2026-10-19) — the same
    /// arm drains its completion queue, so one submission path serves both.
    Rewake,
    /// A question dialog signal arrived with no turn to own it (contract
    /// 189): the same stale-window discipline as [`IdleWake::Approval`].
    Question,
    /// The turn-end memory arms sent banner/lifecycle events (contract 180
    /// 2026-09-23): the idle arm drains the channel onto the model — the
    /// status bar arms/clears and the banner lands even while idle.
    Memory,
    /// A diagnostics alert fired while idle (REQ-SHADOW-047): persisted and
    /// folded in the select arm; this marker only routes the wake.
    DiagAlert,
    /// A key / resize / paste event, or the receive timeout.
    Event(Result<Option<Event>, tokio::time::error::Elapsed>),
    /// The completion debounce deadline elapsed.
    Debounce,
    /// The background-band poll elapsed while a detached delegation runs
    /// (2026-10-22): the idle arm re-renders so the pinned band can appear,
    /// age and disappear without an operator keystroke.
    BandTick,
    /// The branch-label poll elapsed (contract 230 revision, 2026-11-03):
    /// the loop head's `refresh_stats` re-reads HEAD (TTL-throttled), so a
    /// `git switch` made outside the session reaches the footer on an idle
    /// session — no keystroke required. This marker only routes the wake.
    BranchTick,
    /// The IDE selection cache changed (REQ-SHADOW-049-STATUS): a pump task
    /// wrote a new selection, or a connection ended and retired its entry. The
    /// loop head re-reads the cache through `sync_frame`, so the footer's
    /// `ide:` segment follows the editor without a keystroke — without this
    /// wake the idle loop parked on the keyboard and the footer kept drawing
    /// the previous file/range.
    IdeChanged,
    /// A park-driven dialog signal arrived while idle (contract 169
    /// revision): a late park whose turn died right after — the idle arm
    /// consumes (drains) it so the stale signal can never linger into the
    /// next turn. The payload is intentionally unused here: the idle loop
    /// never renders a dialog (no turn owns the gate while idle).
    Approval,
    /// The background MCP handshakes settled (contract 186): the idle arm
    /// lands the registration, rebuilds the prompt over the enlarged
    /// toolset and notices the timeline. IDLE ONLY by construction — the
    /// mid-turn select holds `&mut agent` in the run future, so the landing
    /// (which reads `agent.registry()` and rebuilds the prompt) is
    /// structurally impossible mid-turn; a slow `npx` child completing
    /// during a turn lands right after that turn ends. The payload is the
    /// joined handshake outcome (a `None` join means the task panicked or
    /// was cancelled — degrade to an empty landing).
    McpWiring(Option<Vec<shadow_mcp::HandshakeOutcome>>),
    /// The extension watcher detected a skills / agents change (contract
    /// 228): the idle arm runs the RESTRICTED auto-apply inline — the
    /// non-privileged classes only (skills / agents; the security gate
    /// keeps permission / settings / hooks / commands manual-only). IDLE
    /// ONLY by construction, same discipline as the wiring arm: the apply
    /// reads `&mut agent` for the prompt rebuild, so a signal landing
    /// mid-turn queues in the channel and drains on the next idle wake.
    AutoReload,
}

/// The toolset-correction notice texts, one per `toolset_changed` report
/// (contract 186 revision, review finding MC-2 + review fix): the single
/// source the wiring arm emits and the shape test pins — the corrected
/// server is NAMED, never a silent prefix fix. The texts promise "table
/// rebuilt", so the wiring arm emits them only after the rebuild actually
/// ran; the deferred arm (no assembly snapshot) keeps its own truthful
/// "rebuild skipped" notice instead.
pub(crate) fn toolset_changed_notices<'a>(
    reports: impl Iterator<Item = &'a shadow_mcp::McpServerReport>,
) -> Vec<String> {
    reports
        .filter(|report| report.toolset_changed)
        .map(|report| {
            format!(
                "mcp {} toolset changed ({} tools now); table rebuilt",
                report.name,
                report.tools.len()
            )
        })
        .collect()
}

/// Pulls the live context stats from the core query surface into the model
/// (contract 131): ctx usage from the message estimate vs the budget window,
/// the steady cache hit rate, and the token flow. The ctx pair reads the
/// core-published snapshot (contract 176) — the same
/// `estimate_tokens_messages` value the loop publishes after every store
/// change, so this path and the mid-turn path share one source. The
/// permission mode is not injected here: the contract-182 runtime segment
/// (`PermissionMode.label()`) is its only footer surface.
pub(crate) fn refresh_stats(
    agent: &AgentLoop,
    model: &mut Model,
    branch: &super::BranchShare,
    diag: Option<&shadow_debug::DiagShare>,
) {
    let (used, window) = agent.ctx_snapshot().get();
    // REQ-SHADOW-047-TUI: the resource readout rides the SAME
    // snapshot-injection discipline — tick-read from the diagnostics
    // sampler's latest sample, never an event.
    let (rss_bytes, cpu_milli_pct) = diag
        .and_then(shadow_debug::DiagShare::snapshot)
        .map_or((None, None), |sample| {
            (Some(sample.rss_bytes), Some(sample.cpu_milli_pct))
        });
    // The compacting word resets through the same live-handle family
    // (contract 027 revision 2026-09-29b): rounds run inside `run_turn`, so
    // at idle and post-turn sync points the flag is already cleared — this
    // line makes that invariant structural instead of assumed.
    model.activity.compacting = agent
        .compaction_active_handle()
        .load(std::sync::atomic::Ordering::Relaxed);
    // The hit rate rides the core-published snapshot handle (2026-09-10
    // revision of contract 176): the mid-turn run future pins `&mut agent`,
    // so the ticker can only read the atomics — same shape as the ctx
    // snapshot (contract 176). Tenths of a percent in the integer domain,
    // round-half-up at the display layer: a 967K-window session moves in
    // sub-percent steps, so an integer percent readout swallowed the
    // movement.
    let cache_hit = agent.hit_rate_snapshot().get();
    // The token flow is NOT rebuilt here (178 revision 2026-09-23 review):
    // the footer reads the model's TurnUsage accumulator directly via
    // `usage_flow` (contract 150, provider truth — the loop never rewrites
    // it from diagnostics polling or text estimates). The stats snapshot
    // therefore carries no tokens mirror, and no reset can leave a stale
    // flow riding every refresh.
    // The compaction trigger point rides the same injection: the footer
    // marks the ctx segment once usage reaches it, so `ctx 100.0%` can never
    // again read as "at the wall but nothing happens" (the denominator is the
    // effective window, and the trigger sits 13,000 tokens BELOW it).
    let ctx_threshold = agent.context_manager().budget().autocompact_threshold;
    // Contract 230 revision (2026-11-03) + the off-thread pass: the footer
    // label is a SNAPSHOT the poller publishes on its own thread. Nothing
    // here touches the filesystem or spawns a process, so a hung mount cannot
    // stall this injection path. `None` (no snapshot for this cwd yet) keeps
    // the previous frame instead of blanking the segment.
    if let Some(label) = branch.label_for(&agent.tool_context().cwd().get()) {
        model.stats.branch = label;
    }
    model.stats = shadow_tui::render::UiStats {
        ctx_used: used,
        ctx_window: window,
        ctx_threshold,
        // Tenths of a percent (0..=1000): the display layer renders the
        // decimal — an integer percent would swallow sub-percent movement.
        cache_hit,
        branch: model.stats.branch.clone(),
        rss_bytes,
        cpu_milli_pct,
    };
    // The background-delegation band's data source (2026-10-22): a detached
    // child's records never reach the model (the runtime's live channel is
    // re-armed per tool segment, and a `background: true` call ends its
    // segment at the dispatch ack), so the band is POLLED here instead of
    // driven by events. This is the sync point BOTH the idle loop and the
    // turn loop pass through, which is what keeps a band row correct whether
    // the child runs during a turn or after it. Idempotent, and cheap when
    // nothing is running: one lock, one empty vec, no disk IO.
    let running = agent
        .tool_context()
        .subagent()
        .map(|runner| runner.running_delegations())
        .unwrap_or_default();
    model.sync_running_delegations(&running);
}

/// The refresh decision for one mid-turn wake (contract 176, pure). Each
/// select arm maps to a wake kind; the policy decides whether the loop may
/// draw NOW, must only MARK the frame dirty (a later ticker paints it), or
/// must DRAW only when something changed since the last paint. Table-driven
/// in the tests: every kind is pinned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WakeKind {
    /// The streaming-event arm: deltas apply to the model but the terminal
    /// is NOT drawn per event — the next tick paints the batch.
    TurnEvent,
    /// The 100ms tick: paints only when the frame is dirty.
    Ticker,
    /// Keyboard / paste input: immediate echo (millisecond feedback).
    Input,
    /// The approval dialog opened or closed mid-turn (contract 169): paint
    /// the same frame.
    ApprovalNotify,
    /// The turn future settled: the completion arm paints the final state.
    RunDone,
    /// A one-shot completion path (bang shell, errors) outside the turn.
    /// Out of scope for this contract's loop (its draws stay as-is, spec
    /// 排除范围), listed so the mapping table stays total (the table-driven
    /// test constructs it — hence the dead-code expectation is lib-only).
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "the mapping table must enumerate every wake class the spec pins; the transient path itself is out of contract scope"
        )
    )]
    Transient,
}

/// What the loop should do with the terminal for this wake (contract 176).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DrawDecision {
    /// Paint the frame this instant (and clear the dirty flag).
    DrawNow,
    /// Mark the frame dirty; the next ticker tick paints it.
    MarkDirty,
    /// Paint only when the dirty flag is set (then clear it).
    DrawIfDirty,
}

/// The wake-to-draw mapping (contract 176, pure single source). Streaming
/// events quantify to the tick cadence; interaction and completion paths
/// stay immediate; the tick paints only when the frame changed.
pub(crate) fn render_policy(kind: WakeKind) -> DrawDecision {
    match kind {
        WakeKind::TurnEvent => DrawDecision::MarkDirty,
        WakeKind::Input | WakeKind::ApprovalNotify | WakeKind::RunDone | WakeKind::Transient => {
            DrawDecision::DrawNow
        }
        WakeKind::Ticker => DrawDecision::DrawIfDirty,
    }
}

/// True when `event` is a Ctrl-C press (contract 130): only a genuine key
/// press interrupts — a held key's auto-repeat (`KeyEventKind::Repeat`)
/// must not re-trigger the interrupt or exit paths.
pub(crate) fn is_ctrl_c(event: &Event) -> bool {
    matches!(
        event,
        Event::Key(key)
            if key.kind == KeyEventKind::Press
                && key.code == KeyCode::Char('c')
                && key.modifiers.contains(KeyModifiers::CONTROL)
    )
}

pub(crate) fn spawn_event_reader(
    #[cfg(unix)] probe: Option<ProbeFd>,
    shutdown: tokio::sync::watch::Receiver<bool>,
    hangup: tokio::sync::watch::Sender<bool>,
    tx: tokio::sync::mpsc::Sender<crossterm::event::Event>,
) -> tokio::task::JoinHandle<()> {
    let shutdown = shutdown;
    let hangup_tx = hangup;
    tokio::task::spawn_blocking(move || {
        // The shared tty-lifecycle probe resolves its descriptor by
        // crossterm's own rule (stdin when a tty, else /dev/tty): a
        // redirected stdin can no longer split hangup detection from key
        // consumption (shadow-146).
        #[cfg(unix)]
        let Some(probe) = probe else {
            // No controlling terminal: nothing readable can ever arrive;
            // tear down exactly like a hangup would.
            let _ = hangup_tx.send(true);
            return;
        };
        loop {
            if *shutdown.borrow() {
                break;
            }
            #[cfg(unix)]
            {
                // HUP-only, NON-blocking tty check (shadow-145's second
                // half): crossterm's source never wakes on POLLHUP, so
                // the probe stays — decoupled from key readiness, with
                // transient errors retried by `hangup_decision`.
                //
                // shadow-166 FAST PATH: a pty whose master died is torn
                // out of devtmpfs (`st_nlink == 0`) while its already-
                // open slave reads report EOF forever — crossterm's
                // readiness source then spins INSIDE its own poll and
                // this loop body would never run again. Kernel ground
                // truth beats readability lies; live tty nodes always
                // carry one link.
                if fd_link_broken(probe.raw()) {
                    let _ = hangup_tx.send(true);
                    break;
                }
                let mut fds = [libc::pollfd {
                    fd: probe.raw(),
                    events: libc::POLLIN,
                    revents: 0,
                }];
                // Safety: `fds` outlives the call and `1` matches its len.
                let ready = unsafe { libc::poll(fds.as_mut_ptr(), 1, 0) };
                if hangup_decision(
                    ready,
                    std::io::Error::last_os_error().raw_os_error(),
                    fds[0].revents,
                ) {
                    let _ = hangup_tx.send(true);
                    break;
                }
            }
            // Key/resize readiness comes ONLY from crossterm's event
            // source (shadow-146): its poll drains the internal
            // parsed-event queue first (burst input must not starve
            // after the first keystroke) and watches crossterm's
            // SIGWINCH pipe (idle resize redraws). A raw fd result
            // never gates `read()`.
            match crossterm::event::poll(std::time::Duration::from_millis(200)) {
                Ok(false) => continue,
                Err(_) => {
                    // The event source itself failed: neither keys nor
                    // resize can ever arrive again.
                    let _ = hangup_tx.send(true);
                    break;
                }
                Ok(true) => {}
            }
            if let Ok(event) = crossterm::event::read() {
                // Contract 195 noise gate: with mouse capture on
                // (any-event tracking), the terminal streams a Moved
                // record for every pointer motion. No consumer acts on
                // it (the router maps it to None) and one forwarded
                // motion would wake the render loop into a full frame —
                // a redraw storm at the terminal's report rate, the
                // waste class 176/185 removed. Dropped at the single
                // ingestion point; the router keeps its inert arm as the
                // second line of defense.
                if matches!(
                    &event,
                    crossterm::event::Event::Mouse(mouse)
                        if mouse.kind == crossterm::event::MouseEventKind::Moved
                ) {
                    continue;
                }
                if tx.blocking_send(event).is_err() {
                    break;
                }
            } else {
                // Terminal died between poll and read.
                let _ = hangup_tx.send(true);
                break;
            }
        }
    })
}
