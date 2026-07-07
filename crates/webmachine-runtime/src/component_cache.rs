//! Phase 4 [`ComponentCache`] — the per-`Engine` in-memory cache of
//! compiled `wasmtime::component::Component` instances plus a
//! sidecar-`.cwasm` on-disk warm-restart tier.
//!
//! # Why
//!
//! Phase 3's `cargo bench -p webmachine-runtime` recorded embedded
//! cold-start at ~15 ms vs the subprocess baseline at ~5.5 ms.
//! Profiling attributed roughly ~10 ms of that to a single
//! `Component::from_binary(&engine, wasm)` call inside
//! `Runtime::run_common` — the Cranelift compile of the wasip2 std
//! guest.  The compiled `Component` is content-addressed on
//! `(wasm_digest, engine_fingerprint)`, so caching an `Arc<Component>`
//! per (digest, engine) removes that ~10 ms from every start after
//! the first.
//!
//! # Two-layer design (per phase4-component-cache-design.json)
//!
//! * **In-memory** — [`ComponentCache`] itself.  A
//!   `DashMap<CacheKey, Arc<tokio::sync::OnceCell<Arc<CachedComponent>>>>`
//!   pinned to one wasmtime [`Engine`].  Singleflight via `OnceCell`
//!   so N concurrent callers on the same digest cause exactly one
//!   compile.
//! * **On-disk** — sidecar `.cwasm` files under
//!   `{data_dir}/cwasm/<cache_key_hex>.cwasm`.  Written best-effort
//!   after the first compile, read via
//!   `unsafe { Component::deserialize_file }` on subsequent cold
//!   starts (~1-2 ms vs ~10 ms for `from_binary`).
//!
//! # Cache key
//!
//! `CacheKey { wasm_digest, engine_fingerprint }` — `wasm_digest` is
//! the caller-supplied `"blake3:<hex>"` and `engine_fingerprint` is a
//! 128-bit blake3 truncation of `(wasmtime_version, engine_config_id)`.
//! We can't read wasmtime's `Config` back out of an [`Engine`], so the
//! fingerprint is composed by the caller — see [`ComponentCache::new`]
//! for the shape.  The fingerprint prevents a `.cwasm` produced by
//! wasmtime 45 (or a different Cranelift opt-level) from being fed
//! into an engine that would reject or misinterpret it.
//!
//! # Concurrency / safety
//!
//! * DashMap `entry(key).or_insert_with(..)` returns the shared
//!   `OnceCell` for the key; the first caller runs the compile
//!   future, all peers `await` the same cell.  No per-key mutex is
//!   held across `await`.
//! * The compile itself runs inside `tokio::task::spawn_blocking`
//!   because `Component::from_binary` is CPU-bound and blocks a
//!   worker for ~10 ms — running it on the axum reactor would starve
//!   peers.
//! * `Component::deserialize_file` is `unsafe fn` in wasmtime 45
//!   because it trusts the on-disk bytes for native codegen.  We ONLY
//!   deserialize `.cwasm` files we ourselves wrote in this
//!   `{data_dir}/cwasm` directory; the digest-based path is not
//!   attacker-influenced.
//!
//! # Public API
//!
//! * [`CacheKey`] — the compound key.  Deterministic hex form via
//!   [`CacheKey::hex`] used for on-disk path composition.
//! * [`CachedComponent`] — thin wrapper around the compiled
//!   [`wasmtime::component::Component`] plus its key.
//! * [`ComponentCache`] — the map.  Cheap-Clone via `Arc<Self>` from
//!   [`ComponentCache::new`].

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result};
use dashmap::DashMap;
use tokio::sync::OnceCell;
use wasmtime::Engine;
use wasmtime::component::Component;

/// The default sidecar directory under `data_dir`.  Consumers
/// (execd's `ArtifactCache`) pass their own path; this is exported
/// so a caller with only a `data_dir` can build the standard path.
pub const CWASM_SIDECAR_SUBDIR: &str = "cwasm";

