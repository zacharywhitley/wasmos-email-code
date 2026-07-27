# `wasmcm-cm-host-wamr`

WAMR-backed [`wasmcm_host_api::HostEngine`](../../crates/wasmcm-host-api/src/engine.rs)
implementation. Sibling of [`adapters/wasmtime-core`](../../adapters/wasmtime-core/)
(wasmtime as a Core-engine) and [`hosts/js-cm`](../js-cm/) (browser /
Node); scoped by [`ADR-014`](../../docs/decisions/ADR-014-provider-architecture.md).

Status: **MVP scaffold + Blocker-1 audit landed**. The crate compiles
with `--no-default-features` (the default) on any Rust toolchain — no
cmake, no WAMR C sources — and returns `Error::UnsupportedFeature` from
every op that would need the real engine. The `wamr` feature swaps in
`wamr-rust-sdk` bodies for the ops the SDK can service; the remainder
still returns `UnsupportedFeature` per Blocker 1 below. Each remaining
gap is now classified (`SDK-GAP` / `WAMR-GAP` / `SDK-ACCESSOR-GAP`) via
[`ffi::upstream_status`](src/ffi.rs) with the specific fix path.

## ADR-014 CoreRuntime shape

**This crate is a native [`HostEngine`] impl, not a wit-bindgen shim.**

Under [ADR-014](../../docs/decisions/ADR-014-provider-architecture.md) —
which supersedes ADR-013 Blocker 3 — the WAMR backend sits in the same
place [`adapters/wasmtime-core::WasmtimeCoreEngine`](../../adapters/wasmtime-core/src/engine.rs)
does: it implements `wasmcm_host_api::HostEngine` (24 primitives plus
14 typed memory load/store helpers) over its native Core-Wasm surface.
Portable Component Model semantics live inside
[`wasmcm-runtime`](../../crates/wasmcm-runtime/) as ordinary core-Wasm
that this engine loads and calls — there is no nested wasmtime instance
for CM composition, no `wit-bindgen` output in the crate, and no
`wasmtime::component::*` type crossing this crate's boundary in either
direction.

Concretely:

- [`src/lib.rs`](src/lib.rs) — `pub struct WamrEngine` + `impl HostEngine
  for WamrEngine`. Owns six generation-checked handle tables (one per
  [`wasmcm_host_api::HandleKind`](../../crates/wasmcm-host-api/src/handle.rs))
  plus the process-global dispatcher pool inherited from Blocker 2.
- [`src/resources.rs`](src/resources.rs) — the six per-kind body types
  (`WamrModule`, `WamrInstance`, `WamrFunctionRef`, `WamrMemoryRef`,
  `WamrTableRef`, `WamrGlobalRef`). They are the *storage rows* the
  `HandleTable<Body, Kind>` slots point at — not wit-bindgen resource
  wrappers.
- [`src/dispatcher.rs`](src/dispatcher.rs), [`src/ffi.rs`](src/ffi.rs)
  — unchanged from the pre-ADR-014 code; the pool + raw `wamr-sys`
  wrappers were salvaged verbatim.

## Surviving ADR-013 Blockers

ADR-014 drops Blocker 3 (the wasmtime-shim CM composition inside this
crate). Blockers 1 and 2 are unchanged.

### Blocker 1 — `wamr-rust-sdk` is missing large chunks of the C API

**Choice: raw `wamr-sys` FFI in [`src/ffi.rs`](src/ffi.rs) for the
missing surface; `wamr-rust-sdk` for the covered surface.**

Path (b) from ADR-013. Faster to ship; smaller cross-repo blast radius
than trying to land an upstream contribution first. The wrapped ops
today are `Module::from_vec`, `Instance::new_with_args`,
`Instance::find_export_func`, `Function::call`, and
`Function::param_count / result_count / param_types` (already merged
into the fork). Everything else lands in `src/ffi.rs` as a
`wasm-sys` `extern "C"` call routed through a minimal safe wrapper.

