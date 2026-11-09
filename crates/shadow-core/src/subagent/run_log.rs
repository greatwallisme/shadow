//! The producer-side writer of per-child run logs (contract 211, single-writer
//! form 2026-10-21).
//!
//! A delegation's transcript used to reach its run log through the PARENT's
//! persistence path: every streamed child fragment rode the parent's retained
//! event list, the parent's mirror and the parent's flusher, and the store
//! diverted origin-bearing rows into the child file. That kept one token-sized
//! event per fragment resident in the parent for the whole turn (several
//! copies, the 2026-10-21 field report: ~2 GB RSS during a three-child
//! review). The runtime now writes each child's log itself, from the child's
//! own folded records, so the parent never holds child fragments at all.
//!
//! Ordering: one writer thread per session store serializes every append, so a
//! child's start, its records in emission order, usage and stop land in the
//! order they were produced — the run log's monotone (ts, seq) dedup cursor
//! never sees a late earlier row.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use shadow_protocol::{Event, EventOrigin};

/// Most messages the writer queue holds. A batch is one 500 ms window of one
/// child, so this is minutes of backlog for a wide fan-out; past it the
/// writer is stalled (slow or full disk) and rows are shed instead of
/// accumulating the memory the producer-side writer exists to bound.
///
/// The bound is on MESSAGE COUNT, not bytes (2026-10-22 review note, stated
/// honestly): a turn-end `land(whole=true)` batch carries full-fidelity tool
/// results, so the queue's real resident memory is `cap × largest batch` and
/// is not tightly bounded. Producers are never throttled — a full queue
/// sheds. A byte-based cap would need a shared counter incremented on send
/// and decremented by the writer; that is deliberately not done here, because
/// shedding already stops the queue growing without bound and the accounting
/// would add a second contention point on the fan-out hot path.
const WRITER_QUEUE_CAP: usize = 1024;

/// How long a lifecycle batch may wait for queue room before it is counted as
/// dropped (2026-10-22 review fix). Bounded on purpose: the alternative —
/// waiting forever — hangs the delegation on a wedged writer.
const LIFECYCLE_SEND_BUDGET: Duration = Duration::from_secs(2);

/// How long [`RunLogSink::flush`] may wait to reach and hear back from the
/// writer (2026-10-22 review fix). The delegation's completion path runs
/// through that wait, so it must terminate even when the writer is wedged.
const FLUSH_BUDGET: Duration = Duration::from_secs(5);

/// Where child rows are written: the session store plus the CURRENT session
/// id cell (shared with the tool context, so a fork re-points the target).
#[derive(Clone)]
pub struct RunLogSink {
    store: shadow_rollout::SessionStore,
    session_id: Arc<std::sync::RwLock<Option<String>>>,
    queue: mpsc::SyncSender<WriterMessage>,
    /// Row batches shed because the queue was full (shared by every clone).
    dropped: Arc<AtomicU64>,
    /// Row batches lost because the writer thread is gone (2026-10-22 review
    /// fix). Counted separately from `dropped`: a shed batch means "slow",
    /// this means "nothing is being written at all".
    disconnected: Arc<AtomicU64>,
}

/// One message to the writer thread.
enum WriterMessage {
    /// Append these child rows to the named session's child logs.
    Rows(String, Vec<Event>),
    /// Acknowledge once every earlier message has been written.
    Barrier(tokio::sync::oneshot::Sender<()>),
}

impl std::fmt::Debug for RunLogSink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RunLogSink")
            .field("root", &self.store.root())
            .finish_non_exhaustive()
    }
}

impl RunLogSink {
    /// A sink over `store`, writing for whatever session `session_id` names
    /// at write time. Spawns the writer thread; it exits when the last clone
    /// of the sink is dropped.
    #[must_use]
    pub fn new(
        store: shadow_rollout::SessionStore,
        session_id: Arc<std::sync::RwLock<Option<String>>>,
    ) -> Self {
        let (queue, inbox) = mpsc::sync_channel::<WriterMessage>(WRITER_QUEUE_CAP);
        let writer_store = store.clone();
        let spawned = std::thread::Builder::new()
            .name("shadow-runlog".to_owned())
            .spawn(move || {
                for message in inbox {
                    match message {
                        WriterMessage::Rows(session, rows) => {
                            // Best-effort like the former divert: a child log
                            // failure never fails the delegation.
                            let _ = writer_store.append_child_rows(&session, &rows);
                        }
                        WriterMessage::Barrier(ack) => {
                            let _ = ack.send(());
                        }
                    }
                }
            });
        if let Err(error) = spawned {
            tracing::warn!(%error, "subagent run-log writer thread failed to start");
        }
        Self::with_queue(store, session_id, queue)
    }