/// Fingerprint identifying a specific wasmtime + Config combination.
/// A `Component` compiled under one fingerprint MUST NOT be
/// deserialized under a different fingerprint — the `.cwasm` format
/// is not stable across Cranelift opt-levels, component-model
/// features, or wasmtime major versions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct EngineFingerprint(pub [u8; 16]);

impl EngineFingerprint {
    /// Compose a fingerprint from a wasmtime version string plus a
    /// caller-supplied Config identifier.  The Config identifier
    /// should be a stable string derived from every knob the caller
    /// sets (opt-level, memory reservation, epoch interruption,
    /// component-model async, ...).  Two engines with identical
    /// `config_id` MUST behave identically for compiled artifacts.
    pub fn from_parts(wasmtime_version: &str, config_id: &str) -> Self {
        let mut hasher = blake3::Hasher::new();
        hasher.update(b"webmachine-engine-fingerprint-v1\n");
        hasher.update(wasmtime_version.as_bytes());
        hasher.update(b"\n");
        hasher.update(config_id.as_bytes());
        let digest = hasher.finalize();
        let bytes = *digest.as_bytes();
        let mut out = [0u8; 16];
        out.copy_from_slice(&bytes[..16]);
        EngineFingerprint(out)
    }

    /// Lowercase hex encoding — 32 chars.
    pub fn hex(&self) -> String {
        let mut s = String::with_capacity(32);
        for b in self.0.iter() {
            s.push_str(&format!("{:02x}", b));
        }
        s
    }
}

/// Compound cache key: `(wasm_digest, engine_fingerprint)`.
///
/// The digest is the same `"blake3:<hex>"` string the rest of the
/// codebase uses (see `webmachine-types::cache::cache_path`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CacheKey {
    pub wasm_digest: String,
    pub engine_fingerprint: EngineFingerprint,
}

impl CacheKey {
    pub fn new(wasm_digest: impl Into<String>, engine_fingerprint: EngineFingerprint) -> Self {
        Self {
            wasm_digest: wasm_digest.into(),
            engine_fingerprint,
        }
    }

    /// Filesystem-safe hex form — 64 or so chars ready to be used as
    /// the basename for the `.cwasm` sidecar.  Concretely
    /// `<digest_hex>_<fp_hex>`.  Note: `wasm_digest` in the wire
    /// format contains a `:` (algorithm separator), which is
    /// stripped/substituted here so the resulting basename is
    /// portable across Unix/Windows.
    pub fn hex(&self) -> String {
        let d = self.wasm_digest.replace(':', "-");
        format!("{}_{}", d, self.engine_fingerprint.hex())
    }
}

/// A compiled `wasmtime::component::Component` plus the key it was
/// compiled under.  Held via `Arc<CachedComponent>` so clones into
/// each `Store` are ~single-atomic-increment cheap.
pub struct CachedComponent {
    pub key: CacheKey,
    pub component: Component,
    /// Size hint of the original wasm bytes — useful for LRU sizing.
    pub wasm_size: usize,
}

impl CachedComponent {
    pub fn component(&self) -> &Component {
        &self.component
    }
}

impl std::fmt::Debug for CachedComponent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CachedComponent")
            .field("key", &self.key)
            .field("wasm_size", &self.wasm_size)
            .finish()
    }
}

/// Per-Engine cache of compiled Components.
///
/// See the module-level doc for the design rationale.  Typical
/// wiring:
///
/// ```ignore
/// let engine = runtime.engine().clone();
/// let cache = ComponentCache::new(engine, fingerprint, Some(cwasm_dir));
/// // per-cell:
/// let cc = cache.get_or_compile(&digest, wasm_arc).await?;
/// runtime.run_batch_with_component(&cc, call).await?;
/// ```
pub struct ComponentCache {
    engine: Engine,
    fingerprint: EngineFingerprint,
    /// Optional sidecar-directory.  If `None`, only the in-memory
    /// tier is used — the disk warm-restart layer is disabled.  Tests
    /// often build a cache in this shape.
    cwasm_dir: Option<PathBuf>,
    map: DashMap<CacheKey, Arc<OnceCell<Arc<CachedComponent>>>>,
    /// Test-only probe: incremented every time the cache actually
    /// runs `Component::from_binary` on a `spawn_blocking` worker.
    /// Exposed via [`ComponentCache::compile_count`] for the
    /// singleflight and cache-hit tests.  Never touched on the disk
    /// deserialize path — deserialize is not "compile".
    #[cfg(any(test, feature = "test-probe"))]
    compile_probe: std::sync::atomic::AtomicUsize,
}

