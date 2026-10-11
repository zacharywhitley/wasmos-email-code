#!/usr/bin/env bash
# TVM MobileNetV2 Metal aggregator — Metal-target `.so` sidecar run
# through TVM's Relax VirtualMachine on `tvm.metal(0)`. Emits a
# `BENCH:` line whose shape matches
# scripts/bench-mobilenetv2-all-runtimes.sh's aggregator expectations.
#
# ## What this benches
#
# Same MobileNetV2 ONNX fixture as `bench-tvm-mobilenet-native.sh`
# (~/git/onnxruntime-wasm/tests/fixtures/mobilenetv2.onnx), compiled
# via `scripts/tvm-compile-mobilenet-metal.py` to a Metal `.so` and
# executed on Apple Silicon via `tvm.metal(0)`. Direct native GPU;
# no wasm, no wasi, no wgpu-native.
#
# ## KNOWN BLOCKER (Metal codegen bug)
#
# On TVM 0.25 the Metal codegen produces silently-wrong output for
# MobileNetV2: argmax=867 (gold=470), argmax_value ~ 1.09e12 (gold =
# 15205.51). Warm inference IS very fast (~6.7 ms warm median vs
# ~268 ms for the LLVM row), but the numeric output is corrupted.
#
# This is the same class of failure as
# `docs/tvm-metal-codegen-bug-repro/` (upstream apache/tvm#20157).
# The 174-node repro documents a WaveNet gated tanh*sigmoid trigger
# pattern; MobileNetV2 has a different topology (Conv + BN + ReLU6
# + inverted residuals) but its output magnitude here (~1.09e12 —
# way outside softmax input range) points at the same class of
# codegen defect: silently-wrong buffer offsets / memory reuse.
#
# The aggregator's per-leg gold check surfaces this as
# `!argmax(gold=470)` in the notes column. That is the intended
# behaviour — the row exists to make the blocker visible in the
# cross-runtime table, not to claim a working measurement.
#
# ## Future work
#
# * Retry once the upstream Metal codegen fix from #20157 lands and
#   is released. If argmax matches gold, this row becomes a real
#   perf claim (a ~40x speedup over the LLVM row would drop native
#   TVM into a competitive position vs ExecuTorch native XNNPACK).
# * TVM's `Target("webgpu")` codegen was investigated as a fallback
#   but the pip-installed TVM 0.25 wheel does NOT build in the
#   WebGPU runtime — `tvm.runtime.enabled("webgpu")` raises and
#   `tvm.runtime.webgpu(0)` returns None. WebGPU-target artifacts
#   are `.tar` files intended for a wasm-side loader
#   (see `~/git/tegmentum/tvm-rt-wasm/test/compile_encoder_webgpu.py`),
#   not directly loadable from Python's Relax VM. Adding a
#   wasm-side MobileNetV2 loader is future work.
#
# ## Usage
#
#   scripts/bench-tvm-mobilenet-metal.sh                 # 5 warm runs
#   INFLECT_BENCH_RUNS=3 scripts/bench-tvm-mobilenet-metal.sh
#
# ## Prereqs (SKIPs if absent)
#
#   - python3 + apache-tvm 0.25+ (`python3 -c "import tvm"` works)
#   - Metal-capable device (`python3 -c "import tvm; tvm.metal(0)"` works)
#   - ~/git/onnxruntime-wasm/tests/fixtures/mobilenetv2.onnx
#   - ~/git/onnxruntime-wasm/tests/fixtures/mobilenetv2_sample.bin
#
# On first run compiles the .so to
# ~/git/cognition-models/mobilenet-v2-tvm-metal/mobilenet_v2_metal.so
# (~15 MB, ~15 s compile — Metal codegen is slower than LLVM).

set -euo pipefail

RUNS="${INFLECT_BENCH_RUNS:-10}"

ROOT="$(cd "$(dirname "$0")/.." && pwd)"

ORT_WASM_ROOT="${ORT_WASM_ROOT:-$HOME/git/onnxruntime-wasm}"
COGNITION_MODELS_DIR="${COGNITION_MODELS_DIR:-$HOME/git/cognition-models}"
ONNX="$ORT_WASM_ROOT/tests/fixtures/mobilenetv2.onnx"
SAMPLE="$ORT_WASM_ROOT/tests/fixtures/mobilenetv2_sample.bin"
OUT_SO="$COGNITION_MODELS_DIR/mobilenet-v2-tvm-metal/mobilenet_v2_metal.so"
COMPILE_SCRIPT="$ROOT/scripts/tvm-compile-mobilenet-metal.py"