#### Blocker 1 status (as of the ADR-014 refactor + `upstream_status` audit)

Landed FFI (grouped under [`src/ffi.rs`](src/ffi.rs)):

| module | surface | status |
|---|---|---|
| `ffi` (top level) | `memory_read`, `memory_write` | landed — routes through `addr::guest_ptr_to_host_ptr` |
| `ffi::addr` | `guest_ptr_to_host_ptr`, `host_ptr_to_guest_ptr` | landed — wraps `wasm_runtime_addr_app_to_native` / `_addr_native_to_app` with `_validate_app_addr` / `_validate_native_addr` bounds checks |
| `ffi::reflection` | `module_imports`, `module_exports` | landed (kind + module/name); v1.0.0 `wamr-sys` does not expose the detailed-type union, so type-detail is filled with defaults per `kind_to_external_type` in `lib.rs` |
| `ffi::reflection` | `function_type` | landed but unreachable from `HostEngine::func_type_of` — the SDK's `Function` does not expose its `wasm_function_inst_t` (`SDK-ACCESSOR-GAP`, see below) |
| `ffi::native` | `register_native_symbol_pool`, `unregister_native_symbol_pool` | landed — wraps `wasm_runtime_register_natives` / `_unregister_natives` for the [`dispatcher::DispatcherPool`] wire-up |

`HostEngine` methods still returning `UnsupportedFeature` — grouped by
[`upstream_status`](src/ffi.rs) legend:

| method | upstream C symbol | legend | resolution |
|---|---|---|---|
| `instance_export_table` | `wasm_runtime_get_export_table_inst` | `SDK-GAP` | bump `wamr-sys` pin — symbol added post-v1.0.0 upstream |
| `instance_export_global` | `wasm_runtime_get_export_global_inst` | `SDK-GAP` | bump `wamr-sys` pin — symbol added post-v1.0.0 upstream |
| `memory_grow` | `wasm_runtime_enlarge_memory` OR `wasm_memory_enlarge` | `SDK-GAP` | bump `wamr-sys` pin — both surfaces added post-v1.0.0 upstream |
| `memory_size_pages` | `wasm_memory_get_cur_page_count` via `wasm_runtime_get_default_memory` | `SDK-GAP` | bump `wamr-sys` pin — added post-v1.0.0 upstream |
| `table_get` | `wasm_table_get_func_inst` | `SDK-GAP (partial)` | bump unlocks funcref reads; other element kinds need a NEW upstream symbol |
| `table_grow` | (none — wasm-c-api variant logs "not supported by host") | `WAMR-GAP` | file upstream WAMR for `wasm_runtime_grow_table_inst` |
| `table_set` | (none — same story as `table_grow`) | `WAMR-GAP` | file upstream WAMR for `wasm_runtime_set_table_elem` |
| `global_set` | `wasm_runtime_get_export_global_inst` + direct write to `wasm_global_inst_t.global_data` | `SDK-GAP +` | bump `wamr-sys` pin, then implement direct-struct-write path |
| `func_type_of` | `wasm_func_get_*` (ALREADY in v1.0.0) + missing `Function::get_inner_function()` in the SDK | `SDK-ACCESSOR-GAP` | patch `wamr-rust-sdk` fork to expose the raw handle, apply via workspace `[patch]` |

`lib.rs` per-method notes:

| method | current behavior |
|---|---|
| `instance_export_memory` | returns a handle to the module's default memory (the only case v1.0.0 exposes via `wasm_runtime_addr_app_to_native`); multi-memory guests need `wasm_runtime_get_memory` follow-up |
| `func_type_of` | returns empty `FuncType` — `SDK-ACCESSOR-GAP`; downstream callers fall back to `ffi::reflection::module_exports` |

**Upstream-issue filing candidates** (operator to file — not filed by this crate):

