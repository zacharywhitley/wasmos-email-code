# Wasmtime-core Adapter

Rust adapter — will join the Cargo workspace when scaffolded.

Implements `wasmcm:host/core-engine@0.1.0` on top of Wasmtime's
**core** `Module` / `Store` API. Wasmtime's native Component Model
support (`Component`, `Linker::instance` on component-typed things,
etc.) is deliberately unused — the goal is to prove WasmCM works
against a mature core-Wasm engine independently of Endive.

Why:

- Mature engine for debugging WasmCM without also debugging Endive.
- Native Wasmtime Component execution remains available in the same
  process for use as the differential-testing oracle (plan §23).

Status: not scaffolded. Milestone 2 target.
