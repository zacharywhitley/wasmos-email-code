# Getting started — image-classify trilateral+

**Audience:** first-time reader who wants to run the MobileNetV2
image-classify bench through the trilateral+ native lanes (LiteRT
+ ExecuTorch + ORT) end-to-end. This walks from cold clone to a
green BENCH: line.

**Skip this doc** if you already have the peer tree layout —
`docs/bench-reproducibility.md` is the reference table format for
someone who does. This is the tutorial.

## Prerequisites

- macOS/arm64 (Apple Silicon) or Linux/x86_64. Every command below
  was verified on macOS/arm64 2026-08-28; Linux users may hit
  DYLD → LD_LIBRARY_PATH translation gotchas.
- Rust nightly-2026-08-01+ with `wasm32-wasip1` target
- `cargo component 0.20+`, `wac 0.7+`, `wasm-tools 1.254+`
- Python 3.11+ (for fixture export scripts)
- `wasi-sdk` at `~/wasi-sdk` (for peer's wasi-sdk builds; not needed
  for cognition's own compiles)

## Step 1 — Clone the peer tree layout

The trilateral+ pulls native runtime libs from three peer trees.
Clone them all into `~/git/`:

```
mkdir -p ~/git && cd ~/git
git clone https://github.com/tegmentum/cognition.git
git clone https://github.com/tegmentum/wasmos.git
git clone https://github.com/tegmentum/wasm-cm.git
git clone https://github.com/tegmentum/tvm-wasm.git
git clone https://github.com/tegmentum/executorch-wasm.git
git clone https://github.com/tegmentum/onnxruntime-wasm.git
git clone --recursive https://github.com/pytorch/executorch.git
git clone --recursive https://github.com/google-ai-edge/LiteRT.git
```

## Step 2 — Build the native runtime libs

### ExecuTorch (~/git/executorch)

```
cd ~/git/executorch
python -m venv .venv && source .venv/bin/activate
pip install -e .
# This drops libexecutorch.a under pip-out/temp.*/cmake-out/ —
# the wasi-nn-native-host binary auto-detects it.
```

### LiteRT (~/git/LiteRT)

```
cd ~/git/LiteRT
mkdir cmake_build_c_api && cd cmake_build_c_api
cmake ../tflite/c -DCMAKE_BUILD_TYPE=Release
make -j4
# Drops libtensorflowlite_c.dylib in this dir; auto-detected by
# the bench scripts.
```

### ONNX Runtime (already peer'd)

`~/git/onnxruntime-wasm/tests/fixtures/mobilenetv2.onnx` +
`mobilenetv2_sample.bin` ship with the peer clone — no build step.

## Step 3 — Get MobileNetV2 fixtures

Cognition uses per-runtime fixture directories under
`~/git/cognition-models/`. For the trilateral+:

```
mkdir -p ~/git/cognition-models/mobilenet-v2-{executorch,litert}

# ExecuTorch .pte
cd ~/git/executorch
python scripts/export_mobilenet_v2.py
cp mobilenet_v2.pte ~/git/cognition-models/mobilenet-v2-executorch/

# LiteRT .tflite — download the Google-published MobileNetV2 224:
cd ~/git/cognition-models/mobilenet-v2-litert
curl -O https://storage.googleapis.com/download.tensorflow.org/models/tflite_11_05_08/mobilenet_v2_1.0_224.tgz
tar xzf mobilenet_v2_1.0_224.tgz
```

## Step 4 — Build the wasi-nn-native-host binary

```
cd ~/git/cognition
cargo build --release -p wasi-nn-native-host
```

That builds a ~37 MB binary that satisfies wasi:* + wasmos:image +
host:{executorch,onnx,tvm,litert}-runtime on one wasmtime linker.

## Step 5 — Run the trilateral+

Each lane has a bench script that composes + runs. All three:

```
INFLECT_BENCH_RUNS=5 bash scripts/bench-native-wasi-nn-image-classify-litert.sh
INFLECT_BENCH_RUNS=5 bash scripts/bench-native-wasi-nn-image-classify-executorch.sh
INFLECT_BENCH_RUNS=5 bash scripts/bench-native-wasi-nn-image-classify-ort.sh
```

Expected green output:

```
BENCH: provider=wasi-nn-image-classify-litert-native model=mobilenetv2 ...
  inference_median_ms=13.3 inference_min_ms=12.8 ...
  cold_inference_ms=68.6 ... argmax=819 argmax_value=0.0777 ...
```

Or all together via the aggregator:

```
bash scripts/bench-mobilenetv2-all-runtimes.sh
```

## Step 6 — Try real ImageNet fixtures

Peer's tree ships 10 labeled ImageNet fixtures:

```
export IMAGENET_SAMPLE_IMAGE=~/git/executorch-wasm/examples/smoke-wasi-sdk-xnnpack/fixtures/images/pug.jpg
INFLECT_BENCH_RUNS=1 bash scripts/bench-native-wasi-nn-image-classify-executorch.sh
# → argmax=254 (Pug) argmax_value=4.9203
```

All three lanes should converge on the correct ImageNet class
(LiteRT's offset by +1 for its background class). See
`docs/wasi-nn-real-image-validation.md` for the full 6-image sweep
table.

## Step 7 — Try the batch API

```
IMGS=~/git/executorch-wasm/examples/smoke-wasi-sdk-xnnpack/fixtures/images
BATCH="/imgs/pug.jpg:/imgs/samoyed.jpg:/imgs/banana.jpg"
target/release/wasi-nn-native-host \
    --component target/wasm32-wasip1/release/wasi-nn-image-classify-executorch-composed.wasm \
    --dir "$IMGS:/imgs" \
    --dir "$HOME/git/cognition-models/mobilenet-v2-executorch:/models" \
    --image /imgs/pug.jpg \
    --model "/models/mobilenet_v2.pte?encoding=pte" \
    --runs 1 \
    --env INFLECT_BATCH_IMAGES="$BATCH"
```

Emits one `RUN: iter=N` line per image + a summary. Graph loads
once; iters 2..N are cache hits.

## What next

- Read `docs/wasi-nn-native-lanes.md` for the architecture.
- Read `docs/wasi-nn-native-host-cookbook.md` to add a fifth runtime.
- Skim `docs/adopt-vs-native-decomposition.md` for the perf story.
- Sample the dashboard artifact for the cross-runtime perf snapshot.

## Troubleshooting

- **"dyld[…]: Library not loaded: @rpath/libtensorflowlite_c.dylib"**
  — LITERT_LIB_DIR wasn't set. The shared host binary transitively
  links LiteRT even for non-LiteRT lanes; every bench script exports
  DYLD_LIBRARY_PATH from LITERT_LIB_DIR. Auto-discovery expects
  `~/git/LiteRT/cmake_build_c_api/` — build LiteRT first (step 2).
- **"EXECUTORCH_RS_EXECUTORCH_LIB_DIR is not set"** — the pip-install
  of executorch (step 2 first sub-block) hasn't produced the
  cmake-out. Re-run `pip install -e .` after activating the venv.
- **"model missing at $FIXTURE_DIR/..."** — export the fixture per
  step 3.
- **`tvm-mobilenet-metal` shows `!argmax`** — known upstream bug
  (`apache/tvm#20157`); expected until upstream fixes.
- **`image-classify-tvm-native` SKIPs** — see
  `docs/wasi-nn-tvm-native-block.md`; the TVM native lane is blocked
  on a TVM C++ dlopen quirk.
