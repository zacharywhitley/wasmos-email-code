//! §32 Per-adapter LazyArtifact wire.
//!
//! `cognition_llm::lazy_artifact` ships the [`LazyArtifact`]
//! trait every source implements (in-memory / mmap / OPFS /
//! HTTP-range). This module ships the *consumer* side — the
//! trait a Backend implements to accept a `&dyn LazyArtifact`
//! at load time — plus small helpers for the common "read the
//! whole model into memory" and "read range-by-range while
//! streaming tensors" patterns.
//!
//! Concrete adapters
//! (`cognition-{ggml,tvm,ort,remote}-llm-adapter`) implement
//! [`LazyBackendLoad`] on their engine + delegate their
//! previous byte-slice API to a small `EagerArtifact` wrapper.

use crate::lazy_artifact::{LazyArtifact, LazyArtifactError};

/// A Backend that accepts a lazy artifact at load time.
///
/// The trait is deliberately narrow — one method — so adapters
/// with wildly different loading disciplines (ggml mmap'd
/// GGUF, ort onnx protobuf parse, remote registry query) all
/// fit under one shape.
pub trait LazyBackendLoad {
    /// Concrete session/model handle the backend hands back on
    /// success.
    type Model;
    /// Backend-specific error the load may raise.
    type Error;

    /// Load a model from the given lazy artifact. The backend
    /// may call `artifact.read_range` any number of times
    /// during load; when the backend needs the whole model
    /// (small enough to fit in memory), it delegates through
    /// [`read_all_to_vec`].
    fn load_lazy(&self, artifact: &dyn LazyArtifact) -> Result<Self::Model, Self::Error>;
}

/// Load helper — read the entire artifact into a `Vec<u8>` via
/// a chunked stream of `read_range` calls. Used by backends
/// that don't natively stream (ort ONNX parse, ggml on
/// non-mmap targets).
///
/// `chunk_bytes` picks the read granularity. Reasonable values:
/// 1 MB for local, 4-16 MB for network-backed sources.
pub fn read_all_to_vec(
    artifact: &dyn LazyArtifact,
    chunk_bytes: usize,
) -> Result<Vec<u8>, LazyArtifactError> {
    let total = artifact.len();
    let mut out = Vec::with_capacity(total as usize);
    let mut offset = 0u64;
    let chunk = chunk_bytes.max(1) as u64;
    while offset < total {
        let take = chunk.min(total - offset);
        let slice = artifact.read_range(offset, take)?;
        out.extend_from_slice(&slice);
        offset += take;
    }
    Ok(out)
}

/// Load helper — invoke `visit(range, bytes)` for each chunk of
/// the artifact in order. Useful for backends that hash the
/// artifact while streaming (integrity check) or index tensor
/// offsets on the fly.
pub fn stream_ranges<F>(
    artifact: &dyn LazyArtifact,
    chunk_bytes: usize,
    mut visit: F,
) -> Result<(), LazyArtifactError>
where
    F: FnMut(u64, &[u8]) -> Result<(), LazyArtifactError>,
{
    let total = artifact.len();
    let mut offset = 0u64;
    let chunk = chunk_bytes.max(1) as u64;
    while offset < total {
        let take = chunk.min(total - offset);
        let slice = artifact.read_range(offset, take)?;
        visit(offset, &slice)?;
        offset += take;
    }
    Ok(())
}

/// Category of a caller-observed backend load failure. The
/// concrete `LazyBackendLoad::Error` maps into these so the
/// planner + retry policy switch off a stable vocabulary
/// regardless of which backend produced the error.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LazyLoadFailure {
    /// The artifact bytes are missing at the source (404, file
    /// not found, deleted from cache).
    ArtifactMissing,
    /// A `read_range` returned the wrong number of bytes or
    /// went past the reported length.
    RangeCorrupt,
    /// The backend parsed the bytes and rejected them —
    /// wrong format, bad header, unsupported version.
    UnsupportedFormat,
    /// The backend loaded the format but the identity digest
    /// didn't match the artifact's declared digest.
    IntegrityMismatch,
    /// Everything looked fine, but the backend ran out of
    /// memory / disk / device budget before finishing.
    ResourceExhausted,
    /// Something else went wrong — string is the backend's own
    /// message.
    Other(String),
}

