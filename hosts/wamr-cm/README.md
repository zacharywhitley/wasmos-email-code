# `wasmcm-cm-host-wamr`

WAMR-backed implementation of the `wasmcm:host/core-engine@0.1.0` WIT
interface. Sibling of [`hosts/rust-cm`](../rust-cm/) (wasmtime) and
[`hosts/js-cm`](../js-cm/) (browser / Node); scoped by
[`ADR-013`](../../docs/decisions/ADR-013-wamr-core-engine-port-scope.md).

Status: **MVP scaffold**. The crate compiles with `--no-default-features`
(the default) on any Rust toolchain — no cmake, no WAMR C sources — and
returns `Error::Unsupported` from every op that would need the real
engine. The `wamr` feature swaps in `wamr-rust-sdk` bodies for the ops
the SDK can service; the remainder still returns `Unsupported` until
the missing SDK surface is filled in per Blocker 1 below.

## Design decisions (ADR-013 Blockers)

### Blocker 1 — `wamr-rust-sdk` is missing large chunks of the C API

**Choice: raw `wamr-sys` FFI in [`src/ffi.rs`](src/ffi.rs) for the
missing surface; `wamr-rust-sdk` for the covered surface.**

Path (b) from the ADR. Faster to ship; smaller cross-repo blast radius
than trying to land an upstream contribution first. The wrapped ops
today are `Module::from_vec`, `Instance::new_with_args`,
`Instance::find_export_func`, `Function::call`, and
`Function::param_count / result_count / param_types` (already merged
into the fork). Everything else lands in `src/ffi.rs` as a
`wasm-sys` `extern "C"` call routed through a minimal safe wrapper.

#### Blocker 1 status (as of the FFI expansion landing)

Grouped under [`src/ffi.rs`](src/ffi.rs):

| module | surface | status |
|---|---|---|
| `ffi` (top level) | `memory_read`, `memory_write` | landed — routes through `addr::guest_ptr_to_host_ptr` |
| `ffi::addr` | `guest_ptr_to_host_ptr`, `host_ptr_to_guest_ptr` | landed — wraps `wasm_runtime_addr_app_to_native` / `_addr_native_to_app` with `_validate_app_addr` / `_validate_native_addr` bounds checks |
| `ffi::reflection` | `module_imports`, `module_exports` | landed (kind + module/name); the v1.0.0 `wamr-sys` tag does NOT expose the detailed-type union, so type-detail is filled with defaults per `kind_to_external_type` in `lib.rs` |
| `ffi::reflection` | `function_type` | landed — `wasm_func_get_param_count / _result_count / _param_types / _result_types`. Caller must supply raw `wasm_function_inst_t`; the `wamr-rust-sdk::function::Function` handle does not expose it yet, so `func-type-of` in `lib.rs` still returns empty (upstream accessor needed). |
| `ffi::native` | `register_native_symbol_pool`, `unregister_native_symbol_pool` | landed — wraps `wasm_runtime_register_natives` / `_unregister_natives` for the [`crate::dispatcher::DispatcherPool`] wire-up |
| `ffi::table` | `find_export`, `get`, `set`, `grow`, `size`, `type_of`, `copy`, `fill` | stubs returning `FfiError::WamrCall` naming the specific missing v1.0.0 symbol (`wasm_runtime_get_export_table_inst`, `wasm_table_inst_t.cur_size`, …) — no wamr-sys v1.0.0 surface at all |
| `ffi::global` | `find_export`, `get`, `set`, `type_of` | same status as `ffi::table` — v1.0.0 `wamr-sys` has no `wasm_global_inst_t` surface |
| `ffi` (top level) | `memory_grow`, `memory_size_pages` | still `UnsupportedFeature` — `wasm_runtime_enlarge_memory` / `_get_current_memory_size` not present in v1.0.0 |
| `lib.rs` | `instance-export-memory` | returns a handle to the module's default memory (the only case wamr-sys v1.0.0 exposes reliably); multi-memory guests need `wasm_runtime_get_memory` follow-up |
| `lib.rs` | `instance-export-{table,global}` | still `UnsupportedFeature` — pending the missing wamr-sys accessors above |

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

