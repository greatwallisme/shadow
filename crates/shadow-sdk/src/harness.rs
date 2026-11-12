//! In-process agent harness (contract 022 Track A).

use std::sync::Arc;

use shadow_core::agent::AgentLoop;
use shadow_core::toolkit::{ToolContext, ToolRegistry};
use shadow_protocol::Event;
use shadow_provider::Provider;
use thiserror::Error;

/// Errors surfaced by the harness.
#[derive(Debug, Error)]
pub enum SdkError {
    /// A control-plane operation could not run (e.g. inject while cancelled).
    #[error("harness error: {0}")]
    Operation(String),
    /// The agent turn was cancelled by the caller.
    #[error("turn interrupted")]
    Interrupted,
    /// A provider / loop error aborted the turn.
    #[error("turn failed: {0}")]
    Turn(String),
}

/// An in-process agent harness (contract 022).
///
/// Wraps a core [`AgentLoop`] with a typed control plane. Each `start` call
/// drives one turn and returns the typed `shadow_protocol::Event` stream it produced.
#[derive(Debug)]
pub struct AgentHarness {
    agent: AgentLoop,
    context: Arc<ToolContext>,
    cancelled: bool,
}

impl AgentHarness {
    /// Builds a harness over a provider, tool registry and shared context.
    ///
    /// The caller's context seeds the execution context; embedders build it
    /// with [`crate::gated_context`] — the single assembly face that wires
    /// BOTH mandatory state faces: the permission gate (contract 032) AND
    /// the read-before-write freshness ledger (contract 225). Attaching a
    /// bare gate via [`ToolContext::with_permission`] instead leaves the
    /// ledger unwired, which is the explicit fail-open bypass: the
    /// edit/write/apply_patch tools then skip the read-first enforcement.
    /// The harness holds the context immutably, so both faces must be
    /// chosen at construction.
    ///
    /// The agent is assembled through the SINGLE core assembly point
    /// ([`shadow_core::subagent::wire_runtime_capabilities`]): the subagent
    /// `task` runner and the compaction driver reach the SDK surface the same
    /// way they reach the CLI — a bare `AgentLoop::new` here would leave the
    /// task tool `SubagentUnavailable` (contract 110). The harness holds the
    /// WIRED context that assembly returns (the clone whose `subagent` slot
    /// the runner fills), so [`Self::context`] reports the execution context,
    /// never the pre-wiring one (contract 118).
    ///
    /// # Panics
    ///
    /// Panics when `registry` holds no tools: the default baseline cannot
    /// compose an empty tools section (the composition error names the
    /// empty listing — review fix PR-6/D5a). An empty registry is an
    /// embedder misassembly; register at least one tool first. The
    /// constructor stays infallible in signature (contract 034's frozen
    /// surface) — the accurate message replaces the former
    /// wrong-failure-face `expect`.
    #[must_use]
    pub fn new(
        provider: Arc<dyn Provider>,
        registry: Arc<ToolRegistry>,
        context: &Arc<ToolContext>,
    ) -> Self {
        let (mut agent, context) =
            shadow_core::subagent::wire_runtime_capabilities(provider, registry, context);
        Self::assemble_default_prompt(&mut agent);
        Self {
            agent,
            context,
            cancelled: false,
        }
    }

    /// Adopts an embedder-assembled loop (shadow-162 review fix, the F1
    /// layer gap): an embedder that owns prompt-layer decisions — project
    /// instructions, memory, skills, the recaller wiring — builds the loop
    /// through the same core assembly point the CLI entries use, applies its
    /// layers, and hands it here. This constructor runs NO prompt assembly of
    /// its own: whatever system prompt the embedder set is frozen as-is (the
    /// embedder's layer decisions ride inside its closure where the CLI's
    /// single-source helpers are callable — they are crate-private to
    /// shadow-cli and cannot run inside shadow-sdk). The harness holds the
    /// WIRED context the loop already carries (contract 118: `context()`
    /// reports the execution context, never a pre-wiring one).
    #[must_use]
    pub fn from_assembled(agent: AgentLoop) -> Self {
        let context = Arc::clone(agent.tool_context());
        Self {
            agent,
            context,
            cancelled: false,
        }
    }

