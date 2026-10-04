//! Resource-footprint profile harness (contract 233): the `/proc` sampler
//! with phase tags, the steady-state gate evaluation, the in-test
//! OpenAI-compatible SSE mock, and the two soak driver faces. The long runs
//! themselves carry `#[ignore]` (operator-invoked, see `soak.rs`); every
//! mechanism unit runs in the normal suite so lifecycle verification never
//! skips.

mod drivers;
mod gates;
mod mock;
mod sampler;
mod soak;