skip() { echo "SKIP tvm-mobilenet-metal: $1" >&2; exit 0; }

command -v python3 >/dev/null 2>&1 || skip "python3 not installed"
python3 -c "import tvm" >/dev/null 2>&1 || skip "tvm not installed (pip install apache-tvm)"
python3 -c "import tvm; assert tvm.metal(0).exist" >/dev/null 2>&1 || skip "no metal device"
[ -f "$ONNX" ]           || skip "onnx fixture missing: $ONNX"
[ -f "$SAMPLE" ]         || skip "sample fixture missing: $SAMPLE"
[ -f "$COMPILE_SCRIPT" ] || skip "compile script missing: $COMPILE_SCRIPT"

# Compile on first run. Cached across invocations — MobileNetV2 ONNX +
# TVM version are stable so the .so is deterministic. Note the compile
# script exits non-zero on correctness mismatch; we tolerate that here
# because the codegen bug is a KNOWN blocker we still want to surface
# in the aggregator (see header). If the .so is present we assume the
# prior compile succeeded well enough to be loadable — the bench loop
# below performs its own numeric check and the aggregator's gold check
# will flag the row.
if [ ! -f "$OUT_SO" ]; then
  echo "==> compiling MobileNetV2 to Metal $OUT_SO (one-time, ~15s)" >&2
  # Do not `|| true` here so a HARD compile failure (e.g. Metal target
  # not available at all) still surfaces. Correctness-mismatch (exit 2)
  # is tolerated below.
  set +e
  python3 "$COMPILE_SCRIPT" "$ONNX" "$OUT_SO" --sample "$SAMPLE" 2>&1 | \
    grep -E "^(build:|exported|argmax=|CORRECTNESS|SUMMARY|FAIL)" >&2 || true
  compile_rc=${PIPESTATUS[0]}
  set -e
  if [ ! -f "$OUT_SO" ]; then
    if [ "$compile_rc" -ne 0 ]; then
      skip "compile failed (rc=$compile_rc) and no .so produced"
    else
      skip "compile produced no .so"
    fi
  fi
  if [ "$compile_rc" -eq 2 ]; then
    echo "==> WARN: compile reported correctness mismatch — see header for known Metal codegen bug" >&2
  elif [ "$compile_rc" -ne 0 ]; then
    echo "==> WARN: compile exited $compile_rc (proceeding — .so is present)" >&2
  fi
fi

echo "==> running $RUNS warm iterations through TVM Relax VM on metal(0)" >&2

# Runner: emits one BENCH: line at the end. Includes the ACTUAL argmax
# / argmax_value observed on the Metal device (which on TVM 0.25 will
# not match the LLVM gold — the aggregator's per-leg check surfaces
# this).
python3 - "$OUT_SO" "$SAMPLE" "$RUNS" <<'PY_EOF'
import sys, time
import numpy as np
import tvm
from tvm import relax

out_so, sample_path, runs = sys.argv[1], sys.argv[2], int(sys.argv[3])
dev = tvm.metal(0)
vm = relax.VirtualMachine(tvm.runtime.load_module(out_so), dev)

sample = np.frombuffer(open(sample_path, "rb").read(), dtype=np.float32).reshape(1, 3, 224, 224)

def n2t(a):
    t = tvm.runtime.empty(a.shape, str(a.dtype), dev)
    t.copyfrom(a)
    return t

x = n2t(sample)

cold_t0 = time.perf_counter()
out = vm["main"](x)
dev.sync()
out_np = out.numpy() if hasattr(out, "numpy") else np.asarray(out)
cold_ms = (time.perf_counter() - cold_t0) * 1000

warm = []
for _ in range(runs):
    t0 = time.perf_counter()
    out = vm["main"](x)
    dev.sync()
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
    f"BENCH: provider=tvm-mobilenet-metal model=mobilenetv2 runs={runs} "
    f"inference_median_ms={warm_med:.2f} inference_min_ms={warm_min:.2f} inference_max_ms={warm_max:.2f} "
    f"cold_inference_ms={cold_ms:.2f} samples={samples} "
    f"argmax={argmax} argmax_value={argmax_value:.4f}"
)
PY_EOF