    /// The shared tool context.
    #[must_use]
    pub fn context(&self) -> &ToolContext {
        &self.context
    }

    /// [`Self::new`] with CLI-equivalent session limits (shadow-147/148):
    /// resolution lives in `shadow-config`
    /// ([`shadow_config::resolve_session_limits`]); the resolved window
    /// resizes BOTH the context manager and the installed auto-compaction
    /// driver, the output ceiling rides every outgoing request, the opt-in
    /// whole-turn timeout arms when present, AND the boundary set travels
    /// into the subagent runtime so every child loop inherits it. The
    /// resolved `[compaction]` collapse settings ride the SAME constructor
    /// (`collapse`, resolved via [`shadow_config::collapse_settings_from_config`])
    /// — there is no post-assembly setter left to forget (SDK surface v5,
    /// 2026-10-13 batch-6 #6). Without this constructor a session runs on
    /// the capability defaults — exactly like the CLI without config.
    /// # Panics
    ///
    /// Panics when the resolved limits sit at or below the minimum supported
    /// window (shadow-144 revision 2026-09-26: the auto-compaction threshold
    /// would land at zero and every turn would auto-compact). A harness built
    /// on a degenerate window is a programmer error — the constructor has no
    /// `Result` channel, so it fails loud carrying the rejected pair and the
    /// required floor. Also panics when `registry` holds no tools, for the
    /// same reason as [`Self::new`]: the default baseline cannot compose an
    /// empty tools section.
    #[must_use]
    pub fn new_with_limits(
        provider: Arc<dyn Provider>,
        registry: Arc<ToolRegistry>,
        context: &Arc<ToolContext>,
        limits: shadow_config::SessionLimits,
        collapse: shadow_config::CollapseSettings,
    ) -> Self {
        // Minimum supported window (shadow-144 revision 2026-09-26): the
        // same floor the CLI funnel (`apply_session_limits`) enforces — an
        // SDK harness on a degenerate window is a programmer error, so this
        // constructor fails loud (see the # Panics section above).
        shadow_core::context::ContextBudget::ensure_supported_window(
            limits.context_window,
            limits.resolved_max_output_tokens(provider.capability().max_output_tokens),
        )
        .expect("session limits at or below the supported minimum window: every turn would auto-compact");
        let (agent, context) = shadow_core::subagent::wire_runtime_capabilities_tuned(
            shadow_core::subagent::TunedAssemblyParams {
                provider,
                registry,
                context,
                boundary: shadow_core::subagent::ChildBoundary {
                    context_window: Some(limits.context_window),
                    max_output_tokens: limits.max_output_tokens,
                    // Contract 208: the child's whole-run clock comes from the
                    // dedicated `[agent] subagent_turn_timeout_secs` key, not
                    // the parent turn's budget.
                    turn_timeout: limits.subagent_turn_timeout,
                    // Contract 216 parity with the CLI funnel: the same
                    // resolved `stream_max_retries` reaches every child loop,
                    // not just the parent agent assembled below.
                    stream_max_retries: Some(limits.stream_max_retries),
                },
                custom_specs: Vec::new(),
                // The SDK harness builds with no config layers: the default
                // settings face IS the documented default — the same constants
                // the resolver's None-config path returns, single-sourced as
                // the struct's `Default` (review fix 188-F7).
                agents: shadow_config::AgentSettings::default(),
                collapse,
            },
        );
        // Parent-side parity with the CLI assembly (shadow-147): the same
        // application glue runs AFTER wiring so the resolved window reaches
        // BOTH the manager and the installed auto-compaction driver. The
        // default prompt composes LAST — after the window builder replaced
        // the context manager — mirroring the CLI's 143/147 ordering
        // (shadow-158).
        // The budget builders commute (`AgentLoop::rebuild_budget`), so the
        // order below is narrative, not load-bearing (shadow-144 revision
        // 2026-09-26 review fix F3).
        let mut agent = agent
            .with_max_output_tokens(limits.max_output_tokens)
            .with_context_window(limits.context_window);
        if let Some(timeout) = limits.turn_timeout {
            agent = agent.with_turn_timeout(timeout);
        }
        // Mid-stream retry budget parity with the CLI funnel (contract
        // 216): the harness resolves the same `SessionLimits` face.
        agent = agent.with_stream_retry_budget(limits.stream_max_retries);
        Self::assemble_default_prompt(&mut agent);
        Self {
            agent,
            context,
            cancelled: false,
        }
    }

