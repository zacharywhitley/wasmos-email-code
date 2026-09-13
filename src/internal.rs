//! Permanent low-level API surface.
//!
//! This module is the supported home for the `HostState`-shaped
//! primitives (`HostState`, `GuestStoreState`, `HostData`, `GuestData`,
//! `caps::*`, `add_to_linker`, `add_all_to_linker`) a custom
//! `LinkerBuilder<HostState>` impl needs to reach for. Items here are
//! re-exports of the same names at the crate root — the crate-root
//! aliases carry `#[deprecated]` to steer new callers toward
//! `bootstrap::init_with`, while `wasmos_runtime::internal::X` is the
//! `#[allow(deprecated)]`-free supported route.
//!
//! ## Two routes, two roles (ADR-0027)
//!
//! **`bootstrap::init_with(BootstrapOptions)`** — the top-level
//! embedder API. Custom-linker consumers that want to boot through
//! the supported entry point pass their own
//! `Arc<dyn LinkerBuilder<HostState>>`; the returned `System`
//! carries the fully-wired CM, SqlService, scheduler, and Chronos.
//!
//! ```no_run
//! # use std::sync::Arc;
//! # use wasmos_component_manager::LinkerBuilder;
//! # use wasmos_runtime::bootstrap::{init_with, BootstrapOptions};
//! # use wasmos_runtime::internal::HostState;
//! # async fn demo(my_builder: Arc<dyn LinkerBuilder<HostState>>)
//! # -> Result<(), wasmos_runtime::bootstrap::InitError> {
//! let system = init_with(
//!     BootstrapOptions::default().with_linker_builder(my_builder),
//! ).await?;
//! // system.sql() / system.description() / system.components()…
//! # Ok(())
//! # }
//! ```
//!
//! **`wasmos_runtime::internal::*`** — the permanent low-level
//! primitives that `LinkerBuilder` impl bodies reach for (or that
//! consumers building their own store outside `System` reach for).
//! Not on any removal path. Use these when you are writing a custom
//! `LinkerBuilder<HostState>`:
//!
//! ```no_run
//! use wasmos_runtime::internal::{caps, HostState};
//! use wasmos_component_manager::LinkerBuilder;
//! use wasmtime::component::Linker;
//!
//! struct MyBuilder;
//! impl LinkerBuilder<HostState> for MyBuilder {
//!     fn add_to_linker(&self, linker: &mut Linker<HostState>)
//!         -> wasmtime::Result<()>
//!     {
//!         caps::host_timers(linker, |s| s)?;
//!         caps::host_http(linker, |s| s)?;
//!         // ...pick the caps this embedder actually needs
//!         Ok(())
//!     }
//!     fn build_store_state(&self) -> HostState { HostState::new() }
//! }
//! # fn _sink(_b: MyBuilder) {}
//! ```
//!
//! The two are complementary: `init_with` is the supported *entry
//! point*; `internal::*` is the supported *toolbox a `LinkerBuilder`
//! reaches for*. Neither replaces the other.
//!
//! ## Why not physically move the definitions?
//!
//! wasmos-runtime's `lib.rs` is ~5000 lines of intricately
//! interoperating bindgen! + Host trait impls + HostState state.
//! Physically relocating the definitions into `internal.rs` is a
//! refactor several times larger than the architectural intent this
//! module carries. The re-export pattern gets 90% of the value; a
//! physical move is deferred to ADR-0027 §Rollout Step 4, which
//! only fires if the migration counts from Step 3 make the
//! crate-root aliases look truly vestigial.

// Module-level allow: bodies below reach into `crate::HostState` /
// `crate::caps::*` — still #[deprecated] at the crate root until
// Step 4c/4d migration completes.  Downstream callers importing
// `internal::*` see warning-free names because the definitions live
// here (not because this attribute suppresses anything at the
// boundary).
#![allow(deprecated)]

// ---------------------------------------------------------------------
// Physically-owned definitions (ADR-0027 §Rollout Step 4).
//
// The 7 low-level items were originally defined at the crate root and
// re-exported here.  Step 4 inverts that so the un-deprecated shape is
// real: definitions live here; crate root carries a `#[deprecated]
// pub use` alias for the steer.  Rustc reports the ORIGINAL name in
// deprecation warnings, so having the real definition here is the
// only way `internal::X` imports are warning-free.
//
// Migrated so far:
//   - HostData, GuestData (ADR-0027 Step 4a — 2026-08-20)
//   - add_to_linker, add_all_to_linker (ADR-0027 Step 4b — 2026-08-20)
//
// Pending migration (still re-exported above):
//   - caps, GuestStoreState, HostState
// ---------------------------------------------------------------------

/// Marker used to plumb `&mut HostState` through `bindgen!`'s `HasData` layer.
pub struct HostData;

