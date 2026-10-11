//! `XetStoreResolver` — a [`cognition_llm::Resolver`] that
//! materializes a [`cognition_llm::ModelRef`] against
//! xet-wasm's content-addressed [`cognition_store::LocalStore`].
//!
//! # Purpose
//!
//! `cognition_llm::Registry` composes an [`LlmEngine`] with a
//! `Resolver` so `registry.load(&model_ref, &opts)` "just
//! works" — the ModelRef gets turned into artifact bytes and
//! handed to `engine.load`. This crate is the concrete resolver
//! that plugs xet-wasm's local CAS into that seam.
//!
//! # TRI format
//!
//! The `ModelRef.tri` is expected to end with a digest suffix
//! `@<algo>:<hex>`, e.g.
//!
//! ```text
//! tg:model/qwen/qwen3-4b@sha256:0f5d3e1c...
//! ```
//!
//! [`parse_tri_digest`] extracts the digest and hands it to
//! [`LocalStore::read_all`]. A TRI without the `@<algo>:<hex>`
//! suffix, or a suffix that doesn't parse, surfaces as
//! `EngineError::InvalidInput` — the resolver won't guess.
//!
//! # Async → sync
//!
//! [`cognition_llm::Resolver::resolve`] is sync so it composes
//! cleanly with the (mostly sync) engine adapter path.
//! `LocalStore` is async (tokio::fs). This resolver holds a
//! private `tokio::runtime::Runtime` and `block_on`s the read
//! there, so callers don't need any async plumbing.
//!
//! # Not covered here
//!
//! Manifest expansion, multi-file model layouts, and remote
//! fetch (Xet CAS server, HTTP mirror) are out of scope for
//! Phase 3's initial slice. This resolver targets the
//! single-blob-per-TRI case, which is what today's GGUF /
//! .tflite / .pte artifacts are. Multi-blob support layers
//! on cleanly via a `ManifestResolver` that composes several
//! artifact fetches.

use std::path::PathBuf;
use std::str::FromStr;
use std::sync::Arc;

use cognition_llm::{EngineError, ModelRef, Resolver};
use cognition_model::{Digest, DigestParseError};
use cognition_store::{LocalStore, StoreError};

mod manifest;
pub use manifest::{ManifestFormat, ManifestReader, ManifestReaderError};

/// A [`Resolver`] that reads a `ModelRef`'s bytes out of a
/// xet-wasm [`LocalStore`] by digest.
pub struct XetStoreResolver {
    store: Arc<LocalStore>,
    // Private current-thread runtime for block_on'ing the
    // async store calls. Boxed so the struct is Send + Sync.
    runtime: tokio::runtime::Runtime,
}

impl std::fmt::Debug for XetStoreResolver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("XetStoreResolver")
            .field("store_root", &self.store.root().display().to_string())
            .finish()
    }
}