    /// Composes and freezes the default baseline prompt on a freshly wired
    /// loop (shadow-158): the SDK surface runs on the same composed
    /// baseline the CLI entries do — an embedder's harness never starts on
    /// an empty system prompt. Must run AFTER any `with_context_window`
    /// rebuild (the builder replaces the context manager, dropping a
    /// prompt seeded earlier).
    fn assemble_default_prompt(agent: &mut AgentLoop) {
        let prompt = Self::compose_prompt(agent);
        agent.set_system_prompt(prompt);
    }

    /// Composes (without installing) the harness prompt: the frozen
    /// environment snapshot plus the session's baseline source — the
    /// operator's text when the context carries one, else the bundled asset.
    fn compose_prompt(agent: &AgentLoop) -> String {
        let tools = shadow_core::prompt::registry_tool_pairs(agent.registry());
        let tool_refs: Vec<(&str, &str)> = tools
            .iter()
            .map(|(name, usage)| (name.as_str(), usage.as_str()))
            .collect();
        // The lossy-cwd render and the environment snapshot come from the
        // session-frozen memo (the same source the CLI assembly rides), so
        // the two faces cannot drift and a rebuild reuses the first
        // assembly's snapshot.
        let context = agent.frozen_prompt_context();
        let cwd = context.cwd;
        let environment = context.environment;
        let date = context.date;
        let layers = shadow_core::prompt::PromptLayers {
            user_instructions: "",
            project_context: "",
            memory: "",
            skills: "",
            agents: "",
            cwd: &cwd,
            date,
            environment: Some(&environment),
        };
        // REQ-SHADOW-056: a harness whose context carries an operator
        // baseline composes over IT — the embedder's layers still ride the
        // same fixed order, and the listing expands against this harness's
        // own registry.
        let custom = agent.tool_context().custom_baseline().map(str::to_owned);
        let baseline = custom.as_deref().map_or(
            shadow_core::prompt::BaselineSource::Bundled,
            shadow_core::prompt::BaselineSource::Custom,
        );
        shadow_core::prompt::compose_system_prompt_with_capabilities(
            baseline,
            &layers,
            &tool_refs,
            shadow_core::prompt::CapabilityFacts::from_registry(agent.registry()),
        )
        // The message names the REAL failure faces (review fix PR-6/D5a,
        // extended 2026-10-22): the empty-listing arm is the one an
        // embedder's own registry can produce; the bundled asset's marker
        // arms are internal breakage, not a caller mistake.
        .expect(
            "the SDK harness cannot assemble a baseline without tools (tool listing is empty); \
             the bundled asset's capability markers are likewise rejected on this path",
        )
    }

    /// Replaces the session system prompt with an embedder-supplied text
    /// (shadow-158): an explicit override wins over the composed baseline —
    /// the CLI is the first embedder and the SDK keeps a single override
    /// path (128 precedent), routed through the loop's toolset-change
    /// rebuild so the prefix fingerprint attributes the change correctly.
    ///
    /// Project-instruction pairing (contract 023/159; review fix F-7): the
    /// subagent child prefixes render whatever was frozen into the tool
    /// context's shared project-context slot — the CLI assembly freezes it
    /// at instruction-assembly time, but this override path does NOT. An
    /// embedder whose prompt carries an AGENTS.md/CLAUDE.md chain must pair
    /// the override with `self.context().set_project_context(text)` for the
    /// same composed text, or its subagents act without the project rules
    /// the parent prompt carries (first freeze wins — call it before the
    /// first `task` spawn).
    ///
    /// # Errors
    ///
    /// Returns an operation error when the override text is empty (an
    /// empty system prompt is the exact misassembly 158 forbids).
    pub fn override_system_prompt(&mut self, prompt: &str) -> Result<(), SdkError> {
        if prompt.is_empty() {
            return Err(SdkError::Operation(
                "system prompt override must not be empty".to_owned(),
            ));
        }
        self.agent.toolset_changed_rebuild(prompt.to_owned());
        Ok(())
    }

