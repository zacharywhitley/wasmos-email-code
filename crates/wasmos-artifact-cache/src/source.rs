//! The [`ArtifactSource`] trait, the [`WritableSource`] extension for
//! caches that accept writes, and a fallback [`Composed`] chain.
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

/// An [`ArtifactSource`] that additionally accepts writes.
///
/// [`Composed`] distinguishes two kinds of source: read-only
/// fallback sources (`HttpSource`, an OCI registry client, an
/// in-process embedded blob table) and writable caches (`FsCache`,
/// `MemoryCache`). A writable cache implements this trait so
/// `Composed` can **populate it backwards** on a downstream hit —
/// turning a cold cache warm without any orchestration at the caller
/// layer.
///
/// Implementations MUST verify `content` hashes to `digest` before
/// storing. The two in-crate caches do this via
/// [`Digest::verify`](crate::Digest::verify); external implementors
/// should do the same.
pub trait WritableSource: ArtifactSource {
    /// Store `content` under `digest`. Overwrites any prior entry.
    ///
    /// # Errors
    ///
    /// - [`FetchError::InvalidArgument`] if `content` does not hash
    ///   to `digest`.
    /// - [`FetchError::Internal`] on storage failures (disk, lock
    ///   poisoning, out of space, etc.).
    fn put(&self, digest: &Digest, content: &[u8]) -> Result<(), FetchError>;
}

/// Fallback chain of sources with populate-backwards on hit.
///
/// Two ordered layers:
///
/// - **Caches** — writable sources consulted first. On a downstream
///   hit, every cache that reported `NotFound` is populated with the
///   returned bytes. Register with [`Self::with_cache`].
/// - **Fallback sources** — read-only sources consulted after every
///   cache misses. Register with [`Self::with_source`].
///
/// A [`FetchError::NotFound`] from any source is treated as
/// "next source, please"; any other error (notably
/// [`FetchError::InvalidArgument`] — a digest mismatch) is fatal for
/// the whole chain.
///
/// Rationale for the fatal-error rule: an `InvalidArgument` or an
/// `Internal` from a source is a signal something is wrong upstream
/// — quietly falling back could mask a compromised cache. Callers
/// who want retry-with-backoff on `Internal` should compose that at
/// their own layer.
///
/// Rationale for populate-backwards: a `Composed(FsCache,
/// HttpSource)` that never wrote to the fs cache would treat every
/// boot as cold. Populating on hit is the difference between "cache
/// is warm after first run" and "cache warms only via external
/// tooling." Cache-write failures are logged and swallowed — a full
/// disk should degrade to network-only, not to a hard boot failure.
pub struct Composed {
    caches: Vec<Box<dyn WritableSource + Send + Sync>>,
    sources: Vec<Box<dyn ArtifactSource + Send + Sync>>,
}

impl Composed {
    #[must_use]
    pub fn new() -> Self {
        Self {
            caches: Vec::new(),
            sources: Vec::new(),
        }
    }

    /// Append a writable cache. Consulted before every fallback
    /// source; populated when a fallback source hits.
    #[must_use]
    pub fn with_cache(mut self, cache: Box<dyn WritableSource + Send + Sync>) -> Self {
        self.caches.push(cache);
        self
    }

    /// Append a read-only fallback source. Consulted after every
    /// cache reports `NotFound`.
    #[must_use]
    pub fn with_source(mut self, source: Box<dyn ArtifactSource + Send + Sync>) -> Self {
        self.sources.push(source);
        self
    }

    /// **Deprecated:** prefer [`Self::with_source`] (or
    /// [`Self::with_cache`] for a writable cache). Kept so existing
    /// callers of `Composed::new().with(...)` still compile.
    /// Delegates to [`Self::with_source`] — the appended entry is
    /// read-only and will not be populated on downstream hits.
    #[must_use]
    pub fn with(self, source: Box<dyn ArtifactSource + Send + Sync>) -> Self {
        self.with_source(source)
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

        // Caches first. If any cache returns Ok, we're done — no
        // downstream hit, no populate.
        for cache in &self.caches {
            match cache.fetch(digest) {
                Ok(bytes) => return Ok(bytes),
                Err(e @ FetchError::NotFound(_)) => {
                    last_not_found = Some(e);
                }
                Err(other) => return Err(other),
            }
        }

        // Fallback sources. On the first Ok, populate every cache —
        // reaching this loop means every cache reported NotFound, so
        // every cache is a populate candidate. Populate failures are
        // non-fatal: log and continue so a full disk (or a poisoned
        // memory-cache lock) degrades to network-only rather than
        // aborting the fetch.
        for source in &self.sources {
            match source.fetch(digest) {
                Ok(bytes) => {
                    for cache in &self.caches {
                        if let Err(e) = cache.put(digest, &bytes) {
                            eprintln!(
                                "wasmos-artifact-cache: cache populate failed for {}: {e}",
                                digest.to_string_form(),
                            );
                        }
                    }
                    return Ok(bytes);
                }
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