impl XetStoreResolver {
    /// Open a store at `root` and wrap it in a resolver. The
    /// store is opened synchronously (via a temporary runtime
    /// enter) so construction stays sync; a persistent runtime
    /// is retained for subsequent reads.
    ///
    /// Returns a `ResolverInitError` on either runtime-build
    /// failure or store-open failure — callers get one place
    /// to funnel setup errors.
    pub fn open(root: impl Into<PathBuf>) -> Result<Self, ResolverInitError> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(ResolverInitError::RuntimeBuild)?;
        let store = runtime
            .block_on(LocalStore::open(root))
            .map_err(ResolverInitError::StoreOpen)?;
        Ok(Self {
            store: Arc::new(store),
            runtime,
        })
    }

    /// Wrap an already-open `LocalStore`. Useful when the
    /// caller opened the store in their own async setup path
    /// and wants to reuse it here.
    pub fn from_store(store: LocalStore) -> Result<Self, ResolverInitError> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(ResolverInitError::RuntimeBuild)?;
        Ok(Self {
            store: Arc::new(store),
            runtime,
        })
    }

    pub fn store(&self) -> &LocalStore {
        &self.store
    }

    /// Warm the store by fetching `model_ref` from `source` and
    /// writing the bytes into this resolver's local CAS.
    ///
    /// Composition: `source` is typically an [`HttpResolver`] (or
    /// a [`cognition_llm::FallbackResolver`] that lands on one) —
    /// this method lets a caller run "fetch remote → verify → cache
    /// locally" without wiring the two resolvers manually into a
    /// side-effect loop.
    ///
    /// # Behavior
    ///
    /// - Idempotent: if the store already carries the digest, this
    ///   returns early without invoking `source.resolve`. That's a
    ///   quiet no-op — the cache is already warm.
    /// - Digest-verified: `source`'s bytes are checked against the
    ///   TRI's digest on the `put_bytes` path (via
    ///   [`LocalStore::writer`]'s content-address check). A digest
    ///   mismatch surfaces as [`WarmError::Store`], NOT
    ///   [`WarmError::Fetch`] — the fetch itself succeeded, but
    ///   the bytes didn't hash to the promised digest.
    /// - Requires the TRI to carry an `@algo:hex` suffix — a TRI
    ///   without one cannot be content-addressed, and warming a
    ///   store without a digest would defeat the CAS contract.
    ///
    /// Returns the digest that was warmed so the caller can
    /// checkpoint it (log, metrics, downstream reference).
    pub fn warm_from(
        &self,
        source: &dyn Resolver,
        model_ref: &ModelRef,
    ) -> Result<Digest, WarmError> {
        let digest = parse_tri_digest(&model_ref.tri).map_err(WarmError::TriDigest)?;
        // Fast path: store already has it. `has` returns Err only
        // on filesystem trouble unrelated to absence — surface as
        // Store so the caller knows it wasn't the source's fault.
        let already = self
            .runtime
            .block_on(self.store.has(&digest))
            .map_err(|e| WarmError::Store(e.to_string()))?;
        if already {
            return Ok(digest);
        }
        let bytes = source.resolve(model_ref).map_err(WarmError::Fetch)?;
        self.runtime
            .block_on(self.store.put_bytes(digest.clone(), &bytes))
            .map_err(|e| WarmError::Store(e.to_string()))?;
        Ok(digest)
    }
}