    /// Replaces the composed baseline with the operator's own text
    /// (REQ-SHADOW-056), then re-freezes the prefix.
    ///
    /// The text runs through the SAME normalizer the CLI applies, so an
    /// embedder gets the identical repair behaviour (a missing `{{TOOLS}}`
    /// appends a tools section instead of producing a tool-blind session).
    /// The repairs are returned rather than printed: an embedder owns its own
    /// diagnostics surface.
    ///
    /// This is the builder half of the SDK baseline face; the CLI threads the
    /// same text through the shared tool-context slot. Call it BEFORE the
    /// first turn — a mid-session change is a prefix rebuild, which is what
    /// [`Self::override_system_prompt`] exists for.
    ///
    /// # Errors
    ///
    /// Returns an operation error when `text` is empty: an empty system
    /// prompt is the misassembly contract 158 forbids.
    pub fn with_custom_baseline(&mut self, text: &str) -> Result<Vec<String>, SdkError> {
        if text.is_empty() {
            return Err(SdkError::Operation(
                "custom baseline must not be empty".to_owned(),
            ));
        }
        let normalized = shadow_core::prompt::normalize_custom_baseline(text);
        let _frozen_first = self
            .agent
            .tool_context()
            .set_custom_baseline(normalized.text);
        // The constructor already latched the bundled prefix, so a plain
        // `set_system_prompt` here would be a silent no-op (the prefix is
        // deliberately immutable during a session). This is the same
        // replace channel `override_system_prompt` uses, which also
        // attributes the change to the fingerprint machinery.
        let prompt = Self::compose_prompt(&self.agent);
        self.agent.toolset_changed_rebuild(prompt);
        Ok(normalized.warnings)
    }

    /// The frozen session system prompt, if one is assembled (shadow-158):
    /// the composed baseline right after construction, the embedder's
    /// override after [`Self::override_system_prompt`].
    #[must_use]
    pub fn system_prompt(&self) -> Option<String> {
        self.agent.context_manager().system_prompt()
    }

    /// The provider's model identifier (shadow-162): the read-only passthrough
    /// the CLI stamps session headers with (`AgentLoop::model`, the single
    /// source), surfaced so the server driver can create the rollout session
    /// without reaching through the loop.
    #[must_use]
    pub fn model(&self) -> &str {
        self.agent.model()
    }

    /// The failed turn's terminal events (shadow-162): the error-path view
    /// the CLI persists via `last_events` before reporting a failure, so a
    /// resume never replays a dangling unanswered prompt.
    #[must_use]
    pub fn last_events(&self) -> &[Event] {
        self.agent.last_events()
    }

    /// The single prompt-submission entry (contract 076): injects `text` and
    /// returns the `UserPrompt` event that records it, tagged with the same
    /// turn id the next `start` produces (shadow-162). A persisting caller
    /// appends the returned event to its session store — the loop never
    /// touches persistence.
    ///
    /// # Errors
    ///
    /// Returns an operation error when the prompt cannot be injected.
    pub fn submit_prompt(&mut self, text: &str) -> Result<Event, SdkError> {
        // The same post-cancel guard `inject` carries (sdk N-2, 2026-10-05
        // 批3c修订): a cancelled harness rejects prompt submissions too —
        // letting one through would open a new turn behind the cancel.
        self.reject_if_cancelled()?;
        self.agent
            .submit_prompt(text)
            .map_err(|e| SdkError::Operation(e.to_string()))
    }

    /// Submits a prompt carrying image parts (contract 181) — the proxy of
    /// [`AgentLoop::submit_prompt_with_images`]. An empty image list
    /// degenerates to [`Self::submit_prompt`].
    ///
    /// # Errors
    ///
    /// Returns [`SdkError::Operation`] when the submission is rejected
    /// (text-only provider, empty payload).
    pub fn submit_prompt_with_images(
        &mut self,
        text: &str,
        images: Vec<(String, String)>,
    ) -> Result<Event, SdkError> {
        self.reject_if_cancelled()?;
        self.agent
            .submit_prompt_with_images(text, images)
            .map_err(|e| SdkError::Operation(e.to_string()))
    }

