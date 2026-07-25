//! `wasmos:host/embedder@0.1.0` — ADR-006 embedder implementation
//! (WIT-native, ADR-008 §Migration Rust-CLI lane).
//!
//! This module is the ADR-008 §Migration replacement for Task 31's
//! 1,607-LOC hand-rolled binding layer. Per ADR-006 the shape is:
//!
//! * `wasmtime::component::bindgen!` consumes the canonical shared
//!   [`wit/wasmos-host/embedder.wit`](../../../wit/wasmos-host/embedder.wit)
//!   and emits host-role bindings for the exported resources plus a
//!   linker-add trait for the imported `embedder-callbacks` interface.
//!   Historical note: an interim scaffold pointed at a runtime-guest
//!   local WIT copy while the framework-level WIT still hoisted
//!   resources to the world level; that hoist was reverted 2026-07-24
//!   (interface `embedder-api` wraps the resources again) so both this
//!   lane and the runtime-guest now consume the same file. See
//!   §"Shape reconciliation" below for the receipt.
//! * [`wasmos_start`] is the ~150-LOC native shim ADR-006 calls out —
//!   creates an engine, loads a componentized `wasmcm_runtime_guest`
//!   blob via `wasmtime::component::Component`, wires the
//!   `EmbedderCallbacks` trait onto the store, instantiates the world,
//!   and returns an [`EmbedderRuntime`] handle whose methods delegate
//!   into the generated `Embedder` type's resource methods.
//!
//! # ADR-008 status at this landing
//!
//! Task 36 landed the runtime-guest wit-bindgen guest scaffold
//! (`crates/wasmcm-runtime-guest/src/wit_bindings.rs`); Task 37 is the
//! env-mapping fix that enables `wasm-tools component new` to emit a
//! real componentized `wasmcm_runtime_guest.component.wasm`. Until
//! Task 37 lands, the componentized blob does not exist, so
//! [`wasmos_start`] returns a coded skip-friendly [`Error`] and the
//! sandwich test at `hosts/rust-cm/tests/sandwich.rs` skips.
//!
//! # Shape reconciliation — hoist reverted 2026-07-24
//!
//! An earlier draft of `wit/wasmos-host/embedder.wit` (commit `bd81b01`)
//! hoisted the two resources onto `world embedder` directly, chasing a
//! webassembly4j-bindgen output that had rendered the wrapping
//! `interface embedder-api` as a dead-weight carrier class. Both
//! `wasmtime::component::bindgen!` here (Task 39) and `wit-bindgen 0.36`
//! on the guest side (Task 36) — and independently `wit-js-bindgen` on
//! the Node lane (Task 40) — treat world-level resources as world-level
//! **imports the host implements** (e.g. wasmtime 47.0.2 emits
//! `pub trait EmbedderImports: HostHostProvider + HostRuntimeInstance {}`),
//! not exports the host consumes. Three independent codegen paths
//! converging on the same reading made the hoist untenable; it was
//! reverted 2026-07-24 and resources are back inside
//! `interface embedder-api`. This bindgen now consumes the shared WIT
//! directly.
//!
//! # Additional caveat
//! **Runtime-instance methods are guest-side stubs.** Task 36's
//! `wit_bindings.rs` wires only `host-provider.new` end-to-end;
//! `runtime-instance.instantiate` / `.call-export` / `.introspect`
//! / `.verify-world` return a coded `error::other` with a
//! `TODO(ADR-008 follow-on)` message. Even once the componentized
//! blob exists, calling those methods surfaces the guest-side stub
//! verbatim through this file's [`Error`] type.

#![allow(clippy::doc_markdown)]

use std::path::PathBuf;
use std::sync::Arc;

use wasmtime::component::{Component, HasData, Linker, ResourceAny};
use wasmtime::{AsContextMut, Engine, ExternType, Global, Instance, Memory, Module, Store, Table, Val, ValType};

// ---------------------------------------------------------------------------
// wasmtime::component::bindgen! — host-role bindings for the canonical
// wasmos:host/embedder@0.1.0 world.
//
// The generated code lives in the `bindings` module so it does not
// collide with the crate-level `bindings` module in `lib.rs` (which
// binds wasmcm:host/core-engine and friends against a different world).
// ---------------------------------------------------------------------------

/// Generated host bindings for `wasmos:host/embedder@0.1.0`.
#[allow(clippy::pedantic, missing_docs)]
pub mod bindings {
    wasmtime::component::bindgen!({
        world: "embedder",
        // The canonical shared WIT — resources live inside
        // `interface embedder-api` again after the 2026-07-24 hoist
        // revert (see the module header §"Shape reconciliation"). The
        // guest-role runtime-guest bindgen now consumes the same file.
        path: "../../wit/wasmos-host",
        // Keep the generated `Error` distinct from `wasmtime::Error` by
        // routing the import trait's fallible return through
        // `Result<T, String>` verbatim — the WIT declares the
        // callback error channel as `string`, so bindgen already emits
        // the plain shape. No additional trappable_imports config is
        // needed here.
        with: {},
    });
}

/// Generated host bindings for `wasmos:host/transport@0.1.0` — the
/// WIT-canonical shape of the 47 primitives the runtime-guest reaches
/// through `env.host_*` (Task 45).
///
/// # Why a second bindgen
///
/// `world embedder` in `embedder.wit` imports only
/// `embedder-callbacks`; transport is a sibling interface declared in
/// `transport.wit` (same package). `world transport-only` is the
/// marker world in `transport.wit` that pins the interface for
/// standalone Resolve — bindgen against it emits the transport
/// `Host` trait we need to `add_to_linker` alongside the embedder
/// bindings. Adding `import transport;` to `world embedder` would
/// have been cleaner but the ADR-008 guardrail keeps `embedder.wit`
/// stable in this round.
#[allow(clippy::pedantic, missing_docs)]
pub mod transport_bindings {
    wasmtime::component::bindgen!({
        world: "transport-only",
        path: "../../wit/wasmos-host",
        // Every transport primitive becomes fallible on the host side —
        // needed because the current Rust-lane binding cannot fulfil
        // them semantically (they take u32 pointers into the guest's
        // linear memory, which is not reachable through the CM Host
        // trait's `StoreContextMut`) and must surface a clean trap.
        // See the module header §"Transport binding — semantic ceiling".
        imports: { default: trappable },
        with: {},
    });
}

// ---------------------------------------------------------------------------
// Public API surface — mirrors Task 31's shape so downstream callers
// (`hosts/rust-cm/tests/sandwich.rs`, future embedder consumers) see
// no observable rename.
// ---------------------------------------------------------------------------

/// Coded reason for an embedder-surface failure. Mirrors
/// `enum error-code` on `world embedder`.
pub use bindings::exports::wasmos::host::embedder_api::ErrorCode;

/// Free-form-message error record. Mirrors `record error`.
pub use bindings::exports::wasmos::host::embedder_api::Error;

/// Opaque resource identity for a host-implemented WIT interface.
///
/// The runtime-guest's `host-provider` resource is a `ResourceAny` at
/// the wasmtime component boundary; this wrapper holds it and hands out
/// clones (`ResourceAny: Copy`) via [`ImportSatisfaction::new`]. The
/// underlying handle stays live for the lifetime of the owning
/// [`EmbedderRuntime`] — dropping this wrapper does not release the
/// guest slot, matching Task 31's raw-extern shape and the WIT
/// resource lifecycle deferred in ADR-008 §Deferred.
#[derive(Clone, Copy)]
pub struct HostProvider {
    resource: ResourceAny,
}

impl HostProvider {
    /// The underlying `ResourceAny` handle. Exposed for diagnostics and
    /// for callers that need to pass it into a raw wasmtime call.
    #[must_use]
    pub fn resource_any(&self) -> ResourceAny {
        self.resource
    }
}

/// One `import-satisfaction` row — pairs a WIT interface name with the
/// [`HostProvider`] that satisfies it. Borrows the provider so a single
/// provider can satisfy multiple interfaces if the caller wants.
pub struct ImportSatisfaction<'a> {
    /// Fully-qualified interface name, e.g.
    /// `"wasip2:host/primitives@0.1.0"`.
    pub interface_name: String,
    /// Provider satisfying the interface.
    pub provider: &'a HostProvider,
}

impl<'a> ImportSatisfaction<'a> {
    /// Constructor mirroring the JVM-lane record.
    #[must_use]
    pub fn new(interface_name: impl Into<String>, provider: &'a HostProvider) -> Self {
        Self {
            interface_name: interface_name.into(),
            provider,
        }
    }
}

/// Host-implemented trait routing every guest-side host call, monotonic
/// clock read, and random-byte request back through the caller.
///
/// Mirrors WIT `interface embedder-callbacks`. The `wasmos_start` shim
/// installs a bridging shim onto the wasmtime linker that dispatches
/// through the caller's `Arc<dyn EmbedderCallbacks>`.
pub trait EmbedderCallbacks: Send + Sync {
    /// Route a guest-triggered host call. See ADR-006 §host-call.
    ///
    /// # Errors
    /// Returns a message that surfaces to the caller of
    /// [`RuntimeInstance::call_export`] as
    /// [`ErrorCode::HostCallbackFailed`].
    fn host_call(
        &self,
        provider_handle: u32,
        func_idx: u32,
        args: &[u8],
    ) -> Result<Vec<u8>, String>;

    /// Monotonic nanoseconds since an unspecified epoch.
    fn now_monotonic_ns(&self) -> u64;

    /// Fill `len` bytes with cryptographic randomness. Empty vec signals
    /// unavailable — guest falls back to a deterministic seed.
    fn read_random(&self, len: u32) -> Vec<u8>;
}

// ---------------------------------------------------------------------------
// Store data + generated-import trait plumbing.
// ---------------------------------------------------------------------------

/// Per-store state carried by the wasmtime `Store<HostState>`.
///
/// # Contents
///
/// * `callbacks` — `Arc<dyn EmbedderCallbacks>` the
///   `embedder-callbacks` import trait dispatches through.
/// * `inner_engine` / `inner_store` — a **second, distinct** wasmtime
///   engine and store used to hold the core-Wasm artefacts (`Module`,
///   `Instance`, `Memory`, `Table`, `Global`, `Func`) that the
///   runtime-guest asks the host to manage via `wasmos:host/transport`.
///   Keeping them separate from the outer component-runtime store avoids
///   coupling the CM host state to core-engine handle lifetimes and
///   sidesteps wasmtime's "handles panic across stores" rule.
/// * Six handle tables — one per core-Wasm object kind — keyed by the
///   opaque `u64` handle typedefs `transport.wit` returns.
///
/// The struct is only `Send` (not `Sync`) because `Store<()>` is
/// single-owner; the outer `Store<HostState>` inherits that.
pub struct HostState {
    callbacks: Arc<dyn EmbedderCallbacks>,
    inner_engine: Engine,
    inner_store: Store<()>,
    modules: TransportTable<Module>,
    instances: TransportTable<Instance>,
    funcs: TransportTable<wasmtime::Func>,
    memories: TransportTable<Memory>,
    tables: TransportTable<Table>,
    globals: TransportTable<Global>,
}

impl HostState {
    fn new(callbacks: Arc<dyn EmbedderCallbacks>) -> Self {
        let inner_engine = Engine::default();
        let inner_store = Store::new(&inner_engine, ());
        Self {
            callbacks,
            inner_engine,
            inner_store,
            modules: TransportTable::new(),
            instances: TransportTable::new(),
            funcs: TransportTable::new(),
            memories: TransportTable::new(),
            tables: TransportTable::new(),
            globals: TransportTable::new(),
        }
    }
}

