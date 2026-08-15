//! In-process agent harness (contract 022 Track A).

use std::sync::Arc;

use shadow_core::agent::AgentLoop;
use shadow_core::tools::{ToolContext, ToolRegistry};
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
    /// The context is used as-is; embedders build it with
    /// [`crate::gated_context`] (or attach their own gate via
    /// [`ToolContext::with_permission`]) so state-changing tools run
    /// through the shared permission pipeline (contract 032). The harness
    /// itself holds the context immutably, so the gate must be chosen at
    /// construction.
    #[must_use]
    pub fn new(
        provider: Arc<dyn Provider>,
        registry: Arc<ToolRegistry>,
        context: Arc<ToolContext>,
    ) -> Self {
        let agent = AgentLoop::new(provider, registry, Arc::clone(&context));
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

    /// True when a cancel has been issued and not cleared.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.cancelled
    }

    /// Appends a user prompt to the conversation.
    ///
    /// # Errors
    ///
    /// Returns an operation error when the prompt cannot be injected.
    pub fn inject(&mut self, message: &str) -> Result<(), SdkError> {
        if self.cancelled {
            return Err(SdkError::Operation(
                "cannot inject after cancel; call reset first".to_owned(),
            ));
        }
        self.agent
            .inject(message)
            .map_err(|e| SdkError::Operation(e.to_string()))
    }

    /// Cancels the in-flight turn. The next `start` returns an interrupt
    /// marker instead of driving a provider request.
    pub fn cancel(&mut self) {
        self.cancelled = true;
        self.agent.cancel();
    }

    /// Clears a previous cancel so `inject` / `start` work again.
    pub fn reset(&mut self) {
        self.cancelled = false;
        self.agent.reset();
    }

    /// Drives one turn, returning the typed event stream.
    ///
    /// # Errors
    ///
    /// Returns [`SdkError::Interrupted`] when the turn was cancelled; the
    /// interrupt marker is still available through [`Self::interrupt_event`].
    pub async fn start(&mut self) -> Result<Vec<Event>, SdkError> {
        if self.cancelled {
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

    /// The interrupt-marker event reported after a cancel.
    #[must_use]
    pub fn interrupt_event(&self) -> Event {
        Event {
            seq: 1,
            ts: chrono::Utc::now(),
            turn_id: "interrupt".to_owned(),
            kind: shadow_protocol::EventKind::Error {
                kind: "interrupted".to_owned(),
                message: "turn cancelled by user".to_owned(),
            },
        }
    }
}

fn map_loop_error(error: shadow_core::agent::LoopError) -> SdkError {
    match error {
        shadow_core::agent::LoopError::Cancelled => SdkError::Interrupted,
        other => SdkError::Turn(other.to_string()),
    }
}
