# Phase 1 Findings — LiteRT-to-wasm scaffold

Kickoff session for the LiteRT WebAssembly effort. Scope is bounded:
land the scaffold — workspace layout, WIT Layer-1 primitive, two
Layer-2 wasm satisfier crates, native embedder crate, cmake / scripts
stubs — so the follow-up sessions have a stable target to fill in.

Fourth inference-target integration in the cognition ecosystem, after
ORT, TVM, and ExecuTorch. Structurally mirrors the executorch-wasm
peer (`~/git/executorch-wasm/`).

## Status

- LiteRT upstream cloned to `~/git/LiteRT/` from
  `github.com/google-ai-edge/LiteRT`. Shallow clone; HEAD recorded in
  §"Repos + pins" below. Upstream tree untouched — LiteRT stays
  read-only in this repo; patches (if needed) land under `patches/`
  in the wasm-build lane.
- Workspace laid out at `~/git/litert-wasm/`. Layout matches the
  executorch peer: `crates/{wasi-nn-litert-component,
  inference-provider-litert, litert-runtime-native}`, `wit/deps/{host-litert-runtime,
  wasi-nn, tegmentum-ai}`, `cmake/`, `scripts/`, `docs/`.
- Layer-1 WIT primitive
  (`wit/deps/host-litert-runtime/host-litert-runtime.wit`) drafted.
  Structurally byte-identical to `host:executorch-runtime@0.1.0` on the
  five shared arms (tensor-data, tensor, named-tensor, runtime-error
  variant, session resource). Delegate arms replaced with the LiteRT
  set (see §"Delegate arm selection").
- Both Layer-2 crates + native embedder crate skeleton'd out with
  `#[cfg(target_family = "wasm")]`-gated bodies so `cargo check
  --workspace` succeeds without the wit-bindgen-generated `bindings.rs`
  files (those regenerate on `cargo component build` in the v0.2
  wire-up lane).
- `cargo check --workspace` result: PASS (see report at hand-off).

## Repos + pins

| Repo | Pin | Notes |
|------|-----|-------|
| LiteRT | HEAD `f6745779` on `main` (2026-08-22 clone) | google-ai-edge/LiteRT; shallow clone at `~/git/LiteRT/`. |
| wit-bindgen-rt | `0.44` | Matches the executorch peer's pin; matches cognition's `wasi-nn-tvm-component` and wasmos's `adapter-wamr`. |
| cargo-component | `>= 0.21` (not pinned in Cargo.toml, requirement lives in tooling) | Same as executorch peer. |
| wasmtime (native embedder) | `47.0.2` | Matches cognition's `wasmos-host-primitives-w47` and executorch peer's `executorch-runtime-native`. |
| Rust MSRV | `1.85` | Workspace-wide, matches all cognition/wasmos/executorch-wasm siblings. |

## Delegate arm selection

The Layer-1 `delegate` enum ships with FOUR arms in v0.1. Rationale
per arm:

| Arm | Rationale |
|-----|-----------|
| `xnnpack`  | LiteRT's default CPU delegate; 2-10x faster than the built-in interpreter on modern arm64/x86. LiteRT source at `~/git/LiteRT/litert/runtime/delegates/xnnpack/` confirms this delegate is first-class. Same-named arm as the executorch peer. |
| `gpu-auto` | wasi:nn's `execution-target::gpu` needs a "you-pick" landing spot. Native embedder decides between `ml-drift` (WebGPU) and LiteRT's GLES/Metal/Vulkan-backed GPU delegate based on platform + linked backends. Same-named arm as the executorch peer. |
| `ml-drift` | LiteRT's newer WebGPU-first compute-shader delegate, present in the upstream tree as `~/git/LiteRT/ml_drift_delegate/`. This is the arm that lets a WebGPU-capable native embedder wire against `browser:webgpu`. See §"WebGPU pathway" below for the componentization-vs-mapping decision that lands in v0.2. |
| `cpu`      | Force LiteRT's built-in interpreter (no delegate). Baseline benchmarks and delegate-hostile ops. Same-named arm as the executorch peer. |

Explicitly DEFERRED (add on evidence of a real caller):

- `nnapi`   — Android-only; not applicable to the cognition
  browser/server consumer set.
- `hexagon` — Qualcomm-DSP-only; niche.
- `edgetpu` — Google Coral; niche.
- `coreml`  — LiteRT does not currently ship a first-class CoreML
  delegate the way ExecuTorch does; if one lands it goes here.
- `armnn`   — Arm Cortex-A/M CPU + Mali GPU; would compete with
  `xnnpack`/`gpu-auto` and needs a real use case.

**Note the divergence from ExecuTorch's delegate set** — ExecuTorch's
arms are PyTorch-ecosystem-flavored (`xnnpack` / `coreml` / `metal` /
`mps` / `vulkan` / `gpu-auto` / `cpu`); LiteRT's are Google-Edge-flavored
(`xnnpack` / `gpu-auto` / `ml-drift` / `cpu`). This divergence is
DELIBERATE per the load-bearing design constraint that delegate arms
diverge where the arms only make sense for one engine. The
five-shared-arm error variant and the tensor-data / session shapes
remain byte-identical across the two primitives.

## WebGPU pathway (open, v0.2 decision)

Per the cross-target rule, WebGPU support is mandatory. This scaffold
expresses WebGPU intent through the Layer-1 `delegate::ml-drift`
arm — the wasm side never imports `browser:webgpu`, and the native
embedder is where WebGPU actually wires. That posture matches the
executorch peer.

The v0.2 decision is between two paths:

(a) **Componentize `ml_drift_delegate`.** LiteRT tree contains
    `~/git/LiteRT/ml_drift_delegate/` — Google's newer WebGPU delegate.
    Would compile this to a wasm component that imports
    `browser:webgpu@0.8.0` directly, and the native embedder wires
    against it. Analog of TVM's `tvm-runtime-component` in cognition.
    Requires ML Drift to build cleanly under wasi-sdk.

(b) **Map LiteRT tensors into `browser:webgpu@0.8.0`.** Native
    embedder maps LiteRT's `TfLiteTensor` buffer + shape into
    cognition's WebGPU tensor abstractions; the delegate calls
    directly into WebGPU compute pipelines. Analog of the
    `wasi-dawn-shim` approach the executorch peer prototyped.

Deferred to v0.2 kickoff. The v0.1 WIT surface supports both — the
`delegate::ml-drift` arm carries no per-path detail, and the native
embedder is authoritative on how ML-Drift-flavored requests actually
run.

## CMake / wasi-sdk build (open, v0.2 lane)

The executorch peer's `scripts/build-wasi-sdk.sh` is the reference
shape. LiteRT ships a documented CMake build (see
`~/git/LiteRT/g3doc/instructions/CMAKE_BUILD_INSTRUCTIONS.md`) rather
than requiring Bazel — this is the load-bearing design constraint that
made LiteRT viable as a fourth target on the same timeline as the
Bazel-only Google runtimes.

v0.2 owns:

1. First wasi-sdk cmake configure attempt over
   `~/git/LiteRT/` to enumerate emscripten-vs-wasi guard patches
   required (executorch peer's Phase 1 landed with 3 patches; LiteRT's
   surface area may differ).
2. Toolchain-file scaffold at `cmake/wasi-sdk-toolchain.cmake` — port
   from executorch peer.
3. Build script scaffold at `scripts/build-wasi-sdk.sh` — currently a
   stub that prints intent and exits non-zero.
4. Smoke-test example at `examples/smoke-wasi-sdk/` — export a trivial
   `.tflite` (e.g. `x + y` addition), link a runner against the
   wasi-sdk-compiled LiteRT, run under `wasmtime`, assert on the
   output. Analog of the executorch peer's `examples/smoke-wasi-sdk/`.

## C++ binding approach (open, v0.2 lane)

The executorch peer uses Barak Ugav's `executorch` crate (0.12.0), a
cxx-based wrapper on crates.io. No comparable maintained `litert`
Rust crate exists on crates.io as of 2026-08-22. Two options for the
v0.2 binding lane:

(a) **Hand-rolled `cxx` bridge.** Match the executorch peer's shape.
    Higher up-front cost (build a bridge module by hand); ergonomic
    downstream (real Rust types, RAII, `Result` returns).

(b) **`bindgen`-generated raw FFI.** Match the ORT sibling's shape
    (the `ort` crate wraps a bindgen-generated `onnxruntime-sys`).
    Lower up-front cost; less ergonomic downstream (raw pointers,
    manual free calls, C-style error codes).

Decision blockers: (i) does LiteRT's C API surface
(`~/git/LiteRT/litert/c/litert_c_api.h` and friends) cover
`CompiledModel::Run` + delegate builder registration completely, or
must we reach into C++ classes? (ii) how heavy is the transitive
build (LiteRT + XNNPACK + ML Drift dependencies) — does cxx's build.rs
integration handle it, or do we need a pre-built static-lib install
and env-var-driven link surface (executorch peer's
`EXECUTORCH_RS_EXECUTORCH_LIB_DIR` pattern)?

Currently trending toward (b) — the C API is closer to what LiteRT
positions as its supported embedding surface, and a bindgen build is
simpler to hand off between sessions. Confirm before v0.2 kickoff.

## Open questions for follow-up sessions

- **WebGPU path decision (a vs b above)** — needs a wasi-sdk build of
  ML Drift to be attempted before ruling option (a) out.
- **XNNPACK under wasi-sdk-p2-threads** — executorch peer landed this
  via patch 0003 (threadpool guard); LiteRT's XNNPACK integration
  reuses much of the same upstream, so the patch surface should be
  similar. Confirm on first wasi-sdk configure attempt.
- **C++ binding approach (cxx vs bindgen)** — needs a survey of
  LiteRT's C API coverage. Trending bindgen but not decided.
- **`.tflite` vs `.litertmodel` handling** — LiteRT is moving toward
  the newer `.litertmodel` container format. The Layer-1 WIT docstring
  mentions both; the encoding-arm decision on the wasi:nn satisfier
  (`tensorflowlite` arm) accepts either since the wasi:nn spec has no
  distinct arm for `.litertmodel`. Confirm this holds when the wire-up
  lane lands.
- **Multi-signature dispatch semantics** — the Layer-1 `signature: string`
  parameter uses `""` for the unnamed default signature. Confirm that
  matches what LiteRT's `CompiledModel::Run(signature_key)` expects.
- **cognition-side wiring** — this repo does not touch cognition. The
  follow-up cognition landing will need: (i) the Layer-1 WIT vendored
  under `~/git/cognition/wit-packages/host-litert-runtime/`; (ii) an
  `inference-provider-litert` crate wired into the adopt lane;
  (iii) an inference bench arm; (iv) the native embedder module
  landing (either as a fourth `.rs` in `wasmos-host-primitives-w47`
  or as a standalone `wasmos-host-primitives-litert-w47` crate). Same
  pattern the executorch peer's `CONTRIBUTING.md` documents for its
  cognition-side landing.
