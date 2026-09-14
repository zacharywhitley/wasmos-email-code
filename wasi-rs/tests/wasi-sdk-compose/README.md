# wasi-sdk compose-guard

CI fixture that validates the `wasi-p2-*-cm` shim ecosystem composes
cleanly against a wasi-sdk-emitted wasip2 sample.

## What it catches

- WIT-shape drift between our shim exports and what wasi-sdk emits
  (missing methods, renamed types, package-version mismatches).
- Build-target regressions: the recipe forces `wasm32-unknown-unknown`
  so a stray `wasm32-wasip2` shim build that pulls in Rust std's own
  `wasi:io/*@0.2.9` imports would fail composition.

## What it does NOT catch

- Runtime behavior — the composed component is validated, not executed.
  End-to-end runtime coverage lives in the wasm-cm / wasmos workload
  tests that consume `dist/*.component.wasm` from this repo.

## Running locally

```
WASI_SDK_PATH=/path/to/wasi-sdk-33.0-arm64-macos just ci-check-wasi-sdk-compose
```

`WASI_SDK_PATH` must point to a wasi-sdk installation whose `bin/clang`
supports `--target=wasm32-wasip2`. wasi-sdk 33+ does; earlier versions
require an external adapter step this fixture does not model.

## Layout

- `sample.c` — canonical broad-coverage C program. Deliberately touches
  stdio, filesystem, clocks, random, and env/args so wasi-sdk emits the
  full-breadth import set.
- `compose.wac` — WAC compose script that wires every shim's inter-shim
  imports and plugs the shims into the sample.
