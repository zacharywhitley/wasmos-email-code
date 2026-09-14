# wasmos-embedder — Node proof harness

This example loads `wasmcm_runtime_guest.wasm` as a **raw core-Wasm module** via
Node's built-in `WebAssembly.instantiate`, binding `wasmos:host/transport@0.1.0`
and `wasmos:host/embedder-callbacks@0.1.0` at the JS closure level. Same shape as:

- **JVM Endive** — `wasm-cm/adapters/endive/…/WasmcmRuntimeGuestLoader.java` loads
  the raw runtime-guest bytes via Chicory and binds the same WIT module names.
- **Rust `hosts/rust`** — same shape via `wasmtime::Linker::func_wrap`.
- **WAMR / MCU / any core-only engine** — same pattern.

**jco is not used**. jco is what WasmCM replaces on the JS side: it specialises
a component into bespoke JS + core-Wasm glue per component. Under ADR-009 the
runtime-guest IS the portable executor — it consumes componentized inputs
natively via its own CM implementation, so a JS host just needs to load the
raw runtime-guest once and hand it the sandwich (or any other component) as
bytes.

## Files

- `src/wasmcm-runtime-guest-loader.mjs` — hand-written loader that (a) reads the
  raw runtime-guest blob, (b) builds the imports object, (c) instantiates via
  Node's built-in `WebAssembly.Instance`, and (d) exposes a thin driver over
  the raw C-ABI exports (`wasmcm_parse_v2`, `wasmcm_register_host_provider`,
  `wasmcm_instantiate_with_imports_v2`, `wasmcm_call_export_v2`).
- `src/transport-impl.mjs` — 40+ primitives implementing
  `wasmos:host/transport@0.1.0` against Node's built-in `WebAssembly.*` API.
- `src/embedder-callbacks-impl.mjs` — `wasmos:host/embedder-callbacks@0.1.0`
  router registry.
- `src/harness.mjs` — the sandwich receipt: registers wasip2:host/primitives +
  wasi:io/poll providers, instantiates `wasi-rs/dist/sandwich.component.wasm`,
  calls `elapsed`, asserts `elapsed > 0 && clock_monotonic_calls >= 1`.

## Run

Requires `wasm-cm` and `wasi-rs` sibling checkouts built (produces
`wasmcm_runtime_guest.wasm` and `sandwich.component.wasm` respectively).

```
npm install
npm test
```

Expected output:

```
- wit-js-bindgen exports instantiate() (async fn) ... ok
- raw runtime-guest bytes are a core-Wasm module (layer=0) ... ok
- boot raw runtime-guest via Node WebAssembly.Instance ... ok
- end-to-end: sandwich_sketch — elapsed > 0 && clock_monotonic_calls >= 1 ...
    WASMCM_SANDWICH_OK=elapsed=19058959 clock_monotonic_calls=1
ok
```

The `WASMCM_SANDWICH_OK` receipt matches the JVM
(`WasmcmFullSandwichTest.sandwichSketch`) and Rust CM
(`hosts/rust-cm/tests/sandwich.rs::sandwich_sketch`) lanes verbatim — same
callback chain, same value magnitude range.
