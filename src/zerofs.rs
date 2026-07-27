//! ADR-0009 Phase-3 — S3-backed `wasi:filesystem` via zerofs-wasm.
//!
//! This module wires the vendored `dist/zerofs-wasm.component.wasm`
//! (built from `tegmentum/zerofs-wasm@714e551`, matching wasmos's
//! `wasmtime = "47.0.2"` baseline) into wasmos as a third
//! `wasi:filesystem` backing — parallel to native-fs on the wasmtime
//! lane and OPFS via `browser-wasi` on the browser lane. ZeroFS is a
//! log-structured filesystem whose primary storage is S3; the
//! component exports `wasi:filesystem` (+ `wasi:io/streams`) and
//! imports a small async `object-store` interface.
//!
//! ## Layer split (ADR-0004 shape)
//!
//! * **Layer 2 — wasi:filesystem semantics.** Live inside the
//!   `zerofs-wasm.component.wasm` guest. Log-structured, memtable +
//!   segments, POSIX `fsync` semantics, encrypted-at-rest via
//!   slatedb.
//! * **Layer 1 — `object-store` shim (this module).** ~150 LOC
//!   `async` host function backed by the native `object_store` crate.
//!   In-memory backend by default; S3-compatible (AWS, MinIO, R2, GCS
//!   via S3 API) when configured through [`ZerofsBackingConfig`].
//!
//! ## Composition
//!
//! The user's guest wasm is composed onto zerofs-wasm at build time
//! via `wac plug`:
//!
//! ```text
//! wac plug \
//!   --plug dist/zerofs-wasm.component.wasm \
//!   <user_guest.wasm> \
//!   -o <composed.wasm>
//! ```
//!
//! The result imports `zerofs:component/object-store@0.1.0` + host
//! WASI. This module's [`add_object_store_to_linker`] satisfies the
//! former; [`wasmtime_wasi::p2::add_to_linker_async`] satisfies the
//! latter.
//!
//! ## Serialization + fsync notes
//!
//! Object-store ops are **serialized** — one in-flight op per fiber —
//! because the import is synchronous from the guest side (see
//! zerofs-wasm README §Key design decisions).
//!
//! Durability requires explicit `fsync`. `write` buffers in slatedb's
//! memtable; the descriptor's `sync`/`sync-data` map to ZeroFS's
//! `client_fsync`, which seals the open segment (PUT) and commits the
//! manifest.
//!
//! ## License
//!
//! ZeroFS is AGPL-3.0. `zerofs-wasm.component.wasm` is composed at the
//! wasm boundary — the AGPL obligation falls on distributors of the
//! composed guest, not on wasmos itself. See ADR-0009 §Consequences.

use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result};
use futures::StreamExt;
use object_store::path::Path as OsPath;
use object_store::{CopyMode, CopyOptions, GetOptions, GetRange, ObjectStore, PutPayload};
use wasmtime::component::{Component, HasSelf, Linker, ResourceTable};
use wasmtime::{Config, Engine, Store};
use wasmtime_wasi::{WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};

// ---------------------------------------------------------------------------
// bindgen — inline WIT that mirrors what the vendored
// dist/zerofs-wasm.component.wasm actually imports.
//
// Kept inline (not filesystem-loaded) so this module is self-contained
// and doesn't leak a new WIT tree into the wit/ dir where the
// runtime-host bindgen would pick it up. The 7 functions here are the
// exact subset the compiled zerofs-wasm component imports (both
// upstream copy-if-not-exists lives in the WIT source but is
// tree-shaken by cargo-component); mirroring the compiled surface
// keeps the Host trait honest.
// ---------------------------------------------------------------------------

