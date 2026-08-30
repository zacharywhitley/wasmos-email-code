//! Shared freeze-pipeline machinery for the Track #1(b)
//! yield-injection preemption adapters.
//!
//! `wasm-continuity-preemption-wasmtime` (direct wasmtime
//! coupling) and `wasm-continuity-preemption-wasmos` (indirect
//! via `wasmos-runtime-api`) both implement `PreemptibleRunner`
//! shapes that drive the substrate freeze pipeline on each
//! caught yield-preemption trap. The pipeline itself
//! (begin_freeze → commit-or-abort per policy → thaw-in-place
//! vs return-envelope) is engine-independent; before this
//! landing both adapters duplicated it verbatim.
//!
//! This module hosts the engine-independent primitives so the
//! adapters share one implementation. Engine-specific bits stay
//! in the adapter crates:
//!
//! - Trap classification (wasmtime `err.downcast_ref` vs
//!   wasmos `PreemptionOutcome` match).
//! - `SnapshotFn` receiver type (`&mut Store<T>` for wasmtime,
//!   `&mut Instance` for wasmos) — differs by engine and stays
//!   adapter-side.
//! - `RunOutcome.value` type (`Val` / `ComponentVal` / wasmos
//!   `Value`) — parameterised via [`RunOutcome`]'s `V` generic.
//! - `TerminationCause.Trap` error type (`wasmtime::Error` /
//!   `RuntimeError`) — parameterised via `E` generic.
//!
//! ## Backwards compatibility
//!
//! Adapter crates keep their existing type names + shapes via
//! type aliases:
//!
//! ```ignore
//! // in wasm-continuity-preemption-wasmtime:
//! pub type TerminationCause = crate::preemption::TerminationCause<wasmtime::Error>;
//! pub type RunOutcome = crate::preemption::RunOutcome<wasmtime::Val, wasmtime::Error>;
//!
//! // in wasm-continuity-preemption-wasmos:
//! pub type TerminationCause = wasm_continuity_preemption::TerminationCause<wasmos_runtime_api::RuntimeError>;
//! pub type RunOutcome = wasm_continuity_preemption::RunOutcome<wasmos_runtime_api::Value, wasmos_runtime_api::RuntimeError>;
//! ```
//!
//! Existing consumers keep working; the shared implementation
//! lives here.

use std::sync::Arc;

use anyhow::Result as AnyhowResult;

use wasm_continuity::ContinuityEnvelope;
use wasm_continuity_driver::{FreezeRequest, Substrate};
use wasm_continuity_fencing::FenceGuard;

/// What to do after a preemption produces an envelope.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ResumePolicy {
    /// After freeze commits, abort the fence back to `Active`
    /// and re-invoke the same guest export on the same store.
    /// See adapter-side runner docs for the correctness argument
    /// on entry-point-only yield injection.
    ///
    /// **Component-model note.** Wasmtime's component runtime
    /// marks an instance as trapped on any trap that unwinds
    /// out of it + refuses further `component::Func::call`
    /// invocations with `CannotEnterComponent`. Our controlled
    /// yield trap counts. Consequently `ThawInPlace` is
    /// operationally single-use on component-model instances
    /// (both -wasmtime's `PreemptibleComponentRunner` and
    /// -wasmos's `PreemptibleRunner`). Core-module runners
    /// (-wasmtime only today) don't have this constraint.
    ThawInPlace,
    /// After freeze commits, return the envelope to the caller
    /// and stop the run. The caller may rebuild the workload
    /// elsewhere via [`Substrate::restore`] on a fresh
    /// instance.
    ReturnEnvelope,
}

/// Cause of a preemptible run terminating. Generic over the
/// engine's trap error type (`wasmtime::Error` /
/// `wasmos_runtime_api::RuntimeError`).
#[derive(Debug)]
pub enum TerminationCause<E> {
    /// Guest returned normally from the export invocation.
    NormalReturn,
    /// A trap other than a yield-preemption trap propagated
    /// out of the guest. Carries the engine-native error type
    /// (adapter-specific).
    Trap(E),
    /// [`ResumePolicy::ReturnEnvelope`] fired: an envelope
    /// was produced by a preemption and the caller asked for
    /// teardown-and-return.
    Preempted,
    /// The runner's `max_preemptions` safety net tripped. Only
    /// produced under [`ResumePolicy::ThawInPlace`].
    MaxPreemptionsReached {
        /// Number of preemptions observed before the safety
        /// net fired.
        count: usize,
    },
}