impl ComponentCache {
    /// Build a new cache scoped to `engine`.  The `fingerprint` is
    /// caller-composed via [`EngineFingerprint::from_parts`] and MUST
    /// be stable across the process lifetime (baking in the wasmtime
    /// version + Config knobs).
    ///
    /// `cwasm_dir`, if provided, is created eagerly.  A `None` value
    /// disables the on-disk tier — safe for tests and dev scenarios.
    pub fn new(
        engine: Engine,
        fingerprint: EngineFingerprint,
        cwasm_dir: Option<PathBuf>,
    ) -> Arc<Self> {
        if let Some(dir) = cwasm_dir.as_ref() {
            let _ = std::fs::create_dir_all(dir);
        }
        Arc::new(Self {
            engine,
            fingerprint,
            cwasm_dir,
            map: DashMap::new(),
            #[cfg(any(test, feature = "test-probe"))]
            compile_probe: std::sync::atomic::AtomicUsize::new(0),
        })
    }

    /// The engine this cache is pinned to.
    pub fn engine(&self) -> &Engine {
        &self.engine
    }

    /// The fingerprint every key inserted here carries.
    pub fn fingerprint(&self) -> EngineFingerprint {
        self.fingerprint
    }

    /// True if the on-disk sidecar tier is enabled.
    pub fn has_sidecar_dir(&self) -> bool {
        self.cwasm_dir.is_some()
    }

    /// Sidecar file path for a key.  `None` if the cache has no
    /// sidecar dir configured.
    pub fn sidecar_path_for(&self, key: &CacheKey) -> Option<PathBuf> {
        self.cwasm_dir
            .as_ref()
            .map(|dir| dir.join(format!("{}.cwasm", key.hex())))
    }

    /// Non-mutating probe: is a compiled or on-disk-precompiled
    /// entry available for `digest` under this cache's fingerprint?
    ///
    /// Returns `true` when EITHER
    ///
    /// * the in-memory tier has an initialized `CachedComponent` for
    ///   the key (a prior `get_or_compile` completed), OR
    /// * a `.cwasm` sidecar file exists on disk at the key's
    ///   deterministic path.
    ///
    /// This does NOT read the sidecar (no `unsafe deserialize_file`)
    /// and does NOT trigger a compile.  Used by
    /// `EmbeddedBackend::prepare` under the Phase 4 HardFallback /
    /// HardRefuse precompile policies to decide whether the cell can
    /// run without paying a hot-compile cost.
    pub fn contains(&self, digest: &str) -> bool {
        let key = CacheKey::new(digest, self.fingerprint);
        if let Some(cell_arc) = self.map.get(&key) {
            if cell_arc.initialized() {
                return true;
            }
        }
        if let Some(path) = self.sidecar_path_for(&key) {
            if path.exists() {
                return true;
            }
        }
        false
    }