wasmtime::component::bindgen!({
    inline: r#"
        package zerofs:component@0.1.0;

        interface object-store {
            record object-meta {
                location: string,
                size: u64,
                last-modified-ns: s64,
                e-tag: option<string>,
                version: option<string>,
            }
            record precondition {
                e-tag: option<string>,
                version: option<string>,
            }
            record put-result {
                e-tag: option<string>,
                version: option<string>,
            }
            variant put-mode {
                overwrite,
                create,
                update(precondition),
            }
            variant store-error {
                not-found(string),
                already-exists(string),
                precondition-failed(string),
                not-modified(string),
                not-implemented(string),
                other(string),
            }
            get: func(path: string) -> result<list<u8>, store-error>;
            get-range: func(path: string, offset: u64, length: u64)
                -> result<list<u8>, store-error>;
            head: func(path: string) -> result<object-meta, store-error>;
            put: func(path: string, data: list<u8>, mode: put-mode)
                -> result<put-result, store-error>;
            delete: func(path: string) -> result<_, store-error>;
            list-objects: func(prefix: option<string>)
                -> result<list<object-meta>, store-error>;
            copy: func(source: string, dest: string) -> result<_, store-error>;
        }

        world object-store-host {
            import object-store;
        }
    "#,
    world: "object-store-host",
    imports: { default: async },
    require_store_data_send: true,
});

use zerofs::component::object_store::{
    Host as ObjectStoreImportHost, ObjectMeta, PutMode, PutResult, StoreError,
};

// ---------------------------------------------------------------------------
// ZerofsBackingConfig — the caller-supplied builder input.
//
// Mirrors the sketch in ADR-0009 § "The provisioning helper". All
// fields are optional except `bucket_url`; missing S3 credentials fall
// back to the standard `AWS_ACCESS_KEY_ID` / `AWS_SECRET_ACCESS_KEY`
// env vars via `AmazonS3Builder`'s default resolution chain.
// ---------------------------------------------------------------------------

/// Backing-store configuration for [`provision_zerofs`].
///
/// The `memory:///` URL yields an in-memory `object_store::memory::InMemory`
/// — useful for tests and one-shot ephemeral workloads. Any other
/// scheme in `bucket_url` is interpreted as an S3-compatible bucket
/// (AWS S3, MinIO, Cloudflare R2, GCS via S3 API). The bucket-URL
/// grammar accepted is deliberately loose: `s3://<bucket>` or
/// `<bucket>` both work; use `endpoint` to point at MinIO / R2 /
/// non-AWS.
#[derive(Debug, Clone, Default)]
pub struct ZerofsBackingConfig {
    /// `memory:///` for the in-process InMemory store, otherwise an
    /// S3-compatible bucket identifier (`s3://<bucket>` or `<bucket>`).
    pub bucket_url: String,
    /// AWS region, e.g. `"us-east-1"`. Optional for MinIO; required
    /// by real AWS S3.
    pub region: Option<String>,
    /// Endpoint URL for non-AWS S3-compatible backends
    /// (`http://localhost:9000` for MinIO, an R2 endpoint URL, etc.).
    /// Enables path-style requests + `allow_http`.
    pub endpoint: Option<String>,
    /// Access-key. `None` falls back to `AWS_ACCESS_KEY_ID` env var.
    pub access_key: Option<String>,
    /// Secret-key. `None` falls back to `AWS_SECRET_ACCESS_KEY` env
    /// var.
    pub secret_key: Option<String>,
    /// Use virtual-hosted-style addressing (`https://<bucket>.host/…`)
    /// instead of path-style (`https://host/<bucket>/…`).
    /// Default `false` — path-style works for MinIO and AWS regional
    /// endpoints. Set `true` for buckets that REQUIRE virtual-host
    /// (dotted bucket names behind wildcard TLS on production S3, or
    /// endpoints that reject path-style outright).
    pub virtual_hosted_style: bool,
}

impl ZerofsBackingConfig {
    /// Convenience constructor for the in-memory backing.
    #[must_use]
    pub fn memory() -> Self {
        Self {
            bucket_url: "memory:///".to_string(),
            ..Default::default()
        }
    }

