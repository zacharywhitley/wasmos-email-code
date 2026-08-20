//! Host implementation of the `host:wasmtime` phase-1 WIT world.
//!
//! Guest components import interfaces from the `host:wasmtime` package to
//! drive a nested `wasmtime::*` runtime; this crate satisfies those imports.
//!
//! ## Public API surface (slice 5+)
//!
//! - [`bootstrap::init`] — the supported zero-argument entry point.
//!   Returns a [`bootstrap::System`] carrying the boot record and a
//!   live [`sql::SqlService`] with the catalog projections
//!   materialized.
//! - [`bootstrap::init_with`] — the options-carrying entry (ADR-0027).
//!   Custom-linker embedders pass their own
//!   `Arc<dyn LinkerBuilder<HostState>>` here to boot through the
//!   supported API while still populating the linker with their own
//!   cap set.
//! - [`configuration`], [`projections`], [`sql`], [`analytics`] —
//!   the WIT-adjacent Rust surfaces the boot flow assembles.
//!
//! ## Low-level API — deprecated at crate root, supported at [`internal`]
//!
//! [`HostState`] / [`caps`] / [`add_all_to_linker`] and friends are
//! `HostState`-shaped primitives every custom `LinkerBuilder<HostState>`
//! impl needs to reach for. They are `#[deprecated(since = "0.2.0")]`
//! **at the crate root** to steer new callers to
//! [`bootstrap::init_with`], and re-exported via [`internal`] as the
//! permanent supported low-level route with no deprecation attached.
//!
//! ADR-0027 resolves the earlier "removal in 2.0 is conditional"
//! posture: the two candidates (grow `init` a `LinkerBuilder` hook;
//! un-deprecate `internal::*`) are complementary, not competing —
//! both landed. `init_with` is the entry point; `internal::*` is the
//! toolbox a `LinkerBuilder` reaches for. See
//! `docs/adr/ADR-0027-bootstrap-linker-builder-hook.md`.

// Silence deprecation warnings from wasmos-runtime's OWN internal
// uses of the deprecated low-level items — bootstrap.rs +
// wasip2_host.rs + configuration.rs + host_kv.rs + continuity.rs +
// http_streaming.rs + zerofs.rs + boot.rs + host_invocation.rs all
// still touch HostState / caps / etc. as implementation detail.
// External callers still see the warnings normally; this attribute
// only affects the current crate.
#![allow(deprecated)]

// libc::poll / socket / dup / WSAPoll FFI in src/wasip2_host.rs;
// std::env::{set,remove}_var in src/sql_extensions/discover.rs
// (2024-edition unsafe wrappers). See workspace Cargo.toml
// [workspace.lints.rust] block for the full allowlist.
#![allow(unsafe_code)]

use wasmtime::component::{HasData, Linker, Resource, ResourceTable};

fn wt_err<E: std::error::Error + Send + Sync + 'static>(e: E) -> wasmtime::Error {
    wasmtime::Error::from(e)
}

/// Admission-controller loader — embeds a wasm admission controller
/// (typically FortuneCookie's `fc-admission.wasm`) and invokes its
/// wasmos:admission/control::admit export from the wasmos runtime
/// before workload instantiation. See `docs/adr/ADR-0002-fc-admission-
/// integration.md` § Concrete integration § wasmos-side call site.
pub mod admission;

/// Streaming HTTP primitive backing the (not-yet-wired) Layer-1 WIT
/// interface `wasmos:host/http-streaming` per ADR-0003 §Streaming +
/// ADR-0004. Rust primitive is real (reqwest async + `bytes_stream()`);
/// WIT wiring is deferred until wasmtime exposes a public
/// `HostStream`/`HostFuture` surface. See module docs for the full
/// status matrix.
pub mod http_streaming;

/// Boot-time entry point for the ADR 0001 Layer 3 resolver. Native
/// embedders call [`boot::resolve_from_wasms`] at process start with
/// a [`boot::CapabilitySet`] and the adapter wasm byte-slices they've
/// loaded; the module extracts each adapter's `wasmos-provider-
/// manifest` custom section, hands the whole thing to the resolver's
/// pure algorithm, and returns a [`boot::Resolved`] binding graph.
/// Zero engine dependency — parsing runs entirely on `wasmparser`.
pub mod boot;

/// ADR-0009 Phase-3 — S3-backed `wasi:filesystem` via the vendored
/// `dist/zerofs-wasm.component.wasm`. Provides the `object-store`
/// Layer-1 host shim (thin async wrapper over the native
/// `object_store` crate) and the [`zerofs::provision_zerofs`]
/// Layer-3 convenience for wiring a composed guest against an
/// S3-compatible bucket (AWS S3, MinIO, R2, GCS via S3 API) or an
/// in-process `InMemory` store for tests. See ADR-0009 for the layer
/// split and the composition rationale.
pub mod zerofs;

/// Layer-1 `wasmos:host/kv` primitive backed by
/// `wasm_continuity_kv_backend::KvStore`. Registered on the linker
/// via [`caps::host_kv`]; the store lives on
/// [`HostState::host_kv`].
pub mod host_kv;

/// ADR-0018 runtime-attested per-invocation surfaces
/// (`wasmos:host/invocation-context@0.1.0` +
/// `wasmos:host/audit-scope@0.1.0`). Registered on the linker via
/// [`caps::host_invocation`]; the ambient scope lives on
/// [`HostState::invocation_scope`] and is bound by the runtime
/// before every wasm-guest export invocation (see
/// [`host_invocation::InvocationScopeGuard`] for the RAII shape).
pub mod host_invocation;

/// ADR-0025 S1 — identity-addressed transport registry.
/// Runtime-side skeleton for `wasmos:host/network`: the
/// [`host_network::TransportProvider`] trait, the
/// [`host_network::TransportRegistry`] that consults registered
/// providers in bootstrap-declared order, and
/// [`host_network::NullTransport`] as a well-defined default.
///
/// S1 ships infrastructure only — no wasmtime linker registration
/// yet. The `bindgen!` block + `caps::host_network` follow-up will
/// wire the resource-shaped `connection` type once the async host
/// impl is written. Real transport providers (iroh, ...) live in
/// out-of-tree crates per ADR-0025 §Decision.
pub mod host_network;

/// Layer-2 continuity surface — host impls of
/// `wasmos:continuity/substrate` and `wasmos:continuity/kv`. Backed
/// by [`continuity::ContinuityCtx`], which itself wraps
/// `wasm-continuity`'s substrate driver, KV profile, fence guard,
/// and audit sink. Registered via [`caps::continuity`].
pub mod continuity;

/// Native wasmtime host impl of `wasip2:host/primitives` +
/// `wasmos:runtime/timers`. Backs `wasi-p3-*-cm` componentized
/// adapters from the sibling `wasi-rs` repo when they run on wasmtime
/// (rather than on Endive / WAMR / a browser). Registered via
/// [`caps::wasip2_host`] and [`caps::wasmos_runtime_timers`].
pub mod wasip2_host;

/// Host-side resolver for `wasmos:configuration/provider@1.0.0`
/// components. Slice 2 scaffolding for the zero-argument bootstrap
/// arc — additive; existing embedders continue to construct
/// [`HostState`] directly.
pub mod configuration;

/// Native Rust `ProjectionProvider` trait mirroring
/// `wasmos:relational-projection/provider@1.0.0`, plus a first
/// concrete provider ([`projections::SystemProjections`]) publishing
/// the initial `wasmos.system` / `wasmos.runtime` / `wasmos.components`
/// relations. Slice 3 scaffolding — the SQL execution engine that
/// dispatches SELECT queries to registered providers lands in
/// slice 4.
pub mod projections;

/// Task #21 — `wasmos.providers.discovered` SQL projection over the
/// runtime-owned [`wasmos_capability::ProviderRegistry`] carried on
/// [`bootstrap::System`]. Wires the F5 platform-crate discovery
/// output (and any other consumer that lands
/// `wasmos_capability::Provider` rows via
/// [`bootstrap::System::register_providers`]) into a SELECT-visible
/// catalogue instead of leaving it as a boot-log-only signal.
pub mod providers_projection;

/// Native SQL service — slice 4 of the SQL-system-interface arc.
/// Fronts SQLink's sqlite-component-core wrapper for SELECT
/// execution and dispatches queries against registered
/// [`projections::ProjectionProvider`]s. First real end-to-end
/// SELECT against the catalog projections landed in slice 3.
pub mod sql;

/// Slice 9c-2a — scaffolding for WASM-authored DuckDB extensions
/// layered onto [`sql::SqlService`]'s owned `duckdb::Connection`
/// via `ducklink-runtime`'s wasm-component loader. Stage 9c-2a
/// carries only the types + boot-discovery walk; live wasm loading
/// + DuckDB registration land in Stages 9c-2b/c respectively.
/// See module docs for the staged breakdown.
pub mod sql_extensions;

/// ADR-0011 Slice-S5 — bootstrap-side helpers that resolve the
/// authority's genesis-policy source, construct an
/// [`wasmos_capability_authority::CapabilityAuthority`] behind an
/// in-memory [`wasmos_capability_authority::SqliteGrantStore`], and
/// vend the resulting `Arc` to the boot graph. Lives on the
/// runtime side (not the authority crate) so the runtime → authority
/// arrow closes without a production workspace cycle. See module
/// docs for the file-backed-store + `GenesisPolicy::Recovery`
/// deferrals.
pub mod capability_authority_boot;

/// ADR-0026 §Rollout F.6e step 3 (2026-08-12) — WasmCm-lane
/// counterpart to [`grants_introspect`]. Registers a host-provider
/// for `wasmcm:host/grants-introspect@0.1.0` with the runtime-guest
/// (via [`wasmcm_cm_host::component_runtime::RuntimeGuest`]'s F.6e
/// step 2 surface), threading per-instance grants into closures that
/// serialize `list<grant>` / `bool` via the runtime-guest codec's
/// tagged wire. F.6e step 4 wires this from the F.4b WasmCm arm.
pub mod grants_introspect_provider;

/// ADR-0026 §Rollout F.6c — [`grants_introspect`]: guest-facing
/// grants introspection interface (`wasmos:host/grants-introspect`).
/// Ultimate workloads instantiated via
/// `wasmos.components.instantiate(caps: [...])` import this to
/// enumerate their own router-resolved grants from inside the
/// sandbox. Populated per instance by the runtime linker builder;
/// empty for pre-F.6c / no-caps instances (the interface still
/// resolves cleanly). Native lane only today — WasmCm lane
/// deferred as F.6d (needs runtime-guest host-callback dispatch).
pub mod grants_introspect;

/// ADR-0026 §S3 — [`capability_translation::WasmosCapabilityRouter`]:
/// wasmos-runtime's impl of `wasmcm_cm_host::CapabilityRouter`.
/// Translates WIT `capability{name, scope}` records into ADR-0012
/// cap-strings, consults [`crate::HostState`]-shared
/// [`wasmos_capability_authority::CapabilityAuthority::check`] for
/// the invoking principal, and returns a `TranslatedCap` on Permit
/// or a `RouterError::Denied` on Deny. Attach via
/// [`wasmcm_cm_host::CoreEngineView::capability_router`] so
/// guest-driven `component-runtime.instantiate(caps)` calls flow
/// through the authority instead of the default RejectAll behavior.
pub mod capability_translation;

/// Bootstrap-side helpers for Chronos store selection —
/// [`chronos_boot::load_chronos_storage_path`] parses the
/// `chronos.storage_path` key out of the configuration-provider
/// body so the boot flow can choose between a file-backed
/// [`wasmos_chronos::store_sqlite::SqliteStore`] and the default
/// in-memory store.
pub mod chronos_boot;

/// ADR-0021 Slice C.2b — the runtime's implementation of the
/// [`wasmos_component_manager::LinkerBuilder<HostState>`] trait the
/// component manager's `new_with_linker` constructor consumes.
///
/// Registers exactly `wasmos:host/timers` today — the smallest
/// Layer-1 surface, matching §Rollout §C.2b's "no HTTP client, no
/// I/O tables" scope. C.2c will fold in the rest of `add_all_to_linker`
/// (network, KV, invocation-context, etc.) once the CM's async lane
/// is settled.
///
/// Cycle discipline: the builder trait is defined in
/// `wasmos-component-manager`; the impl lives here (where `HostState`
/// is defined) so no new arrow crosses into `wasmos-runtime`.
pub mod component_manager_boot;

/// ADR-0016 Phase 3 — audit-sink construction and the
/// tenant/stream binding policy. Bootstrap resolves the
/// operator-declared audit storage path + tenant, constructs the
/// process-wide `Arc<dyn AuditSink>`, and vends a per-consumer
/// [`wasmos_audit::ScopedAuditSink`] to each subsystem via
/// [`audit_boot::scoped_sink`]. Until Phase 2b's `SecureLogSink`
/// lands the base sink is always [`wasmos_audit::NullAuditSink`],
/// warned on both the "no config" and "config present, provider
/// pending" branches. See the module doc for the
/// `{tenant}:audit:{component-id}` mapping policy + the rejected
/// shared-stream alternative.
pub mod audit_boot;

/// Concrete [`wasmos_audit::SecureLogBackend`] wiring — composes
/// the native `~/git/secure-log/` Rust API
/// ([`secure_log::NativeSecureLog`] over
/// [`secure_log_sqlite::SqliteSecureLogStore`] with
/// [`secure_log::encoder::CborEncoder`]) under a `Mutex`. Consumed
/// by [`audit_boot::build_audit_wiring`] when
/// `[audit].storage_path` is configured. See the module docstring
/// for the composition diagram and the fail-closed error mapping.
pub mod audit_secure_log;

/// Zero-argument WasmOS bootstrap — slice 5 of the arc. Public
/// `init()` entry point returns a [`bootstrap::System`] handle
/// carrying the boot record + a live SqlService with the catalog
/// projections materialized. Non-breaking; existing embedders
/// keep the [`HostState`] builder path.
pub mod bootstrap;

/// Bootstrap-side re-entrant [`wasmos_sql_types::dispatcher::ProcedureDispatcher`]
/// backed by a [`std::sync::Weak`] handle to the boot-time
/// SqlService. Wired into the scheduler's driver task via
/// [`wasmos_scheduler::SchedulerEngine::set_dispatcher`] after
/// `build_service_graph` finishes so a scheduler firing routes
/// through the SqlService's dispatch surface under the same
/// central capability check an external CALL would go through.
/// See the module docs for the SqlService → scheduler-provider →
/// engine → dispatcher cycle-breaking rationale.
pub mod scheduler_dispatcher;

/// Analytical projection provider — slice 8. Publishes empty
/// `wasmos_history.*` + `telemetry.*` schemas as the placeholder
/// shape that DuckLink integration will plug into. Proves the
/// SqlService's multi-provider path works.
pub mod analytics;

/// Native Rust `ProcedureProvider` trait mirroring
/// `wasmos:sql-procedure/provider@1.0.0` — slice 11. The interface
/// real service crates (component manager, capability authority,
/// scheduler) will implement to publish CALL-invokable
/// administrative operations to the SQL catalog.
pub mod procedures;

/// Opt-in low-level API — the acknowledged migration target for
/// callers of the pre-init() `HostState` / `caps::*` /
/// `add_all_to_linker` shape. Deprecated in place at the crate
/// root and re-exported here so external callers can rename their
/// imports to signal they've read the deprecation. Slated for
/// removal in wasmos-runtime 2.0; see `internal` module docs.
pub mod internal;

/// Per-store state for guest-created wasmtime stores.
///
/// Holds a preview-1 WASI ctx so any core-wasm module the guest instantiates
/// via the linker can import `wasi_snapshot_preview1.*`. Starts empty; the
/// guest customizes it through `wasi-ctx-builder`.
#[deprecated(
    since = "0.2.0",
    note = "Use bootstrap::init_with(BootstrapOptions::default().with_linker_builder(...)) for supported embedding, or wasmos_runtime::internal::GuestStoreState for the permanent low-level API. See ADR-0027."
)]
pub struct GuestStoreState {
    /// Preview-1 WASI ctx used by any core-wasm module the guest instantiates
    /// via the (core) linker. Customized by wasi-ctx-builder.attach-to.
    wasi: wasmtime_wasi::p1::WasiP1Ctx,
    /// Preview-2 WASI ctx used by any component the guest instantiates via
    /// the component linker. Currently defaults to an empty ctx; customizing
    /// it via WIT is a follow-up phase.
    wasi_p2: wasmtime_wasi::WasiCtx,
    /// Backing resource table for the preview-2 WASI ctx (streams, files,
    /// pollables, sockets, etc.).
    wasi_p2_table: wasmtime::component::ResourceTable,
    /// Resource limits enforced by wasmtime when the guest tries to grow
    /// memories/tables or instantiate more modules than allowed. Rebuilt on
    /// each `store.set-limits` call by the guest.
    limits: wasmtime::StoreLimits,
    /// Bootstrap ctx COPIED from the outer HostState at store creation.
    /// Lets a nested target (loaded via adapter-wasmtime's inner linker)
    /// call `host:bootstrap.get-artifact` and see the SAME artifacts the
    /// outer CLI populated. Without this, CP-routed execution of targets
    /// that import host:bootstrap fell through to the ambient wasmtime
    /// path — see manifest-runner's fallback log.
    pub bootstrap: BootstrapCtx,
    /// Cap ctx COPIED from the outer HostState at store creation. Same
    /// story as `bootstrap` — the nested target's `host:caps.granted`
    /// query sees what the outer embedder registered.
    pub caps: CapsCtx,
    /// Grants ctx COPIED from the outer HostState at store creation.
    /// Same story as `bootstrap` / `caps` — the nested target's
    /// `host:grants.list-grants` query sees what the outer admission
    /// decision materialised.
    pub grants: GrantsCtx,
}

impl GuestStoreState {
    pub fn new() -> Self {
        Self {
            wasi: wasmtime_wasi::WasiCtxBuilder::new().build_p1(),
            wasi_p2: wasmtime_wasi::WasiCtxBuilder::new().build(),
            wasi_p2_table: wasmtime::component::ResourceTable::new(),
            limits: wasmtime::StoreLimits::default(),
            bootstrap: BootstrapCtx::default(),
            caps: CapsCtx::default(),
            grants: GrantsCtx::default(),
        }
    }

    /// Build a GuestStoreState that inherits the outer host's
    /// bootstrap, caps, and grants context. Called from
    /// `HostStore::new` so every store the guest creates via
    /// `host:wasmtime/store` sees what the CLI (or any outer embedder)
    /// populated.
    pub fn with_outer_ctx(bootstrap: BootstrapCtx, caps: CapsCtx, grants: GrantsCtx) -> Self {
        Self {
            wasi: wasmtime_wasi::WasiCtxBuilder::new().build_p1(),
            wasi_p2: wasmtime_wasi::WasiCtxBuilder::new().build(),
            wasi_p2_table: wasmtime::component::ResourceTable::new(),
            limits: wasmtime::StoreLimits::default(),
            bootstrap,
            caps,
            grants,
        }
    }
}

impl wasmtime_wasi::WasiView for GuestStoreState {
    fn ctx(&mut self) -> wasmtime_wasi::WasiCtxView<'_> {
        wasmtime_wasi::WasiCtxView {
            ctx: &mut self.wasi_p2,
            table: &mut self.wasi_p2_table,
        }
    }
}

impl Default for GuestStoreState {
    fn default() -> Self {
        Self::new()
    }
}

// Substitute the bindgen-generated marker types with real wasmtime types so
// each resource can be stored directly in a `ResourceTable`.
pub type HostEngine = wasmtime::Engine;
pub type HostEngineConfig = wasmtime::Config;
pub type HostStore = wasmtime::Store<GuestStoreState>;
pub type HostModule = wasmtime::Module;
pub type HostInstance = wasmtime::Instance;
pub type HostWasmFunc = wasmtime::Func;
pub type HostWasmMemory = wasmtime::Memory;
pub type HostWasmTable = wasmtime::Table;
pub type HostWasmGlobal = wasmtime::Global;
pub type HostLinker = wasmtime::Linker<GuestStoreState>;
/// Backing state for the WIT `wasi-ctx-builder` resource. Keeps preferences
/// in a plain struct so a single `attach-to` call can build both a
/// preview-1 ctx (for core-wasm modules) and a preview-2 ctx (for nested
/// components) from the same guest-configured intent. WasiCtxBuilder's
/// `build()` / `build_p1()` are one-shot; using a preferences struct dodges
/// that restriction cleanly.
#[derive(Default)]
pub struct HostWasiCtxBuilder {
    inherit_stdin: bool,
    inherit_stdout: bool,
    inherit_stderr: bool,
    inherit_env: bool,
    args: Vec<String>,
    envs: Vec<(String, String)>,
}

impl HostWasiCtxBuilder {
    fn to_wasmtime_builder(&self) -> wasmtime_wasi::WasiCtxBuilder {
        let mut b = wasmtime_wasi::WasiCtxBuilder::new();
        if self.inherit_stdin {
            b.inherit_stdin();
        }
        if self.inherit_stdout {
            b.inherit_stdout();
        }
        if self.inherit_stderr {
            b.inherit_stderr();
        }
        if self.inherit_env {
            b.inherit_env();
        }
        for a in &self.args {
            b.arg(a);
        }
        for (k, v) in &self.envs {
            b.env(k, v);
        }
        b
    }
}
pub type HostComponent = wasmtime::component::Component;
pub type HostComponentLinker = wasmtime::component::Linker<GuestStoreState>;
pub type HostComponentInstance = wasmtime::component::Instance;
pub type HostComponentFunc = wasmtime::component::Func;
pub type HostCache = wasmtime::Cache;
pub type HostSharedMemory = wasmtime::SharedMemory;
pub type HostStructType = wasmtime::StructType;
pub type HostStructRefPre = wasmtime::StructRefPre;
pub type HostStructRef = wasmtime::OwnedRooted<wasmtime::StructRef>;
pub type HostArrayType = wasmtime::ArrayType;
pub type HostArrayRefPre = wasmtime::ArrayRefPre;
pub type HostArrayRef = wasmtime::OwnedRooted<wasmtime::ArrayRef>;
pub type HostExternRef = wasmtime::OwnedRooted<wasmtime::ExternRef>;
pub type HostAnyRef = wasmtime::OwnedRooted<wasmtime::AnyRef>;

/// Concrete storage backing the `wasmos:host/websocket/connection`
/// resource per ADR-0007 §Layer-1. Wraps a sync `tungstenite::WebSocket`
/// behind an `Arc<Mutex>` so each op can be moved into
/// `tokio::task::spawn_blocking` and mutate the socket without stalling
/// the async host method.
pub struct HostWebsocketConnection {
    inner: std::sync::Arc<
        std::sync::Mutex<
            tungstenite::WebSocket<tungstenite::stream::MaybeTlsStream<std::net::TcpStream>>,
        >,
    >,
}

impl HostWebsocketConnection {
    fn new(
        ws: tungstenite::WebSocket<tungstenite::stream::MaybeTlsStream<std::net::TcpStream>>,
    ) -> Self {
        Self {
            inner: std::sync::Arc::new(std::sync::Mutex::new(ws)),
        }
    }
    fn arc(
        &self,
    ) -> std::sync::Arc<
        std::sync::Mutex<
            tungstenite::WebSocket<tungstenite::stream::MaybeTlsStream<std::net::TcpStream>>,
        >,
    > {
        self.inner.clone()
    }
}

wasmtime::component::bindgen!({
    path: "wit",
    world: "runtime-host",
    // Mark the three interfaces that host hot-spot operations as `async` so
    // their bodies can `.await` real wasmtime async APIs (call_async,
    // instantiate_async). Every other interface stays sync — their bodies
    // don't do anything worth awaiting.
    //
    // `wasmos:host/timers` is async so `wait-for-nanos` /
    // `wait-until-nanos` route through `tokio::time::sleep(...).await`
    // (inside `spawn_blocking` to match the salvaged pattern from the
    // archive) instead of blocking a tokio worker thread with
    // `std::thread::sleep`.
    //
    // `wasmos:host/http` is async so `fetch` can drive
    // `reqwest::blocking::Client` through
    // `tokio::task::spawn_blocking(...).await` without stalling a
    // worker for the duration of the HTTP round-trip.
    imports: {
        "host:wasmtime/refs": async,
        "host:wasmtime/component": async,
        "host:wasmtime/linker": async,
        "host:wasmtime/instance": async,
        "wasmos:host/timers@0.1.0": async,
        "wasmos:host/http@0.1.0": async,
        "wasmos:host/http-streaming@0.1.0": async,
        "wasmos:host/websocket@0.1.0": async,
    },
    with: {
        "host:wasmtime/engine.engine": HostEngine,
        "host:wasmtime/config.engine-config": HostEngineConfig,
        "host:wasmtime/store.store": HostStore,
        "host:wasmtime/module.module": HostModule,
        "host:wasmtime/instance.instance": HostInstance,
        "host:wasmtime/refs.wasm-func": HostWasmFunc,
        "host:wasmtime/refs.extern-ref": HostExternRef,
        "host:wasmtime/refs.any-ref": HostAnyRef,
        "host:wasmtime/instance.wasm-memory": HostWasmMemory,
        "host:wasmtime/instance.wasm-table": HostWasmTable,
        "host:wasmtime/instance.wasm-global": HostWasmGlobal,
        "host:wasmtime/linker.linker": HostLinker,
        "host:wasmtime/wasi.wasi-ctx-builder": HostWasiCtxBuilder,
        "host:wasmtime/component.component": HostComponent,
        "host:wasmtime/component.component-linker": HostComponentLinker,
        "host:wasmtime/component.component-instance": HostComponentInstance,
        "host:wasmtime/component.component-func": HostComponentFunc,
        "host:wasmtime/cache.cache": HostCache,
        "host:wasmtime/threads.shared-memory": HostSharedMemory,
        "host:wasmtime/gc-heap.struct-type": HostStructType,
        "host:wasmtime/gc-heap.struct-ref-pre": HostStructRefPre,
        "host:wasmtime/gc-heap.struct-ref": HostStructRef,
        "host:wasmtime/gc-heap.array-type": HostArrayType,
        "host:wasmtime/gc-heap.array-ref-pre": HostArrayRefPre,
        "host:wasmtime/gc-heap.array-ref": HostArrayRef,
        // ADR-0007 Layer-1 — WebSocket resource backed by a sync
        // `tungstenite::WebSocket` behind an Arc<Mutex>.
        "wasmos:host/websocket.connection": HostWebsocketConnection,
    },
});

/// Bindings for the `control-plane-actor` world — an actor-shaped
/// guest that exports `host:control-plane/lifecycle`. Native embedders
/// invoke `ControlPlaneActor::instantiate_async`, then drive
/// `init` / `handle` / `shutdown` through
/// `bindings.host_control_plane_lifecycle().call_*()`.
///
/// Separate `bindgen!` call — the runtime-host world has NO exports;
/// this world DOES. Same host imports, different Rust binding type.
pub mod actor {
    wasmtime::component::bindgen!({
        path: "wit",
        world: "control-plane-actor",
        with: {
            "host:wasmtime/config.engine-config": super::HostEngineConfig,
            "host:wasmtime/engine.engine": super::HostEngine,
            "host:wasmtime/store.store": super::HostStore,
            "host:wasmtime/module.module": super::HostModule,
            "host:wasmtime/instance.instance": super::HostInstance,
            "host:wasmtime/refs.wasm-func": super::HostWasmFunc,
            "host:wasmtime/refs.extern-ref": super::HostExternRef,
            "host:wasmtime/refs.any-ref": super::HostAnyRef,
            "host:wasmtime/instance.wasm-memory": super::HostWasmMemory,
            "host:wasmtime/instance.wasm-table": super::HostWasmTable,
            "host:wasmtime/instance.wasm-global": super::HostWasmGlobal,
            "host:wasmtime/linker.linker": super::HostLinker,
            "host:wasmtime/wasi.wasi-ctx-builder": super::HostWasiCtxBuilder,
            "host:wasmtime/component.component": super::HostComponent,
            "host:wasmtime/component.component-linker": super::HostComponentLinker,
            "host:wasmtime/component.component-instance": super::HostComponentInstance,
            "host:wasmtime/component.component-func": super::HostComponentFunc,
            "host:wasmtime/cache.cache": super::HostCache,
            "host:wasmtime/threads.shared-memory": super::HostSharedMemory,
            "host:wasmtime/gc-heap.struct-type": super::HostStructType,
            "host:wasmtime/gc-heap.struct-ref-pre": super::HostStructRefPre,
            "host:wasmtime/gc-heap.struct-ref": super::HostStructRef,
            "host:wasmtime/gc-heap.array-type": super::HostArrayType,
            "host:wasmtime/gc-heap.array-ref-pre": super::HostArrayRefPre,
            "host:wasmtime/gc-heap.array-ref": super::HostArrayRef,
            // ADR-0007 Layer-1 — WebSocket resource, same substitution
            // as the outer runtime-host bindgen.
            "wasmos:host/websocket.connection": super::HostWebsocketConnection,
        },
        imports: {
            "host:wasmtime/refs": async,
            "host:wasmtime/component": async,
            "host:wasmtime/linker": async,
            "host:wasmtime/instance": async,
            "wasmos:host/timers@0.1.0": async,
            "wasmos:host/http@0.1.0": async,
            "wasmos:host/http-streaming@0.1.0": async,
        },
        // Guest exports are async so the CLI can `.await` init/handle/
        // shutdown/inspect. Without this, calls return sync `Result`,
        // which loses the whole point of running under a tokio runtime.
        exports: { default: async },
    });
}