impl wasmtime::component::HasData for HostData {
    type Data<'a> = &'a mut crate::HostState;
}

/// HasData variant for INNER stores whose state type is
/// `GuestStoreState`. See the crate-root alias for the wire-up story.
pub struct GuestData;

impl wasmtime::component::HasData for GuestData {
    type Data<'a> = &'a mut crate::GuestStoreState;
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
pub fn add_to_linker<T: Send + 'static>(
    linker: &mut wasmtime::component::Linker<T>,
    getter: fn(&mut T) -> &mut crate::HostState,
) -> wasmtime::Result<()> {
    #[allow(deprecated)]
    use crate::caps;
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
/// [`crate::HostState::with_continuity`] / [`crate::HostState::with_host_kv`],
/// so existing embedders that don't wire the new fields are unaffected.
///
/// Also wires `wasip2:host/primitives` and `wasmos:runtime/timers`
/// via [`caps::wasip2_host`] / [`caps::wasmos_runtime_timers`] so
/// `wasi-p3-*-cm` componentized adapters from the sibling `wasi-rs`
/// repo can be instantiated on the resulting linker without the
/// caller having to know the interface names by hand. Both surfaces
/// are backed by the native impls in [`crate::wasip2_host`]; the
/// only per-embedder input is the optional preopen list configured
/// via [`crate::HostState::with_preopens`].
pub fn add_all_to_linker<T: Send + 'static>(
    linker: &mut wasmtime::component::Linker<T>,
    getter: fn(&mut T) -> &mut crate::HostState,
) -> wasmtime::Result<()> {
    #[allow(deprecated)]
    use crate::caps;
    crate::RuntimeHost::add_to_linker::<T, HostData>(linker, getter)?;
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

/// Per-interface `add_*_to_linker` primitives. Compose these to grant
/// exactly the caps a guest needs — anything you don't call is a cap
/// that guest can't reach. Consumed by
/// [`super::add_to_linker`] / [`super::add_all_to_linker`] and by
/// custom `LinkerBuilder<HostState>` impls that want a narrower set.
///
/// ADR-0027 §Rollout Step 4c — physically-owned module. Crate-root
/// [`crate::caps`] is a `#[deprecated] pub use` alias steering new
/// callers here.
pub mod caps {
    use super::{HostData, HostState};
    use crate::host;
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
        crate::wasmos::host::timers::add_to_linker::<T, HostData>(l, g)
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
        crate::wasmos::host::http::add_to_linker::<T, HostData>(l, g)
    }

    /// ADR-0003 §Streaming Layer-1 — `wasmos:host/http-streaming`.
    /// Uniform streaming HTTP primitive backed by
    /// `reqwest`-async + wasmtime 47's public
    /// `wasmtime::component::{StreamReader, StreamProducer,
    /// StreamConsumer}` surface (see
    /// [`crate::http_streaming`] for the request+response body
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
        crate::wasmos::host::http_streaming::add_to_linker::<T, HostData>(l, g)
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
        crate::wasmos::host::websocket::add_to_linker::<T, HostData>(l, g)
    }

    /// Layer-1 `wasmos:host/kv` primitive backed by
    /// [`crate::host_kv::HostKvCtx`] on `HostState`. Real behaviour
    /// requires the embedder to call
    /// [`HostState::with_host_kv`](crate::HostState::with_host_kv)
    /// before instantiation; without it every op returns an
    /// `internal` `kv-error`.
    pub fn host_kv<T: Send + 'static>(
        l: &mut Linker<T>,
        g: fn(&mut T) -> &mut HostState,
    ) -> wasmtime::Result<()> {
        crate::host_kv::add_to_linker(l, g)
    }

    /// ADR-0025 — register `wasmos:host/network@0.1.0`. Real
    /// behaviour requires the embedder to attach a
    /// [`crate::host_network::HostNetworkCtx`] via
    /// [`HostState::with_host_network`](crate::HostState::with_host_network)
    /// and register at least one
    /// [`crate::host_network::TransportProvider`] on the ctx's
    /// registry. Without any provider registered, every `connect`
    /// call returns [`crate::host_network::NetworkError::Unresolved`].
    pub fn host_network<T: Send + 'static>(
        l: &mut Linker<T>,
        g: fn(&mut T) -> &mut HostState,
    ) -> wasmtime::Result<()> {
        crate::host_network::add_to_linker(l, g)
    }

    /// ADR-0018 — register `wasmos:host/invocation-context@0.1.0`
    /// and `wasmos:host/audit-scope@0.1.0` on the linker. Both
    /// read from the ambient
    /// [`HostState::invocation_scope`](crate::HostState::invocation_scope);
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
        crate::host_invocation::add_to_linker(l, g)
    }

    /// Layer-2 `wasmos:continuity/substrate` +
    /// `wasmos:continuity/kv` profile surface. Real behaviour
    /// requires the embedder to call
    /// [`HostState::with_continuity`](crate::HostState::with_continuity)
    /// before instantiation; without it `verify-active` and
    /// `kv.apply` return `internal` errors and `emit-audit-event` is
    /// a no-op (matching the fire-and-forget WIT contract).
    pub fn continuity<T: Send + 'static>(
        l: &mut Linker<T>,
        g: fn(&mut T) -> &mut HostState,
    ) -> wasmtime::Result<()> {
        crate::continuity::add_to_linker(l, g)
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
        crate::wasip2_host::add_wasip2_host_to_linker(l, g)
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
        crate::wasip2_host::add_wasmos_runtime_timers_to_linker(l, g)
    }
}