    /// A sink over an existing writer queue (the seam the overflow tests
    /// drive with a queue nobody drains).
    fn with_queue(
        store: shadow_rollout::SessionStore,
        session_id: Arc<std::sync::RwLock<Option<String>>>,
        queue: mpsc::SyncSender<WriterMessage>,
    ) -> Self {
        Self {
            store,
            session_id,
            queue,
            dropped: Arc::new(AtomicU64::new(0)),
            disconnected: Arc::new(AtomicU64::new(0)),
        }
    }

    /// Queues rows for the current session; a sink with no session identity
    /// (a headless run that never wired one) writes nothing.
    fn send(&self, rows: Vec<Event>) {
        self.send_batch(rows, false);
    }

    /// The session identity the shared cell currently names, if any.
    ///
    /// Used once at [`ChildRunLog::new`] so a delegation pins the session its
    /// rows land under.
    #[must_use]
    pub fn current_session(&self) -> Option<String> {
        shadow_protocol::lock::read(&self.session_id).clone()
    }

    /// The run-log file path for `subagent_id` under `session`, or `None` when
    /// the caller has no session identity.
    ///
    /// The layout is contract 211's: `sessions/<session_id>/subagents/<id>.jsonl`
    /// under the store root. Derived here (rather than re-joined by callers)
    /// so the failure face and the writer cannot disagree about where a
    /// child's transcript lives — the whole point of naming this path to an
    /// operator is that following it actually opens the file.
    #[must_use]
    pub fn path_for_session(&self, session: &str, subagent_id: &str) -> std::path::PathBuf {
        self.store
            .sessions_dir()
            .join(session)
            .join("subagents")
            .join(format!("{subagent_id}.jsonl"))
    }

    /// Queues one batch, choosing between shedding and blocking (2026-10-22
    /// review fixes).
    ///
    /// `must_land` batches carry a delegation's lifecycle rows — its
    /// `subagent_usage` and `subagent_stop`. Shedding those would leave a run
    /// log that ends mid-transcript while [`Self::flush`] still reports it
    /// complete, breaking the dense-start/dense-stop invariant spec 211
    /// states. So a must-land batch waits for room instead of being dropped;
    /// the wait is bounded so a wedged writer cannot hang the producer
    /// forever, and giving up is COUNTED and WARNED rather than silent.
    ///
    /// Best-effort batches (the 500 ms window landings) keep shedding: they
    /// are a replay of a transcript the child mirror also holds, so losing
    /// one degrades the live face without corrupting the record set.
    fn send_batch(&self, rows: Vec<Event>, must_land: bool) {
        if rows.is_empty() {
            return;
        }
        let session = shadow_protocol::lock::read(&self.session_id).clone();
        let Some(session) = session else {
            return;
        };
        let mut message = WriterMessage::Rows(session, rows);
        if !must_land {
            match self.queue.try_send(message) {
                Ok(()) => return,
                Err(mpsc::TrySendError::Full(_)) => {
                    self.record_shed("subagent run-log writer is backed up; dropping row batches");
                }
                Err(mpsc::TrySendError::Disconnected(_)) => {
                    self.record_disconnect(
                        "subagent run-log writer is gone; rows are being discarded",
                    );
                }
            }
            return;
        }
        // A lifecycle batch: wait for room, bounded.
        let waited = std::time::Instant::now();
        loop {
            match self.queue.try_send(message) {
                Ok(()) => return,
                Err(mpsc::TrySendError::Full(back)) => {
                    message = back;
                    if waited.elapsed() >= LIFECYCLE_SEND_BUDGET {
                        self.record_shed(
                            "subagent run-log writer is backed up; a lifecycle batch was dropped",
                        );
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(2));
                }
                Err(mpsc::TrySendError::Disconnected(_)) => {
                    self.record_disconnect(
                        "subagent run-log writer is gone; lifecycle rows were discarded",
                    );
                    return;
                }
            }
        }
    }

