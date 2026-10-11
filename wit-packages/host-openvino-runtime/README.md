# host:openvino-runtime — neutral WIT package

The interface definition for `host:openvino-runtime@0.1.0` — the
Cognition Phase 2N Layer-1 primitive that wasm providers import when
they need to execute OpenVINO-shaped inference on a native OpenVINO
runtime provided by the embedder.

Parallel to `host:onnx-runtime@0.1.0` (ORT primitive),
`host:tvm-runtime` (Apache TVM), `host:litert-runtime` (Google
LiteRT), `host:executorch-runtime` (PyTorch ExecuTorch) — one Layer-1
package per engine.

## Ownership split (mirrors `host-onnx-runtime/README.md`)

This directory ships **the WIT and nothing else**.  The runtime
implementation is not shipped from here; it is provided by whichever
host is going to satisfy the import.  Planned consumers:

- **cognition** — will provide the native implementation as a
  `wasmtime::component::Linker` satisfier in a new
  `crates/cognition-openvino-adapter-host` crate that wraps
  `crates/cognition-openvino-adapter` (real-runtime feature).  A
  parallel wasm provider `crates/inference-provider-openvino/` will
  import this WIT and export `tegmentum:ai/inference` — matching the
  ORT provider shape.
- **wasmos** — TBD.  If OpenVINO becomes a standard capability, it
  will vendor this WIT under `wit/deps/host-openvino-runtime/`
  matching the pattern used for `host-onnx-runtime` and the other
  engine primitives.

## Layout

```
wit-packages/
  host-openvino-runtime/
    README.md               — this file
    wit/
      openvino-runtime.wit  — the package definition (source of truth)
```

The wasm provider component (`inference-provider-openvino`) is
tracked as separate follow-on work — see `docs/spec/cognition-
openvino.md` §0.3 Phase 2N and task tracker #797.

## Feature-parity with the ORT primitive

Where `host:openvino-runtime@0.1.0` differs from
`host:onnx-runtime@0.1.0`:

- **Device parameter on `session::load`.**  OpenVINO's `ov_core_
  compile_model` takes a required device string; ORT's session
  compile does not.  The primitive surfaces the device parameter as
  first-class rather than hiding it in a property bag.
- **Model formats scope.**  v0.1.0 accepts ONNX bytes only.  The
  paired-artifact OpenVINO IR form (`model.xml` + `model.bin`) is
  deferred to v0.2.0 as a separate `load-ir(xml-bytes, bin-bytes,
  device)` static; both forms coexist so v0.1 callers are unaffected.
- **Tensor variant set.**  Byte-identical to the ORT primitive.
  OpenVINO's sub-byte types (I4, U1..U6, NF4, F8E4M3/F8E5M3/F8E8M0,
  F4E2M1, STRING) are not exposed in v0.1.0 — they lack
  representation in `cognition_runtime::ElementType` today and would
  land alongside a matching upstream extension.
- **Error variant set.**  Byte-identical to the ORT primitive so a
  wasm provider that bridges both engines can map by-name.

## Version discipline

Follows Cognition's WIT-extension preference (see auto-memory
`wit_extension_preference`): new needed surface lands as an
additive-semver `@0.2.0`, not as an in-place breaking change to
`@0.1.0`.  Consumers pin the version they built against; the host
implementation supports multiple pinned versions concurrently.
