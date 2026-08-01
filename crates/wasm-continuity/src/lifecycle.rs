//! Runtime-agnostic lifecycle contract.
//!
//! The three traits here name the *shape* of the semantic-continuity
//! interaction: reach a safe point, freeze to an envelope, restore from an
//! envelope. Concrete engine adapters (Wasmtime, WAMR, browser) will
//! implement or drive these traits — the abstractions live in this crate so
//! adapter code has a single surface to target.
//!
//! Contexts are `#[non_exhaustive]` on purpose. Phase 2 will need fields
//! this crate has no reason to invent yet (deadlines, cancellation tokens,
//! transport hints); adding them later must not break existing implementors.

use thiserror::Error;

use crate::envelope::{ContinuityEnvelope, EnvelopeError};
use crate::identity::{Generation, WorkloadId};

/// A workload the substrate can quiesce cooperatively.
///
/// Safe points are the *only* places freezing is allowed. A workload that
/// never returns `true` from [`at_safe_point`](Self::at_safe_point) can
/// never be migrated — which is a legitimate choice.
pub trait SafePoint {
    /// Non-blocking: is the workload currently at a safe point?
    fn at_safe_point(&self) -> bool;

    /// Advisory hint that a freeze has been requested. Implementations
    /// should steer toward a safe point promptly; the substrate polls
    /// [`at_safe_point`](Self::at_safe_point) to confirm arrival.
    ///
    /// Default is a no-op so simple workloads that are always at a safe
    /// point need not implement it.
    fn request_safe_point(&mut self) {}
}

/// A workload that can package its logical state into a continuity envelope.
///
/// Callers must verify [`SafePoint::at_safe_point`] before invoking
/// [`freeze`](Self::freeze); implementations may return
/// [`FreezeError::NotAtSafePoint`] if this precondition is violated.
pub trait Freeze {
    /// Error type returned when a freeze cannot produce an envelope.
    /// Typically [`FreezeError`], but implementors are free to widen it.
    type Error: std::error::Error + Send + Sync + 'static;

    /// Produce a sealed [`ContinuityEnvelope`] representing the workload's
    /// current logical state. Must only be called at a safe point (see
    /// [`SafePoint::at_safe_point`]).
    fn freeze(&mut self, ctx: &FreezeContext) -> Result<ContinuityEnvelope, Self::Error>;
}

/// A workload that can be rehydrated from a continuity envelope.
///
/// [`restore`](Self::restore) is the *construction* side of the trait; the
/// caller is responsible for verifying envelope integrity, running
/// destination preflight, reacquiring capabilities, and fencing the source
/// *before* handing the envelope in. Implementations may still perform
/// workload-specific validation and return
/// [`RestoreError::Rejected`] if profile-defined restoration policy fails.
pub trait Restore: Sized {
    /// Error type returned when the workload cannot be rebuilt from the
    /// envelope. Typically [`RestoreError`], but implementors are free to
    /// widen it.
    type Error: std::error::Error + Send + Sync + 'static;

    /// Reconstruct the workload from an already-verified envelope. The
    /// caller has confirmed integrity, cleared preflight, reacquired
    /// capabilities, and fenced the source before invoking this.
    fn restore(
        envelope: &ContinuityEnvelope,
        ctx: &RestoreContext,
    ) -> Result<Self, Self::Error>;
}

/// Substrate-provided context handed to a workload's freeze implementation.
///
/// Kept minimal in Phase 1. Later phases will attach a transport
/// budget, cancellation, and an audit sink.
#[derive(Clone, Debug, Default)]
#[non_exhaustive]
pub struct FreezeContext {
    /// Reason the substrate is requesting the freeze — surfaced in audit
    /// events. Free-form; profile-defined values may be introduced later.
    pub reason: Option<String>,
}

impl FreezeContext {
    /// Construct an empty freeze context with no reason attached. Equivalent
    /// to [`Default::default`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Attach a human-readable reason that will be surfaced in
    /// [`ContinuityEvent::FreezeRequested`](crate::audit::ContinuityEvent::FreezeRequested).
    #[must_use]
    pub fn with_reason(mut self, reason: impl Into<String>) -> Self {
        self.reason = Some(reason.into());
        self
    }
}

/// Substrate-provided context handed to a workload's restore implementation.
///
/// Carries the *activated* generation the destination is starting under —
/// which equals `envelope.body.source_generation.next()` for a normal
/// migration but the substrate stamps it explicitly so the workload does
/// not have to recompute.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct RestoreContext {
    /// Identity of the workload being restored. Preserved from the envelope
    /// so the workload can log against it without re-parsing.
    pub workload_id: WorkloadId,
    /// New generation the destination is activating under — usually
    /// `envelope.body.source_generation.next()`.
    pub activated_generation: Generation,
}

impl RestoreContext {
    /// Build a restore context stamped with the workload id and the
    /// generation the destination is about to activate under.
    #[must_use]
    pub const fn new(workload_id: WorkloadId, activated_generation: Generation) -> Self {
        Self {
            workload_id,
            activated_generation,
        }
    }
}

/// Errors a [`Freeze`] implementation may raise.
///
/// Implementors are free to widen [`Freeze::Error`] to a superset, but this
/// enum names the vocabulary the substrate coordinator understands directly.
#[derive(Debug, Error)]
pub enum FreezeError {
    /// The caller invoked [`Freeze::freeze`] before
    /// [`SafePoint::at_safe_point`] returned `true`.
    #[error("workload is not at a safe point")]
    NotAtSafePoint,
    /// Sealing the [`ContinuityEnvelope`] failed — canonical encoding or
    /// integrity digest could not be produced.
    #[error("envelope construction failed: {0}")]
    Envelope(#[from] EnvelopeError),
    /// The substrate revoked the freeze mid-flight (deadline elapsed,
    /// operator override, competing freeze). Recoverable — the workload can
    /// resume running on the source.
    #[error("freeze cancelled by substrate")]
    Cancelled,
}

/// Errors a [`Restore`] implementation may raise.
///
/// Categorises failures the substrate coordinator can act on: retry against
/// another destination, escalate to operators, or leave the source running.
#[derive(Debug, Error)]
pub enum RestoreError {
    /// Envelope integrity or canonical-encoding check failed before any
    /// workload code ran.
    #[error("envelope integrity check failed: {0}")]
    Envelope(#[from] EnvelopeError),
    /// Destination preflight (feature checks, capability policy, profile
    /// probes) refused the envelope.
    #[error("destination preflight rejected the envelope: {reason}")]
    Rejected {
        /// Human-readable rejection reason, surfaced via
        /// [`ContinuityEvent::MigrationRejected`](crate::audit::ContinuityEvent::MigrationRejected).
        reason: String,
    },
    /// The envelope's generation is not strictly greater than the one the
    /// destination has already activated — accepting it would silently roll
    /// the workload backwards.
    #[error("generation regression: envelope carries {envelope} but destination is at {destination}")]
    GenerationRegression {
        /// Generation stamped on the incoming envelope.
        envelope: Generation,
        /// Generation the destination is currently activated under.
        destination: Generation,
    },
}
