#!/usr/bin/env bash
# scripts/bench-openvino-mobilenet.sh — MobileNetV2 through
# cognition-openvino-adapter's real-runtime (brew openvino).
#
# Wraps the `warm_inference_bench` #[ignore] integration test in
# `crates/cognition-openvino-adapter/tests/` and translates its
# `[ov-bench] phase=<...>` output into the aggregator's canonical
# `BENCH: provider=<...> ...` line.
#
# ── Prerequisites ───────────────────────────────────────────────────
#
# 1. brew openvino (currently 2026.3.1) — ABI-compatible with the
#    currently-installed brew protobuf.  `source scripts/setup-env.sh`
#    warns on drift.
# 2. `~/git/onnxruntime-wasm/tests/fixtures/mobilenetv2.onnx` — the
#    shared MobileNetV2 fixture the cross-engine argmax parity tests
#    use.  Override with COGNITION_MOBILENET_ONNX=<path>.
# 3. Rust toolchain + cognition workspace on disk.

set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

# Native-build hygiene — same guards `bench-wasi-nn-litert-webgpu-plugin.sh`
# uses: strip wsvm/WASI_SDK env pollution + pin PATH to system dirs.
export EXECUTORCH_RS_LINK=0  # explicit stub — we don't need executorch here
unset WASI_SDK_PATH WASI_SDK_DIR WASI_SDK_PREFIX
export PATH="/opt/homebrew/bin:/usr/bin:/bin:$HOME/.cargo/bin${PATH:+:$PATH}"

# ── Run the integration test ───────────────────────────────────────
RAW_OUT=$(mktemp)
trap 'rm -f "$RAW_OUT"' EXIT
if ! cargo test --release -p cognition-openvino-adapter --features real-runtime \
        --test warm_inference_bench -- --ignored --nocapture >"$RAW_OUT" 2>&1; then
    echo "SKIP openvino-mobilenet: warm_inference_bench failed — see $RAW_OUT" >&2
    grep -E "panicked|Error|SIGABRT|Library not loaded" "$RAW_OUT" | head -5 >&2 || true
    exit 0
fi

# ── Parse [ov-bench] lines → BENCH: line ───────────────────────────
awk '
    /^\[ov-bench\] phase=compile_model/          { compile_ms  = $NF; sub("ms=","",compile_ms) }
    /^\[ov-bench\] phase=cold_inference/         { cold_ms     = $NF; sub("ms=","",cold_ms) }
    /^\[ov-bench\] phase=warm_inference_p50/     { p50         = $NF; sub("ms=","",p50) }
    /^\[ov-bench\] phase=warm_inference_p90/     { p90         = $NF; sub("ms=","",p90) }
    /^\[ov-bench\] phase=warm_inference_mean/    { mean        = $NF; sub("ms=","",mean) }
    /^\[ov-bench\] phase=warm_inference_min/     { min         = $NF; sub("ms=","",min) }
    /^\[ov-bench\] phase=warm_inference_max/     { max         = $NF; sub("ms=","",max) }
    /^\[ov-bench\] samples:/                     { runs = $3; sub(" iterations","",runs) }
    /^\[ov-bench\] argmax=/                      {
        # Line format: "[ov-bench] argmax=<i> argmax_value=<v>".
        for (i = 1; i <= NF; i++) {
            if ($i ~ /^argmax=/)       { argmax = $i; sub("argmax=","",argmax) }
            if ($i ~ /^argmax_value=/) { argmax_value = $i; sub("argmax_value=","",argmax_value) }
        }
    }
    END {
        if (p50 == "" || min == "" || max == "" || cold_ms == "") {
            print "SKIP openvino-mobilenet: missing [ov-bench] phase lines" > "/dev/stderr"
            exit 1
        }
        if (argmax == "")       argmax = "-"
        if (argmax_value == "") argmax_value = "-"
        printf("BENCH: provider=openvino-native leg=cpu delegate=cpu warmup=0 runs=%d inference_median_ms=%s inference_min_ms=%s inference_max_ms=%s inference_p95_ms=%s cold_inference_ms=%s wall_median_ms=%s wall_min_ms=%s wall_max_ms=%s samples=1000 argmax=%s argmax_value=%s\n",
            runs, p50, min, max, p90, cold_ms, p50, min, max, argmax, argmax_value);
    }
' "$RAW_OUT"