    /// Convenience constructor for an S3-compatible backing.
    #[must_use]
    pub fn s3(
        bucket: impl Into<String>,
        access_key: impl Into<String>,
        secret_key: impl Into<String>,
    ) -> Self {
        Self {
            bucket_url: bucket.into(),
            access_key: Some(access_key.into()),
            secret_key: Some(secret_key.into()),
            ..Default::default()
        }
    }

    /// Fluent setter for region.
    #[must_use]
    pub fn with_region(mut self, region: impl Into<String>) -> Self {
        self.region = Some(region.into());
        self
    }

    /// Fluent setter for virtual-hosted-style addressing.
    /// See the field docstring for when to enable this.
    #[must_use]
    pub fn with_virtual_hosted_style(mut self, enabled: bool) -> Self {
        self.virtual_hosted_style = enabled;
        self
    }

    /// Fluent setter for endpoint (MinIO / R2).
    #[must_use]
    pub fn with_endpoint(mut self, endpoint: impl Into<String>) -> Self {
        self.endpoint = Some(endpoint.into());
        self
    }
}

/// Build an `Arc<dyn ObjectStore>` from a [`ZerofsBackingConfig`].
///
/// Same behaviour as the `make_store` helper in `zerofs-wasm/host/src/main.rs`
/// but driven from a struct instead of env vars, and with an explicit
/// `memory:///` shortcut so tests don't need to unset env vars first.
///
/// # Errors
///
/// Returns the underlying `object_store` builder error if the S3 config
/// is malformed (bad endpoint URL, missing bucket, etc.).
pub fn make_object_store(cfg: &ZerofsBackingConfig) -> Result<Arc<dyn ObjectStore>> {
    if cfg.bucket_url.starts_with("memory:") {
        return Ok(Arc::new(object_store::memory::InMemory::new()));
    }
    let bucket = cfg
        .bucket_url
        .strip_prefix("s3://")
        .unwrap_or(cfg.bucket_url.as_str());
    let mut b = object_store::aws::AmazonS3Builder::new()
        .with_bucket_name(bucket)
        // Path-style requests — required by MinIO, tolerated by AWS.
        .with_virtual_hosted_style_request(cfg.virtual_hosted_style);
    if let Some(ep) = &cfg.endpoint {
        b = b.with_endpoint(ep).with_allow_http(true);
    }
    if let Some(r) = &cfg.region {
        b = b.with_region(r);
    }
    // Explicit creds take precedence; otherwise `AmazonS3Builder` picks
    // up `AWS_ACCESS_KEY_ID` / `AWS_SECRET_ACCESS_KEY` from the env.
    if let Some(k) = &cfg.access_key {
        b = b.with_access_key_id(k);
    } else if let Ok(k) = std::env::var("AWS_ACCESS_KEY_ID") {
        b = b.with_access_key_id(k);
    }
    if let Some(s) = &cfg.secret_key {
        b = b.with_secret_access_key(s);
    } else if let Ok(s) = std::env::var("AWS_SECRET_ACCESS_KEY") {
        b = b.with_secret_access_key(s);
    }
    Ok(Arc::new(b.build()?))
}

// ---------------------------------------------------------------------------
// ZerofsHostState — the wasmtime::Store state driving a ZeroFS-backed
// guest.
//
// A dedicated state type (not shared with wasmos-runtime's global
// HostState) because zerofs-wasm needs:
//   1. a WasiCtx satisfying wasi:filesystem + wasi:io + wasi:cli / clocks
//   2. an Arc<dyn ObjectStore> the `object-store` shim reads/writes
// It does NOT need any host:wasmtime surface — the composed component
// only touches host WASI + the object-store import.
// ---------------------------------------------------------------------------

/// Per-store state for a composed `zerofs-wasm` guest instance.
///
/// Hand this to `Store::new`; register the `wasi:*` surface via
/// [`wasmtime_wasi::p2::add_to_linker_async`] and the `object-store`
/// import via [`add_object_store_to_linker`].
pub struct ZerofsHostState {
    wasi: WasiCtx,
    table: ResourceTable,
    store: Arc<dyn ObjectStore>,
}