Overflow behavior: allocating the 257th callback returns
`Error::Unsupported` with a diagnostic naming the pool ceiling and
pointing at this file. That surfaces the overflow as a clean linker
error at the top of `Host::instantiate` rather than a nested trap
mid-execution.

### Blocker 3 — WAMR does not run components

**Choice: wasmtime-shim topology.**

Path (A) from the ADR. This crate depends on `wasmtime` (non-optional)
purely as a Component Model composition tool: wasmtime parses
`adapter-wasm-cm.wasm`, extracts the inner core modules and their
linking metadata, and hands cores to WAMR for execution.

Rationale: preserves the `wasmcm:host/core-engine` WIT contract
exactly as `hosts/rust-cm` does, at the price of a wasmtime dep in
the WAMR-embedded target. For the true IoT class of embedder that
picked WAMR *because* it wanted to avoid wasmtime, path (B) — a
"flatten-CM-to-core" pipeline that pre-lifts imports to raw core
calls — is queued as a follow-up (see ADR-004 Layer 3 in wasmos).

## Crate layout

```
hosts/wamr-cm/
├── Cargo.toml
├── README.md                   # <-- you are here
├── src/
│   ├── lib.rs                  # `WamrCoreEngineHostView` + wit-bindgen wiring
│   ├── resources.rs            # `WamrModule` / `WamrInstance` / ... handles
│   ├── dispatcher.rs           # Blocker 2 pool + handler table
│   └── ffi.rs                  # Blocker 1 wamr-sys FFI helpers
├── wit/                        # copy of workspace WIT + local world
└── tests/
    └── smoke.rs                # compile-time and (feature-gated) runtime smokes
```

## Feature matrix

| Op                                | `default`             | `--features wamr`                                  |
|-----------------------------------|-----------------------|-----------------------------------------------------|
| `query-engine-capabilities`       | static WAMR-interp    | static WAMR-interp                                  |
| `compile`                         | `Unsupported`         | via SDK                                             |
| `instantiate`                     | `Unsupported`         | via SDK (imports MVP)                               |
| `instance-export-func`            | `Unsupported`         | via SDK                                             |
| `call`                            | `Unsupported`         | via SDK                                             |
| `func-type-of`                    | empty                 | empty (SDK does not expose the raw function handle) |
| `module-imports` / `-exports`     | empty                 | kind + module/name via `ffi::reflection`; type-detail = defaults |
| `instance-export-memory`          | `Unsupported`         | default memory via `ffi::addr` translation          |
| `instance-export-{table,global}`  | `Unsupported`         | `Unsupported` (no wamr-sys v1.0.0 surface)          |
| `memory-read` / `memory-write`    | `Unsupported`         | via `ffi::memory_read/write` (bounds-checked)       |
| `memory-grow` / `memory-size-pages` | `Unsupported`       | `Unsupported` (no wamr-sys v1.0.0 surface)          |
| `table-*` / `global-*`            | `Unsupported`         | `Unsupported` (no wamr-sys v1.0.0 surface)          |

## Related

- [ADR-002](../../docs/decisions/ADR-002-core-engine-boundary.md) — the WIT contract this crate implements.
- [ADR-004](../../docs/decisions/ADR-004-adapter-emission-strategy.md) — the adapter-wasm-cm side.
- [ADR-013](../../docs/decisions/ADR-013-wamr-core-engine-port-scope.md) — this crate's scoping doc.
- [`hosts/rust-cm/`](../rust-cm/) — the wasmtime reference implementation.
- [`wasmos/crates/host-wamr/`](https://github.com/tegmentum/wasmos/tree/main/crates/host-wamr) — pattern reference for the WAMR singleton and thread-env idioms (this crate's dispatcher pool and Cargo shape are cribbed from it).
