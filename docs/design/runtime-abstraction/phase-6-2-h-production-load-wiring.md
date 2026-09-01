# Phase 6.2.h — Wire the wasmos install path into ducklink's production load flow

**Started**: 2026-08-31
**Owner**: wasmos + ducklink coordination
**Status**: Design + narrow prototype (Session 1)

## The situation

Phase 6.2.d.2 landed a complete wasmos-native mirror of ducklink's extension SPI:
27 interfaces, ~175 handlers, written as `#[host_iface(sync)]` impls that
speak `wasmos_runtime_api::SyncHostCall` and hold `SharedExtensionState =
Arc<Mutex<ExtensionStoreState>>`. Phase 6.2.f closed the destructor-dispatch
gap (`HostCall::on_resource_drop`). Phase 6.2.g landed the stateful test
fixture proving the wasmos-native handlers mutate state correctly at the
abstraction layer.

**All of that runs at test time only.** Production `load_component` in
`ducklink-runtime/src/extension.rs:6341` still constructs a
`wasmtime::component::Linker<ExtensionStoreState>` and calls
`extension_lifecycle::add_to_linker::<S, S>(linker, |s| s)` × ~25 for every
extension interface — the wit-bindgen path — then instantiates with
`linker.instantiate_pre(component)`.

The wasmos-native `install_extension_imports_stateful` produces an
`Arc<dyn HostCall>` bundle that no production code consumes.

## What "wire wasmos path into production" means

Production instantiation currently:

```rust
let mut linker = Linker::<ExtensionStoreState>::new(engine);
extension_lifecycle::add_to_linker::<ExtensionStoreState,
                                     ExtensionStoreState>(linker, |s| s)?;
// ... × 25 more interfaces
let store = Store::new(engine, ExtensionStoreState::new(...));
let instance = linker.instantiate_pre(component)?.instantiate(store.as_context_mut())?;
let bindings = DuckdbExtension::new(store.as_context_mut(), &instance)?;
bindings.duckdb_extension_guest().call_load(store.as_context_mut())?;
```

Target: dispatch the SAME host imports through the wasmos-native SyncHostCall
handlers (`extension_wasmos::LifecycleHost`, `RuntimeHost`, `FileLockHost`,
etc.), so ONE code path serves both the abstraction (multiple wasmtime
versions, WAMR, future adapters) AND production.

## The three architectural options

### Option A — Route production through wasmos-runtime-api's Runtime

Ducklink's `load_component` calls
`WasmtimeV48Runtime::instantiate(component, ExecutionContext.with_host_imports(imports))`
instead of `linker.instantiate_pre(component).instantiate(store)`. WASI,
wasi:http, and every extension interface become `HostImports` registrations.
The guest `call_load` becomes an `Instance::call(iface, "load", args)`
returning `Vec<Value>` that ducklink lifts back.

**Pros**: cleanest end-state. Ducklink stops depending on `wasmtime`
directly for anything but bindgen-typed value carriers. Multi-runtime + LTS
channel selection becomes free.

**Cons**: HUGE surface. Guest EXPORT dispatch through the abstraction is a
separate machinery from HOST IMPORT dispatch; the abstraction has
`Instance::call` but it hasn't been driven at scale from a consumer that
uses Resource<T> in exported types. `call_load` returns
`result<_, string>` today — trivial — but every other export ducklink calls
(via `bindings.duckdb_extension_guest().call_xxx(...)`) would need a
call-through-the-abstraction port. Multi-quarter migration.

### Option B — Bridge SyncHostCall handlers into wasmtime::Linker

Add a helper (in wasmos or ducklink) that takes an `Arc<dyn SyncHostCall>`
and registers it on a `wasmtime::component::Linker<S>` for a
consumer-supplied `S` (ducklink's `ExtensionStoreState`), so the linker
dispatch calls into the handler. Guest instantiation + export dispatch stay
on the wit-bindgen path.

**Pros**: incremental. Keeps ducklink's export machinery (bindings-typed
`call_load`, `call_call_scalar_batch_col`, etc.) untouched. Migrates
interface-by-interface: swap one `add_to_linker` call at a time for a
`wire_sync_host_call_into_linker(iface, handler)` call.

**Cons**: bridge machinery duplicates parts of what the wasmos adapter's
`wire_host_imports` does. Resource<T> marshaling gets tricky — the
adapter's `HostCallCtxAdapter` uses its own `AdapterHostState.resources`
map, but ducklink's wit-bindgen path uses wasmtime's typed
`Resource::new_own(rep)` directly (no host-side map). The bridge would need
to either (a) reuse wasmtime's typed-resource machinery and skip the
adapter's map, or (b) grow a per-consumer map alongside `ExtensionStoreState`.

### Option C — Hybrid, per-interface

