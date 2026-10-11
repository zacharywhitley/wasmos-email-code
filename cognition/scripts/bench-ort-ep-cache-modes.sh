#!/usr/bin/env bash
# Slice C.1 cache-mode benchmark on the source-built ORT WebGPU EP.
#
# Verifies the "native EP already has fork perf-lever equivalents"
# discovery by measuring inference time under different
# BufferCacheMode settings (Disabled / LazyRelease / Simple / Bucket)
# and comparing to CPU + CoreML baselines.
#
# Each config runs N iterations; we report min + median across
# the iterations so cold-start doesn't dominate.
#
# Test workload: test_page.png (7 KB, 4 words) through
# ocr-pipeline-ort.wasm — same fixture the Slice B.2 landing
# verified with.

# NOTE: no `set -e` — grep on stderr may miss the inference line
# on a transient failure (e.g. libc++abi mutex on shutdown that
# takes down the whole process before the inference: line
# reaches stderr); we want to keep iterating rather than bail.
set -uo pipefail

MODEL_DIR=/Users/zacharywhitley/.claude/jobs/6fa1b494/tmp/ocr-full-models
IMAGE=/Users/zacharywhitley/.claude/jobs/6fa1b494/tmp/test_page.png
BIN=/Users/zacharywhitley/git/cognition/target/release/ocr-pipeline-composed-host
COMPONENT=/Users/zacharywhitley/git/cognition/dist/ocr-pipeline-ort.wasm
ITERS=5

export ORT_DYLIB_PATH=/Users/zacharywhitley/.tegmentum/ort-webgpu-macos/libonnxruntime.dylib
# Same env hygiene scripts/native-build.sh applies — the wsvm
# WASI SDK path bleeds into ort-sys's runtime linker resolution
# and can cause opaque WebGPU EP register failures.
unset WASI_SDK_PATH WASI_SDK_DIR WASI_SDK_PREFIX

run_one() {
    # Extract the "inference: N.NNNs" line from stderr.  Returns
    # the seconds as a floating-point number, or empty string on
    # failure (bench keeps going).
    local out
    out=$("$BIN" --component "$COMPONENT" \
                 --model-dir "$MODEL_DIR" \
                 --image "$IMAGE" \
                 "$@" 2>&1)
    echo "$out" | grep -E '^inference:' | awk '{print $2}' | sed 's/s$//'
}

bench() {
    local label="$1"
    shift
    printf '\n%s\n' "== $label =="
    local times=()
    for i in $(seq 1 "$ITERS"); do
        local t
        t=$(run_one "$@")
        if [[ -z "$t" ]]; then
            printf '  iter %d: FAIL (no inference: line)\n' "$i"
            continue
        fi
        times+=("$t")
        printf '  iter %d: %ss\n' "$i" "$t"
    done
    if [[ ${#times[@]} -eq 0 ]]; then
        printf '  --> ALL FAILED\n'
        return
    fi
    local sorted
    sorted=($(printf '%s\n' "${times[@]}" | sort -n))
    local min="${sorted[0]}"
    local mid=$(( ${#sorted[@]} / 2 ))
    local median="${sorted[$mid]}"
    printf '  --> min=%ss median=%ss (n=%d)\n' "$min" "$median" "${#times[@]}"
}

bench "CPU baseline (no EP)"

bench "CoreML default" \
    --execution-provider coreml

bench "WebGPU defaults" \
    --execution-provider web-gpu

# Slice C.1 cache-mode variations for WebGPU.
INFERENCE_PROVIDER_ORT_EP_OPTIONS_JSON='{"web-gpu":{"storage-buffer-cache-mode":"disabled","uniform-buffer-cache-mode":"disabled","query-resolve-buffer-cache-mode":"disabled","default-buffer-cache-mode":"disabled"}}' \
bench "WebGPU cache=Disabled" --execution-provider web-gpu

INFERENCE_PROVIDER_ORT_EP_OPTIONS_JSON='{"web-gpu":{"storage-buffer-cache-mode":"lazy-release","uniform-buffer-cache-mode":"lazy-release","query-resolve-buffer-cache-mode":"lazy-release","default-buffer-cache-mode":"lazy-release"}}' \
bench "WebGPU cache=LazyRelease" --execution-provider web-gpu

INFERENCE_PROVIDER_ORT_EP_OPTIONS_JSON='{"web-gpu":{"storage-buffer-cache-mode":"simple","uniform-buffer-cache-mode":"simple","query-resolve-buffer-cache-mode":"simple","default-buffer-cache-mode":"simple"}}' \
bench "WebGPU cache=Simple" --execution-provider web-gpu

INFERENCE_PROVIDER_ORT_EP_OPTIONS_JSON='{"web-gpu":{"storage-buffer-cache-mode":"bucket","uniform-buffer-cache-mode":"bucket","query-resolve-buffer-cache-mode":"bucket","default-buffer-cache-mode":"bucket"}}' \
bench "WebGPU cache=Bucket" --execution-provider web-gpu
