//! §21 model registry integration — resolve a `ModelRef` to
//! raw artifact bytes without couplng the LLM SPI to a specific
//! content-addressed store.
//!
//! # Why this layer exists
//!
//! `LlmEngine::load(&[u8], &LoadOptions)` takes bytes directly:
//! it's the narrow, testable contract at the engine boundary.
//! Applications rarely have raw bytes in hand — they have a TRI
//! (`tg:model/qwen/qwen3-4b@sha256:…`) and want the runtime to
//! *materialize* that reference against whatever store they've
//! wired up (xet-wasm content-addressed cache, filesystem,
//! HTTP, WasmOS host, …).
//!
//! `Resolver` is the seam. Applications implement it once per
//! store; the [`Registry`] helper composes it with any
//! `LlmEngine` so `registry.load(&model_ref, &opts)` "just
//! works".
//!
//! # AD alignment
//!
//! - AD-1 (§60): the engine trait stays free of store concepts.
//!   Store integration is a *separate seam* consumers opt into.
//! - AD-9: keep integration surfaces minimal — one trait method
//!   (`resolve`), one helper (`Registry::load`), no async runtime
//!   requirement in the base trait (blocking `resolve()` is fine
//!   for the phase-3 sync path; async variants are a follow-on
//!   that lives beside this without breaking it).

use std::sync::Arc;

use crate::error::EngineError;
use crate::types::{LoadOptions, ModelRef};
use crate::EngineModel;
use crate::LlmEngine;

/// Trait for materializing a [`ModelRef`] into artifact bytes.
///
/// Implementations decide *how* to satisfy the reference:
/// - a filesystem resolver reads from a directory keyed by TRI;
/// - a content-addressed resolver splits the TRI's digest and
///   looks it up in a xet-style store;
/// - an HTTP resolver streams from a URL derived from the TRI;
/// - a WasmOS-hosted resolver delegates to a host capability.
///
/// # Return contract
///
/// - `Ok(bytes)` — the full artifact ready for `LlmEngine::load`.
/// - `Err(EngineError::ArtifactNotFound(_))` — the reference does
///   not resolve in this store; callers may try a fallback.
/// - `Err(EngineError::IntegrityFailure(_))` — the reference
///   resolved but the retrieved bytes did not match the digest
///   embedded in the TRI. Callers must NOT retry — this is a
///   hard integrity error.
/// - Other errors surface transport / storage failures without
///   claiming absence.
///
/// # Bounds
///
/// `Send + Sync` so a `Registry` can hold `Arc<dyn Resolver>`
/// across threads. `Debug` for lockfile / diagnostic printing.
pub trait Resolver: Send + Sync + std::fmt::Debug {
    /// Resolve a model reference to its full artifact bytes.
    ///
    /// Blocking. Implementations that need async I/O should
    /// run their own runtime (e.g. `tokio::runtime::Handle::
    /// current().block_on(...)`) rather than force async into
    /// the base seam.
    fn resolve(&self, model: &ModelRef) -> Result<Vec<u8>, EngineError>;

    /// Optional short identifier (for logs / provenance).
    /// Default `"resolver"` — override for distinctive
    /// diagnostics.
    fn id(&self) -> &str {
        "resolver"
    }
}

/// Simplest possible resolver — carries a static byte payload
/// that all `resolve()` calls return regardless of the model
/// reference. Handy for tests and single-artifact deployments.
#[derive(Debug)]
pub struct StaticResolver {
    bytes: Vec<u8>,
}

impl StaticResolver {
    pub fn new(bytes: Vec<u8>) -> Self {
        Self { bytes }
    }
}

impl Resolver for StaticResolver {
    fn resolve(&self, _model: &ModelRef) -> Result<Vec<u8>, EngineError> {
        Ok(self.bytes.clone())
    }

    fn id(&self) -> &str {
        "static"
    }
}

