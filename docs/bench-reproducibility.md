# Reproducing the MobileNetV2 cross-runtime bench

**Companion to** `docs/wasi-nn-native-lanes.md` + the dashboard
artifact.
**Audience:** anyone reproducing the numbers on a fresh checkout
(a CI job, a new laptop, a peer verifying a regression claim).

The matrix run is
`scripts/bench-mobilenetv2-all-runtimes.sh` (21 rows). Each row's
driver has its own env-var / fixture / build requirements. This
doc consolidates the minimum viable "everything green" env.

## Prerequisites

### Toolchain

- Rust nightly-2026-08-01 or later (workspace pin)
- `cargo component 0.20.0+` for the wasi:nn satisfier + smoke crates
- `wac 0.7.0+` for compose-plug (`wac plug`)
- `wasm-tools 1.254+` for compose validation
- Node 22+ (needed for JSPI on adopt-mode benches)
- Python 3.13 with a pip-installed `tvm==0.25.dev*` package (only
  needed for the TVM native lane; provides `libtvm_runtime.dylib` +
  `libtvm_ffi.dylib`)

### Peer trees

Clone alongside `cognition/`:

```
~/git/
├── cognition/                        (this repo)
├── executorch/                       # Meta's ExecuTorch — for native
│                                     # ExecuTorch lanes; needs a
│                                     # `pip install -e .` build to
│                                     # populate pip-out/temp.*/cmake-out
├── executorch-wasm/                  # tegmentum peer — for the
│                                     # adopt/wasm ExecuTorch lanes
├── LiteRT/                           # google-ai-edge LiteRT source
│                                     # + cmake_build_c_api/ for native
│                                     # + cmake_build_wasi_sdk/ for adopt
├── onnxruntime-wasm/                 # tegmentum peer — for ORT lanes
│                                     # (fixture: tests/fixtures/mobilenetv2.onnx)
├── wasm-cm/                          # runtime-guest source (adopt lanes)
├── wasm-cm-cc152c0/                  # git-worktree at the pinned SHA
│                                     # for build-pinned-runtime-guest.sh
├── wasmos/                           # wasmos-runtime + wasmos-image-host
│                                     # + wasmos-artifact-service-host
├── tvm-wasm/                         # tegmentum TVM crates (used by
│                                     # wasmos-host-primitives-w48 + friends)
├── tegmentum/tvm-rt-wasm/            # runtime for the tvm-mobilenet-webgpu
│                                     # adopt lane (Apache TVM 0.25)
└── cognition-models/                 # fixture root
    ├── mobilenet-v2-litert/          # .tflite + sample.bin
    ├── mobilenet-v2-executorch/      # .pte fixtures
    └── mobilenet-v2-tvm/             # .so + .tar bundles
```

## Env vars

Every native bench script auto-discovers `EXECUTORCH_RS_EXECUTORCH_LIB_DIR`
if unset (probes `$HOME/git/executorch/pip-out/temp.*/cmake-out`); the
others require explicit export or auto-discovery via their own conventions.

| Var                              | Required for                                 | Common value                                                                       |
|:---------------------------------|:---------------------------------------------|:-----------------------------------------------------------------------------------|
| `EXECUTORCH_RS_EXECUTORCH_LIB_DIR` | ANY row that builds wasi-nn-native-host      | `$HOME/git/executorch/pip-out/temp.macosx-10.13-universal2-cpython-313/cmake-out`  |
| `LITERT_LIB_DIR`                 | image-classify-litert-native (build time)    | `$HOME/git/LiteRT/cmake_build_c_api`                                               |
| `LITERT_WASI_BUILD_DIR`          | litert-adopt-xnnpack + siblings (compose)    | `$HOME/git/LiteRT/cmake_build_wasi_sdk`                                            |
| `TVM_LIB_DIR`                    | image-classify-tvm-native (auto-discovered)  | `$(python3 -c 'import tvm, os; print(os.path.join(os.path.dirname(tvm.__file__), "lib"))')` |
| `TVM_FFI_LIB_DIR`                | image-classify-tvm-native (auto-discovered)  | `$(python3 -c 'import tvm_ffi, os; print(os.path.join(os.path.dirname(tvm_ffi.__file__), "lib"))')` |
| `ORT_WASM_ROOT`                  | ort-web + image-classify-ort-native          | `$HOME/git/onnxruntime-wasm`                                                       |
| `WASM_CM_ROOT`                   | any adopt-mode row (compose)                 | `$HOME/git/wasm-cm`                                                                |
| `COGNITION_MODELS_DIR`           | most rows                                    | `$HOME/git/cognition-models`                                                       |
| `IMAGENET_SAMPLE_IMAGE`          | (optional) real-image mode                   | `/path/to/tabby-cat.jpg`                                                           |
| `INFLECT_SMOKE_PROFILE=1`        | (optional) per-phase STEP= timing            | -                                                                                  |