/// Bindings for the `control-plane-frontend` world — a guest
/// component that EXPORTS `wasmos:runtime/{types,control,run}`
/// and imports `host:wasmtime` on the host side.
///
/// Native embedders (e.g. `manifest-runner`) invoke
/// `ControlPlaneFrontend::instantiate_async` and drive the target
/// through `bindings.wasmos_runtime_control().{runtime,component,
/// instance}_*()` — the portable runtime frontend, not host:wasmtime
/// directly.
pub mod frontend {
    wasmtime::component::bindgen!({
        path: "wit",
        world: "control-plane-frontend",
        with: {
            "host:wasmtime/config.engine-config": super::HostEngineConfig,
            "host:wasmtime/engine.engine": super::HostEngine,
            "host:wasmtime/store.store": super::HostStore,
            "host:wasmtime/module.module": super::HostModule,
            "host:wasmtime/instance.instance": super::HostInstance,
            "host:wasmtime/refs.wasm-func": super::HostWasmFunc,
            "host:wasmtime/refs.extern-ref": super::HostExternRef,
            "host:wasmtime/refs.any-ref": super::HostAnyRef,
            "host:wasmtime/instance.wasm-memory": super::HostWasmMemory,
            "host:wasmtime/instance.wasm-table": super::HostWasmTable,
            "host:wasmtime/instance.wasm-global": super::HostWasmGlobal,
            "host:wasmtime/linker.linker": super::HostLinker,
            "host:wasmtime/wasi.wasi-ctx-builder": super::HostWasiCtxBuilder,
            "host:wasmtime/component.component": super::HostComponent,
            "host:wasmtime/component.component-linker": super::HostComponentLinker,
            "host:wasmtime/component.component-instance": super::HostComponentInstance,
            "host:wasmtime/component.component-func": super::HostComponentFunc,
            "host:wasmtime/cache.cache": super::HostCache,
            "host:wasmtime/threads.shared-memory": super::HostSharedMemory,
            "host:wasmtime/gc-heap.struct-type": super::HostStructType,
            "host:wasmtime/gc-heap.struct-ref-pre": super::HostStructRefPre,
            "host:wasmtime/gc-heap.struct-ref": super::HostStructRef,
            "host:wasmtime/gc-heap.array-type": super::HostArrayType,
            "host:wasmtime/gc-heap.array-ref-pre": super::HostArrayRefPre,
            "host:wasmtime/gc-heap.array-ref": super::HostArrayRef,
            // ADR-0007 Layer-1 — WebSocket resource, same substitution
            // as the outer runtime-host bindgen.
            "wasmos:host/websocket.connection": super::HostWebsocketConnection,
        },
        imports: {
            "host:wasmtime/refs": async,
            "host:wasmtime/component": async,
            "host:wasmtime/linker": async,
            "host:wasmtime/instance": async,
            "wasmos:host/timers@0.1.0": async,
            "wasmos:host/http@0.1.0": async,
            "wasmos:host/http-streaming@0.1.0": async,
        },
        // Guest exports are async so callers can `.await` runtime.new
        // → component.from-bytes → instance.from-component →
        // instance.invoke without blocking the tokio runtime.
        exports: { default: async },
    });
}

/// Bindings for the `manifest-seed` world — a guest component that
/// EXPORTS `wasmos:manifest/seed.describe` and returns the typed
/// `deployment-manifest` record. Native embedders (e.g.
/// `manifest-runner`) use this to detect a seed, instantiate it,
/// and unmarshal the record without touching JSON.
pub mod seed {
    wasmtime::component::bindgen!({
        path: "wit",
        world: "wasmos:manifest/manifest-seed",
        exports: { default: async },
    });
}

use host::wasmtime as w;
use w::refs::Val;
use w::trap::{BacktraceFrame, TrapCode};
use w::types::{Error, Mutability, ValType};

/// State the outer `wasmtime::Store<HostState>` carries around.
///
/// Guest-created engines, configs, stores, modules, instances, funcs, memories,
/// tables, and globals live in `table`. Linkers live in `linker_table` — a
/// separate table so that a method needing `&mut Linker` and `&mut Store`
/// simultaneously (e.g. linker-driven instantiation) can borrow one from each
/// without conflicting on a single `ResourceTable`.
///
/// `wasi` + `wasi_table` back a preview-2 `WasiView` impl so a guest component
/// running directly in the outer store can import `wasi:cli/*`, `wasi:io/*`,
/// etc. Used only when the embedder grants `caps::wasi_p2` — the fields exist
/// but stay default-empty otherwise.
///
/// # Concurrency
///
/// `HostState` is `Send`. Embedders wanting to run multiple guest components
/// concurrently on a multi-threaded tokio runtime should:
///
/// * Share a single `wasmtime::Engine` across all workers — `Engine` is
///   `Clone` + internally `Arc`-backed, cheap to hand out. Compiled
///   `Component` / `Module` / `Cache` values are similarly `Clone`.
/// * Give **each** guest its own `Store<HostState>`, its own `Linker`, and
///   its own `HostState`. `ResourceTable`, `WasiCtx`, and `StoreLimits` are
///   not designed to be shared across concurrent stores.
/// * Spawn workers with `tokio::spawn` under a `#[tokio::main(flavor =
///   "multi_thread")]` runtime; every host method the guest can hit is
///   `async fn` on the hot-spot interfaces (refs / component / linker /
///   instance), so awaits inside a worker do not block the whole scheduler.
///
/// See `tests/phase1.rs::phase12_2_multi_thread_concurrent_stores` for a
/// worked example.
#[deprecated(
    since = "0.2.0",
    note = "Use bootstrap::init_with(BootstrapOptions::default().with_linker_builder(...)) for supported embedding, or wasmos_runtime::internal::HostState for the permanent low-level API (which every LinkerBuilder<HostState> impl needs by name). See ADR-0027."
)]
pub struct HostState {
    table: ResourceTable,
    linker_table: ResourceTable,
    /// GC-heap resources (OwnedRooted<StructRef|ArrayRef|ExternRef|AnyRef>,
    /// StructRefPre, ArrayRefPre) live here so a method can borrow one of
    /// these AND grab a `&mut Store` from `stores` at the same time.
    gc_table: ResourceTable,
    /// Guest-created wasmtime::Store<GuestStoreState> resources. Kept in
    /// their own table so `&mut Store` and `&mut ResourceTable` (either
    /// `table` or `gc_table`) can be held simultaneously — needed for
    /// typed-refs `val` conversion which resolves handles from tables and
    /// then calls `to_rooted(store)`.
    stores: ResourceTable,
    wasi: wasmtime_wasi::WasiCtx,
    wasi_table: ResourceTable,
    /// Optional resource limits enforced on the *outer* wasmtime::Store<HostState>.
    /// The embedder writes this once via wasmtime::Store::limiter; it's
    /// separate from the inner-store limits configured via WIT
    /// (`GuestStoreState.limits`).
    pub outer_limits: wasmtime::StoreLimits,
    /// One-shot handoff state exposed via `host:bootstrap`. Populated
    /// by the embedder before instantiation via [`HostState::with_bootstrap`]
    /// or the setters. Default is empty (no artifacts, no args).
    pub bootstrap: BootstrapCtx,
    /// Caps taxonomy exposed via `host:caps`. Records the SET of cap
    /// names the embedder committed to registering on the linker.
    /// Populated by the embedder via [`HostState::with_caps`] or the
    /// setters. Default is empty.
    pub caps: CapsCtx,
    /// Structured per-interface grants exposed via `host:grants`.
    /// Records the grants an admission decision materialised for this
    /// instance. Populated by the embedder via
    /// [`HostState::with_grants`] or the setters. Default is empty.
    pub grants: GrantsCtx,
    /// WAMR-backend state — only present under `--features wamr`.
    /// Carries a ResourceTable for WAMR-side resource handles
    /// (Runtime, Module, Instance, Function). Populated by
    /// `caps::wamr` when it registers host:wamr bindings on a
    /// linker.
    #[cfg(feature = "wamr")]
    pub wamr: host_wamr::HostState,
    /// wasmtime Engine — required when the embedder wires wasmcm-host
    /// caps ([`caps::wasmcm_host`] / [`caps::wasmcm_component_runtime`]).
    /// Populated via [`HostState::with_engine`]; None otherwise.
    pub wasmcm_engine: Option<wasmtime::Engine>,
    /// Persistent runtime-guest handle, cloned into every
    /// `CoreEngineHostView` produced by the `wasmcm:host/component-runtime`
    /// linker registration. Populated via [`HostState::with_runtime_guest`].
    pub wasmcm_runtime_guest: Option<wasmcm_cm_host::component_runtime::RuntimeGuest>,
    /// Ambient dispatcher registry shared with the wasmcm:host/core-engine
    /// linker. Populated when the embedder wires [`caps::wasmcm_host`];
    /// enables function-binding imports on `core-engine.instantiate`.
    pub wasmcm_dispatchers: Option<wasmcm_cm_host::DispatcherRegistry>,
    /// Dedicated ResourceTable for wasmcm-host resources (Module, Instance,
    /// Function, Memory, Table, Global, GuestDispatch, Component). Kept
    /// separate from the other tables so borrow-check works when a
    /// wasmcm-host op runs alongside other host ops.
    pub wasmcm_table: ResourceTable,
    /// Continuity substrate wiring surfaced through
    /// `wasmos:continuity/substrate` + `wasmos:continuity/kv`.
    /// `None` when the embedder hasn't opted in — the linker
    /// registrations in [`caps::continuity`] still succeed, they just
    /// return an `internal` error on first call. Populate via
    /// [`HostState::with_continuity`].
    pub continuity: Option<continuity::ContinuityCtx>,
    /// Layer-1 KV primitive backing `wasmos:host/kv`. Same opt-in
    /// story as `continuity` — populate via [`HostState::with_host_kv`]
    /// (or its default via [`HostState::with_default_host_kv`]).
    pub host_kv: Option<host_kv::HostKvCtx>,
    /// ADR-0025 identity-addressed transport backing
    /// `wasmos:host/network`. `None` until the embedder attaches a
    /// context via [`HostState::with_host_network`]; the linker
    /// registration in [`caps::host_network`] still succeeds and
    /// `connect` returns [`host_network::NetworkError::Unresolved`]
    /// while the field is empty.
    pub host_network: Option<host_network::HostNetworkCtx>,
    /// Preopens + fd table backing the fs-* leaves of
    /// `wasip2:host/primitives`. Populate preopens via
    /// [`HostState::with_preopens`]; the fd table starts empty and
    /// grows on `fs-open` calls. See [`wasip2_host::Wasip2FsCtx`].
    pub wasip2_fs: wasip2_host::Wasip2FsCtx,
    /// ADR-0018 ambient invocation scope. Bound by the runtime
    /// before invoking any wasm-guest export (typically via the
    /// [`host_invocation::InvocationScopeGuard`] RAII helper) and
    /// cleared on return — including on error / panic — so
    /// previous-call identity never leaks into the next call.
    /// `None` on the boot path and when no guest invocation is in
    /// flight; the `wasmos:host/invocation-context.current()` and
    /// `wasmos:host/audit-scope.current-stream-id()` impls return
    /// empty-value defaults in that state per ADR-0018.
    pub invocation_scope: Option<host_invocation::InvocationScope>,
    /// ADR-0018 §Rollout follow-up — the audit tenant this
    /// `HostState` was booted against, captured here so per-call
    /// mint sites do not have to plumb `tenant` separately from the
    /// audit sink. Populated by the embedder at boot from
    /// [`crate::audit_boot::AuditWiring::tenant`] (or via
    /// [`Self::with_audit_tenant`]); defaults to
    /// [`crate::audit_boot::DEFAULT_AUDIT_TENANT`] when the embedder
    /// omits the setter.
    ///
    /// [`host_invocation::mint_scope_with_current_tenant`] reads
    /// this field so a call-site can mint an invocation scope
    /// without threading tenant through every helper signature.
    /// The existing [`host_invocation::mint_invocation_scope`]
    /// still takes `tenant` explicitly for embedders who override
    /// per invocation.
    pub audit_tenant: String,
    /// ADR-0026 §Rollout F.6c — per-instance grants the router
    /// resolved at instantiate time. Populated by
    /// [`Self::with_instance_grants`] (via the runtime linker
    /// builder's `build_store_state_with_grants` path); empty
    /// vector for instances created via the pre-F.6c backward-compat
    /// path. Consumed by the `wasmos:host/grants-introspect` impl
    /// (see [`crate::grants_introspect`]).
    ///
    /// Distinct from the sibling [`Self::grants`] field which
    /// carries the `host:grants/grants` (query-side) context — that
    /// interface pre-dates ADR-0026 and speaks per-workload cap
    /// admission, not authority-resolved grant introspection.
    pub instance_grants: Vec<grants_introspect::GuestGrant>,
}

/// State backing the `host:bootstrap` interface. Zero-value default:
/// no artifacts, no args.
#[derive(Default, Debug, Clone)]
pub struct BootstrapCtx {
    /// Artifact table — name → (role + digest + bytes).
    pub artifacts: std::collections::BTreeMap<String, BootstrapArtifact>,
    /// argv-analogue.
    pub args: Vec<String>,
}

/// One entry in [`BootstrapCtx::artifacts`].
#[derive(Debug, Clone)]
pub struct BootstrapArtifact {
    pub role: String,
    pub digest: String,
    pub bytes: Vec<u8>,
}

/// State backing the `host:caps` interface. Contains cap names —
/// convention matches the `caps::*` module (`"wasi-p2"`, `"gc"`,
/// `"component"`, etc.). The embedder is trusted to keep this in sync
/// with what they actually registered on the linker; the interface
/// only REPORTS grants, it doesn't enforce them.
#[derive(Default, Debug, Clone)]
pub struct CapsCtx {
    pub granted: std::collections::BTreeSet<String>,
}

/// State backing the `host:grants` interface. Holds the structured
/// per-interface capability grants an admission decision materialised
/// before this instance was instantiated. Populated by the embedder
/// (typically wiring the output of an admission controller into this
/// vector) via [`HostState::with_grants`] or the setters. Default is
/// empty.
///
/// Grants here are admission-system-agnostic — the `provenance` field
/// carries opaque bytes so a FortuneCookie admission controller,
/// another RFC-shaped one, or an ad-hoc embedder policy all populate
/// the same interface.
#[derive(Default, Debug, Clone)]
pub struct GrantsCtx {
    pub grants: Vec<EffectiveGrant>,
}

/// Canonical WIT identity of an interface. Mirrors the WIT record
/// `interface-id` in `host:grants@0.1.0`.
///
/// Renders as `namespace:package/interface@version` via
/// [`Self::canonical`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct InterfaceId {
    pub namespace: String,
    pub package: String,
    pub interface: String,
    pub version: String,
}

impl InterfaceId {
    pub fn canonical(&self) -> String {
        format!(
            "{}:{}/{}@{}",
            self.namespace, self.package, self.interface, self.version
        )
    }
}

/// Typed key/value narrowing constraint attached to a grant. Mirrors
/// the WIT variant `constraint` in `host:grants@0.1.0`.
///
/// Each variant carries `(key, value)` as a tuple, matching the WIT
/// `tuple<string, X>` payload of the corresponding case.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Constraint {
    StringValue(String, String),
    BytesValue(String, Vec<u8>),
    IntegerValue(String, i64),
    BooleanValue(String, bool),
    ListStringValue(String, Vec<String>),
}

/// One materialised per-interface grant. Mirrors the WIT record
/// `effective-grant` in `host:grants@0.1.0`.
///
/// `provenance` is intentionally opaque bytes — the admission system
/// that produced this grant chose the encoding. FortuneCookie writes
/// FC-0014 canonical CBOR carrying cookie-id + signers +
/// delegation-chain; other admission systems write their own format;
/// embedders staging grants by hand may leave it `None`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectiveGrant {
    pub interface: InterfaceId,
    pub resource: Option<String>,
    pub operations: Vec<String>,
    pub constraints: Vec<Constraint>,
    pub expires_at: Option<i64>,
    pub provenance: Option<Vec<u8>>,
}

impl HostState {
    pub fn new() -> Self {
        Self::with_wasi(wasmtime_wasi::WasiCtxBuilder::new().build())
    }

    /// Construct with a preconfigured preview-2 WASI ctx. The embedder builds
    /// its own `WasiCtxBuilder` (stdio inheritance, args, env, preopens,
    /// etc.), calls `.build()`, and hands the result here. Native embedders
    /// only — a WASM guest can't legitimately construct a `WasiCtx`.
    pub fn with_wasi(ctx: wasmtime_wasi::WasiCtx) -> Self {
        Self {
            table: ResourceTable::new(),
            linker_table: ResourceTable::new(),
            gc_table: ResourceTable::new(),
            stores: ResourceTable::new(),
            wasi: ctx,
            wasi_table: ResourceTable::new(),
            outer_limits: wasmtime::StoreLimits::default(),
            bootstrap: BootstrapCtx::default(),
            caps: CapsCtx::default(),
            grants: GrantsCtx::default(),
            #[cfg(feature = "wamr")]
            wamr: host_wamr::HostState::new(),
            wasmcm_engine: None,
            wasmcm_runtime_guest: None,
            wasmcm_dispatchers: None,
            wasmcm_table: ResourceTable::new(),
            continuity: None,
            host_kv: None,
            host_network: None,
            wasip2_fs: wasip2_host::Wasip2FsCtx::default(),
            // ADR-0018 — no scope bound until the runtime wraps
            // a guest export invocation. See
            // `host_invocation::InvocationScopeGuard::install`
            // for the RAII bind-site shape.
            invocation_scope: None,
            // ADR-0018 §Rollout — captured at construction so
            // per-call mint sites do not have to plumb `tenant`
            // separately from the audit sink. Defaults to the
            // `default` tenant; embedders override via
            // `HostState::with_audit_tenant` after reading
            // `AuditWiring::tenant` at boot.
            audit_tenant: crate::audit_boot::DEFAULT_AUDIT_TENANT.to_string(),
            // ADR-0026 §Rollout F.6c — empty grants list by
            // default; the F.6c native-lane wiring populates via
            // `HostState::with_instance_grants` at instantiate.
            instance_grants: Vec::new(),
        }
    }

    /// Capture the audit tenant this `HostState` was booted against.
    /// Called by the embedder at boot from
    /// [`crate::audit_boot::AuditWiring::tenant`] so per-invocation
    /// mint sites can read it via
    /// [`host_invocation::mint_scope_with_current_tenant`] rather
    /// than plumbing tenant separately from the audit sink.
    #[must_use]
    pub fn with_audit_tenant(mut self, tenant: impl Into<String>) -> Self {
        self.audit_tenant = tenant.into();
        self
    }

    /// Currently-configured audit tenant. See
    /// [`Self::with_audit_tenant`] for the boot-time capture site
    /// and [`host_invocation::mint_scope_with_current_tenant`] for
    /// the convenience helper that reads it.
    #[must_use]
    pub fn audit_tenant(&self) -> &str {
        &self.audit_tenant
    }

    /// Attach a preopen list to the wasip2:host fs surface. Each
    /// entry is a (guest-visible name, host path) pair; the guest
    /// sees the name via `fs-preopen-name(index)` and the host side
    /// resolves `fs-open(dir, path)` under the corresponding path
    /// when `dir` is that index.
    ///
    /// Existing fs fd-table entries are left in place; only the
    /// preopen list is replaced.
    #[must_use]
    pub fn with_preopens(mut self, preopens: Vec<(String, std::path::PathBuf)>) -> Self {
        self.wasip2_fs.preopens = preopens;
        self
    }

    /// Attach a continuity context. Required before
    /// [`caps::continuity`] host impls surface real behaviour — the
    /// linker registration itself always succeeds, but calls to
    /// `substrate.verify-active` / `kv.apply` etc. return `internal`
    /// while this field is `None`.
    #[must_use]
    pub fn with_continuity(mut self, ctx: continuity::ContinuityCtx) -> Self {
        self.continuity = Some(ctx);
        self
    }

    /// Attach a pre-built [`host_kv::HostKvCtx`]. Same opt-in story
    /// as [`with_continuity`](Self::with_continuity).
    #[must_use]
    pub fn with_host_kv(mut self, ctx: host_kv::HostKvCtx) -> Self {
        self.host_kv = Some(ctx);
        self
    }

    /// Convenience — attach a default (empty) KV primitive context.
    #[must_use]
    pub fn with_default_host_kv(self) -> Self {
        self.with_host_kv(host_kv::HostKvCtx::new())
    }

    /// Attach a pre-built [`host_network::HostNetworkCtx`]. Same
    /// opt-in story as [`with_host_kv`](Self::with_host_kv) — the
    /// linker registration always succeeds; guests that call
    /// `connect` before this is attached see
    /// [`host_network::NetworkError::Unresolved`].
    #[must_use]
    pub fn with_host_network(mut self, ctx: host_network::HostNetworkCtx) -> Self {
        self.host_network = Some(ctx);
        self
    }

    /// Convenience — attach a default (empty) network context.
    /// Provider registration happens on the returned ctx's
    /// [`host_network::HostNetworkCtx::registry`].
    #[must_use]
    pub fn with_default_host_network(self) -> Self {
        self.with_host_network(host_network::HostNetworkCtx::new())
    }

    /// Attach a wasmtime Engine so the wasmcm-host linker registrations
    /// have something to compile against. Required before
    /// [`caps::wasmcm_host`] / [`caps::wasmcm_component_runtime`] work.
    pub fn with_engine(mut self, engine: wasmtime::Engine) -> Self {
        self.wasmcm_engine = Some(engine);
        self
    }

    /// Build a persistent runtime-guest handle from raw bytes and stash it
    /// so `caps::wasmcm_component_runtime` can hand it out to its
    /// `component-runtime` view. Bytes are typically loaded via
    /// [`load_runtime_guest_bytes`] which respects the
    /// `WASMCM_RUNTIME_GUEST_WASM` env var.
    ///
    /// # Errors
    /// Returns any wasmtime error surfaced while instantiating runtime-guest.
    pub fn with_runtime_guest_bytes(mut self, bytes: &[u8]) -> wasmtime::Result<Self> {
        let rg = wasmcm_cm_host::component_runtime::RuntimeGuest::new(bytes)?;
        self.wasmcm_runtime_guest = Some(rg);
        Ok(self)
    }

    /// Install a persistent dispatcher registry so `caps::wasmcm_host` can
    /// route function-binding imports through it. Optional — omit if you
    /// only need memory/table/global bindings.
    pub fn with_dispatcher_registry(mut self) -> Self {
        self.wasmcm_dispatchers = Some(wasmcm_cm_host::new_dispatcher_registry());
        self
    }

    /// Populate the one-shot bootstrap surface with a preconfigured ctx.
    /// The embedder builds `BootstrapCtx` from CLI flags / config / etc.
    /// and hands it in before instantiation.
    pub fn with_bootstrap(mut self, ctx: BootstrapCtx) -> Self {
        self.bootstrap = ctx;
        self
    }

    /// Populate the caps report. Embedder is trusted to keep this in
    /// sync with what they actually registered on the linker.
    pub fn with_caps(mut self, ctx: CapsCtx) -> Self {
        self.caps = ctx;
        self
    }

    /// Populate the per-interface grants report. Typically fed by the
    /// admission decision that authorised this workload — the
    /// embedder converts the admission output into a `GrantsCtx` and
    /// hands it in before instantiation.
    pub fn with_grants(mut self, ctx: GrantsCtx) -> Self {
        self.grants = ctx;
        self
    }
}

impl Default for HostState {
    fn default() -> Self {
        Self::new()
    }
}

impl wasmtime_wasi::WasiView for HostState {
    fn ctx(&mut self) -> wasmtime_wasi::WasiCtxView<'_> {
        wasmtime_wasi::WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.wasi_table,
        }
    }
}

/// Marker used to plumb `&mut HostState` through `bindgen!`'s `HasData` layer.
#[deprecated(
    since = "0.2.0",
    note = "Use wasmos_runtime::internal::HostData for the permanent low-level API. Only referenced by bindgen! + advanced Host trait impls; no bootstrap::init_with equivalent. See ADR-0027."
)]
pub struct HostData;

impl HasData for HostData {
    type Data<'a> = &'a mut HostState;
}

/// HasData variant for INNER stores whose state type is
/// `GuestStoreState`. Used to register host:bootstrap / host:caps /
/// host:wasmtime/runtime-info handlers on the ComponentLinker that
/// adapter-wasmtime creates for target instantiation — so a target
/// loaded through the control-plane can call those host surfaces
/// against the inner GuestStoreState (which inherits the outer
/// HostState's bootstrap + caps at store creation).
#[deprecated(
    since = "0.2.0",
    note = "Use wasmos_runtime::internal::GuestData for the permanent low-level API. Only referenced by bindgen! + advanced Host trait impls; no bootstrap::init_with equivalent. See ADR-0027."
)]
pub struct GuestData;

impl HasData for GuestData {
    type Data<'a> = &'a mut GuestStoreState;
}

/// Adds the *minimum* host-side surface a guest needs to compile and run
/// pure-computational core-wasm modules: value types, trap classification,
/// engine, store, module compilation & introspection, instance + its
/// exports (func / memory / table / global), linker (safe — imports it
/// resolves come from the guest's own instances), and engine-config.
///
/// Explicitly excluded (opt in via [`caps`]): wasi (I/O), component (nesting),
/// cache (disk), logging (side channel), and every other extension. Match
/// what the guest actually needs to do; anything beyond that is capability
/// that should be granted deliberately.
///
/// For a full-trust convenience use [`add_all_to_linker`].
#[deprecated(
    since = "0.2.0",
    note = "Use bootstrap::init_with(BootstrapOptions::default().with_linker_builder(...)) for supported embedding, or wasmos_runtime::internal::add_to_linker for the permanent low-level API (call from inside your LinkerBuilder::add_to_linker impl). See ADR-0027."
)]
pub fn add_to_linker<T: Send + 'static>(
    linker: &mut Linker<T>,
    getter: fn(&mut T) -> &mut HostState,
) -> wasmtime::Result<()> {
    caps::types(linker, getter)?;
    caps::trap(linker, getter)?;
    caps::runtime_info(linker, getter)?;
    caps::bootstrap(linker, getter)?;
    caps::caps_query(linker, getter)?;
    caps::config(linker, getter)?;
    caps::engine(linker, getter)?;
    caps::store(linker, getter)?;
    caps::module(linker, getter)?;
    // module_wat is in the bootstrap because "compile and run" is the whole
    // point; the WAT surface is the smaller attack surface than raw binary.
    // module_compile (raw wasm binary) stays opt-in.
    caps::module_wat(linker, getter)?;
    caps::refs(linker, getter)?;
    caps::instance(linker, getter)?;
    caps::linker(linker, getter)?;
    // ADR 0004 Layer-1 uniform host primitives. Bundled with the
    // phase-1 set because sleep + HTTP-with-host-owned-TLS are
    // available on any host that has tokio + reqwest (which this
    // crate carries unconditionally). An adapter never has to
    // check whether the cap was granted before calling them —
    // adapter-wasm-cm's Layer-2 impls assume the primitives are
    // there.
    caps::host_timers(linker, getter)?;
    caps::host_http(linker, getter)?;
    // ADR-0003 §Streaming Layer-1 — `wasmos:host/http-streaming`.
    // Reqwest-async + `wasmtime::component::StreamReader/Producer/
    // Consumer` pump.  Registered in the bootstrap set alongside
    // buffered `http` so components that import either variant
    // find their imports.  Nested-store lane is unsupported (see
    // the impl-site ADR block).
    caps::host_http_streaming(linker, getter)?;
    // ADR-0007 — WebSocket Layer-1. `tungstenite::connect` inside
    // `spawn_blocking` matches the reqwest-blocking pattern used for
    // wasmos:host/http; no async runtime is required.
    caps::host_websocket(linker, getter)?;
    Ok(())
}

