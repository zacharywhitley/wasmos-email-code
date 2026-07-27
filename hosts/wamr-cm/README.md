# `wasmcm-cm-host-wamr`

WAMR-backed [`wasmcm_host_api::HostEngine`](../../crates/wasmcm-host-api/src/engine.rs)
implementation. Sibling of [`adapters/wasmtime-core`](../../adapters/wasmtime-core/)
(wasmtime as a Core-engine) and [`hosts/js-cm`](../js-cm/) (browser /
Node); scoped by [`ADR-014`](../../docs/decisions/ADR-014-provider-architecture.md).

Status: **MVP scaffold**. The crate compiles with `--no-default-features`
(the default) on any Rust toolchain — no cmake, no WAMR C sources — and
returns `Error::UnsupportedFeature` from every op that would need the
real engine. The `wamr` feature swaps in `wamr-rust-sdk` bodies for the
ops the SDK can service; the remainder still returns
`UnsupportedFeature` until the missing SDK surface is filled in per
Blocker 1 below.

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

#### Blocker 1 status (as of the ADR-014 refactor)

Grouped under [`src/ffi.rs`](src/ffi.rs):

| module | surface | status |
|---|---|---|
| `ffi` (top level) | `memory_read`, `memory_write` | landed — routes through `addr::guest_ptr_to_host_ptr` |
| `ffi::addr` | `guest_ptr_to_host_ptr`, `host_ptr_to_guest_ptr` | landed — wraps `wasm_runtime_addr_app_to_native` / `_addr_native_to_app` with `_validate_app_addr` / `_validate_native_addr` bounds checks |
| `ffi::reflection` | `module_imports`, `module_exports` | landed (kind + module/name); the v1.0.0 `wamr-sys` tag does NOT expose the detailed-type union, so type-detail is filled with defaults per `kind_to_external_type` in `lib.rs` |
| `ffi::reflection` | `function_type` | landed — `wasm_func_get_param_count / _result_count / _param_types / _result_types`. Caller must supply raw `wasm_function_inst_t`; the `wamr-rust-sdk::function::Function` handle does not expose it yet, so `HostEngine::func_type_of` in `lib.rs` still returns empty (upstream accessor needed). |
| `ffi::native` | `register_native_symbol_pool`, `unregister_native_symbol_pool` | landed — wraps `wasm_runtime_register_natives` / `_unregister_natives` for the [`dispatcher::DispatcherPool`] wire-up |
| `ffi::table` | `find_export`, `get`, `set`, `grow`, `size`, `type_of`, `copy`, `fill` | stubs returning `FfiError::WamrCall` naming the specific missing v1.0.0 symbol (`wasm_runtime_get_export_table_inst`, `wasm_table_inst_t.cur_size`, …) — no wamr-sys v1.0.0 surface at all |
| `ffi::global` | `find_export`, `get`, `set`, `type_of` | same status as `ffi::table` — v1.0.0 `wamr-sys` has no `wasm_global_inst_t` surface |
| `ffi` (top level) | `memory_grow`, `memory_size_pages` | still `UnsupportedFeature` — `wasm_runtime_enlarge_memory` / `_get_current_memory_size` not present in v1.0.0 |
| `lib.rs` | `instance_export_memory` | returns a handle to the module's default memory (the only case wamr-sys v1.0.0 exposes reliably); multi-memory guests need `wasm_runtime_get_memory` follow-up |
| `lib.rs` | `instance_export_{table,global}` | still `UnsupportedFeature` — pending the missing wamr-sys accessors above |

Follow-up: every helper landed here gets an upstream
`wamr-rust-sdk` / `wamr-sys` ticket per ADR-013 Enforcement point 3.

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

Follow-up work: `WamrEngine::create_host_func` /
`create_host_func_ext` / `create_host_func_async` currently return
`UnsupportedFeature`. Wiring them to reserve a pool slot, register the
`wasmcm_dispatcher_N` native symbol against a stable `extern "C"`
trampoline that looks up the closure from a `RwLock`-guarded table,
and mint a fresh `FuncHandle` is the next landing on this crate.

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