/// Result of a single preemptible-run call. Generic over the
/// engine's Val type (`V`) and trap error type (`E`).
///
/// - -wasmtime core: `RunOutcome<wasmtime::Val, wasmtime::Error>`
/// - -wasmtime CM:   `RunOutcome<wasmtime::component::Val, wasmtime::Error>`
/// - -wasmos:        `RunOutcome<wasmos_runtime_api::Value, wasmos_runtime_api::RuntimeError>`
#[derive(Debug)]
pub struct RunOutcome<V, E> {
    /// The guest's return value if it ran to completion.
    /// `Some(vec![])` on `NormalReturn` for a nullary export;
    /// `None` on any [`TerminationCause`] other than
    /// `NormalReturn`.
    pub value: Option<Vec<V>>,
    /// Every envelope produced by a preemption during this
    /// run, in the order they were produced.
    pub envelopes: Vec<ContinuityEnvelope>,
    /// Why the run terminated.
    pub cause: TerminationCause<E>,
}

/// What the runner should do after handling a single freeze
/// cycle. Returned by [`drive_freeze_cycle`] so the adapter's
/// run loop can decide continue / stop.
///
/// `pub` because both adapter crates match on it directly (each
/// wraps `drive_freeze_cycle`'s return in its own runner-loop
/// arms).
#[derive(Debug)]
pub enum PostFreezeAction {
    /// Keep the loop going (ThawInPlace + under cap).
    Continue,
    /// Stop with [`TerminationCause::Preempted`]
    /// (ReturnEnvelope).
    StopPreempted,
    /// Stop with [`TerminationCause::MaxPreemptionsReached`]
    /// (ThawInPlace + cap tripped).
    StopMaxReached {
        /// Number of preemptions at the moment the cap tripped.
        count: usize,
    },
}

/// Drive one freeze cycle after a yield trap: begin_freeze,
/// push the envelope, and either commit (ReturnEnvelope) or
/// abort (ThawInPlace) the fence per policy. Returns the
/// [`PostFreezeAction`] the caller's run loop uses to decide
/// continue / stop.
///
/// The caller supplies the current preemption count so this
/// helper can decide when the safety cap tripped.
///
/// # Errors
///
/// Propagates whatever [`Substrate::begin_freeze`],
/// [`Substrate::commit_fence`], or [`Substrate::abort_freeze`]
/// return — those are the only fallible calls in the pipeline.
pub fn drive_freeze_cycle(
    substrate: &Arc<Substrate>,
    fence: &FenceGuard,
    request: FreezeRequest,
    envelopes: &mut Vec<ContinuityEnvelope>,
    policy: ResumePolicy,
    preemption_count: usize,
    max_preemptions: Option<usize>,
) -> AnyhowResult<PostFreezeAction> {
    let (envelope, handle) = substrate.begin_freeze(request, fence)?;
    envelopes.push(envelope);
    match policy {
        ResumePolicy::ReturnEnvelope => {
            // Terminal path: commit the fence (`Fenced`) so
            // the source releases authority. The caller will
            // rebuild elsewhere from the envelope.
            substrate.commit_fence(handle, fence)?;
            Ok(PostFreezeAction::StopPreempted)
        }
        ResumePolicy::ThawInPlace => {
            // Non-terminal path: abort the fence (back to
            // `Active`) with a reason identifying this as a
            // checkpoint-in-place rather than a real
            // rejection. Then the caller loops and re-invokes
            // the same export on the same instance
            // (subject to the component-model
            // CannotEnterComponent caveat documented on
            // [`ResumePolicy::ThawInPlace`]).
            substrate.abort_freeze(
                handle,
                fence,
                "thaw-in-place: yield-preemption".to_string(),
            )?;
            if let Some(cap) = max_preemptions {
                if preemption_count >= cap {
                    return Ok(PostFreezeAction::StopMaxReached { count: preemption_count });
                }
            }
            Ok(PostFreezeAction::Continue)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resume_policy_is_copy_and_eq() {
        let a = ResumePolicy::ThawInPlace;
        let b = a;
        assert_eq!(a, b);
        assert_ne!(a, ResumePolicy::ReturnEnvelope);
    }

    #[test]
    fn run_outcome_is_generic_over_v_and_e() {
        // Compile-time proof: both adapter shapes instantiate.
        let _wt_shape: RunOutcome<u64, String> = RunOutcome {
            value: Some(vec![1u64, 2u64]),
            envelopes: Vec::new(),
            cause: TerminationCause::NormalReturn,
        };
        let _wasmos_shape: RunOutcome<i32, std::io::Error> = RunOutcome {
            value: None,
            envelopes: Vec::new(),
            cause: TerminationCause::Preempted,
        };
    }
}
