//! Error types shared across `wasmos-ui-runtime` and `wasmos-ui-ssr`.
//!
//! `RuntimeError` is the "one error to rule them all" per D-008 §3 —
//! callers get one type across mount, render, and hydrate.

use thiserror::Error;

use crate::bindings::exports::wasmos::ui::reactive_view::ViewError;

/// Error returned from `UiRuntime::mount` / `SsrRuntime::render` /
/// `MountedSession::*`.
#[derive(Debug, Error)]
pub enum RuntimeError {
    /// The guest returned (or the runtime synthesized) a typed
    /// `view-error`. Preserves the WIT variant so the browser adapter
    /// can pattern-match.
    #[error("view error: {0:?}")]
    View(ViewError),
    /// The session's actor task exited before the operation completed.
    #[error("session actor stopped before request completed")]
    SessionGone,
    /// Something else — wasmtime trap, IO, mutex poisoning, etc.
    #[error("runtime error: {0}")]
    Internal(String),
}

impl RuntimeError {
    #[must_use]
    pub fn internal(msg: impl Into<String>) -> Self {
        Self::Internal(msg.into())
    }

    /// Attempt to unwrap into the underlying `view-error`. Available so
    /// the browser adapter (once wired) can convert without stringifying.
    #[must_use]
    pub fn as_view_error(&self) -> Option<&ViewError> {
        match self {
            RuntimeError::View(v) => Some(v),
            _ => None,
        }
    }
}

impl From<anyhow::Error> for RuntimeError {
    fn from(e: anyhow::Error) -> Self {
        RuntimeError::Internal(format!("{e:#}"))
    }
}

/// Error returned by a `ComponentResolver`. Wraps a caller-defined
/// string so implementations don't have to build a shared error type.
#[derive(Debug, Error)]
#[error("component resolve: {0}")]
pub struct ResolveError(pub String);

impl ResolveError {
    pub fn new(msg: impl Into<String>) -> Self {
        Self(msg.into())
    }
}

/// Reason a capability check rejected a mount request.
///
/// Structured — not a free-form string — so audit sinks and the SDK
/// can pattern-match on the shape without parsing text. The `Display`
/// impl is what gets wrapped into `ViewError::AuthorityDenied(String)`
/// when the runtime surfaces the refusal across the WIT boundary.
///
/// Extend rather than reusing `Other(...)` when a new refusal path
/// deserves its own audit surface.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum DenialReason {
    /// The grant produced by `check_mount` had `expires_at` in the past
    /// (mount-time) or the grant expired between mount and a subsequent
    /// command dispatch (session-time).
    #[error("capability denied: grant expired")]
    Expired,
    /// The mount request named a projection outside the grant's
    /// `projection_scope`. `scope` is the grant's allow-list (empty
    /// means "all projections" — this variant is only ever produced
    /// when the scope is non-empty).
    #[error(
        "capability denied: projection {projection:?} outside grant scope {scope:?}"
    )]
    ProjectionOutOfScope {
        projection: String,
        scope: Vec<String>,
    },
    /// The mount request's caller identity does not match the grant's
    /// audience. Phase 1/2 don't wire caller identity through the
    /// runtime API; a checker that inspects a Phase-3 auth token would
    /// produce this before returning a grant.
    #[error(
        "capability denied: audience mismatch (grant={expected:?}, caller={provided:?})"
    )]
    AudienceMismatch { expected: String, provided: String },
    /// A mount parameter's key was not in the checker's schema.
    #[error("capability denied: unknown parameter {name:?}")]
    UnknownParameter { name: String },
    /// A mount parameter's value failed the schema's validator.
    #[error("capability denied: invalid parameter {name:?}: {reason}")]
    InvalidParameterValue { name: String, reason: String },
    /// The mount request carried a `continuation` descriptor the
    /// checker did not verify (unknown shape, unknown audience,
    /// expired, signature mismatch).
    #[error("capability denied: continuation verification failed: {reason}")]
    ContinuationVerificationFailed { reason: String },
    /// Anything else — free-form. Prefer adding a variant to reusing
    /// this when a refusal path recurs.
    #[error("capability denied: {0}")]
    Other(String),
}

impl DenialReason {
    /// Free-form constructor. Prefer a specific variant when one
    /// exists.
    pub fn new(msg: impl Into<String>) -> Self {
        Self::Other(msg.into())
    }

    /// The variant name — used by audit sinks that want a short tag
    /// to filter on without pattern-matching every arm.
    #[must_use]
    pub fn tag(&self) -> &'static str {
        match self {
            DenialReason::Expired => "expired",
            DenialReason::ProjectionOutOfScope { .. } => "projection-out-of-scope",
            DenialReason::AudienceMismatch { .. } => "audience-mismatch",
            DenialReason::UnknownParameter { .. } => "unknown-parameter",
            DenialReason::InvalidParameterValue { .. } => "invalid-parameter-value",
            DenialReason::ContinuationVerificationFailed { .. } => {
                "continuation-verification-failed"
            }
            DenialReason::Other(_) => "other",
        }
    }
}

/// Error returned when a runtime builder can't produce its handle.
#[derive(Debug, Error)]
pub enum BuildError {
    #[error("wasmtime engine could not be constructed: {0}")]
    Engine(String),
}

/// Error returned by `UiRuntime::shutdown` / `SsrRuntime::shutdown`.
/// Currently infallible; kept as a distinct type so shutdown can grow
/// richer failure modes without churning the signature.
#[derive(Debug, Error)]
pub enum ShutdownError {
    #[error("shutdown error: {0}")]
    Internal(String),
}
