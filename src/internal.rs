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

// Re-exports of the crate-root definitions still awaiting Step 4d
// physical relocation.  Once HostState / GuestStoreState land here,
// the crate root swaps to `#[deprecated] pub use` and these two
// lines go away.
pub use crate::GuestStoreState;
pub use crate::HostState;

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
    use crate::host;
    use super::{HostData, HostState};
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

