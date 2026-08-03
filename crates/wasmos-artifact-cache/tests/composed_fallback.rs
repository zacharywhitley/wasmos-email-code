//! Integration test for the [`Composed`] fallback chain.
//!
//! Confirms the ADR-0017 rule that `NotFound` falls through to the
//! next source but any other error is fatal for the chain — a
//! silent fallback on `InvalidArgument` would mask a compromised
//! cache.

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
    assert!(matches!(composed.fetch(&digest), Err(FetchError::NotFound(_))));
}
