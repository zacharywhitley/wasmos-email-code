//! FC-0032 §17-§28 — glue between the abstract [`Solver`] seam
//! and the [`GenerationStore`] lifecycle.
//!
//! # The gap this crate fills
//!
//! The `security-model-generation` crate owns the store — it can
//! `propose` a candidate, `record_verification` a status, and
//! `commit` a verified candidate. It does NOT know about
//! solvers. The `security-model-verifier` crate owns the solver
//! trait + evidence type, but does not know about the store.
//!
//! The FC-0032 flow — "propose a new generation, run a solver,
//! record the result, commit if verified" — was previously done
//! by hand at every callsite. Every existing callsite (test
//! helpers, `security-model-interposer::commit_generation`)
//! stamps `VerificationStatus::Verified { verification_hash:
//! "test".into() }` manually and calls `commit` — bypassing the
//! solver entirely. This crate ships the missing helper so a
//! real solver can drive the transition end-to-end without
//! either crate acquiring a dep on the other.
//!
//! # Two entry points
//!
//! * [`propose_verify_commit_with`] takes an async check-closure
//!   `Fn(SolverInput, VerificationProperty, ResourceLimits) →
//!   Future<Result<SolverResult, SolverError>>`. This is the
//!   primitive — callers with an async solver runner (like
//!   `WasmosZ3Runner::run_async`) plug it in directly, avoiding
//!   the sync `Solver::check` wrapper that would spin a per-call
//!   tokio runtime and deadlock inside a `#[tokio::test]`.
//! * [`propose_verify_commit`] takes any `&dyn Solver` (sync
//!   trait) and wraps its `check` call in an async block. The
//!   convenience wrapper — use when the solver's sync trait
//!   method is safe to invoke from the current context (e.g. the
//!   [`ReferenceSolver`] which does no I/O).
//!
//! # Flow
//!
//! ```text
//!   propose(authority, policy_hash, now)   ← store
//!         │
//!         ▼
//!   compile_solver_input(...)              ← verifier::compiler
//!         │
//!         ▼
//!   check(input, property, limits).await   ← caller closure OR Solver
//!         │
//!         ├── Verified   → build VerificationEvidence,
//!         │                record_verification(Verified { evidence.hash() }),
//!         │                commit(candidate)
//!         │
//!         ├── Violated   → record_verification(Rejected { reason }),
//!         │                surface with candidate id
//!         │
//!         ├── Unknown    → record_verification(Rejected { reason }),
//!         │                surface with candidate id
//!         │
//!         └── Err        → record_verification(Rejected { reason }),
//!                          surface as VerifyAndCommitError::Solver
//! ```
//!
//! The evidence carries the exact hash `VerificationStatus::
//! Verified { verification_hash }` requires — no impedance
//! matching at the callsite.
//!
//! [`Solver`]: security_model_verifier::Solver
//! [`GenerationStore`]: security_model_generation::GenerationStore
//! [`ReferenceSolver`]: security_model_verifier::ReferenceSolver

#![deny(missing_docs)]

use std::future::Future;

use security_model_authority::{AuthorityDelta, AuthorityEnvelope, AuthoritySet};
use security_model_generation::{
    AuthorityGeneration, GenerationError, GenerationId, GenerationStore, VerificationStatus,
};
use security_model_policy::SolverIr;
use security_model_verifier::{
    CompileError, Counterexample, DenyInvariant, ResourceLimits, Solver, SolverError,
    SolverIdentity, SolverInput, SolverResult, VerificationEvidence, VerificationProperty,
    compile_solver_input,
};

/// Per-verification inputs the store never sees but the solver
/// requires. These live outside [`AuthorityGeneration`] because
/// they are not part of the candidate's on-store identity —
/// changing the envelope or invariants doesn't produce a
/// different generation, it produces a different verification of
/// the same generation.
#[derive(Clone, Debug)]
pub struct VerifyOptions {
    /// The property to check (V1 / V2 / V4).
    pub property: VerificationProperty,
    /// The authority envelope — required for V1 and V4 (deny
    /// half).
    pub envelope: AuthorityEnvelope,
    /// Optional delegation delta — required for V2.
    pub delegation_delta: Option<AuthorityDelta>,
    /// Deny invariants — required for V4.
    pub deny_invariants: Vec<DenyInvariant>,
    /// Optional SolverIR pass-through — Phase 4b's SMT encoder
    /// lowers this to solver predicates.
    pub policy: Option<SolverIr>,
    /// Content-hash of the policy the candidate was derived
    /// under. Recorded on both the generation (as
    /// `policy_hash`) and the [`VerificationEvidence`].
    pub policy_hash: Option<String>,
    /// Solver resource limits.
    pub limits: ResourceLimits,
    /// Solver identity stamp for the evidence record.
    pub solver_identity: SolverIdentity,
    /// Content-addressed model version the input grounds
    /// against. Recorded on the evidence.
    pub model_id: String,
    /// POSIX seconds — stamped on both the proposed generation
    /// (`created_at`) and the evidence (`timestamp`).
    pub now: i64,
}

