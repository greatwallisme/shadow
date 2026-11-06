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
//!
//! Streaming (162 review fix): a submit resolves into a LIVE event stream
//! at once — the turn runs in a spawned task that forwards every event as
//! the core loop broadcasts it and persists the authoritative batch before
//! closing the stream, so a client reads frames while the turn is still
//! running and the wire vocabulary matches the session file (a failed turn
//! streams its classified `error` event and its `turn_completed` boundary —
//! timeout / provider / interrupted — exactly what the store records).

use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::RwLock;
use std::sync::atomic::Ordering;

use shadow_audit::AuditLog;
use shadow_protocol::Event;
use shadow_rollout::SessionStore;
use tokio::sync::mpsc;

/// The future one submit runs on (object-safety alias: the trait must stay
/// object safe behind `Box<dyn ServeDriver>`, so the async submit body is a
/// pinned boxed future — the same shape the core `ApprovalGate::approve`
/// face uses). It resolves into the LIVE event stream as soon as the turn
/// has been accepted, not after the turn ends.
pub type DriverFuture<'a> =
    Pin<Box<dyn std::future::Future<Output = Result<TurnStream, SubmitError>> + Send + 'a>>;

/// The live event stream of one accepted turn (162 review fix): events
/// arrive as the turn produces them, in order; the stream closes only after
/// the driver has persisted the turn's authoritative batch, so an exhausted
/// stream means the session file is already complete. Single consumer —
/// the submitting WS session is the reader. Dropping the stream early (a
/// disconnected client) never disturbs the turn: the driver task keeps
/// running to completion and persists what the turn produced.
pub struct TurnStream {
    rx: mpsc::Receiver<Event>,
}

impl TurnStream {
    /// Receives the next event. `None` ends the turn's stream (delivery
    /// complete, persistence settled).
    pub async fn next(&mut self) -> Option<Event> {
        self.rx.recv().await
    }
}

impl std::fmt::Debug for TurnStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TurnStream").finish_non_exhaustive()
    }
}

/// Why a submit was rejected (contract 162 classes, review-fixed): a busy
/// slot is a transport-level answer (the busy frame); an invalid submission
/// never started a turn (the protocol-class frame). A TURN FAILURE is not a
/// rejection class here: a failed turn streams its classified `error`
/// events and closes with `turn_completed`, like any other turn (162 review
/// fix — the former collapsed `turn_failed` class is gone).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubmitError {
    /// Another turn is in flight; the canonical busy-frame text rides
    /// along.
    Busy(String),
    /// The submission was rejected before any turn ran (empty prompt) —
    /// a protocol-class rejection, never a failed turn.
    Invalid(String),
}

impl SubmitError {
    /// The frame error kind for this outcome (`busy` vs `invalid_prompt`).
    #[must_use]
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Busy(_) => "busy",
            Self::Invalid(_) => "invalid_prompt",
        }
    }

    /// The frame error message.
    #[must_use]
    pub fn message(&self) -> &str {
        match self {
            Self::Busy(message) | Self::Invalid(message) => message,
        }
    }
}

/// The canonical busy-frame text (contract 162): one source so the busy
/// scenario and the frame text cannot drift.
pub const BUSY_MESSAGE: &str = "a turn is already in flight; try again after it completes";

/// The canonical invalid-prompt text (162 review fix): one source for the
/// rejection the empty-prompt submit produces.
pub const INVALID_PROMPT_MESSAGE: &str =
    "the prompt text is empty; send a non-empty user_input text";

/// What a slash line means on the serve face.
///
/// The decision belongs to the CLI assembly, not to the transport: command
/// semantics (skill expansion, compaction) live with the commands. The
/// transport only needs the answer, so it asks one injected judge and acts on
/// it — a slash line must never reach the model as text the model cannot
/// execute, which is what "the menu lists /compact" would otherwise mean.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SlashOutcome {
    /// Not a slash line: submit the text as typed.
    Plain,
    /// A command whose execution is "submit THIS text instead" (a skill
    /// expands into its submission body).
    Expanded(String),
    /// The manual compaction round.
    Compact,
    /// Recognized as a command but not executable on this face: report it and
    /// run nothing. Never a silent model turn.
    Refused(String),
}

/// The injected judge for slash lines (see [`SlashOutcome`]).
///
/// Asynchronous by necessity: a plugin command's answer is the text its Lua
/// body RETURNS, so classifying it means running it. The future is boxed for
/// the same object-safety reason as [`DriverFuture`] — the judge rides
/// `Arc<dyn SlashDispatch>`.
pub trait SlashDispatch: Send + Sync {
    /// Classifies one submission line.
    ///
    /// May run work (a custom / plugin command executes in its sandbox on the
    /// blocking pool), so this is not pure: the decision is the command's
    /// RESULT. Implementations must stay bounded and must not submit turns.
    fn classify<'a>(
        &'a self,
        line: &'a str,
    ) -> Pin<Box<dyn std::future::Future<Output = SlashOutcome> + Send + 'a>>;
}

/// The session this serve process currently drives (contract 192's session
/// switch, carried onto the remote surface).
///
/// ONE shared cell, written only by an accepted activation and read by every
/// id-keyed face: persistence, the HTTP history face, the shutdown sweep, the
/// retention janitor and the session-end hook. A per-face copy would let the
/// faces disagree the moment a switch lands — the shutdown sweep would close
/// out the session the process no longer drives while the tasks of the one it
/// does drive leak.
pub type SessionPointer = Arc<RwLock<String>>;

/// Re-seeds the agent conversation from an existing session — the resume
/// semantics of contract 192.
///
/// The implementation lives in the CLI assembly (it owns the message
/// reconstruction, the usage anchor, the additional-directory restore and the
/// prompt-layer rebuild), so it is injected here instead of duplicated: the
/// transport must not grow a second, weaker resume path.
pub type ActivateSeed =
    Arc<dyn Fn(&mut shadow_core::agent::AgentLoop, &str) -> Result<(), String> + Send + Sync>;

/// Re-points the session-scoped side faces at a BRAND-NEW session id — the
/// counterpart of [`ActivateSeed`] for `POST /api/sessions`.
///
/// The agent's own conversation reset belongs to the driver (it is the same
/// `clear_session` every `/clear` face runs); what lives in the CLI assembly is
/// the memory wiring, which is why that part is injected instead of duplicated.
pub type NewSessionSeed =
    Arc<dyn Fn(&mut shadow_core::agent::AgentLoop, &str) -> Result<(), String> + Send + Sync>;

/// Why a session activation was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActivateError {
    /// The id does not name a session in this store.
    NotFound(String),
    /// A turn is in flight: the harness is mid-turn, so swapping the
    /// conversation under it would corrupt both the running turn and the
    /// session it persists into.
    Busy,
    /// The seed failed (corrupt / too-new / too-large session, or a recovery
    /// step refused).
    Seed(String),
    /// This instance was assembled without an activation face (the transport
    /// fixtures, or a store-less entry point).
    Unavailable,
}

impl ActivateError {
    /// The operator-facing wire word for this refusal.
    #[must_use]
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::NotFound(_) => "not_found",
            Self::Busy => "busy",
            Self::Seed(_) => "seed_failed",
            Self::Unavailable => "unavailable",
        }
    }
}

/// Single-flight guard over the one in-flight turn (contract 162): an
/// atomic Acquire/Release flag claimed by compare-exchange. A second
/// connection's claim fails at once (the immediate busy frame) instead of
/// queueing a second turn behind the first — the harness is serial by
/// design, and a queued turn would answer with stale context later.
///
/// Shared behind an `Arc` so the winning claim's lease is a fully OWNED
/// value: it moves into the spawned turn task and frees the slot exactly
/// when that task (turn + persistence) has ended — no borrowed guard can
/// dangle across the spawn, and no unsafe is needed.
#[derive(Debug, Default)]
pub struct TurnGuard {
    in_flight: std::sync::atomic::AtomicBool,
}

impl TurnGuard {
    /// Attempts to claim the single in-flight slot. `Ok(lease)` wins (the
    /// flag flips to `true`; released when the lease drops); `None` means a
    /// turn is in flight — the failing exchange value carries no
    /// information beyond occupancy, so it is dropped explicitly.
    fn try_acquire(self: &Arc<Self>) -> Option<TurnGuardLease> {
        self.in_flight
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()?;
        Some(TurnGuardLease {
            guard: Arc::clone(self),
        })
    }

    /// Whether the slot is currently held (the test observation face for
    /// the serialization scenario).
    #[must_use]
    pub fn is_in_flight(&self) -> bool {
        self.in_flight.load(Ordering::SeqCst)
    }
}

/// RAII lease over the single in-flight slot: release on drop, so the slot
/// frees exactly when the turn task (turn + persistence) ends — a panicking
/// or early-returning task cannot wedge the driver busy forever.
#[derive(Debug)]
pub(super) struct TurnGuardLease {
    guard: Arc<TurnGuard>,
}

impl Drop for TurnGuardLease {
    fn drop(&mut self) {
        self.guard.in_flight.store(false, Ordering::Release);
    }
}

