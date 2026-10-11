//! Strategy backends for [`crate::DecisionModel`] (§8).
//!
//! Phase 0 lands only the mock backend — a deterministic
//! test double that satisfies every semantic-core invariant
//! without touching a real inference engine.  Later phases
//! plug in:
//!
//! - `CandidateLogitsStrategy` — generic over any base LLM
//!   that exposes logits (Phase 2)
//! - `NativeHeadStrategy` — Open-Jev's decision head with
//!   calibration loss (Phase 3)
//! - `GeneratedLogprobsStrategy` — parse candidates out of a
//!   sampled response (fallback for locked-down APIs)
//! - `RemoteStrategy` — Jev-compatible HTTP endpoint
//!
//! Every strategy is a plain `impl DecisionModel`; the
//! surface stays uniform so wiring doesn't grow per-backend.

pub mod candidate_logits;
pub mod mock;
pub mod native_head;

pub use candidate_logits::{CandidateLogitsStrategy, LogitsSource, render_prompt};
pub use mock::MockDecisionModel;
pub use native_head::{NativeHeadResponse, NativeHeadSource, NativeHeadStrategy};
