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
use std::sync::mpsc;

use shadow_protocol::{Event, EventOrigin};

/// Where child rows are written: the session store plus the CURRENT session
/// id cell (shared with the tool context, so a fork re-points the target).
#[derive(Clone)]
pub struct RunLogSink {
    store: shadow_rollout::SessionStore,
    session_id: Arc<std::sync::RwLock<Option<String>>>,
    queue: mpsc::Sender<WriterMessage>,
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
        let (queue, inbox) = mpsc::channel::<WriterMessage>();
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
        Self {
            store,
            session_id,
            queue,
        }
    }

    /// Queues rows for the current session; a sink with no session identity
    /// (a headless run that never wired one) writes nothing.
    fn send(&self, rows: Vec<Event>) {
        if rows.is_empty() {
            return;
        }
        let session = match self.session_id.read() {
            Ok(slot) => slot.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        };
        if let Some(session) = session {
            let _ = self.queue.send(WriterMessage::Rows(session, rows));
        }
    }

    /// Resolves once every row queued so far has been written: a
    /// delegation's log is complete on disk before its result returns.
    pub async fn flush(&self) {
        let (ack, done) = tokio::sync::oneshot::channel();
        if self.queue.send(WriterMessage::Barrier(ack)).is_ok() {
            let _ = done.await;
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
    /// The highest child-turn seq already handed to the writer.
    landed: u64,
    /// The spawn-scoped seq the next written row carries: the child log's
    /// own seq is re-assigned by the store, this only keeps the (ts, seq)
    /// dedup tie-break monotone across child turns.
    next_seq: u64,
}

impl ChildRunLog {
    pub(super) fn new(sink: RunLogSink, origin: EventOrigin) -> Self {
        Self {
            sink,
            origin,
            landed: 0,
            next_seq: 1,
        }
    }

    /// Writes runtime-produced lifecycle rows (start, guard, error, usage,
    /// stop) — already attributed.
    pub(super) fn lifecycle(&mut self, rows: &[Event]) {
        let rows: Vec<Event> = rows.iter().map(|row| self.stamp(row.clone())).collect();
        self.sink.send(rows);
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
