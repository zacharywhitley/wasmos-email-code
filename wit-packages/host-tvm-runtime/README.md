# host:tvm-runtime — neutral WIT package

The interface definition for `host:tvm-runtime@0.1.0` — the ADR-0004
Layer-1 primitive that wasm providers import when they need to execute
Relax-VM compiled TVM graphs on a native TVM runtime provided by the
embedder. Sibling to `host:onnx-runtime@0.1.0`; same shape rules, TVM
mechanics instead of ORT mechanics.

## Ownership split (per `docs/wasmos-integration-plan.md` §5, Q1)

This directory ships **the WIT and nothing else**. The runtime
implementation is not shipped from here; it is provided by whichever
host is going to satisfy the import. One consumer exists today:

- **cognition** — provides the implementation in
  `crates/inflect-component-wasmos-host/src/host/tvm_runtime.rs`
  (hand-wired `add_to_linker` calls against the native TVM runtime
  via `inflect-tvm-kernel`). `crates/inference-provider-tvm/` is the
  wasm-side provider that imports this WIT.

## Layout

```
wit-packages/
  host-tvm-runtime/
    wit/
      tvm-runtime.wit    — the package definition (source of truth)
    README.md            — this file
```

Cognition's `wit/deps/host-tvm-runtime/tvm-runtime.wit` is a symlink
to the file above so cargo-component path-deps and
`wasmtime::component::bindgen!(path = "../../wit")` continue to resolve
the interface through the existing `wit/deps/` walk.

## Positioning inside ADR-0004

`host:tvm-runtime` is the C++-edge Layer-1 primitive. Callers do not
use it directly for portability — they call the portable
`tegmentum:ai/inference` interface, which is provided by a wasm
component (`inference-provider-tvm`) that owns model-bundle assembly,
session cache, bundle-shape autodetect, and the shape-generality
reconciliation (pad-to-compiled-shape on inputs, y_mask-driven
truncation on outputs — the Inflect-specific vocabulary the primitive
stays free of). See `docs/host-tvm-runtime-plan.md` for the design.

## Differences vs. `host:onnx-runtime`

Two, both by design:

- `session::run` is **positional** (`list<tensor>` in, `list<tensor>`
  out) rather than named — TVM's Relax VM `main` takes positional
  parameters. The wasm provider maps name↔position via its own copy of
  the compiled bundle's `graph-io.json`.

- No `input-names` / `output-names` accessors. TVM has no built-in
  enumeration on a Module; the sidecar `graph-io.json` is the only
  source of truth, and it lives wasm-side.

Narrower surface than `host:onnx-runtime` — because TVM's IO isn't
self-describing at the runtime layer, the wasm provider owns more of
the semantics.