/// Adds every interface in the world. Equivalent to full trust — the guest
/// gets I/O, disk cache, nested components, host logger access, and
/// everything else. Use only when the guest is fully trusted; prefer
/// [`add_to_linker`] plus specific [`caps`] otherwise.
///
/// Also wires the continuity + Layer-1 KV surfaces
/// (`wasmos:host/kv`, `wasmos:continuity/substrate`,
/// `wasmos:continuity/kv`) because they live outside the
/// `runtime-host` world and would otherwise be missed by a caller
/// intending "full trust". The impls degrade to an `internal` error
/// when the corresponding ctx has not been attached via
/// [`HostState::with_continuity`] / [`HostState::with_host_kv`], so
/// existing embedders that don't wire the new fields are unaffected.
///
/// Also wires `wasip2:host/primitives` and `wasmos:runtime/timers`
/// via [`caps::wasip2_host`] / [`caps::wasmos_runtime_timers`] so
/// `wasi-p3-*-cm` componentized adapters from the sibling `wasi-rs`
/// repo can be instantiated on the resulting linker without the
/// caller having to know the interface names by hand. Both surfaces
/// are backed by the native impls in [`crate::wasip2_host`]; the
/// only per-embedder input is the optional preopen list configured
/// via [`HostState::with_preopens`].
#[deprecated(
    since = "0.2.0",
    note = "Use bootstrap::init_with(BootstrapOptions::default().with_linker_builder(...)) for supported embedding, or wasmos_runtime::internal::add_all_to_linker for the permanent low-level API (call from inside your LinkerBuilder::add_to_linker impl). See ADR-0027."
)]
pub fn add_all_to_linker<T: Send + 'static>(
    linker: &mut Linker<T>,
    getter: fn(&mut T) -> &mut HostState,
) -> wasmtime::Result<()> {
    RuntimeHost::add_to_linker::<T, HostData>(linker, getter)?;
    caps::host_kv(linker, getter)?;
    caps::continuity(linker, getter)?;
    caps::wasip2_host(linker, getter)?;
    caps::wasmos_runtime_timers(linker, getter)?;
    // ADR-0018 runtime-attested surfaces —
    // `wasmos:host/invocation-context` +
    // `wasmos:host/audit-scope`. Wired here so any composed
    // wasm-guest that transitively imports either (notably
    // `wasmos-audit-provider` and anything downstream of it)
    // resolves its imports cleanly. The linker registration
    // always succeeds; a guest that calls `current()` before
    // the runtime binds a scope sees the documented empty-
    // value defaults per ADR-0018 §Fallback shape.
    caps::host_invocation(linker, getter)?;
    Ok(())
}

/// ADR-0026 §Rollout F.5c — register ONLY the bootstrap
/// infrastructure surfaces from the `runtime-host` world (every
/// interface a guest must have to boot — `host:wasmtime/*`,
/// `host:bootstrap`, `host:caps`, `host:grants`, plus the
/// wasmtime-in-wasm bindings and misc infra). SKIPS the bundled
/// Layer-1 host primitives (`wasmos:host/timers`, `wasmos:host/http`,
/// `wasmos:host/http-streaming`, `wasmos:host/websocket`) so
/// callers can decide per-cap whether to register them via
/// `caps::host_timers` / etc.
///
/// This is the "always-on" tier for [`crate::component_manager_boot::
/// RuntimeLinkerBuilder::add_to_linker_scoped`]; every listed
/// interface has a matching wrapper in [`caps`] that this helper
/// dispatches to. Kept as a single function so the always-on set
/// has one authoritative call site; adding a new bootstrap-infra
/// interface only requires one edit here.
///
/// Every registration failure funnels through the underlying
/// `wasmtime::Result` — a duplicate-registration attempt (e.g.
/// calling this twice on the same linker) surfaces as a wasmtime
/// error rather than silently overwriting.
pub fn add_bootstrap_infra_to_linker<T: Send + 'static>(
    linker: &mut Linker<T>,
    getter: fn(&mut T) -> &mut HostState,
) -> wasmtime::Result<()> {
    caps::types(linker, getter)?;
    caps::trap(linker, getter)?;
    caps::refs(linker, getter)?;
    caps::runtime_info(linker, getter)?;
    caps::bootstrap(linker, getter)?;
    caps::caps_query(linker, getter)?;
    caps::grants(linker, getter)?;
    caps::config(linker, getter)?;
    caps::engine(linker, getter)?;
    caps::store(linker, getter)?;
    caps::module(linker, getter)?;
    caps::module_compile(linker, getter)?;
    caps::module_wat(linker, getter)?;
    caps::instance(linker, getter)?;
    caps::linker(linker, getter)?;
    caps::wasi(linker, getter)?;
    caps::component(linker, getter)?;
    caps::cache(linker, getter)?;
    caps::logging(linker, getter)?;
    caps::compiler(linker, getter)?;
    caps::profiling(linker, getter)?;
    caps::debug(linker, getter)?;
    caps::gc(linker, getter)?;
    caps::gc_heap(linker, getter)?;
    caps::threads(linker, getter)?;
    caps::interrupt(linker, getter)?;
    // ADR-0026 §Rollout F.6c — always-on. Interface returns an
    // empty list for pre-F.6c instances, so registering it
    // unconditionally has no observable downside and lets
    // defensive workloads always find the import resolved.
    grants_introspect::add_to_linker(linker, getter)?;
    Ok(())
}

/// One `add_*_to_linker` per interface. Compose these to grant exactly the
/// capabilities the guest needs — nothing more.
///
/// ```ignore
/// use wasmos_runtime::{add_to_linker, caps, HostState};
///
/// add_to_linker(&mut linker, |s| s)?;
/// caps::wasi(&mut linker, |s| s)?;      // let the guest do WASI
/// caps::component(&mut linker, |s| s)?; // let the guest instantiate components
/// // (deliberately not exposing cache/logging)
/// ```
#[deprecated(
    since = "0.2.0",
    note = "Use bootstrap::init_with(BootstrapOptions::default().with_linker_builder(...)) for supported embedding, or wasmos_runtime::internal::caps for the permanent low-level API (call caps::* from inside your LinkerBuilder::add_to_linker impl). See ADR-0027."
)]
pub mod caps {
    use super::{host, HostData, HostState};
    use wasmtime::component::Linker;

    /// Core value types + mutability enum.
    pub fn types<T: Send + 'static>(
        l: &mut Linker<T>,
        g: fn(&mut T) -> &mut HostState,
    ) -> wasmtime::Result<()> {
        host::wasmtime::types::add_to_linker::<T, HostData>(l, g)
    }
    /// Trap classification and backtrace-frame record.
    pub fn trap<T: Send + 'static>(
        l: &mut Linker<T>,
        g: fn(&mut T) -> &mut HostState,
    ) -> wasmtime::Result<()> {
        host::wasmtime::trap::add_to_linker::<T, HostData>(l, g)
    }
    /// Runtime introspection — tracked wasmtime + WIT versions.
    /// Registers BOTH the LTS surface (`@0.10.0`) and the latest
    /// surface (`@0.11.0`) so adapters targeting either version
    /// resolve against real handlers. See
    /// `docs/host-wasmtime-versioning.md` (or the docstring on
    /// `pub mod latest` in lib.rs) for the dual-registration
    /// rationale.
    pub fn runtime_info<T: Send + 'static>(
        l: &mut Linker<T>,
        g: fn(&mut T) -> &mut HostState,
    ) -> wasmtime::Result<()> {
        host::wasmtime::runtime_info::add_to_linker::<T, HostData>(l, g)?;
        crate::latest::host::wasmtime::runtime_info::add_to_linker::<T, HostData>(l, g)?;
        Ok(())
    }
    /// One-shot handoff surface (`host:bootstrap`) — artifacts + args.
    /// Bootstrap; always registered.
    pub fn bootstrap<T: Send + 'static>(
        l: &mut Linker<T>,
        g: fn(&mut T) -> &mut HostState,
    ) -> wasmtime::Result<()> {
        host::bootstrap::bootstrap::add_to_linker::<T, HostData>(l, g)
    }
    /// Cap taxonomy query surface (`host:caps`) — granted / has / require.
    /// Bootstrap; always registered.
    pub fn caps_query<T: Send + 'static>(
        l: &mut Linker<T>,
        g: fn(&mut T) -> &mut HostState,
    ) -> wasmtime::Result<()> {
        host::caps::caps::add_to_linker::<T, HostData>(l, g)
    }
    /// Per-interface grant query surface (`host:grants`) — list-grants
    /// / grants-for-interface / require. Populated by whatever
    /// admission decision materialised grants for this workload;
    /// wasmos-runtime only exposes the query.
    pub fn grants<T: Send + 'static>(
        l: &mut Linker<T>,
        g: fn(&mut T) -> &mut HostState,
    ) -> wasmtime::Result<()> {
        host::grants::grants::add_to_linker::<T, HostData>(l, g)
    }
    /// Engine-config builder + wasm-feature toggles.
    pub fn config<T: Send + 'static>(
        l: &mut Linker<T>,
        g: fn(&mut T) -> &mut HostState,
    ) -> wasmtime::Result<()> {
        host::wasmtime::config::add_to_linker::<T, HostData>(l, g)
    }
    /// Engine construction.
    pub fn engine<T: Send + 'static>(
        l: &mut Linker<T>,
        g: fn(&mut T) -> &mut HostState,
    ) -> wasmtime::Result<()> {
        host::wasmtime::engine::add_to_linker::<T, HostData>(l, g)
    }
    /// Store (per-instance execution context).
    pub fn store<T: Send + 'static>(
        l: &mut Linker<T>,
        g: fn(&mut T) -> &mut HostState,
    ) -> wasmtime::Result<()> {
        host::wasmtime::store::add_to_linker::<T, HostData>(l, g)
    }
    /// Module resource + safe introspection (imports / exports / serialize).
    /// Does NOT include compile-from-binary or compile-from-WAT — those are
    /// separate caps below.
    pub fn module<T: Send + 'static>(
        l: &mut Linker<T>,
        g: fn(&mut T) -> &mut HostState,
    ) -> wasmtime::Result<()> {
        host::wasmtime::module::add_to_linker::<T, HostData>(l, g)
    }
    /// Compile a module from raw wasm bytes, or validate them without
    /// compiling. Feeds attacker-controlled input to the wasmtime compiler
    /// — grant only when the guest is trusted with that surface.
    pub fn module_compile<T: Send + 'static>(
        l: &mut Linker<T>,
        g: fn(&mut T) -> &mut HostState,
    ) -> wasmtime::Result<()> {
        host::wasmtime::module_compile::add_to_linker::<T, HostData>(l, g)
    }
    /// Compile a module from WAT text (smaller attack surface than raw binary).
    pub fn module_wat<T: Send + 'static>(
        l: &mut Linker<T>,
        g: fn(&mut T) -> &mut HostState,
    ) -> wasmtime::Result<()> {
        host::wasmtime::module_wat::add_to_linker::<T, HostData>(l, g)
    }
    /// Instance + wasm-func/memory/table/global.
    pub fn instance<T: Send + 'static>(
        l: &mut Linker<T>,
        g: fn(&mut T) -> &mut HostState,
    ) -> wasmtime::Result<()> {
        host::wasmtime::instance::add_to_linker::<T, HostData>(l, g)
    }
    /// wasm-func / extern-ref / any-ref resources + typed `val` variant.
    /// Required for anything that speaks `val`.
    pub fn refs<T: Send + 'static>(
        l: &mut Linker<T>,
        g: fn(&mut T) -> &mut HostState,
    ) -> wasmtime::Result<()> {
        host::wasmtime::refs::add_to_linker::<T, HostData>(l, g)
    }
    /// Linker for cross-module import wiring.
    pub fn linker<T: Send + 'static>(
        l: &mut Linker<T>,
        g: fn(&mut T) -> &mut HostState,
    ) -> wasmtime::Result<()> {
        host::wasmtime::linker::add_to_linker::<T, HostData>(l, g)
    }
    /// WASI preview-1 ctx builder — stdio inheritance + argv/env.
    pub fn wasi<T: Send + 'static>(
        l: &mut Linker<T>,
        g: fn(&mut T) -> &mut HostState,
    ) -> wasmtime::Result<()> {
        host::wasmtime::wasi::add_to_linker::<T, HostData>(l, g)
    }
    /// Component-model — compile / instantiate / call components.
    pub fn component<T: Send + 'static>(
        l: &mut Linker<T>,
        g: fn(&mut T) -> &mut HostState,
    ) -> wasmtime::Result<()> {
        host::wasmtime::component::add_to_linker::<T, HostData>(l, g)
    }
    /// Compilation cache backed by a host directory.
    pub fn cache<T: Send + 'static>(
        l: &mut Linker<T>,
        g: fn(&mut T) -> &mut HostState,
    ) -> wasmtime::Result<()> {
        host::wasmtime::cache::add_to_linker::<T, HostData>(l, g)
    }
    /// Guest emits records to the host process's `log` logger.
    pub fn logging<T: Send + 'static>(
        l: &mut Linker<T>,
        g: fn(&mut T) -> &mut HostState,
    ) -> wasmtime::Result<()> {
        host::wasmtime::logging::add_to_linker::<T, HostData>(l, g)
    }
    /// Extra compiler / cranelift config setters.
    pub fn compiler<T: Send + 'static>(
        l: &mut Linker<T>,
        g: fn(&mut T) -> &mut HostState,
    ) -> wasmtime::Result<()> {
        host::wasmtime::compiler::add_to_linker::<T, HostData>(l, g)
    }
    /// Profiler-strategy setter.
    pub fn profiling<T: Send + 'static>(
        l: &mut Linker<T>,
        g: fn(&mut T) -> &mut HostState,
    ) -> wasmtime::Result<()> {
        host::wasmtime::profiling::add_to_linker::<T, HostData>(l, g)
    }
    /// Debug-info config (address maps, backtrace details, max frames).
    pub fn debug<T: Send + 'static>(
        l: &mut Linker<T>,
        g: fn(&mut T) -> &mut HostState,
    ) -> wasmtime::Result<()> {
        host::wasmtime::debug::add_to_linker::<T, HostData>(l, g)
    }
    /// WebAssembly GC proposal toggle + collector choice.
    pub fn gc<T: Send + 'static>(
        l: &mut Linker<T>,
        g: fn(&mut T) -> &mut HostState,
    ) -> wasmtime::Result<()> {
        host::wasmtime::gc::add_to_linker::<T, HostData>(l, g)
    }
    /// GC heap: struct-type + struct-ref-pre + struct-ref allocation.
    pub fn gc_heap<T: Send + 'static>(
        l: &mut Linker<T>,
        g: fn(&mut T) -> &mut HostState,
    ) -> wasmtime::Result<()> {
        host::wasmtime::gc_heap::add_to_linker::<T, HostData>(l, g)
    }
    /// Shared-memory scaffolding (stub in this phase).
    pub fn threads<T: Send + 'static>(
        l: &mut Linker<T>,
        g: fn(&mut T) -> &mut HostState,
    ) -> wasmtime::Result<()> {
        host::wasmtime::threads::add_to_linker::<T, HostData>(l, g)
    }
    /// Cooperative interrupt controls — epoch-deadline-trap and
    /// fuel-async-yield-interval on a store.
    pub fn interrupt<T: Send + 'static>(
        l: &mut Linker<T>,
        g: fn(&mut T) -> &mut HostState,
    ) -> wasmtime::Result<()> {
        host::wasmtime::interrupt::add_to_linker::<T, HostData>(l, g)
    }

    /// ADR 0004 Layer-1 — `wasmos:host/timers`. Uniform sleep +
    /// monotonic-clock primitive consumed by adapter-wasm-cm's
    /// Layer-2 `TimersGuest` impl and by any perf-native adapter
    /// that consumes the same primitive. Backed by
    /// `tokio::task::spawn_blocking(std::thread::sleep)` on this
    /// host. Registered in the bootstrap `add_to_linker` set so
    /// nested components can always resolve the import.
    pub fn host_timers<T: Send + 'static>(
        l: &mut Linker<T>,
        g: fn(&mut T) -> &mut HostState,
    ) -> wasmtime::Result<()> {
        super::wasmos::host::timers::add_to_linker::<T, HostData>(l, g)
    }

    /// ADR 0004 Layer-1 — `wasmos:host/http`. Uniform HTTP client
    /// primitive backed by `reqwest::blocking::Client` inside
    /// `tokio::task::spawn_blocking`. TLS is delegated to
    /// `rustls-tls` via reqwest's feature set (no system OpenSSL
    /// link). Registered in the bootstrap `add_to_linker` set so
    /// adapter-wasm-cm's `HttpGuest` impl always finds the import.
    pub fn host_http<T: Send + 'static>(
        l: &mut Linker<T>,
        g: fn(&mut T) -> &mut HostState,
    ) -> wasmtime::Result<()> {
        super::wasmos::host::http::add_to_linker::<T, HostData>(l, g)
    }

    /// ADR-0003 §Streaming Layer-1 — `wasmos:host/http-streaming`.
    /// Uniform streaming HTTP primitive backed by
    /// `reqwest`-async + wasmtime 47's public
    /// `wasmtime::component::{StreamReader, StreamProducer,
    /// StreamConsumer}` surface (see
    /// [`super::http_streaming`] for the request+response body
    /// pumps and the trait impls at the bottom of `src/lib.rs`
    /// under `wasmos::host::http_streaming`).  Registered so any
    /// composed component that imports
    /// `wasmos:host/http-streaming` (notably adapter-wasm-cm's
    /// streaming Layer-2 impl) links cleanly on the outer
    /// wasmtime store.  Nested `GuestData` lane returns
    /// `unsupported` for now — see the ADR block above the impl
    /// site for the concurrent-event-loop constraint.
    pub fn host_http_streaming<T: Send + 'static>(
        l: &mut Linker<T>,
        g: fn(&mut T) -> &mut HostState,
    ) -> wasmtime::Result<()> {
        super::wasmos::host::http_streaming::add_to_linker::<T, HostData>(l, g)
    }

    /// ADR-0007 Layer-1 — `wasmos:host/websocket`. Uniform WebSocket
    /// client primitive backed by sync `tungstenite::connect` /
    /// `.read()` / `.send()` / `.close()` inside
    /// `tokio::task::spawn_blocking`, mirroring the reqwest-blocking
    /// pattern used for `wasmos:host/http`. Handles a single
    /// `connection` resource per open socket, tracked via a per-
    /// connection `Arc<Mutex>` on the WebSocket. Registered in the
    /// bootstrap `add_to_linker` set so adapter-wasm-cm's
    /// `WebsocketGuest` impl always finds the import.
    pub fn host_websocket<T: Send + 'static>(
        l: &mut Linker<T>,
        g: fn(&mut T) -> &mut HostState,
    ) -> wasmtime::Result<()> {
        super::wasmos::host::websocket::add_to_linker::<T, HostData>(l, g)
    }

    /// Layer-1 `wasmos:host/kv` primitive backed by
    /// [`crate::host_kv::HostKvCtx`] on `HostState`. Real behaviour
    /// requires the embedder to call
    /// [`HostState::with_host_kv`](super::HostState::with_host_kv)
    /// before instantiation; without it every op returns an
    /// `internal` `kv-error`.
    pub fn host_kv<T: Send + 'static>(
        l: &mut Linker<T>,
        g: fn(&mut T) -> &mut HostState,
    ) -> wasmtime::Result<()> {
        super::host_kv::add_to_linker(l, g)
    }

    /// ADR-0025 — register `wasmos:host/network@0.1.0`. Real
    /// behaviour requires the embedder to attach a
    /// [`crate::host_network::HostNetworkCtx`] via
    /// [`HostState::with_host_network`](super::HostState::with_host_network)
    /// and register at least one
    /// [`crate::host_network::TransportProvider`] on the ctx's
    /// registry. Without any provider registered, every `connect`
    /// call returns [`crate::host_network::NetworkError::Unresolved`].
    pub fn host_network<T: Send + 'static>(
        l: &mut Linker<T>,
        g: fn(&mut T) -> &mut HostState,
    ) -> wasmtime::Result<()> {
        super::host_network::add_to_linker(l, g)
    }

    /// ADR-0018 — register `wasmos:host/invocation-context@0.1.0`
    /// and `wasmos:host/audit-scope@0.1.0` on the linker. Both
    /// read from the ambient
    /// [`HostState::invocation_scope`](super::HostState::invocation_scope);
    /// the runtime is responsible for binding + clearing that
    /// field around each wasm-guest export invocation (see
    /// [`crate::host_invocation::InvocationScopeGuard`]). When
    /// no scope is bound the impls return empty-value defaults
    /// per ADR-0018 — `wasmos-audit-provider` treats those as
    /// diagnostic signals and applies its documented
    /// placeholder (fresh v4 UUID / `default:audit:wasm-guest`).
    pub fn host_invocation<T: Send + 'static>(
        l: &mut Linker<T>,
        g: fn(&mut T) -> &mut HostState,
    ) -> wasmtime::Result<()> {
        super::host_invocation::add_to_linker(l, g)
    }

    /// Layer-2 `wasmos:continuity/substrate` +
    /// `wasmos:continuity/kv` profile surface. Real behaviour
    /// requires the embedder to call
    /// [`HostState::with_continuity`](super::HostState::with_continuity)
    /// before instantiation; without it `verify-active` and
    /// `kv.apply` return `internal` errors and `emit-audit-event` is
    /// a no-op (matching the fire-and-forget WIT contract).
    pub fn continuity<T: Send + 'static>(
        l: &mut Linker<T>,
        g: fn(&mut T) -> &mut HostState,
    ) -> wasmtime::Result<()> {
        super::continuity::add_to_linker(l, g)
    }

    /// **NOT a `host:wasmtime` interface** — this registers upstream
    /// `wasmtime_wasi::p2` (wasi:cli/*, wasi:filesystem/*, wasi:io/*,
    /// wasi:sockets/*, wasi:random/*, wasi:clocks/*) on the outer component
    /// linker so a guest component built with cargo-component / wit-bindgen
    /// can import them and link cleanly.
    ///
    /// Grant only when the guest is trusted to have I/O + clocks + random +
    /// network access — this is a substantial capability grant.
    pub fn wasi_p2(l: &mut Linker<HostState>) -> wasmtime::Result<()> {
        // Async linker — sync would call `Handle::block_on` inside
        // wasi's I/O paths and panic when the outer runtime is
        // driving `instantiate_async` on the same task. See the
        // "Cannot start a runtime from within a runtime" panic that
        // fired on the compose-consumer manifest before this switch.
        wasmtime_wasi::p2::add_to_linker_async(l)
    }

    /// A narrower alternative to [`wasi_p2`] for computational guests. Grants
    /// wasi:io/*, wasi:clocks/*, wasi:random/*, and wasi:cli/{exit, stdin,
    /// stdout, stderr, environment}. Deliberately withholds
    /// wasi:filesystem/* and wasi:sockets/* — a guest under this cap can
    /// read the clock, get random bytes, exit with a code, and print, but
    /// cannot touch the host filesystem or open network connections.
    ///
    /// Intended for the common "run a pure-compute component that just needs
    /// stdio and randomness" use case.
    pub fn wasi_p2_pure(l: &mut Linker<HostState>) -> wasmtime::Result<()> {
        use wasmtime::component::{HasData, ResourceTable};
        use wasmtime_wasi::cli::{WasiCliCtxView, WasiCliView};
        use wasmtime_wasi::clocks::{WasiClocksCtxView, WasiClocksView};
        use wasmtime_wasi::p2::bindings::sync as p2;
        use wasmtime_wasi::random::{WasiRandomCtx, WasiRandomView};
        use wasmtime_wasi::WasiView;

        // HasData markers matching the private markers upstream uses. The
        // Data<'a> associated types must line up with what each per-interface
        // add_to_linker expects — see wasmtime-wasi 46 p2/mod.rs
        // `add_nonblocking_to_linker` for the reference shape.
        struct HasIoT;
        impl HasData for HasIoT {
            type Data<'a> = &'a mut ResourceTable;
        }
        struct HasClocksT;
        impl HasData for HasClocksT {
            type Data<'a> = WasiClocksCtxView<'a>;
        }
        struct HasRandomT;
        impl HasData for HasRandomT {
            type Data<'a> = &'a mut WasiRandomCtx;
        }
        struct HasCliT;
        impl HasData for HasCliT {
            type Data<'a> = WasiCliCtxView<'a>;
        }

        p2::io::error::add_to_linker::<HostState, HasIoT>(l, |t| t.ctx().table)?;
        p2::io::poll::add_to_linker::<HostState, HasIoT>(l, |t| t.ctx().table)?;
        p2::io::streams::add_to_linker::<HostState, HasIoT>(l, |t| t.ctx().table)?;

        p2::clocks::wall_clock::add_to_linker::<HostState, HasClocksT>(
            l,
            <HostState as WasiClocksView>::clocks,
        )?;
        p2::clocks::monotonic_clock::add_to_linker::<HostState, HasClocksT>(
            l,
            <HostState as WasiClocksView>::clocks,
        )?;

        p2::random::random::add_to_linker::<HostState, HasRandomT>(
            l,
            <HostState as WasiRandomView>::random,
        )?;
        p2::random::insecure::add_to_linker::<HostState, HasRandomT>(
            l,
            <HostState as WasiRandomView>::random,
        )?;
        p2::random::insecure_seed::add_to_linker::<HostState, HasRandomT>(
            l,
            <HostState as WasiRandomView>::random,
        )?;

        p2::cli::exit::add_to_linker::<HostState, HasCliT>(l, <HostState as WasiCliView>::cli)?;
        p2::cli::environment::add_to_linker::<HostState, HasCliT>(
            l,
            <HostState as WasiCliView>::cli,
        )?;
        p2::cli::stdin::add_to_linker::<HostState, HasCliT>(l, <HostState as WasiCliView>::cli)?;
        p2::cli::stdout::add_to_linker::<HostState, HasCliT>(l, <HostState as WasiCliView>::cli)?;
        p2::cli::stderr::add_to_linker::<HostState, HasCliT>(l, <HostState as WasiCliView>::cli)?;
        Ok(())
    }

    /// Register every `host:wamr/*` interface on the linker,
    /// backed by host-wamr's real WAMR bindings. Requires
    /// wasmos-runtime built with `--features wamr`; opting into
    /// it pulls host-wamr (and its `wamr` feature, which in turn
    /// pulls wamr-rust-sdk).
    ///
    /// Once registered, adapter-wamr.wasm's `host:wamr` imports
    /// resolve against real handlers; instantiation succeeds
    /// without the CP loader having to trap them.
    #[cfg(feature = "wamr")]
    pub fn wamr(l: &mut Linker<HostState>) -> wasmtime::Result<()> {
        host_wamr::add_to_linker::<HostState>(l, |s: &mut HostState| &mut s.wamr)
            .map_err(|e| wasmtime::Error::msg(format!("host:wamr add_to_linker: {e}")))
    }

    /// Wire the `wasmcm:host/core-engine` linker imports. Requires
    /// [`HostState::with_engine`] to have been called; otherwise the impl
    /// panics on first use. Function-binding imports work when
    /// [`HostState::with_dispatcher_registry`] is also set.
    ///
    /// # Errors
    /// Any wasmtime error surfaced during linker registration.
    pub fn wasmcm_host(l: &mut Linker<HostState>) -> wasmtime::Result<()> {
        wasmcm_cm_host::add_to_linker::<HostState>(l)
    }

    /// Wire the `wasmcm:host/component-runtime` linker imports.
    /// Requires [`HostState::with_engine`] AND
    /// [`HostState::with_runtime_guest_bytes`] to have been called;
    /// otherwise the impl returns Unsupported on every op.
    ///
    /// # Errors
    /// Any wasmtime error surfaced during linker registration.
    pub fn wasmcm_component_runtime(l: &mut Linker<HostState>) -> wasmtime::Result<()> {
        wasmcm_cm_host::add_component_runtime_to_linker::<HostState>(l)
    }

    /// Register `wasip2:host/primitives` on the linker, backed by the
    /// native wasmtime impl in [`crate::wasip2_host`]. Required before
    /// any `wasi-p3-*-cm` componentized adapter from the sibling
    /// `wasi-rs` repo can be instantiated on wasmtime.
    ///
    /// Coverage is MVP — see the module docs on
    /// [`crate::wasip2_host`] for what is real and what stubs as
    /// `internal("not yet wired")`. A guest exercising only clocks /
    /// random / stdio / env / DNS links AND runs; one that touches
    /// fs / tcp / udp gets an honest error immediately.
    ///
    /// # Errors
    /// Any wasmtime error surfaced during linker registration.
    pub fn wasip2_host<T: Send + 'static>(
        l: &mut Linker<T>,
        g: fn(&mut T) -> &mut HostState,
    ) -> wasmtime::Result<()> {
        super::wasip2_host::add_wasip2_host_to_linker(l, g)
    }

    /// Register `wasmos:runtime/timers` on the linker, backed by
    /// [`crate::wasip2_host`]'s async impl (which routes through
    /// `tokio::time::sleep` via `spawn_blocking`). Required before
    /// any `wasi-p3-*-cm` adapter that yields via timers on
    /// would-block can be instantiated on wasmtime.
    ///
    /// # Errors
    /// Any wasmtime error surfaced during linker registration.
    pub fn wasmos_runtime_timers<T: Send + 'static>(
        l: &mut Linker<T>,
        g: fn(&mut T) -> &mut HostState,
    ) -> wasmtime::Result<()> {
        super::wasip2_host::add_wasmos_runtime_timers_to_linker(l, g)
    }
}

