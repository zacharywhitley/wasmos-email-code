//! Async composite: reference-first, escalate-to-Z3-on-Unknown.
//!
//! [`security_model_verifier::CompositeSolver`] packages the same
//! pattern behind the sync [`security_model_verifier::Solver`]
//! trait — fine for pure-Rust primaries + pure-Rust secondaries.
//! It cannot host [`crate::Z3Solver`] as its secondary from an
//! async context, though: `Z3Solver::check` (sync trait) spins a
//! per-call tokio runtime that deadlocks under `#[tokio::test]`
//! whenever a runtime is already present.
//!
//! [`composite_check_with_z3`] is the async twin. Callers drive
//! [`crate::WasmosZ3Runner`] directly (async) as the secondary,
//! keeping any sync [`Solver`] on the primary side. The pattern
//! is `propose_verify_commit_with`-shaped: pass this fn as the
//! check-closure and it does the compose→escalate→decode dance.
//!
//! # Contract
//!
//! - Primary is invoked first via its sync
//!   [`Solver::check`]. Verified / Violated / Runtime-error
//!   results are returned as-is without touching Z3.
//! - `Unknown` and `IllFormed` escalate to the Z3 runner: the
//!   secondary's answer (whatever it is, including `Unknown`) is
//!   returned as-is. Per FC-0032 §9, `Unknown` MUST NOT be
//!   interpreted as `Verified` — this fn preserves that.
//! - Z3 driver errors (component load failure, timeout,
//!   malformed output) surface as [`SolverError::Runtime`].
//! - Z3 encoder failures (a rare shape the encoder rejects)
//!   surface as [`SolverError::IllFormed`]; the caller can
//!   decide whether to treat that as terminal or fall back
//!   again.
//!
//! # Layering
//!
//! Lives in this crate rather than `security-model-verifier`
//! because it names [`crate::WasmosZ3Runner`] concretely. A
//! future async-`Solver` trait in the verifier crate would let
//! us generalise, but that's speculative until a second async
//! solver backend surfaces to compose with.

use std::time::Duration;

use security_model_verifier::{
    ResourceLimits, Solver, SolverError, SolverInput, SolverResult, VerificationProperty,
};

use crate::{WasmosZ3Runner, decode_output, encode_solver_input};

/// Default timeout applied to a Z3 escalation call when the
/// caller doesn't override. Chosen to match the ~30s ceiling used
/// by the live-z3 unit tests; a real production caller passes
/// whatever fits its own deadline budget.
pub const DEFAULT_Z3_TIMEOUT: Duration = Duration::from_secs(30);

/// Run the reference-first / Z3-on-Unknown composite pattern.
///
/// The typical call site plugs this into
/// `security_model_generation_verify::propose_verify_commit_with`
/// as the async check-closure. See the module docstring for the
/// escalation contract.
///
/// # Timeout
///
/// `z3_timeout` bounds the wall-clock the Z3 escalation gets. A
/// timeout maps to [`SolverError::Runtime`] carrying the
/// underlying runner error's message.
pub async fn composite_check_with_z3(
    reference: &dyn Solver,
    runner: &WasmosZ3Runner,
    input: SolverInput,
    property: VerificationProperty,
    limits: ResourceLimits,
    z3_timeout: Duration,
) -> Result<SolverResult, SolverError> {
    // Primary: sync, no I/O — safe from async context.
    let primary = reference.check(&input, &property, &limits);

    match primary {
        Ok(SolverResult::Verified) => Ok(SolverResult::Verified),
        Ok(SolverResult::Violated { counterexample }) => {
            Ok(SolverResult::Violated { counterexample })
        }
        // Escalation: reference gave up, or refused the shape.
        Ok(SolverResult::Unknown { .. }) | Err(SolverError::IllFormed(_)) => {
            check_via_z3(runner, &input, &property, z3_timeout).await
        }
        // A Runtime error from the primary is a real failure —
        // don't escalate, don't mask.
        Err(other) => Err(other),
    }
}

/// Standalone Z3 check — the escalation body extracted so callers
/// who already know the primary can't decide (e.g. tests
/// exercising the escalation path only) can invoke Z3 directly.
///
/// Mirrors the encode → run_async → decode pipeline
/// `security-model-generation-verify/tests/live_z3_commit.rs`
/// uses inline; kept here so a fix to the pipeline lands in one
/// place.
pub async fn check_via_z3(
    runner: &WasmosZ3Runner,
    input: &SolverInput,
    property: &VerificationProperty,
    z3_timeout: Duration,
) -> Result<SolverResult, SolverError> {
    let encoded = encode_solver_input(input, property)
        .map_err(|e| SolverError::IllFormed(format!("z3 encode: {e:?}")))?;
    let raw = runner
        .run_async(&encoded.script, z3_timeout)
        .await
        .map_err(|e| SolverError::Runtime(format!("z3 run_async: {e:?}")))?;
    decode_output(&raw, &encoded.metadata)
        .map_err(|e| SolverError::Runtime(format!("z3 decode: {e:?}. raw: {raw}")))
}