// ---------------------------------------------------------------------------
// Handle table — a `Vec<Option<T>>` freelist keyed by an opaque `u64`.
//
// `transport.wit`'s handle typedefs stay `u64` for the ADR-010 Phase 2A
// pass (WIT resources are the Phase-2 follow-up). Slot 0 is reserved as
// the null handle to match the raw-extern wire (`wasmcm_host_api`'s
// `to_raw()` / `from_raw()` treats 0 as unmapped).
// ---------------------------------------------------------------------------

/// Freelist-backed table keyed by `u64` handles. Slot 0 is the null
/// handle sentinel.
pub struct TransportTable<T> {
    slots: Vec<Option<T>>,
    free: Vec<usize>,
}

impl<T> Default for TransportTable<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> TransportTable<T> {
    /// Fresh table with slot 0 reserved.
    #[must_use]
    pub fn new() -> Self {
        Self {
            slots: vec![None],
            free: Vec::new(),
        }
    }

    /// Insert a value; returns the handle (>= 1).
    pub fn insert(&mut self, v: T) -> u64 {
        if let Some(idx) = self.free.pop() {
            self.slots[idx] = Some(v);
            idx as u64
        } else {
            let idx = self.slots.len();
            self.slots.push(Some(v));
            idx as u64
        }
    }

    /// Look up by handle. `None` on null / stale / out-of-range.
    #[must_use]
    pub fn get(&self, handle: u64) -> Option<&T> {
        if handle == 0 {
            return None;
        }
        self.slots
            .get(usize::try_from(handle).ok()?)
            .and_then(Option::as_ref)
    }

    /// Look up by handle (mutable). Same null / stale semantics as
    /// [`Self::get`].
    #[must_use]
    pub fn get_mut(&mut self, handle: u64) -> Option<&mut T> {
        if handle == 0 {
            return None;
        }
        self.slots
            .get_mut(usize::try_from(handle).ok()?)
            .and_then(Option::as_mut)
    }

    /// Remove and return the value, freeing the slot for reuse.
    pub fn remove(&mut self, handle: u64) -> Option<T> {
        if handle == 0 {
            return None;
        }
        let idx = usize::try_from(handle).ok()?;
        if idx >= self.slots.len() {
            return None;
        }
        let v = self.slots[idx].take()?;
        self.free.push(idx);
        Some(v)
    }
}

/// `HasData` marker matching the store state — wasmtime's `add_to_linker`
/// projection uses this to hand the generated import trait a `&mut
/// HostState` slice per call.
pub struct HostStateData;

impl HasData for HostStateData {
    type Data<'a> = &'a mut HostState;
}

// ---------------------------------------------------------------------------
// Transport binding — ADR-010 Phase 2B landing.
//
// Phase 1 (`dad3c5b`) wired the 7 memory-safe primitives. Phase 2A
// (`a3acaae`) reshaped the remaining 40 primitives to CM-native
// signatures (`list<u8>` / `string` in-args, `result<T, error>` returns,
// opaque `u64` handle typedefs) and retired `env_adapter.wat`. Phase 2B
// (this landing) implements real host bodies for those 40 primitives
// against the wasmtime API and closes the ADR-010 Rust lane.
//
// # Architecture
//
// The `wasmos:host/transport` primitives operate on **core-Wasm**
// artefacts (module / instance / memory / table / global / func) that
// live in an *inner* wasmtime engine + store distinct from the outer
// component-runtime store the runtime-guest itself runs in. Six
// `TransportTable`s (one per artefact kind) hand out opaque `u64`
// handles the CM wire uses to name their entries. `host-release-*`
// removes; `host-compile` / `host-instantiate` / `host-instance-export-*`
// / `host-create-host-func` mint fresh ones.
//
// # `embedder-callbacks::host-call` — the retired `wasmcm-host-call`
//
// ADR-010 Phase 2A retired `wasmcm-host-call` from `transport.wit`; its
// inverse-direction dispatch now routes through
// `embedder-callbacks.host-call` (which was already CM-native). The
// runtime-guest's `host_imports.rs::wasmcm_host_call` wrapper now
// delegates to `t::host_call` on `embedder-callbacks`. On the Rust host
// side, `impl bindings::wasmos::host::embedder_callbacks::Host for
// HostState::host_call` receives the dispatch and forwards to
// `self.callbacks.host_call(...)`.
//
// # Known Phase 2B holdouts
//
// * `host_instantiate_with_imports` reads only the `kind` and `handle_raw`
//   fields of each 32-byte row and assumes the guest packs rows in the
//   same order the module declares imports. The `mod_ptr` / `name_ptr`
//   fields point into the guest's own dispatch scratch (see
//   `crates/wasmcm-runtime-guest/src/host_engine.rs` §"Wall 8"). Under
//   CM those pointer values arrive on the host as opaque integers pointing
//   into an unreachable address space; deserialising the strings requires
//   either (a) reshaping the frame to inline the strings, or (b)
//   round-tripping the whole frame through a separate `list<u8>` per row.
//   The Phase-2C follow-up owns that reshape. Empty-imports use the fast
//   path via `host_instantiate` and works today.
// * `host_create_host_func` builds a real `wasmtime::Func` handle but the
//   callback body traps with `PHASE2C_HOST_FUNC_DISPATCH_WASMTIME_API_GAP`.
//   Routing an inner-core-instance invocation of the synthesised func back
//   through the componentized runtime-guest's core-level
//   `wasmcm_dispatch_host_func` export requires calling into a core export
//   of a component's internal core instance — a capability the
//   `wasmtime::component::Instance` public API does not expose on 47.0.2
//   (see §"wasmtime API gap for host-func dispatch back" below). The
//   Java lane (adapters/endive) reaches this export because it consumes
//   the *core* `wasmcm_runtime_guest.wasm` blob through Chicory and
//   implements the WIT imports by hand; the CM lane consumes the
//   componentized `.component.wasm` blob and hits the wasmtime ceiling.
//
// # wasmtime API gap for host-func dispatch back
//
// The wasm-tools componentization of `wasmcm_runtime_guest.wasm` keeps
// `wasmcm_dispatch_host_func` as a core export of the internal `$main`
// core module (verified via `wasm-tools print
// dist/wasmcm_runtime_guest.component.wasm | grep wasmcm_dispatch_host_func`),
// but the outer component does NOT lift it to the WIT world level
// (the `wasmos:host/embedder` world exports only `embedder-api`). The
// current wasmtime `component::Instance` public API surface
// (`get_func` / `get_module` / `get_resource` / `get_export`) reaches
// only exports declared at the component level; there is no
// `get_core_export(&mut store, "wasmcm_dispatch_host_func")` sibling on
// `wasmtime::component::Instance` in 47.0.2. The internal
// `ComponentInstance::instances[]` vector holds the core instances but
// is not accessible from any public path.
//
// # Task 53 workaround investigation — Approaches A/B/C/D, all fail
//
// Landed 2026-07-25. Attempted every non-upstream workaround the ADR-006
// author identified. Each one hit a specific wasmtime API wall verified
// against `wasmtime-47.0.2/src/runtime/component/{instance,linker,
// component,store}.rs` in the local cargo registry cache. Findings:
//
// - **Approach A — Store-shared Instance handle.** Stash the outer
//   `wasmtime::component::Instance` in `HostState`, look it up from the
//   `host_create_host_func` callback, reach `wasmcm_dispatch_host_func`
//   via wasmtime's public API. **Blocked.** The full public surface of
//   `wasmtime::component::Instance` on 47.0.2 (verified line-by-line in
//   `instance.rs:39-359`) is: `get_func`, `get_typed_func`,
//   `get_module`, `get_resource`, `get_export`, `get_export_index`,
//   `instance_pre`. None reach the internal core instances that carry
//   `wasmcm_dispatch_host_func`. `get_module` returns the compiled
//   `wasmtime::Module` (pre-instantiation artefact), not a live core
//   `wasmtime::Instance`. Re-instantiating it would give a fresh empty
//   state, not the guest's live registry. The
//   `Instance::runtime_instance()` method that could bridge the gap is
//   `pub(crate)` (`instance.rs:569`). The nested-instance `get_func`
//   docstring example (`instance.rs:111-146`) confirms nested lookups
//   only work for CM-lifted funcs — core exports of a `(core instance)`
//   are unreachable through the CM lookup API.
// - **Approach B — Hybrid: component-API instantiation + core-Linker
//   import binding.** Bind the `wasmos:host/transport@0.1.0` interface
//   on the component linker in a way that gives the callback body
//   `Caller<'_, HostState>` access. **Blocked.**
//   `wasmtime::component::LinkerInstance::func_wrap` (`linker.rs:473`)
//   passes `StoreContextMut<T>` — the store data channel only. No
//   `Caller` and therefore no way to reach a caller instance's memory
//   or exports. `LinkerInstance::module(name, module)` (`linker.rs:774`)
//   accepts a whole core `Module` as an import, but a component that
//   imports a module still can't route calls through arbitrary
//   host-created funcs at the callback body layer.
// - **Approach C — Extract-and-reinstantiate the underlying core
//   module.** Skip componentization entirely on the `hosts/rust-cm`
//   lane: load the raw `wasmcm_runtime_guest.wasm` (NOT the
//   componentized `.component.wasm`), bind imports at core-Wasm level
//   via `wasmtime::Linker::func_wrap("wasmos:host/transport@0.1.0",
//   …)`, instantiate as a plain `wasmtime::Instance`, reach every
//   export (`wasmcm_alloc`, `wasmcm_register_host_provider`,
//   `wasmcm_instantiate_with_imports_v2`, `wasmcm_call_export_v2`,
//   `wasmcm_dispatch_host_func`) via the core instance's `get_export`.
//   **Technically works** — this is exactly the JVM lane's approach
//   (`adapters/endive/src/main/java/run/tegmentum/wasmcm/endive/
//   WasmcmRuntimeGuestLoader.java`, Task 50 commit `b93b7c1`, ~2000
//   LOC) ported to Rust. `hosts/rust/src/primitives.rs` (Task 52)
//   demonstrates the shape of the primitive bindings; extending it to
//   the full sandwich flow (host-provider registration, componentized
//   instantiation via `wasmcm_instantiate_with_imports_v2`, callback
//   trampolines through `wasmcm_dispatch_host_func`) is an estimated
//   ~350 LOC on top. **Not landed** on this lane because it abandons
//   the entire "consume via `wasmtime::component::Instance`" narrative
//   this crate exists to embody — the CM-API round-trip is what the
//   ADR-006 §Rust-CLI lane pilots. Doing Approach C here reduces
//   `hosts/rust-cm` to a duplicate of `hosts/rust` with a CM label on
//   the tin but no CM API usage. When the sandwich needs to run
//   end-to-end from Rust with strong assertions, it should extend
//   `hosts/rust/` (which already speaks core-Wasm to
//   `wasmcm_runtime_guest.wasm`) instead of contorting this lane.
// - **Approach D — wasmtime unstable/nightly APIs.** The only
//   feature-gated component API on 47.0.2 is `component-model-async`
//   (see `linker.rs:1,14,577,742,838` and companions) — async host
//   function shapes only. Nothing exposes core exports of internal
//   core instances. No `#[cfg(feature = "unstable")]` sibling on any
//   `Instance::get_*` method.
//
// **Upstream feature request (verbatim signature).** Landing the strong
// sandwich arms on this lane needs, at minimum, one of:
//
//   1. **wasmtime — recommended.** Add
//      `impl wasmtime::component::Instance { pub fn
//      get_core_export(&self, store: impl AsContextMut,
//      instance_index: usize, name: &str) -> Option<wasmtime::Extern>
//      }` (or a `#[cfg(feature = "component-model-unstable-core-exports")]`
//      gated equivalent). The implementation exists — see
//      `pub(crate) fn lookup_vmexport` in `instance.rs:616` — just no
//      public bridge. This closes A cleanly.
//   2. **WIT.** Add a `dispatch-host-func` operation on
//      `embedder-api::runtime-instance` and lift the guest's
//      `wasmcm_dispatch_host_func` through it. Touches
//      `wit/wasmos-host/embedder.wit` (out of Task 53 scope per
//      guardrail).
//   3. **Componentization tooling.** Teach `wasm-tools component new`
//      (or a wit-bindgen escape hatch) to lift named raw core exports
//      into the CM-level export list even without a WIT declaration.
//
// Until any of those lands, the callback body traps with a clear marker
// (`PHASE2C_HOST_FUNC_DISPATCH_WASMTIME_API_GAP`, preserved for the
// sandwich receipt matcher). Legacy tag `PHASE2B_HOST_FUNC_DISPATCH_STUB`
// stays as a substring for backwards-compat with older matchers.

