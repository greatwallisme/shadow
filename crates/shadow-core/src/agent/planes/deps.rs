//! Cluster A — the injected dependencies ([`Deps`]).
//!
//! Everything the loop is *given* rather than accumulates: the provider, the
//! tool registry, the orchestrator, the tool context and the clock. All five
//! are `Arc`s installed at construction and never replaced mid-turn
//! (`with_clock` / `with_context_manager` are builder-time writes, before any
//! turn runs), so the plane is reached immutably from every face — a sibling
//! `impl` cannot swap one out from under a running turn.
//!
//! Each accessor hands out exactly the reference shape its callers used
//! before the plane existed (`&self.provider` becomes
//! [`Deps::provider`] returning `&Arc<dyn Provider>`), so the move is
//! representation-only: no call site changes what it does with the value.

use std::sync::Arc;

use shadow_provider::Provider;

use crate::toolkit::{ToolContext, ToolOrchestrator, ToolRegistry};

use super::super::Clock;

/// The loop's injected dependencies (cluster A).
#[derive(Debug)]
pub(crate) struct Deps {
    /// The streaming provider this loop dispatches to.
    provider: Arc<dyn Provider>,
    /// The tool registry the wire's tool table serializes from.
    registry: Arc<ToolRegistry>,
    /// The tool executor (registry + result limits).
    orchestrator: Arc<ToolOrchestrator>,
    /// The session's tool context (cwd, gates, observers, session face).
    context: Arc<ToolContext>,
    /// The timestamp source (deterministic in tests).
    clock: Arc<dyn Clock>,
    /// The one-shot-request flag (contract 160, 2026-11-03 revision): when
    /// set, every request this loop builds asks the adapter to leave NO cache
    /// write behind. Installed at construction for internal children whose
    /// prompt no later request shares (the recall selector), so they pay the
    /// uncached read price instead of the 1.25x cache-write premium. A real
    /// session keeps it `false` — its prefix IS the cache entry.
    skip_cache_write: bool,
}

impl Deps {
    /// Assembles the plane for a new loop.
    pub(crate) fn new(
        provider: Arc<dyn Provider>,
        registry: Arc<ToolRegistry>,
        orchestrator: Arc<ToolOrchestrator>,
        context: Arc<ToolContext>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            provider,
            registry,
            orchestrator,
            context,
            clock,
            skip_cache_write: false,
        }
    }

    /// Marks this loop's requests as one-shot (see the field doc).
    pub(crate) fn set_skip_cache_write(&mut self) {
        self.skip_cache_write = true;
    }

    /// Whether this loop's requests skip the cache write.
    pub(crate) fn skip_cache_write(&self) -> bool {
        self.skip_cache_write
    }

    /// The provider handle (the same `Arc` the loop streams on).
    pub(crate) fn provider(&self) -> &Arc<dyn Provider> {
        &self.provider
    }

    /// The tool registry.
    pub(crate) fn registry(&self) -> &Arc<ToolRegistry> {
        &self.registry
    }

    /// The tool orchestrator.
    pub(crate) fn orchestrator(&self) -> &Arc<ToolOrchestrator> {
        &self.orchestrator
    }

    /// The session tool context.
    pub(crate) fn context(&self) -> &Arc<ToolContext> {
        &self.context
    }

    /// The clock.
    /// Replaces the clock (the `with_clock` builder, assembly time only).
    pub(crate) fn set_clock(&mut self, clock: Arc<dyn Clock>) {
        self.clock = clock;
    }

    /// Mutable access to the context slot for tests that must retune the
    /// context the loop already owns (`Arc::get_mut` before a turn pins it).
    /// Test-only: the recall port attaches through the context's own
    /// `OnceLock` instead (contract 160, 2026-11-03 revision), so production
    /// never needs a mutable context handle.
    #[cfg(test)]
    pub(crate) fn context_mut(&mut self) -> &mut Arc<ToolContext> {
        &mut self.context
    }

    /// The current instant from this loop's clock.
    pub(crate) fn now(&self) -> chrono::DateTime<chrono::Utc> {
        self.clock.now()
    }
}