/// A [`Resolver`] backed by a table lookup. Maps `ModelRef.tri`
/// → bytes. Useful when a small fixed set of models is bundled
/// with the binary and there's no live store to talk to.
#[derive(Debug)]
pub struct MapResolver {
    entries: std::collections::HashMap<String, Vec<u8>>,
}

impl MapResolver {
    pub fn new() -> Self {
        Self {
            entries: std::collections::HashMap::new(),
        }
    }

    pub fn insert(&mut self, tri: impl Into<String>, bytes: Vec<u8>) -> &mut Self {
        self.entries.insert(tri.into(), bytes);
        self
    }
}

impl Default for MapResolver {
    fn default() -> Self {
        Self::new()
    }
}

impl Resolver for MapResolver {
    fn resolve(&self, model: &ModelRef) -> Result<Vec<u8>, EngineError> {
        self.entries
            .get(&model.tri)
            .cloned()
            .ok_or_else(|| EngineError::ArtifactNotFound(model.tri.clone()))
    }

    fn id(&self) -> &str {
        "map"
    }
}

/// A [`Resolver`] that tries a chain of inner resolvers in order,
/// returning the first success. `ArtifactNotFound` from an inner
/// resolver falls through to the next; any other error is
/// terminal (integrity failures must NOT be retried against a
/// fallback because that would silently defeat the digest check).
#[derive(Debug)]
pub struct FallbackResolver {
    chain: Vec<Arc<dyn Resolver>>,
}

impl FallbackResolver {
    pub fn new(chain: Vec<Arc<dyn Resolver>>) -> Self {
        Self { chain }
    }
}

impl Resolver for FallbackResolver {
    fn resolve(&self, model: &ModelRef) -> Result<Vec<u8>, EngineError> {
        let mut last_not_found: Option<EngineError> = None;
        for inner in &self.chain {
            match inner.resolve(model) {
                Ok(bytes) => return Ok(bytes),
                Err(EngineError::ArtifactNotFound(t)) => {
                    last_not_found = Some(EngineError::ArtifactNotFound(t));
                    continue;
                }
                Err(other) => return Err(other),
            }
        }
        Err(last_not_found
            .unwrap_or_else(|| EngineError::ArtifactNotFound(model.tri.clone())))
    }

    fn id(&self) -> &str {
        "fallback"
    }
}

/// Composes a [`Resolver`] with an [`LlmEngine`] so callers can
/// load by reference. Sits *around* the engine — the engine trait
/// is untouched (AD-1 preserved).
///
/// # Usage
///
/// ```no_run
/// use std::sync::Arc;
/// use cognition_llm::{Registry, MapResolver, MockEngine, ModelRef, LoadOptions};
///
/// let mut resolver = MapResolver::new();
/// resolver.insert("tg:model/mock/echo@sha256:0", b"MOCK".to_vec());
/// let registry = Registry::new(Arc::new(MockEngine::new()), Arc::new(resolver));
/// let model_ref = ModelRef { tri: "tg:model/mock/echo@sha256:0".into() };
/// let _model = registry.load(&model_ref, &LoadOptions::default()).unwrap();
/// ```
#[derive(Debug, Clone)]
pub struct Registry {
    engine: Arc<dyn LlmEngine>,
    resolver: Arc<dyn Resolver>,
}

impl Registry {
    pub fn new(engine: Arc<dyn LlmEngine>, resolver: Arc<dyn Resolver>) -> Self {
        Self { engine, resolver }
    }

    /// Resolve `model` via the registered [`Resolver`] and hand
    /// the bytes to `engine.load`. On resolver failure returns
    /// the resolver's error verbatim (already an `EngineError`);
    /// on engine load failure returns the engine's error.
    pub fn load(
        &self,
        model: &ModelRef,
        options: &LoadOptions,
    ) -> Result<Box<dyn EngineModel>, EngineError> {
        let bytes = self.resolver.resolve(model)?;
        self.engine.load(&bytes, options)
    }

    pub fn engine(&self) -> &Arc<dyn LlmEngine> {
        &self.engine
    }

