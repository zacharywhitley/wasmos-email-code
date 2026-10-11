# host:executorch-runtime — neutral WIT package

The interface definition for `host:executorch-runtime@0.1.0` — the
ADR-0004 Layer-1 primitive that wasm providers import when they need
to execute PyTorch ExecuTorch `.pte` (PyTorch Edge) programs on a
native ExecuTorch C++ runtime provided by the embedder. Third sibling
to `host:onnx-runtime@0.1.0` and `host:tvm-runtime@0.1.0`; same shape
rules, ExecuTorch mechanics instead of ORT / TVM mechanics.

## Ownership split (per `docs/wasmos-integration-plan.md` §5, Q1)

This directory ships **the WIT and nothing else**. The runtime
implementation is not shipped from here; it is provided by whichever
host is going to satisfy the import. One reference implementation
lives in cognition today:

- **cognition** — provides the implementation in
  `crates/executorch-runtime-native/` (native `wasmtime::component::
  Linker` registration against the ExecuTorch C++ runtime via the
  `executorch` Rust crate v0.12.0, which wraps ExecuTorch C++ 1.4.0
  through `cxx` bindings). `crates/wasi-nn-executorch-component/` and
  `crates/inference-provider-executorch/` are the wasm-side
  provider components that import this WIT.

## Layout

```
wit-packages/
  host-executorch-runtime/
    wit/
      executorch-runtime.wit  — the package definition (source of truth)
    README.md                 — this file
```

Cognition's `wit/deps/host-executorch-runtime/executorch-runtime.wit`
is a symlink to the file above so cargo-component path-deps and
`wasmtime::component::bindgen!(path = "../../wit")` continue to resolve
the interface through the existing `wit/deps/` walk.

## Positioning inside ADR-0004

`host:executorch-runtime` is the C++-edge Layer-1 primitive, third
sibling to `host:onnx-runtime` and `host:tvm-runtime`. Callers do not
use it directly for portability — they call either:

- The standard `wasi:nn@0.2.0-rc-2024-10-28` interface, satisfied by
  `crates/wasi-nn-executorch-component/`, or
- The portable `tegmentum:ai/inference` interface, satisfied by
  `crates/inference-provider-executorch/`.

Both satisfiers import this primitive; each does its own
name↔position mapping, error-arm translation, and session cache. See
`docs/host-executorch-runtime-plan.md` for the design.

## Differences vs. `host:onnx-runtime` and `host:tvm-runtime`

The three primitives are kept in structural lock-step so a caller that
ports off one is not surprised by another. Two ExecuTorch-specific
deltas:

- **`delegate` selector on `session::load`** — this is the ONE arm
  the sibling primitives don't have. ExecuTorch's defining feature is
  partitioned delegation (XNNPACK, CoreML, Vulkan, Metal, MPS,
  gpu-auto, cpu), and the caller frequently wants to nudge the host
  toward a specific backend rather than letting the `.pte`'s
  compile-time partitioning decide. The parameter is optional —
  `none` means "honor the .pte's own partitioning."

- **`session::run` is named on both sides** (`list<named-tensor>` in
  and out), matching ORT rather than TVM's positional shape.
  ExecuTorch's Method API is positional at the C++ layer but a
  loaded `.pte` program declares input/output tensor names via its
  EValue signature; the host translates.

The `tensor-data` variant (6 arms), `runtime-error` variant (5 arms),
and no-global-`runtime`-resource decisions all match the ORT / TVM
primitives byte-for-byte — growing any of those means growing all
three at once (joint contract).