/// Locate runtime-guest.wasm on disk.
///
/// Honors `WASMCM_RUNTIME_GUEST_WASM` when set; otherwise falls back to the
/// sibling wasm-cm workspace at `../wasm-cm/target/wasm32-unknown-unknown/
/// release/wasmcm_runtime_guest.wasm`. Returns an error if the file
/// doesn't exist so callers get a clear message instead of a wasmtime
/// binary-format error later.
pub fn load_runtime_guest_bytes() -> std::io::Result<Vec<u8>> {
    let path = std::env::var_os("WASMCM_RUNTIME_GUEST_WASM")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            let mut p = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
            p.push("../wasm-cm/target/wasm32-unknown-unknown/release/wasmcm_runtime_guest.wasm");
            p
        });
    std::fs::read(&path).map_err(|e| {
        std::io::Error::new(
            e.kind(),
            format!(
                "wasmcm_runtime_guest.wasm not found at {}: {e}. \
                 Build it via: cd ../wasm-cm && cargo build -p wasmcm-runtime-guest --target wasm32-unknown-unknown --release. \
                 Or set WASMCM_RUNTIME_GUEST_WASM to an explicit path.",
                path.display()
            ),
        )
    })
}

impl wasmcm_cm_host::CoreEngineView for HostState {
    fn engine(&self) -> &wasmtime::Engine {
        self.wasmcm_engine
            .as_ref()
            .expect("HostState::wasmcm_engine unset — call HostState::with_engine(engine) before wiring wasmcm-host caps")
    }

    fn table(&mut self) -> &mut ResourceTable {
        &mut self.wasmcm_table
    }

    fn dispatcher_registry(&self) -> Option<wasmcm_cm_host::DispatcherRegistry> {
        self.wasmcm_dispatchers.clone()
    }

    fn runtime_guest(&self) -> Option<wasmcm_cm_host::component_runtime::RuntimeGuest> {
        self.wasmcm_runtime_guest.clone()
    }
}

// ---------------------------------------------------------------------------
// Value / type conversions between the WIT surface and `wasmtime::*`.
// ---------------------------------------------------------------------------

fn wasmtime_val_type_to_wit(t: &wasmtime::ValType) -> ValType {
    use wasmtime::HeapType;
    match t {
        wasmtime::ValType::I32 => ValType::I32,
        wasmtime::ValType::I64 => ValType::I64,
        wasmtime::ValType::F32 => ValType::F32,
        wasmtime::ValType::F64 => ValType::F64,
        wasmtime::ValType::V128 => ValType::V128,
        wasmtime::ValType::Ref(rt) => {
            // Report the closest abstract supertype. Order matters: check
            // the most-specific ones first so a struct/array reports
            // structref/arrayref rather than the anyref supertype.
            let h = rt.heap_type();
            if h.matches(&HeapType::Struct) {
                ValType::Structref
            } else if h.matches(&HeapType::Array) {
                ValType::Arrayref
            } else if h.matches(&HeapType::I31) {
                ValType::I31ref
            } else if h.matches(&HeapType::Eq) {
                ValType::Eqref
            } else if h.matches(&HeapType::Any) {
                ValType::Anyref
            } else if h.matches(&HeapType::Exn) {
                ValType::Exnref
            } else if h.matches(&HeapType::Cont) {
                ValType::Contref
            } else if h.matches(&HeapType::Func) {
                ValType::Funcref
            } else {
                ValType::Externref
            }
        }
    }
}

/// Lower a WIT `val` into a `wasmtime::Val`, resolving any resource handles
/// (funcref / externref / anyref) through the resource tables.
///
/// Takes the two ResourceTables and the guest store split from HostState so
/// callers can bring the borrows into scope structurally.
fn wit_val_to_wasmtime(
    v: Val,
    table: &mut ResourceTable,
    gc_table: &mut ResourceTable,
    store: &mut wasmtime::Store<GuestStoreState>,
) -> std::result::Result<wasmtime::Val, Error> {
    Ok(match v {
        Val::VI32(x) => wasmtime::Val::I32(x),
        Val::VI64(x) => wasmtime::Val::I64(x),
        Val::VF32(x) => wasmtime::Val::F32(x.to_bits()),
        Val::VF64(x) => wasmtime::Val::F64(x.to_bits()),
        Val::VV128(bytes) => {
            let mut arr = [0u8; 16];
            let n = bytes.len().min(16);
            arr[..n].copy_from_slice(&bytes[..n]);
            wasmtime::Val::V128(u128::from_le_bytes(arr).into())
        }
        Val::VFuncrefNull => wasmtime::Val::FuncRef(None),
        Val::VExternrefNull => wasmtime::Val::ExternRef(None),
        Val::VAnyrefNull => wasmtime::Val::AnyRef(None),

        Val::VFuncref(h) => {
            let f = *table.get(&h).map_err(err)?;
            wasmtime::Val::FuncRef(Some(f))
        }
        Val::VExternref(h) => {
            let owned = gc_table.get(&h).map_err(err)?;
            wasmtime::Val::ExternRef(Some(owned.to_rooted(&mut *store)))
        }
        Val::VAnyref(h) => {
            let owned = gc_table.get(&h).map_err(err)?;
            wasmtime::Val::AnyRef(Some(owned.to_rooted(&mut *store)))
        }
    })
}

/// Lift a `wasmtime::Val` into a WIT `val`, promoting funcref / externref /
/// anyref values into fresh resource handles.
fn wasmtime_val_to_wit(
    v: &wasmtime::Val,
    table: &mut ResourceTable,
    gc_table: &mut ResourceTable,
    store: &mut wasmtime::Store<GuestStoreState>,
) -> std::result::Result<Val, Error> {
    Ok(match v {
        wasmtime::Val::I32(x) => Val::VI32(*x),
        wasmtime::Val::I64(x) => Val::VI64(*x),
        wasmtime::Val::F32(bits) => Val::VF32(f32::from_bits(*bits)),
        wasmtime::Val::F64(bits) => Val::VF64(f64::from_bits(*bits)),
        wasmtime::Val::V128(x) => {
            let bytes: [u8; 16] = u128::from(*x).to_le_bytes();
            Val::VV128(bytes.to_vec())
        }
        wasmtime::Val::FuncRef(None) => Val::VFuncrefNull,
        wasmtime::Val::FuncRef(Some(f)) => {
            let h = table.push(*f).map_err(err)?;
            Val::VFuncref(h)
        }
        wasmtime::Val::ExternRef(None) => Val::VExternrefNull,
        wasmtime::Val::ExternRef(Some(rooted)) => {
            let owned = rooted.to_owned_rooted(&mut *store).map_err(err)?;
            let h = gc_table.push(owned).map_err(err)?;
            Val::VExternref(h)
        }
        wasmtime::Val::AnyRef(None) => Val::VAnyrefNull,
        wasmtime::Val::AnyRef(Some(rooted)) => {
            let owned = rooted.to_owned_rooted(&mut *store).map_err(err)?;
            let h = gc_table.push(owned).map_err(err)?;
            Val::VAnyref(h)
        }
        // Exception + continuation refs don't yet have host-side resource
        // types in refs.wit — we surface a real error rather than silently
        // degrading to anyref-null. If a guest ever needs them we'll add
        // HostExnRef / HostContRef mirrors of HostAnyRef.
        wasmtime::Val::ExnRef(_) => {
            return Err(err(wasmtime::Error::msg(
                "exnref values are not yet supported through val",
            )))
        }
        wasmtime::Val::ContRef(_) => {
            return Err(err(wasmtime::Error::msg(
                "contref values are not yet supported through val",
            )))
        }
    })
}

/// Extract a `wasmtime::Ref` from a WIT `val`, resolving any resource handles.
/// Errors on non-reference val cases (integer / float / v128).
///
/// Used by `HostWasmTable::grow/set` for the reference `init` / `value` arg —
/// core-wasm table slots hold references, so passing a non-reference val is
/// a static-type-checked error.
fn wit_val_to_wasmtime_ref(
    v: Val,
    table: &mut ResourceTable,
    gc_table: &mut ResourceTable,
    store: &mut wasmtime::Store<GuestStoreState>,
) -> std::result::Result<wasmtime::Ref, Error> {
    let wt_val = wit_val_to_wasmtime(v, table, gc_table, store)?;
    match wt_val {
        wasmtime::Val::FuncRef(f) => Ok(wasmtime::Ref::Func(f)),
        wasmtime::Val::ExternRef(e) => Ok(wasmtime::Ref::Extern(e)),
        wasmtime::Val::AnyRef(a) => Ok(wasmtime::Ref::Any(a)),
        _ => Err(err(wasmtime::Error::msg(
            "table op expected a reference val (funcref / externref / anyref)",
        ))),
    }
}

/// Lift a `wasmtime::Ref` returned from a core-wasm table into a WIT `val`,
/// promoting reference handles through the resource tables.
fn wasmtime_ref_to_wit(
    r: wasmtime::Ref,
    table: &mut ResourceTable,
    gc_table: &mut ResourceTable,
    store: &mut wasmtime::Store<GuestStoreState>,
) -> std::result::Result<Val, Error> {
    let wt_val = match r {
        wasmtime::Ref::Func(f) => wasmtime::Val::FuncRef(f),
        wasmtime::Ref::Extern(e) => wasmtime::Val::ExternRef(e),
        wasmtime::Ref::Any(a) => wasmtime::Val::AnyRef(a),
        wasmtime::Ref::Exn(_) => {
            return Err(err(wasmtime::Error::msg(
                "exnref values are not yet supported through val",
            )))
        }
    };
    wasmtime_val_to_wit(&wt_val, table, gc_table, store)
}

/// Convert any error convertible to `wasmtime::Error` into the WIT `error`,
/// downcasting for a wasm trap classification and backtrace when attached.
fn err<E: Into<wasmtime::Error>>(e: E) -> Error {
    let we: wasmtime::Error = e.into();
    let trap_code = we.downcast_ref::<wasmtime::Trap>().map(map_trap);
    let wasm_backtrace = we
        .downcast_ref::<wasmtime::WasmBacktrace>()
        .map(|bt| bt.frames().iter().map(map_frame).collect::<Vec<_>>());
    Error {
        message: format!("{we:#}"),
        trap_code,
        wasm_backtrace,
    }
}

fn map_trap(t: &wasmtime::Trap) -> TrapCode {
    use wasmtime::Trap as T;
    match t {
        T::StackOverflow => TrapCode::StackOverflow,
        T::MemoryOutOfBounds => TrapCode::MemoryOutOfBounds,
        T::HeapMisaligned => TrapCode::HeapMisaligned,
        T::TableOutOfBounds => TrapCode::TableOutOfBounds,
        T::IndirectCallToNull => TrapCode::IndirectCallToNull,
        T::BadSignature => TrapCode::BadSignature,
        T::IntegerOverflow => TrapCode::IntegerOverflow,
        T::IntegerDivisionByZero => TrapCode::IntegerDivideByZero,
        T::BadConversionToInteger => TrapCode::BadConversionToInteger,
        T::UnreachableCodeReached => TrapCode::UnreachableCodeReached,
        T::Interrupt => TrapCode::Interrupt,
        T::OutOfFuel => TrapCode::OutOfFuel,
        T::AtomicWaitNonSharedMemory => TrapCode::AtomicWaitNonSharedMemory,
        _ => TrapCode::Other,
    }
}

fn map_frame(f: &wasmtime::FrameInfo) -> BacktraceFrame {
    BacktraceFrame {
        module_name: f.module().name().map(|s| s.to_string()),
        func_index: f.func_index(),
        func_name: f.func_name().map(|s| s.to_string()),
        func_offset: f.func_offset().map(|o| o as u32),
    }
}

// ---------------------------------------------------------------------------
// Trait impls
// ---------------------------------------------------------------------------

impl w::types::Host for HostState {}

/// Native wasmtime crate version this build is linked against.
/// Reported by `runtime-info.wasmtime-version`.
///
/// **Sync with Cargo.toml on every wasmtime dep bump.** The wasmtime
/// crate doesn't expose a `pub const VERSION` we can lift, and
/// `CARGO_PKG_VERSION` only tells us our OWN version — the wasmtime
/// version has to be tracked by hand.
const WASMTIME_VERSION: &str = "46.0.1";

/// The `host:wasmtime` WIT surface version this crate serves.
/// Reported by `runtime-info.wit-version`. Matches the
/// `package host:wasmtime@X.Y.Z;` line on every WIT file.
const WIT_VERSION: &str = "0.10.0";

impl w::runtime_info::Host for HostState {
    fn wasmtime_version(&mut self) -> String {
        WASMTIME_VERSION.to_string()
    }
    fn wit_version(&mut self) -> String {
        WIT_VERSION.to_string()
    }
}

// -----------------------------------------------------------------------------
// host:wasmtime@0.11.0 bindings — latest release.
//
// The LTS block above serves 0.10.0. The block below serves 0.11.0 —
// a new bindgen call against `wit-latest/`, adjacent trait impls
// dispatching on the same HostState. Same crate, one embedder,
// simultaneous support for adapters targeting either version.
//
// The linker registration for both happens in `add_to_linker` and
// `add_all_to_linker`.
// -----------------------------------------------------------------------------

pub mod latest {
    wasmtime::component::bindgen!({
        path: "wit-latest",
        world: "runtime-host-latest",
    });
}

/// The `host:wasmtime` WIT surface version served by the LATEST
/// bindings block. `runtime-info.wit-version` reports this string
/// when the guest imported `@0.11.0`. Stays in step with the
/// `package host:wasmtime@X.Y.Z;` line in `wit-latest/`.
const WIT_VERSION_LATEST: &str = "0.11.0";

/// Human-readable embedder name reported by
/// `runtime-info.embedder-name` (added at 0.11.0). Kept generic on
/// purpose — an actual downstream would set this via a build-time
/// env var or an explicit setter on HostState.
const EMBEDDER_NAME: &str = concat!("wasmos-runtime/", env!("CARGO_PKG_VERSION"));

impl latest::host::wasmtime::runtime_info::Host for HostState {
    fn wasmtime_version(&mut self) -> String {
        WASMTIME_VERSION.to_string()
    }
    fn wit_version(&mut self) -> String {
        WIT_VERSION_LATEST.to_string()
    }
    fn embedder_name(&mut self) -> String {
        EMBEDDER_NAME.to_string()
    }
}

impl host::bootstrap::bootstrap::Host for HostState {
    fn list_artifacts(&mut self) -> Vec<host::bootstrap::bootstrap::ArtifactDescriptor> {
        self.bootstrap
            .artifacts
            .iter()
            .map(
                |(name, art)| host::bootstrap::bootstrap::ArtifactDescriptor {
                    name: name.clone(),
                    role: art.role.clone(),
                    digest: art.digest.clone(),
                    size: art.bytes.len() as u64,
                },
            )
            .collect()
    }

    fn get_artifact(&mut self, name: String) -> Result<Vec<u8>, String> {
        self.bootstrap
            .artifacts
            .get(&name)
            .map(|a| a.bytes.clone())
            .ok_or_else(|| format!("no artifact named {name:?}"))
    }

    fn args(&mut self) -> Vec<String> {
        self.bootstrap.args.clone()
    }
}

impl host::caps::caps::Host for HostState {
    fn granted(&mut self) -> Vec<String> {
        self.caps.granted.iter().cloned().collect()
    }

    fn has(&mut self, name: String) -> bool {
        self.caps.granted.contains(&name)
    }

    fn require(&mut self, name: String) -> Result<(), String> {
        if self.caps.granted.contains(&name) {
            Ok(())
        } else {
            Err(format!(
                "policy requires cap {name:?} but it wasn't granted"
            ))
        }
    }
}

// ---------------------------------------------------------------------------
// host:grants conversions
//
// Convert between the plain Rust storage types (EffectiveGrant,
// InterfaceId, Constraint) that HostState / GuestStoreState carry and
// the bindgen-generated WIT types under host::grants::grants. Same
// pattern BootstrapCtx uses — plain Rust in storage, convert at query
// time so the storage shape stays independent of bindgen's output.
// ---------------------------------------------------------------------------

fn iface_to_wit(iface: &InterfaceId) -> host::grants::grants::InterfaceId {
    host::grants::grants::InterfaceId {
        namespace: iface.namespace.clone(),
        package: iface.package.clone(),
        interface: iface.interface.clone(),
        version: iface.version.clone(),
    }
}

fn iface_from_wit(iface: &host::grants::grants::InterfaceId) -> InterfaceId {
    InterfaceId {
        namespace: iface.namespace.clone(),
        package: iface.package.clone(),
        interface: iface.interface.clone(),
        version: iface.version.clone(),
    }
}

fn constraint_to_wit(c: &Constraint) -> host::grants::grants::Constraint {
    use host::grants::grants::Constraint as W;
    match c {
        Constraint::StringValue(k, v) => W::StringValue((k.clone(), v.clone())),
        Constraint::BytesValue(k, v) => W::BytesValue((k.clone(), v.clone())),
        Constraint::IntegerValue(k, v) => W::IntegerValue((k.clone(), *v)),
        Constraint::BooleanValue(k, v) => W::BooleanValue((k.clone(), *v)),
        Constraint::ListStringValue(k, v) => W::ListStringValue((k.clone(), v.clone())),
    }
}

fn grant_to_wit(g: &EffectiveGrant) -> host::grants::grants::EffectiveGrant {
    host::grants::grants::EffectiveGrant {
        interface: iface_to_wit(&g.interface),
        resource: g.resource.clone(),
        operations: g.operations.clone(),
        constraints: g.constraints.iter().map(constraint_to_wit).collect(),
        expires_at: g.expires_at,
        provenance: g.provenance.clone(),
    }
}

fn grants_list(ctx: &GrantsCtx) -> Vec<host::grants::grants::EffectiveGrant> {
    ctx.grants.iter().map(grant_to_wit).collect()
}

fn grants_for(
    ctx: &GrantsCtx,
    iface: &host::grants::grants::InterfaceId,
) -> Vec<host::grants::grants::EffectiveGrant> {
    let needle = iface_from_wit(iface).canonical();
    ctx.grants
        .iter()
        .filter(|g| g.interface.canonical() == needle)
        .map(grant_to_wit)
        .collect()
}

fn grants_require(
    ctx: &GrantsCtx,
    iface: &host::grants::grants::InterfaceId,
    operation: &str,
) -> Result<(), String> {
    let needle = iface_from_wit(iface).canonical();
    let ok = ctx.grants.iter().any(|g| {
        g.interface.canonical() == needle && g.operations.iter().any(|op| op == operation)
    });
    if ok {
        Ok(())
    } else {
        Err(format!(
            "policy requires grant for ({}, {operation:?}) but none was materialised",
            needle
        ))
    }
}

impl host::grants::grants::Host for HostState {
    fn list_grants(&mut self) -> Vec<host::grants::grants::EffectiveGrant> {
        grants_list(&self.grants)
    }
    fn grants_for_interface(
        &mut self,
        iface: host::grants::grants::InterfaceId,
    ) -> Vec<host::grants::grants::EffectiveGrant> {
        grants_for(&self.grants, &iface)
    }
    fn require(
        &mut self,
        iface: host::grants::grants::InterfaceId,
        operation: String,
    ) -> Result<(), String> {
        grants_require(&self.grants, &iface, &operation)
    }
}

// -----------------------------------------------------------------------------
// Host trait impls on GuestStoreState — inner-store surfaces.
//
// Same bodies as the HostState impls above, reading from the inner
// store's own bootstrap / caps ctx (populated by `with_outer_ctx` at
// store creation). Lets a target loaded via adapter-wasmtime's inner
// ComponentLinker call host:bootstrap.get-artifact / host:caps.has /
// host:wasmtime/runtime-info without the CP-routed path falling back.
// -----------------------------------------------------------------------------

impl host::bootstrap::bootstrap::Host for GuestStoreState {
    fn list_artifacts(&mut self) -> Vec<host::bootstrap::bootstrap::ArtifactDescriptor> {
        self.bootstrap
            .artifacts
            .iter()
            .map(
                |(name, art)| host::bootstrap::bootstrap::ArtifactDescriptor {
                    name: name.clone(),
                    role: art.role.clone(),
                    digest: art.digest.clone(),
                    size: art.bytes.len() as u64,
                },
            )
            .collect()
    }

    fn get_artifact(&mut self, name: String) -> Result<Vec<u8>, String> {
        self.bootstrap
            .artifacts
            .get(&name)
            .map(|a| a.bytes.clone())
            .ok_or_else(|| format!("no artifact named {name:?}"))
    }

    fn args(&mut self) -> Vec<String> {
        self.bootstrap.args.clone()
    }
}

impl host::caps::caps::Host for GuestStoreState {
    fn granted(&mut self) -> Vec<String> {
        self.caps.granted.iter().cloned().collect()
    }

    fn has(&mut self, name: String) -> bool {
        self.caps.granted.contains(&name)
    }

    fn require(&mut self, name: String) -> Result<(), String> {
        if self.caps.granted.contains(&name) {
            Ok(())
        } else {
            Err(format!(
                "policy requires cap {name:?} but it wasn't granted"
            ))
        }
    }
}

impl host::grants::grants::Host for GuestStoreState {
    fn list_grants(&mut self) -> Vec<host::grants::grants::EffectiveGrant> {
        grants_list(&self.grants)
    }
    fn grants_for_interface(
        &mut self,
        iface: host::grants::grants::InterfaceId,
    ) -> Vec<host::grants::grants::EffectiveGrant> {
        grants_for(&self.grants, &iface)
    }
    fn require(
        &mut self,
        iface: host::grants::grants::InterfaceId,
        operation: String,
    ) -> Result<(), String> {
        grants_require(&self.grants, &iface, &operation)
    }
}

impl w::runtime_info::Host for GuestStoreState {
    fn wasmtime_version(&mut self) -> String {
        WASMTIME_VERSION.to_string()
    }
    fn wit_version(&mut self) -> String {
        WIT_VERSION.to_string()
    }
}

impl latest::host::wasmtime::runtime_info::Host for GuestStoreState {
    fn wasmtime_version(&mut self) -> String {
        WASMTIME_VERSION.to_string()
    }
    fn wit_version(&mut self) -> String {
        WIT_VERSION_LATEST.to_string()
    }
    fn embedder_name(&mut self) -> String {
        EMBEDDER_NAME.to_string()
    }
}

// ---------------------------------------------------------------------------
// wasmos:host/timers — Layer-1 uniform sleep primitive (ADR 0004).
//
// Both `HostState` and `GuestStoreState` implement the interface because the
// adapter-wasm-cm component (or a perf-native adapter) may be linked
// against either lane: the outer host linker or the inner GuestStoreState
// linker built inside `HostComponentLinker::new`. Both delegate to the
// same tokio-driven helpers.
//
// Monotonic reference: `std::time::Instant`, captured lazily via a
// process-wide OnceLock so `monotonic-now-nanos` reports nanoseconds
// since wasmos-runtime's first observation of the clock. Guests only
// need self-consistency (deadline math), not a specific epoch.
//
// Errors: WIT signature is `result<_, error>` from `wasmos:runtime/types`.
// Sleep cannot fail at the host in any realistic scenario, so both wait-*
// return `Ok(())` unconditionally. The `error` slot exists so future
// host implementations (e.g. the browser/Workers Layer-1 that needs
// Atomics.wait on SAB) can surface `unsupported` when the mechanism is
// missing.
// ---------------------------------------------------------------------------

/// Process-wide anchor for the monotonic clock. Set on first read; stays
/// fixed for the lifetime of the process so subsequent readings are
/// monotonic-relative to it.
static MONOTONIC_EPOCH: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();

fn timers_monotonic_now_nanos() -> u64 {
    let epoch = MONOTONIC_EPOCH.get_or_init(std::time::Instant::now);
    // Duration::as_nanos returns u128; realistic process lifetimes stay
    // well under u64::MAX ns (≈ 584 years). Saturating cast keeps the
    // API infallible.
    let d = epoch.elapsed();
    u64::try_from(d.as_nanos()).unwrap_or(u64::MAX)
}

async fn timers_wait_for_nanos(nanos: u64) {
    if nanos == 0 {
        return;
    }
    let dur = std::time::Duration::from_nanos(nanos);
    // Run the sleep inside `spawn_blocking` so it doesn't lean on the
    // outer runtime's timer wheel in a way that couples wasmos-runtime
    // to `#[tokio::main(flavor = "multi_thread")]`. Any tokio runtime
    // driving the outer async layer already spawns a worker pool.
    let _ = tokio::task::spawn_blocking(move || std::thread::sleep(dur)).await;
}

async fn timers_wait_until_nanos(deadline_ns: u64) {
    let now = timers_monotonic_now_nanos();
    if deadline_ns <= now {
        return;
    }
    let remaining = deadline_ns - now;
    timers_wait_for_nanos(remaining).await;
}

impl wasmos::host::timers::Host for HostState {
    async fn wait_for_nanos(
        &mut self,
        nanos: u64,
    ) -> std::result::Result<(), wasmos::runtime::types::Error> {
        timers_wait_for_nanos(nanos).await;
        Ok(())
    }
    async fn wait_until_nanos(
        &mut self,
        deadline_monotonic_ns: u64,
    ) -> std::result::Result<(), wasmos::runtime::types::Error> {
        timers_wait_until_nanos(deadline_monotonic_ns).await;
        Ok(())
    }
    async fn monotonic_now_nanos(&mut self) -> u64 {
        timers_monotonic_now_nanos()
    }
}

