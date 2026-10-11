#!/usr/bin/env bash
# TVM MobileNetV2 native aggregator — llvm-target `.so` sidecar run
# through TVM's Relax VirtualMachine in Python. Emits a `BENCH:` line
# whose field shape matches scripts/bench-mobilenetv2-all-runtimes.sh's
# aggregator expectations.
#
# ## What this benches
#
# Same MobileNetV2 ONNX from ~/git/onnxruntime-wasm/tests/fixtures/
# (the fixture the `ort` + `ort-wasi-nn` rows use), compiled to a
# native `.so` via scripts/tvm-compile-mobilenet.py and executed
# through TVM's Relax VM in a fresh Python process. No wasm, no wasi,
# no wgpu — direct native CPU (llvm -mcpu=apple-latest).
#
# Provides the missing apples-to-apples TVM row for the cross-runtime
# aggregator — the existing `tvm` row benches inflect-nano VITS
# decoder, not MobileNetV2, so its numbers weren't directly
# comparable.
#
# Gold: argmax=470 argmax_value=15205.5078 (same as ORT — SAME ONNX
# model + input bytes, different runtime).
#
# ## Usage
#
#   scripts/bench-tvm-mobilenet-native.sh                 # 5 warm runs
#   INFLECT_BENCH_RUNS=3 scripts/bench-tvm-mobilenet-native.sh
#
# ## Prereqs (script SKIPs if any absent)
#
#   - python3 + tvm 0.25+ installed (`python3 -c "import tvm"` works)
#   - ~/git/onnxruntime-wasm/tests/fixtures/mobilenetv2.onnx
#   - ~/git/onnxruntime-wasm/tests/fixtures/mobilenetv2_sample.bin
#
# On first run compiles the .so to
# ~/git/cognition-models/mobilenet-v2-tvm/mobilenet_v2.so (~14.7 MB,
# ~1.5 s compile). Subsequent runs reuse the cached compile.

set -euo pipefail

RUNS="${INFLECT_BENCH_RUNS:-10}"

ROOT="$(cd "$(dirname "$0")/.." && pwd)"

ORT_WASM_ROOT="${ORT_WASM_ROOT:-$HOME/git/onnxruntime-wasm}"
COGNITION_MODELS_DIR="${COGNITION_MODELS_DIR:-$HOME/git/cognition-models}"
ONNX="$ORT_WASM_ROOT/tests/fixtures/mobilenetv2.onnx"
SAMPLE="$ORT_WASM_ROOT/tests/fixtures/mobilenetv2_sample.bin"
OUT_SO="$COGNITION_MODELS_DIR/mobilenet-v2-tvm/mobilenet_v2.so"
COMPILE_SCRIPT="$ROOT/scripts/tvm-compile-mobilenet.py"

skip() { echo "SKIP tvm-mobilenet: $1" >&2; exit 0; }

command -v python3 >/dev/null 2>&1 || skip "python3 not installed"
python3 -c "import tvm" >/dev/null 2>&1 || skip "tvm not installed (pip install tvm)"
[ -f "$ONNX" ]           || skip "onnx fixture missing: $ONNX"
[ -f "$SAMPLE" ]         || skip "sample fixture missing: $SAMPLE"
[ -f "$COMPILE_SCRIPT" ] || skip "compile script missing: $COMPILE_SCRIPT"

# Compile on first run. Cached across invocations — MobileNetV2 ONNX
# is stable so the .so is deterministic.
if [ ! -f "$OUT_SO" ]; then
  echo "==> compiling MobileNetV2 to $OUT_SO (one-time, ~1.5s)" >&2
  python3 "$COMPILE_SCRIPT" "$ONNX" "$OUT_SO" --sample "$SAMPLE" 2>&1 | \
    grep -E "^(build:|exported|argmax=|SUMMARY)" >&2 || true
fi

if [ ! -f "$OUT_SO" ]; then
  echo "bench-tvm-mobilenet-native: compile produced no .so" >&2
  exit 1
fi

echo "==> running $RUNS warm iterations through TVM Relax VM" >&2

# Runner: emits one BENCH: line at the end matching the shape the
# cross-runtime aggregator expects.
python3 - "$OUT_SO" "$SAMPLE" "$RUNS" <<'PY_EOF'
import sys, time
import numpy as np
import tvm
from tvm import relax

out_so, sample_path, runs = sys.argv[1], sys.argv[2], int(sys.argv[3])
dev = tvm.runtime.cpu(0)
vm = relax.VirtualMachine(tvm.runtime.load_module(out_so), dev)

sample = np.frombuffer(open(sample_path, "rb").read(), dtype=np.float32).reshape(1, 3, 224, 224)

def n2t(a):
    t = tvm.runtime.empty(a.shape, str(a.dtype), dev)
    t.copyfrom(a)
    return t

x = n2t(sample)

cold_t0 = time.perf_counter()
out = vm["main"](x)
out_np = out.numpy() if hasattr(out, "numpy") else np.asarray(out)
cold_ms = (time.perf_counter() - cold_t0) * 1000

warm = []
for _ in range(runs):
    t0 = time.perf_counter()
    out = vm["main"](x)
    _ = out.numpy() if hasattr(out, "numpy") else np.asarray(out)
    warm.append((time.perf_counter() - t0) * 1000)

flat = out_np.flatten()
argmax = int(np.argmax(flat))
argmax_value = float(flat[argmax])
samples = int(flat.size)
warm_sorted = sorted(warm)
n = len(warm_sorted)
warm_med = warm_sorted[n // 2] if n % 2 == 1 else 0.5 * (warm_sorted[n // 2 - 1] + warm_sorted[n // 2])
warm_min = warm_sorted[0]
warm_max = warm_sorted[-1]

print(
    f"BENCH: provider=tvm-mobilenet-native model=mobilenetv2 runs={runs} "
    f"inference_median_ms={warm_med:.2f} inference_min_ms={warm_min:.2f} inference_max_ms={warm_max:.2f} "
    f"cold_inference_ms={cold_ms:.2f} samples={samples} "
    f"argmax={argmax} argmax_value={argmax_value:.4f}"
)
PY_EOF
