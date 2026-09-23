# wasmos capability consumer matrix

**Date opened**: 2026-09-17
**Status**: workload-trace record. Not part of the API surface.
**Audience**: adapter developers, capability-negotiation
consumers, anyone deciding whether a capability is
provisionally-scoped or load-bearing.

This doc records which primary consumers (as of the 2026-09-17
API-surface-discipline pass) drive each well-known capability
in `runtime/api/src/capability.rs`. It is the driver-trace that
used to live in the capability slug docstrings; per
`api-surface-discipline.md` the API surface itself no longer
names consumers.

Consumer names here are illustrative only — a capability's
contract is defined by its docstring on the slug constant, not
by which consumer happens to use it today.

## Core WebAssembly feature caps

| Capability | Primary consumers |
|---|---|
| `wasm:component-model` | every consumer in the tree |
| `wasm:exceptions` | ducklink, wasmos, girder |
| `wasm:reference-types` | wasm-cm, tvm-wasm; required by girder via `gc` feature |
| `wasm:gc` | wasm-cm, tvm-wasm, girder (feature-enabled); actively used only in wasmos (`StructType`, `ArrayType`, `Collector::*`) |
| `wasm:threads` | girder, wasm-cm, tvm-wasm |
| `wasm:multi-memory` | tvm-wasm |
| `wasm:bulk-memory` | universal, via wasi transitively |
| `wasm:memory64` | (declared; no primary consumer today) |
| `wasm:stack-switching` | `tests/wasm-cm-parse-suite` |

## WASI caps

| Capability | Primary consumers |
|---|---|
| `wasi:p2` | universal except tvm-wasm |
| `wasi:p3` | reserved for the edge adapter; no LTS impl |
| `wasi:http` | ducklink (via `wasmtime_wasi_http`); wasmos routes HTTP through its own `wasmos:host/http` interface |
| `wasi:sockets` | none today; declared for capability-negotiation surface |
| `wasi:filesystem` | universal |

## wasmos-owned semantic caps

| Capability | Primary consumers |
|---|---|
| `wasmos:async` | girder, wasmos, datalink; ducklink is fully sync but still receives async-capable runtimes (async is a superset of sync) |
| `wasmos:fuel` | zero consumers today; placeholder for future opt-in |
| `wasmos:epoch-interruption` | girder (cooperative actor scheduling) |
| `wasmos:resource-limits` | girder (3 impls on public structs), wasmos (`StoreLimits` in `internal.rs`) |
| `wasmos:pooling-allocator` | girder (9 knobs), wasmos-runtime-provider |
| `wasmos:continuation` | girder actor-loop pattern |
| `wasmos:compile-cache` | ducklink (`Cache::from_file`, `precompile_component`) |
| `wasmos:backtrace` | wasmos (`host_wasmtime_misc.rs`) |
| `wasmos:profiling` | wasmos |
| `wasmos:shared-memory` | girder (TVM shared-region), wasmos (host-invocation) |
| `wasmos:cooperative-preemption` | wasm-continuity-preemption-wasmtime |
| `wasmos:shared-memory-imports` | wasmtime adapters; wire host-allocated shared memory as guest import |
| `wasmos:memory-view` | consumers wanting zero-copy `&[u8]`/`&mut [u8]` into guest linear memory |
| `wasmos:consumer-state` | consumers with `Store<T>`-shaped per-instance host state |
| `wasmos:module-instance-memory` | consumers walking guest data structures via copy-based read/write |
| `wasmos:module-instance-call-indirect` | consumers dispatching through guest-owned function tables |
| `wasmos:jit-install-into-table` | callback-scope dynamic wasm-code loading (guest-triggered installs) |
| `wasmos:dylink-pair` | wasi-sdk PIC hosting; any consumer instantiating peer + guest PIC modules against a shared store |

## How to update

New capability lands → add a row above with its primary
consumer(s). Consumer disappears → remove or update the row.
This table is trace, not spec — treat it as living
documentation, not as a contract.