/// Errors from [`XetStoreResolver::warm_from`].
#[derive(Debug, thiserror::Error)]
pub enum WarmError {
    /// The TRI's digest suffix couldn't be parsed. Warming
    /// requires a content-addressable TRI.
    #[error("model ref is not content-addressable: {0}")]
    TriDigest(#[source] TriDigestError),
    /// The `source` resolver refused to produce bytes — typically
    /// `ArtifactNotFound` (remote doesn't have it either) or a
    /// transport-level failure.
    #[error("source fetch failed: {0}")]
    Fetch(#[source] EngineError),
    /// The local store rejected the write. Two causes: filesystem
    /// I/O trouble (permissions, disk full), or a digest mismatch
    /// where the fetched bytes did not hash to the TRI's digest —
    /// the CAS write refuses to accept those.
    #[error("store write failed: {0}")]
    Store(String),
}

impl Resolver for XetStoreResolver {
    fn resolve(&self, model: &ModelRef) -> Result<Vec<u8>, EngineError> {
        let digest = parse_tri_digest(&model.tri).map_err(|e| {
            EngineError::InvalidInput(format!(
                "ModelRef.tri {tri:?} does not carry a parseable digest suffix: {e}",
                tri = model.tri,
            ))
        })?;
        let tri_for_err = model.tri.clone();
        self.runtime.block_on(async move {
            self.store.read_all(&digest).await.map_err(|e| map_store_error(e, tri_for_err))
        })
    }

    fn id(&self) -> &str {
        "xet-store"
    }
}

fn map_store_error(err: StoreError, tri: String) -> EngineError {
    match err {
        StoreError::Io(io_err) => match io_err.kind() {
            // A missing object in the CAS is the canonical
            // "not found" signal — surface as
            // ArtifactNotFound so a fallback resolver can
            // take over.
            std::io::ErrorKind::NotFound => EngineError::ArtifactNotFound(tri),
            _ => EngineError::EngineFailure(format!("store io: {io_err}")),
        },
        StoreError::DigestMismatch { .. } => {
            // §21 contract: integrity failure is TERMINAL.
            // A FallbackResolver will NOT retry — we do not
            // want to silently defeat the digest check.
            EngineError::IntegrityFailure(err.to_string())
        }
        StoreError::SizeMismatch { .. } => {
            EngineError::IntegrityFailure(err.to_string())
        }
        StoreError::RangeOutOfBounds { .. } => {
            EngineError::EngineFailure(err.to_string())
        }
        StoreError::Manifest(m) => {
            EngineError::EngineFailure(format!("manifest: {m}"))
        }
    }
}

/// Errors from [`XetStoreResolver::open`] and
/// [`XetStoreResolver::from_store`].
#[derive(Debug, thiserror::Error)]
pub enum ResolverInitError {
    #[error("failed to build tokio runtime: {0}")]
    RuntimeBuild(#[source] std::io::Error),
    #[error("failed to open store: {0}")]
    StoreOpen(#[source] StoreError),
}

/// Extract a [`Digest`] from a Cognition TRI string.
///
/// Accepted forms:
/// - `tg:model/<vendor>/<name>@sha256:<hex>` (canonical)
/// - Any string ending in `@<algo>:<hex>` — the resolver
///   does not care about the prefix; the digest suffix is
///   what a content-addressed store needs.
///
/// Fails cleanly on any input without an `@<algo>:<hex>`
/// suffix — the resolver refuses to guess how to turn an
/// arbitrary string into a digest.
pub fn parse_tri_digest(tri: &str) -> Result<Digest, TriDigestError> {
    let (_prefix, suffix) = tri.rsplit_once('@').ok_or(TriDigestError::MissingAtSign)?;
    Digest::from_str(suffix).map_err(TriDigestError::Digest)
}

#[derive(Debug, thiserror::Error)]
pub enum TriDigestError {
    #[error("TRI is missing the `@` separator between the logical part and the digest")]
    MissingAtSign,
    #[error("digest suffix failed to parse: {0}")]
    Digest(#[from] DigestParseError),
}

#[cfg(test)]
mod tests {
    use super::*;
    use cognition_model::DigestAlgo;

    fn tri(path: &str, digest: &Digest) -> ModelRef {
        ModelRef {
            tri: format!("{path}@{digest}"),
        }
    }

    #[test]
    fn parse_tri_digest_extracts_sha256_suffix() {
        let d = Digest::sha256_of(b"hello");
        let tri = format!("tg:model/x/y@{d}");
        let parsed = parse_tri_digest(&tri).expect("parse");
        assert_eq!(parsed.algo(), DigestAlgo::Sha256);
        assert_eq!(parsed.bytes(), d.bytes());
    }

    #[test]
    fn parse_tri_digest_rejects_missing_at_sign() {
        let err = parse_tri_digest("tg:model/x/y").unwrap_err();
        assert!(matches!(err, TriDigestError::MissingAtSign));
    }

    #[test]
    fn parse_tri_digest_rejects_bad_digest_suffix() {
        let err = parse_tri_digest("tg:model/x/y@not-a-digest").unwrap_err();
        assert!(matches!(err, TriDigestError::Digest(_)));
    }

    #[test]
    fn open_and_resolve_roundtrips_bytes() {
        let temp = tempfile::TempDir::new().unwrap();
        let resolver = XetStoreResolver::open(temp.path()).expect("open resolver");
        let bytes = b"payload to round-trip".to_vec();
        let digest = Digest::sha256_of(&bytes);

        // Put the object into the store via its own runtime
        // (mirroring how a producer would populate the store).
        let put_runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        put_runtime
            .block_on(resolver.store().put_bytes(digest.clone(), &bytes))
            .expect("put_bytes");

        let out = resolver
            .resolve(&tri("tg:model/local/test", &digest))
            .expect("resolve");
        assert_eq!(out, bytes);
    }

    #[test]
    fn missing_object_surfaces_as_artifact_not_found() {
        let temp = tempfile::TempDir::new().unwrap();
        let resolver = XetStoreResolver::open(temp.path()).unwrap();
        // A digest that hasn't been put — the resolver should
        // return ArtifactNotFound so a FallbackResolver can
        // move on to the next slot.
        let digest = Digest::sha256_of(b"never-stored");
        let err = resolver
            .resolve(&tri("tg:model/local/test", &digest))
            .unwrap_err();
        match err {
            EngineError::ArtifactNotFound(tri) => {
                assert!(tri.starts_with("tg:model/local/test@"));
            }
            other => panic!("expected ArtifactNotFound, got {other:?}"),
        }
    }

    #[test]
    fn bad_tri_surfaces_as_invalid_input() {
        let temp = tempfile::TempDir::new().unwrap();
        let resolver = XetStoreResolver::open(temp.path()).unwrap();
        let err = resolver
            .resolve(&ModelRef {
                tri: "no-at-sign".into(),
            })
            .unwrap_err();
        match err {
            EngineError::InvalidInput(msg) => {
                assert!(msg.contains("digest"), "err must name the problem: {msg}");
            }
            other => panic!("expected InvalidInput, got {other:?}"),
        }
    }

    #[test]
    fn resolver_id_is_stable() {
        let temp = tempfile::TempDir::new().unwrap();
        let resolver = XetStoreResolver::open(temp.path()).unwrap();
        assert_eq!(resolver.id(), "xet-store");
    }

    #[test]
    fn warm_from_populates_store_and_is_idempotent() {
        use cognition_llm::MapResolver;

        let temp = tempfile::TempDir::new().unwrap();
        let resolver = XetStoreResolver::open(temp.path()).unwrap();
        let bytes = b"payload to warm".to_vec();
        let digest = Digest::sha256_of(&bytes);
        let model_ref = tri("tg:model/local/warm", &digest);

        let mut source = MapResolver::new();
        source.insert(model_ref.tri.clone(), bytes.clone());

        // First call: fetches + puts.
        let d1 = resolver.warm_from(&source, &model_ref).unwrap();
        assert_eq!(d1, digest);
        // Store now serves the same bytes directly.
        assert_eq!(resolver.resolve(&model_ref).unwrap(), bytes);

        // Second call: short-circuits, doesn't hit source. Prove
        // this by clearing the source — a fetch would fail, but
        // the fast-path skips.
        let empty_source = MapResolver::new();
        let d2 = resolver.warm_from(&empty_source, &model_ref).unwrap();
        assert_eq!(d2, digest);
    }

    #[test]
    fn warm_from_rejects_tri_without_digest() {
        use cognition_llm::MapResolver;

        let temp = tempfile::TempDir::new().unwrap();
        let resolver = XetStoreResolver::open(temp.path()).unwrap();
        let source = MapResolver::new();
        let err = resolver
            .warm_from(&source, &ModelRef { tri: "no-at-sign".into() })
            .unwrap_err();
        assert!(matches!(err, WarmError::TriDigest(_)));
    }

    #[test]
    fn warm_from_source_miss_surfaces_as_fetch_error() {
        use cognition_llm::MapResolver;

        let temp = tempfile::TempDir::new().unwrap();
        let resolver = XetStoreResolver::open(temp.path()).unwrap();
        let source = MapResolver::new();
        let digest = Digest::sha256_of(b"remote does not have this either");
        let err = resolver
            .warm_from(&source, &tri("tg:model/local/miss", &digest))
            .unwrap_err();
        match err {
            WarmError::Fetch(EngineError::ArtifactNotFound(_)) => {}
            other => panic!("expected Fetch(ArtifactNotFound), got {other:?}"),
        }
    }

    #[test]
    fn warm_from_rejects_wrong_bytes_at_the_store_layer() {
        use cognition_llm::MapResolver;

        let temp = tempfile::TempDir::new().unwrap();
        let resolver = XetStoreResolver::open(temp.path()).unwrap();
        // TRI promises one digest but the source serves different
        // bytes — the CAS write layer must reject, surfacing as
        // WarmError::Store (fetch succeeded; the promise was the
        // lie).
        let claimed_digest = Digest::sha256_of(b"claimed");
        let actual_bytes = b"actual (different)".to_vec();
        let model_ref = tri("tg:model/local/lie", &claimed_digest);
        let mut source = MapResolver::new();
        source.insert(model_ref.tri.clone(), actual_bytes);
        let err = resolver.warm_from(&source, &model_ref).unwrap_err();
        assert!(matches!(err, WarmError::Store(_)));
    }

    #[test]
    fn resolver_composes_with_registry() {
        // End-to-end proof: XetStoreResolver drops into
        // Registry::new alongside any LlmEngine and load()
        // works through the seam. Uses MockEngine because
        // it's the smallest engine that accepts any bytes.
        use cognition_llm::{LoadOptions, MockEngine, Registry};
        use std::sync::Arc;

        let temp = tempfile::TempDir::new().unwrap();
        let resolver = XetStoreResolver::open(temp.path()).unwrap();
        let bytes = b"MOCK_PAYLOAD_BYTES".to_vec();
        let digest = Digest::sha256_of(&bytes);
        let put_runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        put_runtime
            .block_on(resolver.store().put_bytes(digest.clone(), &bytes))
            .unwrap();

        let registry = Registry::new(Arc::new(MockEngine::new()), Arc::new(resolver));
        let model_ref = tri("tg:model/local/mock", &digest);
        let _model = registry
            .load(&model_ref, &LoadOptions::default())
            .expect("registry.load must round-trip through XetStoreResolver + MockEngine");
    }
}
