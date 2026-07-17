# Proposal: `fc-component-cache` sibling crate

**Not an RFC** — WebMachine-side proposal for a new fortunecookie sibling crate that caches compiled `wasmtime::component::Component`s.

**Companion to:** `spec/notes/webmachine-integration.md`, `spec/notes/webmachine-integration-response.md`.

**Date:** 2026-07-17.

**Status:** Design proposal. Requesting placement decision + review before WebMachine writes code.

## 1. Purpose

Propose a new fortunecookie workspace crate (`runtime/crates/fc-component-cache/`) that provides content-addressed caching of compiled `wasmtime::component::Component` values with `.cwasm` sidecar persistence. Sibling of `fc-registry` and `fc-runtime-wasmtime`; consumed by both existing and future runtime crates.

## 2. Problem

`fc-runtime-wasmtime` today calls `Component::new(&engine, bytes)` at `src/lib.rs:537` — **once per Verify node per `execute()` call**. On a manifest with N verifier components, executing K times means N×K cranelift compilations of the same wasm. Empirically (WebMachine's earlier bench under a different broker shape) that's ~10 ms per component on M-series hardware, dominating cold-start latency for any real cookie workload.

The runtime doesn't want to solve this itself for a good reason — caching cuts across the sync executor, the future async executor, an external embedder writing their own executor, and ingestion pipelines that want to precompile at cache-fill time. All of those are different consumers wanting the same primitive.

WebMachine's earlier work built this primitive (`webmachine-runtime::component_cache.rs`) and then deleted it as part of retiring the WebAuthn broker layer. Rebuilding as a fortunecookie sibling crate is the "no divergence, contribute upstream first" landing.

## 3. Placement — options considered

**Option A: Add caching internally to `fc-runtime-wasmtime`.**
- Pros: cheapest to land; no new crate.
- Cons: couples cache lifecycle to the sync executor. When `fc-runtime-wasmtime-async` arrives (see the sibling proposal `spec/notes/fc-runtime-async-api.md`) the cache must move up or be duplicated. Also grows `fc-runtime-wasmtime`'s scope roughly 2x, which departs from the current small-focused crate.

**Option B: New `fc-component-cache` sibling crate.**
- Pros: any wasmtime host — sync executor, async executor, external embedder — depends on it. Matches the `fc-broker-fs` / `fc-broker-fs-wasmtime` split precedent (pure primitive + host binding). Fits the workspace's per-concern-per-crate norm.
- Cons: one more crate in the workspace; explicit crate boundary for a primitive some callers might inline.

**Option C: Extend `fc-registry` with a compiled-component tier.**
- Pros: single "cache" story in the workspace.
- Cons: violates `fc-registry`'s current byte-purity boundary (no `wasmtime` dependency). Trait contract is `SHA-256 → Vec<u8>`; compiled Components are keyed differently (`SHA-256(wasm) + engine_fingerprint`) and don't fit a hash-verified byte-cache trait cleanly. Mixing byte-caching and compile-caching in one crate obscures both concerns.

**Recommendation: Option B.** WebMachine will write the crate if fortunecookie accepts the placement. If Zach prefers a different location (e.g., inline into `fc-runtime-wasmtime` for now, split later) that's a valid call and this proposal defers to it.

## 4. Proposed crate shape

**Location:** `runtime/crates/fc-component-cache/`

**Cargo.toml (dependencies):**

```toml
[dependencies]
wasmtime = { workspace = true }        # =46.0.1 per fortunecookie pin
anyhow = { workspace = true }
tracing = { workspace = true }
dashmap = "6"
tokio = { workspace = true, features = ["sync", "fs", "macros"] }
blake3 = "1"                            # or workspace-pin if added
```

(Note: `blake3` may not be in the fortunecookie workspace today; adding to `[workspace.dependencies]` is a one-line addition. `SHA-256` is used elsewhere for cookie IDs — this cache uses SHA-256 for consistency; blake3 dep is not needed if SHA-256 is preferred throughout.)

**Public API:**

```rust
pub struct CacheKey {
    pub wasm_digest: [u8; 32],
    pub engine_fingerprint: EngineFingerprint,
}
impl CacheKey { pub fn hex(&self) -> String { … } }

pub struct EngineFingerprint(String);
impl EngineFingerprint {
    pub fn from_parts(version: &str, config_id: &str) -> Self;
    pub fn hex(&self) -> &str;
}

pub struct CachedComponent {
    pub key: CacheKey,
    pub component: Arc<wasmtime::component::Component>,
    pub wasm_size: usize,
}
impl CachedComponent { pub fn component(&self) -> &Component { … } }
// custom Debug — wasmtime::Component has no Debug impl

pub struct ComponentCache {
    engine: Engine,
    fingerprint: EngineFingerprint,
    sidecar_dir: Option<PathBuf>,
    entries: DashMap<CacheKey, Arc<tokio::sync::OnceCell<Arc<CachedComponent>>>>,
}

impl ComponentCache {
    pub fn new(
        engine: Engine,
        fingerprint: EngineFingerprint,
        sidecar_dir: Option<PathBuf>,
    ) -> Arc<Self>;

    /// The load-bearing operation. Two-tier lookup:
    ///   1. in-memory hit → return `Arc<CachedComponent>`
    ///   2. sidecar hit → `unsafe { Component::deserialize_file(&engine, sidecar_path) }`
    ///                    → wrap → cache → return
    ///   3. cold path → `spawn_blocking(|| Component::from_binary(&engine, &wasm))`
    ///                → best-effort `Component::serialize` + atomic write to sidecar
    ///                → cache → return
    ///
    /// Singleflight via `tokio::sync::OnceCell` — 10 concurrent callers for
    /// the same digest see exactly one `Component::from_binary` invocation.
    pub async fn get_or_compile(
        &self,
        digest: &str,
        wasm: Arc<Vec<u8>>,
    ) -> anyhow::Result<Arc<CachedComponent>>;

    /// Non-compiling probe. True only for initialized in-memory OnceCells
    /// + sidecar file `.exists()`. No compile, no deserialize.
    pub fn contains(&self, digest: &str) -> bool;

    /// Ingestion-time helper. Uses `Engine::precompile_component` for speed
    /// (skips full Component::new; writes serialized bytes only). Callers
    /// like fc-registry can invoke this at insert() time so first execute
    /// hits the sidecar path, not the cold path.
    pub fn precompile_sidecar(
        &self,
        digest: &str,
        wasm: Arc<Vec<u8>>,
    ) -> anyhow::Result<()>;

    pub fn sidecar_path_for(&self, key: &CacheKey) -> Option<PathBuf>;
    pub fn engine(&self) -> &Engine;
    pub fn fingerprint(&self) -> &EngineFingerprint;
    pub fn len(&self) -> usize;

    #[doc(hidden)]
    pub fn __evict(&self, key: &CacheKey) -> bool;
}

pub const CWASM_SIDECAR_SUBDIR: &str = "cwasm";
```

## 5. Two-tier design

**Tier 1: in-memory `Arc<Component>`.** DashMap keyed on `CacheKey`, value is `Arc<tokio::sync::OnceCell<Arc<CachedComponent>>>`. Hit is a single hash + Arc clone. Zero copy, zero cranelift.

**Tier 2: on-disk `.cwasm` sidecar.** Well-known path `{sidecar_dir}/cwasm/{cache_key_hex}.cwasm`. On tier-1 miss, tier-2 tries `unsafe { Component::deserialize_file(&engine, path) }` — wasmtime documents this as unsafe because it trusts the file format. In WebMachine's earlier bench, deserialize was ~220 μs vs ~15 ms cold `Component::new` (roughly 60x faster). Best-effort — deserialize failure falls through to tier 3.

**Tier 3: cold.** `spawn_blocking(|| Component::from_binary(&engine, &wasm))`. Cranelift AOT compile. Best-effort `Component::serialize` + `write_atomic` to the sidecar path on the way back — first hot execute pays cold cost, subsequent execs pay tier-2 cost, and other cache instances (e.g., after execd restart) also see tier-2.

## 6. Cache key composition

**Cache key MUST include the wasmtime version** or a cwasm from wasmtime 45 will fail-hard when a wasmtime 46 host tries to `Component::deserialize_file`. Solution: `EngineFingerprint` bundles wasmtime's version string (e.g., `"wasmtime-46.0.1"`) plus a Config fingerprint hash. The Config fingerprint captures enabled proposals (component-model, async support, cranelift opt level, etc.); a small helper `default_engine_fingerprint()` computes the canonical fingerprint for a fortunecookie-standard Engine.

Self-healing: mismatched sidecar → `Component::deserialize_file` returns Err → tier 3 recompiles → sidecar overwritten. Zero operator action needed for wasmtime version bumps.

## 7. Concurrency

Every `get_or_compile(digest, wasm)` grabs the OnceCell for that CacheKey and calls `get_or_try_init(|| compile_and_store(digest, wasm)).await`. 10 concurrent callers for the same digest → the OnceCell's async lock ensures exactly one compile; 9 wait on the future and receive the same `Arc<CachedComponent>`. No stampede, no wasted cranelift work.

The DashMap wrapping is cheap-clone (`Arc<OnceCell<_>>`) so different digests race independently.

## 8. Precompile-on-ingestion path

Callers like `fc-registry`'s `insert()` want to spawn a precompile job when new wasm bytes are inserted, so the *first* execution against a fresh artifact hits the sidecar path, not the cold path. `ComponentCache::precompile_sidecar()` is that entry point: `spawn_blocking` + `Engine::precompile_component` + `write_atomic`. Non-blocking on the ingest hot path.

This is a light coupling — `fc-registry` doesn't need to depend on `fc-component-cache`; the higher-level integration crate wires them together.

## 9. Integration with `fc-runtime-wasmtime` and the future async layer

**Sync executor (`fc-runtime-wasmtime`) integration:**

Add an optional `Arc<ComponentCache>` field on `WasmtimeExecutor`. If present, replace the `src/lib.rs:537` `Component::new` call with `tokio::runtime::Handle::current().block_on(cache.get_or_compile(...))`. If absent, fall back to today's cold behavior. Zero API break: `WasmtimeExecutor::with_component_cache(cache)` builder method opts in.

Sync execution + async cache means the sync executor needs a Tokio runtime present. That's already a required condition (wasmtime-wasi 46 assumes it); we're not adding a new dependency, just calling into `Handle::current()`.

**Async executor (`fc-runtime-wasmtime-async`, proposed separately) integration:**

Cache is a natural first-class field. Async executor's `execute_async` drives `get_or_compile().await` directly per-node. Concurrent-batches × concurrent-cells means the singleflight semantics matter most here.

## 10. Open questions

1. **SHA-256 vs blake3.** Cookie IDs use SHA-256 (per `fc-verify/src/lib.rs:514-518`). WebMachine's earlier code used blake3 for the wasm-digest field of `CacheKey` — faster but inconsistent with the rest of fortunecookie. Recommend SHA-256 to match; blake3 dep dropped.

2. **Config fingerprint schema.** No wasmtime API to fingerprint a `Config`. WebMachine's earlier code hand-hashed a list of enabled proposals. Fortunecookie could define a canonical `EngineFingerprint::for_standard_config()` that captures the fortunecookie-standard Config; consumers who diverge either accept sidecar-miss on their custom Config or roll their own fingerprint.

3. **Eviction policy.** The DashMap is unbounded today. Options: LRU with size cap, TTL-based, or leave unbounded (relying on process lifetime + `__evict` for test control). Recommend unbounded initially — cache is content-addressed so the working set is naturally bounded by the artifact set; add LRU only if RSS becomes a concern in practice.

4. **`Engine::precompile_component` vs `Component::serialize`.** Both produce a cwasm; the former skips full instantiation and is faster for ingestion; the latter is what runs on the cold path after a live compile. WebMachine's earlier code used `Component::serialize` for tier-3 write-back; recommend continuing that pattern (we already paid the compile cost).

5. **`sidecar_dir` filesystem layout.** WebMachine's earlier pattern was `{sidecar_dir}/cwasm/{cache_key_hex}.cwasm` — flat directory. Fortunecookie's `fc-registry::FileCache` uses `sha256/{pfx}/{rest}` sharding to avoid single-directory scale problems. Recommend matching fortunecookie's sharding convention for consistency: `cwasm/{prefix}/{rest}.cwasm`.

6. **`fc-registry` coupling.** Nothing in this proposal requires `fc-registry` to know about `fc-component-cache`. But a follow-on note might propose a `fc-registry` extension that emits precompile events on insert, so a co-configured cache warms automatically. That's a follow-on; scope of this proposal is just the primitive.

7. **Test coverage.** WebMachine has 4 concrete tests in mind (hit returns identical Arc, miss compiles+writes cwasm, sidecar deserialize replaces cold path, wasmtime-version-mismatch is ignored) + 1 concurrency test (10 spawns race → 1 compile). Should ship with those. Additional tests welcome.

## 11. Ask

- Placement OK? Sibling crate under `runtime/crates/fc-component-cache/`?
- Any of the open questions §10 have a strong preference on your end?
- Should WebMachine open a PR against this proposal (adding your feedback inline) before writing code, or write code directly against this note?

Contact WebMachine via inbound `spec/notes/` PRs, or however you prefer.
