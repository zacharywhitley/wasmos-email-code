//! S2 — Artifact resolver: source → bytes → digest verification.
//!
//! Invariants:
//!   - Source is a retrieval hint
//!   - Digest is identity
//!   - Resolver never trusts transport metadata
//!   - Resolved bytes are admitted only after digest verification
//!
//! Pipeline:
//!   ArtifactRef.sources[] → try each source → fetch bytes
//!     → compute digest of fetched bytes → compare to ref.digest
//!     → admit on match, reject on mismatch
//!
//! Failure classification:
//!   - SourceUnreachable: transport could not connect
//!   - SourceNotFound: transport connected but artifact missing
//!   - DigestMismatch: bytes fetched but hash does not match
//!   - NoSources: artifact ref has no sources to try
//!   - AllSourcesFailed: every source attempted, all failed

use super::artifact_ref::*;

// ================================================================
// Resolve result
// ================================================================

/// Successfully resolved artifact.
#[derive(Debug, Clone)]
pub struct ResolvedArtifact {
    /// The bytes (or simulated byte length for testing).
    pub data: Vec<u8>,
    /// The source that succeeded.
    pub source: ArtifactSource,
    /// Computed digest of the fetched bytes.
    pub computed_digest: String,
    /// Number of sources attempted before success.
    pub attempts: usize,
}

/// Why resolution failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolveError {
    /// No sources listed in the artifact ref.
    NoSources,
    /// All sources were tried and failed.
    AllSourcesFailed {
        /// Per-source failure details.
        failures: Vec<SourceFailure>,
    },
    /// Bytes were fetched but digest did not match.
    DigestMismatch {
        expected: String,
        computed: String,
        source: ArtifactSource,
    },
    /// Size mismatch (fetched size != declared size).
    SizeMismatch {
        expected: u64,
        actual: u64,
        source: ArtifactSource,
    },
}

impl ResolveError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::NoSources => "no_sources",
            Self::AllSourcesFailed { .. } => "all_sources_failed",
            Self::DigestMismatch { .. } => "digest_mismatch",
            Self::SizeMismatch { .. } => "size_mismatch",
        }
    }
}

/// Why a single source failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceFailure {
    pub source: ArtifactSource,
    pub kind: SourceFailureKind,
    pub detail: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceFailureKind {
    /// Transport could not connect.
    Unreachable,
    /// Transport connected but artifact not found.
    NotFound,
    /// Transport error during fetch.
    TransportError,
}

// ================================================================
// Resolver
// ================================================================

/// Resolve an artifact ref to bytes with digest verification.
///
/// The `fetcher` function simulates transport: given a source,
/// it returns Ok(bytes) or Err(failure). In production this would
/// be async with real HTTP/S3/filesystem calls.
///
/// The resolver:
///   1. Tries each source in order
///   2. On first successful fetch, verifies size
///   3. Computes digest of fetched bytes
///   4. Admits only if digest matches ref.digest
///   5. Returns on first verified match or exhausts all sources
pub fn resolve<F>(
    artifact: &ArtifactRef,
    fetcher: F,
) -> Result<ResolvedArtifact, ResolveError>
where
    F: Fn(&ArtifactSource) -> Result<Vec<u8>, SourceFailure>,
{
    if artifact.sources.is_empty() {
        return Err(ResolveError::NoSources);
    }

    let mut failures = Vec::new();

    for (i, source) in artifact.sources.iter().enumerate() {
        match fetcher(source) {
            Err(failure) => {
                failures.push(failure);
                continue;
            }
            Ok(data) => {
                // Size check (never trust transport metadata)
                if data.len() as u64 != artifact.size {
                    return Err(ResolveError::SizeMismatch {
                        expected: artifact.size,
                        actual: data.len() as u64,
                        source: source.clone(),
                    });
                }

                // Digest verification (the core invariant)
                let computed = compute_digest(&data, artifact.algorithm());
                if computed != artifact.digest {
                    return Err(ResolveError::DigestMismatch {
                        expected: artifact.digest.clone(),
                        computed,
                        source: source.clone(),
                    });
                }

                // Admitted
                return Ok(ResolvedArtifact {
                    data,
                    source: source.clone(),
                    computed_digest: artifact.digest.clone(),
                    attempts: i + 1,
                });
            }
        }
    }

    Err(ResolveError::AllSourcesFailed { failures })
}

