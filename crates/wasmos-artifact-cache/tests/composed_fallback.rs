//! Integration test for the [`Composed`] fallback chain.
//!
//! Confirms:
//!
//! - `NotFound` falls through to the next source but any other error
//!   (notably `InvalidArgument`) is fatal for the chain — a silent
//!   fallback on `InvalidArgument` would mask a compromised cache.
//! - A downstream (source-layer) hit **populates** every writable
//!   cache registered with `.with_cache()` — the papercut that made
//!   `delivery-boot`'s cache never warm on network hits.
//! - The legacy `.with()` API still funnels into read-only source
//!   position (no populate).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tempfile::TempDir;
use wasmos_artifact_cache::{ArtifactSource, Composed, Digest, FetchError, FsCache, MemoryCache};

#[test]
fn fs_miss_falls_through_to_memory() {
    let dir = TempDir::new().unwrap();
    let fs = FsCache::open(dir.path()).unwrap();
    let mem = MemoryCache::new();
    let content = b"lives only in memory".to_vec();
    let digest = Digest::blake3_of(&content);
    mem.put(&digest, content.clone()).unwrap();

    let composed = Composed::new().with(Box::new(fs)).with(Box::new(mem));
    assert_eq!(composed.fetch(&digest).unwrap(), content);
}

#[test]
fn invalid_argument_is_fatal_for_chain() {
    // First source returns InvalidArgument (simulated by a poisoned
    // memory cache — we put mismatched content by bypassing verify).
    // Second source has the correct content. The chain MUST NOT
    // silently fall through; it MUST return the first error.

    struct AlwaysInvalid;
    impl ArtifactSource for AlwaysInvalid {
        fn fetch(&self, _digest: &Digest) -> Result<Vec<u8>, FetchError> {
            Err(FetchError::InvalidArgument("simulated tamper".into()))
        }
    }

    let mem = MemoryCache::new();
    let content = b"the good copy".to_vec();
    let digest = Digest::blake3_of(&content);
    mem.put(&digest, content).unwrap();

    let composed = Composed::new()
        .with(Box::new(AlwaysInvalid))
        .with(Box::new(mem));

    assert!(matches!(
        composed.fetch(&digest),
        Err(FetchError::InvalidArgument(_))
    ));
}

#[test]
fn empty_chain_reports_not_found() {
    let composed = Composed::new();
    let digest = Digest::blake3_of(b"anything");
    assert!(matches!(
        composed.fetch(&digest),
        Err(FetchError::NotFound(_))
    ));
}

/// The load-bearing test for the populate-backwards feature: a
/// downstream (HTTP-shaped) hit warms the fs cache and a second
/// fetch is served directly from the cache with no further calls to
/// the downstream source.
#[test]
fn source_hit_populates_writable_cache() {
    /// A stand-in for `HttpSource` that counts calls and returns
    /// canned bytes. The counter is shared via `Arc` so the test
    /// can observe it after the source has been moved into
    /// `Composed`.
    struct CountingSource {
        content: Vec<u8>,
        calls: Arc<AtomicUsize>,
    }

    impl ArtifactSource for CountingSource {
        fn fetch(&self, digest: &Digest) -> Result<Vec<u8>, FetchError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let expected = Digest::blake3_of(&self.content);
            if digest.to_string_form() != expected.to_string_form() {
                return Err(FetchError::NotFound(digest.to_string_form()));
            }
            Ok(self.content.clone())
        }
    }

    let dir = TempDir::new().unwrap();
    let fs = FsCache::open(dir.path()).unwrap();
    let content = b"the artifact bytes served by the fake origin".to_vec();
    let digest = Digest::blake3_of(&content);
    let calls = Arc::new(AtomicUsize::new(0));
    let http = CountingSource {
        content: content.clone(),
        calls: Arc::clone(&calls),
    };

    // Prove the fs cache is cold to start.
    assert!(matches!(fs.fetch(&digest), Err(FetchError::NotFound(_))));

    let composed = Composed::new()
        .with_cache(Box::new(fs))
        .with_source(Box::new(http));

    // First fetch: cache miss, network hit, cache populated.
    let got = composed.fetch(&digest).unwrap();
    assert_eq!(got, content);
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    // Reopen the fs cache from the same directory — proves the
    // write was durable, not merely captured by a live in-memory
    // handle.
    let fs_reopened = FsCache::open(dir.path()).unwrap();
    let cached = fs_reopened.fetch(&digest).unwrap();
    assert_eq!(cached, content);

    // Second fetch through the composed chain: served entirely from
    // the fs cache, the network source is never touched again.
    let got_again = composed.fetch(&digest).unwrap();
    assert_eq!(got_again, content);
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "warm cache must not re-consult the fallback source",
    );
}

/// Populate-backwards must not swallow security failures: if a
/// registered cache reports `InvalidArgument` on read, the chain
/// must abort — otherwise a poisoned local cache would be silently
/// bypassed by the network.
#[test]
fn cache_invalid_argument_still_fatal() {
    struct PoisonedCache;
    impl ArtifactSource for PoisonedCache {
        fn fetch(&self, _digest: &Digest) -> Result<Vec<u8>, FetchError> {
            Err(FetchError::InvalidArgument("tampered on-disk bytes".into()))
        }
    }
    impl wasmos_artifact_cache::WritableSource for PoisonedCache {
        fn put(&self, _digest: &Digest, _content: &[u8]) -> Result<(), FetchError> {
            Ok(())
        }
    }

    let mem = MemoryCache::new();
    let content = b"the good copy".to_vec();
    let digest = Digest::blake3_of(&content);
    mem.put(&digest, content).unwrap();

    let composed = Composed::new()
        .with_cache(Box::new(PoisonedCache))
        .with_source(Box::new(mem));

    assert!(matches!(
        composed.fetch(&digest),
        Err(FetchError::InvalidArgument(_)),
    ));
}

/// A cache-put failure on populate is non-fatal: the caller still
/// gets the bytes, only a warning is logged.
#[test]
fn populate_failure_is_non_fatal() {
    struct AlwaysFailPut;
    impl ArtifactSource for AlwaysFailPut {
        fn fetch(&self, digest: &Digest) -> Result<Vec<u8>, FetchError> {
            Err(FetchError::NotFound(digest.to_string_form()))
        }
    }
    impl wasmos_artifact_cache::WritableSource for AlwaysFailPut {
        fn put(&self, _digest: &Digest, _content: &[u8]) -> Result<(), FetchError> {
            Err(FetchError::Internal("simulated disk full".into()))
        }
    }

    struct CannedSource(Vec<u8>);
    impl ArtifactSource for CannedSource {
        fn fetch(&self, _digest: &Digest) -> Result<Vec<u8>, FetchError> {
            Ok(self.0.clone())
        }
    }

    let content = b"served despite the cache write failing".to_vec();
    let digest = Digest::blake3_of(&content);
    let composed = Composed::new()
        .with_cache(Box::new(AlwaysFailPut))
        .with_source(Box::new(CannedSource(content.clone())));

    let got = composed
        .fetch(&digest)
        .expect("populate error must not fail the fetch");
    assert_eq!(got, content);
}
