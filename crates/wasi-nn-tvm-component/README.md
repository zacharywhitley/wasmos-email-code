# `wasi-nn-tvm-component`

Cognition's satisfier for the standard `wasi:nn@0.2.0-rc-2024-10-28`
machine-learning inference interface, backed by the ADR-0004 Layer-1
`host:tvm-runtime` primitive.

**First browser-side `wasi:nn` implementation.** Every upstream
reference implementation (OpenVINO, ONNX Runtime, PyTorch,
TensorFlow-Lite) lives inside wasmtime as a host-linked native library.
This crate lives inside the wasm graph itself and rides atop the M14/M15
WebGPU compute path via `tvm-runtime-component`. Introduced by
[`docs/milestone-16-plan.md`](../../docs/milestone-16-plan.md); WIT
mapping enumerated in
[`docs/milestone-16-api-mapping.md`](../../docs/milestone-16-api-mapping.md).

## Shape

Sibling to `crates/inference-provider-tvm/`: same physical layout, same
wasm-gated `Guest` impl idiom, same WIT-first error mapping discipline.
The two crates differ in the *seam* they export:

- `inference-provider-tvm` exports `tegmentum:ai/inference` (cognition's
  portable capability — bundle-shape autodetect, metadata sidecars,
  shape-generality reconciliation).
- `wasi-nn-tvm-component` exports the standard `wasi:nn` set —
  `tensor`, `graph`, `inference`, `errors` — that every non-cognition
  wasm-ML consumer already imports.

Both crates import `host:tvm-runtime/runtime@0.1.0` — the same Layer-1
primitive M15's composed pipeline satisfies via the
`tvm-runtime-component` wasm.

```
consumer wasm
    │  (imports wasi:nn/*)
    ▼
wasi-nn-tvm-component.wasm       ← this crate
    │  (imports host:tvm-runtime/runtime@0.1.0)
    ▼
tvm-runtime-component.wasm       (base CPU / hybrid / full — picked at wac plug time)
    │  (imports browser:webgpu/gpu@0.9.0 in the hybrid+full variants)
    ▼
JS satisfier (unchanged from M15)
```

## Encoding-arm decision (plan §5.1 Option C)

wasi:nn's `graph-encoding` enum is closed (`openvino | onnx | tensorflow
| pytorch | tensorflowlite | ggml | autodetect` — no vendor extension).
TVM's model surface is compile-first (pre-lowered Relax-IR `.tar`
bundles, produced offline). The plan lands on Option C: repurpose the
spec-lawful `autodetect` arm plus a JSON bundle envelope.

The adapter dispatches on the first byte of the first `graph-builder`:

- `0x7B` (`{`) → JSON bundle envelope (v1 schema below).
- POSIX ustar magic at offset 257 → raw `.tar` bundle, handed to
  `session::load` directly.
- anything else → `error-code::invalid-encoding`.

### JSON envelope (v1)

```json
{
  "tvm-bundle-ref": {
    "tar-path": "encoder.tar",
    "graph-name": "encoder"
  }
}
```

- `tar-path` — relative path under the WASI preopen the satisfier reads
  model bytes from. Root mount defaults to `/models`, overridable via
  `INFLECT_MODEL_DIR` (matches the M7 preopen contract
  `inference-provider-tvm` already uses).
- `graph-name` (optional) — key into the co-located `graph-io.json`
  sidecar. Omit if the sidecar declares exactly one graph or is absent
  (raw-tar fallback path).

A `tvm-bundle-inline` variant is reserved for the §5.8 in-memory
contingency but is NOT shipped in M16 — recognized at parse time so
callers see a clear "reserved" error rather than a generic parse
failure.

## Variant tagging

Two build scripts wrap `cargo component build` with a
`WASI_NN_TVM_VARIANT=hybrid|full` env var that flips a
`cfg(wasi_nn_variant_hybrid)` / `cfg(wasi_nn_variant_full)` rustc gate:

- `scripts/build-vits-variant-hybrid.sh` → produces
  `target/wasm32-wasip1/release/wasi-nn-tvm-hybrid.wasm` (pairs with
  the hybrid `tvm-runtime-component` variant at compose time).
- `scripts/build-vits-variant-full.sh` → produces
  `target/wasm32-wasip1/release/wasi-nn-tvm-full.wasm` (pairs with the
  full-WebGPU `tvm-runtime-component` variant).

No code branches on the cfg gates today; they exist so future
variant-specific behavior (e.g. per-variant `enhanced-by` manifest
tags) can land additively. The two wasm outputs are byte-identical at
this crate's level — the differentiation is downstream at `wac plug`
where the correct `tvm-runtime-component` variant gets plugged in.

## Multi-graph coexistence

Each `graph::load` call produces one `AdapterGraph` wrapping one
`host:tvm-runtime.session`. Graph state lives inside an
`Rc<GraphInner>` — the `GraphExecutionContext` shares the same `Rc` so
`compute()` can reach the session without exposing the resource-rep
pointer through unstable wit-bindgen APIs. N loads produce N sessions;
the M14.7 fork fix (per-load `_lib` proxy, canonicalized as `a6e4d3a`)
covers the underlying runtime.

## Layout

```
crates/wasi-nn-tvm-component/
├── Cargo.toml                              # cargo-component metadata; wit target the wasi-nn-tvm-component world
├── build.rs                                # per-variant cfg gate via WASI_NN_TVM_VARIANT env var
├── provider-manifest.json                  # ADR-0001 (Decided #3) provider manifest embedded via link_section
├── README.md                               # (this file)
├── wit/
│   └── world.wit                           # exports wasi:nn/* + imports host:tvm-runtime
├── src/
│   └── lib.rs                              # bindings wire-up + adapter body
└── scripts/
    ├── build-vits-variant-hybrid.sh        # env var + rename to wasi-nn-tvm-hybrid.wasm
    └── build-vits-variant-full.sh          # env var + rename to wasi-nn-tvm-full.wasm
```
