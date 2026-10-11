# Getting started with cognition

Three tracks — pick the one that matches your goal.  Each track is
self-contained; skim the setup section then jump to your track.

## Setup (once per shell)

Cognition's engines pick up native runtime libraries (LiteRT,
ExecuTorch, ORT, TVM) from env vars.  `scripts/setup-env.sh`
probes standard peer locations and exports whatever it finds:

```sh
cd ~/git/cognition
source scripts/setup-env.sh
```

Output tells you which vars were `SET` (probe hit + exported)
and which were `SKIP`ped (already set OR no probe hit).  Nothing
fails — vars the script can't populate just stay unset, and the
engines that need them either error clearly or fall back to a
stub build.

A cold clone that only wants LLM chat (Track B) needs nothing
beyond the setup step + a Rust toolchain.  Image-classify and
in-tree bench matrixes (Tracks A, C) need peer clones — see the
per-track prerequisites.

## Track A — run the image-classify benchmark

Fastest sanity check that everything works.  Runs MobileNetV2
1.0/224 float through five LiteRT legs (cpu / xnnpack /
webgpu-plugin / wasm-static-cpu / wasm-static-xnnpack) and
optionally the ORT / ExecuTorch / TVM native lanes, then emits
a per-leg `BENCH:` line with median inference time and the
gold argmax check.

Prerequisites for the LiteRT rows (the cheapest ones):

```sh
# Peer clones (per engine)
mkdir -p ~/git && cd ~/git
git clone https://github.com/google-ai-edge/LiteRT.git
git clone --recursive https://github.com/pytorch/executorch.git         # optional (ExecuTorch legs)
git clone https://github.com/tegmentum/wasm-cm.git                      # optional (adopt/runtime lanes)

# Build native engine libraries.  ~5 min first time each.
cd ~/git/cognition
bash scripts/build-litert-tflite-c.sh                                   # LiteRT dylib
bash scripts/build-executorch-native.sh                                 # ExecuTorch static libs (~15-30 min)
(cd ~/git/wasm-cm && cargo build --release -p wasmcm-transpile)         # wasmcm-transpile for adopt lanes
```

Then, with the setup step above sourced:

```sh
# Single-leg smoke — argmax=795 argmax_value=0.3838 is the gate
bash scripts/bench-wasi-nn-litert-cpu.sh --runs=3 --warmup=1

# Full sweep (30 legs; missing peers emit SKIP, don't fail the run)
MOBILENET_BENCH_RUNS=5 bash scripts/bench-mobilenetv2-all-runtimes.sh --csv > /tmp/bench.csv
```

For a full trilateral+ walkthrough — every engine wired end-to-end —
see [`docs/getting-started-image-classify.md`](getting-started-image-classify.md).
Current per-leg baseline numbers are at
[`docs/bench-baseline-2026-09-10.md`](bench-baseline-2026-09-10.md).

## Track B — run LLM chat

The `cognition-ggml-adapter` crate is the reference LLM engine
(llama.cpp behind an SPI trait, sampler chain + KV persistence
+ chat templates all wired).  Runnable chat demo is in-tree:

```sh
cd ~/git/cognition/crates/cognition-ggml-adapter
# Point at any GGUF-format model
cargo run --release --features llama-cpp --example chat -- \
    --model ~/models/qwen2.5-3b-instruct-q4_k_m.gguf \
    --template chatml \
    --prompt "Tell me one interesting fact about the mantis shrimp."
```

Templates: `chatml`, `plain`, `raw` (see `crates/cognition-language`).
The `--features structured-output` flag adds JSON-schema →
GBNF grammar constraints (`cognition-language::structured`).

Alternative engines behind the same SPI:
- `cognition-tvm-llm-adapter` — Apache TVM backend (Relay-style
  greedy decode, KV snapshot / restore / trim / fork).
- `cognition-ort-llm-adapter` — ONNX Runtime backend (ORT genai
  bridge, KV-shape ONNX handling).
- `cognition-remote-adapter` — OpenAI Transport backend (also
  a scripted transport for tests + a WebSocket transport for
  streaming).

All four backends implement the same `cognition_llm::Backend`
trait so switching engines is a config change, not a rewrite.
Details: [`docs/spec/cognition-llm-runtime.md`](spec/cognition-llm-runtime.md) §20 / §23 /
§24 / §25.