/// Bitmask advertised by [`WasmosHostTransport::host_engine_capabilities`].
///
/// Layout matches `wasmcm_host_api::capabilities::EngineCapabilities`:
///
/// | bit | proposal            | wasmtime? |
/// |----:|---------------------|-----------|
/// |   0 | multi-value         | yes       |
/// |   1 | reference-types     | yes       |
/// |   2 | bulk-memory         | yes       |
/// |   3 | multi-memory        | yes       |
/// |   4 | memory64            | no        |
/// |   5 | function-references | no        |
/// |   6 | gc                  | no        |
/// |   7 | exceptions          | no        |
/// |   8 | threads             | no        |
/// |   9 | simd                | yes       |
/// |  10 | tail-call           | yes       |
///
/// The conservative "no" rows reflect which proposals this host has
/// verified end-to-end with the componentized runtime-guest — not the
/// full wasmtime feature matrix. Widening these bits requires proving
/// the guest's dispatcher-frame codec handles the new value shape.
pub const HOST_ENGINE_CAPABILITY_BITS: u64 = (1 << 0) // multi-value
    | (1 << 1) // reference-types
    | (1 << 2) // bulk-memory
    | (1 << 3) // multi-memory
    | (1 << 9) // simd
    | (1 << 10); // tail-call

// ---------------------------------------------------------------------------
// Wire-encoding helpers.
//
// The `list<u8>`-returning primitives on `transport.wit` carry the
// same byte layouts the raw-extern lane defined; matching them keeps
// the runtime-guest's decoders unchanged. Layouts pinned to
// `crates/wasmcm-runtime-guest/src/host_engine.rs`:
//
//   * `host_memory_type_of` (24 bytes):
//     `u64 min | u64 max | u8 has_max | u8 shared | u8 is64 | 5 pad`
//   * `host_table_type_of` (12 bytes):
//     `u8 element | u8 has_max | 2 pad | u32 min | u32 max`
//   * `host_global_type_of` (u64 scalar): low u8 = element, byte 1 = mutable.
//   * `host_global_get` / `host_table_get` value-frame entry (24 bytes):
//     `u32 tag | u32 pad | u64 lo | u64 hi`
//   * `host_call` args/results frame:
//     `u32 count | { u32 tag, u32 pad, u64 lo, u64 hi } * count`
//   * `host_module_import_at`:
//     16-byte header + module_bytes + name_bytes + payload_bytes
//   * `host_module_export_at`:
//     12-byte header + name_bytes + payload_bytes
//   * `host_func_type_of`:
//     `u32 params_len | u32 results_len | u8[params_len] | u8[results_len]`
//
// Wall 9 valtype tag numbering:
//   HOST_VT_I32=0, I64=1, F32=2, F64=3, V128=4, FUNCREF=5, EXTERNREF=6.
// Wall 9 externkind numbering:
//   HOST_ETK_FUNC=1, MEMORY=2, TABLE=3, GLOBAL=4.
// ---------------------------------------------------------------------------

/// Value-frame value-type tags — mirror
/// `wasmcm_runtime_guest::host_imports::HOST_VT_*`.
const VT_I32: u32 = 0;
const VT_I64: u32 = 1;
const VT_F32: u32 = 2;
const VT_F64: u32 = 3;
const VT_V128: u32 = 4;
const VT_FUNCREF: u32 = 5;
const VT_EXTERNREF: u32 = 6;

/// Extern-type kind tags — mirror
/// `wasmcm_runtime_guest::host_imports::HOST_ETK_*`.
const ETK_FUNC: u32 = 1;
const ETK_MEMORY: u32 = 2;
const ETK_TABLE: u32 = 3;
const ETK_GLOBAL: u32 = 4;

/// Error-tag numbering — mirror `HOST_ERR_*` on `wasmcm_host_api::Error`.
const HOST_ERR_INVALID: u32 = 2;
const HOST_ERR_UNLINKABLE: u32 = 3;
const HOST_ERR_UNINSTANTIABLE: u32 = 4;
const HOST_ERR_COMPILE: u32 = 5;
const HOST_ERR_TRAP: u32 = 6;
const HOST_ERR_UNSUPPORTED: u32 = 7;
const HOST_ERR_INVALID_HANDLE: u32 = 8;
const HOST_ERR_IO: u32 = 9;

/// `HOST_TRAP_OTHER` — the raw wire's catch-all trap sub-tag.
const HOST_TRAP_OTHER: u32 = 11;

/// Size in bytes of one row in the `host-instantiate-with-imports`
/// frame — matches the layout `HostEngineWasm::instantiate` writes:
/// `u32 mod_ptr | u32 mod_len | u32 name_ptr | u32 name_len | u32 kind
/// | u32 pad | u64 handle_raw`.
const IMPORTS_FRAME_ROW_LEN: usize = 32;

fn err(tag: u32, message: impl Into<String>) -> transport_bindings::wasmos::host::transport::Error {
    transport_bindings::wasmos::host::transport::Error {
        tag,
        message: message.into(),
        trap_subtag: 0,
    }
}

fn trap_err(
    message: impl Into<String>,
) -> transport_bindings::wasmos::host::transport::Error {
    transport_bindings::wasmos::host::transport::Error {
        tag: HOST_ERR_TRAP,
        message: message.into(),
        trap_subtag: HOST_TRAP_OTHER,
    }
}

fn invalid_handle() -> transport_bindings::wasmos::host::transport::Error {
    err(HOST_ERR_INVALID_HANDLE, "unknown or stale transport handle")
}

fn valtype_tag(vt: &ValType) -> u32 {
    match vt {
        ValType::I32 => VT_I32,
        ValType::I64 => VT_I64,
        ValType::F32 => VT_F32,
        ValType::F64 => VT_F64,
        ValType::V128 => VT_V128,
        ValType::Ref(r) => {
            if r.heap_type().is_extern() {
                VT_EXTERNREF
            } else {
                VT_FUNCREF
            }
        }
    }
}

/// Inverse of [`valtype_tag`].
fn decode_valtype(tag: u32) -> Result<ValType, transport_bindings::wasmos::host::transport::Error> {
    match tag {
        VT_I32 => Ok(ValType::I32),
        VT_I64 => Ok(ValType::I64),
        VT_F32 => Ok(ValType::F32),
        VT_F64 => Ok(ValType::F64),
        VT_V128 => Ok(ValType::V128),
        VT_FUNCREF => Ok(ValType::FUNCREF),
        VT_EXTERNREF => Ok(ValType::EXTERNREF),
        _ => Err(err(HOST_ERR_INVALID, format!("unknown valtype tag {tag}"))),
    }
}

#[allow(clippy::match_wildcard_for_single_variants)]
fn extern_kind_tag(ty: &ExternType) -> u32 {
    match ty {
        ExternType::Func(_) => ETK_FUNC,
        ExternType::Memory(_) => ETK_MEMORY,
        ExternType::Table(_) => ETK_TABLE,
        ExternType::Global(_) => ETK_GLOBAL,
        // wasmtime 47's `Tag` (exceptions proposal) plus any future
        // variants aren't part of the runtime-guest wire. Emit 0 as a
        // sentinel the runtime-guest decoder rejects.
        _ => 0,
    }
}

/// Encode the kind-specific payload for `host_module_import_at` /
/// `host_module_export_at`. Symmetric with
/// `wasmcm_runtime_guest::host_engine::decode_extern_type`.
#[allow(clippy::match_wildcard_for_single_variants)]
fn encode_extern_payload(ty: &ExternType) -> Vec<u8> {
    let mut buf = Vec::new();
    match ty {
        ExternType::Func(ft) => {
            let params: Vec<ValType> = ft.params().collect();
            let results: Vec<ValType> = ft.results().collect();
            buf.extend_from_slice(&u32::try_from(params.len()).unwrap_or(0).to_le_bytes());
            buf.extend_from_slice(&u32::try_from(results.len()).unwrap_or(0).to_le_bytes());
            for p in &params {
                buf.push(u8::try_from(valtype_tag(p)).unwrap_or(0));
            }
            for r in &results {
                buf.push(u8::try_from(valtype_tag(r)).unwrap_or(0));
            }
        }
        ExternType::Memory(mt) => {
            buf.extend_from_slice(&mt.minimum().to_le_bytes());
            buf.extend_from_slice(&mt.maximum().unwrap_or(0).to_le_bytes());
            buf.push(u8::from(mt.maximum().is_some()));
            buf.push(u8::from(mt.is_shared()));
            buf.push(u8::from(mt.is_64()));
        }
        ExternType::Table(tt) => {
            let elem_tag = valtype_tag(&tt.element().clone().into());
            buf.push(u8::try_from(elem_tag).unwrap_or(0));
            buf.push(u8::from(tt.maximum().is_some()));
            #[allow(clippy::cast_possible_truncation)]
            buf.extend_from_slice(&(tt.minimum() as u32).to_le_bytes());
            #[allow(clippy::cast_possible_truncation)]
            buf.extend_from_slice(&(tt.maximum().unwrap_or(0) as u32).to_le_bytes());
        }
        ExternType::Global(gt) => {
            buf.push(u8::try_from(valtype_tag(gt.content())).unwrap_or(0));
            buf.push(u8::from(matches!(gt.mutability(), wasmtime::Mutability::Var)));
        }
        // wasmtime 47's exceptions-proposal `Tag` variant — not on the
        // runtime-guest wire. Emit an empty payload; the decoder rejects
        // unknown kinds anyway.
        _ => {}
    }
    buf
}

/// One entry in the args / results value frame (24 bytes: tag+pad+lo+hi).
fn encode_val(tag: u32, lo: u64, hi: u64) -> [u8; 24] {
    let mut buf = [0u8; 24];
    buf[0..4].copy_from_slice(&tag.to_le_bytes());
    // bytes 4..8 = pad
    buf[8..16].copy_from_slice(&lo.to_le_bytes());
    buf[16..24].copy_from_slice(&hi.to_le_bytes());
    buf
}