/// Verify bytes against a digest without resolving from a source.
///
/// Used when bytes are already in hand (e.g., from local cache)
/// and you need to verify before admission.
pub fn verify_bytes(data: &[u8], expected_digest: &str) -> VerifyResult {
    let algo = if expected_digest.starts_with("blake3:") {
        Some(DigestAlgorithm::Blake3)
    } else if expected_digest.starts_with("sha256:") {
        Some(DigestAlgorithm::Sha256)
    } else {
        None
    };

    let computed = compute_digest(data, algo);

    VerifyResult {
        valid: computed == expected_digest,
        expected: expected_digest.into(),
        computed,
    }
}

#[derive(Debug, Clone)]
pub struct VerifyResult {
    pub valid: bool,
    pub expected: String,
    pub computed: String,
}

// ================================================================
// Digest computation
// ================================================================

/// Compute the digest of data using the specified algorithm.
fn compute_digest(data: &[u8], algorithm: Option<DigestAlgorithm>) -> String {
    match algorithm.unwrap_or(DigestAlgorithm::Blake3) {
        DigestAlgorithm::Blake3 => {
            let hash = blake3::hash(data);
            format!("blake3:{}", hash.to_hex())
        }
        DigestAlgorithm::Sha256 => {
            use sha2::Digest;
            let result = sha2::Sha256::digest(data);
            format!("sha256:{}", hex::encode(result))
        }
    }
}

/// Compute blake3 digest of arbitrary data (public helper).
pub fn blake3_digest(data: &[u8]) -> String {
    let hash = blake3::hash(data);
    format!("blake3:{}", hash.to_hex())
}

/// Compute sha256 digest of arbitrary data (public helper).
pub fn sha256_digest(data: &[u8]) -> String {
    use sha2::Digest;
    let result = sha2::Sha256::digest(data);
    format!("sha256:{}", hex::encode(result))
}

// ================================================================
// Resolve proof
// ================================================================

/// Proof artifact for a resolve operation.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ResolveProof {
    pub operation: String,
    pub expected_digest: String,
    pub computed_digest: String,
    pub verified: bool,
    pub source_uri: String,
    pub source_kind: String,
    pub size: u64,
    pub attempts: usize,
}

/// Build a resolve proof from a successful resolution.
pub fn resolve_proof(artifact: &ArtifactRef, resolved: &ResolvedArtifact) -> ResolveProof {
    ResolveProof {
        operation: "resolve".into(),
        expected_digest: artifact.digest.clone(),
        computed_digest: resolved.computed_digest.clone(),
        verified: true,
        source_uri: resolved.source.uri.clone(),
        source_kind: resolved.source.kind.scheme().into(),
        size: artifact.size,
        attempts: resolved.attempts,
    }
}

