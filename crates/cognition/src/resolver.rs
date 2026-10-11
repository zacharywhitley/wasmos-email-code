//! [`ModelResolver`] trait — pluggable model-name → concrete
//! resolution.
//!
//! Per roadmap v4 §3 #3 decision: model names in the verb
//! surface (`.model("vit-base")`) resolve through a pluggable
//! trait.  Framework ships a default; downstream consumers
//! (LLM Runtime, wasmos-host, browser) plug their own
//! implementations for repository conventions and
//! artifact-store integration.
//!
//! ## Default impls (A.4)
//!
//! - [`AlwaysMissingResolver`] — every lookup fails.  Test /
//!   placeholder default.
//! - [`MapResolver`] — static `HashMap<name, ResolvedModel>`.
//!   Caller pre-populates the map at startup.
//! - [`CompositeResolver`] — fallback chain: try N resolvers in
//!   order, return the first success.
//! - [`LocalPathResolver`] — `name → <root>/<name>` on-disk
//!   lookup.  Populates `weights_uri` with the resolved path.
//!
//! Callers compose these to fit their environment (e.g. a
//! `Composite([MapResolver::from_iter(curated), LocalPathResolver::new("~/.cache/cognition")])`)
//! or plug their own by implementing the trait.

use crate::error::CognitionError;
use async_trait::async_trait;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// The output of a successful [`ModelResolver::resolve`].
///
/// Verb builders use this to configure their downstream
/// runtime call — different runtimes consume different fields
/// depending on the delegation shape.
#[derive(Debug, Clone)]
pub struct ResolvedModel {
    /// The model name the caller passed to `.model()`.
    /// Preserved for diagnostics.
    pub name: String,
    /// Component reference — for verbs that delegate to a
    /// wasm component (detect / classify via wasi-nn).
    pub component_id: Option<String>,
    /// Model weights URI — for verbs that delegate to a
    /// native lane loading weights directly (generate via
    /// cognition-llm, transcribe via SpeechRecognizer).
    pub weights_uri: Option<String>,
    /// Content digest (SHA-256 hex) for reproducibility
    /// tracking.  Empty when the resolver doesn't know the
    /// digest (e.g. resolving to a downstream HF Hub id).
    pub digest: String,
}

/// Pluggable model-name → concrete resolver.  Implement this
/// to plug custom lookup semantics — HF Hub, an internal
/// registry, content-addressed URI, etc.
///
/// Each verb's builder consults the caller-supplied resolver
/// (or the framework default) at `.run()` time.
#[async_trait]
pub trait ModelResolver: Send + Sync {
    /// Resolve `name` to a [`ResolvedModel`].  `None` semantics
    /// map to [`CognitionError::ModelNotFound`] at the verb
    /// builder's `.run()` call site.
    async fn resolve(&self, name: &str) -> Result<ResolvedModel, CognitionError>;
}

/// A resolver that always returns
/// [`CognitionError::ModelNotFound`].  Useful for the initial
/// skeleton + for tests that don't need a real resolver.
///
/// Real default implementations (HuggingFace-first, in-tree
/// curated, content-addressed) land as A.4 follow-ons.
#[derive(Debug, Default, Clone, Copy)]
pub struct AlwaysMissingResolver;

#[async_trait]
impl ModelResolver for AlwaysMissingResolver {
    async fn resolve(&self, name: &str) -> Result<ResolvedModel, CognitionError> {
        Err(CognitionError::ModelNotFound {
            name: name.to_string(),
            reason: "no resolver configured (AlwaysMissingResolver default)".into(),
        })
    }
}

/// Static-map resolver.  Populate at startup with the models the
/// caller knows about; every `.resolve(name)` call is a
/// [`HashMap`] lookup.
///
/// ```
/// use cognition::resolver::{MapResolver, ModelResolver, ResolvedModel};
/// # async fn run() -> Result<(), cognition::CognitionError> {
/// let r = MapResolver::new().with(ResolvedModel {
///     name: "vit-base".into(),
///     component_id: Some("registry.local/vit-base@1".into()),
///     weights_uri: None,
///     digest: "sha256:0123…".into(),
/// });
/// let m = r.resolve("vit-base").await?;
/// assert_eq!(m.component_id.as_deref(), Some("registry.local/vit-base@1"));
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Default, Clone)]
pub struct MapResolver {
    entries: HashMap<String, ResolvedModel>,
}

impl MapResolver {
    /// Empty map.
    pub fn new() -> Self {
        Self::default()
    }

