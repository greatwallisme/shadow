//! The serve execution driver (contract 162): the real turn engine behind
//! the WebSocket surface.
//!
//! P-02 closure: the transport previously echoed user input back as fake
//! turn lifecycle events — the remote control pillar could not answer a
//! real question. The driver face here wraps [`shadow_sdk::AgentHarness`]
//! (128 precedent: the SDK is the embedder surface, the CLI is its first
//! embedder, the server is the second) so a WS message drives a REAL agent
//! turn: composed system prompt, permission gate, tool orchestration and
//! rollout persistence all ride the same assembly the CLI entries use.

use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use shadow_protocol::Event;
use shadow_rollout::SessionStore;

/// The future one driver turn runs on (object-safety alias: the trait must
/// stay object safe behind `Box<dyn ServeDriver>`, so the async turn body is
/// a pinned boxed future — the same shape the core `ApprovalGate::approve`
/// face uses).
pub type DriverFuture<'a> =
    Pin<Box<dyn std::future::Future<Output = Result<Vec<Event>, String>> + Send + 'a>>;

/// The serve execution driver face (contract 162).
///
/// `shadow-server` defines the face and consumes it from the WS session
/// loop; the concrete harness lives behind this trait so the transport
/// crate's state holds the face, never assembly decisions (the transport
/// drives, it does not assemble). One driver owns one conversation: the
/// rollout session is created at construction and every turn appends to it.
pub trait ServeDriver: Send + std::fmt::Debug {
    /// Submits the user prompt and drives one real turn. The returned
    /// stream starts with the prompt's `UserPrompt` event (contract 076:
    /// same turn id the turn produces) followed by the turn's events, so
    /// the frames a client receives match the session file exactly. The
    /// driver persists both to the rollout store itself.
    ///
    /// `Err` carries the turn failure text (provider / interrupted) with
    /// the failed turn's terminal events already persisted.
    fn submit<'a>(&'a mut self, text: &'a str) -> DriverFuture<'a>;

    /// The failed turn's terminal events, for callers that surface the
    /// error class after the driver already persisted them.
    fn last_events(&self) -> Vec<Event>;
}

/// Why a submit did not produce a turn (contract 162): a busy slot is a
/// transport-level answer (the busy frame), a turn failure is a real
/// execution error (the error frame) — the two never collapse into one
/// class.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubmitError {
    /// Another turn is in flight; the canonical busy-frame text rides
    /// along.
    Busy(String),
    /// The turn ran and failed; the driver's error text rides along.
    Turn(String),
}

impl SubmitError {
    /// The frame error kind for this outcome (`busy` vs `turn_failed`).
    #[must_use]
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Busy(_) => "busy",
            Self::Turn(_) => "turn_failed",
        }
    }

    /// The frame error message.
    #[must_use]
    pub fn message(&self) -> &str {
        match self {
            Self::Busy(message) | Self::Turn(message) => message,
        }
    }
}

/// The canonical busy-frame text (contract 162): one source so the busy
/// scenario and the frame text cannot drift.
pub const BUSY_MESSAGE: &str = "a turn is already in flight; try again after it completes";

/// Single-flight guard over the one in-flight turn (contract 162): an
/// atomic Acquire/Release flag claimed by compare-exchange. A second
/// connection's claim fails at once (the immediate busy frame) instead of
/// queueing a second turn behind the first — the harness is serial by
/// design, and a queued turn would answer with stale context later.
#[derive(Debug, Default)]
pub struct TurnGuard {
    in_flight: std::sync::atomic::AtomicBool,
}

impl TurnGuard {
    /// Attempts to claim the single in-flight slot. `Ok(lease)` wins (the
    /// flag flips to `true`; released when the lease drops); `None` means a
    /// turn is in flight — the failing exchange value carries no
    /// information beyond occupancy, so it is dropped explicitly.
    fn try_acquire(&self) -> Option<TurnGuardLease<'_>> {
        match self
            .in_flight
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        {
            Ok(_) => Some(TurnGuardLease { guard: self }),
            Err(_current_value) => None,
        }
    }
}

/// RAII lease over the single in-flight slot; release on drop so a
/// panicking or early-returning turn cannot wedge the driver busy forever.
struct TurnGuardLease<'a> {
    guard: &'a TurnGuard,
}

impl Drop for TurnGuardLease<'_> {
    fn drop(&mut self) {
        self.guard
            .in_flight
            .store(false, std::sync::atomic::Ordering::Release);
    }
}

