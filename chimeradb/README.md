# ChimeraDB wasm-side crates

Partial extract of [tegmentum/chimeradb](https://github.com/tegmentum/chimeradb),
consolidated into wasmos on 2026-09-28 following the sqlink + ducklink pattern.

## What lives here

- `crates/chimera-orchestrator/` — the wasm component that
  bridges SQLite (via sqlink) and DuckDB (via ducklink).
  Compiled to `chimera_orchestrator.wasm` (wasm32-wasip2
  cdylib), then composed with the engine components via
  `wac` / `composectl` into ChimeraDB's runtime artifact.
- `crates/arrow-compression-stub/` — no-op provider for
  arrow-wasm's `compression-dispatcher` import, so arrow-wasm
  composes into the ChimeraDB graph without an external
  compression component.

## What lives on the native side

`~/git/chimeradb/` retains the native crates:

- `chimera-cli/` — the `chimera` binary users run.
- `chimera-host/` — drives the sqlink + ducklink hosts.
- `chimera-runner/` — runner integration.

## Cross-boundary rule

No Rust deps cross the wasmos/chimeradb ↔ ~/git/chimeradb
boundary. Shared surface is WIT contracts:

- `wit/deps/chimera-db/` — the orchestrator's own WIT world.
- `wit/deps/sqlite-extension/`, `wit/deps/duckdb-{component,extension}/`
  — engine-side contracts (sourced from the wasmos-nested
  sqlink + ducklink + arrow-wasm).
- `wit/deps/sys-compose/`, `wit/deps/compose-dynlink/` —
  wasmos-owned composition infrastructure.

The native side reads the built `.component.wasm` artifacts
at bundle-assembly time; wasmos owns their source. There's no
compile-time coupling between the two sides.

## Building

Standalone (from wasmos root):

```sh
cd chimeradb
cargo build --target wasm32-wasip2 --release
# Artifacts land at chimeradb/target/wasm32-wasip2/release/
#   chimera_orchestrator.wasm
#   arrow_compression_stub.wasm
```

ChimeraDB's `Makefile` bundle recipe (in ~/git/chimeradb/)
invokes the equivalent cargo build under this checkout to
produce the `.wasm` artifacts it then copies into `dist/`.