impl wasmos::host::timers::Host for GuestStoreState {
    async fn wait_for_nanos(
        &mut self,
        nanos: u64,
    ) -> std::result::Result<(), wasmos::runtime::types::Error> {
        timers_wait_for_nanos(nanos).await;
        Ok(())
    }
    async fn wait_until_nanos(
        &mut self,
        deadline_monotonic_ns: u64,
    ) -> std::result::Result<(), wasmos::runtime::types::Error> {
        timers_wait_until_nanos(deadline_monotonic_ns).await;
        Ok(())
    }
    async fn monotonic_now_nanos(&mut self) -> u64 {
        timers_monotonic_now_nanos()
    }
}

// ---------------------------------------------------------------------------
// wasmos:host/http — Layer-1 uniform fetch primitive (ADR 0004).
//
// Same dual-lane story as timers. `reqwest::blocking::Client` actually
// blocks the calling thread until the full response is buffered; to
// avoid stalling a tokio worker we run each request inside
// `tokio::task::spawn_blocking`. The `http_fetch` helper is the single
// point of truth; both Host impls delegate.
//
// Timeout: reqwest's blocking client takes a `std::time::Duration`. A
// `timeout-ns` of 0 means "no timeout override" (per the WIT doc) — we
// simply skip `builder.timeout(...)` in that case so the reqwest default
// applies.
//
// Error mapping:
// - URL / method / header parse failures -> invalid-argument
// - Connect / TLS / read / timeout       -> io
// - spawn_blocking panic / cancel        -> internal
// ---------------------------------------------------------------------------

use wasmos::host::http::{Request as HttpRequest, Response as HttpResponse};
use wasmos::runtime::types::{Error as WasmosError, ErrorCategory as WasmosErrCat};

/// Blocking reqwest client, built once per process. Reused across all
/// `fetch` calls so connection pooling actually works. Timeout is applied
/// per-request via `RequestBuilder::timeout` — no global default here.
fn http_client() -> &'static reqwest::blocking::Client {
    static CLIENT: std::sync::OnceLock<reqwest::blocking::Client> = std::sync::OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::blocking::Client::builder()
            .build()
            .expect("reqwest::blocking::Client build")
    })
}

fn http_parse_method(s: &str) -> std::result::Result<reqwest::Method, WasmosError> {
    reqwest::Method::from_bytes(s.as_bytes()).map_err(|e| WasmosError {
        category: WasmosErrCat::InvalidArgument,
        message: format!("invalid HTTP method {s:?}: {e}"),
    })
}

fn http_classify_reqwest_err(e: reqwest::Error) -> WasmosError {
    // reqwest doesn't expose a granular error-kind enum publicly enough
    // to cleanly distinguish "builder / URL parse" vs "network I/O",
    // so lean on the Builder marker for URL/builder failures and treat
    // everything else as `io`. Timeout is a subclass of io — same
    // classification; the message carries the distinction.
    let category = if e.is_builder() {
        WasmosErrCat::InvalidArgument
    } else {
        WasmosErrCat::Io
    };
    WasmosError {
        category,
        message: format!("reqwest: {e}"),
    }
}

async fn http_fetch(req: HttpRequest) -> std::result::Result<HttpResponse, WasmosError> {
    let outcome =
        tokio::task::spawn_blocking(move || -> std::result::Result<HttpResponse, WasmosError> {
            let client = http_client();
            let method = http_parse_method(&req.method)?;
            let mut builder = client.request(method, &req.url);

            for (name, value) in req.headers.into_iter() {
                let hname = reqwest::header::HeaderName::from_bytes(name.as_bytes()).map_err(
                    |e| WasmosError {
                        category: WasmosErrCat::InvalidArgument,
                        message: format!("invalid header name {name:?}: {e}"),
                    },
                )?;
                let hval =
                    reqwest::header::HeaderValue::from_bytes(&value).map_err(|e| WasmosError {
                        category: WasmosErrCat::InvalidArgument,
                        message: format!("invalid header value for {name:?}: {e}"),
                    })?;
                builder = builder.header(hname, hval);
            }

            if req.timeout_ns > 0 {
                builder = builder.timeout(std::time::Duration::from_nanos(req.timeout_ns));
            }

            if !req.body.is_empty() {
                builder = builder.body(req.body);
            }

            let resp = builder.send().map_err(http_classify_reqwest_err)?;
            let status = resp.status().as_u16();
            let headers: Vec<(String, Vec<u8>)> = resp
                .headers()
                .iter()
                .map(|(k, v)| (k.as_str().to_string(), v.as_bytes().to_vec()))
                .collect();
            let body = resp.bytes().map_err(http_classify_reqwest_err)?.to_vec();
            Ok(HttpResponse {
                status,
                headers,
                body,
            })
        })
        .await;

    match outcome {
        Ok(inner) => inner,
        Err(join_err) => Err(WasmosError {
            category: WasmosErrCat::Internal,
            message: format!("http fetch task panicked or was cancelled: {join_err}"),
        }),
    }
}

impl wasmos::host::http::Host for HostState {
    async fn fetch(
        &mut self,
        req: HttpRequest,
    ) -> std::result::Result<HttpResponse, WasmosError> {
        http_fetch(req).await
    }
}

impl wasmos::host::http::Host for GuestStoreState {
    async fn fetch(
        &mut self,
        req: HttpRequest,
    ) -> std::result::Result<HttpResponse, WasmosError> {
        http_fetch(req).await
    }
}

// ---------------------------------------------------------------------------
// wasmos:host/websocket — Layer-1 uniform WebSocket primitive
// (ADR-0007).
//
// Same "sync-inside-spawn_blocking" pattern as wasmos:host/http: the
// synchronous `tungstenite` crate drives handshake / send / recv, all
// wrapped in `tokio::task::spawn_blocking` so the async host method
// doesn't stall a tokio worker for the duration of the round-trip.
//
// The `connection` resource stores an `Arc<std::sync::Mutex<...>>`
// around the tungstenite socket so each op can clone the Arc, ship it
// to `spawn_blocking`, lock the mutex, and mutate the socket without
// borrowing from the ResourceTable across an await point.
//
// Both `Host` and `HostConnection` are implemented for HostState and
// for GuestStoreState so nested components can use WebSocket too.
// ---------------------------------------------------------------------------

use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Message, WebSocket};
use wasmos::host::websocket::{Frame as HostWsFrame, HostConnection as HostWsConnection};

type WsSocket = WebSocket<MaybeTlsStream<std::net::TcpStream>>;
type WsSocketArc = std::sync::Arc<std::sync::Mutex<WsSocket>>;

/// Classify a `tungstenite::Error` into the shared wasmos error
/// taxonomy. Handshake / URL / header errors are `invalid-argument`;
/// clean close and transport failure both land as `io` with a
/// distinguishing message prefix (the `tegmentum:common/errors`
/// taxonomy has no dedicated `closed` variant; adding one is a
/// wider-scope refactor). Callers that need to distinguish clean
/// close from transport failure inspect the message text for the
/// `websocket closed` prefix.
fn ws_classify_err(e: tungstenite::Error) -> WasmosError {
    use tungstenite::Error as TE;
    let (category, prefix) = match &e {
        TE::ConnectionClosed | TE::AlreadyClosed => (WasmosErrCat::Io, "websocket closed"),
        TE::Url(_) | TE::HttpFormat(_) | TE::Http(_) => {
            (WasmosErrCat::InvalidArgument, "websocket handshake")
        }
        TE::Protocol(_) => (WasmosErrCat::InvalidArgument, "websocket protocol"),
        TE::Utf8(_) => (WasmosErrCat::InvalidArgument, "websocket utf8"),
        _ => (WasmosErrCat::Io, "websocket io"),
    };
    WasmosError {
        category,
        message: format!("{prefix}: {e}"),
    }
}

async fn ws_open(
    url: String,
    subprotocols: Option<Vec<String>>,
    headers: Option<Vec<(String, Vec<u8>)>>,
) -> std::result::Result<HostWebsocketConnection, WasmosError> {
    let outcome = tokio::task::spawn_blocking(
        move || -> std::result::Result<HostWebsocketConnection, WasmosError> {
            use tungstenite::client::IntoClientRequest;
            let mut req = url.as_str().into_client_request().map_err(ws_classify_err)?;
            // Subprotocols surface as a comma-separated
            // `Sec-WebSocket-Protocol` header per RFC 6455 §4.1.
            if let Some(protos) = subprotocols {
                if !protos.is_empty() {
                    let joined = protos.join(", ");
                    let val =
                        tungstenite::http::HeaderValue::from_str(&joined).map_err(|e| {
                            WasmosError {
                                category: WasmosErrCat::InvalidArgument,
                                message: format!("invalid subprotocol list {joined:?}: {e}"),
                            }
                        })?;
                    req.headers_mut().insert("sec-websocket-protocol", val);
                }
            }
            if let Some(hs) = headers {
                for (name, value) in hs {
                    let hname = tungstenite::http::HeaderName::from_bytes(name.as_bytes())
                        .map_err(|e| WasmosError {
                            category: WasmosErrCat::InvalidArgument,
                            message: format!("invalid header name {name:?}: {e}"),
                        })?;
                    let hval = tungstenite::http::HeaderValue::from_bytes(&value).map_err(|e| {
                        WasmosError {
                            category: WasmosErrCat::InvalidArgument,
                            message: format!("invalid header value for {name:?}: {e}"),
                        }
                    })?;
                    req.headers_mut().insert(hname, hval);
                }
            }
            let (socket, _resp) = tungstenite::connect(req).map_err(ws_classify_err)?;
            Ok(HostWebsocketConnection::new(socket))
        },
    )
    .await;
    match outcome {
        Ok(inner) => inner,
        Err(join_err) => Err(WasmosError {
            category: WasmosErrCat::Internal,
            message: format!("websocket open task panicked or was cancelled: {join_err}"),
        }),
    }
}

async fn ws_send(arc: WsSocketArc, frame: HostWsFrame) -> std::result::Result<(), WasmosError> {
    let outcome = tokio::task::spawn_blocking(move || -> std::result::Result<(), WasmosError> {
        let mut guard = arc.lock().map_err(|_| WasmosError {
            category: WasmosErrCat::Internal,
            message: "websocket mutex poisoned".to_string(),
        })?;
        let msg = match frame {
            HostWsFrame::Text(s) => Message::text(s),
            HostWsFrame::Binary(b) => Message::binary(b),
        };
        guard.send(msg).map_err(ws_classify_err)
    })
    .await;
    match outcome {
        Ok(inner) => inner,
        Err(join_err) => Err(WasmosError {
            category: WasmosErrCat::Internal,
            message: format!("websocket send task panicked or was cancelled: {join_err}"),
        }),
    }
}

async fn ws_recv(arc: WsSocketArc) -> std::result::Result<HostWsFrame, WasmosError> {
    let outcome =
        tokio::task::spawn_blocking(move || -> std::result::Result<HostWsFrame, WasmosError> {
            let mut guard = arc.lock().map_err(|_| WasmosError {
                category: WasmosErrCat::Internal,
                message: "websocket mutex poisoned".to_string(),
            })?;
            // Skip over ping / pong / close-echo control frames so the
            // caller only sees data frames. Tungstenite auto-responds
            // to pings; we surface close as an error with category
            // `closed` for parity with browser + JS backends.
            loop {
                let msg = guard.read().map_err(ws_classify_err)?;
                match msg {
                    Message::Text(s) => return Ok(HostWsFrame::Text(s.to_string())),
                    Message::Binary(b) => return Ok(HostWsFrame::Binary(b.to_vec())),
                    Message::Close(_) => {
                        return Err(WasmosError {
                            category: WasmosErrCat::Io,
                            message: "websocket closed: peer sent close frame".to_string(),
                        });
                    }
                    // Control frames (Ping / Pong / Frame) are handled
                    // internally by tungstenite; if any leak through
                    // (Pong echo, protocol Frame variant) we just loop.
                    _ => continue,
                }
            }
        })
        .await;
    match outcome {
        Ok(inner) => inner,
        Err(join_err) => Err(WasmosError {
            category: WasmosErrCat::Internal,
            message: format!("websocket recv task panicked or was cancelled: {join_err}"),
        }),
    }
}

async fn ws_close(
    arc: WsSocketArc,
    code: Option<u16>,
    reason: Option<String>,
) -> std::result::Result<(), WasmosError> {
    let outcome = tokio::task::spawn_blocking(move || -> std::result::Result<(), WasmosError> {
        let mut guard = arc.lock().map_err(|_| WasmosError {
            category: WasmosErrCat::Internal,
            message: "websocket mutex poisoned".to_string(),
        })?;
        let close_frame = match (code, reason) {
            (None, None) => None,
            (code, reason) => Some(tungstenite::protocol::CloseFrame {
                code: tungstenite::protocol::frame::coding::CloseCode::from(
                    code.unwrap_or(1000),
                ),
                reason: reason.unwrap_or_default().into(),
            }),
        };
        // `close` queues the close frame; a subsequent `read` will
        // observe the peer's close ack (or a hard error if the peer
        // never acks). Both are surfaceable via the recv path.
        match guard.close(close_frame) {
            Ok(()) => Ok(()),
            // Tungstenite returns AlreadyClosed if the peer initiated
            // close first — treat as a no-op success on this side.
            Err(tungstenite::Error::AlreadyClosed | tungstenite::Error::ConnectionClosed) => Ok(()),
            Err(e) => Err(ws_classify_err(e)),
        }
    })
    .await;
    match outcome {
        Ok(inner) => inner,
        Err(join_err) => Err(WasmosError {
            category: WasmosErrCat::Internal,
            message: format!("websocket close task panicked or was cancelled: {join_err}"),
        }),
    }
}

// Interface-level Host trait — no top-level functions on
// `wasmos:host/websocket`, everything lives on the resource.
impl wasmos::host::websocket::Host for HostState {}
impl wasmos::host::websocket::Host for GuestStoreState {}

impl HostWsConnection for HostState {
    async fn open(
        &mut self,
        url: String,
        subprotocols: Option<Vec<String>>,
        headers: Option<Vec<(String, Vec<u8>)>>,
    ) -> std::result::Result<Resource<HostWebsocketConnection>, WasmosError> {
        let conn = ws_open(url, subprotocols, headers).await?;
        self.table.push(conn).map_err(|e| WasmosError {
            category: WasmosErrCat::Internal,
            message: format!("websocket resource table push: {e}"),
        })
    }

    async fn send(
        &mut self,
        self_: Resource<HostWebsocketConnection>,
        frame: HostWsFrame,
    ) -> std::result::Result<(), WasmosError> {
        let arc = {
            let conn = self.table.get(&self_).map_err(|e| WasmosError {
                category: WasmosErrCat::InvalidArgument,
                message: format!("websocket handle: {e}"),
            })?;
            conn.arc()
        };
        ws_send(arc, frame).await
    }

    async fn recv(
        &mut self,
        self_: Resource<HostWebsocketConnection>,
    ) -> std::result::Result<HostWsFrame, WasmosError> {
        let arc = {
            let conn = self.table.get(&self_).map_err(|e| WasmosError {
                category: WasmosErrCat::InvalidArgument,
                message: format!("websocket handle: {e}"),
            })?;
            conn.arc()
        };
        ws_recv(arc).await
    }

    async fn close(
        &mut self,
        self_: Resource<HostWebsocketConnection>,
        code: Option<u16>,
        reason: Option<String>,
    ) -> std::result::Result<(), WasmosError> {
        let arc = {
            let conn = self.table.get(&self_).map_err(|e| WasmosError {
                category: WasmosErrCat::InvalidArgument,
                message: format!("websocket handle: {e}"),
            })?;
            conn.arc()
        };
        ws_close(arc, code, reason).await
    }

    async fn drop(
        &mut self,
        rep: Resource<HostWebsocketConnection>,
    ) -> wasmtime::Result<()> {
        self.table.delete(rep).map(|_| ()).map_err(wt_err)
    }
}

// GuestStoreState mirrors HostState — nested components loaded through
// the inner store (see the linker set up in `HostComponentLinker::new`)
// need to reach the same WebSocket primitive.
impl HostWsConnection for GuestStoreState {
    async fn open(
        &mut self,
        url: String,
        subprotocols: Option<Vec<String>>,
        headers: Option<Vec<(String, Vec<u8>)>>,
    ) -> std::result::Result<Resource<HostWebsocketConnection>, WasmosError> {
        let conn = ws_open(url, subprotocols, headers).await?;
        self.wasi_p2_table.push(conn).map_err(|e| WasmosError {
            category: WasmosErrCat::Internal,
            message: format!("websocket resource table push: {e}"),
        })
    }

    async fn send(
        &mut self,
        self_: Resource<HostWebsocketConnection>,
        frame: HostWsFrame,
    ) -> std::result::Result<(), WasmosError> {
        let arc = {
            let conn = self.wasi_p2_table.get(&self_).map_err(|e| WasmosError {
                category: WasmosErrCat::InvalidArgument,
                message: format!("websocket handle: {e}"),
            })?;
            conn.arc()
        };
        ws_send(arc, frame).await
    }

    async fn recv(
        &mut self,
        self_: Resource<HostWebsocketConnection>,
    ) -> std::result::Result<HostWsFrame, WasmosError> {
        let arc = {
            let conn = self.wasi_p2_table.get(&self_).map_err(|e| WasmosError {
                category: WasmosErrCat::InvalidArgument,
                message: format!("websocket handle: {e}"),
            })?;
            conn.arc()
        };
        ws_recv(arc).await
    }

    async fn close(
        &mut self,
        self_: Resource<HostWebsocketConnection>,
        code: Option<u16>,
        reason: Option<String>,
    ) -> std::result::Result<(), WasmosError> {
        let arc = {
            let conn = self.wasi_p2_table.get(&self_).map_err(|e| WasmosError {
                category: WasmosErrCat::InvalidArgument,
                message: format!("websocket handle: {e}"),
            })?;
            conn.arc()
        };
        ws_close(arc, code, reason).await
    }

    async fn drop(
        &mut self,
        rep: Resource<HostWebsocketConnection>,
    ) -> wasmtime::Result<()> {
        self.wasi_p2_table.delete(rep).map(|_| ()).map_err(wt_err)
    }
}

// ---------------------------------------------------------------------------
// wasmos:host/http-streaming — Layer-1 streaming fetch primitive
// (ADR-0003 §Streaming).
//
// Real bridge over the reqwest-async pump in src/http_streaming.rs.
// Uses wasmtime 47.0.2's public `wasmtime::component::{StreamReader,
// StreamProducer, StreamConsumer}` surface:
//
// * The inbound request body `stream<u8>` is `pipe()`d into
//   `RequestBodyConsumer`, which copies chunks into an unbounded mpsc.
//   The mpsc receiver becomes a `futures::Stream` that reqwest's
//   `Body::wrap_stream` consumes — this drives the request pump end-
//   to-end without touching disk or blocking the tokio scheduler.
//
// * The outbound response body from `fetch_streaming` is a
//   `Stream<Item = Result<Bytes, WasmosError>>`; it is wrapped in
//   `ResponseBodyProducer` and handed to `StreamReader::new` to
//   materialise a `StreamReader<u8>` the guest reads chunk-by-chunk.
//   Mid-body errors surface as `StreamResult::Dropped` on the reader
//   (ADR-0003 §Streaming truncation semantics).
//
// The inner `GuestData` lane stays unsupported — nested wasmtime
// stores can't drive host-owned stream-producers today (the
// concurrent event loop lives on the outer store), matching the
// existing constraint on adapter-wasmtime nested instantiation.
// ---------------------------------------------------------------------------

use wasmos::host::http_streaming::StreamingRequest as HttpStreamingRequest;
use wasmos::host::http_streaming::StreamingResponse as HttpStreamingResponse;

fn http_streaming_unsupported_err() -> WasmosError {
    WasmosError {
        category: WasmosErrCat::Unsupported,
        message: "wasmos:host/http-streaming: nested-store streaming HTTP is \
                  unsupported. The outer wasmtime store implements the real \
                  bridge; nested stores instantiated via host:wasmtime/store \
                  cannot drive host-owned stream producers (their event loop \
                  is not the outer store's). Use the buffered wasmos:host/http \
                  primitive from nested code."
            .to_string(),
    }
}

// The `fetch` fn is `async func` in the WIT; wit-bindgen 47 partitions
// async funcs into `HostWithStore<T>` (they need concurrent-store
// access). `Host` becomes a marker with no methods for interfaces
// whose funcs all live on `WithStore`.
impl wasmos::host::http_streaming::Host for HostState {}
impl wasmos::host::http_streaming::Host for GuestStoreState {}

// ---- Consumer: guest request body -> reqwest ---------------------------
//
// `pipe()`d on top of the incoming `StreamReader<u8>`. Each poll_consume
// call drains whatever bytes the writer produced this round into an
// unbounded mpsc, which the outbound reqwest body stream drains
// asynchronously. Dropping the consumer (writer closed / instance
// disposed) drops the mpsc sender and signals EOF to reqwest.
struct RequestBodyConsumer {
    tx: tokio::sync::mpsc::UnboundedSender<
        std::result::Result<bytes::Bytes, std::io::Error>,
    >,
}

impl<D> wasmtime::component::StreamConsumer<D> for RequestBodyConsumer {
    type Item = u8;

    fn poll_consume(
        self: std::pin::Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
        store: wasmtime::StoreContextMut<'_, D>,
        src: wasmtime::component::Source<'_, Self::Item>,
        _finish: bool,
    ) -> std::task::Poll<wasmtime::Result<wasmtime::component::StreamResult>> {
        // Mirrors wasmtime-wasi-http's UnlimitedGuestBodyConsumer: drain
        // whatever bytes the writer sent this round (possibly zero),
        // forward to reqwest via the unbounded mpsc. Zero-length writes
        // are legal and cheap; unbounded means the reserve step never
        // stalls — the wasi-http PollSender path is overkill here.
        use wasmtime::component::StreamResult;
        let mut src = src.as_direct(store);
        let buf = src.remaining();
        let n = buf.len();
        let chunk = bytes::Bytes::copy_from_slice(buf);
        src.mark_read(n);
        if self.tx.send(Ok(chunk)).is_err() {
            // Reqwest side dropped the receiver — signal drop upstream.
            return std::task::Poll::Ready(Ok(StreamResult::Dropped));
        }
        std::task::Poll::Ready(Ok(StreamResult::Completed))
    }
}

// ---- Producer: reqwest response body -> guest stream<u8> ----------------
//
// Handed to `StreamReader::new` to materialise the caller-visible
// response body. Each poll_produce polls the underlying reqwest
// `bytes_stream()`; on a chunk, sets it as the destination buffer
// (Bytes is WriteBuffer<u8> under the component-model-bytes feature).
// End-of-stream and mid-body errors both surface as `Dropped` per
// ADR-0003 §Streaming truncation semantics — the WIT layer surfaces
// mid-body errors through stream cancellation, not the outer result.
struct ResponseBodyProducer {
    body: std::pin::Pin<
        Box<
            dyn futures_core::Stream<Item = std::result::Result<bytes::Bytes, WasmosError>>
                + Send,
        >,
    >,
}

impl<D> wasmtime::component::StreamProducer<D> for ResponseBodyProducer {
    type Item = u8;
    type Buffer = bytes::Bytes;

    fn poll_produce<'a>(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        _store: wasmtime::StoreContextMut<'a, D>,
        mut dst: wasmtime::component::Destination<'a, Self::Item, Self::Buffer>,
        finish: bool,
    ) -> std::task::Poll<wasmtime::Result<wasmtime::component::StreamResult>> {
        use wasmtime::component::StreamResult;
        // `Self: Unpin` — no PhantomPinned — so this is safe.
        let this = self.get_mut();
        match this.body.as_mut().poll_next(cx) {
            std::task::Poll::Ready(Some(Ok(chunk))) => {
                if chunk.is_empty() {
                    // Zero-length data frame — skip and let the reader
                    // re-poll rather than delivering an empty write
                    // (which would trip StreamProducer's "at least one
                    // item on Completed" contract for non-zero reads).
                    cx.waker().wake_by_ref();
                    std::task::Poll::Pending
                } else {
                    dst.set_buffer(chunk);
                    std::task::Poll::Ready(Ok(StreamResult::Completed))
                }
            }
            std::task::Poll::Ready(Some(Err(_e))) => {
                // Mid-body error: surface as Dropped so the reader
                // sees stream cancellation. The `result<_, error>` on
                // fetch has already returned Ok(response); WIT
                // semantics require mid-body errors flow via the
                // stream half, not the outer result.
                std::task::Poll::Ready(Ok(StreamResult::Dropped))
            }
            std::task::Poll::Ready(None) => {
                std::task::Poll::Ready(Ok(StreamResult::Dropped))
            }
            std::task::Poll::Pending if finish => {
                std::task::Poll::Ready(Ok(StreamResult::Cancelled))
            }
            std::task::Poll::Pending => std::task::Poll::Pending,
        }
    }
}

// `HostWithStore<T>` is implemented on the `HasData::Data<'_>` carrier,
// which for us is `HostData` (the marker struct plumbing `&mut
// HostState` into bindgen's dispatch). The outer store owns the
// wasmtime concurrent event loop, so this is where the real bridge
// lives; the inner `GuestData` lane below stays stubbed for now.
impl<T> wasmos::host::http_streaming::HostWithStore<T> for HostData
where
    T: 'static,
{
    async fn fetch(
        accessor: &wasmtime::component::Accessor<T, Self>,
        req: HttpStreamingRequest,
        body: wasmtime::component::StreamReader<u8>,
    ) -> std::result::Result<HttpStreamingResponse, WasmosError> {
        // Bridge guest request body -> reqwest via unbounded mpsc.
        // The consumer's Drop closes the tx, signalling EOF to reqwest.
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<
            std::result::Result<bytes::Bytes, std::io::Error>,
        >();
        accessor
            .with(|mut access| body.pipe(&mut access, RequestBodyConsumer { tx }))
            .map_err(|e| WasmosError {
                category: WasmosErrCat::Io,
                message: format!("pipe request body stream: {e}"),
            })?;

        // Convert the mpsc receiver into a futures::Stream reqwest's
        // Body::wrap_stream can consume. `stream::unfold` closes the
        // stream when `rx.recv()` returns `None` (all senders dropped).
        let req_body_stream =
            futures_util::stream::unfold(rx, |mut rx| async move {
                rx.recv().await.map(|item| (item, rx))
            });

        // Layer-1 primitive call. Runs the request end-to-end; returns
        // as soon as response headers land. Body chunks continue to
        // arrive lazily via `resp.body`.
        let resp = crate::http_streaming::fetch_streaming(
            crate::http_streaming::StreamingRequest {
                method: req.method,
                url: req.url,
                headers: req.headers,
                timeout_ns: req.timeout_ns,
            },
            req_body_stream,
        )
        .await?;

        let status = resp.status;
        let headers = resp.headers;

        // Wrap the reqwest body stream in a StreamProducer and
        // register it with the store to get a StreamReader<u8> the
        // guest can drain.
        let producer = ResponseBodyProducer { body: resp.body };
        let response_body_reader = accessor
            .with(|mut access| {
                wasmtime::component::StreamReader::new(&mut access, producer)
            })
            .map_err(|e| WasmosError {
                category: WasmosErrCat::Io,
                message: format!("StreamReader::new(response body): {e}"),
            })?;

        Ok(HttpStreamingResponse {
            status,
            headers,
            body: response_body_reader,
        })
    }
}

// Inner nested-store lane — see module comment. Nested wasmtime stores
// don't own the outer concurrent event loop, so host-owned stream
// producers can't make progress there. Callers hit this only when a
// target loaded via adapter-wasmtime tries to use streaming HTTP;
// they should fall back to the buffered wasmos:host/http.
impl<T> wasmos::host::http_streaming::HostWithStore<T> for GuestData
where
    T: 'static,
{
    async fn fetch(
        _accessor: &wasmtime::component::Accessor<T, Self>,
        _req: HttpStreamingRequest,
        _body: wasmtime::component::StreamReader<u8>,
    ) -> std::result::Result<HttpStreamingResponse, WasmosError> {
        Err(http_streaming_unsupported_err())
    }
}