    /// Subscribes to the live event bus (shadow-162 review fix, the F5
    /// streaming gap): every event the next turn produces is delivered here
    /// while the turn is still running, so a transport host can push frames
    /// incrementally instead of waiting for `start` to resolve the whole
    /// batch. The core receiver semantics apply: a receiver that lags past
    /// the ring resyncs to the newest event (`RecvError::Lagged`) and a
    /// `Closed` return means the loop was dropped.
    #[must_use]
    pub fn subscribe(&self) -> tokio::sync::broadcast::Receiver<Event> {
        self.agent.subscribe()
    }

    /// The wrapped agent loop (shadow-162 review fix): the read-only view a
    /// host with cross-cutting observers needs — the memory recaller
    /// (contract 160) reads the loop's conversation state to observe one
    /// completed turn. Read-only: mutation stays inside the SDK control
    /// plane.
    #[must_use]
    pub fn agent_ref(&self) -> &AgentLoop {
        &self.agent
    }

    /// Mutable access to the loop (2026-10-19): a host that must inject a
    /// harness fact at a turn boundary (a finished detached delegation) needs
    /// the same handle the control plane uses. Mutation stays a host concern
    /// — the SDK itself still drives every turn through `start`.
    #[must_use]
    pub fn agent_mut(&mut self) -> &mut AgentLoop {
        &mut self.agent
    }

    /// The mid-session background harvest (contract 184 F4 + the 041
    /// review): records every background hook dispatch that has FINISHED
    /// under its true outcome and mints the pending failure kinds plus
    /// every asyncrewake completion as parent-attributed events — the
    /// tail batch a transport host persists on its own response face
    /// (the serve session file, the parity face rpc answers with on
    /// every run). Completed-only by design: a hook still running at a
    /// turn boundary is NOT a cancellation, so the loud-cancel stamp
    /// stays an exit-path fact. Envelope seqs are positional
    /// carry-along; a store-backed caller renumbers at its write
    /// boundary.
    #[must_use]
    pub fn harvest_background_faces(&mut self) -> Vec<shadow_protocol::Event> {
        self.agent
            .harvest_background_faces()
            .into_iter()
            .enumerate()
            .map(|(index, kind)| self.agent.parent_envelope(index as u64 + 1, kind))
            .collect()
    }