    /// Insert or overwrite one entry, keyed by
    /// [`ResolvedModel::name`].  Chainable.
    pub fn with(mut self, model: ResolvedModel) -> Self {
        self.entries.insert(model.name.clone(), model);
        self
    }

    /// Insert or overwrite one entry (non-chaining).
    pub fn insert(&mut self, model: ResolvedModel) {
        self.entries.insert(model.name.clone(), model);
    }

    /// Number of entries.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// True when the map has no entries.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

impl FromIterator<ResolvedModel> for MapResolver {
    fn from_iter<I: IntoIterator<Item = ResolvedModel>>(iter: I) -> Self {
        let mut r = Self::new();
        for m in iter {
            r.insert(m);
        }
        r
    }
}

#[async_trait]
impl ModelResolver for MapResolver {
    async fn resolve(&self, name: &str) -> Result<ResolvedModel, CognitionError> {
        self.entries
            .get(name)
            .cloned()
            .ok_or_else(|| CognitionError::ModelNotFound {
                name: name.to_string(),
                reason: format!(
                    "not in MapResolver ({} entries)",
                    self.entries.len()
                ),
            })
    }
}

/// Fallback-chain resolver.  Tries each inner resolver in order;
/// the first `Ok(...)` wins.  If every one returns
/// [`CognitionError::ModelNotFound`], surfaces a single
/// `ModelNotFound` naming how many resolvers were consulted.
///
/// Any non-`ModelNotFound` error short-circuits the chain — the
/// assumption is that anything else (I/O, network, permission)
/// is a real problem the caller wants to see immediately, not a
/// signal to fall through to the next resolver.
///
/// ```
/// use std::sync::Arc;
/// use cognition::resolver::{
///     AlwaysMissingResolver, CompositeResolver, MapResolver, ModelResolver, ResolvedModel,
/// };
/// # async fn run() -> Result<(), cognition::CognitionError> {
/// let a: Arc<dyn ModelResolver> = Arc::new(AlwaysMissingResolver);
/// let b: Arc<dyn ModelResolver> = Arc::new(
///     MapResolver::new().with(ResolvedModel {
///         name: "e5-small".into(),
///         component_id: None,
///         weights_uri: Some("file:///models/e5-small.onnx".into()),
///         digest: String::new(),
///     }),
/// );
/// let c = CompositeResolver::new(vec![a, b]);
/// let m = c.resolve("e5-small").await?;
/// assert_eq!(m.weights_uri.as_deref(), Some("file:///models/e5-small.onnx"));
/// # Ok(())
/// # }
/// ```
#[derive(Clone)]
pub struct CompositeResolver {
    inner: Vec<Arc<dyn ModelResolver>>,
}

impl std::fmt::Debug for CompositeResolver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CompositeResolver")
            .field("inner_count", &self.inner.len())
            .finish()
    }
}

impl CompositeResolver {
    /// Construct from an ordered list of resolvers.  The first
    /// entry is tried first.
    pub fn new(inner: Vec<Arc<dyn ModelResolver>>) -> Self {
        Self { inner }
    }

    /// Append a resolver to the tail of the chain.  Chainable.
    pub fn with(mut self, resolver: Arc<dyn ModelResolver>) -> Self {
        self.inner.push(resolver);
        self
    }
}

#[async_trait]
impl ModelResolver for CompositeResolver {
    async fn resolve(&self, name: &str) -> Result<ResolvedModel, CognitionError> {
        let mut last_not_found: Option<String> = None;
        for r in &self.inner {
            match r.resolve(name).await {
                Ok(m) => return Ok(m),
                Err(CognitionError::ModelNotFound { reason, .. }) => {
                    last_not_found = Some(reason);
                }
                Err(other) => return Err(other),
            }
        }
        Err(CognitionError::ModelNotFound {
            name: name.to_string(),
            reason: format!(
                "no match in {} resolver(s); last: {}",
                self.inner.len(),
                last_not_found.as_deref().unwrap_or("(no resolvers)")
            ),
        })
    }
}

/// Local-directory resolver.  Resolves `name` to
/// `<root>/<name>` on the local filesystem; the file must exist
/// or the lookup fails.  Populates
/// [`ResolvedModel::weights_uri`] with the resolved absolute
/// path (as `file://`).
///
/// Useful default for local-development flows where a caller
/// keeps their models under `~/.cache/cognition/` or similar.
#[derive(Debug, Clone)]
pub struct LocalPathResolver {
    root: PathBuf,
}

impl LocalPathResolver {
    /// Root directory to look under.
    pub fn new(root: impl AsRef<Path>) -> Self {
        Self {
            root: root.as_ref().to_path_buf(),
        }
    }
}