/// The shared runner the WS sessions drive (contract 162): the guard lives
/// OUTSIDE the driver mutex so a second session gets its busy answer without
/// ever contending for the driver — only the guard winner reaches the
/// driver, and the winner's lease moves into the turn task for the stream's
/// whole duration.
#[derive(Debug)]
pub struct ServeRunner {
    guard: Arc<TurnGuard>,
    driver: tokio::sync::Mutex<Box<dyn ServeDriver>>,
    /// The cancellation handle prefetched from the driver at construction
    /// (contract 231): cancel is a synchronous flag flip, never a wait on
    /// the driver mutex or the harness mutex the turn holds.
    cancel: shadow_core::agent::CancelHandle,
    /// The context-usage handle, prefetched for the same reason (design spec
    /// §3.15): the summary frame reads it without touching the driver mutex.
    ctx: shadow_core::agent::CtxSnapshot,
    /// The subagent runtime, prefetched for the same reason: a poll of the
    /// live delegations must not wait on a turn holding the driver or the
    /// harness mutex.
    delegations: Option<Arc<dyn shadow_core::toolkit::SubagentRunner>>,
}

impl ServeRunner {
    /// Wraps a driver with the single-flight guard.
    #[must_use]
    pub fn new(driver: Box<dyn ServeDriver>) -> Self {
        Self {
            guard: Arc::new(TurnGuard::default()),
            cancel: driver.cancel_handle(),
            ctx: driver.ctx_snapshot(),
            delegations: driver.subagent_handle(),
            driver: tokio::sync::Mutex::new(driver),
        }
    }

    /// The live `(used_tokens, window_tokens)` pair (design spec §3.15).
    /// A plain read of shared atomics: it never contends for the driver or
    /// harness mutex, so the context ring keeps moving during a turn.
    #[must_use]
    pub fn context_usage(&self) -> (u64, u64) {
        self.ctx.get()
    }

    /// Requests cancellation of the in-flight turn (contract 231): the
    /// synchronous flag flip — idempotent, a no-op with no turn in flight.
    /// The turn ends at its next checkpoint with the classified
    /// `interrupted` error event and its `turn_completed` boundary.
    pub fn cancel(&self) {
        self.cancel.cancel();
    }

    /// Switches the driven session (contract 192 on the remote surface).
    ///
    /// The single-flight slot is claimed for the whole activation: a turn in
    /// flight answers [`ActivateError::Busy`] instead of having the
    /// conversation swapped out from under it, and a submit racing the
    /// switch cannot start a turn before the new conversation is reseeded.
    /// The lease is held locally and released with this call.
    ///
    /// # Errors
    ///
    /// [`ActivateError::Busy`] with a turn in flight; otherwise the driver's
    /// own refusal (unknown id / seed failure / no activation face).
    pub async fn activate(&self, target: &str) -> Result<String, ActivateError> {
        let Some(_lease) = self.guard.try_acquire() else {
            return Err(ActivateError::Busy);
        };
        let mut driver = self.driver.lock().await;
        driver.activate(target).await
    }

    /// Creates and switches to a fresh session (`POST /api/sessions`).
    ///
    /// The single-flight slot is claimed for the whole creation: a turn in
    /// flight answers [`ActivateError::Busy`] instead of having the
    /// conversation cleared under it.
    ///
    /// # Errors
    ///
    /// [`ActivateError::Busy`] with a turn in flight; otherwise the driver's
    /// own refusal (no creation face / store failure).
    pub async fn new_session(&self) -> Result<String, ActivateError> {
        let Some(_lease) = self.guard.try_acquire() else {
            return Err(ActivateError::Busy);
        };
        let mut driver = self.driver.lock().await;
        driver.new_session().await
    }

    /// Claims the slot and opens one turn stream.
    /// `Err(SubmitError::Busy)` when a turn is already in flight — the
    /// caller answers the busy frame; the in-flight turn is never
    /// disturbed. `Err(SubmitError::Invalid)` when the submission was
    /// rejected before any turn ran; the slot is released at once.
    pub fn try_submit<'a>(
        &'a self,
        text: &'a str,
        images: Vec<(String, String)>,
    ) -> DriverFuture<'a> {
        Box::pin(async move {
            if text.trim().is_empty() && images.is_empty() {
                return Err(SubmitError::Invalid(INVALID_PROMPT_MESSAGE.to_owned()));
            }
            let lease = self
                .guard
                .try_acquire()
                .ok_or_else(|| SubmitError::Busy(BUSY_MESSAGE.to_owned()))?;
            let mut driver = self.driver.lock().await;
            let mut lease = TurnLease { inner: Some(lease) };
            match driver.submit(&mut lease, text, images).await {
                // The lease now lives inside the spawned turn task (the
                // driver moved it there); the slot frees when that task ends.
                Ok(stream) => Ok(stream),
                Err(error) => {
                    drop(lease);
                    Err(error)
                }
            }
        })
    }

    /// The live delegations (detached children included), from the runtime's
    /// own stop table. The transport publishes this on the session summary:
    /// a detached child's `subagent_start` record never reaches a client, so
    /// a poll is the only honest source for "still running".
    #[must_use]
    pub fn running_delegations(&self) -> Vec<shadow_core::subagent::RunningDelegation> {
        let Some(runner) = self.delegations.as_ref() else {
            return Vec::new();
        };
        runner.running_delegations()
    }

    /// Whether a turn currently holds the single-flight slot (the test
    /// observation face for the serialization scenario; the lease lives
    /// inside the turn task, so this reads `true` for the whole turn +
    /// persistence window).
    #[must_use]
    pub fn is_in_flight(&self) -> bool {
        self.guard.is_in_flight()
    }

    /// The shared single-flight guard (contract 162 shutdown face): the
    /// CLI's shutdown arm clones it BEFORE the runner moves into the server
    /// state, so the already-admitted turn's occupancy stays observable
    /// after the server future — and the runner with it — is dropped.
    #[must_use]
    pub fn turn_guard(&self) -> Arc<TurnGuard> {
        Arc::clone(&self.guard)
    }
}

/// The single-flight lease passed through the driver face: the winner's
/// proof of occupancy, so the driver can move it into its turn task and the
/// slot frees exactly when the turn (and its persistence) ends. Callers
/// never construct one — it comes from [`ServeRunner::try_submit`]'s claim.
#[derive(Debug)]
pub struct TurnLease {
    pub(super) inner: Option<TurnGuardLease>,
}

/// The real execution harness (contract 162): wraps the SDK harness and the
/// rollout store this serve process owns. The session is created at
/// construction (assembly time, where the CLI surfaces a failure as a
/// startup error) and every turn appends to it, so a reconnect keeps
/// appending to the same session file. The recaller (162 review fix, F1)
/// rides the SAME memory assembly the CLI entries build; when present,
/// every completed turn is observed exactly like `shadow run` observes one.
pub struct ServeHarness {
    harness: Arc<tokio::sync::Mutex<shadow_sdk::AgentHarness>>,
    store: Arc<SessionStore>,
    /// The one current-session cell every id-keyed face reads.
    session: SessionPointer,
    /// The injected resume semantics; `None` when this instance was built
    /// without an activation face (see [`ActivateError::Unavailable`]).
    activate_seed: Option<ActivateSeed>,
    /// The injected side-face wiring for a fresh session; `None` keeps the
    /// driver's own reset only.
    new_session_seed: Option<NewSessionSeed>,
    /// The folded startup profile every session this process creates records
    /// (`POST /api/sessions` needs it a second time, after construction).
    startup_profile: shadow_protocol::StartupProfile,
    recaller: Option<Arc<shadow_core::memory::MemoryRecaller>>,
    audit: Option<AuditLog>,
    /// The turn-cancellation handle (contract 231), prefetched at
    /// construction — before the harness ever enters its mutex — so the
    /// cancel faces never contend for the lock the turn holds.
    cancel_handle: shadow_core::agent::CancelHandle,
    /// The live context-usage pair, prefetched the same way (design spec
    /// §3.15): the composer's context ring must read a MID-TURN value, and
    /// the turn holds the harness mutex across its whole body. Cloning shares
    /// the atomics, so the prefetched handle keeps publishing.
    ctx_snapshot: shadow_core::agent::CtxSnapshot,
    /// The parked-approval gate (2026-10-03 F-4), shared with the
    /// transport's ServeState when the assembly installs it: the turn
    /// task's tail releases whatever a dead turn left parked there.
    approval_gate: Option<Arc<shadow_core::toolkit::ParkApprovalGate>>,
    /// The parked-question gate (F-4), same discipline as the approval
    /// side. Unset gates simply have nothing to release.
    question_gate: Option<Arc<shadow_core::toolkit::ParkQuestionGate>>,
    /// The injected slash-line judge (see [`SlashDispatch`]). `None` on faces
    /// that advertise no commands: every line is then a plain prompt, which is
    /// exactly what a serve-built-without-commands instance means.
    slash: Option<Arc<dyn SlashDispatch>>,
    /// The subagent runtime, prefetched at construction like `cancel_handle`
    /// and `ctx_snapshot`. A DETACHED delegation's `subagent_start` record
    /// never reaches a client (the dispatch ack re-arms the live channel), so
    /// the only honest source for "still running" is a poll of the runtime's
    /// stop table — and a poll cannot take the harness mutex the running turn
    /// holds.
    subagent: Option<Arc<dyn shadow_core::toolkit::SubagentRunner>>,
}

