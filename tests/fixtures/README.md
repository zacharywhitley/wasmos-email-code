# tests/fixtures/

Hand-authored fixtures for the wit-js-bindgen test suite. Three
subdirectories:

- `wat/` — hand-authored WebAssembly text sources + generation
  recipes for the binaries in `wasm/`. See
  [`wat/README.md`](wat/README.md) for the per-fixture regeneration
  flow.
- `wasm/` — checked-in .wasm binaries derived from the WATs (or from
  external compose tools like `wac plug`). Checked in so CI can run
  without wasm-opt / wac / Rust guest toolchains.
- `*.wit` (top-level) — WIT worlds referenced by the emit-only tests
  (parse + typegen only; no wasm bytes needed).

## Pre-asyncified companion (PR3.5d)

`wasm/99-jspi-async-import.asyncify.wasm` is the pre-Asyncify-
instrumented companion to `wasm/99-jspi-async-import.wasm`, used by
`tests/asyncify/run-consumer.mjs` (and the future `run-implementer.mjs`
harness once PR3.5b lands the Implementer wrap-site refactor). Full
generation recipe is documented under the
[`wat/README.md` "99-jspi-async-import.asyncify.wasm"
section](wat/README.md#99-jspi-async-importasyncifywasm--pre-asyncified-consumer-companion-pr35d).

Fixture drift on Binaryen upgrades is a known risk (see PR 3.5 design
Risks §Pre-asyncified fixture) — regenerate in a dedicated commit
each time the pinned wasm-opt version changes and verify the
round-trip test still passes.
