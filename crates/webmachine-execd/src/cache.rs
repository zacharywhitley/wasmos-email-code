//! Artifact cache for the execution host.
//!
//! # Phase 4 additions
//!
//! * [`ArtifactCache::get_or_compile_component`] — sibling method
//!   that delegates to a `webmachine_runtime::ComponentCache`, using
//!   the raw-bytes side of this cache as the wasm source when the
//!   in-memory + sidecar tiers both miss.  Returns an
//!   `Arc<CachedComponent>` ready to hand to
//!   `Runtime::run_batch_with_component`.
//!
//! * Precompile-on-ingestion — when `put_verified` stamps new bytes
//!   under the content-addressed store, it fires a best-effort
//!   `spawn_blocking` task that writes the `.cwasm` sidecar via the
//!   supplied `ComponentCache::precompile_sidecar`.  Non-blocking on
//!   the ingest hot path — a failure logs a warn and leaves the
//!   sidecar unpopulated (the lazy compile path still works).

use std::path::PathBuf;
use std::sync::Arc;

use webmachine_runtime::{CachedComponent, ComponentCache};

/// Content-addressed on-disk artifact cache plus a companion
/// `ComponentCache` for compiled wasm.  The two caches are separate
/// types so `ArtifactCache` stays wasmtime-agnostic when consumed by
/// non-execd callers (controld), and pluggable when a fleet operator
/// runs multiple engines against one artifact store.
pub struct ArtifactCache {
    root: PathBuf,
    /// Optional wired ComponentCache.  When set, `put_verified`
    /// eagerly precompiles a `.cwasm` sidecar for the freshly-stamped
    /// bytes, and `get_or_compile_component` routes through it.
    /// Left as `Option<..>` so callers without an engine (unit tests,
    /// controld-side staging) can still use the raw-bytes surface.
    component_cache: Option<Arc<ComponentCache>>,
}

impl ArtifactCache {
    pub fn new(root: PathBuf) -> Self {
        let _ = std::fs::create_dir_all(&root);
        Self {
            root,
            component_cache: None,
        }
    }

    /// Wire in a `ComponentCache` so subsequent `put_verified` calls
    /// precompile a `.cwasm` sidecar on ingest and
    /// `get_or_compile_component` delegates to the in-memory tier.
    pub fn with_component_cache(mut self, cc: Arc<ComponentCache>) -> Self {
        self.component_cache = Some(cc);
        self
    }

    /// Attach a `ComponentCache` after construction — useful when the
    /// cache is wrapped in an `Arc<ArtifactCache>` before the engine
    /// is fully wired.  Idempotent — a second call replaces.
    pub fn set_component_cache(&mut self, cc: Arc<ComponentCache>) {
        self.component_cache = Some(cc);
    }

    /// The current component cache (if wired).  `CellManager` reads
    /// this to hand it into each `EmbeddedBackend`.
    pub fn component_cache(&self) -> Option<Arc<ComponentCache>> {
        self.component_cache.clone()
    }

    pub fn has(&self, digest: &str) -> bool {
        self.path_for(digest).map(|p| p.exists()).unwrap_or(false)
    }

    /// Read the raw wasm bytes for `digest`.  Returns `None` if the
    /// digest isn't in the store yet.  Used by
    /// `get_or_compile_component` to feed the ComponentCache when the
    /// in-memory + sidecar tiers both miss.
    pub fn read(&self, digest: &str) -> Option<Vec<u8>> {
        let path = self.path_for(digest)?;
        std::fs::read(&path).ok()
    }

    pub fn put_verified(&self, digest: &str, data: &[u8]) -> Result<PathBuf, String> {
        let actual = format!("blake3:{}", blake3::hash(data).to_hex());
        if actual != digest {
            return Err(format!("digest mismatch: expected {}, got {}", digest, actual));
        }
        let path = self.path_for(digest).ok_or("invalid digest")?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        std::fs::write(&path, data).map_err(|e| e.to_string())?;

        // Phase 4 precompile-on-ingest.  Non-blocking: spawn a task
        // that produces the `.cwasm` sidecar so the very first
        // embedded cell to touch this digest takes the ~1-2 ms
        // deserialize path instead of ~10 ms compile.  Failure is
        // logged at warn inside the ComponentCache; the raw wasm is
        // already durable on disk regardless.
        if let Some(cc) = self.component_cache.clone() {
            let digest_owned = digest.to_string();
            let wasm = Arc::new(data.to_vec());
            tokio::spawn(async move {
                if let Err(e) = cc.precompile_sidecar(&digest_owned, wasm).await {
                    tracing::warn!(
                        digest = %digest_owned,
                        error = %e,
                        "precompile-on-ingest returned error (best-effort; ignored)"
                    );
                }
            });
        }
        Ok(path)
    }