/// Decode one value-frame entry into a wasmtime `Val`.
fn decode_val(tag: u32, lo: u64, _hi: u64) -> Result<Val, transport_bindings::wasmos::host::transport::Error> {
    match tag {
        VT_I32 => {
            #[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
            Ok(Val::I32(lo as u32 as i32))
        }
        #[allow(clippy::cast_possible_wrap)]
        VT_I64 => Ok(Val::I64(lo as i64)),
        VT_F32 => {
            #[allow(clippy::cast_possible_truncation)]
            Ok(Val::F32((lo & 0xffff_ffff) as u32))
        }
        VT_F64 => Ok(Val::F64(lo)),
        _ => Err(err(
            HOST_ERR_UNSUPPORTED,
            format!("value-frame tag {tag} is not currently supported (V128/ref-types)"),
        )),
    }
}

/// Encode a wasmtime `Val` as one value-frame entry.
fn encode_wasm_val(v: &Val) -> [u8; 24] {
    match v {
        #[allow(clippy::cast_sign_loss)]
        Val::I32(x) => encode_val(VT_I32, u64::from(*x as u32), 0),
        #[allow(clippy::cast_sign_loss)]
        Val::I64(x) => encode_val(VT_I64, *x as u64, 0),
        Val::F32(bits) => encode_val(VT_F32, u64::from(*bits), 0),
        Val::F64(bits) => encode_val(VT_F64, *bits, 0),
        Val::V128(v) => {
            let raw: u128 = (*v).into();
            #[allow(clippy::cast_possible_truncation)]
            let lo = raw as u64;
            #[allow(clippy::cast_possible_truncation)]
            let hi = (raw >> 64) as u64;
            encode_val(VT_V128, lo, hi)
        }
        // Ref types collapse to a null-value entry keyed on their tag.
        Val::FuncRef(_) => encode_val(VT_FUNCREF, 0, 0),
        Val::ExternRef(_) => encode_val(VT_EXTERNREF, 0, 0),
        _ => encode_val(VT_I32, 0, 0),
    }
}

impl transport_bindings::wasmos::host::transport::Host for HostState {
    fn host_engine_capabilities(&mut self) -> wasmtime::Result<u64> {
        // ADR-010 Phase 1: fixed bitmask advertising the proposals this
        // host has verified end-to-end. See HOST_ENGINE_CAPABILITY_BITS
        // for the field-by-field breakdown.
        Ok(HOST_ENGINE_CAPABILITY_BITS)
    }

    fn host_compile(
        &mut self,
        bytes: Vec<u8>,
    ) -> wasmtime::Result<
        Result<
            transport_bindings::wasmos::host::transport::ModuleHandle,
            transport_bindings::wasmos::host::transport::Error,
        >,
    > {
        match Module::new(&self.inner_engine, &bytes) {
            Ok(module) => Ok(Ok(self.modules.insert(module))),
            Err(e) => Ok(Err(err(HOST_ERR_COMPILE, format!("{e:#}")))),
        }
    }

    fn host_instantiate(
        &mut self,
        module_handle: transport_bindings::wasmos::host::transport::ModuleHandle,
    ) -> wasmtime::Result<
        Result<
            transport_bindings::wasmos::host::transport::InstanceHandle,
            transport_bindings::wasmos::host::transport::Error,
        >,
    > {
        let Some(module) = self.modules.get(module_handle).cloned() else {
            return Ok(Err(invalid_handle()));
        };
        match Instance::new(self.inner_store.as_context_mut(), &module, &[]) {
            Ok(instance) => Ok(Ok(self.instances.insert(instance))),
            Err(e) => Ok(Err(err(HOST_ERR_UNINSTANTIABLE, format!("{e:#}")))),
        }
    }

    fn host_instantiate_with_imports(
        &mut self,
        module_handle: transport_bindings::wasmos::host::transport::ModuleHandle,
        imports_frame: Vec<u8>,
    ) -> wasmtime::Result<
        Result<
            transport_bindings::wasmos::host::transport::InstanceHandle,
            transport_bindings::wasmos::host::transport::Error,
        >,
    > {
        // Fast path: empty imports frame → same as `host_instantiate`.
        let count = if imports_frame.len() >= 4 {
            u32::from_le_bytes([
                imports_frame[0],
                imports_frame[1],
                imports_frame[2],
                imports_frame[3],
            ]) as usize
        } else {
            0
        };
        if count == 0 {
            return self.host_instantiate(module_handle);
        }

        // Phase 2B best-effort: the guest-side wire packs each row as
        //   `u32 mod_ptr | u32 mod_len | u32 name_ptr | u32 name_len |
        //    u32 kind | u32 pad | u64 handle_raw`  (32 bytes)
        // The `mod_ptr` / `name_ptr` values are guest-scratch addresses
        // the host cannot dereference. We read only the `kind` and
        // `handle_raw` fields and assume the guest packs rows in the
        // same order the module declares imports (which is how the
        // in-tree `Runtime::instantiate_with_imports` builds the vec).
        // A Phase-2C wire reshape will make this robust; today it's the
        // best we can do without cross-memory access.
        let expected = 4 + IMPORTS_FRAME_ROW_LEN * count;
        if imports_frame.len() < expected {
            return Ok(Err(err(
                HOST_ERR_INVALID,
                format!(
                    "imports frame short: expected {} bytes, got {}",
                    expected,
                    imports_frame.len()
                ),
            )));
        }
        let Some(module) = self.modules.get(module_handle).cloned() else {
            return Ok(Err(invalid_handle()));
        };
        let declared: Vec<_> = module.imports().collect();
        if declared.len() != count {
            return Ok(Err(err(
                HOST_ERR_UNLINKABLE,
                format!(
                    "imports count mismatch: module declares {} imports, guest supplied {}",
                    declared.len(),
                    count
                ),
            )));
        }
        let mut externs: Vec<wasmtime::Extern> = Vec::with_capacity(count);
        for i in 0..count {
            let base = 4 + i * IMPORTS_FRAME_ROW_LEN;
            let kind = u32::from_le_bytes([
                imports_frame[base + 16],
                imports_frame[base + 17],
                imports_frame[base + 18],
                imports_frame[base + 19],
            ]);
            let handle_raw = u64::from_le_bytes([
                imports_frame[base + 24],
                imports_frame[base + 25],
                imports_frame[base + 26],
                imports_frame[base + 27],
                imports_frame[base + 28],
                imports_frame[base + 29],
                imports_frame[base + 30],
                imports_frame[base + 31],
            ]);
            // Kinds: HOST_EBK_CORE_FUNC=1, MEMORY=2, TABLE=3, GLOBAL=4.
            let ext = match kind {
                1 => match self.funcs.get(handle_raw).copied() {
                    Some(f) => wasmtime::Extern::Func(f),
                    None => return Ok(Err(invalid_handle())),
                },
                2 => match self.memories.get(handle_raw).copied() {
                    Some(m) => wasmtime::Extern::Memory(m),
                    None => return Ok(Err(invalid_handle())),
                },
                3 => match self.tables.get(handle_raw).copied() {
                    Some(t) => wasmtime::Extern::Table(t),
                    None => return Ok(Err(invalid_handle())),
                },
                4 => match self.globals.get(handle_raw).copied() {
                    Some(g) => wasmtime::Extern::Global(g),
                    None => return Ok(Err(invalid_handle())),
                },
                _ => {
                    return Ok(Err(err(
                        HOST_ERR_UNLINKABLE,
                        format!("import row {i}: unknown extern-binding kind {kind}"),
                    )))
                }
            };
            externs.push(ext);
        }
        match Instance::new(self.inner_store.as_context_mut(), &module, &externs) {
            Ok(instance) => Ok(Ok(self.instances.insert(instance))),
            Err(e) => Ok(Err(err(HOST_ERR_UNINSTANTIABLE, format!("{e:#}")))),
        }
    }

    fn host_instance_export_func(
        &mut self,
        instance_handle: transport_bindings::wasmos::host::transport::InstanceHandle,
        name: String,
    ) -> wasmtime::Result<
        Result<
            transport_bindings::wasmos::host::transport::FuncHandle,
            transport_bindings::wasmos::host::transport::Error,
        >,
    > {
        let Some(instance) = self.instances.get(instance_handle).copied() else {
            return Ok(Err(invalid_handle()));
        };
        match instance.get_func(self.inner_store.as_context_mut(), &name) {
            Some(f) => Ok(Ok(self.funcs.insert(f))),
            None => Ok(Ok(0)),
        }
    }

    fn host_instance_export_memory(
        &mut self,
        instance_handle: transport_bindings::wasmos::host::transport::InstanceHandle,
        name: String,
    ) -> wasmtime::Result<
        Result<
            transport_bindings::wasmos::host::transport::MemoryHandle,
            transport_bindings::wasmos::host::transport::Error,
        >,
    > {
        let Some(instance) = self.instances.get(instance_handle).copied() else {
            return Ok(Err(invalid_handle()));
        };
        match instance.get_memory(self.inner_store.as_context_mut(), &name) {
            Some(m) => Ok(Ok(self.memories.insert(m))),
            None => Ok(Ok(0)),
        }
    }

    fn host_instance_export_table(
        &mut self,
        instance_handle: transport_bindings::wasmos::host::transport::InstanceHandle,
        name: String,
    ) -> wasmtime::Result<
        Result<
            transport_bindings::wasmos::host::transport::TableHandle,
            transport_bindings::wasmos::host::transport::Error,
        >,
    > {
        let Some(instance) = self.instances.get(instance_handle).copied() else {
            return Ok(Err(invalid_handle()));
        };
        match instance.get_table(self.inner_store.as_context_mut(), &name) {
            Some(t) => Ok(Ok(self.tables.insert(t))),
            None => Ok(Ok(0)),
        }
    }

    fn host_instance_export_global(
        &mut self,
        instance_handle: transport_bindings::wasmos::host::transport::InstanceHandle,
        name: String,
    ) -> wasmtime::Result<
        Result<
            transport_bindings::wasmos::host::transport::GlobalHandle,
            transport_bindings::wasmos::host::transport::Error,
        >,
    > {
        let Some(instance) = self.instances.get(instance_handle).copied() else {
            return Ok(Err(invalid_handle()));
        };
        match instance.get_global(self.inner_store.as_context_mut(), &name) {
            Some(g) => Ok(Ok(self.globals.insert(g))),
            None => Ok(Ok(0)),
        }
    }

    fn host_func_type_of(
        &mut self,
        func_handle: transport_bindings::wasmos::host::transport::FuncHandle,
    ) -> wasmtime::Result<Vec<u8>> {
        let Some(func) = self.funcs.get(func_handle).copied() else {
            return Ok(Vec::new());
        };
        let ty = func.ty(&self.inner_store);
        let params: Vec<ValType> = ty.params().collect();
        let results: Vec<ValType> = ty.results().collect();
        let mut buf = Vec::with_capacity(8 + params.len() + results.len());
        buf.extend_from_slice(&u32::try_from(params.len()).unwrap_or(0).to_le_bytes());
        buf.extend_from_slice(&u32::try_from(results.len()).unwrap_or(0).to_le_bytes());
        for p in &params {
            buf.push(u8::try_from(valtype_tag(p)).unwrap_or(0));
        }
        for r in &results {
            buf.push(u8::try_from(valtype_tag(r)).unwrap_or(0));
        }
        Ok(buf)
    }

    fn host_func_type_size(
        &mut self,
        func_handle: transport_bindings::wasmos::host::transport::FuncHandle,
    ) -> wasmtime::Result<u32> {
        let Some(func) = self.funcs.get(func_handle).copied() else {
            return Ok(0);
        };
        let ty = func.ty(&self.inner_store);
        let params = ty.params().count();
        let results = ty.results().count();
        Ok(u32::try_from(8 + params + results).unwrap_or(0))
    }