impl std::fmt::Display for LazyLoadFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ArtifactMissing => write!(f, "artifact missing at source"),
            Self::RangeCorrupt => write!(f, "artifact range read corrupt"),
            Self::UnsupportedFormat => write!(f, "artifact format unsupported"),
            Self::IntegrityMismatch => write!(f, "artifact integrity mismatch"),
            Self::ResourceExhausted => write!(f, "resources exhausted while loading"),
            Self::Other(m) => write!(f, "{m}"),
        }
    }
}

impl std::error::Error for LazyLoadFailure {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lazy_artifact::InMemoryArtifact;

    #[test]
    fn read_all_matches_len() {
        let a = InMemoryArtifact::new((0..255u8).collect(), "test");
        let got = read_all_to_vec(&a, 32).unwrap();
        assert_eq!(got.len(), 255);
        assert_eq!(got[0], 0);
        assert_eq!(got[254], 254);
    }

    #[test]
    fn read_all_with_tiny_chunk() {
        let a = InMemoryArtifact::new(vec![7; 100], "test");
        let got = read_all_to_vec(&a, 1).unwrap();
        assert_eq!(got.len(), 100);
        assert!(got.iter().all(|b| *b == 7));
    }

    #[test]
    fn stream_ranges_visits_every_chunk() {
        let a = InMemoryArtifact::new(vec![1, 2, 3, 4, 5, 6, 7, 8, 9, 10], "test");
        let mut visits: Vec<(u64, Vec<u8>)> = Vec::new();
        stream_ranges(&a, 3, |off, buf| {
            visits.push((off, buf.to_vec()));
            Ok(())
        })
        .unwrap();
        assert_eq!(visits.len(), 4);
        assert_eq!(visits[0].0, 0);
        assert_eq!(visits[0].1, vec![1, 2, 3]);
        assert_eq!(visits[1].0, 3);
        assert_eq!(visits[3].1, vec![10]);
    }

    #[test]
    fn stream_ranges_zero_chunk_treated_as_one() {
        let a = InMemoryArtifact::new(vec![42, 42, 42], "test");
        let mut count = 0;
        stream_ranges(&a, 0, |_, _| {
            count += 1;
            Ok(())
        })
        .unwrap();
        assert_eq!(count, 3);
    }

    #[test]
    fn failure_display() {
        assert_eq!(
            format!("{}", LazyLoadFailure::ArtifactMissing),
            "artifact missing at source"
        );
        assert_eq!(
            format!("{}", LazyLoadFailure::Other("weird".into())),
            "weird"
        );
    }

    #[test]
    fn failure_impls_error() {
        let f = LazyLoadFailure::RangeCorrupt;
        let _: &dyn std::error::Error = &f;
    }

    /// Sanity that a stub-Backend can be plumbed through
    /// [`LazyBackendLoad`]; nothing here calls a real engine.
    #[test]
    fn stub_backend_loads_via_helper() {
        struct StubBackend;
        impl LazyBackendLoad for StubBackend {
            type Model = usize;
            type Error = LazyLoadFailure;
            fn load_lazy(&self, artifact: &dyn LazyArtifact) -> Result<usize, LazyLoadFailure> {
                let bytes = read_all_to_vec(artifact, 8)
                    .map_err(|_| LazyLoadFailure::RangeCorrupt)?;
                Ok(bytes.len())
            }
        }
        let a = InMemoryArtifact::new(vec![0; 33], "test");
        let n = StubBackend.load_lazy(&a).unwrap();
        assert_eq!(n, 33);
    }
}