/// Builds one serve session's audit file path (contract 165): the audit
/// trail lives INSIDE the audited project (user decision, 2026-09-01) at
/// `<project_root>/.shadow/audit/<session_id>.jsonl` — copying or moving
/// the project carries the trail with it. Pure so tests can pin the shape.
#[must_use]
pub fn audit_log_path(project_root: &std::path::Path, session_id: &str) -> PathBuf {
    project_root
        .join(".shadow")
        .join("audit")
        .join(format!("{session_id}.jsonl"))
}

impl std::fmt::Debug for ServeHarness {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ServeHarness")
            .field("session_id", &self.current_session_id())
            .finish_non_exhaustive()
    }
}

impl ServeHarness {
    /// Builds the harness over the assembled SDK harness and creates the
    /// rollout session (the store root decides where the JSONL lands — the
    /// CLI passes the project store, tests pass a scratch one). The
    /// recaller is `None` for driver-level scenarios that do not assemble
    /// memory (the transport fixtures); the CLI assembly passes the one its
    /// prompt-layer closure resolved.
    ///
    /// `audit_enabled` arms the audit trail (contract 165:
    /// `<project_root>/.shadow/audit/<session>.jsonl`, inside the audited
    /// project). `false` disables the face — the `[serve] audit_enabled`
    /// switch resolved off; the session then runs without it, audit is an
    /// observability face never a dependency. The project root for the
    /// audit path is passed, not re-resolved (review fix: the caller already
    /// resolved it into the tool context — one cwd per session,
    /// structurally impossible to diverge).
    ///
    /// `startup_profile` is the serve process's folded startup profile
    /// (contract 205): the session header records it, so every remote
    /// session this serve instance creates carries the profile the
    /// operator started the process under.
    ///
    /// # Errors
    ///
    /// Returns the storage error when the session file cannot be written.
    pub fn new(
        harness: shadow_sdk::AgentHarness,
        store: Arc<SessionStore>,
        recaller: Option<Arc<shadow_core::memory::MemoryRecaller>>,
        audit_enabled: bool,
        project_root: &std::path::Path,
        startup_profile: shadow_protocol::StartupProfile,
    ) -> Result<Self, String> {
        let session_id = store
            .create(harness.model(), startup_profile)
            .map_err(|e| e.to_string())?;
        // Contract 174 revision (2026-09-24 review fix): the session-scoped
        // task store keys on THIS id — run/interactive wire the identity
        // cell at their resolution point and serve had no counterpart, so
        // the four task tools answered the classified no-identity error on
        // every call. The reminder switch stays a CLI-assembly concern; the
        // identity is what the tools and the boundary both read.
        harness.context().set_session_id(Some(session_id.clone()));
        let audit = audit_enabled.then(|| {
            let path = audit_log_path(project_root, &session_id);
            AuditLog::with_header(path, &session_id, chrono::Utc::now())
        });
        // Read the observers BEFORE the harness moves into the mutex: a
        // detached delegation cannot be observed any other way (see the
        // field's doc comment).
        let subagent = harness.context().subagent().cloned();
        Ok(Self {
            cancel_handle: harness.agent_ref().cancel_handle(),
            ctx_snapshot: harness.agent_ref().ctx_snapshot(),
            subagent,
            harness: Arc::new(tokio::sync::Mutex::new(harness)),
            store,
            session: Self::pointer_to(session_id),
            activate_seed: None,
            new_session_seed: None,
            startup_profile,
            recaller,
            audit,
            approval_gate: None,
            question_gate: None,
            slash: None,
        })
    }

    /// The pointer cell holding one session id, in the shape every id-keyed
    /// face shares.
    #[must_use]
    pub fn pointer_to(session_id: String) -> SessionPointer {
        Arc::new(RwLock::new(session_id))
    }

    /// The session this harness currently appends to — read from the shared
    /// cell, so a switch is visible to every face at once.
    #[must_use]
    pub fn session_id(&self) -> String {
        self.current_session_id()
    }

    /// The shared pointer cell (for the HTTP faces and the shutdown sweep).
    #[must_use]
    pub fn session_pointer(&self) -> SessionPointer {
        Arc::clone(&self.session)
    }

    fn current_session_id(&self) -> String {
        // The poison policy lives in `shadow_protocol::lock` (structural guard):
        // recovery is the default, because the id is a String whose bytes are
        // never partially written — reading the last value beats refusing to
        // name the session.
        shadow_protocol::lock::read(self.session.as_ref()).clone()
    }

    /// Installs the injected resume semantics (contract 192 on the remote
    /// surface). Without it [`ServeDriver::activate`] answers
    /// [`ActivateError::Unavailable`] instead of silently doing nothing.
    #[must_use]
    pub fn with_activate_seed(mut self, seed: ActivateSeed) -> Self {
        self.activate_seed = Some(seed);
        self
    }

    /// Installs the injected side-face wiring a fresh session runs after the
    /// conversation reset (memory sources, and anything else the assembly
    /// keys by session id).
    #[must_use]
    pub fn with_new_session_seed(mut self, seed: NewSessionSeed) -> Self {
        self.new_session_seed = Some(seed);
        self
    }

    /// Creates a fresh session and makes it the driven one: a new store
    /// session, the agent conversation cleared, the session-scoped identity
    /// cell re-pointed, and every id-keyed face following the shared pointer.
    ///
    /// The CALLER has already claimed the single-flight slot, so no turn can
    /// be in flight — a conversation reset under a running turn would corrupt
    /// both. Returns the new id.
    ///
    /// # Errors
    ///
    /// [`ActivateError::Seed`] when the store cannot create the file or the
    /// injected side-face wiring refuses; the previously driven session is
    /// untouched in that case (the seed runs FIRST, before anything
    /// irreversible, so nothing has to be undone).
    pub async fn new_session(&mut self) -> Result<String, ActivateError> {
        let mut guard = self.harness.lock().await;
        let model = guard.model().to_owned();
        let created = self
            .store
            .create(&model, self.startup_profile)
            .map_err(|e| ActivateError::Seed(e.to_string()))?;
        // The only fallible step after the file exists. Running it before the
        // conversation reset is what makes the documented "untouched on
        // refusal" true: the reset cannot be undone, and clearing a
        // conversation for a session the caller was then denied would leave
        // the driven session's id and its identity cell disagreeing.
        if let Some(seed) = self.new_session_seed.clone() {
            seed(guard.agent_mut(), &created).map_err(ActivateError::Seed)?;
        }
        guard.agent_mut().clear_session();
        // Contract 174: the session-scoped task store keys on the identity
        // cell, so it must follow the switch, or the task tools of the session
        // just left would answer the next turn.
        guard.context().set_session_id(Some(created.clone()));
        drop(guard);
        created.clone_into(&mut shadow_protocol::lock::write(self.session.as_ref()));
        Ok(created)
    }

    /// Switches this harness to an existing session: re-seeds the agent
    /// conversation and re-points the identity cell. The CALLER has already
    /// proved the id exists and that no turn is in flight.
    ///
    /// # Errors
    ///
    /// Returns [`ActivateError::Seed`] when the resume read or a recovery
    /// step refuses, [`ActivateError::Unavailable`] without an activation
    /// face.
    pub async fn reseed_to(&mut self, target: &str) -> Result<String, ActivateError> {
        let Some(seed) = self.activate_seed.clone() else {
            return Err(ActivateError::Unavailable);
        };
        let mut guard = self.harness.lock().await;
        seed(guard.agent_mut(), target).map_err(ActivateError::Seed)?;
        // Contract 174: the session-scoped task store keys on the identity
        // cell, so it follows the switch — the tasks of the session we just
        // left must not answer the next turn.
        guard.context().set_session_id(Some(target.to_owned()));
        drop(guard);
        target.clone_into(&mut shadow_protocol::lock::write(self.session.as_ref()));
        Ok(target.to_owned())
    }

    /// Installs the slash-line judge (see [`SlashDispatch`]): the face that
    /// makes an advertised command actually run. Without it every submission
    /// is a plain prompt.
    #[must_use]
    pub fn with_slash_dispatch(mut self, dispatch: Option<Arc<dyn SlashDispatch>>) -> Self {
        self.slash = dispatch;
        self
    }

    /// Shares the parked-ask gates with the driver (contract 231 revision,
    /// 2026-10-03 F-4): the CLI assembly and the transport fixtures call
    /// this once at construction so the turn task's tail release meets the
    /// exact slots the tools park on. A face may exist without the other
    /// (question-only fixtures), so each side is optional; `None` leaves
    /// that side's release a no-op.
    #[must_use]
    pub fn with_park_gates(
        mut self,
        approvals: Option<Arc<shadow_core::toolkit::ParkApprovalGate>>,
        questions: Option<Arc<shadow_core::toolkit::ParkQuestionGate>>,
    ) -> Self {
        self.approval_gate = approvals;
        self.question_gate = questions;
        self
    }
}