Interfaces without Resource<T> in their signatures (Lifecycle, Types,
Encoding, Compression, FilesReg, Index, Collation) migrate first via
Option B's bridge. Interfaces that mint or consume Resource<T> (Runtime's
XxxCallback / XxxRegistry family, FileLock, Files, Catalog) stay on
wit-bindgen until a resource-aware bridge lands.

**Pros**: risk-minimising. Proves the bridge on the 7 simple interfaces
before touching the resource-heavy ones.

**Cons**: only reaches partial migration. The complex interfaces stay
duplicated (both wit-bindgen impl AND wasmos-native impl exist for each
migrated one has coexisting duplicates now anyway; production picks one
per session).

## Chosen path

**Option C** for Sessions 1–N, converging on Option B's resource-aware
bridge as the migration approaches the resource-carrying interfaces.
Option A remains the long-term direction (ADR-0029 §Phase 7-ish) and
becomes cheaper once Option C has proven the SyncHostCall handlers hold up
in production.

## Resource-marshaling architecture (for Sessions where it matters)

Ducklink's wit-bindgen path represents host-minted resources as
`wasmtime::component::Resource::new_own(rep)` where `rep: u32` is a state-
internal id (callback registry handle, file-lock id, etc.). The type is
carried by the wit-bindgen-generated marker
(`extension_runtime::ScalarCallback`); wasmtime canonicalizes the
`Resource<T>` handle at the ABI boundary without needing a host-side
`ResourceTable` entry, because the resource type was declared via the
wit-bindgen `add_to_linker` call.

Wasmos's `Value::Resource { store_id, handle_id }` is opaque to the
consumer; the adapter's `new_host_resource` calls
`try_into_resource_any(store)` to canonicalize a `ResourceDynamic` into a
`ResourceAny`, records it in `AdapterHostState.resources`, and returns
`(store_id, handle_id)`. Lift-side, `resource_rep(&Value)` looks up the
`ResourceAny` and calls `try_into_resource_dynamic` to recover the rep.

The bridge for ducklink needs to either:

1. **Reuse wit-bindgen's resource-type registration on the linker + skip
   the adapter map entirely.** `HostCallCtxImpl::new_host_resource` returns
   `Value::Resource { store_id: DUCKLINK_MARKER, handle_id: rep as u64 }`
   directly; `resource_rep` extracts `handle_id as u32`. The lower path
   inside the bridge wraps it as `Val::Resource(Resource::new_own(rep))`
   for the wit-bindgen-registered type. Requires the resource types
   remain registered on the linker via wit-bindgen (or a manual
   `linker.resource(...)`).

2. **Register resource types on the linker via a dedicated helper and
   maintain a bridge-owned map.** More self-contained but duplicates
   wit-bindgen's registration machinery.

Session-N (when we reach a resource-carrying interface) picks between the
two based on how the coexistence-with-wit-bindgen phase looks at that
point.

## Session 1 execution plan

**Slice 6.2.h.1 — bridge helper (stateless, no-resource).**

Add `wasmos_runtime_wasmtime_v48::install_sync_host_call_stateless<S>(
  linker: &mut Linker<S>,
  iface_name: &str,
  handler: Arc<dyn SyncHostCall>,
) -> wasmtime::Result<()>`. Walks the interface's imported exports on the
linker's engine's component-type view — wait, no, that requires a Component
in hand. Instead, `install_sync_host_call_stateless` needs the Component
too, so it can enumerate methods.

Actually simplest: the helper is `wire_lifecycle_from_component<S>(...)`-
shaped where each interface has a dedicated wiring function that hard-codes
the interface name and its method names, taking the handler as the only
runtime input. First migration proves the pattern; a generic version can
follow.

**Slice 6.2.h.2 — swap Lifecycle in production (deferred to Session 2).**

The bridge in 6.2.h.1 registers per-method via `linker_iface.func_new`
during instantiation, so it needs the `Component` in hand — not just the
`Engine`. Ducklink's current `base_linker(engine)` caches a linker
per-engine and can't accept per-load state. Moving the wasmos-bridged
interfaces out of `base_linker` into `load_component_with_dynlink` (where
the component IS in scope) is a load-flow-shape change requiring a real
end-to-end test with a lifecycle-importing component to catch subtleties
in the wit-bindgen vs wasmos-native lift/lower parity.

Session 2's shape: add `install_wasmos_lifecycle(linker, engine, component)`
helper in ducklink; remove `extension_lifecycle::add_to_linker` from
`add_extension_interfaces_to_linker`; add the wasmos install call to
`load_component_with_dynlink` after `base_linker(engine)`; run one of the
existing lifecycle-importing extension load tests (need to identify which
one imports lifecycle) to prove the swap is transparent.

## Session-1 delivery summary

