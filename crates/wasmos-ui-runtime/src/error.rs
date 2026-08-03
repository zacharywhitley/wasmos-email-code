//! Error types exposed by `wasmos-ui-runtime`.
//!
//! `RuntimeError` bubbles to the caller of `UiRuntime::mount` /
//! `MountedSession::command`. Anything that the browser adapter would want
//! to observe as a typed `view-error` is stashed in the `view_error`
//! variant; everything else (channel closures, wasmtime traps that we
//! can't sensibly narrow) surfaces as `internal`.

use thiserror::Error;

use crate::bindings::exports::wasmos::ui::reactive_view::ViewError;

/// Error returned from `UiRuntime::mount` / `MountedSession::*`.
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
    pub(crate) fn internal(msg: impl Into<String>) -> Self {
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
#[derive(Debug, Error)]
#[error("capability denied: {0}")]
pub struct DenialReason(pub String);

impl DenialReason {
    pub fn new(msg: impl Into<String>) -> Self {
        Self(msg.into())
    }
}

/// Error returned when the builder can't produce a `UiRuntime`.
#[derive(Debug, Error)]
pub enum BuildError {
    #[error("wasmtime engine could not be constructed: {0}")]
    Engine(String),
}

/// Error returned by `UiRuntime::shutdown`. Currently infallible; kept
/// as a distinct type so shutdown can grow richer failure modes without
/// churning the signature.
#[derive(Debug, Error)]
pub enum ShutdownError {
    #[error("shutdown error: {0}")]
    Internal(String),
}