/// Persists one turn's batch, logging (never silently swallowing) a storage
/// failure — the CLI's append warning is the same downgrade shape: the turn
/// still ran, the session file just stays short.
fn persist_logged(store: &SessionStore, session_id: &str, batch: &[Event], failed_turn: bool) {
    if let Err(e) = store.append_batch(session_id, batch) {
        tracing::warn!(
            name: "serve.driver.persist_failed",
            error_message = %e,
            session_id = %session_id,
            failed_turn = failed_turn,
            "turn events could not be persisted"
        );
    }
}

/// Appends one turn's audit projection right after its session batch landed
/// (contract 165, serve entry point). The audit file is a PROJECTION of the
/// session file: it is written synchronously at the same point, in the same
/// event order, so a reader can never see the two disagree. A write failure
/// warns and moves on — the turn already ran and the session already
/// persisted (contract 031 discipline: audit never blocks the session). The
/// header line is owned by the log itself (`AuditLog::with_header`, review
/// fix: no per-turn metadata probe, and a removed file regains its header).
async fn append_audit_logged(audit: &AuditLog, session_id: &str, batch: &[Event]) {
    // Every audited event is attempted even after one fails (review fix):
    // a failing disk must not silently shorten the projection by more than
    // the one warning already reports — the file may recover mid-batch, and
    // each attempt is a separate chance to land the record.
    //
    // The writes run on the blocking pool (batch 4c2, third-party review
    // N-2): a slow disk must not stall a runtime worker mid-turn. The call
    // AWAITS the blocking task, so batches still land strictly in event
    // order — parallel unordered writes would scramble the file and break
    // the same-order discipline this face documents — while the worker
    // thread stays free.
    let records: Vec<shadow_audit::AuditRecord> =
        batch.iter().filter_map(shadow_audit::project).collect();
    if records.is_empty() {
        return;
    }
    let audit = audit.clone();
    let owned_session_id = session_id.to_owned();
    let closure_session_id = owned_session_id.clone();
    let appended = tokio::task::spawn_blocking(move || {
        for (index, record) in records.into_iter().enumerate() {
            if let shadow_audit::AppendOutcome::Failed(e) = audit.append(&record) {
                warn_audit_failure(&closure_session_id, &e, index);
            }
        }
    })
    .await;
    if appended.is_err() {
        // The blocking pool rejected the task (runtime shutting down): the
        // audit loss is bounded to this batch and named, never silent.
        warn_audit_failure(
            &owned_session_id,
            "runtime blocking pool shut down before the write",
            0,
        );
    }
}

/// The warning the audit face emits per record failure: one line naming
/// session, the failed record's batch index and the cause, never a panic and
/// never a session interruption.
fn warn_audit_failure(session_id: &str, error: &str, batch_index: usize) {
    tracing::warn!(
        name: "serve.driver.audit_append_failed",
        session_id = %session_id,
        batch_index = batch_index,
        error_message = %error,
        "audit record could not be appended; the session is unaffected"
    );
}

impl ServeDriver for ServeHarness {
    fn cancel_handle(&self) -> shadow_core::agent::CancelHandle {
        self.cancel_handle.clone()
    }

    fn ctx_snapshot(&self) -> shadow_core::agent::CtxSnapshot {
        self.ctx_snapshot.clone()
    }

    fn subagent_handle(&self) -> Option<Arc<dyn shadow_core::toolkit::SubagentRunner>> {
        self.subagent.clone()
    }

