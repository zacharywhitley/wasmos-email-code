# inference-provider-tvm

WasmOS-native provider component paralleling
[`inference-provider-ort`](../inference-provider-ort/) that exports the
generic `tegmentum:ai/inference` seam defined in `wit/inference.wit`.
Milestone 9 of the cognition project — see
[`docs/milestone-9-plan.md`](../../docs/milestone-9-plan.md) §3.2.

The intended engine is Apache TVM's Relax VM (from ONNX via
`tvm.relax.frontend.onnx.from_onnx`, then `tvm.compile` to a native
`.so` per graph). The kernel (session cache, TVM runtime dlopen'ing,
tensor conversion, VM function invocation) lives in the parallel
`inflect-tvm-kernel` crate so it can be linked directly by any
embedder that wants the TVM path — same structural relationship as
`inflect-ort-kernel` ↔ `inference-provider-ort`.

Priority 90 in the provider manifest (vs. 100 for ORT) makes the ORT
provider the default when both are present. Milestone 9's swap is
opt-in until TVM earns its default via evidence (plan §3.2).

## Build

```
cargo component build --release -p inference-provider-tvm
# → target/wasm32-wasip1/release/inference_provider_tvm.wasm
```

Verify the shape:

```
wasm-tools component wit target/wasm32-wasip1/release/inference_provider_tvm.wasm
# → exports tegmentum:ai/inference

wasm-tools objdump target/wasm32-wasip1/release/inference_provider_tvm.wasm \
    | grep wasmos-provider-manifest
# → custom "wasmos-provider-manifest" ...
```

## Test (native)

```
cargo test -p inflect-tvm-kernel
```

Same shape as the ORT provider's native tests; the TVM kernel lives in
its own crate so testing is straightforward.

## Model bytes delivery

Same WASI-preopen shortcut as `inference-provider-ort`: bytes come from
a filesystem path — the embedder mounts a directory as a WASI preopen
and the component reads `encoder.so`, `decoder.so`, and `config.json`
from `<preopen>/<model-name>/`. Default base is `/models`; override via
the `INFLECT_MODEL_DIR` WASI env var.

## Milestone 9 scope note

The wasm-side `invoke` returns `inference-error::execution-failed`
today for the same reason as ORT: TVM's native runtime
(`libtvm_runtime.dylib`) links against LLVM and doesn't build for
`wasm32-wasip1`. The retired `inflect-component-wasmos-host` (Q3
dep-discipline revisit) used to wire the real backend natively via
`inflect-tvm-kernel` when built with `--features provider-tvm`; the
equivalent branch on the abstraction-path
`inflect-component-wasmos-linked` sibling is a documented follow-up
(no linked-side TVM path is wired today).

Milestone 9's end-to-end path is a partial spike — see
[`docs/milestone-9-completion.md`](../../docs/milestone-9-completion.md):
the TVM 0.25.0 Relax ONNX frontend has multiple bugs that block
compiling the Inflect nano encoder today; the decoder compiles cleanly
through the same pipeline. The infrastructure (this crate,
`inflect-tvm-kernel`, and the embedder feature flag) is production-
shaped so the completion becomes a matter of unblocking the ONNX
frontend, not writing new plumbing.