**Delivered:**
- Design brief (this doc)
- `wasmos-runtime-wasmtime-v48::sync_bridge::install_stateless_host_call<S>`
  — the SyncHostCall → wasmtime::Linker<S> bridge for no-resource
  interfaces. Sync `func_new` (matches consumer's sync engine), lift/
  lower helpers restricted to non-resource variants with explicit errors
  on any resource path. 6 unit tests green.
- API-scan escape-hatch entry documented in
  `runtime/dep-check/tests/no_wasmtime_in_pub_api.rs::V48_ADAPTER_ESCAPE_HATCH_FILES`
  — this file exposes wasmtime types intentionally (that's the whole
  point of a bridge); the scan test allowlists it with the ADR reference.

**Deferred to Session 2:**
- Actually swapping Lifecycle's wit-bindgen `add_to_linker` for the
  bridge in ducklink production.
- End-to-end test that loads a real lifecycle-importing component.

**Deferred to Session N:**
- Migrating the other stateless-and-no-resource interfaces (Types,
  Encoding, Compression, FilesReg, Index, Collation) via the same
  bridge.
- Designing + building the resource-aware bridge for the
  Resource<T>-carrying interfaces (Runtime, FileLock, Files, Catalog,
  ...).
- Full Option-A migration (route ducklink's entire load flow through
  wasmos's Runtime interface, retiring wit-bindgen for exports too).

## Phase 6.2.h.4 — resource-aware bridge shipped, state-sharing gap uncovered

**Session 1 (this update, 2026-08-31)** shipped
`wasmos_runtime_wasmtime_v48::sync_bridge_resource::install_host_call`.
The design pivot away from a per-store `ResourceAny` map (used by the
adapter's own `wire_host_imports`) worked cleanly: `ResourceDynamic::
new_own(rep, ty_disc)` sidesteps that map, so `Value::Resource {
handle_id }` encodes the rep directly. 3 unit tests + API-scan gate
green.

**But Session-2 (ducklink FileLock migration) surfaced a real
architectural constraint** the earlier stateless-only migrations didn't
hit:

The wasmos-native handlers (LifecycleHost, TypesHost, ...) are
stateless — a fresh instance per load is fine. But **resource-carrying
handlers hold `SharedExtensionState = Arc<Mutex<ExtensionStoreState>>`**
(FileLockHost, RuntimeHost, etc.). The wasmos-native version was
designed to hold state INDEPENDENT of the wasmtime Store — the whole
Phase 6.2.d.2 pattern is `SyncHostCall` handlers holding their own
`Arc<Mutex<>>`.

Meanwhile, the wit-bindgen path holds `ExtensionStoreState` inside
`Store<ExtensionStoreState>` — the state lives IN the Store's data.

If we naively wire FileLockHost via the bridge:
- Ducklink constructs a `SharedExtensionState = Arc::new(Mutex::new(...))`
  and passes it into `FileLockHost::new(state)`.
- The bridge dispatches acquire-exclusive; state.lock_handles gains an
  entry.
- **But the wit-bindgen handlers still operate on the store's own
  `ExtensionStoreState`** — a DIFFERENT instance. `drain_pending` on
  the store sees a fresh state; the locks in the bridge's Arc are
  orphaned. End-of-load doesn't release them cleanly.

This is a state-sharing coherence problem, not a bridge bug.

**Fixes (Phase 6.2.h.5 candidates):**

1. **Reshape `ExtensionStoreState` storage**. Move
   `ExtensionStoreState` out of the wasmtime Store's data into a
   `SharedExtensionState = Arc<Mutex<...>>` that BOTH paths hold. The
   Store's data becomes a thin wrapper carrying the Arc. Every
   wit-bindgen `Host*` impl on `ExtensionStoreState` gains a
   `guard.lock()` inside its body; every wasmos-native handler holds
   the same Arc. State coherence guaranteed by construction.
2. **Bridge-supplied state accessor**. The bridge takes a
   `state_accessor: fn(&mut S) -> &mut ExtensionStoreState` closure
   that yields the store's own state at dispatch time. Each wasmos-
   native handler is passed `&mut ExtensionStoreState` rather than
   holding an Arc. Reshapes the handlers' signatures — less invasive
   to store data but touches every handler.
3. **Migrate resource-carrying interfaces LAST**, only after Option A
   (route production through wasmos's Runtime interface end-to-end).
   Sidesteps the state-sharing question entirely at the cost of
   living with the wit-bindgen path for those interfaces longer.

Session 2 for Phase 6.2.h.4 is DEFERRED pending resolution of the
state-sharing question. Session 1's resource-aware bridge is landed as
a validated building block. The 7 stateless interfaces (Phase 6.2.h.2 +
6.2.h.3) remain unaffected.

## Non-goals for Session 1

- Migrating any resource-carrying interface (deferred until the
  resource-aware bridge design settles).
- Migrating guest EXPORT dispatch (Option A territory; not this phase).
- Retiring the wit-bindgen `add_to_linker` calls entirely — every migrated
  interface's swap is one-line, but retiring the whole path is a Session-N
  concern.