    fn activate<'a>(
        &'a mut self,
        target: &'a str,
    ) -> Pin<Box<dyn std::future::Future<Output = Result<String, ActivateError>> + Send + 'a>> {
        Box::pin(async move {
            // The existence probe runs HERE, not in the caller: the store is
            // this harness's, and an id outside it must not reach the seed
            // closure at all (the closure would have to re-derive the rule).
            if !self.store.session_exists(target) {
                return Err(ActivateError::NotFound(target.to_owned()));
            }
            self.reseed_to(target).await
        })
    }

    fn new_session<'a>(
        &'a mut self,
    ) -> Pin<Box<dyn std::future::Future<Output = Result<String, ActivateError>> + Send + 'a>> {
        Box::pin(async move { ServeHarness::new_session(self).await })
    }

    #[allow(
        clippy::too_many_lines,
        reason = "one submit script: inject → subscribe → spawn → drive → persist in the order the contract-162 stream semantics demand; splitting it would hide the ordering constraints the wire and the session file share"
    )]
    fn submit<'a>(
        &'a mut self,
        lease: &'a mut TurnLease,
        text: &'a str,
        images: Vec<(String, String)>,
    ) -> DriverFuture<'a> {
        Box::pin(async move {
            // Slash dispatch runs BEFORE anything is injected: a line the
            // operator typed as a command must become what that command means
            // (an expansion) or be refused — never reach the model as text
            // (see `SlashOutcome`). Images never ride a command.
            // The judge is awaited: a plugin / custom command's answer is the
            // text its body returns, so classification IS execution.
            let classified = if images.is_empty() {
                match self.slash.clone() {
                    Some(dispatch) => dispatch.classify(text).await,
                    None => SlashOutcome::Plain,
                }
            } else {
                SlashOutcome::Plain
            };
            let compact = matches!(classified, SlashOutcome::Compact);
            let submission = match classified {
                SlashOutcome::Expanded(expanded) => expanded,
                SlashOutcome::Refused(reason) => return Err(SubmitError::Invalid(reason)),
                SlashOutcome::Plain | SlashOutcome::Compact => text.to_owned(),
            };
            let text: &str = submission.as_str();
            // A compaction command does not run a turn: it runs the manual
            // round (the SAME single source rpc's `agent.compact` and the
            // interactive `/compact` use) and streams what that round
            // produced on the turn stream the client already reads. Nothing
            // is injected as a prompt — there is no prompt. The harness lock
            // is taken INSIDE the task because the guard cannot outlive this
            // borrow; the single-flight lease still serializes it against
            // every other submit.
            if compact {
                let (tx, rx) = mpsc::channel::<Event>(TURN_STREAM_CAPACITY);
                let harness = Arc::clone(&self.harness);
                let owned_lease = lease
                    .inner
                    .take()
                    .expect("the runner always passes a live lease into submit");
                tokio::spawn(async move {
                    let _lease = owned_lease;
                    let mut guard = harness.lock().await;
                    let events = match guard.compact().await {
                        Ok(events) => events,
                        Err(error) => vec![Event {
                            seq: 0,
                            ts: chrono::Utc::now(),
                            turn_id: "compact".to_owned(),
                            kind: shadow_protocol::EventKind::Error {
                                kind: "compact_failed".to_owned(),
                                message: error.to_string(),
                            },
                            origin: None,
                        }],
                    };
                    for event in events {
                        if tx.send(event).await.is_err() {
                            break;
                        }
                    }
                });
                return Ok(TurnStream { rx });
            }
            // Serialize harness access across submits: the prompt must be
            // injected before the turn task takes the harness over. The
            // single-flight lease already guarantees one submit at a time,
            // so this lock is contention-free in the honest path.
            let mut guard = self.harness.lock().await;
            // Contract 231 revision (2026-10-03 F-11): the per-turn cancel
            // reset lives HERE, under the single-flight lease, not at the
            // turn task's tail. A cancel flipped after the previous turn
            // ended is by definition an idle no-op (every cancel face gates
            // on the in-flight slot), so clearing it at the next submit
            // entry leaves no window between a reset and the lease release
            // where a stale flag could survive into the next turn; the
            // epoch guard inside `reset` covers the races that reach it
            // mid-clear.
            guard.reset();
            // The prompt event rides the same turn id the turn produces
            // (contract 076 single entry), so the persisted prompt and the
            // turn events read as one turn in the session file. The image
            // list rides the same submission (contract 181): empty =
            // plain-text prompt, non-empty = one user message with a parts
            // face (a text-only provider rejects before any turn runs).
            let prompt_event = guard
                .submit_prompt_with_images(text, images)
                .map_err(|e| SubmitError::Invalid(e.to_string()))?;
            // C2: an accepted client prompt is serve's attended submission —
            // it re-arms the unattended completion chain.
            if let Some(runner) = guard.context().subagent() {
                runner.reset_completion_chain();
            }
            // Subscribe BEFORE `start` so no event can race the
            // subscription (F5: the live bus feeds the stream DURING the
            // turn).
            let mut live = guard.subscribe();
            let harness = Arc::clone(&self.harness);
            let store = Arc::clone(&self.store);
            let recaller = self.recaller.clone();
            // Contract 160 (2026-09-23 revision): the prose gate arms on the
            // submitted user text — >=3 words enables the next due
            // derivation (the non-interactive gate keeps the automatic arms
            // off unless auto_extract_noninteractive is set).
            if let Some(recaller) = recaller.as_ref() {
                // Contract 160 (2026-11-03 revision): the selector starts on
                // the submitted prompt and the turn loop takes its payload at
                // the next request head — the same instant every other entry
                // uses, so serve's recall lands inside the turn too.
                let _started = recaller.start_recall_prefetch(guard.agent_ref(), text);
                recaller.note_user_prompt(text).await;
            }
            let audit = self.audit.clone();
            let session_id = self.current_session_id();
            // Contract 231 revision (F-4): the parked-ask gates ride the
            // task so its tail can release whatever a dead turn left
            // parked.
            let approval_gate = self.approval_gate.clone();
            let question_gate = self.question_gate.clone();
            let (tx, rx) = mpsc::channel::<Event>(TURN_STREAM_CAPACITY);
            let prompt_for_persist = prompt_event.clone();
            // Contract 193 review: capture the turn's file checkpoint NOW —
            // the snapshot is the PRE-turn disk state, while persistence
            // happens at turn end when the disk has already moved. The
            // single-source helper builds it from the same engine the run /
            // interactive faces use, so serve sessions carry checkpoint
            // lines (the backup blobs never turn into unindexed orphans).
            let checkpoint_for_persist = shadow_core::filehistory::turn_checkpoint_event(
                guard.agent_ref().tool_context().file_history(),
                &prompt_event,
            );
            // Take the lease out of the passthrough: it moves into the turn
            // task below and keeps the slot held for turn + persistence.
            let owned_lease = lease
                .inner
                .take()
                .expect("the runner always passes a live lease into submit");
            tokio::spawn(async move {
                // The lease stays alive until this task ends: the slot is
                // held for the whole turn + persistence window, and frees
                // even if the task panics (RAII).
                let _lease = owned_lease;
                // Prompt frame first (contract 076 ordering: the client's
                // stream matches the persisted file's head). The bounded
                // forwarder keeps the closed-stream arm's semantics: a gone
                // submitting client never stops the persistence tail.
                let mut forwarder = TurnForwarder::new();
                forwarder.forward(&tx, prompt_event).await;
                // Drive the turn and forward its events concurrently: the
                // loop selects the live bus (biased — forwarding latency
                // first) against turn completion.
                let mut drive = Box::pin(async {
                    let mut turn_guard = harness.lock().await;
                    turn_guard.start().await
                });
                let outcome = loop {
                    tokio::select! {
                        biased;
                        delivery = live.recv() => match delivery {
                            Ok(event) => {
                                forwarder.forward(&tx, event).await;
                            }
                            Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                                // A slow client fell behind the ring: surface
                                // the gap instead of skipping in silence —
                                // the session file keeps the full stream.
                                forwarder
                                    .forward(
                                        &tx,
                                        stream_gap_event(format!(
                                            "the stream fell {skipped} events behind; \
                                             the session file keeps the full stream"
                                        )),
                                    )
                                    .await;
                            }
                            Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                                break None;
                            }
                        },
                        result = &mut drive => {
                            // The turn ended; drain whatever the bus still
                            // holds so the stream tail is never truncated
                            // behind the completion arm.
                            //
                            // A ring OVERRUN is the case the old drain missed
                            // (2026-10-28): `try_recv` answers `Lagged(n)` once
                            // the receiver has fallen out of the 256-slot ring,
                            // and the loop treated that as "nothing left". A
                            // turn that streams more than 256 events while the
                            // select keeps preferring the drive arm loses its
                            // TAIL that way — including `turn_completed`, so
                            // the connection saw a stream end without its
                            // boundary and (correctly, by contract) closed,
                            // resetting the socket under the client.
                            //
                            // The authoritative recovery is the turn's own
                            // returned batch: every emitted event lands there
                            // (`EventPlane::emit` pushes to both faces), so the
                            // events the ring dropped are recoverable by seq.
                            let mut ring_overran = false;
                            loop {
                                match live.try_recv() {
                                    Ok(event) => forwarder.forward(&tx, event).await,
                                    Err(tokio::sync::broadcast::error::TryRecvError::Lagged(
                                        skipped,
                                    )) => {
                                        // Keep draining: the ring keeps its
                                        // newest slots, so the loop continues
                                        // from the surviving head.
                                        ring_overran = true;
                                        forwarder
                                            .forward(
                                                &tx,
                                                stream_gap_event(format!(
                                                    "the stream fell {skipped} more events \
                                                     behind; the session file keeps the \
                                                     full stream"
                                                )),
                                            )
                                            .await;
                                    }
                                    Err(_) => break,
                                }
                            }
                            if ring_overran
                                && let Ok(events) = result.as_ref()
                            {
                                // Replay the authoritative tail past whatever
                                // the ring still had: forward every returned
                                // event the live bus could not deliver. The
                                // transport renumbers every frame into its own
                                // session-level seq, so it dedups nothing —
                                // the replay must be anchored to the LAST
                                // delivered turn seq and forward only what
                                // comes after it, or the client would receive
                                // the turn's events twice.
                                if let Some(last) = forwarder.last_forwarded_seq()
                                    && let Some(cut) =
                                        events.iter().position(|event| event.seq > last)
                                {
                                    for event in &events[cut..] {
                                        forwarder.forward(&tx, event.clone()).await;
                                    }
                                }
                            }
                            break Some(result);
                        }
                    }
                };
                match outcome {
                    Some(Ok(events)) => {
                        // Authoritative persistence: the turn's own batch,
                        // prompt included — never the forwarding side (a
                        // lagged stream must not shorten the session file).
                        // The turn checkpoint (captured pre-turn) heads the
                        // batch, same shape as run / interactive.
                        let mut batch = Vec::with_capacity(events.len() + 2);
                        batch.extend(checkpoint_for_persist);
                        batch.push(prompt_for_persist);
                        batch.extend(events);
                        persist_logged(&store, &session_id, &batch, false);
                        if let Some(audit) = &audit {
                            append_audit_logged(audit, &session_id, &batch).await;
                        }
                        // Contract 160 observation parity: a completed turn
                        // feeds the auto-memory observer exactly like the
                        // CLI entry does.
                        if let Some(recaller) = &recaller {
                            let turn_guard = harness.lock().await;
                            recaller.observe(turn_guard.agent_ref(), &batch).await;
                        }
                    }
                    Some(Err(_failure)) => {
                        // A failed turn's classified terminal events (the
                        // in-stream `error` with its timeout / provider /
                        // interrupted class, plus `turn_completed` naming
                        // the same class) were already forwarded and are
                        // what the store records — the wire and the file
                        // share one vocabulary (M1). Persist prompt + the
                        // retained terminal batch so a resume never replays
                        // a dangling unanswered prompt (contract 048).
                        let terminal = harness.lock().await.last_events().to_vec();
                        let mut batch = Vec::with_capacity(terminal.len() + 2);
                        batch.extend(checkpoint_for_persist);
                        batch.push(prompt_for_persist);
                        batch.extend(terminal);
                        persist_logged(&store, &session_id, &batch, true);
                        if let Some(audit) = &audit {
                            append_audit_logged(audit, &session_id, &batch).await;
                        }
                    }
                    // The harness was dropped mid-turn (process shutdown):
                    // nothing to persist beyond the prompt already sent.
                    None => {}
                }

                // Contract 160 (2026-11-03 revision): every outcome closes the
                // recall slot — a selector left running past its turn would
                // settle for words nobody is asking about any more and ride
                // the following submit.
                if let Some(recaller) = &recaller {
                    recaller.finish_recall_prefetch();
                }

                // Contract 184 F4 + REQ-SHADOW-041 serve tail: the
                // transport's response face is the session file — the
                // turn's COMPLETED background faces harvest into their own
                // persisted batch here, the batch rpc rides on its run
                // response. Completed-only (the mid-session harvest, never
                // the exit reaper): a hook still running at a turn boundary
                // is not a cancellation — it reports under its true outcome
                // at a later tail. No wake face on serve: the reminder
                // bodies drop, their facts ride the events.
                let tail = harness.lock().await.harvest_background_faces();
                if !tail.is_empty() {
                    persist_logged(&store, &session_id, &tail, false);
                    if let Some(audit) = &audit {
                        append_audit_logged(audit, &session_id, &tail).await;
                    }
                }
                // Detached delegations (2026-10-19): serve is request-driven,
                // so a finished child cannot open a turn on its own. The
                // completion is injected as the next request's tail (the
                // model reads it whenever the client next speaks) and its
                // record joins this turn's tail batch — the same
                // append-only, cache-safe shape as every other injection.
                // A child still running at this boundary simply reports one
                // boundary later.
                let mut completed = Vec::new();
                let mut guard = harness.lock().await;
                let delivery = shadow_core::subagent::deliver_delegation_completions(
                    guard.agent_mut(),
                    &mut completed,
                );
                drop(guard);
                for line in delivery.failure_lines() {
                    tracing::warn!("{line}");
                }
                // C2 chain gate: serve never drives a turn on its own, so a
                // refusal costs nothing here — but it must be visible, or an
                // operator would see results stop arriving with no cause.
                if delivery.chain_refused > 0 {
                    tracing::warn!(
                        "{} background delegation completion(s) held back — {} consecutive turns \
                         were driven by completions alone; the next client turn delivers them",
                        delivery.chain_refused,
                        shadow_core::subagent::MAX_UNATTENDED_COMPLETION_CHAIN,
                    );
                }
                if !completed.is_empty() {
                    persist_logged(&store, &session_id, &completed, false);
                    if let Some(audit) = &audit {
                        append_audit_logged(audit, &session_id, &completed).await;
                    }
                }
                // Contract 231 revision (2026-10-03 F-4): a turn that died
                // without walking a cancel / disconnect release path (a
                // timeout unwind, a failure) leaves its ask parked in the
                // gate slot — release it here with the fallback arms'
                // discipline so no ghost ask survives to be advertised by a
                // reconnect's session_state summary or silently consumed by
                // a later approval frame. A properly answered turn has empty
                // slots, making this a no-op there; the single-flight lease
                // is still held, so the next turn cannot have parked yet.
                if let Some(gate) = &approval_gate {
                    gate.deny_pending();
                }
                if let Some(gate) = &question_gate {
                    // Queue revision (2026-10-23): drain the whole queue —
                    // one resolve would leave a second parked question
                    // advertised to reconnecting clients forever.
                    while gate
                        .resolve(shadow_protocol::QuestionOutcome::Declined)
                        .is_some()
                    {}
                }
                // Drop the sender LAST so an exhausted stream implies the
                // persistence settle above already happened (the reader's
                // `None` is the "session file complete" signal).
                drop(tx);
            });
            Ok(TurnStream { rx })
        })
    }
}