// ---------------------------------------------------------------------
// ADR-0027 §Rollout Step 4d — HostState + GuestStoreState real home.
//
// Trait impls (62 on HostState, 14 on GuestStoreState) stay in
// src/lib.rs; they resolve the type via the `use crate::internal::{...}`
// added at the top of that file.  Previously-private fields
// (`table`, `linker_table`, `gc_table`, `stores`, `wasi`, `wasi_table`
// on HostState; `wasi`, `wasi_p2`, `wasi_p2_table`, `limits` on
// GuestStoreState) are now `pub(crate)` — same effective visibility
// (accessible from every module in wasmos-runtime, invisible outside
// the crate) but reachable across the module boundary the move
// introduced.
// ---------------------------------------------------------------------

use wasmtime::component::ResourceTable;

use crate::{
    continuity, grants_introspect, host_invocation, host_kv, host_network, wasip2_host,
    BootstrapCtx, CapsCtx, GrantsCtx,
};

/// Per-store state for guest-created wasmtime stores.
///
/// Holds a preview-1 WASI ctx so any core-wasm module the guest instantiates
/// via the linker can import `wasi_snapshot_preview1.*`. Starts empty; the
/// guest customizes it through `wasi-ctx-builder`.
pub struct GuestStoreState {
    /// Preview-1 WASI ctx used by any core-wasm module the guest instantiates
    /// via the (core) linker. Customized by wasi-ctx-builder.attach-to.
    pub(crate) wasi: wasmtime_wasi::p1::WasiP1Ctx,
    /// Preview-2 WASI ctx used by any component the guest instantiates via
    /// the component linker. Currently defaults to an empty ctx; customizing
    /// it via WIT is a follow-up phase.
    pub(crate) wasi_p2: wasmtime_wasi::WasiCtx,
    /// Backing resource table for the preview-2 WASI ctx (streams, files,
    /// pollables, sockets, etc.).
    pub(crate) wasi_p2_table: wasmtime::component::ResourceTable,
    /// Resource limits enforced by wasmtime when the guest tries to grow
    /// memories/tables or instantiate more modules than allowed. Rebuilt on
    /// each `store.set-limits` call by the guest.
    pub(crate) limits: wasmtime::StoreLimits,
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
pub struct HostState {
    pub(crate) table: ResourceTable,
    pub(crate) linker_table: ResourceTable,
    /// GC-heap resources (OwnedRooted<StructRef|ArrayRef|ExternRef|AnyRef>,
    /// StructRefPre, ArrayRefPre) live here so a method can borrow one of
    /// these AND grab a `&mut Store` from `stores` at the same time.
    pub(crate) gc_table: ResourceTable,
    /// Guest-created wasmtime::Store<GuestStoreState> resources. Kept in
    /// their own table so `&mut Store` and `&mut ResourceTable` (either
    /// `table` or `gc_table`) can be held simultaneously — needed for
    /// typed-refs `val` conversion which resolves handles from tables and
    /// then calls `to_rooted(store)`.
    pub(crate) stores: ResourceTable,
    pub(crate) wasi: wasmtime_wasi::WasiCtx,
    pub(crate) wasi_table: ResourceTable,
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

    /// ADR-0031 §Recipient identity. Registry mapping opaque `u64`
    /// recipient-caps to the component instance that receives
    /// linker-callback dispatches. Populated by the embedder via
    /// [`Self::with_callback_recipient`]. Empty by default; guests
    /// calling `resolve-callback-recipient` on an unconfigured
    /// deployment see `None`.
    pub callback_recipients: std::collections::HashMap<u64, wasmtime::component::Instance>,
    /// ADR-0031 companion URI→cap lookup table backing the
    /// `resolve-callback-recipient` interface.
    pub callback_recipient_uris: std::collections::HashMap<String, u64>,
    /// ADR-0031 next-cap allocator. Monotonic. 0 is reserved as
    /// "no recipient"; first allocated cap is 1.
    pub next_callback_recipient_cap: u64,

