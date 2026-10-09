//! Development-time formal-verification orchestrator for `wasm-cm`.
//!
//! Scope and non-goals are in
//! `docs/adr/ADR-0037-formal-verification-architecture.md`. In one line:
//! this crate validates verification manifests, drives TLC against
//! TLA+ specifications, replays canonical traces against the real
//! `wasmcm-*` crates, and aggregates evidence into reports.
//!
//! # Hard rule (FV-009)
//!
//! Nothing in this crate ships. No production WasmOS crate may depend
//! on `cm-verification`. The dependency arrows run one way:
//!
//! ```text
//! cm-verification ──> wasm-cm/crates/wasmcm-* (path deps)
//! wasm-cm         ──X── cm-verification
//! ```
//!
//! Enforced socially until a workspace-level dep-check lands.
//!
//! # Verification status is a four-way distinction
//!
//! See [`VerificationStatus`]. A bounded TLC pass is not a proof over
//! Rust; a `Proven` SMT result is not valid if the encoding dropped
//! observable behavior; a tool timeout is not a pass.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

pub mod abi_props;
pub mod instantiation_observer;
pub mod manifest;
pub mod replay;
pub mod replay_async;
pub mod replay_authority;
pub mod replay_instantiation;
pub mod replay_instantiation_real;
pub mod report;
pub mod subsystems;
pub mod tlc;
pub mod trace;
pub mod trace_extract;

// Phase-later modules. Kept as stubs so the public shape of the crate
// is stable across the roadmap: adding `cli::` or `oracle::` later
// should not force a semver bump on the manifest/trace/replay layer.
pub mod cli;
pub mod generator;
pub mod ir_equivalence;
pub mod oracle;

/// Terminal state of a verification run.
///
/// Mirrors ADR-0037 §Verification status. Variants carry different
/// evidence weights; callers must not collapse them into a boolean.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum VerificationStatus {
    /// TLC explored the configured state space without finding a
    /// violation of any declared invariant. Not a proof over the
    /// unbounded implementation.
    PassedBounded {
        /// Number of distinct states explored.
        states_explored: u64,
    },
    /// A proof obligation was discharged within the specified formal
    /// semantics and assumptions. The assumptions must be enumerated
    /// in the evidence bundle; a `ProvenWithinFormalModel` whose
    /// encoding omits an observable effect is a bug in the encoding,
    /// not a proof.
    ProvenWithinFormalModel {
        /// Assumptions the proof depended on (manifest-resolved).
        assumptions: Vec<String>,
    },
    /// A concrete trace exposes a model violation. The trace reference
    /// is a path to a canonical trace file; replay against the Rust
    /// implementation is a separate step with its own status.
    CounterexampleFound {
        /// Name of the violated property.
        violated_property: String,
        /// Pointer to the canonical trace file.
        trace: String,
    },
    /// A replayed trace produced a different observation on the Rust
    /// implementation than the model prescribed. The gap is reported;
    /// disposition (fix model, fix implementation, document
    /// implementation-defined behavior) is a human call.
    ImplementationMismatch {
        /// Which step diverged.
        step_index: usize,
        /// What the model expected.
        model_expectation: String,
        /// What the implementation produced.
        actual: String,
    },
    /// The verification process could not complete, but did not fail
    /// in a way that classifies as a defect. CI treats this as "block
    /// or waiver"; it does not silently pass.
    Inconclusive {
        /// Human-readable reason.
        reason: String,
    },
    /// The verification request named a feature not implemented by
    /// the current harness or backend. Reported, not treated as a
    /// pass.
    Unsupported {
        /// What was requested that isn't supported.
        reason: String,
    },
    /// Tooling itself failed. Distinguished from `Inconclusive` so CI
    /// can retry infrastructure failures while still blocking on
    /// genuine inconclusiveness.
    InfrastructureFailure {
        /// What broke.
        reason: String,
    },
}

/// Convenience predicate: did this run reach a terminal state that CI
/// can accept without a waiver? Only `PassedBounded` and
/// `ProvenWithinFormalModel` qualify.
impl VerificationStatus {
    /// `true` iff the status is one of the two "pass" variants.
    #[must_use]
    pub fn is_pass(&self) -> bool {
        matches!(
            self,
            VerificationStatus::PassedBounded { .. }
                | VerificationStatus::ProvenWithinFormalModel { .. }
        )
    }
}
