# inference-provider-ort

WasmOS-native provider component that exports the generic
`tegmentum:ai/inference` seam defined in `wit/inference.wit`. Milestone
7.2 of the cognition project — see
[`docs/milestone-7-plan.md`](../../docs/milestone-7-plan.md) §4.2.

The intended engine is the same `ort` (native ONNX Runtime) wiring the
Milestone 5 host code in
`crates/inflect-component-host/src/host/onnx.rs` uses. The kernel
(session cache, tensor conversion, `Session::run` wrapper) is preserved
verbatim in [`src/kernel/`](src/kernel/) as native-only Rust so it stays
testable in isolation and is ready for a future embedder that links the
rlib directly.

## Build

```
cargo component build --release -p inference-provider-ort
# → target/wasm32-wasip1/release/inference_provider_ort.wasm
```

Verify the shape:

```
wasm-tools component wit target/wasm32-wasip1/release/inference_provider_ort.wasm
# → exports tegmentum:ai/inference

wasm-tools objdump target/wasm32-wasip1/release/inference_provider_ort.wasm \
    | grep wasmos-provider-manifest
# → custom "wasmos-provider-manifest" ...
```

## Test (native)

```
LIBONNXRUNTIME_NO_PKG_CONFIG=1 cargo test -p inference-provider-ort
```

(`LIBONNXRUNTIME_NO_PKG_CONFIG=1` tells `ort-sys` to skip pkg-config
entirely and use its bundled download, working around the Homebrew
onnxruntime clash noted in
[`docs/milestone-5-completion.md`](../../docs/milestone-5-completion.md)
§5. The older two-var form `PKG_CONFIG_PATH= PKG_CONFIG_LIBDIR=` also
works.)

## Model bytes delivery — Milestone 7.2 shortcut

Bytes come from a filesystem path — the embedder mounts a directory as
a WASI preopen and the component reads `encoder.onnx`, `decoder.onnx`,
and `config.json` from `<preopen>/<model-name>/`. Default base is
`/models`; override via the `INFLECT_MODEL_DIR` WASI env var.

The `wasi:filesystem?` optional-requires entry in
[`provider-manifest.json`](provider-manifest.json) flags this as a
Milestone-7-only shortcut. Milestone 7 follow-up swaps it for
`host:artifact-fetch@0.1.0` (content-addressed digest) per
`docs/milestone-7-plan.md` §3.4.

## Milestone 7.2 scope note

The wasm-side `invoke` returns `inference-error::execution-failed` with
a helpful message today: `ort` links against the C++ ONNX Runtime,
which does not build for `wasm32-wasip1`, and no `wasmos:host/onnx-
runtime` primitive exists yet for the wasm side to delegate through.

Under Milestone 7.5 the native embedder is expected to wire the real
backend — either by linking the native rlib from this crate directly,
or by growing a `wasmos:host/onnx-runtime` primitive that this
component imports. Both paths reuse [`src/kernel/onnx.rs`](src/kernel/onnx.rs)
verbatim.

Milestone 7.2's DoD gates are shape-only (build succeeds; the
component exports `tegmentum:ai/inference`; the custom section is
present) and all hold; see the completion doc when 7.7 lands.
