#!/usr/bin/env bash
# scripts/bench-ort-outlier-repro.sh — burn-in reproducer for the
# rare-outlier pattern documented in spec §7.7 (an iter comes in
# 5-7× slower than the config's baseline min, uncorrelated with
# thermal state).
#
# The pattern reproduces roughly 1-in-10 iterations under the
# standard cooled bench, which floods a `RUST_LOG=ort=verbose`
# tracing filter with non-anomalous noise.  This script runs a
# burn-in loop of cache-mode transitions, captures per-iter
# timing + a subset of ORT stderr, and flags iters that exceed
# `OUTLIER_RATIO * min` in the summary — so a follow-up
# investigator can attach ORT verbose logs and correlate against
# a small set of anomalous iters instead of hundreds of iters.
#
# Usage:
#   bash scripts/bench-ort-outlier-repro.sh
#   ITERS_PER_CONFIG=5 CYCLES=6 bash scripts/bench-ort-outlier-repro.sh
#   ORT_LOG_LEVEL=warning bash scripts/bench-ort-outlier-repro.sh
#
# Env knobs (all optional):
#   ITERS_PER_CONFIG  iters at each cache-mode config per cycle (default: 3)
#   CYCLES            outer cycles (default: 4) — total iters = CYCLES ×
#                     |configs| × ITERS_PER_CONFIG
#   COOL_SECS         cooldown after each cache-mode transition (default: 30)
#   OUTLIER_RATIO     flag threshold in units of config-min (default: 2.5)
#   ORT_LOG_LEVEL     forwarded to the runner; when set to `warning` or
#                     `info` captures ORT's internal per-EP stream on
#                     stderr around each iter for the outlier
#                     investigation
#   ORT_DYLIB_PATH    required — path to the source-built libonnxruntime.dylib
#
# Output: per-iter times + a `>>> OUTLIER` line for anomalous iters
# with the surrounding ORT stderr excerpt.  A trailing summary of
# how many iters were flagged per config.

set -uo pipefail

MODEL_DIR="${MODEL_DIR:-/Users/zacharywhitley/.claude/jobs/6fa1b494/tmp/ocr-full-models-base}"
IMAGE="${IMAGE:-/Users/zacharywhitley/.claude/jobs/6fa1b494/tmp/test_page.png}"
BIN="${BIN:-/Users/zacharywhitley/git/cognition/target/release/ocr-pipeline-composed-host}"
COMPONENT="${COMPONENT:-/Users/zacharywhitley/git/cognition/dist/ocr-pipeline-ort.wasm}"
ITERS_PER_CONFIG="${ITERS_PER_CONFIG:-3}"
CYCLES="${CYCLES:-4}"
COOL_SECS="${COOL_SECS:-30}"
OUTLIER_RATIO="${OUTLIER_RATIO:-2.5}"

: "${ORT_DYLIB_PATH:?ORT_DYLIB_PATH must be set (path to libonnxruntime.dylib)}"

unset WASI_SDK_PATH WASI_SDK_DIR WASI_SDK_PREFIX

# JSON config vocab.  Cache-mode transitions across cycles are
# the trigger we're probing — same order as spec §7.7 mentions
# (bucket → disabled → lazy-release surfaced the anomaly in the
# 2026-09-25 PM cache-modes bench).
JSON_BKT='{"web-gpu":{"storage-buffer-cache-mode":"bucket","uniform-buffer-cache-mode":"bucket","query-resolve-buffer-cache-mode":"bucket","default-buffer-cache-mode":"bucket"}}'
JSON_DIS='{"web-gpu":{"storage-buffer-cache-mode":"disabled","uniform-buffer-cache-mode":"disabled","query-resolve-buffer-cache-mode":"disabled","default-buffer-cache-mode":"disabled"}}'
JSON_LR='{"web-gpu":{"storage-buffer-cache-mode":"lazy-release","uniform-buffer-cache-mode":"lazy-release","query-resolve-buffer-cache-mode":"lazy-release","default-buffer-cache-mode":"lazy-release"}}'
JSON_SIM='{"web-gpu":{"storage-buffer-cache-mode":"simple","uniform-buffer-cache-mode":"simple","query-resolve-buffer-cache-mode":"simple","default-buffer-cache-mode":"simple"}}'

