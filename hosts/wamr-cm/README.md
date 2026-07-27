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
into the fork). Everything else — `module-imports`, `module-exports`,
`instance-export-{memory,table,global}`, `memory-*`, `table-*`,
`global-*` — is a `wasm-sys` `extern "C"` call routed through
[`src/ffi.rs`](src/ffi.rs) with a minimal safe wrapper.

Follow-up: every helper landed here gets an upstream
`wamr-rust-sdk` ticket per ADR-013 Enforcement point 3.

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

| Op                                | `default`             | `--features wamr`       |
|-----------------------------------|-----------------------|--------------------------|
| `query-engine-capabilities`       | static WAMR-interp    | static WAMR-interp       |
| `compile`                         | `Unsupported`         | via SDK                  |
| `instantiate`                     | `Unsupported`         | via SDK (imports MVP)    |
| `instance-export-func`            | `Unsupported`         | via SDK                  |
| `call`                            | `Unsupported`         | via SDK                  |
| `func-type-of`                    | `Unsupported`         | via SDK                  |
| `module-imports` / `-exports`     | `Unsupported`         | `Unsupported` (Blocker 1)|
| `instance-export-{memory,table,global}` | `Unsupported`   | `Unsupported` (Blocker 1)|
| `memory-*` / `table-*` / `global-*` | `Unsupported`       | `Unsupported` (Blocker 1)|

## Related

- [ADR-002](../../docs/decisions/ADR-002-core-engine-boundary.md) — the WIT contract this crate implements.
- [ADR-004](../../docs/decisions/ADR-004-adapter-emission-strategy.md) — the adapter-wasm-cm side.
- [ADR-013](../../docs/decisions/ADR-013-wamr-core-engine-port-scope.md) — this crate's scoping doc.
- [`hosts/rust-cm/`](../rust-cm/) — the wasmtime reference implementation.
- [`wasmos/crates/host-wamr/`](https://github.com/tegmentum/wasmos/tree/main/crates/host-wamr) — pattern reference for the WAMR singleton and thread-env idioms (this crate's dispatcher pool and Cargo shape are cribbed from it).
