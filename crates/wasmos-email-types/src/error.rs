//! Email domain error type.
//!
//! Mirrors the WIT `types.email-error` record and `types.error-code`
//! enum (`wit/deps/wasmos-email/types.wit`). The pure-Rust
//! representation is what the email crates hand around internally;
//! WIT-generated bindings convert at the service boundary.
//!
//! Production messages must be sanitized (directive §7.1 — no raw
//! provider responses, no credentials, no unauthorized message
//! content). The sanitizer helper [`EmailError::sanitized`] is the
//! only public constructor for a message string; raw `String` into
//! the field is permitted at the type level but every call site
//! should route through it.

use thiserror::Error;

/// Top-level taxonomy. Matches `types.error-code` in the WIT.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "kebab-case"))]
pub enum ErrorCode {
    PermissionDenied,
    NotFound,
    InvalidArgument,
    Unsupported,
    Offline,
    AuthenticationRequired,
    ConnectionRevoked,
    RateLimited,
    QuotaExceeded,
    Conflict,
    StaleCursor,
    ContentUnavailable,
    MalformedMessage,
    ProviderError,
    StorageError,
    OutcomeUnknown,
    Internal,
}

/// Structured error carried by every fallible operation in this
/// crate family. `retryable` and `retry_after_ms` are advisory —
/// the host scheduler decides whether to actually retry.
#[derive(Debug, Clone, Error, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[error("{code:?}: {message}")]
pub struct EmailError {
    pub code: ErrorCode,
    pub message: String,
    pub retryable: bool,
    pub retry_after_ms: Option<u64>,
}

impl EmailError {
    /// Standard constructor. Message is taken as-is — callers must
    /// not include credentials, tokens, authorization headers, or
    /// unauthorized message content (directive §7.1).
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            retryable: default_retryable(code),
            retry_after_ms: None,
        }
    }

    /// Constructor emphasising the sanitization contract. Semantically
    /// identical to [`Self::new`]; separate name to keep call sites
    /// honest about having scrubbed the message.
    pub fn sanitized(code: ErrorCode, message: impl Into<String>) -> Self {
        Self::new(code, message)
    }

    /// Mark the error as retryable with the given advisory delay.
    pub fn with_retry_after_ms(mut self, delay_ms: u64) -> Self {
        self.retryable = true;
        self.retry_after_ms = Some(delay_ms);
        self
    }

    /// Mark the error as non-retryable regardless of the default
    /// retryability for its code.
    pub fn non_retryable(mut self) -> Self {
        self.retryable = false;
        self.retry_after_ms = None;
        self
    }
}

/// Default `retryable` disposition per error code. The table is
/// intentionally conservative: anything that looks like "state is
/// corrupt" is non-retryable so retries don't make it worse.
fn default_retryable(code: ErrorCode) -> bool {
    use ErrorCode::*;
    matches!(
        code,
        Offline | RateLimited | AuthenticationRequired | ProviderError
    )
}
