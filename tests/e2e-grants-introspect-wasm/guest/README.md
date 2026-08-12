# ADR-0026 §F.6e workload end-to-end guest

wit-bindgen'd wasm-guest that imports `wasmcm:host/grants-introspect@0.1.0`
and calls `has-grant` + `list-grants` from inside a WasmCm sandbox.
Consumed by `tests/adr_0026_f6e_workload_e2e.rs`.

See the parent test's module docstring
(`tests/adr_0026_f6e_workload_e2e.rs`) for the XFAIL context — the
guest works, but the wasmos rust host's
`wasmos:host/transport@0.1.0::host-create-host-func-suspending`
handler is a "MINIMAL reproducer" that doesn't actually wire callback
dispatch. Fixture is here + ready for the day that infra lands.

## Build recipe

```bash
# Build the core module (wasm32-unknown-unknown — NOT wasip2, since
# the wasm-cm F.4b arm doesn't wire WASI and we need a minimal set
# of top-level imports).
cargo build \
  --release \
  --target wasm32-unknown-unknown \
  --manifest-path tests/e2e-grants-introspect-wasm/guest/Cargo.toml

# Componentize (wit-component wraps the core module with the WIT-
# declared imports/exports).
wasm-tools component new \
  tests/e2e-grants-introspect-wasm/guest/target/wasm32-unknown-unknown/release/wasmcm_grants_e2e_wasm_guest.wasm \
  -o tests/e2e-grants-introspect-wasm/fixtures/workload.component.wasm
```

## Why wasm32-unknown-unknown, not wasip2

Building with `wasm32-wasip2` pulls WASI imports (wasi:io/poll,
wasi:clocks/monotonic-clock, wasi:io/error, wasi:io/streams) via
the Rust std library. The wasm-cm runtime's silent-typo guard on
imports rejects any component-declared name the caller doesn't
supply — either the F.4b arm would need to wire all of WASI as
providers, or the guest side needs to keep its declared-imports
set minimal. wasm32-unknown-unknown produces a component whose only
declared import is `wasmcm:host/grants-introspect@0.1.0`.

## When the runtime infra lands

Flip `SKIP_UNTIL_INFRA_LANDS` in
`tests/adr_0026_f6e_workload_e2e.rs` to `false`. The test's positive
path already contains the assertion on the expected summary string
the guest returns.