    fn host_call(
        &mut self,
        func_handle: transport_bindings::wasmos::host::transport::FuncHandle,
        args_frame: Vec<u8>,
    ) -> wasmtime::Result<Result<Vec<u8>, transport_bindings::wasmos::host::transport::Error>> {
        let Some(func) = self.funcs.get(func_handle).copied() else {
            return Ok(Err(invalid_handle()));
        };
        let ty = func.ty(&self.inner_store);
        let n_results = ty.results().count();

        // Decode args frame: `u32 count | { tag pad lo hi } * count`.
        let mut args: Vec<Val> = Vec::new();
        if !args_frame.is_empty() {
            if args_frame.len() < 4 {
                return Ok(Err(err(HOST_ERR_INVALID, "args frame < 4 bytes")));
            }
            let count = u32::from_le_bytes([
                args_frame[0],
                args_frame[1],
                args_frame[2],
                args_frame[3],
            ]) as usize;
            let expected = 4 + count * 24;
            if args_frame.len() < expected {
                return Ok(Err(err(
                    HOST_ERR_INVALID,
                    format!(
                        "args frame short: expected {} bytes, got {}",
                        expected,
                        args_frame.len()
                    ),
                )));
            }
            args.reserve(count);
            for i in 0..count {
                let base = 4 + i * 24;
                let tag = u32::from_le_bytes([
                    args_frame[base],
                    args_frame[base + 1],
                    args_frame[base + 2],
                    args_frame[base + 3],
                ]);
                let lo = u64::from_le_bytes([
                    args_frame[base + 8],
                    args_frame[base + 9],
                    args_frame[base + 10],
                    args_frame[base + 11],
                    args_frame[base + 12],
                    args_frame[base + 13],
                    args_frame[base + 14],
                    args_frame[base + 15],
                ]);
                let hi = u64::from_le_bytes([
                    args_frame[base + 16],
                    args_frame[base + 17],
                    args_frame[base + 18],
                    args_frame[base + 19],
                    args_frame[base + 20],
                    args_frame[base + 21],
                    args_frame[base + 22],
                    args_frame[base + 23],
                ]);
                match decode_val(tag, lo, hi) {
                    Ok(v) => args.push(v),
                    Err(e) => return Ok(Err(e)),
                }
            }
        }

        let mut results: Vec<Val> = ty
            .results()
            .map(|t| match t {
                ValType::I64 => Val::I64(0),
                ValType::F32 => Val::F32(0),
                ValType::F64 => Val::F64(0),
                ValType::V128 => Val::V128(0u128.into()),
                _ => Val::I32(0),
            })
            .collect();
        if let Err(e) = func.call(self.inner_store.as_context_mut(), &args, &mut results) {
            return Ok(Err(trap_err(format!("wasmtime call failed: {e:#}"))));
        }
        let mut buf = Vec::with_capacity(4 + n_results * 24);
        buf.extend_from_slice(&u32::try_from(n_results).unwrap_or(0).to_le_bytes());
        for v in &results {
            buf.extend_from_slice(&encode_wasm_val(v));
        }
        Ok(Ok(buf))
    }

    fn host_create_host_func(
        &mut self,
        callback_id: u64,
        ty: Vec<u8>,
    ) -> wasmtime::Result<
        Result<
            transport_bindings::wasmos::host::transport::FuncHandle,
            transport_bindings::wasmos::host::transport::Error,
        >,
    > {
        // Decode the type blob (host_func_type_of layout):
        //   u32 params_len | u32 results_len | u8[params_len] | u8[results_len]
        if ty.len() < 8 {
            return Ok(Err(err(HOST_ERR_INVALID, "ty blob < 8 bytes")));
        }
        let params_len = u32::from_le_bytes([ty[0], ty[1], ty[2], ty[3]]) as usize;
        let results_len = u32::from_le_bytes([ty[4], ty[5], ty[6], ty[7]]) as usize;
        let expected = 8 + params_len + results_len;
        if ty.len() < expected {
            return Ok(Err(err(HOST_ERR_INVALID, "ty blob short")));
        }
        let mut params = Vec::with_capacity(params_len);
        for i in 0..params_len {
            match decode_valtype(u32::from(ty[8 + i])) {
                Ok(v) => params.push(v),
                Err(e) => return Ok(Err(e)),
            }
        }
        let mut results = Vec::with_capacity(results_len);
        for i in 0..results_len {
            match decode_valtype(u32::from(ty[8 + params_len + i])) {
                Ok(v) => results.push(v),
                Err(e) => return Ok(Err(e)),
            }
        }
        let func_ty = wasmtime::FuncType::new(&self.inner_engine, params, results);

        // Phase 2B: the wasmtime::Func mints successfully so the guest
        // can build its imports frame. The callback body then needs to
        // route back through the componentized runtime-guest's core-level
        // `wasmcm_dispatch_host_func` export — but wasmtime 47.0.2's
        // `component::Instance` public API does not expose core exports
        // of an internal core instance (see the module header §"wasmtime
        // API gap for host-func dispatch back" and §"Task 53 workaround
        // investigation" for the exhaustive A/B/C/D probe against
        // wasmtime's public surface). The callback traps with a marker
        // sentinel the sandwich test greps for.
        //
        // The callback captures `cb_id` for the trap-message receipt;
        // when wasmtime grows a `get_core_export`-style API this closure
        // is where the real dispatch goes: pack `_args` into a value
        // frame, alloc guest-scratch buffers via the guest's `wasmcm_alloc`
        // core export, call `wasmcm_dispatch_host_func(cb_id, args_ptr,
        // args_len, out_ptr_slot, out_len_slot, err_ptr)`, decode the
        // returned frame back into `_results`, `wasmcm_free` the scratch.
        // Pattern parity: adapters/endive/…/WasmcmRuntimeGuestLoader.java
        // §buildHostFuncTrampoline (Task 50 landing).
        let cb_id = callback_id;
        let func = wasmtime::Func::new(
            self.inner_store.as_context_mut(),
            func_ty,
            move |_caller, _args, _results| {
                Err(wasmtime::Error::msg(format!(
                    "TASK53_UPSTREAM_BLOCKED PHASE2C_HOST_FUNC_DISPATCH_WASMTIME_API_GAP \
                     callback_id={cb_id}: the componentized runtime-guest exports \
                     wasmcm_dispatch_host_func from its internal core module but \
                     wasmtime::component::Instance (47.0.2) exposes no public API to \
                     reach core exports of an internal core instance. Task 53 \
                     verified A (Store-shared Instance handle), B (hybrid \
                     Linker binding), C (raw-core reinstantiation), D (unstable \
                     APIs) against wasmtime 47.0.2's public surface: A/B/D are \
                     genuine walls; C works but requires abandoning the CM API \
                     narrative this crate embodies (~350 LOC rewrite mirroring \
                     the JVM lane, deferred). Legacy tag \
                     PHASE2B_HOST_FUNC_DISPATCH_STUB preserved verbatim for the \
                     sandwich receipt matcher. See hosts/rust-cm/src/embedder.rs \
                     §\"wasmtime API gap for host-func dispatch back\" for the \
                     upstream feature request (proposed \
                     wasmtime::component::Instance::get_core_export signature)."
                )))
            },
        );
        Ok(Ok(self.funcs.insert(func)))
    }

    fn host_memory_type_of(
        &mut self,
        memory_handle: transport_bindings::wasmos::host::transport::MemoryHandle,
    ) -> wasmtime::Result<Vec<u8>> {
        let Some(memory) = self.memories.get(memory_handle).copied() else {
            return Ok(Vec::new());
        };
        let ty = memory.ty(&self.inner_store);
        let mut buf = vec![0u8; 24];
        buf[0..8].copy_from_slice(&ty.minimum().to_le_bytes());
        buf[8..16].copy_from_slice(&ty.maximum().unwrap_or(0).to_le_bytes());
        buf[16] = u8::from(ty.maximum().is_some());
        buf[17] = u8::from(ty.is_shared());
        buf[18] = u8::from(ty.is_64());
        Ok(buf)
    }

    fn host_memory_size_pages(
        &mut self,
        memory_handle: transport_bindings::wasmos::host::transport::MemoryHandle,
    ) -> wasmtime::Result<u64> {
        let Some(memory) = self.memories.get(memory_handle).copied() else {
            return Ok(0);
        };
        Ok(memory.size(&self.inner_store))
    }

    fn host_memory_grow(
        &mut self,
        memory_handle: transport_bindings::wasmos::host::transport::MemoryHandle,
        delta_pages: u64,
    ) -> wasmtime::Result<Result<u64, transport_bindings::wasmos::host::transport::Error>> {
        let Some(memory) = self.memories.get(memory_handle).copied() else {
            return Ok(Err(invalid_handle()));
        };
        match memory.grow(self.inner_store.as_context_mut(), delta_pages) {
            Ok(before) => Ok(Ok(before)),
            Err(e) => Ok(Err(err(HOST_ERR_IO, format!("memory.grow: {e:#}")))),
        }
    }

    fn host_memory_read(
        &mut self,
        memory_handle: transport_bindings::wasmos::host::transport::MemoryHandle,
        offset: u64,
        length: u64,
    ) -> wasmtime::Result<Result<Vec<u8>, transport_bindings::wasmos::host::transport::Error>> {
        let Some(memory) = self.memories.get(memory_handle).copied() else {
            return Ok(Err(invalid_handle()));
        };
        let Ok(start) = usize::try_from(offset) else {
            return Ok(Err(err(HOST_ERR_INVALID, "offset overflow")));
        };
        let Ok(len) = usize::try_from(length) else {
            return Ok(Err(err(HOST_ERR_INVALID, "length overflow")));
        };
        let Some(end) = start.checked_add(len) else {
            return Ok(Err(err(HOST_ERR_INVALID, "offset+length overflow")));
        };
        let data = memory.data(&self.inner_store);
        if end > data.len() {
            return Ok(Err(trap_err(format!(
                "memory read out of bounds: end={end} len={}",
                data.len()
            ))));
        }
        Ok(Ok(data[start..end].to_vec()))
    }

    fn host_memory_write(
        &mut self,
        memory_handle: transport_bindings::wasmos::host::transport::MemoryHandle,
        offset: u64,
        src: Vec<u8>,
    ) -> wasmtime::Result<Result<(), transport_bindings::wasmos::host::transport::Error>> {
        let Some(memory) = self.memories.get(memory_handle).copied() else {
            return Ok(Err(invalid_handle()));
        };
        let Ok(start) = usize::try_from(offset) else {
            return Ok(Err(err(HOST_ERR_INVALID, "offset overflow")));
        };
        match memory.write(self.inner_store.as_context_mut(), start, &src) {
            Ok(()) => Ok(Ok(())),
            Err(e) => Ok(Err(trap_err(format!("memory.write: {e:#}")))),
        }
    }

    fn host_memory_read_u8(
        &mut self,
        memory_handle: transport_bindings::wasmos::host::transport::MemoryHandle,
        offset: u64,
    ) -> wasmtime::Result<Result<u32, transport_bindings::wasmos::host::transport::Error>> {
        match self.host_memory_read(memory_handle, offset, 1)? {
            Ok(bytes) => Ok(Ok(u32::from(bytes[0]))),
            Err(e) => Ok(Err(e)),
        }
    }