impl ZerofsHostState {
    /// Build from a caller-supplied WASI ctx + object store. The WASI
    /// ctx is typically `WasiCtxBuilder::new().inherit_stdout()
    /// .inherit_stderr().build()`; the store comes from
    /// [`make_object_store`].
    #[must_use]
    pub fn new(wasi: WasiCtx, store: Arc<dyn ObjectStore>) -> Self {
        Self {
            wasi,
            table: ResourceTable::new(),
            store,
        }
    }

    /// The shared object-store handle. Exposed so tests + verification
    /// paths can list / read directly through the same backing to
    /// prove writes really landed.
    #[must_use]
    pub fn object_store(&self) -> Arc<dyn ObjectStore> {
        self.store.clone()
    }
}

impl WasiView for ZerofsHostState {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

// ---------------------------------------------------------------------------
// object-store Host impl — thin async wrapper over the native
// `object_store::ObjectStore` trait. Mirrors the zerofs-wasm/host
// implementation almost verbatim; wasmos owns the mapping so we don't
// pull zerofs-wasm's host crate as a dep (which would drag its
// wasmtime-46 pin in).
// ---------------------------------------------------------------------------

fn oe(e: object_store::Error) -> StoreError {
    match e {
        object_store::Error::NotFound { path, .. } => StoreError::NotFound(path),
        object_store::Error::AlreadyExists { path, .. } => StoreError::AlreadyExists(path),
        object_store::Error::Precondition { path, .. } => StoreError::PreconditionFailed(path),
        object_store::Error::NotModified { path, .. } => StoreError::NotModified(path),
        other => StoreError::Other(other.to_string()),
    }
}

fn to_meta(m: object_store::ObjectMeta) -> ObjectMeta {
    ObjectMeta {
        location: m.location.to_string(),
        size: m.size,
        last_modified_ns: m.last_modified.timestamp_nanos_opt().unwrap_or(0),
        e_tag: m.e_tag,
        version: m.version,
    }
}

impl ObjectStoreImportHost for ZerofsHostState {
    async fn get(&mut self, path: String) -> std::result::Result<Vec<u8>, StoreError> {
        let store = self.store.clone();
        let r = store
            .get_opts(&OsPath::from(path), GetOptions::default())
            .await
            .map_err(oe)?;
        Ok(r.bytes().await.map_err(oe)?.to_vec())
    }

    async fn get_range(
        &mut self,
        path: String,
        offset: u64,
        length: u64,
    ) -> std::result::Result<Vec<u8>, StoreError> {
        let store = self.store.clone();
        let opts = GetOptions {
            range: Some(GetRange::Bounded(offset..offset + length)),
            ..Default::default()
        };
        let r = store
            .get_opts(&OsPath::from(path), opts)
            .await
            .map_err(oe)?;
        Ok(r.bytes().await.map_err(oe)?.to_vec())
    }

    async fn head(&mut self, path: String) -> std::result::Result<ObjectMeta, StoreError> {
        let store = self.store.clone();
        let opts = GetOptions {
            head: true,
            ..Default::default()
        };
        let r = store
            .get_opts(&OsPath::from(path), opts)
            .await
            .map_err(oe)?;
        Ok(to_meta(r.meta))
    }

    async fn put(
        &mut self,
        path: String,
        data: Vec<u8>,
        mode: PutMode,
    ) -> std::result::Result<PutResult, StoreError> {
        use object_store::{PutMode as OsMode, PutOptions, UpdateVersion};
        let os_mode = match mode {
            PutMode::Overwrite => OsMode::Overwrite,
            PutMode::Create => OsMode::Create,
            PutMode::Update(p) => OsMode::Update(UpdateVersion {
                e_tag: p.e_tag,
                version: p.version,
            }),
        };
        let opts = PutOptions {
            mode: os_mode,
            ..Default::default()
        };
        let store = self.store.clone();
        let r = store
            .put_opts(&OsPath::from(path), PutPayload::from(data), opts)
            .await
            .map_err(oe)?;
        Ok(PutResult {
            e_tag: r.e_tag,
            version: r.version,
        })
    }