/// The adaptive backpressure face (opt.md P0-1 v2, 2026-10-11): the turn
/// task never blocks indefinitely on its submitting connection's sink, and
/// the healthy path's poll structure stays identical to the plain
/// `send().await` it wraps — v1's never-yielding `try_send` hot loop
/// reshuffled the 231 tail-window interleavings at ~1/2 probability under
/// parallel suite load, which is why it was reverted (planning archive).
///
/// The turn stream's stall arm never drops the terminal boundary silently:
/// `turn_completed` is the single wire-and-file closing word (protocol
/// single source), so it gets a bounded-await retry of its own before the
/// session file is accepted as the recovery path.
const TURN_STREAM_CAPACITY: usize = 64;

/// How long a full queue is waited on (a yielding timer wait, never a spin)
/// before forwarding degrades: a healthy consumer frees a slot in
/// microseconds, so the budget never fires on the healthy path — the
/// immediately-ready `reserve()` resolves on the FIRST poll without
/// registering a timer, which is exactly the scheduling shape the plain
/// `send().await` had.
const FORWARD_STALL_BUDGET: std::time::Duration = std::time::Duration::from_millis(500);

/// Total deadline for the terminal `turn_completed` boundary: it never
/// silently drops while a stalled sink might still drain, but a submitter
/// wedged past this bound recovers through the session file and the
/// reconnect `session_state` summary instead of holding the turn task (and
/// the single-flight lease) hostage.
const FORWARD_TERMINAL_DEADLINE: std::time::Duration = std::time::Duration::from_secs(5);

/// Free-slot count at which a lagging forwarder re-arms the bounded await:
/// recovery is observed (the queue visibly drained past half), not assumed.
const LAG_EXIT_CAPACITY: usize = TURN_STREAM_CAPACITY / 2;

/// The one wire shape for a stream-gap notice (the ring-lag arm and the
/// turn-stream stall arm share it — one wire word per semantic).
fn stream_gap_event(message: String) -> Event {
    Event {
        seq: 0,
        ts: chrono::Utc::now(),
        turn_id: "stream".to_owned(),
        kind: shadow_protocol::EventKind::Error {
            kind: "stream_lagged".to_owned(),
            message,
        },
        origin: None,
    }
}

/// Per-turn forwarding state (opt.md P0-1 v2): healthy until a bounded send
/// times out, then lagging — non-terminal events go try-or-drop, one
/// explicit gap frame announces the episode, and the queue visibly draining
/// past half re-arms the bounded await.
#[derive(Default)]
struct TurnForwarder {
    lagging: bool,
    pending_gap: bool,
    dropped: u64,
    /// The highest event seq actually handed to the sink. The ring-overrun
    /// replay reads it to know where the delivered prefix ends, so the
    /// authoritative tail is appended without re-sending anything twice.
    last_seq: Option<u64>,
}

impl TurnForwarder {
    fn new() -> Self {
        Self::default()
    }

    /// The highest event seq this forwarder has DELIVERED, `None` when nothing has
    /// gone out yet. Only frames that carry a real (non-zero) seq advance it:
    /// the synthetic `seq: 0` stream-gap notices must never move it, or the
    /// ring-overrun replay anchor would fall back to 0 and re-send the whole
    /// turn from the start.
    fn last_forwarded_seq(&self) -> Option<u64> {
        self.last_seq
    }

    /// Forwards one event with the production budgets.
    async fn forward(&mut self, tx: &mpsc::Sender<Event>, event: Event) {
        self.forward_with(tx, event, FORWARD_STALL_BUDGET, FORWARD_TERMINAL_DEADLINE)
            .await;
    }

    /// The budget-parameterized body (unit tests inject small budgets). The
    /// healthy path and every terminal boundary walk the bounded await:
    /// `timeout` polls `reserve()` first, so an immediately-ready permit
    /// resolves on the first poll with no timer registration — fast
    /// consumers observe zero scheduling difference from the unbounded
    /// `send().await` this replaced, which keeps the 231 tail-window
    /// family's interleavings on their HEAD distribution.
    ///
    /// The stall announce never vanishes behind the terminal: with frames
    /// actually dropped, the announce rides the first acquired permit and
    /// the boundary acquires its own (wire order
    /// [buffered frames][gap][boundary]); with nothing actually dropped a
    /// pending announce clears without a false-alarm frame.
    async fn forward_with(
        &mut self,
        tx: &mpsc::Sender<Event>,
        event: Event,
        stall_budget: std::time::Duration,
        terminal_deadline: std::time::Duration,
    ) {
        let terminal = matches!(event.kind, shadow_protocol::EventKind::TurnCompleted { .. });
        if self.lagging && !terminal {
            self.forward_lagging(tx, event);
            return;
        }
        let budget = if terminal {
            terminal_deadline
        } else {
            stall_budget
        };
        let deadline = std::time::Instant::now() + budget;
        // The wait is loop-invariant on the healthy path — it recomputes
        // ONLY on the stall arms (the elapsed arm and the announce
        // hand-off), so a forwarded event pays zero explicit clock reads.
        let mut remaining = budget;
        loop {
            match tokio::time::timeout(remaining, tx.reserve()).await {
                Ok(Ok(permit)) => {
                    if self.pending_gap && self.dropped > 0 {
                        if !terminal {
                            // The stall announce rides this permit; the event
                            // it displaces is exactly the skip the gap
                            // announces (and the session file keeps it
                            // regardless).
                            self.pending_gap = false;
                            self.dropped += 1;
                            permit.send(Self::stall_gap_frame(self.dropped));
                            self.rearm_if_drained(tx);
                            return;
                        }
                        // A terminal never displaces the announce and is
                        // never displaced by it: with a real hole on the
                        // wire the announce goes out on THIS permit and the
                        // boundary acquires its own behind it. The channel
                        // has a single sender and a draining-only consumer,
                        // so the re-await below is immediately ready.
                        self.pending_gap = false;
                        permit.send(Self::stall_gap_frame(self.dropped));
                        self.rearm_if_drained(tx);
                        remaining = deadline.saturating_duration_since(std::time::Instant::now());
                        continue;
                    }
                    // A pending announce with nothing actually dropped is a
                    // stall that never materialized into a loss: no hole,
                    // no announce — the frame (or boundary) alone goes out.
                    // The anchor only advances on a real (non-zero) seq: the
                    // synthetic stream-gap notices carry `seq: 0` and must
                    // not move it, or the ring-overrun replay would re-send
                    // the whole turn from the start.
                    self.pending_gap = false;
                    if event.seq != 0 {
                        self.last_seq = Some(event.seq);
                    }
                    permit.send(event);
                    self.rearm_if_drained(tx);
                    return;
                }
                // The receiver is gone (the submitting client left): keep
                // the turn running for persistence — the HEAD arm, unchanged.
                Ok(Err(_)) => return,
                Err(_elapsed) => {
                    remaining = deadline.saturating_duration_since(std::time::Instant::now());
                    if !self.lagging {
                        self.lagging = true;
                        self.pending_gap = true;
                    }
                    if !terminal {
                        self.forward_lagging(tx, event);
                        return;
                    }
                    if remaining.is_zero() {
                        // Terminal deadline exhausted: give up without
                        // holding the turn hostage — the session file keeps
                        // the boundary, the reconnect summary reports idle.
                        return;
                    }
                }
            }
        }
    }

    /// Re-arms the bounded await once the queue visibly drained past half
    /// (recovery is observed, not assumed) — the one recovery rule, shared
    /// by every send path.
    fn rearm_if_drained(&mut self, tx: &mpsc::Sender<Event>) {
        if tx.capacity() >= LAG_EXIT_CAPACITY {
            self.lagging = false;
        }
    }

    /// Degraded non-terminal forwarding: never waits, never spins. The
    /// pending stall announce precedes the first frame that fits, so the
    /// wire order is [buffered frames][gap][resumed frames] on every path.
    fn forward_lagging(&mut self, tx: &mpsc::Sender<Event>, event: Event) {
        if self.pending_gap {
            match tx.try_send(Self::stall_gap_frame(self.dropped)) {
                Err(tokio::sync::mpsc::error::TrySendError::Full(_)) => {}
                // A placed announce ends the episode; a gone receiver makes
                // it moot either way.
                Ok(()) | Err(tokio::sync::mpsc::error::TrySendError::Closed(_)) => {
                    self.pending_gap = false;
                }
            }
        }
        let seq = event.seq;
        match tx.try_send(event) {
            Ok(()) => {
                if seq != 0 {
                    self.last_seq = Some(seq);
                }
                self.rearm_if_drained(tx);
            }
            Err(tokio::sync::mpsc::error::TrySendError::Full(_skipped)) => self.dropped += 1,
            Err(tokio::sync::mpsc::error::TrySendError::Closed(_)) => {}
        }
    }