// wasmos:runtime/types is a pure-type interface — no functions to
// serve. bindgen still emits a marker `Host` trait; implement it on
// both lanes so the bindgen'd add_to_linker plumbing accepts the
// state type.
impl wasmos::runtime::types::Host for HostState {}
impl wasmos::runtime::types::Host for GuestStoreState {}

// tegmentum:common/errors is pulled in transitively via
// wasmos:runtime/types — same marker-only story.
impl tegmentum::common::errors::Host for HostState {}
impl tegmentum::common::errors::Host for GuestStoreState {}

impl w::trap::Host for HostState {}

impl w::config::HostEngineConfig for HostState {
    fn new(&mut self) -> Resource<HostEngineConfig> {
        self.table
            .push(wasmtime::Config::new())
            .expect("config table push")
    }

    fn set_debug_info(&mut self, self_: Resource<HostEngineConfig>, enable: bool) {
        if let Ok(c) = self.table.get_mut(&self_) {
            c.debug_info(enable);
        }
    }
    fn set_consume_fuel(&mut self, self_: Resource<HostEngineConfig>, enable: bool) {
        if let Ok(c) = self.table.get_mut(&self_) {
            c.consume_fuel(enable);
        }
    }
    fn set_epoch_interruption(&mut self, self_: Resource<HostEngineConfig>, enable: bool) {
        if let Ok(c) = self.table.get_mut(&self_) {
            c.epoch_interruption(enable);
        }
    }
    fn set_cranelift_opt_level(
        &mut self,
        self_: Resource<HostEngineConfig>,
        level: w::config::OptLevel,
    ) {
        let l = match level {
            w::config::OptLevel::None => wasmtime::OptLevel::None,
            w::config::OptLevel::Speed => wasmtime::OptLevel::Speed,
            w::config::OptLevel::SpeedAndSize => wasmtime::OptLevel::SpeedAndSize,
        };
        if let Ok(c) = self.table.get_mut(&self_) {
            c.cranelift_opt_level(l);
        }
    }
    fn set_strategy(&mut self, self_: Resource<HostEngineConfig>, strategy: w::config::Strategy) {
        let s = match strategy {
            w::config::Strategy::Auto => wasmtime::Strategy::Auto,
            w::config::Strategy::Cranelift => wasmtime::Strategy::Cranelift,
        };
        if let Ok(c) = self.table.get_mut(&self_) {
            c.strategy(s);
        }
    }
    fn set_wasm_threads(&mut self, self_: Resource<HostEngineConfig>, enable: bool) {
        if let Ok(c) = self.table.get_mut(&self_) {
            c.wasm_threads(enable);
        }
    }
    fn set_wasm_reference_types(&mut self, self_: Resource<HostEngineConfig>, enable: bool) {
        if let Ok(c) = self.table.get_mut(&self_) {
            c.wasm_reference_types(enable);
        }
    }
    fn set_wasm_simd(&mut self, self_: Resource<HostEngineConfig>, enable: bool) {
        if let Ok(c) = self.table.get_mut(&self_) {
            c.wasm_simd(enable);
        }
    }
    fn set_wasm_bulk_memory(&mut self, self_: Resource<HostEngineConfig>, enable: bool) {
        if let Ok(c) = self.table.get_mut(&self_) {
            c.wasm_bulk_memory(enable);
        }
    }
    fn set_wasm_multi_value(&mut self, self_: Resource<HostEngineConfig>, enable: bool) {
        if let Ok(c) = self.table.get_mut(&self_) {
            c.wasm_multi_value(enable);
        }
    }
    fn set_wasm_multi_memory(&mut self, self_: Resource<HostEngineConfig>, enable: bool) {
        if let Ok(c) = self.table.get_mut(&self_) {
            c.wasm_multi_memory(enable);
        }
    }
    fn set_wasm_memory64(&mut self, self_: Resource<HostEngineConfig>, enable: bool) {
        if let Ok(c) = self.table.get_mut(&self_) {
            c.wasm_memory64(enable);
        }
    }
    fn set_shared_memory(&mut self, self_: Resource<HostEngineConfig>, enable: bool) {
        if let Ok(c) = self.table.get_mut(&self_) {
            c.shared_memory(enable);
        }
    }
    fn drop(&mut self, rep: Resource<HostEngineConfig>) -> wasmtime::Result<()> {
        self.table.delete(rep).map(|_| ()).map_err(wt_err)
    }
}

impl w::config::Host for HostState {}

impl w::engine::HostEngine for HostState {
    fn new(&mut self) -> Resource<HostEngine> {
        let engine = wasmtime::Engine::default();
        self.table.push(engine).expect("engine table push")
    }

    fn from_config(
        &mut self,
        config: Resource<HostEngineConfig>,
    ) -> std::result::Result<Resource<HostEngine>, Error> {
        let config = self.table.delete(config).map_err(err)?;
        let engine = wasmtime::Engine::new(&config).map_err(err)?;
        self.table.push(engine).map_err(err)
    }

    fn increment_epoch(&mut self, self_: Resource<HostEngine>) {
        if let Ok(e) = self.table.get(&self_) {
            e.increment_epoch();
        }
    }

    fn drop(&mut self, rep: Resource<HostEngine>) -> wasmtime::Result<()> {
        self.table.delete(rep).map(|_| ()).map_err(wt_err)
    }
}

impl w::engine::Host for HostState {}

impl w::store::HostStore for HostState {
    fn new(&mut self, engine: Resource<HostEngine>) -> Resource<HostStore> {
        let engine = self.table.get(&engine).expect("engine lookup").clone();
        // Inherit the outer host's bootstrap + caps context so a nested
        // target (loaded by adapter-wasmtime through this store) can call
        // `host:bootstrap.get-artifact` and see the CLI-populated
        // artifacts. Without this the CP-routed path bailed on any
        // target that imported host:bootstrap.
        let state = GuestStoreState::with_outer_ctx(
            self.bootstrap.clone(),
            self.caps.clone(),
            self.grants.clone(),
        );
        let mut store = wasmtime::Store::new(&engine, state);
        // Route resource-growth checks through this store's own limits field.
        store.limiter(|s| &mut s.limits);
        self.stores.push(store).expect("store table push")
    }

    fn set_fuel(
        &mut self,
        self_: Resource<HostStore>,
        fuel: u64,
    ) -> std::result::Result<(), Error> {
        let s = self.stores.get_mut(&self_).map_err(err)?;
        s.set_fuel(fuel).map_err(err)
    }

    fn get_fuel(&mut self, self_: Resource<HostStore>) -> std::result::Result<u64, Error> {
        let s = self.stores.get_mut(&self_).map_err(err)?;
        s.get_fuel().map_err(err)
    }

    fn set_epoch_deadline(&mut self, self_: Resource<HostStore>, ticks: u64) {
        if let Ok(s) = self.stores.get_mut(&self_) {
            s.set_epoch_deadline(ticks);
        }
    }

    fn set_limits(&mut self, self_: Resource<HostStore>, limits: w::store::StoreLimits) {
        let Ok(s) = self.stores.get_mut(&self_) else {
            return;
        };
        let mut b = wasmtime::StoreLimitsBuilder::new();
        if let Some(v) = limits.max_memory_size {
            b = b.memory_size(v as usize);
        }
        if let Some(v) = limits.max_table_elements {
            b = b.table_elements(v as usize);
        }
        if let Some(v) = limits.max_instances {
            b = b.instances(v as usize);
        }
        if let Some(v) = limits.max_tables {
            b = b.tables(v as usize);
        }
        if let Some(v) = limits.max_memories {
            b = b.memories(v as usize);
        }
        s.data_mut().limits = b.build();
    }

    fn drop(&mut self, rep: Resource<HostStore>) -> wasmtime::Result<()> {
        self.stores.delete(rep).map(|_| ()).map_err(wt_err)
    }
}

impl w::store::Host for HostState {}

impl w::module::HostModule for HostState {
    fn imports(&mut self, self_: Resource<HostModule>) -> Vec<w::module::ImportType> {
        let module = match self.table.get(&self_) {
            Ok(m) => m.clone(),
            Err(_) => return vec![],
        };
        module
            .imports()
            .map(|i| w::module::ImportType {
                module: i.module().to_string(),
                name: i.name().to_string(),
                ty: extern_type_to_wit(&i.ty()),
            })
            .collect()
    }

    fn exports(&mut self, self_: Resource<HostModule>) -> Vec<w::module::ExportType> {
        let module = match self.table.get(&self_) {
            Ok(m) => m.clone(),
            Err(_) => return vec![],
        };
        module
            .exports()
            .map(|e| w::module::ExportType {
                name: e.name().to_string(),
                ty: extern_type_to_wit(&e.ty()),
            })
            .collect()
    }

    fn serialize(&mut self, self_: Resource<HostModule>) -> std::result::Result<Vec<u8>, Error> {
        let module = self.table.get(&self_).map_err(err)?.clone();
        module.serialize().map_err(err)
    }

    fn drop(&mut self, rep: Resource<HostModule>) -> wasmtime::Result<()> {
        self.table.delete(rep).map(|_| ()).map_err(wt_err)
    }
}

impl w::module::Host for HostState {}

// module.wit historically exposed from-binary / from-wat / validate as
// static methods on the module resource. Phase 7.1 moved them to sibling
// interfaces so an embedder can grant each independently (see the
// caps::module_compile and caps::module_wat helpers).

impl w::module_compile::Host for HostState {
    fn from_binary(
        &mut self,
        engine: Resource<HostEngine>,
        bytes: Vec<u8>,
    ) -> std::result::Result<Resource<HostModule>, Error> {
        let engine = self.table.get(&engine).map_err(err)?.clone();
        let module = wasmtime::Module::from_binary(&engine, &bytes).map_err(err)?;
        self.table.push(module).map_err(err)
    }

    fn validate(
        &mut self,
        engine: Resource<HostEngine>,
        bytes: Vec<u8>,
    ) -> std::result::Result<(), Error> {
        let engine = self.table.get(&engine).map_err(err)?.clone();
        wasmtime::Module::validate(&engine, &bytes).map_err(err)
    }
}

impl w::module_wat::Host for HostState {
    fn from_wat(
        &mut self,
        engine: Resource<HostEngine>,
        wat: String,
    ) -> std::result::Result<Resource<HostModule>, Error> {
        let engine = self.table.get(&engine).map_err(err)?.clone();
        let module = wasmtime::Module::new(&engine, wat.as_bytes()).map_err(err)?;
        self.table.push(module).map_err(err)
    }
}

fn extern_type_to_wit(t: &wasmtime::ExternType) -> w::module::ExternType {
    use w::module::*;
    match t {
        wasmtime::ExternType::Func(ft) => ExternType::Func(FuncType {
            params: ft.params().map(|t| wasmtime_val_type_to_wit(&t)).collect(),
            results: ft.results().map(|t| wasmtime_val_type_to_wit(&t)).collect(),
        }),
        wasmtime::ExternType::Table(tt) => ExternType::Table(TableType {
            element: wasmtime_val_type_to_wit(&tt.element().clone().into()),
            min: tt.minimum() as u32,
            max: tt.maximum().map(|v| v as u32),
        }),
        wasmtime::ExternType::Memory(mt) => ExternType::Memory(MemoryType {
            min: mt.minimum(),
            max: mt.maximum(),
            memory64: mt.is_64(),
        }),
        wasmtime::ExternType::Global(gt) => ExternType::Global(GlobalType {
            content: wasmtime_val_type_to_wit(gt.content()),
            mutable: gt.mutability() == wasmtime::Mutability::Var,
        }),
        wasmtime::ExternType::Tag(_) => ExternType::Func(FuncType {
            params: vec![],
            results: vec![],
        }),
    }
}

impl w::instance::HostInstance for HostState {
    async fn instantiate(
        &mut self,
        store: Resource<HostStore>,
        module: Resource<HostModule>,
    ) -> std::result::Result<Resource<HostInstance>, Error> {
        let module = self.table.get(&module).map_err(err)?.clone();
        let s = self.stores.get_mut(&store).map_err(err)?;
        let instance = wasmtime::Instance::new_async(s, &module, &[])
            .await
            .map_err(err)?;
        self.table.push(instance).map_err(err)
    }

    async fn export_names(
        &mut self,
        self_: Resource<HostInstance>,
        store: Resource<HostStore>,
    ) -> Vec<String> {
        let instance = match self.table.get(&self_) {
            Ok(i) => *i,
            Err(_) => return vec![],
        };
        let s = match self.stores.get_mut(&store) {
            Ok(s) => s,
            Err(_) => return vec![],
        };
        instance.exports(s).map(|e| e.name().to_string()).collect()
    }

    async fn get_func(
        &mut self,
        self_: Resource<HostInstance>,
        store: Resource<HostStore>,
        name: String,
    ) -> Option<Resource<HostWasmFunc>> {
        let instance = *self.table.get(&self_).ok()?;
        let s = self.stores.get_mut(&store).ok()?;
        let f = instance.get_func(s, &name)?;
        self.table.push(f).ok()
    }

    async fn get_memory(
        &mut self,
        self_: Resource<HostInstance>,
        store: Resource<HostStore>,
        name: String,
    ) -> Option<Resource<HostWasmMemory>> {
        let instance = *self.table.get(&self_).ok()?;
        let s = self.stores.get_mut(&store).ok()?;
        let m = instance.get_memory(s, &name)?;
        self.table.push(m).ok()
    }

    async fn get_table(
        &mut self,
        self_: Resource<HostInstance>,
        store: Resource<HostStore>,
        name: String,
    ) -> Option<Resource<HostWasmTable>> {
        let instance = *self.table.get(&self_).ok()?;
        let s = self.stores.get_mut(&store).ok()?;
        let t = instance.get_table(s, &name)?;
        self.table.push(t).ok()
    }

    async fn get_global(
        &mut self,
        self_: Resource<HostInstance>,
        store: Resource<HostStore>,
        name: String,
    ) -> Option<Resource<HostWasmGlobal>> {
        let instance = *self.table.get(&self_).ok()?;
        let s = self.stores.get_mut(&store).ok()?;
        let g = instance.get_global(s, &name)?;
        self.table.push(g).ok()
    }

    async fn drop(&mut self, rep: Resource<HostInstance>) -> wasmtime::Result<()> {
        self.table.delete(rep).map(|_| ()).map_err(wt_err)
    }
}

impl w::refs::HostWasmFunc for HostState {
    async fn param_types(
        &mut self,
        self_: Resource<HostWasmFunc>,
        store: Resource<HostStore>,
    ) -> Vec<ValType> {
        let f = match self.table.get(&self_) {
            Ok(f) => *f,
            Err(_) => return vec![],
        };
        let s = match self.stores.get_mut(&store) {
            Ok(s) => s,
            Err(_) => return vec![],
        };
        f.ty(&*s)
            .params()
            .map(|t| wasmtime_val_type_to_wit(&t))
            .collect()
    }

    async fn result_types(
        &mut self,
        self_: Resource<HostWasmFunc>,
        store: Resource<HostStore>,
    ) -> Vec<ValType> {
        let f = match self.table.get(&self_) {
            Ok(f) => *f,
            Err(_) => return vec![],
        };
        let s = match self.stores.get_mut(&store) {
            Ok(s) => s,
            Err(_) => return vec![],
        };
        f.ty(&*s)
            .results()
            .map(|t| wasmtime_val_type_to_wit(&t))
            .collect()
    }

    async fn call(
        &mut self,
        self_: Resource<HostWasmFunc>,
        store: Resource<HostStore>,
        args: Vec<Val>,
    ) -> std::result::Result<Vec<Val>, Error> {
        let func = *self.table.get(&self_).map_err(err)?;
        let HostState {
            table,
            gc_table,
            stores,
            ..
        } = self;
        let s = stores.get_mut(&store).map_err(err)?;
        let mut wt_args: Vec<wasmtime::Val> = Vec::with_capacity(args.len());
        for a in args {
            wt_args.push(wit_val_to_wasmtime(a, table, gc_table, &mut *s)?);
        }
        let ty = func.ty(&*s);
        let mut results: Vec<wasmtime::Val> = ty.results().map(|t| default_val_for(&t)).collect();
        func.call_async(&mut *s, &wt_args, &mut results)
            .await
            .map_err(err)?;
        let mut out = Vec::with_capacity(results.len());
        for r in &results {
            out.push(wasmtime_val_to_wit(r, table, gc_table, &mut *s)?);
        }
        Ok(out)
    }

    async fn drop(&mut self, rep: Resource<HostWasmFunc>) -> wasmtime::Result<()> {
        self.table.delete(rep).map(|_| ()).map_err(wt_err)
    }
}

fn default_val_for(t: &wasmtime::ValType) -> wasmtime::Val {
    match t {
        wasmtime::ValType::I32 => wasmtime::Val::I32(0),
        wasmtime::ValType::I64 => wasmtime::Val::I64(0),
        wasmtime::ValType::F32 => wasmtime::Val::F32(0),
        wasmtime::ValType::F64 => wasmtime::Val::F64(0),
        wasmtime::ValType::V128 => wasmtime::Val::V128(0u128.into()),
        wasmtime::ValType::Ref(_) => wasmtime::Val::FuncRef(None),
    }
}

impl w::instance::HostWasmMemory for HostState {
    async fn size(&mut self, self_: Resource<HostWasmMemory>, store: Resource<HostStore>) -> u64 {
        let mem = match self.table.get(&self_) {
            Ok(m) => *m,
            Err(_) => return 0,
        };
        let s = match self.stores.get_mut(&store) {
            Ok(s) => s,
            Err(_) => return 0,
        };
        mem.size(s)
    }

    async fn data_size(
        &mut self,
        self_: Resource<HostWasmMemory>,
        store: Resource<HostStore>,
    ) -> u64 {
        let mem = match self.table.get(&self_) {
            Ok(m) => *m,
            Err(_) => return 0,
        };
        let s = match self.stores.get_mut(&store) {
            Ok(s) => s,
            Err(_) => return 0,
        };
        mem.data_size(s) as u64
    }

    async fn grow(
        &mut self,
        self_: Resource<HostWasmMemory>,
        store: Resource<HostStore>,
        delta: u64,
    ) -> std::result::Result<u64, Error> {
        let mem = *self.table.get(&self_).map_err(err)?;
        let s = self.stores.get_mut(&store).map_err(err)?;
        mem.grow(s, delta).map_err(err)
    }

    async fn read(
        &mut self,
        self_: Resource<HostWasmMemory>,
        store: Resource<HostStore>,
        offset: u64,
        length: u64,
    ) -> std::result::Result<Vec<u8>, Error> {
        let mem = *self.table.get(&self_).map_err(err)?;
        let s = self.stores.get_mut(&store).map_err(err)?;
        let data = mem.data(&*s);
        let start = offset as usize;
        let end = start
            .checked_add(length as usize)
            .ok_or_else(|| err(wasmtime::Error::msg("overflow")))?;
        if end > data.len() {
            return Err(err(wasmtime::Error::msg("out of bounds")));
        }
        Ok(data[start..end].to_vec())
    }

    async fn write(
        &mut self,
        self_: Resource<HostWasmMemory>,
        store: Resource<HostStore>,
        offset: u64,
        data: Vec<u8>,
    ) -> std::result::Result<(), Error> {
        let mem = *self.table.get(&self_).map_err(err)?;
        let s = self.stores.get_mut(&store).map_err(err)?;
        mem.write(s, offset as usize, &data).map_err(err)
    }

    async fn drop(&mut self, rep: Resource<HostWasmMemory>) -> wasmtime::Result<()> {
        self.table.delete(rep).map(|_| ()).map_err(wt_err)
    }
}

impl w::instance::HostWasmTable for HostState {
    async fn element_type(
        &mut self,
        self_: Resource<HostWasmTable>,
        store: Resource<HostStore>,
    ) -> ValType {
        let t = match self.table.get(&self_) {
            Ok(t) => *t,
            Err(_) => return ValType::Funcref,
        };
        let s = match self.stores.get_mut(&store) {
            Ok(s) => s,
            Err(_) => return ValType::Funcref,
        };
        wasmtime_val_type_to_wit(&t.ty(&*s).element().clone().into())
    }

    async fn size(&mut self, self_: Resource<HostWasmTable>, store: Resource<HostStore>) -> u64 {
        let table = match self.table.get(&self_) {
            Ok(t) => *t,
            Err(_) => return 0,
        };
        let s = match self.stores.get_mut(&store) {
            Ok(s) => s,
            Err(_) => return 0,
        };
        table.size(s)
    }

    async fn grow(
        &mut self,
        self_: Resource<HostWasmTable>,
        store: Resource<HostStore>,
        delta: u64,
        init: Val,
    ) -> std::result::Result<u64, Error> {
        let tbl = *self.table.get(&self_).map_err(err)?;
        let HostState {
            table,
            gc_table,
            stores,
            ..
        } = self;
        let s = stores.get_mut(&store).map_err(err)?;
        let init_ref = wit_val_to_wasmtime_ref(init, table, gc_table, &mut *s)?;
        tbl.grow(&mut *s, delta, init_ref).map_err(err)
    }

    async fn set(
        &mut self,
        self_: Resource<HostWasmTable>,
        store: Resource<HostStore>,
        index: u64,
        value: Val,
    ) -> std::result::Result<(), Error> {
        let tbl = *self.table.get(&self_).map_err(err)?;
        let HostState {
            table,
            gc_table,
            stores,
            ..
        } = self;
        let s = stores.get_mut(&store).map_err(err)?;
        let val_ref = wit_val_to_wasmtime_ref(value, table, gc_table, &mut *s)?;
        tbl.set(&mut *s, index, val_ref).map_err(err)
    }

    async fn get(
        &mut self,
        self_: Resource<HostWasmTable>,
        store: Resource<HostStore>,
        index: u64,
    ) -> std::result::Result<Val, Error> {
        let tbl = *self.table.get(&self_).map_err(err)?;
        let HostState {
            table,
            gc_table,
            stores,
            ..
        } = self;
        let s = stores.get_mut(&store).map_err(err)?;
        let raw = tbl.get(&mut *s, index).ok_or_else(|| {
            err(wasmtime::Error::msg(format!(
                "table index {} out of bounds",
                index
            )))
        })?;
        wasmtime_ref_to_wit(raw, table, gc_table, &mut *s)
    }

    async fn drop(&mut self, rep: Resource<HostWasmTable>) -> wasmtime::Result<()> {
        self.table.delete(rep).map(|_| ()).map_err(wt_err)
    }
}

impl w::instance::HostWasmGlobal for HostState {
    async fn content_type(
        &mut self,
        self_: Resource<HostWasmGlobal>,
        store: Resource<HostStore>,
    ) -> ValType {
        let g = match self.table.get(&self_) {
            Ok(g) => *g,
            Err(_) => return ValType::I32,
        };
        let s = match self.stores.get_mut(&store) {
            Ok(s) => s,
            Err(_) => return ValType::I32,
        };
        wasmtime_val_type_to_wit(g.ty(&*s).content())
    }

    async fn mutability(
        &mut self,
        self_: Resource<HostWasmGlobal>,
        store: Resource<HostStore>,
    ) -> Mutability {
        let g = match self.table.get(&self_) {
            Ok(g) => *g,
            Err(_) => return Mutability::Immutable,
        };
        let s = match self.stores.get_mut(&store) {
            Ok(s) => s,
            Err(_) => return Mutability::Immutable,
        };
        match g.ty(&*s).mutability() {
            wasmtime::Mutability::Const => Mutability::Immutable,
            wasmtime::Mutability::Var => Mutability::Mutable,
        }
    }

    async fn get(&mut self, self_: Resource<HostWasmGlobal>, store: Resource<HostStore>) -> Val {
        let g = match self.table.get(&self_) {
            Ok(g) => *g,
            Err(_) => return Val::VI32(0),
        };
        let HostState {
            table,
            gc_table,
            stores,
            ..
        } = self;
        let s = match stores.get_mut(&store) {
            Ok(s) => s,
            Err(_) => return Val::VI32(0),
        };
        let raw = g.get(&mut *s);
        wasmtime_val_to_wit(&raw, table, gc_table, &mut *s).unwrap_or(Val::VI32(0))
    }

    async fn set(
        &mut self,
        self_: Resource<HostWasmGlobal>,
        store: Resource<HostStore>,
        value: Val,
    ) -> std::result::Result<(), Error> {
        let g = *self.table.get(&self_).map_err(err)?;
        let HostState {
            table,
            gc_table,
            stores,
            ..
        } = self;
        let s = stores.get_mut(&store).map_err(err)?;
        let wt_val = wit_val_to_wasmtime(value, table, gc_table, &mut *s)?;
        g.set(&mut *s, wt_val).map_err(err)
    }

    async fn drop(&mut self, rep: Resource<HostWasmGlobal>) -> wasmtime::Result<()> {
        self.table.delete(rep).map(|_| ()).map_err(wt_err)
    }
}

impl w::instance::Host for HostState {}

impl w::linker::HostLinker for HostState {
    async fn new(&mut self, engine: Resource<HostEngine>) -> Resource<HostLinker> {
        let engine = self.table.get(&engine).expect("engine lookup").clone();
        let mut linker: wasmtime::Linker<GuestStoreState> = wasmtime::Linker::new(&engine);
        // Pre-register wasi_snapshot_preview1.* so any module the guest
        // instantiates against this linker can import WASI. If linking fails
        // (e.g. wasi feature was disabled), swallow — guests that don't use
        // wasi are unaffected.
        let _ = wasmtime_wasi::p1::add_to_linker_sync(&mut linker, |s| &mut s.wasi);
        self.linker_table.push(linker).expect("linker table push")
    }

    async fn define_instance(
        &mut self,
        self_: Resource<HostLinker>,
        store: Resource<HostStore>,
        module_name: String,
        instance: Resource<HostInstance>,
    ) -> std::result::Result<(), Error> {
        let HostState {
            table,
            linker_table,
            stores,
            ..
        } = self;
        let instance = *table.get(&instance).map_err(err)?;
        let linker = linker_table.get_mut(&self_).map_err(err)?;
        let s = stores.get_mut(&store).map_err(err)?;
        linker
            .instance(&mut *s, &module_name, instance)
            .map_err(err)?;
        Ok(())
    }

    async fn define_func(
        &mut self,
        self_: Resource<HostLinker>,
        store: Resource<HostStore>,
        module: String,
        name: String,
        func: Resource<HostWasmFunc>,
    ) -> std::result::Result<(), Error> {
        let HostState {
            table,
            linker_table,
            stores,
            ..
        } = self;
        let f = *table.get(&func).map_err(err)?;
        let linker = linker_table.get_mut(&self_).map_err(err)?;
        let s = stores.get_mut(&store).map_err(err)?;
        linker.define(&*s, &module, &name, f).map_err(err)?;
        Ok(())
    }

    async fn define_memory(
        &mut self,
        self_: Resource<HostLinker>,
        store: Resource<HostStore>,
        module: String,
        name: String,
        memory: Resource<HostWasmMemory>,
    ) -> std::result::Result<(), Error> {
        let HostState {
            table,
            linker_table,
            stores,
            ..
        } = self;
        let m = *table.get(&memory).map_err(err)?;
        let linker = linker_table.get_mut(&self_).map_err(err)?;
        let s = stores.get_mut(&store).map_err(err)?;
        linker.define(&*s, &module, &name, m).map_err(err)?;
        Ok(())
    }

    async fn define_table(
        &mut self,
        self_: Resource<HostLinker>,
        store: Resource<HostStore>,
        module: String,
        name: String,
        table: Resource<HostWasmTable>,
    ) -> std::result::Result<(), Error> {
        let HostState {
            table: tab,
            linker_table,
            stores,
            ..
        } = self;
        let t = *tab.get(&table).map_err(err)?;
        let linker = linker_table.get_mut(&self_).map_err(err)?;
        // Bug fix (discovered by F-Wasmos-Guest-JIT-Loader r.5 2026-07-27):
        // stores live in `stores`, not `tab`. Prior code called
        // `tab.get_mut(&store)` which resolved to a mismatched slot at
        // best, error at worst — surfaced as define-table failure in
        // guest-demo-jit-loader.
        let s = stores.get_mut(&store).map_err(err)?;
        linker.define(&*s, &module, &name, t).map_err(err)?;
        Ok(())
    }