    fn host_memory_read_u16(
        &mut self,
        memory_handle: transport_bindings::wasmos::host::transport::MemoryHandle,
        offset: u64,
    ) -> wasmtime::Result<Result<u32, transport_bindings::wasmos::host::transport::Error>> {
        match self.host_memory_read(memory_handle, offset, 2)? {
            Ok(bytes) => Ok(Ok(u32::from(u16::from_le_bytes([bytes[0], bytes[1]])))),
            Err(e) => Ok(Err(e)),
        }
    }

    fn host_memory_read_u32(
        &mut self,
        memory_handle: transport_bindings::wasmos::host::transport::MemoryHandle,
        offset: u64,
    ) -> wasmtime::Result<Result<u32, transport_bindings::wasmos::host::transport::Error>> {
        match self.host_memory_read(memory_handle, offset, 4)? {
            Ok(b) => Ok(Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))),
            Err(e) => Ok(Err(e)),
        }
    }

    fn host_memory_read_u64(
        &mut self,
        memory_handle: transport_bindings::wasmos::host::transport::MemoryHandle,
        offset: u64,
    ) -> wasmtime::Result<Result<u64, transport_bindings::wasmos::host::transport::Error>> {
        match self.host_memory_read(memory_handle, offset, 8)? {
            Ok(b) => Ok(Ok(u64::from_le_bytes([
                b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
            ]))),
            Err(e) => Ok(Err(e)),
        }
    }

    fn host_memory_read_f32(
        &mut self,
        memory_handle: transport_bindings::wasmos::host::transport::MemoryHandle,
        offset: u64,
    ) -> wasmtime::Result<Result<f32, transport_bindings::wasmos::host::transport::Error>> {
        match self.host_memory_read_u32(memory_handle, offset)? {
            Ok(bits) => Ok(Ok(f32::from_bits(bits))),
            Err(e) => Ok(Err(e)),
        }
    }

    fn host_memory_read_f64(
        &mut self,
        memory_handle: transport_bindings::wasmos::host::transport::MemoryHandle,
        offset: u64,
    ) -> wasmtime::Result<Result<f64, transport_bindings::wasmos::host::transport::Error>> {
        match self.host_memory_read_u64(memory_handle, offset)? {
            Ok(bits) => Ok(Ok(f64::from_bits(bits))),
            Err(e) => Ok(Err(e)),
        }
    }

    fn host_memory_write_u8(
        &mut self,
        memory_handle: transport_bindings::wasmos::host::transport::MemoryHandle,
        offset: u64,
        v: u32,
    ) -> wasmtime::Result<Result<(), transport_bindings::wasmos::host::transport::Error>> {
        #[allow(clippy::cast_possible_truncation)]
        self.host_memory_write(memory_handle, offset, vec![v as u8])
    }

    fn host_memory_write_u16(
        &mut self,
        memory_handle: transport_bindings::wasmos::host::transport::MemoryHandle,
        offset: u64,
        v: u32,
    ) -> wasmtime::Result<Result<(), transport_bindings::wasmos::host::transport::Error>> {
        #[allow(clippy::cast_possible_truncation)]
        let bytes = (v as u16).to_le_bytes().to_vec();
        self.host_memory_write(memory_handle, offset, bytes)
    }

    fn host_memory_write_u32(
        &mut self,
        memory_handle: transport_bindings::wasmos::host::transport::MemoryHandle,
        offset: u64,
        v: u32,
    ) -> wasmtime::Result<Result<(), transport_bindings::wasmos::host::transport::Error>> {
        self.host_memory_write(memory_handle, offset, v.to_le_bytes().to_vec())
    }

    fn host_memory_write_u64(
        &mut self,
        memory_handle: transport_bindings::wasmos::host::transport::MemoryHandle,
        offset: u64,
        v: u64,
    ) -> wasmtime::Result<Result<(), transport_bindings::wasmos::host::transport::Error>> {
        self.host_memory_write(memory_handle, offset, v.to_le_bytes().to_vec())
    }

    fn host_memory_write_f32(
        &mut self,
        memory_handle: transport_bindings::wasmos::host::transport::MemoryHandle,
        offset: u64,
        v: f32,
    ) -> wasmtime::Result<Result<(), transport_bindings::wasmos::host::transport::Error>> {
        self.host_memory_write_u32(memory_handle, offset, v.to_bits())
    }

    fn host_memory_write_f64(
        &mut self,
        memory_handle: transport_bindings::wasmos::host::transport::MemoryHandle,
        offset: u64,
        v: f64,
    ) -> wasmtime::Result<Result<(), transport_bindings::wasmos::host::transport::Error>> {
        self.host_memory_write_u64(memory_handle, offset, v.to_bits())
    }

    fn host_table_type_of(
        &mut self,
        table_handle: transport_bindings::wasmos::host::transport::TableHandle,
    ) -> wasmtime::Result<Vec<u8>> {
        let Some(table) = self.tables.get(table_handle).copied() else {
            return Ok(Vec::new());
        };
        let ty = table.ty(&self.inner_store);
        let mut buf = vec![0u8; 12];
        let elem_tag = valtype_tag(&ty.element().clone().into());
        buf[0] = u8::try_from(elem_tag).unwrap_or(0);
        buf[1] = u8::from(ty.maximum().is_some());
        // bytes 2..4 pad
        #[allow(clippy::cast_possible_truncation)]
        buf[4..8].copy_from_slice(&(ty.minimum() as u32).to_le_bytes());
        #[allow(clippy::cast_possible_truncation)]
        buf[8..12].copy_from_slice(&(ty.maximum().unwrap_or(0) as u32).to_le_bytes());
        Ok(buf)
    }

    fn host_table_size(
        &mut self,
        table_handle: transport_bindings::wasmos::host::transport::TableHandle,
    ) -> wasmtime::Result<u32> {
        let Some(table) = self.tables.get(table_handle).copied() else {
            return Ok(0);
        };
        Ok(u32::try_from(table.size(&self.inner_store)).unwrap_or(u32::MAX))
    }

    fn host_table_grow(
        &mut self,
        _table_handle: transport_bindings::wasmos::host::transport::TableHandle,
        _delta: u32,
        _init_tag: u32,
        _init_payload_lo: u64,
        _init_payload_hi: u64,
    ) -> wasmtime::Result<Result<u32, transport_bindings::wasmos::host::transport::Error>> {
        // Growing a table requires constructing an initial funcref /
        // externref which the current CM wire cannot carry. Matches the
        // raw-extern lane's `HOST_ERR_UNSUPPORTED` for table-grow.
        Ok(Err(err(
            HOST_ERR_UNSUPPORTED,
            "table-grow requires funcref/externref construction across the WIT boundary",
        )))
    }

    fn host_table_get(
        &mut self,
        _table_handle: transport_bindings::wasmos::host::transport::TableHandle,
        _index: u32,
    ) -> wasmtime::Result<Result<Vec<u8>, transport_bindings::wasmos::host::transport::Error>> {
        // Table entries are funcref/externref which don't cross the WIT
        // value-frame boundary. Match the raw-extern lane's behaviour.
        Ok(Err(err(
            HOST_ERR_UNSUPPORTED,
            "table-get returns funcref/externref which don't cross the WIT boundary",
        )))
    }

    fn host_table_set(
        &mut self,
        _table_handle: transport_bindings::wasmos::host::transport::TableHandle,
        _index: u32,
        _val_tag: u32,
        _val_payload_lo: u64,
        _val_payload_hi: u64,
    ) -> wasmtime::Result<Result<(), transport_bindings::wasmos::host::transport::Error>> {
        Ok(Err(err(
            HOST_ERR_UNSUPPORTED,
            "table-set requires funcref/externref construction",
        )))
    }

    fn host_global_type_of(
        &mut self,
        global_handle: transport_bindings::wasmos::host::transport::GlobalHandle,
    ) -> wasmtime::Result<u64> {
        let Some(global) = self.globals.get(global_handle).copied() else {
            return Ok(0);
        };
        let ty = global.ty(&self.inner_store);
        let content = valtype_tag(ty.content());
        let mutable = matches!(ty.mutability(), wasmtime::Mutability::Var);
        // low u8 = element tag, byte 1 = mutable flag.
        Ok(u64::from(content) | (u64::from(u8::from(mutable)) << 8))
    }

    fn host_global_get(
        &mut self,
        global_handle: transport_bindings::wasmos::host::transport::GlobalHandle,
    ) -> wasmtime::Result<Vec<u8>> {
        let Some(global) = self.globals.get(global_handle).copied() else {
            return Ok(Vec::new());
        };
        let v = global.get(self.inner_store.as_context_mut());
        Ok(encode_wasm_val(&v).to_vec())
    }

    fn host_global_set(
        &mut self,
        global_handle: transport_bindings::wasmos::host::transport::GlobalHandle,
        val_tag: u32,
        val_payload_lo: u64,
        val_payload_hi: u64,
    ) -> wasmtime::Result<Result<(), transport_bindings::wasmos::host::transport::Error>> {
        let Some(global) = self.globals.get(global_handle).copied() else {
            return Ok(Err(invalid_handle()));
        };
        let val = match decode_val(val_tag, val_payload_lo, val_payload_hi) {
            Ok(v) => v,
            Err(e) => return Ok(Err(e)),
        };
        match global.set(self.inner_store.as_context_mut(), val) {
            Ok(()) => Ok(Ok(())),
            Err(e) => Ok(Err(err(HOST_ERR_IO, format!("global.set: {e:#}")))),
        }
    }

    fn host_release_module(
        &mut self,
        module_handle: transport_bindings::wasmos::host::transport::ModuleHandle,
    ) -> wasmtime::Result<Result<(), transport_bindings::wasmos::host::transport::Error>> {
        let _ = self.modules.remove(module_handle);
        Ok(Ok(()))
    }

    fn host_release_instance(
        &mut self,
        instance_handle: transport_bindings::wasmos::host::transport::InstanceHandle,
    ) -> wasmtime::Result<Result<(), transport_bindings::wasmos::host::transport::Error>> {
        let _ = self.instances.remove(instance_handle);
        Ok(Ok(()))
    }

    fn host_release_func(
        &mut self,
        func_handle: transport_bindings::wasmos::host::transport::FuncHandle,
    ) -> wasmtime::Result<Result<(), transport_bindings::wasmos::host::transport::Error>> {
        let _ = self.funcs.remove(func_handle);
        Ok(Ok(()))
    }

    fn host_release_memory(
        &mut self,
        memory_handle: transport_bindings::wasmos::host::transport::MemoryHandle,
    ) -> wasmtime::Result<Result<(), transport_bindings::wasmos::host::transport::Error>> {
        let _ = self.memories.remove(memory_handle);
        Ok(Ok(()))
    }

    fn host_release_table(
        &mut self,
        table_handle: transport_bindings::wasmos::host::transport::TableHandle,
    ) -> wasmtime::Result<Result<(), transport_bindings::wasmos::host::transport::Error>> {
        let _ = self.tables.remove(table_handle);
        Ok(Ok(()))
    }

    fn host_release_global(
        &mut self,
        global_handle: transport_bindings::wasmos::host::transport::GlobalHandle,
    ) -> wasmtime::Result<Result<(), transport_bindings::wasmos::host::transport::Error>> {
        let _ = self.globals.remove(global_handle);
        Ok(Ok(()))
    }

    fn host_module_imports_count(
        &mut self,
        module_handle: transport_bindings::wasmos::host::transport::ModuleHandle,
    ) -> wasmtime::Result<u32> {
        let Some(module) = self.modules.get(module_handle) else {
            return Ok(0);
        };
        Ok(u32::try_from(module.imports().len()).unwrap_or(0))
    }

    fn host_module_exports_count(
        &mut self,
        module_handle: transport_bindings::wasmos::host::transport::ModuleHandle,
    ) -> wasmtime::Result<u32> {
        let Some(module) = self.modules.get(module_handle) else {
            return Ok(0);
        };
        Ok(u32::try_from(module.exports().len()).unwrap_or(0))
    }

    fn host_module_import_at(
        &mut self,
        module_handle: transport_bindings::wasmos::host::transport::ModuleHandle,
        index: u32,
    ) -> wasmtime::Result<Vec<u8>> {
        let Some(module) = self.modules.get(module_handle) else {
            return Ok(Vec::new());
        };
        let Ok(idx) = usize::try_from(index) else {
            return Ok(Vec::new());
        };
        let imports: Vec<_> = module.imports().collect();
        let Some(imp) = imports.get(idx) else {
            return Ok(Vec::new());
        };
        let mod_bytes = imp.module().as_bytes();
        let name_bytes = imp.name().as_bytes();
        let kind = extern_kind_tag(&imp.ty());
        let payload = encode_extern_payload(&imp.ty());
        let mut buf = Vec::with_capacity(16 + mod_bytes.len() + name_bytes.len() + payload.len());
        buf.extend_from_slice(&u32::try_from(mod_bytes.len()).unwrap_or(0).to_le_bytes());
        buf.extend_from_slice(&u32::try_from(name_bytes.len()).unwrap_or(0).to_le_bytes());
        buf.extend_from_slice(&kind.to_le_bytes());
        buf.extend_from_slice(&u32::try_from(payload.len()).unwrap_or(0).to_le_bytes());
        buf.extend_from_slice(mod_bytes);
        buf.extend_from_slice(name_bytes);
        buf.extend_from_slice(&payload);
        Ok(buf)
    }

    fn host_module_export_at(
        &mut self,
        module_handle: transport_bindings::wasmos::host::transport::ModuleHandle,
        index: u32,
    ) -> wasmtime::Result<Vec<u8>> {
        let Some(module) = self.modules.get(module_handle) else {
            return Ok(Vec::new());
        };
        let Ok(idx) = usize::try_from(index) else {
            return Ok(Vec::new());
        };
        let exports: Vec<_> = module.exports().collect();
        let Some(exp) = exports.get(idx) else {
            return Ok(Vec::new());
        };
        let name_bytes = exp.name().as_bytes();
        let kind = extern_kind_tag(&exp.ty());
        let payload = encode_extern_payload(&exp.ty());
        let mut buf = Vec::with_capacity(12 + name_bytes.len() + payload.len());
        buf.extend_from_slice(&u32::try_from(name_bytes.len()).unwrap_or(0).to_le_bytes());
        buf.extend_from_slice(&kind.to_le_bytes());
        buf.extend_from_slice(&u32::try_from(payload.len()).unwrap_or(0).to_le_bytes());
        buf.extend_from_slice(name_bytes);
        buf.extend_from_slice(&payload);
        Ok(buf)
    }
}