1. `bytecodealliance/wamr-rust-sdk`: expose `Function::get_inner_function() -> wasm_function_inst_t` (mirrors existing `Instance::get_inner_instance`). Unblocks `func_type_of`.
2. `bytecodealliance/wasm-micro-runtime`: add host-visible `wasm_runtime_grow_table_inst(inst, wasm_table_inst_t*, delta, init) -> bool`. Unblocks `table_grow`.
3. `bytecodealliance/wasm-micro-runtime`: add host-visible `wasm_runtime_set_table_elem(inst, wasm_table_inst_t*, idx, void*) -> bool` (with a companion `_get_table_elem` for non-funcref kinds). Unblocks `table_get` (fully) and `table_set`.
4. `bytecodealliance/wamr-rust-sdk`: cut a new tag (`v1.2.x`?) that vendors a wasm-micro-runtime rev including the memory-inst / table-inst / global-inst embedder surface. Unblocks `instance_export_{table,global}`, `memory_grow`, `memory_size_pages`, and `global_set` all at once.

Follow-up: `[`upstream_status`](src/ffi.rs)`'s legend-tagged constants
double as machine-readable inputs for the wamr-sys version-bump
follow-up landing.

### Blocker 2 — WAMR's global-native-registration import model

**Choice: pre-reserved dispatcher-callback pool at engine init.**

Path (a) from the ADR. WAMR's `wasm_runtime_register_natives` binds
host functions to `(module, name, signature)` tuples at runtime-init
time; there is no per-instantiate registration path. So the crate
reserves `DISPATCHER_POOL_SIZE = 256` unique native symbols at engine
init — named `wasmcm_dispatcher_0` through `wasmcm_dispatcher_255` —
each of which trampolines into a runtime-owned handler table keyed
by callback-id. See [`src/dispatcher.rs`](src/dispatcher.rs).