# One transition sequence per cycle — deliberately alternates
# aggressive vs conservative modes.  A stable ORT WebGPU EP
# would produce equivalent timings within each config's iters;
# the outlier hypothesis says the transition itself invalidates
# buffer-pool state.
CONFIGS=(
    "Bucket|$JSON_BKT"
    "Disabled|$JSON_DIS"
    "LazyRelease|$JSON_LR"
    "Simple|$JSON_SIM"
)

# Storage: per-config min + all iters (for outlier detection at the end).
declare -A MIN_TIME
declare -A ITERS_LIST

run_one() {
    local json="$1"; shift
    local log_out="$1"; shift
    # Route ORT_LOG_LEVEL through if set — enables the internal
    # per-EP stream on the runner.  Captured to stderr file so
    # anomalous iters retain the surrounding trace.
    INFERENCE_PROVIDER_ORT_EP_OPTIONS_JSON="$json" \
        "$BIN" --component "$COMPONENT" \
               --model-dir "$MODEL_DIR" \
               --image "$IMAGE" \
               --execution-provider web-gpu \
               2>"$log_out"
}

echo "=== bench-ort-outlier-repro (cycles=$CYCLES, iters/config=$ITERS_PER_CONFIG, cool=${COOL_SECS}s, outlier=${OUTLIER_RATIO}x) ==="
echo "image:     $IMAGE"
echo "model-dir: $MODEL_DIR"
echo "component: $COMPONENT"
echo "ORT_LOG:   ${ORT_LOG_LEVEL:-<unset>}"
echo ""

LOG_DIR="$(mktemp -d -t ort-outlier.XXXX)"
echo "per-iter ORT stderr logs → $LOG_DIR"
echo ""

for cycle in $(seq 1 "$CYCLES"); do
    echo "─── cycle $cycle ───"
    for cfg in "${CONFIGS[@]}"; do
        IFS='|' read -r label json <<<"$cfg"
        for iter in $(seq 1 "$ITERS_PER_CONFIG"); do
            log="$LOG_DIR/cycle${cycle}-${label}-iter${iter}.stderr"
            run_one "$json" "$log"
            t=$(grep -E '^inference:' "$log" | awk '{print $2}' | sed 's/s$//')
            if [ -z "$t" ]; then
                printf '  %-15s iter %d: FAIL\n' "$label" "$iter"
                continue
            fi
            printf '  %-15s iter %d: %ss  (log: cycle%d-%s-iter%d.stderr)\n' \
                "$label" "$iter" "$t" "$cycle" "$label" "$iter"
            ITERS_LIST["$label"]="${ITERS_LIST[$label]:-} $t:$log"
            # Update per-config min.
            prev="${MIN_TIME[$label]:-}"
            if [ -z "$prev" ] || awk -v a="$t" -v b="$prev" 'BEGIN { exit !(a < b) }'; then
                MIN_TIME["$label"]=$t
            fi
        done
        sleep "$COOL_SECS"
    done
done

echo ""
echo "=== outlier summary (>${OUTLIER_RATIO}x config-min) ==="
any=0
for cfg in "${CONFIGS[@]}"; do
    IFS='|' read -r label _ <<<"$cfg"
    min="${MIN_TIME[$label]:-}"
    [ -z "$min" ] && continue
    thresh=$(awk -v m="$min" -v r="$OUTLIER_RATIO" 'BEGIN { print m*r }')
    printf '  %s: min=%s  outlier-threshold=%.3fs\n' "$label" "$min" "$thresh"
    for pair in ${ITERS_LIST[$label]}; do
        t="${pair%%:*}"
        log="${pair##*:}"
        exceeds=$(awk -v v="$t" -v th="$thresh" 'BEGIN { print (v > th) ? 1 : 0 }')
        if [ "$exceeds" = "1" ]; then
            any=$(( any + 1 ))
            printf '    >>> OUTLIER  %ss  (log: %s)\n' "$t" "$(basename "$log")"
        fi
    done
done
echo ""
if [ "$any" -gt 0 ]; then
    echo "$any outlier iter(s) flagged.  For each, ORT stderr is at $LOG_DIR/<log-basename>."
    echo "If ORT_LOG_LEVEL=warning or higher was set, those logs will show"
    echo "internal per-EP events (shader-compile, buffer-pool state) around the"
    echo "anomalous iter — grep for 'webgpu' / 'shader' / 'buffer' to spot the"
    echo "transition that invalidated state."
else
    echo "No outliers flagged in this run.  Try raising CYCLES to increase the"
    echo "chance of catching the ~1-in-10 anomaly, or lower OUTLIER_RATIO to"
    echo "flag milder deviations."
fi