/// Silence the never-read warning on the ref-type tags — they exist so
/// the encoder / decoder round-trip is symmetric with the raw-extern
/// wire; the current Phase-2B call/get paths collapse refs to null.
#[allow(dead_code)]
const _: [u32; 3] = [VT_V128, VT_FUNCREF, VT_EXTERNREF];
#[allow(dead_code)]
const _: u32 = HOST_ERR_UNLINKABLE;

/// Sentinel string that used to be embedded in every transport-stub
/// trap message so the sandwich test could pin the Task 45 receipt.
///
/// # Landing history
///
/// - Task 45 introduced the tag when every transport primitive trapped.
/// - ADR-010 Phase 1 (`dad3c5b`, 2026-07-24) replaced the trap bodies
///   for the seven memory-safe primitives with real implementations.
/// - ADR-010 Phase 2A (`a3acaae`, 2026-07-24) reshaped the remaining 40
///   primitives to CM-native signatures.
/// - ADR-010 Phase 2B (this landing) wired real host bodies for all 40.
///   No transport primitive returns `TRANSPORT_STUB_TAG` anymore.
///
/// The constant remains exported so downstream receipt-checkers
/// (`hosts/rust-cm/tests/sandwich.rs`) that grep for it keep compiling
/// — its Task-45 arm now records "would fire if a stub returned"
/// history without actually firing on the current path.
pub const TRANSPORT_STUB_TAG: &str = "TASK45_TRANSPORT_STUB";

impl bindings::wasmos::host::embedder_callbacks::Host for HostState {
    fn host_call(
        &mut self,
        provider_handle: u32,
        func_idx: u32,
        args: Vec<u8>,
    ) -> Result<Vec<u8>, String> {
        self.callbacks.host_call(provider_handle, func_idx, &args)
    }

    fn now_monotonic_ns(&mut self) -> u64 {
        self.callbacks.now_monotonic_ns()
    }

    fn read_random(&mut self, len: u32) -> Vec<u8> {
        self.callbacks.read_random(len)
    }
}

// ---------------------------------------------------------------------------
// wasmos_start — the ~150-LOC native shim ADR-006 calls out.
// ---------------------------------------------------------------------------

/// `wasmos_start` (ADR-006). Boot the componentized runtime-guest,
/// installing the caller's [`EmbedderCallbacks`] as the sole imported
/// interface.
///
/// `component_bytes` must be a **componentized** runtime-guest — the
/// output of `wasm-tools component new` on the core `wasmcm_runtime_guest.wasm`
/// blob. The core-wasm-only blob the Task 31 embedder used is rejected
/// with [`ErrorCode::InvalidComponent`].
///
/// # Errors
/// * [`ErrorCode::InvalidComponent`] if `component_bytes` does not parse
///   or validate as a Component Model binary.
/// * [`ErrorCode::Other`] on any wasmtime setup / instantiation failure.
pub fn wasmos_start(
    component_bytes: &[u8],
    callbacks: Arc<dyn EmbedderCallbacks>,
) -> Result<EmbedderRuntime, Error> {
    let engine = Engine::default();
    let component =
        Component::from_binary(&engine, component_bytes).map_err(|e| Error {
            code: ErrorCode::InvalidComponent,
            message: format!("runtime-guest component blob did not parse: {e}"),
        })?;
    let mut linker: Linker<HostState> = Linker::new(&engine);
    bindings::wasmos::host::embedder_callbacks::add_to_linker::<_, HostStateData>(
        &mut linker,
        |s| s,
    )
    .map_err(|e| other_err(format!("add embedder-callbacks to linker: {e}")))?;
    // ADR-010 Phase 2A retired `env_adapter.wat`; the componentized
    // runtime-guest imports `wasmos:host/transport@0.1.0` directly via
    // wit-bindgen. Phase 2B (the current landing) wires real host bodies
    // for all 40 memory-touching primitives. Bind the transport interface
    // on the same linker so wasmtime resolves every import at
    // `Component::instantiate` — see the `impl transport_bindings::
    // wasmos::host::transport::Host for HostState` block for the bodies.
    transport_bindings::wasmos::host::transport::add_to_linker::<_, HostStateData>(
        &mut linker,
        |s| s,
    )
    .map_err(|e| other_err(format!("add wasmos:host/transport to linker: {e}")))?;
    let mut store = Store::new(&engine, HostState::new(callbacks));
    let embedder = bindings::Embedder::instantiate(&mut store, &component, &linker)
        .map_err(|e| other_err(format!("instantiate componentized runtime-guest: {e}")))?;
    Ok(EmbedderRuntime {
        store,
        embedder,
    })
}

fn other_err(message: impl Into<String>) -> Error {
    Error {
        code: ErrorCode::Other,
        message: message.into(),
    }
}

// ---------------------------------------------------------------------------
// Runtime handles.
// ---------------------------------------------------------------------------

/// The `wasmos_start` return value — the object the embedder hands out
/// to application code. Owns the componentized runtime-guest instance
/// and the wasmtime `Store<HostState>` its callbacks route through.
///
/// **Not `Clone`** — wasmtime `Store` is single-owner. Task 31's
/// hand-rolled wrapper was `Clone` because it held the store inside an
/// `Arc<Mutex<...>>`; the componentized path scopes the store to the
/// runtime handle (mirroring the JVM lane's `WasmcmEmbedderRuntime`).
pub struct EmbedderRuntime {
    store: Store<HostState>,
    embedder: bindings::Embedder,
}

impl EmbedderRuntime {
    /// Task 31 API compat alias for [`wasmos_start`]. New callers should
    /// prefer the free function — it names the ADR-006 shim explicitly.
    ///
    /// # Errors
    /// Same as [`wasmos_start`].
    pub fn start(
        component_bytes: &[u8],
        callbacks: Arc<dyn EmbedderCallbacks>,
    ) -> Result<Self, Error> {
        wasmos_start(component_bytes, callbacks)
    }

    /// Register a host-implemented interface with the guest. Mirrors
    /// `host-provider.constructor(interface-name, num-funcs)`.
    ///
    /// # Errors
    /// [`ErrorCode::Other`] on any wasmtime-side dispatch failure.
    pub fn register_host_provider(
        &mut self,
        interface_name: &str,
        num_funcs: u32,
    ) -> Result<HostProvider, Error> {
        let resource = self
            .embedder
            .wasmos_host_embedder_api()
            .host_provider()
            .call_constructor(&mut self.store, interface_name, num_funcs)
            .map_err(|e| other_err(format!("host-provider constructor: {e}")))?;
        Ok(HostProvider { resource })
    }

    /// Load, validate, and instantiate a component through the
    /// runtime-guest. Mirrors `runtime-instance.instantiate`.
    ///
    /// # Errors
    /// Surfaces the guest's coded error verbatim, or wraps a wasmtime
    /// failure as [`ErrorCode::Other`].
    pub fn instantiate(
        &mut self,
        component_bytes: &[u8],
        imports: &[ImportSatisfaction<'_>],
    ) -> Result<RuntimeInstance, Error> {
        let wit_imports: Vec<bindings::exports::wasmos::host::embedder_api::ImportSatisfaction> =
            imports
                .iter()
                .map(|s| bindings::exports::wasmos::host::embedder_api::ImportSatisfaction {
                    interface_name: s.interface_name.clone(),
                    // `ResourceAny: Copy` — the underlying handle
                    // remains held by the caller's `HostProvider`
                    // wrapper; passing the copy in matches WIT
                    // `borrow<host-provider>` semantics.
                    provider: s.provider.resource,
                })
                .collect();
        let resource = self
            .embedder
            .wasmos_host_embedder_api()
            .runtime_instance()
            .call_instantiate(&mut self.store, component_bytes, &wit_imports)
            .map_err(|e| other_err(format!("runtime-instance.instantiate host call: {e:#}")))?
            .map_err(map_guest_err)?;
        Ok(RuntimeInstance { resource })
    }
}

/// Mirrors `resource runtime-instance`. Handle onto a live guest-side
/// instance. Every op flows through the owning [`EmbedderRuntime`].
///
/// `ResourceAny: Copy`, so this wrapper is `Clone + Copy` and the
/// underlying handle stays live for the runtime's lifetime (matches
/// the JVM lane's `RuntimeInstance` shape).
#[derive(Clone, Copy)]
pub struct RuntimeInstance {
    resource: ResourceAny,
}

impl RuntimeInstance {
    /// Invoke a component export by fully-qualified name. Mirrors
    /// `runtime-instance.call-export(name, args)`.
    ///
    /// # Errors
    /// Surfaces the guest err verbatim.
    pub fn call_export(
        &self,
        runtime: &mut EmbedderRuntime,
        name: &str,
        args: &[u8],
    ) -> Result<Vec<u8>, Error> {
        runtime
            .embedder
            .wasmos_host_embedder_api()
            .runtime_instance()
            .call_call_export(&mut runtime.store, self.resource, name, args)
            .map_err(|e| other_err(format!("runtime-instance.call-export host call: {e}")))?
            .map_err(map_guest_err)
    }

