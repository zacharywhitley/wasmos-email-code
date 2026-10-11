# `wasi-nn-ort-component`

Cognition's SECOND satisfier for the standard
`wasi:nn@0.2.0-rc-2024-10-28` machine-learning inference interface,
sibling to M16's [`wasi-nn-tvm-component`](../wasi-nn-tvm-component/).
Backed by the ADR-0004 Layer-1 `host:onnx-runtime` primitive — an
ORT-in-wasm runtime authored upstream at
[`~/git/onnxruntime-wasm/`](../../../onnxruntime-wasm/).

Introduced by
[`docs/milestone-17-plan.md`](../../docs/milestone-17-plan.md); the
API mapping vs. its ORT-side interface lives at
[`docs/milestone-17-api-mapping.md`](../../docs/milestone-17-api-mapping.md).

## Position

M16 shipped the first browser-side wasi:nn implementation (TVM
backend). One satisfier proves the **shape** works. **Two
independent satisfiers behind one interface prove the interface has
real cross-backend portability** — that wasi:nn isn't quietly
leaking backend-implementation details. That's this crate's job.

```
consumer wasm  →  wasi:nn/{graph, inference, tensor, errors}@0.2.0-rc-2024-10-28
                       ↓  (satisfied by ONE of)
       wasi-nn-tvm-component.wasm       ← M16 (TVM path)
                          OR
       wasi-nn-ort-component.wasm       ← M17 (ORT path — this crate)
                       ↓  (each internally imports)
              its runtime component + browser:webgpu/gpu@0.9.0
                       ↓
              JS satisfier  (unchanged from M15)
```

Consumers see nothing but wasi:nn. The M17 satisfier is additive;
M16's continues to ship untouched.

## Shape

Layout mirrors [`crates/wasi-nn-tvm-component/`](../wasi-nn-tvm-component/):

```
crates/wasi-nn-ort-component/
├── Cargo.toml                    cargo-component + wit-bindgen 0.44 metadata
├── build.rs                      WASI_NN_ORT_VARIANT env-var cfg gate
├── provider-manifest.json        ADR-0001 manifest (embedded in .wasm)
├── wit/
│   ├── world.wit                 exports wasi:nn/*, imports host:onnx-runtime
│   └── deps/                     symlinks into ../../wit/deps/
├── src/
│   └── lib.rs                    wasi:nn ↔ host:onnx-runtime adapter (~530 LoC)
├── scripts/
│   └── build-variant-webgpu.sh   builds `wasi-nn-ort-webgpu.wasm` under target/
└── README.md                     this file
```

## Encoding-arm decision (plan §2 gate 4)

Unlike M16's TVM path (which repurposed the spec-lawful `autodetect`
arm because TVM is compile-first), M17 satisfies wasi:nn's `onnx`
encoding arm natively — ORT eats ONNX bytes directly. Consumers
write:

```rust
graph::load(onnx_bytes, GraphEncoding::Onnx, ExecutionTarget::Gpu)
```

and it just works. The `autodetect` arm also succeeds (first-byte
peek — ONNX ModelProto starts with `0x08`), so a consumer that wants
backend-neutral code can pass `autodetect` and have the same call
site work against both this satisfier and M16's.

All other encoding arms (`tensorflow`, `pytorch`, `openvino`,
`tensorflowlite`, `ggml`) return `unsupported-operation`.

## Producer-side status (M17 plan §5.1 branch (c))

The upstream ORT-wasm runtime as of M17 authoring exports
`wasi:cli/run@0.2.0` only (driver-shape). To close the compose loop
this crate needs a producer-side artifact that exports
`host:onnx-runtime/runtime@0.1.0`. That's a follow-up in the ORT-wasm
repo — see [§8 of the mapping doc](../../docs/milestone-17-api-mapping.md#8-producer-side-follow-up-171-branch-c)
for the recommended producer-side steps.

Cognition's crate compiles + validates + reports the correct WIT
surface today; `scripts/compose-runtime.sh --provider=wasi-nn-ort-webgpu`
gates on the ORT-wasm artifact's presence with an actionable error
message and drops into the M15 wasi-shim + wasmcm-transpile pipeline
once the producer-side artifact lands.

## Build

```bash
bash crates/wasi-nn-ort-component/scripts/build-variant-webgpu.sh
```

Emits `target/wasm32-wasip1/release/wasi-nn-ort-webgpu.wasm`
(~108 KB — pure adapter, no C code linked).

## Compose

Once ORT-wasm ships its `host:onnx-runtime` export:

```bash
bash scripts/compose-runtime.sh --provider=wasi-nn-ort-webgpu
```

Produces `target/wasm32-wasip1/release/inflect.adopt.wasi-nn-ort-webgpu.wasm`
+ transpiled sibling under `web/public/adopt/`.

## Smoke

Deferred pending producer-side completion. A wasi:nn consumer that
targets a small canonical ONNX model (MNIST or MobileNetV2 — both
already validated at the ORT-wasm level per its Phase 3 batch
reports) will slot in at 17.8 once the compose loop closes.