    pub fn resolver(&self) -> &Arc<dyn Resolver> {
        &self.resolver
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MockEngine;

    fn make_ref(tri: &str) -> ModelRef {
        ModelRef { tri: tri.into() }
    }

    #[test]
    fn static_resolver_returns_bytes_regardless_of_ref() {
        let r = StaticResolver::new(b"ANYTHING".to_vec());
        let got = r.resolve(&make_ref("tg:model/x/y@sha256:0")).unwrap();
        assert_eq!(got, b"ANYTHING");
        assert_eq!(r.id(), "static");
    }

    #[test]
    fn map_resolver_hits_and_misses() {
        let mut r = MapResolver::new();
        r.insert("tg:model/a/b@sha256:0", b"HIT".to_vec());
        assert_eq!(
            r.resolve(&make_ref("tg:model/a/b@sha256:0")).unwrap(),
            b"HIT"
        );
        assert!(matches!(
            r.resolve(&make_ref("tg:model/nope@sha256:0")),
            Err(EngineError::ArtifactNotFound(_))
        ));
    }

    #[test]
    fn fallback_walks_chain_on_not_found() {
        let mut a = MapResolver::new();
        // 'a' doesn't know about 'x'.
        a.insert("tg:model/other@sha256:0", b"OTHER".to_vec());
        let mut b = MapResolver::new();
        b.insert("tg:model/x@sha256:0", b"FROM_B".to_vec());
        let chain = FallbackResolver::new(vec![Arc::new(a), Arc::new(b)]);
        let got = chain.resolve(&make_ref("tg:model/x@sha256:0")).unwrap();
        assert_eq!(got, b"FROM_B");
    }

    #[test]
    fn fallback_propagates_non_not_found_immediately() {
        #[derive(Debug)]
        struct AlwaysIntegrity;
        impl Resolver for AlwaysIntegrity {
            fn resolve(&self, _m: &ModelRef) -> Result<Vec<u8>, EngineError> {
                Err(EngineError::IntegrityFailure("bad digest".into()))
            }
        }
        let mut fallback_would_hit = MapResolver::new();
        fallback_would_hit.insert("tg:model/x@sha256:0", b"WOULD_HIT".to_vec());
        let chain = FallbackResolver::new(vec![
            Arc::new(AlwaysIntegrity),
            Arc::new(fallback_would_hit),
        ]);
        // Integrity failure must NOT retry the second resolver —
        // that would silently defeat the digest check.
        assert!(matches!(
            chain.resolve(&make_ref("tg:model/x@sha256:0")),
            Err(EngineError::IntegrityFailure(_))
        ));
    }

    #[test]
    fn fallback_all_not_found_returns_not_found() {
        let a = MapResolver::new();
        let b = MapResolver::new();
        let chain = FallbackResolver::new(vec![Arc::new(a), Arc::new(b)]);
        assert!(matches!(
            chain.resolve(&make_ref("tg:model/x@sha256:0")),
            Err(EngineError::ArtifactNotFound(_))
        ));
    }

    #[test]
    fn registry_composes_resolver_and_engine() {
        // MockEngine::load returns Ok for any non-empty bytes.
        let mut resolver = MapResolver::new();
        resolver.insert("tg:model/x@sha256:0", b"MOCK_PAYLOAD".to_vec());
        let registry =
            Registry::new(Arc::new(MockEngine::new()), Arc::new(resolver));
        let model = registry
            .load(&make_ref("tg:model/x@sha256:0"), &LoadOptions::default())
            .expect("resolve+load must succeed");
        // Session creation still works — we got a real model.
        let _session = model
            .create_session(&crate::SessionOptions::default())
            .expect("mock session opens");
    }

    #[test]
    fn registry_propagates_not_found() {
        let resolver = MapResolver::new();
        let registry =
            Registry::new(Arc::new(MockEngine::new()), Arc::new(resolver));
        let err = registry
            .load(&make_ref("tg:model/missing@sha256:0"), &LoadOptions::default())
            .unwrap_err();
        assert!(matches!(err, EngineError::ArtifactNotFound(_)));
    }
}