    /// Mirrors `runtime-instance.introspect`. Currently a guest-side
    /// stub (Task 36's `wit_bindings.rs` returns an empty string until
    /// the ADR-008 follow-on lands).
    ///
    /// # Errors
    /// [`ErrorCode::Other`] on any wasmtime-side dispatch failure.
    pub fn introspect(&self, runtime: &mut EmbedderRuntime) -> Result<String, Error> {
        runtime
            .embedder
            .wasmos_host_embedder_api()
            .runtime_instance()
            .call_introspect(&mut runtime.store, self.resource)
            .map_err(|e| other_err(format!("runtime-instance.introspect host call: {e}")))
    }

    /// Mirrors `runtime-instance.verify-world(expected-wit)`. Currently
    /// a guest-side stub — same status as [`Self::introspect`].
    ///
    /// # Errors
    /// Surfaces the guest err verbatim, or wraps a wasmtime failure as
    /// [`ErrorCode::Other`].
    pub fn verify_world(
        &self,
        runtime: &mut EmbedderRuntime,
        expected_wit: &str,
    ) -> Result<(), Error> {
        runtime
            .embedder
            .wasmos_host_embedder_api()
            .runtime_instance()
            .call_verify_world(&mut runtime.store, self.resource, expected_wit)
            .map_err(|e| other_err(format!("runtime-instance.verify-world host call: {e}")))?
            .map_err(map_guest_err)
    }

    /// The underlying `ResourceAny` handle. Exposed for diagnostics.
    #[must_use]
    pub fn resource_any(&self) -> ResourceAny {
        self.resource
    }
}

fn map_guest_err(e: bindings::exports::wasmos::host::embedder_api::Error) -> Error {
    Error {
        code: e.code,
        message: e.message,
    }
}

// ---------------------------------------------------------------------------
// Componentized-blob discovery helper (used by the sandwich test and
// eventually by tools that want a default lookup path).
// ---------------------------------------------------------------------------

/// Look up a componentized runtime-guest blob path.
///
/// Order matches Task 31's core-blob discovery: the
/// `WASMCM_RUNTIME_GUEST_COMPONENT_WASM` env var first, then the
/// workspace-relative fallback under `dist/`.
///
/// Returns `None` if neither exists — callers surface a coded skip
/// (matches the sandwich test's `WASMCM_SANDWICH_SKIP=...` pattern).
#[must_use]
pub fn locate_componentized_runtime_guest(manifest_dir: &str) -> Option<PathBuf> {
    const ENV_KEY: &str = "WASMCM_RUNTIME_GUEST_COMPONENT_WASM";
    if let Ok(v) = std::env::var(ENV_KEY) {
        let p = PathBuf::from(v);
        return if p.is_file() { Some(p) } else { None };
    }
    let candidates = [
        "../../dist/wasmcm_runtime_guest.component.wasm",
        "../../target/wasm32-unknown-unknown/release/wasmcm_runtime_guest.component.wasm",
    ];
    for rel in candidates {
        let p = PathBuf::from(manifest_dir).join(rel);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

// ---------------------------------------------------------------------------
// ADR-010 Phase 2B receipt — direct-dispatch tests exercising the real
// host bodies for compile → instantiate → export lookup → call.
//
// The seven memory-safe primitives already had Phase 1 receipts; those
// arms are preserved below. The Phase 2 primitives now have real bodies
// too, so the tests round-trip a `(i32) -> i32` module through the whole
// pipeline: `Module::new` (host_compile) → `Instance::new` (host_instantiate)
// → `instance.get_func` (host_instance_export_func) → `func.call` (host_call).
#[cfg(test)]
mod phase2_transport_tests {
    use super::*;
    use crate::embedder::transport_bindings::wasmos::host::transport::Host as TransportHost;

    struct NoopCallbacks;
    impl EmbedderCallbacks for NoopCallbacks {
        fn host_call(
            &self,
            _provider_handle: u32,
            _func_idx: u32,
            _args: &[u8],
        ) -> Result<Vec<u8>, String> {
            Err("test callbacks: host_call not exercised".into())
        }
        fn now_monotonic_ns(&self) -> u64 {
            0
        }
        fn read_random(&self, _len: u32) -> Vec<u8> {
            Vec::new()
        }
    }

    fn state() -> HostState {
        HostState::new(Arc::new(NoopCallbacks))
    }

    /// A trivial `(i32 x) -> i32` module: identity function via
    /// `local.get 0`. Compiled by `wat::parse_str` in the test bodies.
    const ID_WAT: &str = r#"
        (module
            (func (export "id") (param i32) (result i32)
                local.get 0)
            (memory (export "memory") 1))
    "#;

    #[test]
    fn host_engine_capabilities_returns_expected_bitmask() {
        let mut s = state();
        let bits = TransportHost::host_engine_capabilities(&mut s).expect("no trap");
        assert_eq!(bits, HOST_ENGINE_CAPABILITY_BITS);
    }

    #[test]
    fn unknown_handle_lookups_return_zero() {
        let mut s = state();
        assert_eq!(
            TransportHost::host_func_type_size(&mut s, 0xdead_beef_dead_beef).unwrap(),
            0
        );
        assert_eq!(
            TransportHost::host_memory_size_pages(&mut s, 0xdead_beef_dead_beef).unwrap(),
            0
        );
        assert_eq!(
            TransportHost::host_table_size(&mut s, 0xdead_beef_dead_beef).unwrap(),
            0
        );
        assert_eq!(
            TransportHost::host_global_type_of(&mut s, 0xdead_beef_dead_beef).unwrap(),
            0
        );
        assert_eq!(
            TransportHost::host_module_imports_count(&mut s, 0xdead_beef_dead_beef).unwrap(),
            0
        );
        assert_eq!(
            TransportHost::host_module_exports_count(&mut s, 0xdead_beef_dead_beef).unwrap(),
            0
        );
    }

    #[test]
    fn compile_instantiate_export_call_roundtrip() {
        let mut s = state();
        let bytes = wat::parse_str(ID_WAT).expect("parse wat");
        let module_handle = TransportHost::host_compile(&mut s, bytes)
            .expect("no trap")
            .expect("compile ok");
        assert!(module_handle > 0, "handles start at 1");
        assert_eq!(
            TransportHost::host_module_exports_count(&mut s, module_handle).unwrap(),
            2,
            "id + memory"
        );
        let instance_handle = TransportHost::host_instantiate(&mut s, module_handle)
            .expect("no trap")
            .expect("instantiate ok");
        assert!(instance_handle > 0);
        let func_handle =
            TransportHost::host_instance_export_func(&mut s, instance_handle, "id".into())
                .expect("no trap")
                .expect("export lookup ok");
        assert!(func_handle > 0, "func handle minted");
        // Confirm func-type-size reports the encoded blob length.
        let size = TransportHost::host_func_type_size(&mut s, func_handle).unwrap();
        assert_eq!(size, 8 + 1 + 1, "1 param + 1 result byte + 8-byte header");
        // Build args frame: one i32 = 42.
        let mut args = Vec::with_capacity(4 + 24);
        args.extend_from_slice(&1u32.to_le_bytes());
        args.extend_from_slice(&VT_I32.to_le_bytes()); // tag
        args.extend_from_slice(&0u32.to_le_bytes()); // pad
        args.extend_from_slice(&42u64.to_le_bytes()); // lo
        args.extend_from_slice(&0u64.to_le_bytes()); // hi
        let result_frame = TransportHost::host_call(&mut s, func_handle, args)
            .expect("no trap")
            .expect("call ok");
        assert_eq!(result_frame.len(), 4 + 24, "one-result frame");
        let count = u32::from_le_bytes(result_frame[0..4].try_into().unwrap());
        assert_eq!(count, 1);
        let tag = u32::from_le_bytes(result_frame[4..8].try_into().unwrap());
        assert_eq!(tag, VT_I32);
        let lo = u64::from_le_bytes(result_frame[12..20].try_into().unwrap());
        assert_eq!(lo, 42, "identity function returns its input");
    }

    #[test]
    fn memory_export_and_size_pages() {
        let mut s = state();
        let bytes = wat::parse_str(ID_WAT).expect("parse wat");
        let module_handle = TransportHost::host_compile(&mut s, bytes).unwrap().unwrap();
        let instance_handle = TransportHost::host_instantiate(&mut s, module_handle)
            .unwrap()
            .unwrap();
        let mem_handle = TransportHost::host_instance_export_memory(
            &mut s,
            instance_handle,
            "memory".into(),
        )
        .unwrap()
        .unwrap();
        assert!(mem_handle > 0);
        assert_eq!(
            TransportHost::host_memory_size_pages(&mut s, mem_handle).unwrap(),
            1,
            "declared as (memory 1) — one page"
        );
        // Write 4 bytes at offset 0, then read back via read_u32.
        TransportHost::host_memory_write(&mut s, mem_handle, 0, vec![0xde, 0xad, 0xbe, 0xef])
            .unwrap()
            .unwrap();
        let v = TransportHost::host_memory_read_u32(&mut s, mem_handle, 0)
            .unwrap()
            .unwrap();
        assert_eq!(v, 0xefbe_adde, "little-endian round-trip");
    }

    #[test]
    fn release_module_frees_handle() {
        let mut s = state();
        let bytes = wat::parse_str(ID_WAT).expect("parse wat");
        let h = TransportHost::host_compile(&mut s, bytes).unwrap().unwrap();
        assert_eq!(
            TransportHost::host_module_exports_count(&mut s, h).unwrap(),
            2
        );
        TransportHost::host_release_module(&mut s, h).unwrap().unwrap();
        assert_eq!(
            TransportHost::host_module_exports_count(&mut s, h).unwrap(),
            0,
            "released handle is now stale"
        );
    }

    #[test]
    fn compile_bad_bytes_returns_compile_error() {
        let mut s = state();
        let e = TransportHost::host_compile(&mut s, vec![0, 0, 0, 0])
            .unwrap()
            .expect_err("bogus bytes must not compile");
        assert_eq!(e.tag, HOST_ERR_COMPILE);
        assert!(!e.message.is_empty());
    }

    #[test]
    fn instantiate_with_imports_count_mismatch_is_unlinkable() {
        let mut s = state();
        // ID_WAT declares no imports; a frame claiming 1 row must
        // surface as Unlinkable.
        let bytes = wat::parse_str(ID_WAT).expect("parse wat");
        let module_handle = TransportHost::host_compile(&mut s, bytes).unwrap().unwrap();
        let mut frame = Vec::new();
        frame.extend_from_slice(&1u32.to_le_bytes());
        frame.extend_from_slice(&[0u8; 32]);
        let e = TransportHost::host_instantiate_with_imports(&mut s, module_handle, frame)
            .unwrap()
            .expect_err("mismatched-count frame must be Unlinkable");
        assert_eq!(e.tag, HOST_ERR_UNLINKABLE);
        assert!(
            e.message.contains("mismatch"),
            "message must explain the mismatch; got: {}",
            e.message
        );
    }
}