    async fn define_shared_memory(
        &mut self,
        self_: Resource<HostLinker>,
        store: Resource<HostStore>,
        module: String,
        name: String,
        memory: Resource<HostSharedMemory>,
    ) -> std::result::Result<(), Error> {
        let HostState {
            table,
            linker_table,
            stores,
            ..
        } = self;
        // SharedMemory is Clone (Arc-backed), so clone from the table and hand
        // the clone to the linker without moving the resource out.
        let sm = table.get(&memory).map_err(err)?.clone();
        let linker = linker_table.get_mut(&self_).map_err(err)?;
        let s = stores.get_mut(&store).map_err(err)?;
        linker.define(&*s, &module, &name, sm).map_err(err)?;
        Ok(())
    }

    async fn define_global(
        &mut self,
        self_: Resource<HostLinker>,
        store: Resource<HostStore>,
        module: String,
        name: String,
        global: Resource<HostWasmGlobal>,
    ) -> std::result::Result<(), Error> {
        let HostState {
            table,
            linker_table,
            stores,
            ..
        } = self;
        let g = *table.get(&global).map_err(err)?;
        let linker = linker_table.get_mut(&self_).map_err(err)?;
        let s = stores.get_mut(&store).map_err(err)?;
        linker.define(&*s, &module, &name, g).map_err(err)?;
        Ok(())
    }

    async fn alias(
        &mut self,
        self_: Resource<HostLinker>,
        module: String,
        name: String,
        as_module: String,
        as_name: String,
    ) -> std::result::Result<(), Error> {
        let linker = self.linker_table.get_mut(&self_).map_err(err)?;
        linker
            .alias(&module, &name, &as_module, &as_name)
            .map_err(err)?;
        Ok(())
    }

    async fn instantiate(
        &mut self,
        self_: Resource<HostLinker>,
        store: Resource<HostStore>,
        module: Resource<HostModule>,
    ) -> std::result::Result<Resource<HostInstance>, Error> {
        let HostState {
            table,
            linker_table,
            stores,
            ..
        } = self;
        let module = table.get(&module).map_err(err)?.clone();
        let linker = linker_table.get(&self_).map_err(err)?;
        let s = stores.get_mut(&store).map_err(err)?;
        let instance = linker.instantiate_async(s, &module).await.map_err(err)?;
        table.push(instance).map_err(err)
    }

    async fn drop(&mut self, rep: Resource<HostLinker>) -> wasmtime::Result<()> {
        self.linker_table.delete(rep).map(|_| ()).map_err(wt_err)
    }
}

impl w::linker::Host for HostState {}

impl w::wasi::HostWasiCtxBuilder for HostState {
    fn new(&mut self) -> Resource<HostWasiCtxBuilder> {
        self.table
            .push(HostWasiCtxBuilder::default())
            .expect("wasi builder push")
    }

    fn inherit_stdin(&mut self, self_: Resource<HostWasiCtxBuilder>) {
        if let Ok(b) = self.table.get_mut(&self_) {
            b.inherit_stdin = true;
        }
    }
    fn inherit_stdout(&mut self, self_: Resource<HostWasiCtxBuilder>) {
        if let Ok(b) = self.table.get_mut(&self_) {
            b.inherit_stdout = true;
        }
    }
    fn inherit_stderr(&mut self, self_: Resource<HostWasiCtxBuilder>) {
        if let Ok(b) = self.table.get_mut(&self_) {
            b.inherit_stderr = true;
        }
    }
    fn inherit_env(&mut self, self_: Resource<HostWasiCtxBuilder>) {
        if let Ok(b) = self.table.get_mut(&self_) {
            b.inherit_env = true;
        }
    }

    fn arg(&mut self, self_: Resource<HostWasiCtxBuilder>, value: String) {
        if let Ok(b) = self.table.get_mut(&self_) {
            b.args.push(value);
        }
    }

    fn env(&mut self, self_: Resource<HostWasiCtxBuilder>, key: String, value: String) {
        if let Ok(b) = self.table.get_mut(&self_) {
            b.envs.push((key, value));
        }
    }

    /// Build both a preview-1 ctx (for nested core-wasm modules) and a
    /// preview-2 ctx (for nested components) from the same builder state,
    /// and install both into `store`.
    fn attach_to(
        &mut self,
        self_: Resource<HostWasiCtxBuilder>,
        store: Resource<HostStore>,
    ) -> std::result::Result<(), Error> {
        let prefs = self.table.get(&self_).map_err(err)?;
        let p1 = prefs.to_wasmtime_builder().build_p1();
        let p2 = prefs.to_wasmtime_builder().build();
        let s = self.stores.get_mut(&store).map_err(err)?;
        let data = s.data_mut();
        data.wasi = p1;
        data.wasi_p2 = p2;
        Ok(())
    }

    fn drop(&mut self, rep: Resource<HostWasiCtxBuilder>) -> wasmtime::Result<()> {
        self.table.delete(rep).map(|_| ()).map_err(wt_err)
    }
}

impl w::wasi::Host for HostState {}

// ---------------------------------------------------------------------------
// Component model
// ---------------------------------------------------------------------------

use w::component::{ComponentVal, RecordField, VariantNode};

/// Lower one arena node to a `wasmtime::component::Val`, recursing through
/// child indices for container cases.
fn wit_to_comp_val(
    v: &ComponentVal,
    arena: &[ComponentVal],
) -> std::result::Result<wasmtime::component::Val, Error> {
    use wasmtime::component::Val as C;
    let idx = |i: u32| -> std::result::Result<&ComponentVal, Error> {
        arena.get(i as usize).ok_or_else(|| {
            err(wasmtime::Error::msg(format!(
                "component-val: arena index {i} out of range (len {})",
                arena.len(),
            )))
        })
    };
    Ok(match v {
        ComponentVal::CvBool(x) => C::Bool(*x),
        ComponentVal::CvS8(x) => C::S8(*x),
        ComponentVal::CvS16(x) => C::S16(*x),
        ComponentVal::CvS32(x) => C::S32(*x),
        ComponentVal::CvS64(x) => C::S64(*x),
        ComponentVal::CvU8(x) => C::U8(*x),
        ComponentVal::CvU16(x) => C::U16(*x),
        ComponentVal::CvU32(x) => C::U32(*x),
        ComponentVal::CvU64(x) => C::U64(*x),
        ComponentVal::CvF32(x) => C::Float32(*x),
        ComponentVal::CvF64(x) => C::Float64(*x),
        ComponentVal::CvChar(x) => C::Char(*x),
        ComponentVal::CvString(x) => C::String(x.clone()),

        ComponentVal::CvListU8(xs) => C::List(xs.iter().copied().map(C::U8).collect()),
        ComponentVal::CvListS32(xs) => C::List(xs.iter().copied().map(C::S32).collect()),
        ComponentVal::CvListU32(xs) => C::List(xs.iter().copied().map(C::U32).collect()),
        ComponentVal::CvListS64(xs) => C::List(xs.iter().copied().map(C::S64).collect()),
        ComponentVal::CvListU64(xs) => C::List(xs.iter().copied().map(C::U64).collect()),
        ComponentVal::CvListString(xs) => C::List(xs.iter().cloned().map(C::String).collect()),

        ComponentVal::CvKvStrings(flat) => C::List(
            flat.chunks_exact(2)
                .map(|kv| C::Tuple(vec![C::String(kv[0].clone()), C::String(kv[1].clone())]))
                .collect(),
        ),

        ComponentVal::CvList(children) => {
            let mut out = Vec::with_capacity(children.len());
            for c in children {
                out.push(wit_to_comp_val(idx(*c)?, arena)?);
            }
            C::List(out)
        }
        ComponentVal::CvTuple(children) => {
            let mut out = Vec::with_capacity(children.len());
            for c in children {
                out.push(wit_to_comp_val(idx(*c)?, arena)?);
            }
            C::Tuple(out)
        }
        ComponentVal::CvRecord(fields) => {
            let mut out = Vec::with_capacity(fields.len());
            for RecordField { name, value } in fields {
                out.push((name.clone(), wit_to_comp_val(idx(*value)?, arena)?));
            }
            C::Record(out)
        }
        ComponentVal::CvVariant(v) => {
            let payload = match v.payload {
                None => None,
                Some(i) => Some(Box::new(wit_to_comp_val(idx(i)?, arena)?)),
            };
            C::Variant(v.case.clone(), payload)
        }
        ComponentVal::CvOption(o) => {
            let inner = match o {
                None => None,
                Some(i) => Some(Box::new(wit_to_comp_val(idx(*i)?, arena)?)),
            };
            C::Option(inner)
        }
        ComponentVal::CvResultOk(o) => C::Result(Ok(match o {
            None => None,
            Some(i) => Some(Box::new(wit_to_comp_val(idx(*i)?, arena)?)),
        })),
        ComponentVal::CvResultErr(o) => C::Result(Err(match o {
            None => None,
            Some(i) => Some(Box::new(wit_to_comp_val(idx(*i)?, arena)?)),
        })),
        ComponentVal::CvEnum(name) => C::Enum(name.clone()),
        ComponentVal::CvFlags(names) => C::Flags(names.clone()),
    })
}

/// Lift a `wasmtime::component::Val` into the arena, returning the arena
/// index where the value was placed. Recursively pushes children first for
/// container cases; the final index of the value itself is the last push.
fn comp_to_wit_arena(
    v: &wasmtime::component::Val,
    arena: &mut Vec<ComponentVal>,
) -> std::result::Result<u32, Error> {
    use wasmtime::component::Val as C;
    let leaf = |x: ComponentVal, arena: &mut Vec<ComponentVal>| -> u32 {
        arena.push(x);
        (arena.len() - 1) as u32
    };
    match v {
        C::Bool(x) => Ok(leaf(ComponentVal::CvBool(*x), arena)),
        C::S8(x) => Ok(leaf(ComponentVal::CvS8(*x), arena)),
        C::S16(x) => Ok(leaf(ComponentVal::CvS16(*x), arena)),
        C::S32(x) => Ok(leaf(ComponentVal::CvS32(*x), arena)),
        C::S64(x) => Ok(leaf(ComponentVal::CvS64(*x), arena)),
        C::U8(x) => Ok(leaf(ComponentVal::CvU8(*x), arena)),
        C::U16(x) => Ok(leaf(ComponentVal::CvU16(*x), arena)),
        C::U32(x) => Ok(leaf(ComponentVal::CvU32(*x), arena)),
        C::U64(x) => Ok(leaf(ComponentVal::CvU64(*x), arena)),
        C::Float32(x) => Ok(leaf(ComponentVal::CvF32(*x), arena)),
        C::Float64(x) => Ok(leaf(ComponentVal::CvF64(*x), arena)),
        C::Char(x) => Ok(leaf(ComponentVal::CvChar(*x), arena)),
        C::String(x) => Ok(leaf(ComponentVal::CvString(x.clone()), arena)),

        C::List(items) => {
            // Fast paths for primitive lists match phase-5.4 shapes so guest
            // code that only knows the monomorphic cases still reads results.
            if let Some(fast) = fast_list_to_wit(items) {
                return Ok(leaf(fast, arena));
            }
            let mut child_idx = Vec::with_capacity(items.len());
            for it in items {
                child_idx.push(comp_to_wit_arena(it, arena)?);
            }
            Ok(leaf(ComponentVal::CvList(child_idx), arena))
        }
        C::Tuple(items) => {
            let mut child_idx = Vec::with_capacity(items.len());
            for it in items {
                child_idx.push(comp_to_wit_arena(it, arena)?);
            }
            Ok(leaf(ComponentVal::CvTuple(child_idx), arena))
        }
        C::Record(fields) => {
            let mut wit_fields = Vec::with_capacity(fields.len());
            for (name, val) in fields {
                let v_idx = comp_to_wit_arena(val, arena)?;
                wit_fields.push(RecordField {
                    name: name.clone(),
                    value: v_idx,
                });
            }
            Ok(leaf(ComponentVal::CvRecord(wit_fields), arena))
        }
        C::Variant(case, payload) => {
            let payload_idx = match payload {
                None => None,
                Some(p) => Some(comp_to_wit_arena(p, arena)?),
            };
            Ok(leaf(
                ComponentVal::CvVariant(VariantNode {
                    case: case.clone(),
                    payload: payload_idx,
                }),
                arena,
            ))
        }
        C::Option(o) => {
            let inner = match o {
                None => None,
                Some(p) => Some(comp_to_wit_arena(p, arena)?),
            };
            Ok(leaf(ComponentVal::CvOption(inner), arena))
        }
        C::Result(Ok(o)) => {
            let inner = match o {
                None => None,
                Some(p) => Some(comp_to_wit_arena(p, arena)?),
            };
            Ok(leaf(ComponentVal::CvResultOk(inner), arena))
        }
        C::Result(Err(o)) => {
            let inner = match o {
                None => None,
                Some(p) => Some(comp_to_wit_arena(p, arena)?),
            };
            Ok(leaf(ComponentVal::CvResultErr(inner), arena))
        }
        C::Enum(name) => Ok(leaf(ComponentVal::CvEnum(name.clone()), arena)),
        C::Flags(names) => Ok(leaf(ComponentVal::CvFlags(names.clone()), arena)),
        other => Err(err(wasmtime::Error::msg(format!(
            "component result type not yet supported by phase-7.2 surface: {other:?}"
        )))),
    }
}

/// If `items` is a monomorphic list of a primitive type, return the
/// corresponding `cv-list-*` variant. Fast path so `list<u32>` results don't
/// have to walk the arena.
fn fast_list_to_wit(items: &[wasmtime::component::Val]) -> Option<ComponentVal> {
    use wasmtime::component::Val as C;
    if items.is_empty() {
        return Some(ComponentVal::CvListString(vec![]));
    }
    // KV
    if items.iter().all(|it| {
        matches!(it, C::Tuple(pair) if pair.len() == 2
        && matches!(&pair[0], C::String(_)) && matches!(&pair[1], C::String(_)))
    }) {
        let flat = items
            .iter()
            .flat_map(|it| {
                let C::Tuple(pair) = it else { unreachable!() };
                let (C::String(k), C::String(v)) = (&pair[0], &pair[1]) else {
                    unreachable!()
                };
                [k.clone(), v.clone()]
            })
            .collect();
        return Some(ComponentVal::CvKvStrings(flat));
    }
    macro_rules! collect_copy {
        ($case:ident, $variant:ident) => {{
            if items.iter().all(|it| matches!(it, C::$variant(_))) {
                let xs = items
                    .iter()
                    .map(|it| match it {
                        C::$variant(x) => *x,
                        _ => unreachable!(),
                    })
                    .collect();
                return Some(ComponentVal::$case(xs));
            }
        }};
    }
    collect_copy!(CvListU8, U8);
    collect_copy!(CvListS32, S32);
    collect_copy!(CvListU32, U32);
    collect_copy!(CvListS64, S64);
    collect_copy!(CvListU64, U64);
    if items.iter().all(|it| matches!(it, C::String(_))) {
        let xs = items
            .iter()
            .map(|it| match it {
                C::String(x) => x.clone(),
                _ => unreachable!(),
            })
            .collect();
        return Some(ComponentVal::CvListString(xs));
    }
    None
}

impl w::component::HostComponent for HostState {
    async fn from_binary(
        &mut self,
        engine: Resource<HostEngine>,
        bytes: Vec<u8>,
    ) -> std::result::Result<Resource<HostComponent>, Error> {
        let engine = self.table.get(&engine).map_err(err)?.clone();
        let c = wasmtime::component::Component::from_binary(&engine, &bytes).map_err(err)?;
        self.table.push(c).map_err(err)
    }

    async fn from_wat(
        &mut self,
        engine: Resource<HostEngine>,
        wat: String,
    ) -> std::result::Result<Resource<HostComponent>, Error> {
        let engine = self.table.get(&engine).map_err(err)?.clone();
        // `wat::parse_str` handles both core modules and components.
        let bytes = wat::parse_str(&wat).map_err(err)?;
        let c = wasmtime::component::Component::from_binary(&engine, &bytes).map_err(err)?;
        self.table.push(c).map_err(err)
    }

    async fn drop(&mut self, rep: Resource<HostComponent>) -> wasmtime::Result<()> {
        self.table.delete(rep).map(|_| ()).map_err(wt_err)
    }
}

impl w::component::HostComponentLinker for HostState {
    async fn new(&mut self, engine: Resource<HostEngine>) -> Resource<HostComponentLinker> {
        let engine = self.table.get(&engine).expect("engine lookup").clone();
        let mut linker: wasmtime::component::Linker<GuestStoreState> =
            wasmtime::component::Linker::new(&engine);
        // Pre-register wasi:cli/*, wasi:io/*, wasi:filesystem/*, wasi:sockets/*
        // etc. so a component built with cargo-component (or any wit-bindgen)
        // can import them and link against this linker. Async variant — the
        // linker is driven from the outer async runtime, and the sync
        // variant would `Handle::block_on` inside wasi I/O paths and
        // deadlock. Also grant-cap "wasi-p2" is a no-op in apply_named_cap
        // to avoid double-registering the same instance.
        let _ = wasmtime_wasi::p2::add_to_linker_async(&mut linker);
        // Also pre-register the "bootstrap" surface — host:bootstrap,
        // host:caps, and host:wasmtime/runtime-info (both LTS 0.10.0
        // and latest 0.11.0). Any target instantiated through this
        // linker gets those imports satisfied against the inner
        // GuestStoreState, which inherits the outer HostState's ctx
        // at store creation.
        //
        // Without this a target that imported host:bootstrap (like
        // portable-run-composed or compose-consumer) failed the
        // CP-routed path and fell back to the ambient wasmtime
        // linker. That "fell back" log was noise; this fixes the
        // underlying gap.
        //
        // Swallow errors here for the same reason as the wasi call
        // above — if a downstream stripped a feature we still want
        // the linker to be usable.
        let _ = host::bootstrap::bootstrap::add_to_linker::<GuestStoreState, GuestData>(
            &mut linker,
            |s| s,
        );
        let _ = host::caps::caps::add_to_linker::<GuestStoreState, GuestData>(&mut linker, |s| s);
        let _ =
            host::grants::grants::add_to_linker::<GuestStoreState, GuestData>(&mut linker, |s| s);
        let _ = host::wasmtime::runtime_info::add_to_linker::<GuestStoreState, GuestData>(
            &mut linker,
            |s| s,
        );
        let _ = crate::latest::host::wasmtime::runtime_info::add_to_linker::<
            GuestStoreState,
            GuestData,
        >(&mut linker, |s| s);
        // ADR 0004 Layer-1 — `wasmos:host/timers` + `wasmos:host/http`.
        // adapter-wasm-cm and any perf-native adapter that consumes
        // the same primitives may be routed through this inner
        // linker. Register unconditionally so their Layer-2 impls
        // always resolve — capability semantics live in the wasm
        // adapter above; the host owes the raw primitive.
        let _ = crate::wasmos::host::timers::add_to_linker::<GuestStoreState, GuestData>(
            &mut linker,
            |s| s,
        );
        let _ = crate::wasmos::host::http::add_to_linker::<GuestStoreState, GuestData>(
            &mut linker,
            |s| s,
        );
        // ADR-0003 §Streaming Layer-1 nested-store lane.  The real
        // pump lives on the outer `HostData` (which has the wasmtime
        // concurrent-event-loop the stream producers/consumers need);
        // this nested registration wires the interface so nested
        // components that import it link cleanly, and delegates each
        // call to `http_streaming_unsupported_err()`.  See the
        // `impl HostWithStore<T> for GuestData` block for the
        // unsupported-return body.
        let _ = crate::wasmos::host::http_streaming::add_to_linker::<
            GuestStoreState,
            GuestData,
        >(&mut linker, |s| s);
        let _ = crate::wasmos::host::websocket::add_to_linker::<GuestStoreState, GuestData>(
            &mut linker,
            |s| s,
        );
        // A component linker gets its own table entry — reuse `linker_table`
        // for the same reason as the core linker: prevents borrow conflicts
        // between linker and store on instantiate.
        self.linker_table
            .push(linker)
            .expect("component linker table push")
    }

    /// Grant a named cap's imports to the linker. Cap names are the
    /// same ones a native embedder or `manifest-runner` accepts on
    /// `--cap` — `"wasi-p2"`, `"wasi-p2-pure"`, and the host:wasmtime
    /// sub-surfaces. `scope` is currently accepted but unused; future
    /// caps that need narrowing (filesystem preopens, network
    /// allow-lists) will consume it.
    ///
    /// This is what makes wasmos:runtime-shaped frontends
    /// (adapter-wasmtime.wasm and future adapter-wamr, etc.)
    /// portable — they receive a `list<capability>` on
    /// `instance.from-component` and translate each into a
    /// `linker.grant-cap` call. The frontend never needs to know what
    /// wasi:cli/environment is.
    async fn grant_cap(
        &mut self,
        self_: Resource<HostComponentLinker>,
        name: String,
        _scope: Option<String>,
    ) -> std::result::Result<(), Error> {
        let linker = self.linker_table.get_mut(&self_).map_err(err)?;
        apply_named_cap(linker, &name).map_err(|e| Error {
            message: format!("grant-cap {name:?}: {e}"),
            trap_code: None,
            wasm_backtrace: None,
        })
    }

    async fn instantiate(
        &mut self,
        self_: Resource<HostComponentLinker>,
        store: Resource<HostStore>,
        comp: Resource<HostComponent>,
    ) -> std::result::Result<Resource<HostComponentInstance>, Error> {
        let HostState {
            table,
            linker_table,
            stores,
            ..
        } = self;
        let comp = table.get(&comp).map_err(err)?.clone();
        let linker = linker_table.get(&self_).map_err(err)?;
        let s = stores.get_mut(&store).map_err(err)?;
        let inst = linker.instantiate_async(s, &comp).await.map_err(err)?;
        table.push(inst).map_err(err)
    }

    async fn drop(&mut self, rep: Resource<HostComponentLinker>) -> wasmtime::Result<()> {
        self.linker_table.delete(rep).map(|_| ()).map_err(wt_err)
    }
}

/// Dispatch a cap NAME to the corresponding linker registration.
/// Authoritative post-reorg registry — every name a frontend
/// (adapter-js / adapter-wamr / adapter-wasmtime) hands to
/// `grant_cap` must appear here or be rejected.
///
/// Browser and Workers-runtime caps (`browser:*`, `workers:*`) are
/// accepted as no-ops on the native wasmtime backend because they
/// have no in-process analogue. Actual dispatch happens JS-side —
/// wasmbrowsers wires wasi-polyfill's `browser/*` import bundles,
/// wasmworkers wires Workers bindings via `host:js/workers`.
/// Accepting the names here keeps a single portable control plane's
/// manifest valid across all backends (e.g. a CI cross-target check
/// parsing the same manifest under adapter-wasmtime).
fn apply_named_cap(
    _linker: &mut wasmtime::component::Linker<GuestStoreState>,
    name: &str,
) -> wasmtime::Result<()> {
    // NOTE: GuestStoreState doesn't currently implement WasiView
    // beyond what add_to_linker_async needs. Adding new caps here
    // (host:bootstrap, host:caps) is straightforward — dispatch by
    // name and call the matching add_to_linker helper from
    // wit-generated code.
    match name {
        // wasi:p2 and the host:wasmtime bootstrap surface are already
        // pre-registered on any linker built via
        // `HostComponentLinker::new`. Accepting the cap names here as
        // no-ops keeps `grant_cap` idempotent — a caller who says
        // "wasi-p2" again after HostComponentLinker::new does the
        // right thing (silently) rather than double-registering.
        "wasi-p2" | "wasi" | "wasi-p2-pure" => Ok(()),
        "component"
        | "cache"
        | "logging"
        | "compiler"
        | "profiling"
        | "debug"
        | "gc"
        | "threads"
        | "module-compile"
        | "trap-unknown-imports" => Ok(()),
        // Cloudflare-Workers-specific caps. Dispatch happens JS-side
        // (via `host:js/workers`); the wasmtime backend accepts the
        // name as a no-op so a manifest that grants `workers:kv` for
        // a Worker deployment stays valid when the same manifest is
        // parsed by the wasmtime host (e.g. a CI cross-target check).
        // The Workers runtime is the only backend that can honor it.
        "workers:kv" => Ok(()),
        // Browser Web API caps — MVP slice (console + fetch + storage).
        // No-op on native wasmtime; wasmbrowsers dispatches to
        // wasi-polyfill/browser/* getters at nested-instantiate time.
        "browser:console" | "browser:fetch" | "browser:storage" => Ok(()),
        other => Err(wasmtime::Error::msg(format!("unknown cap {other:?}"))),
    }
}

impl w::component::HostComponentInstance for HostState {
    async fn get_func(
        &mut self,
        self_: Resource<HostComponentInstance>,
        store: Resource<HostStore>,
        name: String,
    ) -> Option<Resource<HostComponentFunc>> {
        let inst = *self.table.get(&self_).ok()?;
        let s = self.stores.get_mut(&store).ok()?;
        let f = inst.get_func(s, &name)?;
        self.table.push(f).ok()
    }

    async fn drop(&mut self, rep: Resource<HostComponentInstance>) -> wasmtime::Result<()> {
        self.table.delete(rep).map(|_| ()).map_err(wt_err)
    }
}

impl w::component::HostComponentFunc for HostState {
    async fn call(
        &mut self,
        self_: Resource<HostComponentFunc>,
        store: Resource<HostStore>,
        args: Vec<ComponentVal>,
    ) -> std::result::Result<Vec<ComponentVal>, Error> {
        let f = *self.table.get(&self_).map_err(err)?;
        let s = self.stores.get_mut(&store).map_err(err)?;
        let ty = f.ty(&*s);
        let param_count = ty.params().len();
        let result_count = ty.results().len();

        if args.len() < param_count {
            return Err(err(wasmtime::Error::msg(format!(
                "component-func.call: arena has {} nodes but function expects {} args as roots",
                args.len(),
                param_count,
            ))));
        }

        // Roots are the first `param_count` entries of the arena; container
        // cases anywhere in the arena may reference other arena indices.
        let mut params: Vec<wasmtime::component::Val> = Vec::with_capacity(param_count);
        for i in 0..param_count {
            params.push(wit_to_comp_val(&args[i], &args)?);
        }

        let mut results = vec![wasmtime::component::Val::Bool(false); result_count];
        f.call_async(&mut *s, &params, &mut results)
            .await
            .map_err(err)?;

        // Build a return arena: roots at the front (positions 0..result_count),
        // then any sub-nodes container cases pushed while flattening.
        //
        // Two-pass strategy so root ordering is deterministic:
        //   1. For each result, recursively lift into `sub` (children only),
        //      remembering the root's own ComponentVal + its child indices.
        //   2. Concatenate the roots (with all sub-indices offset by
        //      result_count) followed by the sub-node arena.
        let mut sub: Vec<ComponentVal> = Vec::new();
        let mut roots: Vec<ComponentVal> = Vec::with_capacity(result_count);
        for r in &results {
            let root_idx = comp_to_wit_arena(r, &mut sub)?;
            // The pushed root is at the top of `sub`. Pop it out into `roots`.
            let popped = sub
                .pop()
                .expect("comp_to_wit_arena pushed at least one node");
            debug_assert_eq!(root_idx as usize, sub.len(), "popped index matches");
            roots.push(popped);
        }
        // The sub-arena has result_count fewer entries than we pushed; container
        // roots may have referenced them via their popped root_idx (which was
        // sub.len() at push time). Offset any indices in the roots that
        // referenced arena positions >= 0 by result_count (they now live
        // starting at result_count in the concatenated arena).
        offset_root_indices(&mut roots, result_count as u32);

        let mut out = roots;
        out.extend(sub);
        Ok(out)
    }