    /// Phase 4 sibling of `put_verified` — same shape, but returns
    /// an error if precompile-on-ingest is expected but the
    /// ComponentCache isn't wired.  Used by callers that WANT to
    /// know the sidecar was scheduled (upload/handshake paths).
    pub fn put_verified_with_precompile(
        &self,
        digest: &str,
        data: &[u8],
    ) -> Result<PathBuf, String> {
        if self.component_cache.is_none() {
            return Err("ComponentCache not wired; use put_verified".to_string());
        }
        self.put_verified(digest, data)
    }

    /// Phase 4 get-or-compile-component.  Two-step lookup:
    ///
    /// 1. Fetch raw bytes from the content-addressed store.  If the
    ///    digest isn't there, return an error — this cache does not
    ///    fetch on demand.
    /// 2. Delegate to the wired ComponentCache's `get_or_compile`.
    ///    The in-memory tier, then the .cwasm sidecar, then a fresh
    ///    Cranelift compile — the ComponentCache handles the
    ///    tiering internally.
    ///
    /// Returns `Err("component cache not wired")` if
    /// `with_component_cache` was never called; `Err("artifact not
    /// found: <digest>")` if the raw bytes aren't in the store; and
    /// the anyhow error surface from `ComponentCache::get_or_compile`
    /// otherwise.
    pub async fn get_or_compile_component(
        &self,
        digest: &str,
    ) -> Result<Arc<CachedComponent>, String> {
        let cc = self
            .component_cache
            .as_ref()
            .ok_or_else(|| "component cache not wired".to_string())?;
        // Fast path: the ComponentCache in-memory tier may already
        // hold the compiled entry; sidecar-deserialize doesn't need
        // the raw bytes either.  But we can't reach into the
        // ComponentCache to check — `get_or_compile` needs a wasm
        // Arc for its worst-case fallback compile.  Read once here
        // and hand it in.  If your workload doesn't want this read
        // to happen on the hot path, wire precompile-on-ingest so
        // the sidecar exists and the ComponentCache's
        // sidecar-deserialize path fires before the raw wasm is
        // ever needed on this call.  (`ComponentCache::compile_one`
        // only actually consumes the `wasm` arg for `.len()` in the
        // sidecar-hit path; the disk read cost is a wasted ~ few
        // hundred µs but avoids an API split.)
        let wasm = self
            .read(digest)
            .ok_or_else(|| format!("artifact not found: {}", digest))?;
        cc.get_or_compile(digest, Arc::new(wasm))
            .await
            .map_err(|e| e.to_string())
    }

    fn path_for(&self, digest: &str) -> Option<PathBuf> {
        webmachine_types::cache::cache_path(&self.root, digest)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn get_or_compile_component_returns_error_on_missing_digest() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let cache = ArtifactCache::new(tmp.path().to_path_buf());
        // No component cache wired → typed error first.
        let err = cache
            .get_or_compile_component("blake3:deadbeef")
            .await
            .unwrap_err();
        assert!(
            err.contains("component cache not wired"),
            "unexpected error: {}",
            err
        );

        // Wire a component cache but ask for a digest that isn't in
        // the on-disk artifact store → "artifact not found".
        let engine = wasmtime::Engine::default();
        let cc = ComponentCache::new(
            engine,
            webmachine_runtime::default_engine_fingerprint(),
            None,
        );
        let cache = cache.with_component_cache(cc);
        let err = cache
            .get_or_compile_component("blake3:deadbeef")
            .await
            .unwrap_err();
        assert!(
            err.contains("artifact not found"),
            "unexpected error: {}",
            err
        );
    }
}