Pool-size reasoning: adapter-wasm-cm's canon opts produce at most one
callback per canon-lift-and-lower pair, and the runtime-guest today
tops out well below 100 concurrent bindings across every WAC-plug
composition we've measured. 256 gives 2.5× headroom without the
noise of dynamically resizing (WAMR has no unregister API before
2.0; we don't want to depend on it).

#### Blocker 2 status — create-side wired

`WamrEngine::create_host_func` / `create_host_func_ext` /
`create_host_func_async` now reserve a pool slot via
`DispatcherPool::reserve`, install the closure in a matching
`CallbackTable` slot, insert a `WamrFunctionRef::Callback { slot }`
into the funcs handle table, and return a live `FuncHandle`. Invoking
that handle via `HostEngine::call` dispatches back through the stored
closure (Narrow gets `args`; Ext / Async additionally receive the
engine as `&dyn HostEngine`). `release_func` reclaims the pool slot
and the callback-table entry alongside the funcs handle. Pool
exhaustion surfaces the ceiling in an `Error::UnsupportedFeature`
diagnostic that points back at `dispatcher.rs`, matching
`ReserveError::PoolExhausted`.

Test coverage in [`tests/smoke.rs`](tests/smoke.rs):

- `create_host_func_synthesizes_callable_handle` — narrow round trip
  through `call`.
- `create_host_func_ext_receives_engine_borrow` — widened surface
  reaches the engine via `&dyn HostEngine`.
- `create_host_func_async_dispatches_synchronously` — async arm
  passes through the same dispatch path.
- `create_host_func_pool_exhaustion_surfaces_ceiling` — 257th
  registration surfaces the pool ceiling.
- `release_func_reclaims_callback_pool_slot` — releasing a live
  handle frees its slot for reuse.

#### Follow-up work — WAMR-side trampoline

Still to land: the process-global `wasm_runtime_register_natives`
call for all 256 `wasmcm_dispatcher_N` symbols and the shared
`extern "C"` trampoline that looks up its slot id via
`wasm_runtime_get_function_attachment(exec_env)` (attachment is
`slot as *mut c_void`) and dispatches through the callback table.
The scaffolding is in place — [`ffi::native::register_native_symbol_pool`](src/ffi.rs)
wraps the C call, `WamrEngine::init_callback_pool` is the canonical
single call-site, and `instantiate` still rejects `ExternBinding::Func`
/ `ExternBinding::CoreFunc` imports at the top of the function so
callers cannot yet reach the un-wired trampoline path from a real
guest instantiation. Wiring the two ends together is the next landing.

Async caveat: WAMR v1.0.0 has no fiber / stack-switching support, so
Async callbacks MUST behave synchronously today (they are stored under
a distinct `CallbackEntry` arm for introspection but dispatch through
the same trampoline body as Ext). A future landing that wants true
async completion under WAMR will need to either require the callback
to block internally, or restructure the canon-lower path to yield
outside the WAMR call.

## Crate layout

```
hosts/wamr-cm/
├── Cargo.toml
├── README.md                   # <-- you are here
├── src/
│   ├── lib.rs                  # `WamrEngine` + `impl HostEngine` (ADR-014)
│   ├── resources.rs            # `WamrModule` / `WamrInstance` / ... body types
│   ├── dispatcher.rs           # Blocker 2 pool + handler table
│   └── ffi.rs                  # Blocker 1 wamr-sys FFI helpers
└── tests/
    └── smoke.rs                # compile-time + (feature-gated) runtime smokes
```

## Feature matrix

| Op                                | `default`             | `--features wamr`                                  |
|-----------------------------------|-----------------------|-----------------------------------------------------|
| `engine_capabilities`             | static WAMR-interp    | static WAMR-interp                                  |
| `compile`                         | `UnsupportedFeature`  | via SDK                                             |
| `instantiate`                     | `UnsupportedFeature`  | via SDK (no function-binding imports until Blocker-2 landing) |
| `instance_export_func`            | `UnsupportedFeature`  | via SDK                                             |
| `call`                            | `UnsupportedFeature`  | via SDK                                             |
| `func_type_of`                    | empty                 | empty (SDK does not expose the raw function handle) |
| `module_imports` / `_exports`     | empty                 | kind + module/name via `ffi::reflection`; type-detail = defaults |
| `instance_export_memory`          | `UnsupportedFeature`  | default memory via `ffi::addr` translation          |
| `instance_export_{table,global}`  | `UnsupportedFeature`  | `UnsupportedFeature` (no wamr-sys v1.0.0 surface)   |
| `memory_read` / `memory_write`    | `UnsupportedFeature`  | via `ffi::memory_read/write` (bounds-checked)       |
| `memory_grow` / `memory_size_pages` | 0 / `UnsupportedFeature` | 0 / `UnsupportedFeature` (no wamr-sys v1.0.0 surface) |
| `create_host_func{,_ext,_async}`  | `UnsupportedFeature`  | `UnsupportedFeature` (Blocker-2 pool wiring is TODO) |
| `table_*` / `global_*`            | `UnsupportedFeature`  | `UnsupportedFeature` (no wamr-sys v1.0.0 surface)   |
| `release_*`                       | ok — `HandleTable::remove` | ok                                             |

## Related

- [ADR-002](../../docs/decisions/ADR-002-core-engine-boundary.md) — the boundary this crate implements.
- [ADR-004](../../docs/decisions/ADR-004-adapter-emission-strategy.md) — the adapter-wasm-cm side.
- [ADR-013](../../docs/decisions/ADR-013-wamr-core-engine-port-scope.md) — this crate's original scoping doc (Blocker 3 superseded).
- [ADR-014](../../docs/decisions/ADR-014-provider-architecture.md) — the topology this crate now implements.
- [`adapters/wasmtime-core/`](../../adapters/wasmtime-core/) — the reference `HostEngine` impl on wasmtime.
- [`wasmos/crates/host-wamr/`](https://github.com/tegmentum/wasmos/tree/main/crates/host-wamr) — pattern reference for the WAMR singleton and thread-env idioms (this crate's dispatcher pool and Cargo shape are cribbed from it).