    /// The one explicit gap frame a stall episode announces (the same wire
    /// word as the ring-lag arm — one wire word per semantic; the envelope
    /// shape is [`stream_gap_event`]'s).
    fn stall_gap_frame(dropped: u64) -> Event {
        stream_gap_event(format!(
            "the client stalled behind a full turn stream; \
             {dropped} frame(s) may skip until it drains; \
             the session file keeps the full stream"
        ))
    }
}

/// The execution driver face (contract 162).
///
/// `shadow-server` defines the face and consumes it from the WS session
/// loop; the concrete harness lives behind this trait so the transport
/// crate's state holds the face, never assembly decisions (the transport
/// drives, it does not assemble). One driver owns one conversation: the
/// rollout session is created at construction and every turn appends to it.
pub trait ServeDriver: Send + std::fmt::Debug {
    /// Submits the user prompt and opens the turn's LIVE stream, moving the
    /// single-flight lease into the turn task. The stream starts with the
    /// prompt's `UserPrompt` event (contract 076: same turn id the turn
    /// produces) followed by the turn's events as they are produced; it
    /// closes after the driver has persisted everything the turn produced.
    ///
    /// `Err` carries a rejection (`busy` / `invalid_prompt`) — never a turn
    /// failure: a failed turn streams its classified `error` events and its
    /// `turn_completed` boundary like any other turn ends.
    fn submit<'a>(
        &'a mut self,
        lease: &'a mut TurnLease,
        text: &'a str,
        images: Vec<(String, String)>,
    ) -> DriverFuture<'a>;

    /// The turn-cancellation handle (contract 231): prefetched at
    /// construction so a `cancel` frame or a last-connection drop can flip
    /// the flag WITHOUT contending for the harness mutex the in-flight turn
    /// holds across its whole body (the rpc transport's immediate-arm
    /// discipline, mirrored here). Idempotent: no in-flight turn makes it a
    /// harmless no-op.
    fn cancel_handle(&self) -> shadow_core::agent::CancelHandle;

    /// The live `(used_tokens, window_tokens)` pair for the composer's
    /// context ring (design spec §3.15). Like [`Self::cancel_handle`] the
    /// handle is prefetched at construction: the in-flight turn holds the
    /// harness mutex, so a reader that tried to acquire it mid-turn would
    /// block until the turn ended — which is exactly when the number stops
    /// being interesting.
    fn ctx_snapshot(&self) -> shadow_core::agent::CtxSnapshot;

    /// The subagent runtime this driver drives, for the transport's live
    /// delegation poll. `None` on drivers without one (the scripted
    /// fixtures), which then publish an empty set — absence, not a claim.
    fn subagent_handle(&self) -> Option<Arc<dyn shadow_core::toolkit::SubagentRunner>> {
        None
    }

    /// Switches the session this driver appends to (contract 192 on the
    /// remote surface). The caller has already claimed the single-flight
    /// slot, so no turn can be in flight here.
    ///
    /// The future resolves to the id the driver now drives — the caller
    /// publishes that value instead of assuming the argument took effect.
    ///
    /// # Errors
    ///
    /// Returns the driver's refusal: unknown id, a seed failure, or no
    /// activation face assembled.
    fn activate<'a>(
        &'a mut self,
        target: &'a str,
    ) -> Pin<Box<dyn std::future::Future<Output = Result<String, ActivateError>> + Send + 'a>>;

    /// Starts a fresh session and switches to it (`POST /api/sessions`). The
    /// caller has already claimed the single-flight slot. Default: no creation
    /// face assembled ([`ActivateError::Unavailable`]) — a fixture must not
    /// grow a session store by accident.
    fn new_session<'a>(
        &'a mut self,
    ) -> Pin<Box<dyn std::future::Future<Output = Result<String, ActivateError>> + Send + 'a>> {
        Box::pin(async { Err(ActivateError::Unavailable) })
    }
}

#[cfg(test)]
mod forwarder_tests {
    use super::{LAG_EXIT_CAPACITY, TURN_STREAM_CAPACITY, TurnForwarder, stream_gap_event};
    use shadow_protocol::{Event, EventKind};
    use std::time::Duration;
    use tokio::sync::mpsc;

    fn probe_event(n: usize) -> Event {
        Event {
            seq: 0,
            ts: chrono::Utc::now(),
            turn_id: "t".to_owned(),
            kind: EventKind::Error {
                kind: "probe".to_owned(),
                message: format!("e{n}"),
            },
            origin: None,
        }
    }

    fn terminal_event() -> Event {
        Event {
            seq: 0,
            ts: chrono::Utc::now(),
            turn_id: "t".to_owned(),
            kind: EventKind::TurnCompleted {
                usage: None,
                failure: None,
            },
            origin: None,
        }
    }

    fn probe_message(event: &Event) -> Option<String> {
        match &event.kind {
            EventKind::Error { message, .. } => Some(message.clone()),
            _ => None,
        }
    }

    #[tokio::test]
    async fn test_forwarder_healthy_path_forwards_in_order_without_degrading() {
        let (tx, mut rx) = mpsc::channel::<Event>(TURN_STREAM_CAPACITY);
        let mut forwarder = TurnForwarder::new();
        for n in 0..8 {
            forwarder
                .forward_with(
                    &tx,
                    probe_event(n),
                    Duration::from_millis(20),
                    Duration::from_millis(80),
                )
                .await;
        }
        for n in 0..8 {
            let event = rx.try_recv().expect("every healthy event lands");
            let expected = format!("e{n}");
            assert_eq!(probe_message(&event), Some(expected));
        }
        assert!(rx.try_recv().is_err(), "the queue holds no extras");
        assert!(!forwarder.lagging);
        assert!(!forwarder.pending_gap);
        assert_eq!(forwarder.dropped, 0);
    }

    #[tokio::test]
    async fn test_forwarder_stall_degrades_and_announces_one_gap() {
        let (tx, mut rx) = mpsc::channel::<Event>(TURN_STREAM_CAPACITY);
        for n in 0..TURN_STREAM_CAPACITY {
            tx.try_send(probe_event(n)).expect("fill");
        }
        let mut forwarder = TurnForwarder::new();
        // The queue is full: the bounded await times out, the event
        // degrades to try-or-drop, and the episode is announced once.
        forwarder
            .forward_with(
                &tx,
                probe_event(100),
                Duration::from_millis(20),
                Duration::from_millis(200),
            )
            .await;
        assert!(forwarder.lagging);
        assert!(forwarder.pending_gap);
        assert_eq!(forwarder.dropped, 1);

        // The consumer drains everything: the announce precedes the first
        // resumed frame on the wire (the gap names the one dropped probe).
        let mut drained = 0;
        while rx.try_recv().is_ok() {
            drained += 1;
        }
        assert_eq!(drained, TURN_STREAM_CAPACITY);
        forwarder
            .forward_with(
                &tx,
                probe_event(101),
                Duration::from_millis(20),
                Duration::from_millis(200),
            )
            .await;
        let gap = rx.try_recv().expect("the gap announce lands");
        match gap.kind {
            EventKind::Error { kind, message } => {
                assert_eq!(kind, "stream_lagged");
                assert!(message.contains("1 frame(s) may skip"), "{message}");
            }
            other => panic!("expected the gap error frame, got {other:?}"),
        }
        let resumed = rx.try_recv().expect("the first resumed probe lands");
        assert_eq!(probe_message(&resumed), Some("e101".to_owned()));
        assert!(rx.try_recv().is_err(), "nothing else was queued");
        assert_eq!(forwarder.dropped, 1, "only the stalled probe was dropped");
        assert!(!forwarder.pending_gap, "the episode was announced once");
        assert!(
            !forwarder.lagging,
            "a visibly drained queue re-arms the bounded await"
        );
    }