/// The shared runner the WS sessions drive (contract 162): the guard lives
/// OUTSIDE the driver mutex so a second session gets its busy answer without
/// ever contending for the driver — only the guard winner reaches the mutex,
/// and it holds it across the whole awaited turn. The mutex is the async one
/// (a `std` guard must never cross an await).
#[derive(Debug)]
pub struct ServeRunner {
    guard: TurnGuard,
    driver: tokio::sync::Mutex<Box<dyn ServeDriver>>,
}

impl ServeRunner {
    /// Wraps a driver with the single-flight guard.
    #[must_use]
    pub fn new(driver: Box<dyn ServeDriver>) -> Self {
        Self {
            guard: TurnGuard::default(),
            driver: tokio::sync::Mutex::new(driver),
        }
    }

    /// Claims the slot and drives one turn. `Err(SubmitError::Busy)` when a
    /// turn is already in flight — the caller answers the busy frame; the
    /// in-flight turn is never disturbed. `Err(SubmitError::Turn)` when the
    /// turn ran and failed (terminal events already persisted by the
    /// driver).
    pub async fn try_submit(&self, text: &str) -> Result<Vec<Event>, SubmitError> {
        let _lease = self
            .guard
            .try_acquire()
            .ok_or_else(|| SubmitError::Busy(BUSY_MESSAGE.to_owned()))?;
        let mut driver = self.driver.lock().await;
        driver.submit(text).await.map_err(SubmitError::Turn)
    }

    /// Whether a turn currently holds the single-flight slot (the test
    /// observation face for the serialization scenario).
    #[must_use]
    pub fn is_in_flight(&self) -> bool {
        self.guard
            .in_flight
            .load(std::sync::atomic::Ordering::SeqCst)
    }
}

/// The real execution harness (contract 162): wraps the SDK harness and the
/// rollout store this serve process owns. The session is created at
/// construction (assembly time, where the CLI surfaces a failure as a
/// startup error) and every turn appends to it, so a reconnect keeps
/// appending to the same session file.
pub struct ServeHarness {
    harness: shadow_sdk::AgentHarness,
    store: Arc<SessionStore>,
    session_id: String,
}

impl std::fmt::Debug for ServeHarness {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ServeHarness")
            .field("session_id", &self.session_id)
            .finish_non_exhaustive()
    }
}

impl ServeHarness {
    /// Builds the harness over the assembled SDK harness and creates the
    /// rollout session (the store root decides where the JSONL lands — the
    /// CLI passes the project store, tests pass a temporary one).
    ///
    /// # Errors
    ///
    /// Returns the storage error when the session file cannot be written.
    pub fn new(
        harness: shadow_sdk::AgentHarness,
        store: Arc<SessionStore>,
    ) -> Result<Self, String> {
        let session_id = store.create(harness.model()).map_err(|e| e.to_string())?;
        Ok(Self {
            harness,
            store,
            session_id,
        })
    }

    /// The rollout session this harness appends to.
    #[must_use]
    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    /// Appends one event, folding storage errors into the turn error text
    /// (persistence is part of the submit contract, not a silent side
    /// channel).
    fn persist(&self, events: &[Event]) -> Result<(), String> {
        self.store
            .append_batch(&self.session_id, events)
            .map_err(|e| e.to_string())
    }
}

impl ServeDriver for ServeHarness {
    fn submit<'a>(&'a mut self, text: &'a str) -> DriverFuture<'a> {
        Box::pin(async move {
            // The prompt event rides the same turn id the turn produces
            // (contract 076 single entry), so the persisted prompt and the
            // turn events read as one turn in the session file.
            let prompt_event = self
                .harness
                .submit_prompt(text)
                .map_err(|e| e.to_string())?;
            self.persist(std::slice::from_ref(&prompt_event))?;
            match self.harness.start().await {
                Ok(events) => {
                    self.persist(&events)?;
                    let mut stream = Vec::with_capacity(events.len() + 1);
                    stream.push(prompt_event);
                    stream.extend(events);
                    Ok(stream)
                }
                Err(error) => {
                    // Persist the failed turn's terminal events so a resume
                    // does not replay a dangling unanswered prompt (the same
                    // shape the CLI's persist_terminal_events covers), then
                    // surface the error text.
                    let terminal = self.harness.last_events().to_vec();
                    if !terminal.is_empty()
                        && let Err(e) = self.persist(&terminal)
                    {
                        tracing::warn!(
                            name: "serve.driver.terminal_persist_failed",
                            error_message = %e,
                            "failed turn terminal events could not be persisted"
                        );
                    }
                    Err(error.to_string())
                }
            }
        })
    }

    fn last_events(&self) -> Vec<Event> {
        self.harness.last_events().to_vec()
    }
}