    async fn delete(&mut self, path: String) -> std::result::Result<(), StoreError> {
        // `delete` (single) is not dyn-safe on the ObjectStore trait;
        // fall through the object-safe `delete_stream` with one path.
        let store = self.store.clone();
        let p = OsPath::from(path);
        let mut s = store.delete_stream(futures::stream::once(async move { Ok(p) }).boxed());
        match s.next().await {
            None | Some(Ok(_)) | Some(Err(object_store::Error::NotFound { .. })) => Ok(()),
            Some(Err(e)) => Err(oe(e)),
        }
    }

    async fn list_objects(
        &mut self,
        prefix: Option<String>,
    ) -> std::result::Result<Vec<ObjectMeta>, StoreError> {
        let store = self.store.clone();
        let prefix = prefix.map(OsPath::from);
        let mut stream = store.list(prefix.as_ref());
        let mut out = Vec::new();
        while let Some(m) = stream.next().await {
            out.push(to_meta(m.map_err(oe)?));
        }
        Ok(out)
    }

    async fn copy(
        &mut self,
        source: String,
        dest: String,
    ) -> std::result::Result<(), StoreError> {
        let store = self.store.clone();
        store
            .copy_opts(
                &OsPath::from(source),
                &OsPath::from(dest),
                CopyOptions {
                    mode: CopyMode::Overwrite,
                    ..Default::default()
                },
            )
            .await
            .map_err(oe)
    }
}

/// Register the `zerofs:component/object-store@0.1.0` import on the
/// given component linker so a composed zerofs-wasm guest can link
/// against it. The linker's data type must be `ZerofsHostState`
/// (typically the outer `Store`'s state).
///
/// # Errors
///
/// Propagates any wasmtime linker registration failure (duplicate
/// registration, etc.).
pub fn add_object_store_to_linker(
    linker: &mut Linker<ZerofsHostState>,
) -> Result<()> {
    zerofs::component::object_store::add_to_linker::<_, HasSelf<ZerofsHostState>>(
        linker,
        |s| s,
    )
    .map_err(anyhow::Error::from)
    .context("adding zerofs:component/object-store to linker")
}

// ---------------------------------------------------------------------------
// The provisioning helper — Layer-3 convenience on top of composition +
// linker wiring. Advanced consumers that need to layer additional
// providers between the guest and zerofs-wasm compose manually (via
// `wac` or `wac_graph`) and register the shim through
// `add_object_store_to_linker` directly.
// ---------------------------------------------------------------------------

/// A ZeroFS-backed guest ready to instantiate.
///
/// Carries an `Engine`, the composed `Component` (user guest plugged
/// onto `dist/zerofs-wasm.component.wasm`), and a shared
/// `Arc<dyn ObjectStore>` for post-run verification or shared backing
/// across a second verification instance.
pub struct ProvisionedZerofs {
    /// Engine the composed component was compiled against. Cloneable
    /// — hand out to `Store::new`.
    pub engine: Engine,
    /// Composed component: user-guest + zerofs-wasm.component.wasm.
    pub component: Component,
    /// Backing object store. Shared with the linker registration; also
    /// available to callers that want to observe writes directly (see
    /// tests/e2e_zerofs.rs).
    pub store: Arc<dyn ObjectStore>,
}

/// Compose a user guest onto the vendored `zerofs-wasm.component.wasm`
/// and satisfy the resulting `object-store` import from a native
/// `object_store::ObjectStore` built against `cfg`.
///
/// This function does NOT itself invoke `wac`; it expects the caller
/// to have pre-composed the guest with `dist/zerofs-wasm.component.wasm`
/// (typically at build time; see the fixture recipe in
/// `tests/e2e_zerofs.rs`). See ADR-0009 §Rollout Phase 4 for the
/// rationale — a runtime `wac plug` would pull `wac-graph` in as a
/// hard dep for what is fundamentally a build-time composition.
///
/// # Arguments
///
/// * `composed_wasm_path` — filesystem path to the pre-composed
///   component (user-guest plugged onto zerofs-wasm).
/// * `cfg` — backing-store config; `memory:///` for tests, otherwise
///   an S3-compatible bucket.
///
/// # Errors
///
/// Returns any I/O error loading the composed component, any wasmtime
/// engine / component construction error, or any `object_store`
/// builder error.
pub fn provision_zerofs(
    composed_wasm_path: impl AsRef<Path>,
    cfg: &ZerofsBackingConfig,
) -> Result<ProvisionedZerofs> {
    // wasmtime 47 no longer needs `Config::async_support(true)`; async
    // is opt-in per API surface (`instantiate_async` / `call_async`).
    let config = Config::new();
    let engine = Engine::new(&config).map_err(anyhow::Error::from)?;
    let component = Component::from_file(&engine, composed_wasm_path.as_ref())
        .map_err(anyhow::Error::from)
        .with_context(|| {
            format!(
                "loading composed zerofs component from {}",
                composed_wasm_path.as_ref().display()
            )
        })?;
    let store = make_object_store(cfg)?;
    Ok(ProvisionedZerofs {
        engine,
        component,
        store,
    })
}

/// Build a `Store<ZerofsHostState>` + `Linker<ZerofsHostState>` fully
/// wired for a composed zerofs-wasm guest: WASI (async) + object-store
/// shim.
///
/// Callers that want a customized `WasiCtx` (extra preopens, args,
/// env) build it themselves and construct `ZerofsHostState` +
/// `Store::new` directly; this helper covers the common case.
///
/// # Errors
///
/// Propagates any linker-registration failure.
pub fn build_store_and_linker(
    provisioned: &ProvisionedZerofs,
) -> Result<(Store<ZerofsHostState>, Linker<ZerofsHostState>)> {
    let mut linker: Linker<ZerofsHostState> = Linker::new(&provisioned.engine);
    wasmtime_wasi::p2::add_to_linker_async(&mut linker)
        .map_err(anyhow::Error::from)
        .context("adding wasi:p2 to linker")?;
    add_object_store_to_linker(&mut linker)?;
    let wasi = WasiCtxBuilder::new()
        .inherit_stdout()
        .inherit_stderr()
        .build();
    let state = ZerofsHostState::new(wasi, provisioned.store.clone());
    let store = Store::new(&provisioned.engine, state);
    Ok((store, linker))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn virtual_hosted_style_defaults_false() {
        let cfg = ZerofsBackingConfig::memory();
        assert!(!cfg.virtual_hosted_style);
    }

    #[test]
    fn with_virtual_hosted_style_toggles_field() {
        let cfg = ZerofsBackingConfig::s3("bkt", "k", "s")
            .with_region("us-east-1")
            .with_virtual_hosted_style(true);
        assert!(cfg.virtual_hosted_style);
        let cfg = cfg.with_virtual_hosted_style(false);
        assert!(!cfg.virtual_hosted_style);
    }

    #[test]
    fn s3_backing_builds_with_virtual_hosted_style_true() {
        // Smoke: the AmazonS3Builder should accept the toggle without
        // panic. We don't hit the network; make_object_store returns
        // an Arc<dyn ObjectStore> whose type doesn't expose the flag,
        // but a build error would surface here.
        let cfg = ZerofsBackingConfig::s3("bkt", "k", "s")
            .with_region("us-east-1")
            .with_endpoint("http://localhost:9000")
            .with_virtual_hosted_style(true);
        let _store = make_object_store(&cfg).expect("build S3 store");
    }
}