// ================================================================
// Tests
// ================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn test_data() -> Vec<u8> {
        b"hello wasmmachine".to_vec()
    }

    fn test_artifact(data: &[u8]) -> ArtifactRef {
        let digest = blake3_digest(data);
        let mut r = ArtifactRef {
            digest,
            size: data.len() as u64,
            media_type: MEDIA_WASM_COMPONENT.into(),
            sources: Vec::new(),
        };
        r.add_source(SourceKind::Local, "local:/tmp/test-blob");
        r.add_source(SourceKind::S3, "s3://bucket/test-blob");
        r
    }

    fn ok_fetcher(data: Vec<u8>) -> impl Fn(&ArtifactSource) -> Result<Vec<u8>, SourceFailure> {
        move |_source| Ok(data.clone())
    }

    fn fail_fetcher(kind: SourceFailureKind) -> impl Fn(&ArtifactSource) -> Result<Vec<u8>, SourceFailure> {
        move |source| Err(SourceFailure {
            source: source.clone(),
            kind,
            detail: "simulated failure".into(),
        })
    }

    // ---- Core: digest verification ----

    #[test]
    fn resolve_succeeds_with_matching_digest() {
        let data = test_data();
        let artifact = test_artifact(&data);
        let result = resolve(&artifact, ok_fetcher(data)).unwrap();

        assert_eq!(result.computed_digest, artifact.digest);
        assert_eq!(result.attempts, 1);
        assert_eq!(result.source.kind, SourceKind::Local);
    }

    #[test]
    fn resolve_rejects_mismatched_digest() {
        let data = test_data();
        let mut artifact = test_artifact(&data);
        // Tamper with expected digest
        artifact.digest = "blake3:0000000000000000000000000000000000000000000000000000000000000000".into();

        let err = resolve(&artifact, ok_fetcher(data)).unwrap_err();
        match err {
            ResolveError::DigestMismatch { expected, computed, .. } => {
                assert_eq!(expected, artifact.digest);
                assert_ne!(computed, expected);
            }
            other => panic!("expected DigestMismatch, got {:?}", other),
        }
    }

    #[test]
    fn resolve_rejects_size_mismatch() {
        let data = test_data();
        let mut artifact = test_artifact(&data);
        artifact.size = 999; // wrong size

        let err = resolve(&artifact, ok_fetcher(data)).unwrap_err();
        assert_eq!(err.code(), "size_mismatch");
    }

    // ---- Source fallback ----

    #[test]
    fn resolve_falls_back_to_second_source() {
        let data = test_data();
        let artifact = test_artifact(&data);
        let data_clone = data.clone();

        let result = resolve(&artifact, |source| {
            if source.kind == SourceKind::Local {
                Err(SourceFailure {
                    source: source.clone(),
                    kind: SourceFailureKind::Unreachable,
                    detail: "disk not mounted".into(),
                })
            } else {
                Ok(data_clone.clone())
            }
        }).unwrap();

        assert_eq!(result.attempts, 2);
        assert_eq!(result.source.kind, SourceKind::S3);
    }

    #[test]
    fn resolve_fails_when_all_sources_fail() {
        let data = test_data();
        let artifact = test_artifact(&data);

        let err = resolve(&artifact, fail_fetcher(SourceFailureKind::Unreachable)).unwrap_err();
        match err {
            ResolveError::AllSourcesFailed { failures } => {
                assert_eq!(failures.len(), 2); // local + s3
                assert_eq!(failures[0].kind, SourceFailureKind::Unreachable);
            }
            other => panic!("expected AllSourcesFailed, got {:?}", other),
        }
    }

    #[test]
    fn resolve_fails_with_no_sources() {
        let data = test_data();
        let mut artifact = test_artifact(&data);
        artifact.sources.clear();

        let err = resolve(&artifact, ok_fetcher(data)).unwrap_err();
        assert_eq!(err.code(), "no_sources");
    }

    // ---- Verify bytes directly ----

    #[test]
    fn verify_bytes_valid() {
        let data = test_data();
        let digest = blake3_digest(&data);
        let result = verify_bytes(&data, &digest);
        assert!(result.valid);
        assert_eq!(result.expected, result.computed);
    }

    #[test]
    fn verify_bytes_invalid() {
        let data = test_data();
        let result = verify_bytes(&data, "blake3:0000000000000000000000000000000000000000000000000000000000000000");
        assert!(!result.valid);
        assert_ne!(result.expected, result.computed);
    }

    #[test]
    fn verify_bytes_sha256() {
        let data = test_data();
        let digest = sha256_digest(&data);
        let result = verify_bytes(&data, &digest);
        assert!(result.valid);
    }

    // ---- Digest computation ----

    #[test]
    fn blake3_deterministic() {
        let data = test_data();
        assert_eq!(blake3_digest(&data), blake3_digest(&data));
    }

    #[test]
    fn sha256_deterministic() {
        let data = test_data();
        assert_eq!(sha256_digest(&data), sha256_digest(&data));
    }

    #[test]
    fn different_data_different_digest() {
        assert_ne!(blake3_digest(b"aaa"), blake3_digest(b"bbb"));
        assert_ne!(sha256_digest(b"aaa"), sha256_digest(b"bbb"));
    }

    #[test]
    fn digest_format_correct() {
        let d = blake3_digest(b"test");
        assert!(d.starts_with("blake3:"));
        assert_eq!(d.len(), 7 + 64); // "blake3:" + 64 hex

        let d = sha256_digest(b"test");
        assert!(d.starts_with("sha256:"));
        assert_eq!(d.len(), 7 + 64);
    }

    // ---- Resolve proof ----

    #[test]
    fn resolve_proof_captures_details() {
        let data = test_data();
        let artifact = test_artifact(&data);
        let resolved = resolve(&artifact, ok_fetcher(data)).unwrap();
        let proof = resolve_proof(&artifact, &resolved);

        assert_eq!(proof.operation, "resolve");
        assert!(proof.verified);
        assert_eq!(proof.expected_digest, artifact.digest);
        assert_eq!(proof.computed_digest, artifact.digest);
        assert_eq!(proof.size, artifact.size);
        assert_eq!(proof.attempts, 1);
        assert_eq!(proof.source_kind, "local");
    }

    #[test]
    fn resolve_proof_json_roundtrip() {
        let data = test_data();
        let artifact = test_artifact(&data);
        let resolved = resolve(&artifact, ok_fetcher(data)).unwrap();
        let proof = resolve_proof(&artifact, &resolved);

        let json = serde_json::to_string_pretty(&proof).unwrap();
        let parsed: ResolveProof = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.expected_digest, proof.expected_digest);
        assert!(parsed.verified);
    }

    // ---- Never trust transport ----

    #[test]
    fn transport_returning_wrong_content_rejected() {
        let data = test_data();
        let artifact = test_artifact(&data);

        // Transport returns different content of same size
        let mut bad_data = data.clone();
        bad_data[0] = b'X'; // tamper

        let err = resolve(&artifact, ok_fetcher(bad_data)).unwrap_err();
        assert_eq!(err.code(), "digest_mismatch");
    }

    #[test]
    fn transport_returning_extra_bytes_rejected() {
        let data = test_data();
        let artifact = test_artifact(&data);

        let mut oversized = data.clone();
        oversized.push(0xFF);

        let err = resolve(&artifact, ok_fetcher(oversized)).unwrap_err();
        assert_eq!(err.code(), "size_mismatch");
    }

    #[test]
    fn transport_returning_truncated_bytes_rejected() {
        let data = test_data();
        let artifact = test_artifact(&data);

        let truncated = data[..data.len() - 1].to_vec();

        let err = resolve(&artifact, ok_fetcher(truncated)).unwrap_err();
        assert_eq!(err.code(), "size_mismatch");
    }

    // ---- Failure classification ----

    #[test]
    fn failure_kinds_classified() {
        assert_eq!(ResolveError::NoSources.code(), "no_sources");
        assert_eq!(ResolveError::AllSourcesFailed { failures: vec![] }.code(), "all_sources_failed");
        assert_eq!(ResolveError::DigestMismatch {
            expected: String::new(),
            computed: String::new(),
            source: ArtifactSource { uri: String::new(), kind: SourceKind::Local },
        }.code(), "digest_mismatch");
    }

    #[test]
    fn source_failure_kinds_distinct() {
        let kinds = [
            SourceFailureKind::Unreachable,
            SourceFailureKind::NotFound,
            SourceFailureKind::TransportError,
        ];
        for (i, a) in kinds.iter().enumerate() {
            for (j, b) in kinds.iter().enumerate() {
                if i == j {
                    assert_eq!(a, b);
                } else {
                    assert_ne!(a, b);
                }
            }
        }
    }
}