## Track C — embed cognition in your Rust project

Cognition components speak WIT interfaces; consumers can pull
them in three shapes.

### Shape 1 — native Rust crate

Add the engine crate to your `Cargo.toml` and use its SPI
traits directly.  Fastest for prototyping.

```toml
[dependencies]
cognition-llm = { git = "https://github.com/tegmentum/cognition" }
cognition-ggml-adapter = { git = "https://github.com/tegmentum/cognition", features = ["llama-cpp"] }
```

```rust
use cognition_llm::{Engine, ExecutionPolicy, GenerationOptions};
use cognition_ggml_adapter::GgmlEngine;

let engine = GgmlEngine::default();
let model = engine.load(model_bytes, ExecutionPolicy::default())?;
let mut session = model.new_session()?;
let mut gen = session.generate(prompt_tokens, GenerationOptions::default())?;
while let Some(event) = gen.next()? { /* stream tokens */ }
```

### Shape 2 — wasi:nn component (image-classify style)

Point your wasm-side smoke consumer at
`wit/deps/wasi-nn/` and compose against a runtime component.
The `wasi-nn-litert-mobilenet-smoke` crate is the reference
consumer — build/compose recipe in
[`docs/getting-started-image-classify.md`](getting-started-image-classify.md).

### Shape 3 — WasmOS pipeline stage

Wrap an inference call as a pipeline stage — cognition ships
blessed LLM StageSpecs (`llm-chat`, `llm-complete`, `llm-embed`,
`llm-rerank`, `llm-classify-text`, `llm-generate`) usable from
any wac-composable graph.  See
[`docs/spec/cognition-component-pipeline-framework.md`](spec/cognition-component-pipeline-framework.md) §43 for
the current LLM node variants and
[`docs/spec/cognition-llm-runtime.md`](spec/cognition-llm-runtime.md) §43 for the wire
between them and the LLM SPI.

## Common troubleshooting

| Symptom | Cause | Fix |
|---|---|---|
| `ERROR: input_channel % filter_input_channel != 0` | Old resize gate bug (pre-2026-09-10) | Rebuild from current `main` — fixed in `litert-runtime-native`. |
| ORT tests SIGABRT with `libprotobuf-lite.35.*.dylib` | brew onnxruntime / protobuf ABI drift | `brew reinstall onnxruntime`. Details: [memory `ort-brew-protobuf-dylib-mismatch`]. |
| OpenVINO tests SIGABRT with `libprotobuf-lite.36.0.0.dylib` | Same class as ORT — brew openvino bottled against protobuf 36.0, brew protobuf moved to 36.1 | `brew reinstall openvino` (~5 min). |
| ExecuTorch link fails with undefined `make_tensor_ptr` | `executorch-sys 0.12.x` C++ ABI expects ExecuTorch 1.4.x; peer clone is on 1.5.0 | Either `git -C ~/git/executorch checkout v1.4.1 && git submodule update --recursive` OR wait for `executorch-sys 0.13+` to rebase past 1.5.0. |
| `--delegate xnnpack` gives reference-kernel timing | wasi:nn ExecutionTarget can't carry sub-CPU distinctions | Set `--env LITERT_DELEGATE=xnnpack` alongside `--delegate xnnpack` (satisfier env override). |
| `dyld: Library not loaded: @rpath/libtensorflowlite_c.dylib` | DYLD_LIBRARY_PATH missing | `source scripts/setup-env.sh` (auto-prepends LITERT_LIB_DIR). |
| `compose-adopt.sh: No such file or directory` | Stale checkout — renamed to `compose-runtime.sh` in Sept 2026 | `git pull`. |
| bench leg emits `SKIP` | Peer runtime not installed | Check the leg's per-engine setup section, or ignore — the aggregator tolerates missing legs. |

## Where to go from here

- **Spec** — `docs/spec/` has the full architecture: LLM runtime
  (§0.2 has the shipped/queued matrix), semantic model framework,
  component pipeline framework, TRI (target-runtime-identity).
- **Per-engine phase findings** — `docs/litert-wasm-phases/`,
  `docs/executorch-wasm-phases/`, and siblings walk through each
  engine's arc and the design decisions in-flight.
- **Bench reproducibility** — `docs/bench-reproducibility.md` is
  the machine-readable version of Track A once you're past the
  tutorial stage.