    /// True when a cancel is outstanding and not cleared: either the
    /// harness-level flag or the loop's shared cancel flag. Both planes are
    /// checked because a cancel through an out-of-band
    /// [`shadow_core::agent::CancelHandle`] — the `serve` face's immediate
    /// arm (contract 189) — lands in the loop only (SD-6).
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.cancelled || self.agent.is_cancelled()
    }

    /// Appends a user prompt to the conversation.
    ///
    /// # Errors
    ///
    /// Returns the protocol's pinned post-cancel rejection
    /// ([`shadow_protocol::rpc::ERR_INJECT_AFTER_CANCEL`] — the exact text
    /// both transports answer with, SD-5) when a cancel is outstanding, and
    /// an operation error when the prompt cannot be injected.
    pub fn inject(&mut self, message: &str) -> Result<(), SdkError> {
        if self.is_cancelled() {
            return Err(SdkError::Operation(
                shadow_protocol::rpc::ERR_INJECT_AFTER_CANCEL.to_owned(),
            ));
        }
        self.agent
            .inject(message)
            .map_err(|e| SdkError::Operation(e.to_string()))
    }

    /// The shared post-cancel guard: `Operation(ERR_INJECT_AFTER_CANCEL)`
    /// with the exact pinned text, shared by `inject` and both submit
    /// faces (sdk N-2).
    fn reject_if_cancelled(&self) -> Result<(), SdkError> {
        if self.is_cancelled() {
            return Err(SdkError::Operation(
                shadow_protocol::rpc::ERR_INJECT_AFTER_CANCEL.to_owned(),
            ));
        }
        Ok(())
    }

    /// Cancels the in-flight turn. The next `start` returns an interrupt
    /// marker instead of driving a provider request.
    pub fn cancel(&mut self) {
        self.cancelled = true;
        self.agent.cancel();
    }

    /// Stops ONE delegation by id, leaving the turn running (2026-10-20).
    /// Returns whether a live delegation carried that id — `false` means it
    /// already finished, and the embedder should report that rather than
    /// assume the child is gone.
    ///
    /// Narrower than [`Self::cancel`] on purpose: a host that dispatched a
    /// fan-out needs to abandon one wrong dispatch without discarding the
    /// rest of the turn.
    pub fn stop_subagent(&self, subagent_id: &str) -> bool {
        self.agent
            .tool_context()
            .subagent()
            .is_some_and(|runner| runner.stop_subagent(subagent_id))
    }

    /// The delegation ids a host can currently stop (2026-10-20).
    #[must_use]
    pub fn running_subagents(&self) -> Vec<String> {
        self.agent
            .tool_context()
            .subagent()
            .map(|runner| runner.running_subagents())
            .unwrap_or_default()
    }

    /// Clears a previous cancel so `inject` / `start` work again.
    pub fn reset(&mut self) {
        self.cancelled = false;
        self.agent.reset();
    }

    /// Runs a manual compaction round (contract 027; the `agent.compact`
    /// protocol method, SD-1): a thin consumer of the loop's
    /// [`AgentLoop::manual_compaction_round`] — the recipe (production
    /// provider-backed compactor over the RESOLVED window, emit-anchor
    /// dispatch so a `post_compact` hook fires) lives in core, shared with
    /// the CLI's `agent.compact` arm (contract 184 F3; the 2026-09-28 review
    /// sank the hand-assembled copy that lived here; the 2026-09-29 027
    /// revision swap replaced the former mechanical truncation with the LLM
    /// summary generator over the loop's provider).
    ///
    /// # Errors
    ///
    /// Returns a turn error when the compaction round fails.
    pub async fn compact(&mut self) -> Result<Vec<Event>, SdkError> {
        let events = self
            .agent
            .manual_compaction_round()
            .await
            .map_err(map_loop_error)?;
        Ok(events)
    }

    /// Drives one turn, returning the typed event stream.
    ///
    /// The two cancel states have different faces (protocol.md 事件流; SD-10
    /// doc fix): a cancel issued BEFORE the turn is `Ok` carrying the single
    /// interrupt marker (the provider is never driven), while a cancel
    /// landing DURING the turn surfaces as [`SdkError::Interrupted`].
    ///
    /// # Errors
    ///
    /// Returns [`SdkError::Interrupted`] when the in-flight turn was
    /// cancelled mid-run (the pre-cancelled face is `Ok`, not an error) and
    /// [`SdkError::Turn`] when the provider / loop aborted the turn.
    pub async fn start(&mut self) -> Result<Vec<Event>, SdkError> {
        if self.is_cancelled() {
            return Ok(vec![self.interrupt_event()]);
        }
        self.agent.run_turn().await.map_err(map_loop_error)
    }

    /// Applies a steering instruction: injects it and runs a turn.
    ///
    /// # Errors
    ///
    /// Returns an operation or interrupted error.
    pub async fn steer(&mut self, instruction: &str) -> Result<Vec<Event>, SdkError> {
        self.inject(instruction)?;
        self.start().await
    }

    /// The interrupt-marker event reported after a cancel: the single
    /// [`shadow_protocol::interrupt_marker`] constructor both transports
    /// share (SD-3). Its synthetic envelope semantics are documented there —
    /// `seq` 1 because no session numbering applies on this face (neither
    /// rpc transport persists a session file), and an embedder that appends
    /// the marker to a session store must re-stamp `seq` to keep the
    /// monotonic append order.
    #[must_use]
    pub fn interrupt_event(&self) -> Event {
        shadow_protocol::interrupt_marker(1)
    }
}