/// Result of a successful [`propose_verify_commit_with`] /
/// [`propose_verify_commit`] call.
#[derive(Debug, Clone)]
pub struct GenerationCommit {
    /// The committed generation's id.
    pub id: GenerationId,
    /// The full evidence record the solver produced. Callers
    /// that persist audit trails outside the store record this;
    /// its [`VerificationEvidence::evidence_hash`] matches the
    /// [`VerificationStatus::Verified`]`.verification_hash` slot
    /// on the committed generation.
    pub evidence: VerificationEvidence,
}

/// Errors surfaced by the propose→verify→commit helpers.
///
/// All variants except [`Self::Compile`] carry the id of the
/// candidate the store proposed on the caller's behalf, so an
/// audit trail can be walked back after the fact even when the
/// candidate wasn't committed.
#[derive(Debug, thiserror::Error)]
pub enum VerifyAndCommitError {
    /// The trusted-SMT compiler rejected the input. No
    /// candidate was proposed on the store.
    #[error("compile: {0}")]
    Compile(#[from] CompileError),
    /// The generation store failed at propose, record, or
    /// commit. `candidate` is `Some` for record/commit failures
    /// and `None` when the initial `propose` itself failed.
    #[error("generation store: {source}")]
    Generation {
        /// The underlying store error.
        #[source]
        source: GenerationError,
        /// The candidate id — populated when record/commit
        /// failed after a successful propose.
        candidate: Option<GenerationId>,
    },
    /// The solver returned an error (ill-formed input or
    /// runtime failure). The candidate was recorded as
    /// [`VerificationStatus::Rejected`] with the solver's
    /// diagnostic before this error surfaces.
    #[error("solver: {source}")]
    Solver {
        /// The underlying solver error.
        #[source]
        source: SolverError,
        /// The candidate id — always populated (`propose`
        /// succeeded before `check` was called).
        candidate: GenerationId,
    },
    /// The solver decided the property is violated. The
    /// candidate was recorded as [`VerificationStatus::Rejected`]
    /// carrying a rendering of the counterexample.
    #[error("solver reports property violated on candidate {candidate}")]
    Violated {
        /// The candidate id.
        candidate: GenerationId,
        /// The counterexample the solver produced.
        counterexample: Counterexample,
    },
    /// The solver returned `unknown` — timeout, out-of-fragment,
    /// etc. Per FC-0032 §9, MUST NOT be interpreted as success.
    /// The candidate was recorded as [`VerificationStatus::
    /// Rejected`] with the reason; the caller decides whether
    /// to retry with looser limits or escalate to human review.
    #[error("solver returned unknown on candidate {candidate}: {reason}")]
    Unknown {
        /// The candidate id.
        candidate: GenerationId,
        /// The solver's reason.
        reason: String,
    },
}

/// Take a proposed [`AuthoritySet`] through an async solver
/// check-closure to a committed [`GenerationId`].
///
/// The closure receives the compiled [`SolverInput`], the
/// property, and the resource limits, and returns the solver's
/// answer. Callers with an async runner
/// (`WasmosZ3Runner::run_async` and the encode/decode pipeline)
/// plug it in directly and skip the sync [`Solver`] trait
/// entirely — useful because `Solver::check`'s sync body would
/// deadlock inside a `#[tokio::test]` context.
///
/// On success the candidate is committed atomically and the
/// helper returns the committed generation's id + the evidence
/// record. On any other outcome the candidate is recorded as
/// `Rejected` and the specific error variant surfaces the
/// candidate id so an audit trail can walk back to what
/// happened.
///
/// The helper is deliberately lenient about propose/commit
/// ordering: it does the whole propose→record→commit as one
/// call, so two concurrent callers each propose fresh
/// candidates; the second commit fails with
/// [`GenerationError::OutOfOrder`] which surfaces here as
/// [`VerifyAndCommitError::Generation`] with the store's own
/// error preserved.
pub async fn propose_verify_commit_with<F, Fut>(
    store: &dyn GenerationStore,
    authority: AuthoritySet,
    opts: VerifyOptions,
    check: F,
) -> Result<GenerationCommit, VerifyAndCommitError>
where
    F: FnOnce(SolverInput, VerificationProperty, ResourceLimits) -> Fut,
    Fut: Future<Output = Result<SolverResult, SolverError>>,
{
    // Snapshot hashes BEFORE the SolverInput takes ownership of
    // `authority` + `envelope`. Evidence records them alongside
    // the solver identity so any auditor can recompute what the
    // solver was asked about.
    let authority_hash = hex::encode(authority.authority_hash());
    let envelope_hash = hex::encode(opts.envelope.envelope_hash());

    // Step 1 — compile solver input. Do this BEFORE proposing so
    // a compilation failure doesn't leave a dangling candidate.
    let input = compile_solver_input(
        authority.clone(),
        opts.envelope.clone(),
        opts.delegation_delta.clone(),
        opts.deny_invariants.clone(),
        opts.policy.clone(),
    )
    .map_err(VerifyAndCommitError::Compile)?;

    // Step 2 — propose the candidate on the store.
    let candidate = store
        .propose(authority, opts.policy_hash.clone(), opts.now)
        .map_err(|source| VerifyAndCommitError::Generation {
            source,
            candidate: None,
        })?;

    // Step 3 — run the solver. Every non-Verified outcome
    // records a Rejected on the candidate before surfacing the
    // error, matching FC-0032 §9 ("UNKNOWN MUST NOT be
    // interpreted as success") + §17 ("Components MUST NOT
    // observe an unverified generation as authoritative").
    let solver_result =
        match check(input, opts.property.clone(), opts.limits.clone()).await {
            Ok(r) => r,
            Err(source) => {
                let reason = format!("solver error: {source}");
                record_rejected(store, candidate, reason);
                return Err(VerifyAndCommitError::Solver { source, candidate });
            }
        };

    match solver_result {
        SolverResult::Verified => {
            // Step 4a — build evidence, record Verified, commit.
            let evidence = VerificationEvidence {
                property: opts.property,
                solver: opts.solver_identity,
                solver_result: SolverResult::Verified,
                authority_hash,
                envelope_hash,
                policy_hash: opts.policy_hash,
                model_id: opts.model_id,
                timestamp: opts.now,
            };
            let verification_hash = evidence.evidence_hash();
            store
                .record_verification(
                    candidate,
                    VerificationStatus::Verified {
                        verification_hash: verification_hash.clone(),
                    },
                )
                .map_err(|source| VerifyAndCommitError::Generation {
                    source,
                    candidate: Some(candidate),
                })?;
            store.commit(candidate).map_err(|source| {
                VerifyAndCommitError::Generation {
                    source,
                    candidate: Some(candidate),
                }
            })?;
            Ok(GenerationCommit {
                id: candidate,
                evidence,
            })
        }
        SolverResult::Violated { counterexample } => {
            // Step 4b — record Rejected + surface the
            // counterexample. Don't commit.
            let reason = format!("property violated: {counterexample:?}");
            record_rejected(store, candidate, reason);
            Err(VerifyAndCommitError::Violated {
                candidate,
                counterexample,
            })
        }
        SolverResult::Unknown { reason } => {
            // Step 4c — record Rejected with the solver's
            // reason. §9: UNKNOWN ≠ Verified.
            record_rejected(
                store,
                candidate,
                format!("solver unknown: {reason}"),
            );
            Err(VerifyAndCommitError::Unknown { candidate, reason })
        }
    }
}

/// Convenience wrapper over [`propose_verify_commit_with`] that
/// takes any [`Solver`] impl. Delegates to the async primitive
/// by wrapping the sync `Solver::check` call in an async block.
///
/// Safe to use with in-process solvers like
/// [`security_model_verifier::ReferenceSolver`]. **Do not** use
/// with the wasmos Z3 solver from inside a `#[tokio::test]` —
/// `Z3Solver::check` spins a per-call tokio runtime that
/// deadlocks when a runtime is already present. For that case,
/// call [`propose_verify_commit_with`] directly with an async
/// runner closure.
pub async fn propose_verify_commit(
    store: &dyn GenerationStore,
    solver: &dyn Solver,
    authority: AuthoritySet,
    opts: VerifyOptions,
) -> Result<GenerationCommit, VerifyAndCommitError> {
    propose_verify_commit_with(store, authority, opts, |input, property, limits| async move {
        solver.check(&input, &property, &limits)
    })
    .await
}

/// Post-mortem: look up the candidate the helper proposed. Only
/// useful in tests / audit tools; production callers already
/// have the id from the returned [`GenerationCommit`] on success
/// or from the error variant on failure.
///
/// Kept as a thin re-export so consumers who only pull this
/// crate into scope don't need a separate
/// `security-model-generation` import just to inspect a
/// candidate.
pub fn generation_of(
    store: &dyn GenerationStore,
    id: GenerationId,
) -> Result<AuthorityGeneration, GenerationError> {
    store.get(id)
}

fn record_rejected(store: &dyn GenerationStore, id: GenerationId, reason: String) {
    // Best-effort: if the store somehow refuses to record the
    // rejection (e.g. AlreadyEvaluated from a race with another
    // helper), we swallow it — the primary error still surfaces
    // through the caller. §17 says the candidate must not be
    // observed as authoritative; leaving it Unverified would
    // violate that, but AlreadyEvaluated means SOME other
    // status is already there, which also satisfies §17.
    let _ = store.record_verification(id, VerificationStatus::Rejected { reason });
}
