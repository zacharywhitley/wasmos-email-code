//! Fetch errors mapped 1:1 onto the WIT variant from
//! `wit/deps/host-artifact-fetch/fetch.wit:26-38`.
//!
//! - `not-found` — no source knows this digest.
//! - `invalid-argument` — digest could not be parsed, OR a source
//!   returned bytes that did not hash to the requested digest.
//! - `resource-exhausted` — artifact exists but exceeds a host-
//!   configured size limit.
//! - `internal` — a source failed (network, disk, corrupt cache).
//!   Retriable at the caller's discretion.

use std::io;
use thiserror::Error;

/// Host-side representation of the `host:artifact-fetch` error
/// variant. Callers of [`crate::ArtifactSource::fetch`] receive one
/// of these.
#[derive(Debug, Error)]
pub enum FetchError {
    /// No configured source knows this digest. Terminal for the
    /// digest.
    #[error("artifact not found: {0}")]
    NotFound(String),

    /// Digest could not be parsed, or the source returned bytes
    /// that did not hash to the requested digest. Both surface here
    /// because both are shape errors upstream must fix.
    #[error("invalid argument: {0}")]
    InvalidArgument(String),

    /// Artifact exists but exceeds a host-configured size limit.
    /// Callers requesting unbounded artifacts MUST handle this.
    #[error("resource exhausted: {0}")]
    ResourceExhausted(String),

    /// A source failed transiently — network, disk, corrupt cache.
    /// Callers MAY retry with backoff; no atomicity guaranteed
    /// across retries.
    #[error("internal error: {0}")]
    Internal(String),
}

impl From<io::Error> for FetchError {
    fn from(e: io::Error) -> Self {
        match e.kind() {
            io::ErrorKind::NotFound => Self::NotFound(e.to_string()),
            _ => Self::Internal(e.to_string()),
        }
    }
}