fn map_loop_error(error: shadow_core::agent::LoopError) -> SdkError {
    match error {
        shadow_core::agent::LoopError::Cancelled => SdkError::Interrupted,
        other => SdkError::Turn(other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use shadow_core::agent::ScriptedProvider;
    use shadow_core::builtin::builtin_registry;
    use shadow_core::toolkit::ToolContext;
    use shadow_provider::{Provider, ProviderChunk};

    use super::AgentHarness;

    #[tokio::test]
    async fn test_sdk_harness_wires_runtime_capabilities() {
        // The harness assembles the agent through the core single assembly
        // point (contract 110): construction succeeds without a session
        // directory and the loop runs a turn (a bare AgentLoop::new here
        // would leave the task tool SubagentUnavailable).
        let provider: Arc<dyn Provider> = Arc::new(ScriptedProvider::new(
            "sdk-test",
            vec![vec![ProviderChunk::Text {
                text: "answer".to_owned(),
            }]],
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(std::env::temp_dir(), std::env::temp_dir()));
        let mut harness = AgentHarness::new(provider, registry, &context);
        harness.inject("hello").expect("injects");
        let events = harness.start().await.expect("turn runs");
        assert!(
            events
                .iter()
                .any(|e| matches!(e.kind, shadow_protocol::EventKind::TextDelta { .. })),
            "the turn produced a reply"
        );
    }

    #[test]
    fn test_sdk_harness_context_matches_execution() {
        // The harness holds the WIRED execution context (the clone whose
        // `subagent` slot the task runner fills): `context()` never reports
        // the pre-wiring context, so an embedder inspecting the context sees
        // exactly what the loop runs with (contract 118).
        let provider: Arc<dyn Provider> = Arc::new(ScriptedProvider::new(
            "sdk-test",
            vec![vec![ProviderChunk::Text {
                text: "answer".to_owned(),
            }]],
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(std::env::temp_dir(), std::env::temp_dir()));
        let harness = AgentHarness::new(provider, registry, &context);
        assert!(
            harness.context().subagent().is_some(),
            "the harness context carries the wired subagent runner"
        );
    }

    // --- Contract 128: SDK ssh injection point ---

    #[test]
    fn test_sdk_context_with_ssh() {
        // The `ToolContext::with_ssh` injection point carries the endpoint
        // into the context (contract 128): an embedder that parsed `[ssh]`
        // in its host attaches it here, so the ssh tool is reachable in
        // SDK-driven sessions instead of always reporting the config error.
        let endpoint = shadow_core::toolkit::SshEndpoint {
            host: "prod".to_owned(),
            user: "deploy".to_owned(),
            port: 22,
            key_path: None,
            keepalive_interval: None,
            password: None,
        };
        let context =
            ToolContext::new(std::env::temp_dir(), std::env::temp_dir()).with_ssh(endpoint.clone());
        assert_eq!(
            context.ssh().cloned(),
            Some(shadow_core::toolkit::SshTarget::Configured(endpoint)),
            "the injected endpoint is the context's ssh target"
        );
        assert!(
            context.ssh_session().is_some(),
            "the injection point assembles the session slot (contract 124 R7 complete assembly)"
        );
    }

    #[test]
    fn test_sdk_gated_context_no_config() {
        // `gated_context` never reads shadow.toml (library discipline,
        // contract 128): the ssh slot stays empty unless the embedder
        // injects an endpoint through `with_ssh`.
        let context = crate::gated_context(std::env::temp_dir(), std::env::temp_dir());
        assert!(
            context.ssh().is_none(),
            "the SDK context does not read config; ssh stays unset"
        );
    }

    #[test]
    fn test_sdk_harness_applies_session_limits() {
        // shadow-147/148 parity seam: all three limits reach the inner loop —
        // the window lands on BOTH the manager and the installed
        // auto-compaction driver — and the boundary set travels into the
        // subagent runtime for child inheritance.
        let provider: Arc<dyn Provider> = Arc::new(ScriptedProvider::new(
            "sdk-test",
            vec![vec![ProviderChunk::Text {
                text: "answer".to_owned(),
            }]],
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(std::env::temp_dir(), std::env::temp_dir()));
        let harness = AgentHarness::new_with_limits(
            provider,
            registry,
            &context,
            shadow_config::SessionLimits {
                context_window: 500_000,
                max_output_tokens: Some(4_096),
                turn_timeout: Some(std::time::Duration::from_secs(1)),
                subagent_turn_timeout: None,
                accepts_images: false,
                stream_max_retries: 9,
            },
            shadow_config::CollapseSettings::default(),
        );
        assert_eq!(harness.agent.context_window(), 500_000);
        assert_eq!(harness.agent.compaction_window(), Some(500_000));
        assert_eq!(harness.agent.max_output_tokens(), Some(4_096));
        assert_eq!(harness.agent.stream_retry_budget(), 9);
        assert_eq!(
            harness.agent.turn_timeout(),
            Some(std::time::Duration::from_secs(1))
        );
    }

    #[test]
    fn test_sdk_harness_carries_collapse() {
        // SDK v5 (batch-6 #6): the resolved `[compaction]` collapse settings
        // ride the constructor alongside the session limits — a pre-fix
        // harness staged collapse on silent defaults because configuration
        // was a separate post-assembly setter the SDK never exposed.
        let provider: Arc<dyn Provider> = Arc::new(ScriptedProvider::new(
            "sdk-test",
            vec![vec![ProviderChunk::Text {
                text: "answer".to_owned(),
            }]],
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(std::env::temp_dir(), std::env::temp_dir()));
        let harness = AgentHarness::new_with_limits(
            provider,
            registry,
            &context,
            shadow_config::SessionLimits {
                context_window: 128_000,
                max_output_tokens: None,
                turn_timeout: None,
                subagent_turn_timeout: None,
                accepts_images: false,
                stream_max_retries: shadow_config::DEFAULT_STREAM_MAX_RETRIES,
            },
            shadow_config::CollapseSettings {
                collapse_model: Some("collapse-model-sdk".to_owned()),
                collapse_stage_tokens: Some(123_456),
            },
        );
        assert_eq!(
            harness.agent.collapse_settings(),
            (Some("collapse-model-sdk"), Some(123_456)),
            "the resolved collapse settings reach the loop through the constructor"
        );
    }

    fn scripted_harness() -> AgentHarness {
        let provider: Arc<dyn Provider> = Arc::new(ScriptedProvider::new(
            "sdk-test",
            vec![vec![ProviderChunk::Text {
                text: "answer".to_owned(),
            }]],
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(std::env::temp_dir(), std::env::temp_dir()));
        AgentHarness::new(provider, registry, &context)
    }

    #[test]
    fn test_sdk_harness_seeds_default_prompt() {
        // shadow-158: the SDK surface runs on the composed baseline — a
        // fresh harness never starts on an empty system prompt (the exact
        // misassembly the CLI entries were fixed for).
        let harness = scripted_harness();
        let prompt = harness.system_prompt().expect("baseline composed");
        assert!(prompt.contains("# Shadow"));
        assert!(prompt.contains("## Working principles"));
        assert!(prompt.contains("- read: "), "tool listing expanded");
    }

    #[test]
    fn test_sdk_harness_prompt_survives_window_rebuild() {
        // The 143/147 ordering holds on the SDK path too: the default
        // prompt composes AFTER the window builder replaced the context
        // manager, so the limits constructor still carries the baseline.
        let provider: Arc<dyn Provider> = Arc::new(ScriptedProvider::new(
            "sdk-test",
            vec![vec![ProviderChunk::Text {
                text: "answer".to_owned(),
            }]],
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(std::env::temp_dir(), std::env::temp_dir()));
        let harness = AgentHarness::new_with_limits(
            provider,
            registry,
            &context,
            shadow_config::SessionLimits {
                context_window: 128_000,
                max_output_tokens: None,
                turn_timeout: None,
                subagent_turn_timeout: None,
                accepts_images: false,
                stream_max_retries: shadow_config::DEFAULT_STREAM_MAX_RETRIES,
            },
            shadow_config::CollapseSettings::default(),
        );
        let prompt = harness.system_prompt().expect("baseline composed");
        assert!(prompt.contains("# Shadow"), "baseline survives the rebuild");
    }

    #[test]
    fn test_sdk_harness_override_wins_and_empty_rejected() {
        // An embedder's explicit override replaces the baseline (128
        // precedent: one override path, no second assembly); an empty
        // override is rejected — an empty system prompt is the misassembly
        // 158 forbids.
        let mut harness = scripted_harness();
        harness
            .override_system_prompt("custom embedder prompt")
            .expect("override applies");
        assert_eq!(
            harness.system_prompt().as_deref(),
            Some("custom embedder prompt"),
            "the override wins over the baseline"
        );
        let err = harness
            .override_system_prompt("")
            .expect_err("empty override rejected");
        assert!(
            err.to_string().contains("must not be empty"),
            "error names the empty override: {err}"
        );
    }
}
