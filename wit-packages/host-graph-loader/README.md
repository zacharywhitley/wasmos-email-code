# host:graph-loader — neutral WIT package

The interface definition for `host:graph-loader@0.1.0` — the Tiered VM
(tvm-wasm, NOT Apache TVM) file-into-region loader capability that wasm
providers import when they need to trigger a `.pte` (or other model
blob) load into a host-side Tiered VM region without holding a
filesystem preopen themselves.

Sibling to `host:executorch-runtime@0.1.0` at the Layer-1 primitive
level in ADR-0004 terms. Wired against the same tvm-wasm
`SharedTvmHost` so a handle produced here can be handed to
`host:executorch-runtime/runtime.session::load-by-handle` on the other
side of the same host state.

## Ownership split (per `docs/wasmos-integration-plan.md` §5, Q1)

This directory ships **the WIT and nothing else**. The reference
implementation lives in cognition today:

- **cognition** — provides the implementation in
  `crates/executorch-runtime-native/src/graph_loader.rs` (native
  `wasmtime::component::Linker` registration against the crate's
  existing `stream_model_into_region` helper, which reads a file into
  a fresh `BlobArena` region on `SharedTvmHost` and returns the
  packed `tvm-core::Handle`). Landed as Phase 3 sub-item B.2 of
  `docs/tvm-tiered-vm-integration-plan.md`.

## Layout

```
wit-packages/
  host-graph-loader/
    wit/
      graph-loader.wit  — the package definition (source of truth)
    README.md           — this file
```

Cognition's `wit/deps/host-graph-loader/graph-loader.wit` is a symlink
to the file above so cargo-component path-deps and
`wasmtime::component::bindgen!(path = "../../wit")` continue to resolve
the interface through the existing `wit/deps/` walk. Same neutral-
package + symlink pattern as `host:executorch-runtime@0.1.0` and
`host:tvm-runtime@0.1.0`.

## Naming discipline

Cognition has TWO things named "TVM". This interface is the **tvm-wasm
(Tiered Virtual Memory)** variant — NOT Apache TVM (the ML compiler at
`~/git/tegmentum/tvm-rt-wasm`, cognition's VITS decoder lane). See
`docs/tvm-tiered-vm-integration-plan.md` "Naming — read this first"
for the load-bearing disambiguation. Every "TVM" reference in the
package's docstrings qualifies as "tvm-wasm (Tiered VM), NOT Apache
TVM."

## Wiring

The primitive is registered by an embedder that already carries a
`SharedTvmHost` on its host state (the same one satisfying
`host:executorch-runtime/runtime.session::load-by-handle`). The
canonical wiring in Rust looks like:

```ignore
use executorch_runtime_native::{
    add_executorch_runtime_to_linker, add_graph_loader_to_linker,
    ExecutorchRuntimeCtx, GraphLoaderCtx,
};

fn executorch_ctx(s: &mut HostState) -> ExecutorchRuntimeCtx<'_> {
    ExecutorchRuntimeCtx {
        table: &mut s.table,
        tvm_host: Some(&s.tvm_host),
    }
}
fn graph_loader_ctx(s: &mut HostState) -> GraphLoaderCtx<'_> {
    GraphLoaderCtx { tvm_host: &s.tvm_host }
}

add_executorch_runtime_to_linker(&mut linker, executorch_ctx)?;
add_graph_loader_to_linker(&mut linker, graph_loader_ctx)?;
```

Both `add_*_to_linker` calls target the same `Linker<HostState>` and
the same `SharedTvmHost` on host state. Wiring them against different
`SharedTvmHost` instances is a silent-corruption bug — the handle
returned by `load-into-tvm` would decode to a dead region on the
Layer-1 primitive side.

## Positioning inside ADR-0004

Layer-1 primitive, same tier as `host:executorch-runtime`,
`host:onnx-runtime`, `host:tvm-runtime`. Callers do not use it
directly for portability — they use it in tandem with a Layer-1
runtime primitive that accepts a Tiered VM handle:

- `host:executorch-runtime/runtime.session::load-by-handle` — landed
  Phase 3 sub-item A' (2026-08-15).
- Future ORT / Apache TVM sibling verbs — deferred until a caller
  motivates them (plan doc §Phase 6 follow-ups).

See `docs/tvm-tiered-vm-integration-plan.md` §6.6 "Two callers —
where the handle comes from" for the design frame.