    /// The number of times `Component::from_binary` has been called
    /// through this cache.  Test-only probe.
    #[cfg(any(test, feature = "test-probe"))]
    pub fn compile_count(&self) -> usize {
        self.compile_probe
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Number of currently-inserted keys.  Used by tests + operator
    /// diagnostics.
    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// Drop the in-memory entry for `key`.  Not part of the
    /// production hot path — used by tests to observe the
    /// "second call reads .cwasm from disk" scenario without a
    /// full process restart, and reserved for a Phase 4b LRU
    /// eviction policy.  `#[doc(hidden)]` so it doesn't clutter
    /// rustdoc.  Returns `true` when the key was present.
    #[doc(hidden)]
    pub fn __evict(&self, key: &CacheKey) -> bool {
        self.map.remove(key).is_some()
    }

    /// Get-or-compile the component for `digest`.  Two-tier lookup:
    ///
    /// 1. `DashMap::entry(..).or_insert_with(Arc::new(OnceCell::new))`
    ///    — the shared `OnceCell` for the key.  Any subsequent caller
    ///    on the same key awaits the same future.
    /// 2. Inside the OnceCell's initializer:
    ///    a. try `Component::deserialize_file(engine, sidecar_path)`
    ///       (unsafe, ~1-2 ms).  On success, wrap in
    ///       `CachedComponent`.
    ///    b. otherwise `spawn_blocking` -> `Component::from_binary`
    ///       (~10 ms).  On success, best-effort serialize to sidecar.
    ///
    /// Errors from `Component::from_binary` propagate through the
    /// OnceCell — the entry is left uninitialized so a retry can
    /// try again with (potentially) different bytes.
    pub async fn get_or_compile(
        &self,
        digest: &str,
        wasm: Arc<Vec<u8>>,
    ) -> Result<Arc<CachedComponent>> {
        let key = CacheKey::new(digest, self.fingerprint);
        // (1) shared OnceCell for the key.
        let cell = {
            self.map
                .entry(key.clone())
                .or_insert_with(|| Arc::new(OnceCell::new()))
                .clone()
        };

        // (2) The initializer runs at most once per OnceCell instance
        // regardless of contention; the second-and-later callers
        // await the same slot.  If the initializer returns Err, the
        // cell stays uninitialized and a subsequent call would retry.
        let cached = cell
            .get_or_try_init(|| async {
                self.compile_one(&key, wasm).await
            })
            .await?;

        Ok(cached.clone())
    }

    /// The inner compile path: sidecar-deserialize -> from_binary
    /// -> sidecar-serialize.
    async fn compile_one(
        &self,
        key: &CacheKey,
        wasm: Arc<Vec<u8>>,
    ) -> Result<Arc<CachedComponent>> {
        // (2a) Try the .cwasm sidecar first.
        if let Some(path) = self.sidecar_path_for(key) {
            if path.exists() {
                let engine = self.engine.clone();
                let path_for_deserialize = path.clone();
                let deserialize_result = tokio::task::spawn_blocking(move || {
                    // SAFETY: `Component::deserialize_file` trusts the
                    // on-disk bytes for native codegen.  We only ever
                    // deserialize .cwasm files that this same cache
                    // wrote in a previous run of this process
                    // (produced by `Component::serialize` under this
                    // same engine fingerprint).  The path is derived
                    // from the compound cache key, which folds in the
                    // engine fingerprint — a mismatched sidecar
                    // wouldn't even be looked at.
                    unsafe { Component::deserialize_file(&engine, &path_for_deserialize) }
                })
                .await;
                match deserialize_result {
                    Ok(Ok(component)) => {
                        tracing::debug!(
                            key = %key.hex(),
                            path = %path.display(),
                            "component cache: warm-restart deserialize hit"
                        );
                        return Ok(Arc::new(CachedComponent {
                            key: key.clone(),
                            component,
                            wasm_size: wasm.len(),
                        }));
                    }
                    Ok(Err(e)) => {
                        // Version-drift / corruption self-heal.
                        tracing::warn!(
                            key = %key.hex(),
                            path = %path.display(),
                            error = %e,
                            "component cache: sidecar deserialize failed; falling back to compile"
                        );
                        let _ = std::fs::remove_file(&path);
                    }
                    Err(join_err) => {
                        tracing::warn!(
                            key = %key.hex(),
                            error = %join_err,
                            "component cache: sidecar deserialize task join failed"
                        );
                    }
                }
            }
        }

        // (2b) Cold compile.
        let engine = self.engine.clone();
        let wasm_for_compile = wasm.clone();
        #[cfg(any(test, feature = "test-probe"))]
        {
            self.compile_probe
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
        let component = tokio::task::spawn_blocking(move || {
            Component::from_binary(&engine, &wasm_for_compile)
        })
        .await
        .map_err(anyhow::Error::from)
        .context("component compile task join failed")?
        .map_err(anyhow::Error::from)
        .context("Component::from_binary failed")?;

        // Best-effort sidecar write for next-restart cold path.  A
        // failure here is logged as warn and does NOT fail the
        // compile — the in-memory hot path is already populated.
        if let Some(path) = self.sidecar_path_for(key) {
            let component_for_serialize = component.clone();
            let path_for_write = path.clone();
            let key_hex = key.hex();
            tokio::task::spawn_blocking(move || {
                match component_for_serialize.serialize() {
                    Ok(bytes) => {
                        if let Err(e) = atomic_write(&path_for_write, &bytes) {
                            tracing::warn!(
                                key = %key_hex,
                                path = %path_for_write.display(),
                                error = %e,
                                "component cache: sidecar write failed"
                            );
                        } else {
                            tracing::debug!(
                                key = %key_hex,
                                path = %path_for_write.display(),
                                size = bytes.len(),
                                "component cache: sidecar written"
                            );
                        }
                    }
                    Err(e) => {
                        tracing::warn!(
                            key = %key_hex,
                            error = %e,
                            "component cache: Component::serialize failed"
                        );
                    }
                }
            });
        }

        Ok(Arc::new(CachedComponent {
            key: key.clone(),
            component,
            wasm_size: wasm.len(),
        }))
    }

    /// Precompile-and-write a `.cwasm` sidecar for `digest` without
    /// populating the in-memory tier.  Called from the
    /// artifact-ingestion path so the very first embedded cell that
    /// touches a freshly-uploaded artifact takes the ~1-2 ms
    /// deserialize path instead of the ~10 ms compile path.
    ///
    /// The `.cwasm` write is best-effort — a failure logs at warn
    /// and returns `Ok(())` because the raw bytes are already
    /// durable in `ArtifactCache`; the lazy compile path still
    /// works.
    pub async fn precompile_sidecar(&self, digest: &str, wasm: Arc<Vec<u8>>) -> Result<()> {
        let key = CacheKey::new(digest, self.fingerprint);
        let Some(path) = self.sidecar_path_for(&key) else {
            // No sidecar dir configured — treat as no-op.
            return Ok(());
        };
        if path.exists() {
            return Ok(());
        }
        let engine = self.engine.clone();
        let wasm_for_compile = wasm.clone();
        let key_hex = key.hex();
        let path_for_write = path.clone();
        let outcome = tokio::task::spawn_blocking(move || {
            let bytes = engine.precompile_component(&wasm_for_compile)?;
            atomic_write(&path_for_write, &bytes)
                .map_err(|e| anyhow::anyhow!("write cwasm: {}", e))?;
            anyhow::Ok(bytes.len())
        })
        .await;
        match outcome {
            Ok(Ok(sz)) => {
                tracing::debug!(
                    key = %key_hex,
                    path = %path.display(),
                    size = sz,
                    "component cache: precompile-on-ingest wrote sidecar"
                );
                Ok(())
            }
            Ok(Err(e)) => {
                tracing::warn!(
                    key = %key_hex,
                    error = %e,
                    "component cache: precompile-on-ingest failed"
                );
                Ok(())
            }
            Err(join_err) => {
                tracing::warn!(
                    key = %key_hex,
                    error = %join_err,
                    "component cache: precompile-on-ingest task join failed"
                );
                Ok(())
            }
        }
    }
}

/// Atomic write via a `<path>.tmp-<pid>` scratch + rename.  Prevents
/// a truncated sidecar from being observed by a concurrent
/// deserialize.
fn atomic_write(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let scratch = {
        let mut s = path.as_os_str().to_owned();
        s.push(format!(".tmp-{}", std::process::id()));
        PathBuf::from(s)
    };
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&scratch, bytes)?;
    std::fs::rename(&scratch, path)?;
    Ok(())
}

/// Compose the standard engine fingerprint for this crate's
/// [`crate::Runtime`] setup — wasmtime pkg version + the fixed set
/// of Config knobs `crate::engine::build_engine` sets.  Kept public
/// so `webmachine-execd` (which owns Runtime construction and cache
/// wiring in one place) reuses the same recipe.
pub fn default_engine_fingerprint() -> EngineFingerprint {
    // `env!("CARGO_PKG_VERSION")` here is this crate's version, not
    // wasmtime's — for wasmtime we use its published pkg version
    // through the transitive re-export path.  There is no ambient
    // "wasmtime version" const exposed by wasmtime's own crate, so
    // we bake in a manual identifier that we bump when we upgrade
    // (documented in supply-chain policy).  A mismatch is
    // self-healing: deserialize_file returns Err and the sidecar is
    // recompiled.
    EngineFingerprint::from_parts(
        // Wasmtime 45.x — bump this string on major upgrades to force
        // a workspace-wide sidecar recompile.
        "wasmtime-45",
        // The Config identifier baked into `build_engine`:
        // component_model=true, opt=Speed, consume_fuel=false,
        // epoch_interruption=true, memory_reservation=64MiB,
        // memory_guard_size=2MiB.
        "cm=true;opt=Speed;fuel=false;epoch=true;mres=64M;mguard=2M",
    )
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    // Minimal wasm component — the empty component.  Small enough to
    // compile in <1 ms; big enough to exercise the .cwasm write.
    //
    // The bytes below are the wat-compiled form of `(component)`.
    // Emitted via `wasmtime compile --emit-clif` on an earlier bring
    // up; verified round-trips as a valid `wasmtime::component::Component`.
    fn tiny_component_bytes() -> Vec<u8> {
        // `wasm-tools parse '(component)'` output — 10 bytes.
        // Layout: magic (4) || version (4) || component-layer marker (2)
        // 0x00 0x61 0x73 0x6d | 0x0d 0x00 0x01 0x00
        vec![
            0x00, 0x61, 0x73, 0x6d, 0x0d, 0x00, 0x01, 0x00,
        ]
    }

    fn build_test_engine() -> Engine {
        crate::engine::build_engine().expect("build engine")
    }

    #[tokio::test]
    async fn cache_hit_returns_same_arc() {
        let engine = build_test_engine();
        let cache = ComponentCache::new(
            engine,
            default_engine_fingerprint(),
            None, // in-memory only
        );
        let wasm = Arc::new(tiny_component_bytes());
        let digest = "blake3:aa";
        let first = cache
            .get_or_compile(digest, wasm.clone())
            .await
            .expect("first");
        let second = cache
            .get_or_compile(digest, wasm.clone())
            .await
            .expect("second");
        assert!(
            Arc::ptr_eq(&first, &second),
            "second get_or_compile must return the SAME Arc"
        );
        assert_eq!(
            cache.compile_count(),
            1,
            "compile probe must have fired exactly once"
        );
        assert_eq!(cache.len(), 1);
    }

    #[tokio::test]
    async fn cache_miss_compiles_and_writes_cwasm() {
        let engine = build_test_engine();
        let tmp = tempfile::tempdir().expect("tempdir");
        let cache = ComponentCache::new(
            engine.clone(),
            default_engine_fingerprint(),
            Some(tmp.path().to_path_buf()),
        );
        let wasm = Arc::new(tiny_component_bytes());
        let digest = "blake3:bb";

        // First call — miss on both tiers, cold compile.
        let first = cache
            .get_or_compile(digest, wasm.clone())
            .await
            .expect("first");
        let key = CacheKey::new(digest, cache.fingerprint());
        let sidecar = cache.sidecar_path_for(&key).expect("sidecar");

        // The sidecar write is best-effort and spawned on a
        // background task; give it a short window to land.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !sidecar.exists() {
            if std::time::Instant::now() > deadline {
                panic!("sidecar {} not written within 5s", sidecar.display());
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert_eq!(
            cache.compile_count(),
            1,
            "compile probe must have fired once for the cold miss"
        );

        // Evict the in-memory entry — the next call must fall
        // through to the .cwasm sidecar (the deserialize path) and
        // NOT bump the compile probe.
        assert!(cache.__evict(&key), "eviction must find the key");
        assert_eq!(cache.len(), 0);

        let second = cache
            .get_or_compile(digest, wasm.clone())
            .await
            .expect("second");
        assert!(
            !Arc::ptr_eq(&first, &second),
            "post-evict get must return a freshly-wrapped Arc"
        );
        assert_eq!(
            cache.compile_count(),
            1,
            "sidecar deserialize must NOT bump the compile probe"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn cache_concurrent_only_compiles_once() {
        let engine = build_test_engine();
        let cache = ComponentCache::new(
            engine,
            default_engine_fingerprint(),
            None,
        );
        let wasm = Arc::new(tiny_component_bytes());
        let digest = "blake3:cc".to_string();

        let mut joins = Vec::new();
        for _ in 0..10 {
            let c = cache.clone();
            let w = wasm.clone();
            let d = digest.clone();
            joins.push(tokio::spawn(async move {
                c.get_or_compile(&d, w).await.expect("concurrent get")
            }));
        }
        let mut arcs = Vec::new();
        for j in joins {
            arcs.push(j.await.expect("join"));
        }
        assert_eq!(arcs.len(), 10);
        for a in arcs.iter().skip(1) {
            assert!(
                Arc::ptr_eq(&arcs[0], a),
                "all racers must observe the same singleflight Arc"
            );
        }
        assert_eq!(
            cache.compile_count(),
            1,
            "singleflight must produce exactly one compile"
        );
    }

    #[tokio::test]
    async fn cache_wasmtime_version_in_key() {
        let engine = build_test_engine();
        let tmp = tempfile::tempdir().expect("tempdir");
        let fp_a = EngineFingerprint::from_parts("wasmtime-45", "cfg-A");
        let cache_a = ComponentCache::new(
            engine.clone(),
            fp_a,
            Some(tmp.path().to_path_buf()),
        );
        let wasm = Arc::new(tiny_component_bytes());
        let digest = "blake3:dd";
        let _ = cache_a
            .get_or_compile(digest, wasm.clone())
            .await
            .expect("compile under fp_a");
        // Wait for sidecar.
        let key_a = CacheKey::new(digest, fp_a);
        let sidecar_a = cache_a.sidecar_path_for(&key_a).expect("path");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !sidecar_a.exists() {
            if std::time::Instant::now() > deadline {
                panic!("sidecar_a not written");
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }

        // Now build a cache with a DIFFERENT fingerprint pointed at
        // the same sidecar dir.  Its lookup composes key_b which
        // hashes to a different path, so the fp_a sidecar is
        // ignored.
        let fp_b = EngineFingerprint::from_parts("wasmtime-46-hypothetical", "cfg-B");
        let cache_b = ComponentCache::new(
            engine.clone(),
            fp_b,
            Some(tmp.path().to_path_buf()),
        );
        assert_ne!(fp_a.hex(), fp_b.hex());
        let key_b = CacheKey::new(digest, fp_b);
        let sidecar_b = cache_b.sidecar_path_for(&key_b).expect("path");
        assert_ne!(sidecar_a, sidecar_b, "sidecars must be distinct per fp");
        assert!(
            !sidecar_b.exists(),
            "the fp_b sidecar must not exist yet — proving fp_a wrote a distinct file"
        );

        // A get_or_compile under fp_b must actually compile (probe
        // fires) — the fp_a sidecar is not considered.
        let _ = cache_b
            .get_or_compile(digest, wasm.clone())
            .await
            .expect("compile under fp_b");
        assert_eq!(
            cache_b.compile_count(),
            1,
            "fp_b compile probe must fire because fp_a sidecar is off-key"
        );
    }
}
