//! The [`ArtifactSource`] trait and a fallback [`Composed`] chain.
//!
//! Every source resolves a [`Digest`] to bytes and MUST verify the
//! returned bytes hash to the requested digest before returning
//! (per `fetch.wit:53`). Implementations that could be tempted to
//! trust their own storage — for example, an in-process
//! [`crate::MemoryCache`] — still verify, because a bug or a
//! memory-safety incident could otherwise substitute bytes silently.

use crate::digest::Digest;
use crate::error::FetchError;

/// Host-side of the `host:artifact-fetch/fetch` guest contract.
pub trait ArtifactSource {
    /// Resolve `digest` to bytes.
    ///
    /// # Errors
    ///
    /// See [`FetchError`] for the taxonomy. Implementers MUST
    /// verify hash-equality before returning `Ok(_)`.
    fn fetch(&self, digest: &Digest) -> Result<Vec<u8>, FetchError>;
}

/// Fallback chain of sources. Consults each in order; returns the
/// first `Ok(_)`. `NotFound` from any source is treated as "next
/// source, please"; any other error is fatal for the whole chain.
///
/// Rationale for the latter: an `InvalidArgument` (digest mismatch)
/// or an `Internal` from a source is a signal something is wrong
/// upstream — quietly falling back could mask a compromised cache.
/// Callers who want retry-with-backoff on `Internal` should compose
/// that at their own layer.
pub struct Composed {
    sources: Vec<Box<dyn ArtifactSource + Send + Sync>>,
}

impl Composed {
    #[must_use]
    pub fn new() -> Self {
        Self { sources: Vec::new() }
    }

    #[must_use]
    pub fn with(mut self, source: Box<dyn ArtifactSource + Send + Sync>) -> Self {
        self.sources.push(source);
        self
    }
}

impl Default for Composed {
    fn default() -> Self {
        Self::new()
    }
}

impl ArtifactSource for Composed {
    fn fetch(&self, digest: &Digest) -> Result<Vec<u8>, FetchError> {
        let mut last_not_found: Option<FetchError> = None;
        for source in &self.sources {
            match source.fetch(digest) {
                Ok(bytes) => return Ok(bytes),
                Err(e @ FetchError::NotFound(_)) => {
                    last_not_found = Some(e);
                }
                Err(other) => return Err(other),
            }
        }
        Err(last_not_found.unwrap_or_else(|| {
            FetchError::NotFound(format!(
                "no sources configured to resolve {}",
                digest.to_string_form()
            ))
        }))
    }
}