    #[tokio::test]
    async fn test_forwarder_terminal_survives_a_full_queue_once_it_drains() {
        let (tx, rx) = mpsc::channel::<Event>(TURN_STREAM_CAPACITY);
        for n in 0..TURN_STREAM_CAPACITY {
            tx.try_send(probe_event(n)).expect("fill");
        }
        let rx = std::sync::Arc::new(tokio::sync::Mutex::new(rx));
        let drainer_rx = std::sync::Arc::clone(&rx);
        // A consumer frees the queue shortly after the stall budget trips.
        let drainer = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(40)).await;
            let mut guard = drainer_rx.lock().await;
            let mut drained = 0u64;
            while let Ok(event) = guard.try_recv() {
                assert!(matches!(event.kind, EventKind::Error { .. }));
                drained += 1;
            }
            drained
        });
        let mut forwarder = TurnForwarder::new();
        forwarder
            .forward_with(
                &tx,
                terminal_event(),
                Duration::from_millis(20),
                Duration::from_millis(500),
            )
            .await;
        let drained_count = drainer.await.expect("drainer joins");
        assert_eq!(drained_count, TURN_STREAM_CAPACITY as u64);
        let mut guard = rx.lock().await;
        let event = guard.try_recv().expect("the boundary lands");
        assert!(matches!(event.kind, EventKind::TurnCompleted { .. }));
        assert_eq!(forwarder.dropped, 0, "the boundary is never displaced");
    }

    #[tokio::test]
    async fn test_forwarder_terminal_hands_its_permit_to_the_pending_announce() {
        let (tx, rx) = mpsc::channel::<Event>(TURN_STREAM_CAPACITY);
        for n in 0..TURN_STREAM_CAPACITY {
            tx.try_send(probe_event(n)).expect("fill");
        }
        let mut forwarder = TurnForwarder::new();
        // The stall fires while the queue is full: the probe degrades, the
        // announce stays pending (it never fit), and one frame is accounted
        // dropped.
        forwarder
            .forward_with(
                &tx,
                probe_event(100),
                Duration::from_millis(20),
                Duration::from_millis(200),
            )
            .await;
        assert!(forwarder.lagging);
        assert!(forwarder.pending_gap);
        assert_eq!(forwarder.dropped, 1);
        // A consumer frees the queue mid-deadline; the boundary then goes
        // out ANNOUNCE-FIRST: the gap names the lost frame and the terminal
        // keeps its own closing word behind it — [buffered][gap][boundary].
        let rx = std::sync::Arc::new(tokio::sync::Mutex::new(rx));
        let drainer_rx = std::sync::Arc::clone(&rx);
        let drainer = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(40)).await;
            let mut guard = drainer_rx.lock().await;
            let mut drained = 0u64;
            while let Ok(event) = guard.try_recv() {
                assert!(matches!(event.kind, EventKind::Error { .. }));
                drained += 1;
            }
            drained
        });
        forwarder
            .forward_with(
                &tx,
                terminal_event(),
                Duration::from_millis(20),
                Duration::from_millis(500),
            )
            .await;
        let drained_count = drainer.await.expect("drainer joins");
        assert_eq!(drained_count, TURN_STREAM_CAPACITY as u64);
        let mut guard = rx.lock().await;
        let gap = guard
            .try_recv()
            .expect("the announce precedes the boundary");
        match gap.kind {
            EventKind::Error { kind, message } => {
                assert_eq!(kind, "stream_lagged");
                assert!(message.contains("1 frame(s) may skip"), "{message}");
            }
            other => panic!("expected the gap announce, got {other:?}"),
        }
        let boundary = guard
            .try_recv()
            .expect("the boundary lands behind the announce");
        assert!(matches!(boundary.kind, EventKind::TurnCompleted { .. }));
        assert!(guard.try_recv().is_err(), "nothing else was queued");
        assert_eq!(
            forwarder.dropped, 1,
            "the boundary displaces nothing on the announce hand-off"
        );
        assert!(!forwarder.pending_gap);
    }

    #[tokio::test]
    async fn test_forwarder_gap_frame_does_not_advance_the_replay_anchor() {
        // The ring-overrun replay cuts at `position(seq > last_forwarded_seq)`.
        // The stream-gap notices are synthesized with `seq: 0`; if delivering
        // one moved the anchor to 0, the cut would land at the first event and
        // the replay would re-send the whole turn. A gap frame must leave the
        // anchor at the last real delivery on BOTH the bounded path and the
        // lagging try-send path.
        let (tx, mut rx) = mpsc::channel::<Event>(TURN_STREAM_CAPACITY);
        let mut forwarder = TurnForwarder::new();
        let mut real = probe_event(0);
        real.seq = 6;
        forwarder
            .forward_with(
                &tx,
                real,
                Duration::from_millis(20),
                Duration::from_millis(80),
            )
            .await;
        assert_eq!(forwarder.last_forwarded_seq(), Some(6));
        let _ = rx.recv().await.expect("frame landed");

        // Bounded path: a gap frame delivered normally.
        forwarder
            .forward_with(
                &tx,
                stream_gap_event("gap".to_owned()),
                Duration::from_millis(20),
                Duration::from_millis(80),
            )
            .await;
        assert_eq!(
            forwarder.last_forwarded_seq(),
            Some(6),
            "a synthetic seq-0 gap frame must not move the anchor"
        );

        // Lagging path: force the try-send arm with a full queue, then a gap
        // frame that lands in `forward_lagging`.
        while tx.capacity() > 0 {
            tx.try_send(probe_event(1)).expect("fill");
        }
        let mut lagged = probe_event(2);
        lagged.seq = 9;
        forwarder
            .forward_with(
                &tx,
                lagged,
                Duration::from_millis(5),
                Duration::from_millis(5),
            )
            .await;
        assert_eq!(
            forwarder.last_forwarded_seq(),
            Some(6),
            "a dropped lagging frame leaves the anchor at the last real delivery"
        );
        forwarder.lagging = true;
        forwarder.forward_lagging(&tx, stream_gap_event("lagging gap".to_owned()));
        assert_eq!(
            forwarder.last_forwarded_seq(),
            Some(6),
            "a lagging synthetic seq-0 gap frame must not move the anchor either"
        );
    }

    #[tokio::test]
    async fn test_forwarder_terminal_gives_up_after_its_deadline_without_hanging() {
        let (tx, mut rx) = mpsc::channel::<Event>(TURN_STREAM_CAPACITY);
        for n in 0..TURN_STREAM_CAPACITY {
            tx.try_send(probe_event(n)).expect("fill");
        }
        let started = std::time::Instant::now();
        let mut forwarder = TurnForwarder::new();
        forwarder
            .forward_with(
                &tx,
                terminal_event(),
                Duration::from_millis(10),
                Duration::from_millis(60),
            )
            .await;
        let elapsed = started.elapsed();
        assert!(
            elapsed >= Duration::from_millis(55),
            "the deadline bound held: {elapsed:?}"
        );
        assert!(
            elapsed < Duration::from_secs(2),
            "no hang past the deadline"
        );
        assert!(forwarder.lagging, "the stall episode stays announced");
        assert_eq!(forwarder.dropped, 0);
        let head = rx.try_recv().expect("the buffered head is untouched");
        assert!(
            matches!(head.kind, EventKind::Error { .. }),
            "the boundary never displaced a queued frame"
        );
    }

    #[tokio::test]
    async fn test_forwarder_lagging_path_drops_fast_without_waiting() {
        let (tx, mut rx) = mpsc::channel::<Event>(TURN_STREAM_CAPACITY);
        for n in 0..TURN_STREAM_CAPACITY {
            tx.try_send(probe_event(n)).expect("fill");
        }
        let mut forwarder = TurnForwarder::new();
        forwarder
            .forward_with(
                &tx,
                probe_event(100),
                Duration::from_millis(20),
                Duration::from_millis(200),
            )
            .await;
        let started = std::time::Instant::now();
        for n in 101..108 {
            forwarder
                .forward_with(
                    &tx,
                    probe_event(n),
                    Duration::from_millis(20),
                    Duration::from_millis(200),
                )
                .await;
        }
        assert!(
            started.elapsed() < Duration::from_millis(50),
            "the lagging path never waits: {:?}",
            started.elapsed()
        );
        assert_eq!(forwarder.dropped, 8, "every skipped probe is accounted");
        assert!(rx.try_recv().is_ok(), "the buffered head is intact");
    }

    const _: () = assert!(LAG_EXIT_CAPACITY == 32);
    #[tokio::test]
    async fn test_forwarder_records_the_last_delivered_seq() {
        // The ring-overrun replay reads `last_forwarded_seq` to know where the
        // delivered prefix ends (a turn that outruns the 256-slot bus ring
        // loses its tail, including `turn_completed`, and the authoritative
        // returned batch is the recovery). The anchor must therefore advance
        // ONLY on a real delivery: a stalled (dropped) frame must NOT move it,
        // or the replay would skip the very events it exists to restore.
        let (tx, mut rx) = mpsc::channel::<Event>(TURN_STREAM_CAPACITY);
        let mut forwarder = TurnForwarder::new();
        assert_eq!(
            forwarder.last_forwarded_seq(),
            None,
            "nothing delivered yet"
        );

        let mut first = probe_event(0);
        first.seq = 7;
        forwarder
            .forward_with(
                &tx,
                first,
                Duration::from_millis(20),
                Duration::from_millis(80),
            )
            .await;
        assert_eq!(
            forwarder.last_forwarded_seq(),
            Some(7),
            "a delivered frame advances the anchor"
        );
        let _ = rx.recv().await.expect("frame landed");

        // Fill the queue so the next send stalls out of its budget, then
        // forward one more: it is dropped (not delivered), so the anchor must
        // stay at the last real delivery.
        while tx.capacity() > 0 {
            tx.try_send(probe_event(1)).expect("fill");
        }
        let mut dropped = probe_event(2);
        dropped.seq = 99;
        forwarder
            .forward_with(
                &tx,
                dropped,
                Duration::from_millis(5),
                Duration::from_millis(5),
            )
            .await;
        assert_eq!(
            forwarder.last_forwarded_seq(),
            Some(7),
            "a frame that never reached the sink must not move the anchor"
        );
    }
}