## Runtime dylibs (macOS)

Some rows load native dylibs that aren't statically linked into
`wasi-nn-native-host`. The bench scripts set `DYLD_LIBRARY_PATH`
automatically when they detect `LITERT_LIB_DIR` etc., but if you
invoke the host binary directly, set them yourself:

- **LiteRT native**: `DYLD_LIBRARY_PATH=$LITERT_LIB_DIR` (for
  `libtensorflowlite_c.dylib`)
- **TVM native**: `DYLD_LIBRARY_PATH=$TVM_LIB_DIR:$TVM_FFI_LIB_DIR`
  + `DYLD_INSERT_LIBRARIES=$TVM_LIB_DIR/libtvm_runtime.dylib`
  (currently insufficient — see `docs/wasi-nn-native-lanes.md` §5
  block note)

## Reproducing the full matrix

```
export EXECUTORCH_RS_EXECUTORCH_LIB_DIR=$HOME/git/executorch/pip-out/temp.macosx-10.13-universal2-cpython-313/cmake-out
export LITERT_LIB_DIR=$HOME/git/LiteRT/cmake_build_c_api
export LITERT_WASI_BUILD_DIR=$HOME/git/LiteRT/cmake_build_wasi_sdk
# TVM_LIB_DIR + TVM_FFI_LIB_DIR auto-discovered from pip-installed tvm
export WASM_CM_ROOT=$HOME/git/wasm-cm
export ORT_WASM_ROOT=$HOME/git/onnxruntime-wasm

# Ensure the pinned runtime-guest is built + deployed. Fresh checkout
# would need this before any adopt-mode row runs. See
# scripts/build-pinned-runtime-guest.sh header.
bash scripts/build-pinned-runtime-guest.sh

# Full matrix run
bash scripts/bench-mobilenetv2-all-runtimes.sh
```

Or, restricted to a single row:

```
bash scripts/bench-mobilenetv2-all-runtimes.sh --legs=image-classify-litert-native
```

Row-selection tokens are the `LEG_NAMES` from the aggregator (see
`scripts/bench-mobilenetv2-all-runtimes.sh` header comment or the
dashboard artifact).

## Expected state (2026-08-28)

| Rows | Count | Notes                                                              |
|:----:|:-----:|:-------------------------------------------------------------------|
| `ok` | 18    | all four native image-classify lanes minus TVM                     |
| `SKIP` | 2   | `ort-wasi-nn`, `tvm-mobilenet-webgpu`, `image-classify-tvm-native` (blocked) |
| `!argmax` | 1 | `tvm-mobilenet-metal` — upstream apache/tvm#20157 codegen bug        |

Regression triage: any previously-`ok` row flipping to `!argmax` or
`SKIP` on a fresh reproduction is a real issue; the exact per-row
warm-median may drift with system load and hardware.

## First-run fixture bootstrap

Fresh checkouts need model fixtures generated. The bench scripts
emit specific "SKIP: regenerate with ..." messages pointing at the
Python export script for each missing fixture. The chain, in order:

1. Export .tflite for LiteRT lane (`python scripts/tflite_export_mobilenet_v2.py` or copy from a released torchvision model)
2. Export .pte + .pte(webgpu) + .pte(coreml) for ExecuTorch lanes
   (`python ~/git/executorch/scripts/export_mobilenet_v2*.py`, copy to
   `~/git/cognition-models/mobilenet-v2-executorch/`)
3. Export .so + .tar for TVM lanes (`python scripts/tvm-compile-mobilenet-native.py` etc.)
4. Copy `mobilenetv2.onnx` + `mobilenetv2_sample.bin` from
   `~/git/onnxruntime-wasm/tests/fixtures/` for ORT lanes

Fixtures are NOT shipped in this repo. Total size ~40MB across all runtimes.