    /// ADR-0031 Revision 3 §Cancellation — in-flight callback tokens
    /// keyed by callback-id. Populated when a callback dispatch
    /// begins; removed when it completes. `cancel-inflight-callback`
    /// looks up the AtomicBool and flips it; the recipient polls via
    /// its `borrow<cancel-token>` handle.
    ///
    /// Arc<AtomicBool> so the same trigger reaches both the
    /// registrar's cancel path and the recipient's poll path.
    pub in_flight_cancel_tokens: std::collections::HashMap<u64, std::sync::Arc<std::sync::atomic::AtomicBool>>,

    /// ADR-0031 Revision 4 (Path D-atomic) — callbacks registered via
    /// `define-func-with-callback-ext` opt into the caller-shaped
    /// dispatch. Set membership is looked up at dispatch time; the
    /// callback closure routes such callbacks through
    /// `handle-linker-callback-ext` with a fresh caller resource,
    /// non-members through the plain `handle-linker-callback`.
    pub callback_uses_ext: std::collections::HashSet<u64>,
    /// ADR-0031 Revision 4 — the substrate store's HostStore rep u32
    /// for each callback-id registered via
    /// `define-func-with-callback-ext`. `install-jit-func` on the
    /// caller resource uses this to reach `&mut Store<GuestStoreState>`
    /// from `HostState.stores`.
    pub callback_substrate_store_rep: std::collections::HashMap<u64, u32>,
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
            // ADR-0031 §Recipient identity. Empty registry until the
            // embedder wires recipients via
            // [`Self::with_callback_recipient`]. See
            // `docs/adr/ADR-0031-linker-host-callback.md`.
            callback_recipients: std::collections::HashMap::new(),
            callback_recipient_uris: std::collections::HashMap::new(),
            next_callback_recipient_cap: 0,
            in_flight_cancel_tokens: std::collections::HashMap::new(),
            callback_uses_ext: std::collections::HashSet::new(),
            callback_substrate_store_rep: std::collections::HashMap::new(),
        }
    }

    /// ADR-0031 Revision 3 §Cancellation — trip every in-flight
    /// cancel-token. Called from the embedder's guest-invocation
    /// teardown path (whether normal completion, error, panic, or
    /// store shutdown) so any recipient currently blocked inside
    /// `handle-linker-callback` observes the trip on its next
    /// `is-cancelled` poll and returns `err("cancelled")` promptly.
    ///
    /// Idempotent — safe to call whether or not any callbacks are
    /// in flight, and safe to call multiple times.
    ///
    /// Wired into `invoke_with_scope` via a Drop-guard so all
    /// three ADR-0031 rev 3 trip signals collapse here:
    /// - Registrar-initiated (via cancel-inflight-callback)
    /// - Store shutdown (invoke_with_scope future dropped)
    /// - Deadline expiry (body returns Err → unwind fires guard)
    ///
    /// For the "trip BEFORE wasmtime traps at epoch deadline"
    /// variant — where the recipient observes cancellation while
    /// still executing rather than after the outer wasm trap — the
    /// embedder configures `wasmtime::Store::epoch_deadline_callback`
    /// on their outer store and calls this helper from the callback
    /// body. wasmos does not force that wiring because not all
    /// embedders use epoch-based deadlines.
    pub fn trip_all_inflight_cancel_tokens(&self) {
        for flag in self.in_flight_cancel_tokens.values() {
            flag.store(true, std::sync::atomic::Ordering::Release);
        }
    }

    /// Register a callback recipient under `uri`. Returns the cap
    /// allocated to it (for the embedder's own record-keeping; guests
    /// look it up via `resolve-callback-recipient`).
    ///
    /// If the URI is already registered, this UPDATES the mapping to
    /// point at the new instance and returns the existing cap. That
    /// lets embedders replace a recipient (e.g. after a component
    /// upgrade) without invalidating outstanding registrations.
    ///
    /// See ADR-0031 (`docs/adr/ADR-0031-linker-host-callback.md`).
    #[must_use]
    pub fn with_callback_recipient(
        mut self,
        uri: impl Into<String>,
        instance: wasmtime::component::Instance,
    ) -> Self {
        let uri = uri.into();
        let cap = if let Some(existing) = self.callback_recipient_uris.get(&uri) {
            *existing
        } else {
            self.next_callback_recipient_cap =
                self.next_callback_recipient_cap.wrapping_add(1);
            let new_cap = self.next_callback_recipient_cap;
            self.callback_recipient_uris.insert(uri.clone(), new_cap);
            new_cap
        };
        self.callback_recipients.insert(cap, instance);
        self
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