#[async_trait]
impl ModelResolver for LocalPathResolver {
    async fn resolve(&self, name: &str) -> Result<ResolvedModel, CognitionError> {
        let candidate = self.root.join(name);
        if !candidate.is_file() {
            return Err(CognitionError::ModelNotFound {
                name: name.to_string(),
                reason: format!(
                    "no file at {}",
                    candidate.display()
                ),
            });
        }
        // Canonicalize so downstream sees an absolute path.  A
        // failing canonicalize is treated as ModelNotFound —
        // most likely a symlink loop or a race with a delete.
        let absolute = candidate.canonicalize().map_err(|e| {
            CognitionError::ModelNotFound {
                name: name.to_string(),
                reason: format!("canonicalize {}: {e}", candidate.display()),
            }
        })?;
        Ok(ResolvedModel {
            name: name.to_string(),
            component_id: None,
            weights_uri: Some(format!("file://{}", absolute.display())),
            digest: String::new(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn always_missing_resolver_returns_model_not_found() {
        let r = AlwaysMissingResolver::default();
        let err = r.resolve("vit-base").await.unwrap_err();
        match err {
            CognitionError::ModelNotFound { name, .. } => {
                assert_eq!(name, "vit-base");
            }
            other => panic!("expected ModelNotFound, got {other:?}"),
        }
    }

    fn model(name: &str) -> ResolvedModel {
        ResolvedModel {
            name: name.into(),
            component_id: Some(format!("comp/{name}")),
            weights_uri: None,
            digest: String::new(),
        }
    }

    #[tokio::test]
    async fn map_resolver_hits_and_misses() {
        let r = MapResolver::new().with(model("vit-base"));
        assert!(r.resolve("vit-base").await.is_ok());
        assert!(matches!(
            r.resolve("nope").await.unwrap_err(),
            CognitionError::ModelNotFound { .. }
        ));
        assert_eq!(r.len(), 1);
    }

    #[tokio::test]
    async fn map_resolver_from_iterator() {
        let r: MapResolver =
            [model("a"), model("b"), model("c")].into_iter().collect();
        assert_eq!(r.len(), 3);
        assert!(r.resolve("b").await.is_ok());
    }

    #[tokio::test]
    async fn composite_first_success_wins() {
        let a: Arc<dyn ModelResolver> = Arc::new(AlwaysMissingResolver);
        let b: Arc<dyn ModelResolver> = Arc::new(MapResolver::new().with(model("x")));
        let c = CompositeResolver::new(vec![a, b]);
        let m = c.resolve("x").await.unwrap();
        assert_eq!(m.name, "x");
    }

    #[tokio::test]
    async fn composite_all_miss_surfaces_model_not_found() {
        let a: Arc<dyn ModelResolver> = Arc::new(AlwaysMissingResolver);
        let b: Arc<dyn ModelResolver> = Arc::new(MapResolver::new());
        let c = CompositeResolver::new(vec![a, b]);
        let err = c.resolve("nope").await.unwrap_err();
        match err {
            CognitionError::ModelNotFound { name, reason } => {
                assert_eq!(name, "nope");
                assert!(reason.contains("no match"));
                assert!(reason.contains("2"));
            }
            other => panic!("expected ModelNotFound, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn composite_non_not_found_short_circuits() {
        #[derive(Debug)]
        struct BoomResolver;
        #[async_trait]
        impl ModelResolver for BoomResolver {
            async fn resolve(&self, _name: &str) -> Result<ResolvedModel, CognitionError> {
                Err(CognitionError::Custom("boom".into()))
            }
        }
        let a: Arc<dyn ModelResolver> = Arc::new(BoomResolver);
        let b: Arc<dyn ModelResolver> = Arc::new(MapResolver::new().with(model("x")));
        let c = CompositeResolver::new(vec![a, b]);
        let err = c.resolve("x").await.unwrap_err();
        assert!(matches!(err, CognitionError::Custom(s) if s == "boom"));
    }

    #[tokio::test]
    async fn local_path_resolver_hits_existing_file() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("m.bin"), b"weights").unwrap();
        let r = LocalPathResolver::new(dir.path());
        let m = r.resolve("m.bin").await.unwrap();
        assert!(m.weights_uri.unwrap().starts_with("file://"));
    }

    #[tokio::test]
    async fn local_path_resolver_missing_file_surfaces_not_found() {
        let dir = tempfile::tempdir().unwrap();
        let r = LocalPathResolver::new(dir.path());
        let err = r.resolve("nope.bin").await.unwrap_err();
        assert!(matches!(err, CognitionError::ModelNotFound { .. }));
    }
}