    /// Counts one shed batch and warns on the first and every 100th after.
    fn record_shed(&self, what: &str) {
        let shed = self.dropped.fetch_add(1, Ordering::Relaxed) + 1;
        if shed == 1 || shed.is_multiple_of(100) {
            tracing::warn!(shed, cap = WRITER_QUEUE_CAP, "{what}");
        }
    }

    /// Counts one batch lost because the writer thread is GONE (2026-10-22
    /// review fix). The former code matched only `Full`, so a dead writer
    /// silently discarded everything with `dropped` stuck at 0 — the loss was
    /// invisible in exactly the case where it is total.
    fn record_disconnect(&self, what: &str) {
        let lost = self.disconnected.fetch_add(1, Ordering::Relaxed) + 1;
        if lost == 1 || lost.is_multiple_of(100) {
            tracing::warn!(lost, "{what}");
        }
    }

    /// Resolves once every row queued so far has been written: a
    /// delegation's log is complete on disk before its result returns.
    ///
    /// Bounded (2026-10-22 review fix). The former loop retried a full queue
    /// every 10 ms with no cap and no cancellation, and `close_run_log` is
    /// awaited after the cancel/stop select — so a writer wedged on a hung
    /// filesystem hung the delegation forever, INCLUDING one the operator had
    /// just cancelled. Past [`FLUSH_BUDGET`] the flush reports the loss and
    /// returns, so the delegation can always complete.
    pub async fn flush(&self) {
        let (ack, done) = tokio::sync::oneshot::channel();
        // The barrier is never shed (a lost one would return the delegation
        // before its log is complete): wait for queue room without blocking
        // the runtime thread.
        let mut message = WriterMessage::Barrier(ack);
        let deadline = tokio::time::Instant::now() + FLUSH_BUDGET;
        loop {
            match self.queue.try_send(message) {
                Ok(()) => {
                    // The ack itself is bounded too: a writer that took the
                    // barrier but then wedged must not hang us either.
                    if tokio::time::timeout(FLUSH_BUDGET, done).await.is_err() {
                        self.record_shed(
                            "subagent run-log flush timed out waiting for the writer; \
                             the log may be incomplete",
                        );
                    }
                    return;
                }
                Err(mpsc::TrySendError::Full(back)) => {
                    message = back;
                    if tokio::time::Instant::now() >= deadline {
                        self.record_shed(
                            "subagent run-log flush could not reach the writer; \
                             the log may be incomplete",
                        );
                        return;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                Err(mpsc::TrySendError::Disconnected(_)) => {
                    self.record_disconnect(
                        "subagent run-log writer is gone; the log is incomplete",
                    );
                    return;
                }
            }
        }
    }
}

/// One delegation's run-log cursor: which of the child's CURRENT-turn
/// records already went out. The child mirror restarts with every turn, so
/// the cursor is a position in the mirror, reset by [`Self::next_turn`].
#[derive(Debug)]
pub(super) struct ChildRunLog {
    sink: RunLogSink,
    origin: EventOrigin,
    /// The session this log's rows are written under, captured at OPEN time.
    ///
    /// Pinned here (not re-read from the shared cell at completion) because a
    /// detached delegation can outlive its parent turn: a later `/resume` or
    /// new session re-points the shared cell, and the rows written before the
    /// switch live under the OLD session. Reporting the current cell would
    /// name a file holding only the tail of the transcript while calling it
    /// "full transcript".
    session: Option<String>,
    /// The highest child-turn seq already handed to the writer.
    landed: u64,
    /// The spawn-scoped seq the next written row carries: the child log's
    /// own seq is re-assigned by the store, this only keeps the (ts, seq)
    /// dedup tie-break monotone across child turns.
    next_seq: u64,
}

impl ChildRunLog {
    pub(super) fn new(sink: RunLogSink, origin: EventOrigin) -> Self {
        let session = sink.current_session();
        Self {
            sink,
            origin,
            session,
            landed: 0,
            next_seq: 1,
        }
    }

    /// The child's run-log path under the session this log was OPENED for.
    ///
    /// `None` when the delegation had no session identity (nothing was ever
    /// written, so naming a path would be a lie).
    pub(super) fn path_for(&self, subagent_id: &str) -> Option<std::path::PathBuf> {
        self.session
            .as_deref()
            .map(|session| self.sink.path_for_session(session, subagent_id))
    }

    /// Writes runtime-produced lifecycle rows (start, guard, error, usage,
    /// stop) — already attributed.
    pub(super) fn lifecycle(&mut self, rows: &[Event]) {
        let rows: Vec<Event> = rows.iter().map(|row| self.stamp(row.clone())).collect();
        // must_land: these are the usage and stop rows. Shedding them would
        // end the log without a `subagent_stop` while `flush` still reported
        // success (2026-10-22 review fix).
        self.sink.send_batch(rows, true);
    }

    /// Writes the CLOSED prefix of the child's current-turn mirror beyond the
    /// cursor (an open streamed block waits for its closing record: one
    /// block, one line). `whole` lands everything, open block included — the
    /// turn ended or was interrupted.
    pub(super) fn land(&mut self, mirror: &std::sync::RwLock<Vec<Event>>, whole: bool) {
        let rows: Vec<Event> = {
            let Ok(turn) = mirror.read() else {
                return;
            };
            let start = turn.partition_point(|event| event.seq <= self.landed);
            let fresh = &turn[start..];
            let cut = if whole {
                fresh.len()
            } else {
                shadow_protocol::closed_run_prefix(fresh).unwrap_or(0)
            };
            let Some(last) = fresh[..cut].last() else {
                return;
            };
            self.landed = last.seq;
            fresh[..cut].to_vec()
        };
        // Only the child's OWN records: a grandchild's rows reach this mirror
        // through the child's drain already attributed, and the grandchild's
        // own writer is their single writer.
        let rows: Vec<Event> = rows
            .into_iter()
            .filter(|row| row.origin.is_none())
            .map(|row| self.attribute(row))
            .collect();
        self.sink.send(rows);
    }

    /// Resets the mirror cursor for the child's next turn (its mirror is
    /// cleared at `run_turn` entry, and its seqs restart at 1).
    pub(super) fn next_turn(&mut self) {
        self.landed = 0;
    }

    /// The sink, for the delegation-end flush (taken out so no lock is
    /// held across the await).
    pub(super) fn sink(&self) -> RunLogSink {
        self.sink.clone()
    }

    /// Stamps the spawn's identity onto a child-own record and gives it the
    /// spawn-scoped seq.
    fn attribute(&mut self, mut row: Event) -> Event {
        row.turn_id.clone_from(&self.origin.subagent_id);
        row.origin = Some(self.origin.clone());
        self.stamp(row)
    }

    fn stamp(&mut self, mut row: Event) -> Event {
        row.seq = self.next_seq;
        self.next_seq += 1;
        row
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows() -> Vec<Event> {
        let event: Event = serde_json::from_str(
            r#"{"seq":1,"ts":"2026-10-22T00:00:00Z","turn_id":"t","kind":{"type":"text_delta","index":0,"text":"x"}}"#,
        )
        .expect("event json");
        vec![event]
    }

    fn stalled_sink(cap: usize) -> (RunLogSink, mpsc::Receiver<WriterMessage>) {
        let dir = tempfile::tempdir().expect("temp dir");
        let store = shadow_rollout::SessionStore::new(dir.path().join(".shadow"));
        let session = Arc::new(std::sync::RwLock::new(Some("s1".to_owned())));
        let (queue, inbox) = mpsc::sync_channel(cap);
        (RunLogSink::with_queue(store, session, queue), inbox)
    }

    #[test]
    fn test_stalled_writer_sheds_batches_instead_of_growing() {
        // review_tmp #8: with the writer stalled, the queue holds at most
        // its cap and every further batch is counted and dropped.
        let (sink, inbox) = stalled_sink(2);
        for _ in 0..5 {
            sink.send(rows());
        }
        assert_eq!(
            sink.dropped.load(Ordering::Relaxed),
            3,
            "5 sent into a 2-slot queue"
        );
        assert_eq!(
            inbox.try_iter().count(),
            2,
            "the queue never exceeded its cap"
        );
    }

    #[tokio::test]
    async fn test_flush_barrier_waits_for_room_instead_of_dropping() {
        // The completion barrier is never shed: with a full queue, flush
        // resolves once the writer drains and acknowledges it.
        let (sink, inbox) = stalled_sink(1);
        sink.send(rows());
        let drain = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(60));
            for message in inbox {
                if let WriterMessage::Barrier(ack) = message {
                    let _ = ack.send(());
                    return;
                }
            }
        });
        tokio::time::timeout(Duration::from_secs(5), sink.flush())
            .await
            .expect("flush resolves once the queue drains");
        drain.join().expect("drain thread joins");
        assert_eq!(
            sink.dropped.load(Ordering::Relaxed),
            0,
            "the barrier is not a dropped batch"
        );
    }
    #[test]
    fn test_lifecycle_batch_waits_for_room_instead_of_shedding() {
        // 2026-10-22 review fix: lifecycle batches (usage + subagent_stop)
        // used to be shed like any window landing, so a saturated writer
        // could end a run log without its stop row while `flush` still
        // acked completion. A must-land batch waits for room instead.
        let (sink, inbox) = stalled_sink(1);
        // Fill the single slot with a best-effort batch.
        sink.send(rows());
        // A lifecycle batch must not be dropped: drain from another thread.
        let drain = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            let mut taken = Vec::new();
            for message in inbox {
                if let WriterMessage::Rows(session, batch) = message {
                    taken.push((session, batch));
                }
                if taken.len() == 2 {
                    break;
                }
            }
            taken
        });
        let mut log = ChildRunLog::new(
            sink.clone(),
            EventOrigin {
                subagent_id: "sub-1".to_owned(),
                agent_name: "finder".to_owned(),
                depth: 1,
                parent_call_id: Some("call-1".to_owned()),
            },
        );
        log.lifecycle(&rows());
        let taken = drain.join().expect("drain joins");
        assert_eq!(taken.len(), 2, "both batches landed: {}", taken.len());
        assert_eq!(
            sink.dropped.load(Ordering::Relaxed),
            0,
            "a lifecycle batch is never shed while room eventually arrives"
        );
    }

    #[test]
    fn test_disconnected_writer_is_counted_not_silent() {
        // 2026-10-22 review fix: the try_send match covered only `Full`, so a
        // vanished writer thread discarded every later batch with `dropped`
        // stuck at 0 and nothing in the log.
        let (queue, inbox) = mpsc::sync_channel(1);
        drop(inbox);
        let dir = tempfile::tempdir().expect("temp dir");
        let store = shadow_rollout::SessionStore::new(dir.path().join(".shadow"));
        let session = Arc::new(std::sync::RwLock::new(Some("s1".to_owned())));
        let sink = RunLogSink::with_queue(store, session, queue);
        sink.send(rows());
        assert_eq!(
            sink.disconnected.load(Ordering::Relaxed),
            1,
            "the loss is counted, not swallowed"
        );
        assert_eq!(
            sink.dropped.load(Ordering::Relaxed),
            0,
            "a dead writer is not reported as a full queue"
        );
    }

    #[tokio::test]
    async fn test_flush_is_bounded_when_the_writer_never_drains() {
        // 2026-10-22 review fix: flush retried a full queue every 10 ms with
        // no cap, and `close_run_log` awaits it AFTER the cancel/stop select
        // — so a wedged writer hung a delegation forever, cancelled or not.
        let (sink, inbox) = stalled_sink(1);
        sink.send(rows());
        let result = tokio::time::timeout(Duration::from_secs(20), sink.flush()).await;
        assert!(
            result.is_ok(),
            "flush must terminate even when the queue never drains"
        );
        assert!(
            sink.dropped.load(Ordering::Relaxed) > 0,
            "the give-up is counted"
        );
        drop(inbox);
    }
}
