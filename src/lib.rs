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

use wasmtime::component::Linker;

// ADR-0027 Step 4d — the `pub use crate::internal::{HostState, GuestStoreState}`
// re-exports below already put both names into crate-root scope
// (deprecated aliases; `#![allow(deprecated)]` at the top of this
// file silences the warning inside the crate).  The trait impls
// throughout lib.rs and the bindgen!-generated Host impls resolve
// `HostState` / `GuestStoreState` as bare identifiers against those
// aliases.

/// WIT ↔ wasmtime value / type / trap / backtrace conversions.
/// Extracted so the Host trait impls scattered across sibling
/// modules can share a single set of helpers; every function here
/// is `pub(crate)` and imported by the sibling modules that need it.
mod conversions;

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
/// ADR-0027 §Rollout Step 4d — real definition lives in
/// [`crate::internal::GuestStoreState`]. Crate-root alias re-exported
/// with the migration steer.
#[deprecated(
    since = "0.2.0",
    note = "Use bootstrap::init_with(BootstrapOptions::default().with_linker_builder(...)) for supported embedding, or wasmos_runtime::internal::GuestStoreState for the permanent low-level API. See ADR-0027."
)]
pub use crate::internal::GuestStoreState;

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
        // ADR-0031 Rev 4 — caller.install_jit_func drives
        // linker.instantiate_async internally (wasmos's engine is
        // async-configured so sync instantiate errors out).
        "host:wasmtime/caller": async,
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
        "host:wasmtime/linker-callback.cancel-token": crate::host_wasmtime_component::HostCancelToken,
        "host:wasmtime/caller.caller": crate::host_wasmtime_component::HostCaller,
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

/// State the outer `wasmtime::Store<HostState>` carries around.
///
/// ADR-0027 §Rollout Step 4d — real definition + inherent impl live in
/// [`crate::internal::HostState`]. Crate-root alias re-exported with
/// the migration steer.
#[deprecated(
    since = "0.2.0",
    note = "Use bootstrap::init_with(BootstrapOptions::default().with_linker_builder(...)) for supported embedding, or wasmos_runtime::internal::HostState for the permanent low-level API (which every LinkerBuilder<HostState> impl needs by name). See ADR-0027."
)]
pub use crate::internal::HostState;

// State types + always-on bootstrap-infra Host trait impls live in
// `crate::state` (extracted from this file). Re-exported below so
// crate-root importers of `BootstrapCtx` / `CapsCtx` / `GrantsCtx` /
// `InterfaceId` / `Constraint` / `EffectiveGrant` / `BootstrapArtifact`
// keep working unchanged.
mod state;
pub use state::{
    BootstrapArtifact, BootstrapCtx, CapsCtx, Constraint, EffectiveGrant, GrantsCtx, InterfaceId,
};

/// Marker used to plumb `&mut HostState` through `bindgen!`'s `HasData` layer.
///
/// ADR-0027 §Rollout Step 4 — real definition lives in
/// [`crate::internal::HostData`]. Crate-root alias re-exported below
/// with the migration steer; new callers reach through
/// `wasmos_runtime::internal::HostData` and pay no deprecation warning.
#[deprecated(
    since = "0.2.0",
    note = "Use wasmos_runtime::internal::HostData for the permanent low-level API. Only referenced by bindgen! + advanced Host trait impls; no bootstrap::init_with equivalent. See ADR-0027."
)]
pub use crate::internal::HostData;

/// HasData variant for INNER stores whose state type is
/// `GuestStoreState`. Used to register host:bootstrap / host:caps /
/// host:wasmtime/runtime-info handlers on the ComponentLinker that
/// adapter-wasmtime creates for target instantiation — so a target
/// loaded through the control-plane can call those host surfaces
/// against the inner GuestStoreState (which inherits the outer
/// HostState's bootstrap + caps at store creation).
///
/// ADR-0027 §Rollout Step 4 — real definition lives in
/// [`crate::internal::GuestData`]. Crate-root alias re-exported below
/// with the migration steer.
#[deprecated(
    since = "0.2.0",
    note = "Use wasmos_runtime::internal::GuestData for the permanent low-level API. Only referenced by bindgen! + advanced Host trait impls; no bootstrap::init_with equivalent. See ADR-0027."
)]
pub use crate::internal::GuestData;