    async fn param_kinds(
        &mut self,
        self_: Resource<HostComponentFunc>,
        store: Resource<HostStore>,
    ) -> Vec<w::component::ValueKind> {
        let f = match self.table.get(&self_) {
            Ok(f) => *f,
            Err(_) => return Vec::new(),
        };
        let s = match self.stores.get_mut(&store) {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        f.ty(&*s)
            .params()
            .map(|(_, t)| wt_type_to_kind(&t))
            .collect()
    }

    async fn result_kinds(
        &mut self,
        self_: Resource<HostComponentFunc>,
        store: Resource<HostStore>,
    ) -> Vec<w::component::ValueKind> {
        let f = match self.table.get(&self_) {
            Ok(f) => *f,
            Err(_) => return Vec::new(),
        };
        let s = match self.stores.get_mut(&store) {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        f.ty(&*s).results().map(|t| wt_type_to_kind(&t)).collect()
    }

    async fn drop(&mut self, rep: Resource<HostComponentFunc>) -> wasmtime::Result<()> {
        self.table.delete(rep).map(|_| ()).map_err(wt_err)
    }
}

fn wt_type_to_kind(t: &wasmtime::component::Type) -> w::component::ValueKind {
    use w::component::ValueKind as K;
    use wasmtime::component::Type;
    match t {
        Type::Bool => K::KindBool,
        Type::S8 => K::KindS8,
        Type::U8 => K::KindU8,
        Type::S16 => K::KindS16,
        Type::U16 => K::KindU16,
        Type::S32 => K::KindS32,
        Type::U32 => K::KindU32,
        Type::S64 => K::KindS64,
        Type::U64 => K::KindU64,
        Type::Float32 => K::KindF32,
        Type::Float64 => K::KindF64,
        Type::Char => K::KindChar,
        Type::String => K::KindString,
        _ => K::KindOther,
    }
}

/// Shift every arena-index inside a root's container payload by `by`.
/// Called after `comp_to_wit_arena` populates a shared sub-arena so the
/// root positions line up in the concatenated `[roots ++ sub]` output.
fn offset_root_indices(roots: &mut [ComponentVal], by: u32) {
    fn bump(x: &mut u32, by: u32) {
        *x += by;
    }
    fn bump_opt(o: &mut Option<u32>, by: u32) {
        if let Some(x) = o {
            *x += by;
        }
    }
    for r in roots {
        match r {
            ComponentVal::CvList(xs) => xs.iter_mut().for_each(|x| bump(x, by)),
            ComponentVal::CvTuple(xs) => xs.iter_mut().for_each(|x| bump(x, by)),
            ComponentVal::CvRecord(fs) => fs.iter_mut().for_each(|f| bump(&mut f.value, by)),
            ComponentVal::CvVariant(v) => bump_opt(&mut v.payload, by),
            ComponentVal::CvOption(o)
            | ComponentVal::CvResultOk(o)
            | ComponentVal::CvResultErr(o) => bump_opt(o, by),
            _ => {}
        }
    }
}

impl w::component::Host for HostState {}

// ---------------------------------------------------------------------------
// Compilation cache
// ---------------------------------------------------------------------------

impl w::cache::HostCache for HostState {
    fn open(&mut self, directory: String) -> std::result::Result<Resource<HostCache>, Error> {
        let mut cfg = wasmtime::CacheConfig::new();
        cfg.with_directory(&directory);
        let cache = wasmtime::Cache::new(cfg).map_err(err)?;
        self.table.push(cache).map_err(err)
    }

    fn hits(&mut self, self_: Resource<HostCache>) -> u64 {
        self.table
            .get(&self_)
            .map(|c| c.cache_hits() as u64)
            .unwrap_or(0)
    }

    fn misses(&mut self, self_: Resource<HostCache>) -> u64 {
        self.table
            .get(&self_)
            .map(|c| c.cache_misses() as u64)
            .unwrap_or(0)
    }

    fn drop(&mut self, rep: Resource<HostCache>) -> wasmtime::Result<()> {
        self.table.delete(rep).map(|_| ()).map_err(wt_err)
    }
}

impl w::cache::Host for HostState {
    fn install_on_config(
        &mut self,
        cache: Resource<HostCache>,
        cfg: Resource<HostEngineConfig>,
    ) -> std::result::Result<(), Error> {
        let cache = self.table.get(&cache).map_err(err)?.clone();
        let config = self.table.get_mut(&cfg).map_err(err)?;
        config.cache(Some(cache));
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Logging
// ---------------------------------------------------------------------------

impl w::logging::Host for HostState {
    fn log(&mut self, level: w::logging::LogLevel, target: String, message: String) {
        let l = match level {
            w::logging::LogLevel::Error => log::Level::Error,
            w::logging::LogLevel::Warn => log::Level::Warn,
            w::logging::LogLevel::Info => log::Level::Info,
            w::logging::LogLevel::Debug => log::Level::Debug,
            w::logging::LogLevel::Trace => log::Level::Trace,
        };
        log::log!(target: &target, l, "{message}");
    }
}

// ---------------------------------------------------------------------------
// Compiler / code-gen extras
// ---------------------------------------------------------------------------

impl w::compiler::Host for HostState {
    fn set_max_wasm_stack(&mut self, cfg: Resource<HostEngineConfig>, size: u64) {
        if let Ok(c) = self.table.get_mut(&cfg) {
            c.max_wasm_stack(size as usize);
        }
    }
    fn set_native_unwind_info(&mut self, cfg: Resource<HostEngineConfig>, enable: bool) {
        if let Ok(c) = self.table.get_mut(&cfg) {
            c.native_unwind_info(enable);
        }
    }
    fn set_parallel_compilation(&mut self, cfg: Resource<HostEngineConfig>, enable: bool) {
        if let Ok(c) = self.table.get_mut(&cfg) {
            c.parallel_compilation(enable);
        }
    }
    fn set_cranelift_debug_verifier(&mut self, cfg: Resource<HostEngineConfig>, enable: bool) {
        if let Ok(c) = self.table.get_mut(&cfg) {
            c.cranelift_debug_verifier(enable);
        }
    }
    fn set_cranelift_nan_canonicalization(
        &mut self,
        cfg: Resource<HostEngineConfig>,
        enable: bool,
    ) {
        if let Ok(c) = self.table.get_mut(&cfg) {
            c.cranelift_nan_canonicalization(enable);
        }
    }
    fn set_cranelift_regalloc_algorithm(
        &mut self,
        cfg: Resource<HostEngineConfig>,
        algo: w::compiler::RegallocAlgorithm,
    ) {
        let a = match algo {
            w::compiler::RegallocAlgorithm::Backtracking => {
                wasmtime::RegallocAlgorithm::Backtracking
            }
            w::compiler::RegallocAlgorithm::SinglePass => wasmtime::RegallocAlgorithm::SinglePass,
        };
        if let Ok(c) = self.table.get_mut(&cfg) {
            c.cranelift_regalloc_algorithm(a);
        }
    }
}

// ---------------------------------------------------------------------------
// Profiling
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Debug info
// ---------------------------------------------------------------------------

impl w::debug::Host for HostState {
    fn set_generate_address_map(&mut self, cfg: Resource<HostEngineConfig>, enable: bool) {
        if let Ok(c) = self.table.get_mut(&cfg) {
            c.generate_address_map(enable);
        }
    }
    fn set_wasm_backtrace(&mut self, cfg: Resource<HostEngineConfig>, enable: bool) {
        if let Ok(c) = self.table.get_mut(&cfg) {
            #[allow(deprecated)]
            c.wasm_backtrace(enable);
        }
    }
    fn set_wasm_backtrace_details(
        &mut self,
        cfg: Resource<HostEngineConfig>,
        details: w::debug::BacktraceDetails,
    ) {
        let d = match details {
            w::debug::BacktraceDetails::Enable => wasmtime::WasmBacktraceDetails::Enable,
            w::debug::BacktraceDetails::Disable => wasmtime::WasmBacktraceDetails::Disable,
            w::debug::BacktraceDetails::Environment => wasmtime::WasmBacktraceDetails::Environment,
        };
        if let Ok(c) = self.table.get_mut(&cfg) {
            c.wasm_backtrace_details(d);
        }
    }
    fn set_wasm_backtrace_max_frames(&mut self, cfg: Resource<HostEngineConfig>, limit: u32) {
        if let Ok(c) = self.table.get_mut(&cfg) {
            let l = std::num::NonZeroUsize::new(limit as usize);
            c.wasm_backtrace_max_frames(l);
        }
    }
}

impl w::profiling::Host for HostState {
    fn set_strategy(
        &mut self,
        cfg: Resource<HostEngineConfig>,
        strategy: w::profiling::ProfilingStrategy,
    ) {
        let s = match strategy {
            w::profiling::ProfilingStrategy::None => wasmtime::ProfilingStrategy::None,
            w::profiling::ProfilingStrategy::PerfMap => wasmtime::ProfilingStrategy::PerfMap,
            w::profiling::ProfilingStrategy::JitDump => wasmtime::ProfilingStrategy::JitDump,
            w::profiling::ProfilingStrategy::VTune => wasmtime::ProfilingStrategy::VTune,
            w::profiling::ProfilingStrategy::Pulley => wasmtime::ProfilingStrategy::Pulley,
        };
        if let Ok(c) = self.table.get_mut(&cfg) {
            c.profiler(s);
        }
    }
}

// ---------------------------------------------------------------------------
// Phase-3.7 stubs: gc / threads
// ---------------------------------------------------------------------------

impl w::gc::Host for HostState {
    fn set_wasm_gc(&mut self, cfg: Resource<HostEngineConfig>, enable: bool) {
        if let Ok(c) = self.table.get_mut(&cfg) {
            c.wasm_gc(enable);
        }
    }
    fn set_wasm_function_references(&mut self, cfg: Resource<HostEngineConfig>, enable: bool) {
        if let Ok(c) = self.table.get_mut(&cfg) {
            c.wasm_function_references(enable);
        }
    }
    fn set_collector(&mut self, cfg: Resource<HostEngineConfig>, collector: w::gc::Collector) {
        let col = match collector {
            w::gc::Collector::Auto => wasmtime::Collector::Auto,
            w::gc::Collector::DeferredReferenceCounting => {
                wasmtime::Collector::DeferredReferenceCounting
            }
            w::gc::Collector::Null => wasmtime::Collector::Null,
            w::gc::Collector::Copying => wasmtime::Collector::Copying,
        };
        if let Ok(c) = self.table.get_mut(&cfg) {
            c.collector(col);
        }
    }
}

impl w::threads::HostSharedMemory for HostState {
    fn open(
        &mut self,
        engine: Resource<HostEngine>,
        min: u64,
        max: Option<u64>,
    ) -> std::result::Result<Resource<HostSharedMemory>, Error> {
        // wasmtime::SharedMemory requires: (a) shared_memory enabled on the
        // Config used to build the engine — enforced at runtime by
        // SharedMemory::new; (b) a non-None maximum; (c) both bounds fitting
        // in u32 (MemoryType::shared takes u32).
        let Some(max) = max else {
            return Err(err(wasmtime::Error::msg(
                "shared-memory.open: `max` is required (wasmtime demands an upper bound)",
            )));
        };
        if min > u32::MAX as u64 || max > u32::MAX as u64 {
            return Err(err(wasmtime::Error::msg(format!(
                "shared-memory.open: min={min}, max={max} must fit in u32",
            ))));
        }
        let engine = self.table.get(&engine).map_err(err)?.clone();
        let ty = wasmtime::MemoryType::shared(min as u32, max as u32);
        let mem = wasmtime::SharedMemory::new(&engine, ty).map_err(err)?;
        self.table.push(mem).map_err(err)
    }

    fn size(&mut self, self_: Resource<HostSharedMemory>) -> u64 {
        self.table.get(&self_).map(|sm| sm.size()).unwrap_or(0)
    }

    fn drop(&mut self, rep: Resource<HostSharedMemory>) -> wasmtime::Result<()> {
        self.table.delete(rep).map(|_| ()).map_err(wt_err)
    }
}

impl w::threads::Host for HostState {}

// ---------------------------------------------------------------------------
// Cooperative interrupt controls (epoch / fuel yield)
// ---------------------------------------------------------------------------

impl w::interrupt::Host for HostState {
    fn epoch_deadline_trap(&mut self, store: Resource<HostStore>) {
        if let Ok(s) = self.stores.get_mut(&store) {
            s.epoch_deadline_trap();
        }
    }

    fn set_fuel_async_yield_interval(
        &mut self,
        store: Resource<HostStore>,
        interval: Option<u64>,
    ) -> std::result::Result<(), Error> {
        let s = self.stores.get_mut(&store).map_err(err)?;
        s.fuel_async_yield_interval(interval).map_err(err)
    }
}

// ---------------------------------------------------------------------------
// GC heap: struct type + struct allocation
// ---------------------------------------------------------------------------

fn wit_field_storage_to_wasmtime(fs: &w::gc_heap::FieldStorage) -> wasmtime::StorageType {
    match fs {
        w::gc_heap::FieldStorage::StI8 => wasmtime::StorageType::I8,
        w::gc_heap::FieldStorage::StI16 => wasmtime::StorageType::I16,
        w::gc_heap::FieldStorage::StValType(vt) => {
            wasmtime::StorageType::ValType(wit_val_type_to_wasmtime(*vt))
        }
    }
}

fn wit_val_type_to_wasmtime(t: ValType) -> wasmtime::ValType {
    use wasmtime::{HeapType, RefType, ValType as VT};
    match t {
        ValType::I32 => VT::I32,
        ValType::I64 => VT::I64,
        ValType::F32 => VT::F32,
        ValType::F64 => VT::F64,
        ValType::V128 => VT::V128,
        ValType::Funcref => VT::FUNCREF,
        ValType::Externref => VT::EXTERNREF,
        ValType::Anyref => VT::ANYREF,
        ValType::Eqref => VT::EQREF,
        // No pub ValType constant for these — build via RefType::new.
        ValType::I31ref => VT::Ref(RefType::new(true, HeapType::I31)),
        ValType::Structref => VT::Ref(RefType::new(true, HeapType::Struct)),
        ValType::Arrayref => VT::Ref(RefType::new(true, HeapType::Array)),
        ValType::Exnref => VT::Ref(RefType::new(true, HeapType::Exn)),
        ValType::Contref => VT::Ref(RefType::new(true, HeapType::Cont)),
    }
}

impl w::gc_heap::HostStructType for HostState {
    fn create(
        &mut self,
        engine: Resource<HostEngine>,
        fields: Vec<w::gc_heap::FieldTypeDescriptor>,
    ) -> std::result::Result<Resource<HostStructType>, Error> {
        let engine = self.table.get(&engine).map_err(err)?.clone();
        let field_types: Vec<wasmtime::FieldType> = fields
            .iter()
            .map(|f| {
                let mutability = match f.mutability {
                    Mutability::Immutable => wasmtime::Mutability::Const,
                    Mutability::Mutable => wasmtime::Mutability::Var,
                };
                wasmtime::FieldType::new(mutability, wit_field_storage_to_wasmtime(&f.storage))
            })
            .collect();
        let ty = wasmtime::StructType::new(&engine, field_types).map_err(err)?;
        self.table.push(ty).map_err(err)
    }

    fn field_count(&mut self, self_: Resource<HostStructType>) -> u32 {
        self.table
            .get(&self_)
            .map(|t| t.fields().len() as u32)
            .unwrap_or(0)
    }

    fn drop(&mut self, rep: Resource<HostStructType>) -> wasmtime::Result<()> {
        self.table.delete(rep).map(|_| ()).map_err(wt_err)
    }
}

impl w::gc_heap::HostStructRefPre for HostState {
    fn create(
        &mut self,
        store: Resource<HostStore>,
        ty: Resource<HostStructType>,
    ) -> std::result::Result<Resource<HostStructRefPre>, Error> {
        let ty_cloned = self.table.get(&ty).map_err(err)?.clone();
        let s = self.stores.get_mut(&store).map_err(err)?;
        let pre = wasmtime::StructRefPre::new(&mut *s, ty_cloned);
        // Stored in gc_table so we can borrow &StructRefPre immutably while
        // grabbing &mut Store from `table` in HostStructRef::alloc.
        self.gc_table.push(pre).map_err(err)
    }

    fn drop(&mut self, rep: Resource<HostStructRefPre>) -> wasmtime::Result<()> {
        self.gc_table.delete(rep).map(|_| ()).map_err(wt_err)
    }
}

impl w::gc_heap::HostStructRef for HostState {
    fn alloc(
        &mut self,
        store: Resource<HostStore>,
        pre: Resource<HostStructRefPre>,
        initial_fields: Vec<Val>,
    ) -> std::result::Result<Resource<HostStructRef>, Error> {
        let HostState {
            table,
            gc_table,
            stores,
            ..
        } = self;
        let s = stores.get_mut(&store).map_err(err)?;
        let mut field_vals: Vec<wasmtime::Val> = Vec::with_capacity(initial_fields.len());
        for v in initial_fields {
            field_vals.push(wit_val_to_wasmtime(v, table, gc_table, &mut *s)?);
        }
        let pre_ref = gc_table.get(&pre).map_err(err)?;
        let sr = wasmtime::StructRef::new(&mut *s, pre_ref, &field_vals).map_err(err)?;
        let owned = sr.to_owned_rooted(&mut *s).map_err(err)?;
        gc_table.push(owned).map_err(err)
    }

    fn get_field(
        &mut self,
        self_: Resource<HostStructRef>,
        store: Resource<HostStore>,
        index: u32,
    ) -> std::result::Result<Val, Error> {
        let HostState {
            table,
            gc_table,
            stores,
            ..
        } = self;
        let owned = gc_table.get(&self_).map_err(err)?;
        let s = stores.get_mut(&store).map_err(err)?;
        let sr_rooted = owned.to_rooted(&mut *s);
        let v = sr_rooted.field(&mut *s, index as usize).map_err(err)?;
        wasmtime_val_to_wit(&v, table, gc_table, &mut *s)
    }

    fn set_field(
        &mut self,
        self_: Resource<HostStructRef>,
        store: Resource<HostStore>,
        index: u32,
        value: Val,
    ) -> std::result::Result<(), Error> {
        let HostState {
            table,
            gc_table,
            stores,
            ..
        } = self;
        let s = stores.get_mut(&store).map_err(err)?;
        let wt_val = wit_val_to_wasmtime(value, table, gc_table, &mut *s)?;
        let owned = gc_table.get(&self_).map_err(err)?;
        let sr_rooted = owned.to_rooted(&mut *s);
        sr_rooted
            .set_field(&mut *s, index as usize, wt_val)
            .map_err(err)
    }

    fn to_anyref(
        &mut self,
        self_: Resource<HostStructRef>,
        store: Resource<HostStore>,
    ) -> std::result::Result<Resource<HostAnyRef>, Error> {
        let HostState {
            table: _,
            gc_table,
            stores,
            ..
        } = self;
        let s = stores.get_mut(&store).map_err(err)?;
        let owned = gc_table.get(&self_).map_err(err)?;
        let rooted = owned.to_rooted(&mut *s);
        let ar_rooted = rooted.to_anyref();
        let owned_any = ar_rooted.to_owned_rooted(&mut *s).map_err(err)?;
        gc_table.push(owned_any).map_err(err)
    }

    fn try_from_anyref(
        &mut self,
        store: Resource<HostStore>,
        ar: Resource<HostAnyRef>,
    ) -> std::result::Result<Option<Resource<HostStructRef>>, Error> {
        let HostState {
            table: _,
            gc_table,
            stores,
            ..
        } = self;
        let s = stores.get_mut(&store).map_err(err)?;
        let owned_any = gc_table.get(&ar).map_err(err)?;
        let any_rooted = owned_any.to_rooted(&mut *s);
        let opt = any_rooted.as_struct(&*s).map_err(err)?;
        if let Some(sr) = opt {
            let owned = sr.to_owned_rooted(&mut *s).map_err(err)?;
            Ok(Some(gc_table.push(owned).map_err(err)?))
        } else {
            Ok(None)
        }
    }

    fn drop(&mut self, rep: Resource<HostStructRef>) -> wasmtime::Result<()> {
        self.gc_table.delete(rep).map(|_| ()).map_err(wt_err)
    }
}

// ArrayType / ArrayRefPre / ArrayRef mirror the struct-*-ref shape above.
// Same two-table borrow-check strategy: pre-alloc + owned root live in
// gc_table, store lives in `table`.

fn wit_field_desc_to_wasmtime_field(f: &w::gc_heap::FieldTypeDescriptor) -> wasmtime::FieldType {
    let mutability = match f.mutability {
        Mutability::Immutable => wasmtime::Mutability::Const,
        Mutability::Mutable => wasmtime::Mutability::Var,
    };
    wasmtime::FieldType::new(mutability, wit_field_storage_to_wasmtime(&f.storage))
}

impl w::gc_heap::HostArrayType for HostState {
    fn create(
        &mut self,
        engine: Resource<HostEngine>,
        elem: w::gc_heap::FieldTypeDescriptor,
    ) -> std::result::Result<Resource<HostArrayType>, Error> {
        let engine = self.table.get(&engine).map_err(err)?.clone();
        let ty = wasmtime::ArrayType::new(&engine, wit_field_desc_to_wasmtime_field(&elem));
        self.table.push(ty).map_err(err)
    }

    fn drop(&mut self, rep: Resource<HostArrayType>) -> wasmtime::Result<()> {
        self.table.delete(rep).map(|_| ()).map_err(wt_err)
    }
}

impl w::gc_heap::HostArrayRefPre for HostState {
    fn create(
        &mut self,
        store: Resource<HostStore>,
        ty: Resource<HostArrayType>,
    ) -> std::result::Result<Resource<HostArrayRefPre>, Error> {
        let ty_cloned = self.table.get(&ty).map_err(err)?.clone();
        let s = self.stores.get_mut(&store).map_err(err)?;
        let pre = wasmtime::ArrayRefPre::new(&mut *s, ty_cloned);
        self.gc_table.push(pre).map_err(err)
    }

    fn drop(&mut self, rep: Resource<HostArrayRefPre>) -> wasmtime::Result<()> {
        self.gc_table.delete(rep).map(|_| ()).map_err(wt_err)
    }
}

impl w::gc_heap::HostArrayRef for HostState {
    fn alloc(
        &mut self,
        store: Resource<HostStore>,
        pre: Resource<HostArrayRefPre>,
        len: u32,
        init: Val,
    ) -> std::result::Result<Resource<HostArrayRef>, Error> {
        let HostState {
            table,
            gc_table,
            stores,
            ..
        } = self;
        let s = stores.get_mut(&store).map_err(err)?;
        let elem = wit_val_to_wasmtime(init, table, gc_table, &mut *s)?;
        let pre_ref = gc_table.get(&pre).map_err(err)?;
        let arr = wasmtime::ArrayRef::new(&mut *s, pre_ref, &elem, len).map_err(err)?;
        let owned = arr.to_owned_rooted(&mut *s).map_err(err)?;
        gc_table.push(owned).map_err(err)
    }

    fn len(
        &mut self,
        self_: Resource<HostArrayRef>,
        store: Resource<HostStore>,
    ) -> std::result::Result<u32, Error> {
        let HostState {
            table: _,
            gc_table,
            stores,
            ..
        } = self;
        let owned = gc_table.get(&self_).map_err(err)?;
        let s = stores.get_mut(&store).map_err(err)?;
        let ar = owned.to_rooted(&mut *s);
        ar.len(&*s).map_err(err)
    }

    fn get(
        &mut self,
        self_: Resource<HostArrayRef>,
        store: Resource<HostStore>,
        index: u32,
    ) -> std::result::Result<Val, Error> {
        let HostState {
            table,
            gc_table,
            stores,
            ..
        } = self;
        let owned = gc_table.get(&self_).map_err(err)?;
        let s = stores.get_mut(&store).map_err(err)?;
        let ar = owned.to_rooted(&mut *s);
        let v = ar.get(&mut *s, index).map_err(err)?;
        wasmtime_val_to_wit(&v, table, gc_table, &mut *s)
    }

    fn set(
        &mut self,
        self_: Resource<HostArrayRef>,
        store: Resource<HostStore>,
        index: u32,
        value: Val,
    ) -> std::result::Result<(), Error> {
        let HostState {
            table,
            gc_table,
            stores,
            ..
        } = self;
        let s = stores.get_mut(&store).map_err(err)?;
        let wt_val = wit_val_to_wasmtime(value, table, gc_table, &mut *s)?;
        let owned = gc_table.get(&self_).map_err(err)?;
        let ar = owned.to_rooted(&mut *s);
        ar.set(&mut *s, index, wt_val).map_err(err)
    }

    fn to_anyref(
        &mut self,
        self_: Resource<HostArrayRef>,
        store: Resource<HostStore>,
    ) -> std::result::Result<Resource<HostAnyRef>, Error> {
        let HostState {
            table: _,
            gc_table,
            stores,
            ..
        } = self;
        let s = stores.get_mut(&store).map_err(err)?;
        let owned = gc_table.get(&self_).map_err(err)?;
        let rooted = owned.to_rooted(&mut *s);
        let ar_rooted = rooted.to_anyref();
        let owned_any = ar_rooted.to_owned_rooted(&mut *s).map_err(err)?;
        gc_table.push(owned_any).map_err(err)
    }

    fn try_from_anyref(
        &mut self,
        store: Resource<HostStore>,
        ar: Resource<HostAnyRef>,
    ) -> std::result::Result<Option<Resource<HostArrayRef>>, Error> {
        let HostState {
            table: _,
            gc_table,
            stores,
            ..
        } = self;
        let s = stores.get_mut(&store).map_err(err)?;
        let owned_any = gc_table.get(&ar).map_err(err)?;
        let any_rooted = owned_any.to_rooted(&mut *s);
        let opt = any_rooted.as_array(&*s).map_err(err)?;
        if let Some(sr) = opt {
            let owned = sr.to_owned_rooted(&mut *s).map_err(err)?;
            Ok(Some(gc_table.push(owned).map_err(err)?))
        } else {
            Ok(None)
        }
    }

    fn drop(&mut self, rep: Resource<HostArrayRef>) -> wasmtime::Result<()> {
        self.gc_table.delete(rep).map(|_| ()).map_err(wt_err)
    }
}

impl w::gc_heap::Host for HostState {}

// ---------------------------------------------------------------------------
// refs interface: wasm-func (impl earlier), extern-ref, any-ref
// ---------------------------------------------------------------------------

impl w::refs::HostExternRef for HostState {
    async fn create(
        &mut self,
        store: Resource<HostStore>,
        tag: u32,
    ) -> std::result::Result<Resource<HostExternRef>, Error> {
        let HostState {
            table: _,
            gc_table,
            stores,
            ..
        } = self;
        let s = stores.get_mut(&store).map_err(err)?;
        let er = wasmtime::ExternRef::new(&mut *s, tag).map_err(err)?;
        let owned = er.to_owned_rooted(&mut *s).map_err(err)?;
        gc_table.push(owned).map_err(err)
    }

    async fn tag(
        &mut self,
        self_: Resource<HostExternRef>,
        store: Resource<HostStore>,
    ) -> std::result::Result<u32, Error> {
        let HostState {
            table: _,
            gc_table,
            stores,
            ..
        } = self;
        let s = stores.get_mut(&store).map_err(err)?;
        let owned = gc_table.get(&self_).map_err(err)?;
        let rooted = owned.to_rooted(&mut *s);
        let any_opt = rooted.data(&*s).map_err(err)?;
        let any = any_opt.ok_or_else(|| err(wasmtime::Error::msg("extern-ref had no data")))?;
        let tag: u32 = *any
            .downcast_ref::<u32>()
            .ok_or_else(|| err(wasmtime::Error::msg("extern-ref data was not a u32 tag")))?;
        Ok(tag)
    }

    async fn drop(&mut self, rep: Resource<HostExternRef>) -> wasmtime::Result<()> {
        self.gc_table.delete(rep).map(|_| ()).map_err(wt_err)
    }
}

impl w::refs::HostAnyRef for HostState {
    async fn drop(&mut self, rep: Resource<HostAnyRef>) -> wasmtime::Result<()> {
        self.gc_table.delete(rep).map(|_| ()).map_err(wt_err)
    }
}

impl w::refs::Host for HostState {}
