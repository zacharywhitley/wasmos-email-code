# To the girder team

The ADR-0029 wasmos runtime-abstraction arc landed
(2026-08-30). Two threads to coordinate on.

## Girder consumer refactor — ready when you are

All wasmos-side primitives landed at Phase 6.5.a-d — the
girder-runtime TVM path can migrate at your pace. Migration
guide:
`docs/design/runtime-abstraction/phase-6-5-girder-migration-guide.md`.

The primitives cover:

- **Core-module direct calls** — `CoreValue` +
  `ModuleInstance::call_function` (Phase 6.5).
- **Host-fn imports** — `CoreImports` + `CoreImportFn` (Phase
  6.5.a).
- **Shared memory** — `SharedMemoryImports` +
  `SharedMemory::read` / `::write` (Phase 6.5.b).
- **Girder-shape composite** — proves the three above compose
  in one instantiation (Phase 6.5.c; runnable via `just
  girder-shape-example`).

Migration disposition is per Phase 4.6.a G2 —
`wasmos-girder-continuity` stays as a wasmtime-native bridge
crate by design; the abstraction is available for future
peer-repo bridges (WAMR-girder, etc.) if you want them.

## The tvm-wasm dependency

Separately, tvm-wasm's D2 in-place rewrite (see
`phase-6-9-tvm-wasm-recon.md`) has a **2-3 session girder-side
pickup** after tvm-wasm migrates. That's when girder switches
from consuming `tvm-wasmtime` (wasmtime-shaped API) to
consuming the migrated `tvm-wasm-wasmos`. Sequenced after
tvm-wasm's own migration lands.

## Perf discipline for the TVM path

The girder-runtime TVM path is the perf-sensitive workload
this abstraction was designed around. Before merging any
girder-side change that touches the shared-memory + host-fn
import composite, run:

    just perf-report

Or for cross-runtime comparison (requires CMake + clang for
the WAMR C library):

    cargo run --release -p wasmos-runtime-perf --features wamr

The Phase 6.9 tvm-wasm recon flagged a potential CoreImports
vtable-vs-monomorphised concern; the harness catches >10%
macroscopic regressions.

## Coordination note

Same divergent-rev discipline as ducklink — run `cargo check
--workspace` on girder after any migration touches the
`[patch]` block target. Long-term fix (crates.io publish) is
in the operator's queue.