/// Adds the *minimum* host-side surface a guest needs to compile and run
/// pure-computational core-wasm modules: value types, trap classification,
/// engine, store, module compilation & introspection, instance + its
/// exports (func / memory / table / global), linker (safe — imports it
/// resolves come from the guest's own instances), and engine-config.
///
/// ADR-0027 §Rollout Step 4 — real definition lives in
/// [`crate::internal::add_to_linker`]. Crate-root alias re-exported below
/// with the migration steer.
#[deprecated(
    since = "0.2.0",
    note = "Use bootstrap::init_with(BootstrapOptions::default().with_linker_builder(...)) for supported embedding, or wasmos_runtime::internal::add_to_linker for the permanent low-level API (call from inside your LinkerBuilder::add_to_linker impl). See ADR-0027."
)]
pub use crate::internal::add_to_linker;

/// Adds every interface in the world. Equivalent to full trust.
///
/// ADR-0027 §Rollout Step 4 — real definition lives in
/// [`crate::internal::add_all_to_linker`]. Crate-root alias re-exported below.
#[deprecated(
    since = "0.2.0",
    note = "Use bootstrap::init_with(BootstrapOptions::default().with_linker_builder(...)) for supported embedding, or wasmos_runtime::internal::add_all_to_linker for the permanent low-level API (call from inside your LinkerBuilder::add_to_linker impl). See ADR-0027."
)]
pub use crate::internal::add_all_to_linker;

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
///
/// ADR-0027 §Rollout Step 4 — real module lives in
/// [`crate::internal::caps`]. Crate-root alias re-exported below.
#[deprecated(
    since = "0.2.0",
    note = "Use bootstrap::init_with(BootstrapOptions::default().with_linker_builder(...)) for supported embedding, or wasmos_runtime::internal::caps for the permanent low-level API (call caps::* from inside your LinkerBuilder::add_to_linker impl). See ADR-0027."
)]
pub use crate::internal::caps;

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

// -----------------------------------------------------------------------------
// host:wasmtime@0.11.0 bindings — latest release.
//
// The LTS block above serves 0.10.0. The block below serves 0.11.0 —
// a new bindgen call against `wit-latest/`, adjacent trait impls
// dispatching on the same HostState. Same crate, one embedder,
// simultaneous support for adapters targeting either version.
//
// The `pub mod latest` bindgen! call must stay in `lib.rs` so
// external callers keep reaching the generated bindings at the
// canonical `crate::latest::...` path (notably `internal.rs` uses
// `crate::latest::host::wasmtime::runtime_info::add_to_linker`).
// The Host trait impls dispatching onto `latest::...` live in
// `crate::state`.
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

// Layer-1 host primitives — wasmos:host/{timers,http,websocket,http-streaming}.
// Extracted so the Host trait impls and their helpers live in one file.
// Type identifiers (HostWebsocketConnection, HostState, GuestStoreState,
// HostData, GuestData) are re-anchored in that module through
// `crate::internal::*` and `crate::HostWebsocketConnection`.
mod host_layer1;

// core-wasm compile & run surface — host:wasmtime/{types,trap,config,
// engine,store,module,module_compile,module_wat,instance,refs.wasm-func,
// instance.wasm-memory/wasm-table/wasm-global} — extracted to a sibling.
// Also carries the wasmos:runtime/types + tegmentum:common/errors
// marker impls (both `impl Host for {HostState,GuestStoreState} {}` pairs).
/// ADR-0031 §Invocation slice — scoped-borrow TLS for reaching the
/// outer `Store<HostState>` from nested-store linker-callback
/// closures. Public so external embedders can call `set` from their
/// guest-invocation wrapper.
pub mod callback_dispatch_tls;
mod host_wasmtime_core;

// `host:wasmtime/{linker,wasi,component}` Host trait impls — extracted.
mod host_wasmtime_component;
// host:wasmtime/* misc surface — cache / logging / compiler / debug /
// profiling / gc / threads / interrupt / gc_heap / refs — extracted.
mod host_wasmtime_misc;
