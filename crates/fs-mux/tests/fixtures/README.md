# fs-mux integration test fixtures

The `end_to_end_smoke_two_backends` case in `tests/routing.rs` drives the
mux composed with two adapter-wrapped wasi:filesystem backends. It gates
itself on `composed.wasm` in this directory: run the recipe below to
produce it, then rerun `cargo test -p fs-mux --test routing`. On a bare
checkout without the fixture the smoke case skips cleanly (still exits 0)
so plain `cargo test` stays green.

## Build the fixture

From the repo root:

```
# 1. Build the mux + both backend adapters for wasm32-wasip2.
cargo component build -p fs-mux            --target wasm32-wasip2
cargo component build -p backend-a-adapter --target wasm32-wasip2
cargo component build -p backend-b-adapter --target wasm32-wasip2

# 2. Compose them into one component that exports wasi:filesystem
#    aggregated across both backends. The recipe lives in
#    crates/fs-mux/compose-test.wac; it wires:
#
#      backend-a-adapter (mux:fs/backend-a) -.
#                                            +--> fs-mux --> exports wasi:filesystem
#      backend-b-adapter (mux:fs/backend-b) -'
#
#    Both adapters' wasi:filesystem imports are left unfulfilled at this
#    layer -- wac merges them so the resulting component takes ONE
#    wasi:filesystem import from the host, which the wasmtime-side test
#    satisfies with a preopened temp dir.
wac compose crates/fs-mux/compose-test.wac \
  -d mux:fs=target/wasm32-wasip1/debug/fs_mux.wasm \
  -d mux:backend-a-adapter=target/wasm32-wasip1/debug/backend_a_adapter.wasm \
  -d mux:backend-b-adapter=target/wasm32-wasip1/debug/backend_b_adapter.wasm \
  -o crates/fs-mux/tests/fixtures/composed.wasm

# 3. Run the smoke test. It asserts (a) both /a and /b are visible in
#    aggregated preopens, (b) `open-at` under /a routes to a valid
#    descriptor via the mux -> adapter -> host chain, (c) cross-backend
#    `rename-at` short-circuits with error-code::cross-device.
cargo test -p fs-mux --test routing end_to_end_smoke_two_backends -- --nocapture
```

Note: `cargo component build --target wasm32-wasip2` emits its artifacts
under `target/wasm32-wasip1/debug/` (cargo-component 0.21 quirk -- the
wasm binary is wasip1 in shape and gets promoted to a wasip2 component by
the tool). Passing `--release` puts them under `.../release/`.

## What the composed component looks like

`wasm-tools component wit composed.wasm` returns:

```
world root {
  import wasi:io/error@0.2.12;
  import wasi:io/streams@0.2.12;
  import wasi:clocks/wall-clock@0.2.12;
  import wasi:filesystem/types@0.2.12;         // <- host provides
  import wasi:filesystem/preopens@0.2.12;      // <- host provides
  import mux:fs/backend-types@0.1.0;           // <- types-only, auto-instantiated
  import wasi:cli/*@0.2.3;

  export wasi:filesystem/types@0.2.12;         // <- mux's aggregated view
  export wasi:filesystem/preopens@0.2.12;
}
```

The two `mux:fs/backend-a` and `mux:fs/backend-b` imports the mux would
otherwise have are fully satisfied by the adapters at compose time -- no
trace of them remains at the composed component's boundary.

## Regenerating after a mux WIT change

Both adapters vendor a copy of `mux.wit` in their `wit/deps/`. If you edit
`crates/fs-mux/wit/world.wit`, refresh them:

```
cp crates/fs-mux/wit/world.wit crates/backend-a-adapter/wit/deps/mux.wit
cp crates/fs-mux/wit/world.wit crates/backend-b-adapter/wit/deps/mux.wit
```

then rebuild the three components and recompose.

## When the fixture doesn't exist

`cargo test -p fs-mux --test routing` skips `end_to_end_smoke_two_backends`
with a clear one-line explanation and passes. The test message points here
so a fresh contributor can build the fixture. This matches the wasmos
`e2e-audit-wasm` skip-if-missing pattern.
