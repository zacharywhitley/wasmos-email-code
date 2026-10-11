#!/usr/bin/env bash
# scripts/bench-ort-ep-cooled.sh — thermal-neutral EP benchmark.
#
# Codifies the interleaved-with-cooldown methodology from the
# 2026-09-25 PM audit that revised the flagship TrOCR-base
# headline (see docs/spec/host-onnx-runtime-execution-providers.md
# §7.7).  Every config runs one iteration per outer rep in
# registration order, then the loop sleeps `COOL_SECS` before
# switching to the next config — so the CPU never runs two
# heavy iters back-to-back, and no config is disadvantaged by
# being measured after a preceding config's thermal load.
#
# Use for:
#   * headline "compute-bound single-shot" measurements
#   * spec-doc claims where a naive back-to-back number would
#     silently include Apple silicon P-core thermal throttle
#
# Do NOT use for:
#   * batch/streaming throughput claims — those are correctly
#     measured back-to-back so the sustained-load characteristic
#     dominates the number (see spec §7.6 / §7.7).
#
# Usage:
#   bash scripts/bench-ort-ep-cooled.sh                       # TrOCR-base defaults
#   ITERS=5 COOL_SECS=90 bash scripts/bench-ort-ep-cooled.sh
#   IMAGE=/path/other.png bash scripts/bench-ort-ep-cooled.sh
#   CONFIG_PROFILE=cache-modes bash scripts/bench-ort-ep-cooled.sh
#   CONFIG_PROFILE=preferred-layout bash scripts/bench-ort-ep-cooled.sh
#   WORKLOAD=whisper AUDIO=/path/jfk.wav bash scripts/bench-ort-ep-cooled.sh
#   WORKLOAD=embed bash scripts/bench-ort-ep-cooled.sh
#   WORKLOAD=embed-e5 bash scripts/bench-ort-ep-cooled.sh
#   WORKLOAD=gliner GLINER_LABELS=person,organization bash scripts/bench-ort-ep-cooled.sh
#
# Env knobs:
#   WORKLOAD          "ocr" (default), "whisper", "embed", "embed-e5", "gliner", "vit"
#   MODEL_DIR         model bundle root (default depends on WORKLOAD)
#   IMAGE / AUDIO / TEXT
#                     input file/text (IMAGE for ocr, AUDIO for whisper,
#                     TEXT for embed/embed-e5/gliner)
#   WHISPER_MODEL     whisper bundle name inside MODEL_DIR (default small-en)
#   GLINER_LABELS     comma-sep labels for gliner (default person,organization,location,date)
#   BIN, COMPONENT    runner binary + composed wasm (defaults from WORKLOAD)
#   ITERS             reps per config (default: 3)
#   COOL_SECS         sleep between config switches (default: 60)
#   CONFIG_PROFILE    named config set — "ep" (default), "cache-modes",
#                     "graph-capture", "preferred-layout", "all"
#   ORT_DYLIB_PATH    required — points at libonnxruntime.dylib
#
# Runner-side EP-selection support (per WORKLOAD):
#   * ocr       — supports --execution-provider (webgpu-macos feature)
#   * whisper   — supports --execution-provider (webgpu-macos feature)
#   * embed / embed-e5 / gliner — NO --execution-provider flag; rely
#     on INFERENCE_PROVIDER_ORT_EP + ORT_EP env vars which flow
#     through inference-provider-ort at load time.  The `ep` profile
#     translates its cli args accordingly.  WebGPU cleanup on these
#     runners may hit the Dawn shutdown-mutex (no _exit(0) shim) but
#     the inference: line is captured before shutdown.

# NOTE: no `set -e` — grep on stderr may miss the inference
# line on a transient failure (libc++abi mutex on shutdown can
# take down the process before the inference: line reaches
# stderr).  Keep iterating rather than bail.
set -uo pipefail

WORKLOAD="${WORKLOAD:-ocr}"
ITERS="${ITERS:-3}"
COOL_SECS="${COOL_SECS:-60}"
CONFIG_PROFILE="${CONFIG_PROFILE:-ep}"

: "${ORT_DYLIB_PATH:?ORT_DYLIB_PATH must be set (path to libonnxruntime.dylib)}"

# Workload-specific defaults + input-flag shape.  Runner binaries
# share the `--component / --model-dir / --execution-provider`
# convention; the input flag differs (`--image` vs `--audio`) and
# whisper takes an extra `--model <bundle-name>` hint.
# Per-workload defaults:
#   HAS_EP_FLAG=1 → runner accepts `--execution-provider <cpu|coreml|web-gpu>`
#   HAS_EP_FLAG=0 → runner does not; ep profile uses env vars instead
#   COMPONENT_FLAG   → CLI flag naming the composed wasm (usually --component,
#                       gliner uses --wasm)
COMPONENT_FLAG="--component"

case "$WORKLOAD" in
    ocr)
        MODEL_DIR="${MODEL_DIR:-/Users/zacharywhitley/.claude/jobs/6fa1b494/tmp/ocr-full-models-base}"
        IMAGE="${IMAGE:-/Users/zacharywhitley/.claude/jobs/6fa1b494/tmp/test_page.png}"
        BIN="${BIN:-/Users/zacharywhitley/git/cognition/target/release/ocr-pipeline-composed-host}"
        COMPONENT="${COMPONENT:-/Users/zacharywhitley/git/cognition/dist/ocr-pipeline-ort.wasm}"
        INPUT_FLAG=(--image "$IMAGE")
        WORKLOAD_EXTRA_ARGS=()
        INPUT_LABEL="$IMAGE"
        HAS_EP_FLAG=1
        ;;
    whisper)
        MODEL_DIR="${MODEL_DIR:-/Users/zacharywhitley/.claude/jobs/6fa1b494/tmp/whisper-models-small}"
        AUDIO="${AUDIO:-/Users/zacharywhitley/.claude/jobs/6fa1b494/tmp/speech30.wav}"
        WHISPER_MODEL="${WHISPER_MODEL:-small-en}"
        BIN="${BIN:-/Users/zacharywhitley/git/cognition/target/release/whisper-composed-host}"
        COMPONENT="${COMPONENT:-/Users/zacharywhitley/git/cognition/dist/whisper-ort.wasm}"
        INPUT_FLAG=(--audio "$AUDIO")
        WORKLOAD_EXTRA_ARGS=(--model "$WHISPER_MODEL")
        INPUT_LABEL="$AUDIO"
        HAS_EP_FLAG=1
        ;;
    embed)
        # nomic-embed-text-v1.5 through embed-component-wasmos-linked.
        # embed guest calls `load("nomic-embed-text-v1.5")` — MODEL_DIR
        # is the PARENT dir preopened at /models, not the bundle itself.
        # Note: uses `wasmos-host-primitives` (not w48) which doesn't
        # yet route session-options.execution-providers to ORT; the
        # --execution-provider flag propagates env vars but the
        # session runs CPU regardless.
        MODEL_DIR="${MODEL_DIR:-/Users/zacharywhitley/git/cognition-models}"
        TEXT="${TEXT:-The quick brown fox jumps over the lazy dog.}"
        BIN="${BIN:-/Users/zacharywhitley/git/cognition/target/release/embed-component-wasmos-linked}"
        COMPONENT="${COMPONENT:-/Users/zacharywhitley/git/cognition/dist/nomic-ai-nomic-embed-text-v1.5.composed.wasm}"
        INPUT_FLAG=(--text "$TEXT")
        WORKLOAD_EXTRA_ARGS=()
        INPUT_LABEL="text=${TEXT:0:40}..."
        HAS_EP_FLAG=1
        ;;
    embed-e5)
        # e5-small-v2 through embed-e5-component-wasmos-linked.
        # Composed guest at dist/embed-e5.composed.wasm.
        # Runner preopen was normalized 2026-09-26 PM to match
        # the nomic-embed convention (`--model-dir` = parent dir,
        # guest walks into `<name>/`).
        MODEL_DIR="${MODEL_DIR:-/Users/zacharywhitley/git/cognition-models}"
        TEXT="${TEXT:-The quick brown fox jumps over the lazy dog.}"
        BIN="${BIN:-/Users/zacharywhitley/git/cognition/target/release/embed-e5-component-wasmos-linked}"
        COMPONENT="${COMPONENT:-/Users/zacharywhitley/git/cognition/dist/embed-e5.composed.wasm}"
        INPUT_FLAG=(--text "$TEXT")
        WORKLOAD_EXTRA_ARGS=()
        INPUT_LABEL="text=${TEXT:0:40}..."
        HAS_EP_FLAG=1
        ;;
    vit)
        # google-vit-base-patch16-224 (or any single-graph ViT
        # ONNX) through cognition-vit-classify.  Composed guest
        # in dist/image-classification.vit.wasm reads model.onnx
        # from --model-dir at runtime (same convention as embed).
        # Landed 2026-09-26 to unblock the §7.10 "ViT quantization"
        # tbd cell.  Uses wasmos-host-primitives-w48 (like gliner)
        # so EP-selection actually routes through to ORT.
        MODEL_DIR="${MODEL_DIR:-/Users/zacharywhitley/git/cognition-models/google-vit-base-patch16-224}"
        IMAGE="${IMAGE:-/Users/zacharywhitley/.claude/jobs/6fa1b494/tmp/test_page.png}"
        BIN="${BIN:-/Users/zacharywhitley/git/cognition/target/release/cognition-vit-classify}"
        COMPONENT="${COMPONENT:-/Users/zacharywhitley/git/cognition/dist/image-classification.vit.wasm}"
        INPUT_FLAG=(--image "$IMAGE")
        WORKLOAD_EXTRA_ARGS=(--top-k 5)
        INPUT_LABEL="$IMAGE"
        HAS_EP_FLAG=1
        ;;
    gliner)
        # gliner_medium-v2.1 through cognition-gliner-predict.
        # Uses `wasmos-host-primitives-w48` (wasmtime-48-tied
        # satisfier) so EP-selection actually routes to ORT.
        # Migration to the abstracted `wasmos-host-primitives` is
        # a follow-up.  Runner tolerates flat + `onnx/`-nested
        # bundle layouts; passing the bundle root works.
        MODEL_DIR="${MODEL_DIR:-/Users/zacharywhitley/git/cognition-models/gliner_medium-v2.1}"
        TEXT="${TEXT:-Bill Gates founded Microsoft in Albuquerque in 1975.}"
        GLINER_LABELS="${GLINER_LABELS:-person,organization,location,date}"
        BIN="${BIN:-/Users/zacharywhitley/git/cognition/target/release/cognition-gliner-predict}"
        COMPONENT="${COMPONENT:-/Users/zacharywhitley/git/cognition/dist/gliner.composed.wasm}"
        INPUT_FLAG=(--text "$TEXT" --labels "$GLINER_LABELS")
        WORKLOAD_EXTRA_ARGS=()
        INPUT_LABEL="text=${TEXT:0:40}... labels=$GLINER_LABELS"
        COMPONENT_FLAG="--wasm"
        HAS_EP_FLAG=1
        ;;
    *)
        echo "error: unknown WORKLOAD=$WORKLOAD (expected 'ocr', 'whisper', 'embed', 'embed-e5', 'gliner', or 'vit')" >&2
        exit 2
        ;;
esac

# Same env hygiene scripts/native-build.sh applies — the wsvm
# WASI SDK path bleeds into ort-sys's runtime linker resolution.
unset WASI_SDK_PATH WASI_SDK_DIR WASI_SDK_PREFIX

# Config registry — each entry is a triple:
#   "<label>|<env prefix>|<cli args>"
# The env prefix is `env KEY=val KEY=val` (empty for no override).
# CLI args are passed verbatim to $BIN.  A vertical bar '|' inside
# JSON is not allowed (won't appear in the JSON knobs we use); if
# a future config needs one, escape upstream and split downstream.
declare -a CONFIGS=()

case "$CONFIG_PROFILE" in
    ep)
        if [ "${HAS_EP_FLAG:-0}" = "1" ]; then
            # Runner has --execution-provider — use it so runner-side
            # feature-gated behavior (e.g. libc::_exit(0) on WebGPU
            # for the Dawn shutdown-mutex) kicks in properly.
            CONFIGS=(
                "CPU|| --execution-provider cpu"
                "CoreML|| --execution-provider coreml"
                "WebGPU defaults|| --execution-provider web-gpu"
            )
        else
            # Runner does not — set the same env vars the runner's
            # --execution-provider flag would set.  Composed
            # inference-provider-ort reads them at load.  WebGPU
            # cleanup may crash post-inference (no _exit shim); the
            # inference: line is captured before shutdown.
            CONFIGS=(
                "CPU|ORT_EP=cpu INFERENCE_PROVIDER_ORT_EP=cpu|"
                "CoreML|ORT_EP=coreml INFERENCE_PROVIDER_ORT_EP=coreml|"
                "WebGPU defaults|ORT_EP=web-gpu INFERENCE_PROVIDER_ORT_EP=web-gpu|"
            )
        fi
        ;;
    cache-modes)
        # WebGPU-only cache-mode sweep (§7.3 in the spec).
        JSON_DIS='{"web-gpu":{"storage-buffer-cache-mode":"disabled","uniform-buffer-cache-mode":"disabled","query-resolve-buffer-cache-mode":"disabled","default-buffer-cache-mode":"disabled"}}'
        JSON_LR='{"web-gpu":{"storage-buffer-cache-mode":"lazy-release","uniform-buffer-cache-mode":"lazy-release","query-resolve-buffer-cache-mode":"lazy-release","default-buffer-cache-mode":"lazy-release"}}'
        JSON_SIM='{"web-gpu":{"storage-buffer-cache-mode":"simple","uniform-buffer-cache-mode":"simple","query-resolve-buffer-cache-mode":"simple","default-buffer-cache-mode":"simple"}}'
        JSON_BKT='{"web-gpu":{"storage-buffer-cache-mode":"bucket","uniform-buffer-cache-mode":"bucket","query-resolve-buffer-cache-mode":"bucket","default-buffer-cache-mode":"bucket"}}'
        CONFIGS=(
            "cache=Disabled|INFERENCE_PROVIDER_ORT_EP_OPTIONS_JSON=$JSON_DIS| --execution-provider web-gpu"
            "cache=LazyRelease|INFERENCE_PROVIDER_ORT_EP_OPTIONS_JSON=$JSON_LR| --execution-provider web-gpu"
            "cache=Simple|INFERENCE_PROVIDER_ORT_EP_OPTIONS_JSON=$JSON_SIM| --execution-provider web-gpu"
            "cache=Bucket|INFERENCE_PROVIDER_ORT_EP_OPTIONS_JSON=$JSON_BKT| --execution-provider web-gpu"
            "cache=default (no JSON)|| --execution-provider web-gpu"
        )
        ;;
    graph-capture)
        # §7.4 in the spec: is graph-capture actually a regression
        # under cooled conditions, or was that also thermal?
        JSON_GC_ON='{"web-gpu":{"enable-graph-capture":"true","storage-buffer-cache-mode":"bucket","uniform-buffer-cache-mode":"bucket","query-resolve-buffer-cache-mode":"bucket","default-buffer-cache-mode":"bucket"}}'
        JSON_GC_OFF='{"web-gpu":{"enable-graph-capture":"false","storage-buffer-cache-mode":"bucket","uniform-buffer-cache-mode":"bucket","query-resolve-buffer-cache-mode":"bucket","default-buffer-cache-mode":"bucket"}}'
        CONFIGS=(
            "graph-capture=false + bucket|INFERENCE_PROVIDER_ORT_EP_OPTIONS_JSON=$JSON_GC_OFF| --execution-provider web-gpu"
            "graph-capture=true  + bucket|INFERENCE_PROVIDER_ORT_EP_OPTIONS_JSON=$JSON_GC_ON| --execution-provider web-gpu"
        )
        ;;
    preferred-layout)
        # §7.2 in the spec: NHWC vs NCHW.  Both with bucket cache
        # so the layout knob is the only variable.  The original
        # n=5 back-to-back showed NHWC ~40% faster median; check
        # under cooled conditions.
        JSON_NCHW='{"web-gpu":{"preferred-layout":"NCHW","storage-buffer-cache-mode":"bucket","uniform-buffer-cache-mode":"bucket","query-resolve-buffer-cache-mode":"bucket","default-buffer-cache-mode":"bucket"}}'
        JSON_NHWC='{"web-gpu":{"preferred-layout":"NHWC","storage-buffer-cache-mode":"bucket","uniform-buffer-cache-mode":"bucket","query-resolve-buffer-cache-mode":"bucket","default-buffer-cache-mode":"bucket"}}'
        CONFIGS=(
            "preferred-layout=NHWC + bucket|INFERENCE_PROVIDER_ORT_EP_OPTIONS_JSON=$JSON_NHWC| --execution-provider web-gpu"
            "preferred-layout=NCHW + bucket|INFERENCE_PROVIDER_ORT_EP_OPTIONS_JSON=$JSON_NCHW| --execution-provider web-gpu"
        )
        ;;
    all)
        echo "error: CONFIG_PROFILE=all not yet implemented; run each profile separately" >&2
        exit 2
        ;;
    *)
        echo "error: unknown CONFIG_PROFILE=$CONFIG_PROFILE (expected one of: ep, cache-modes, graph-capture, preferred-layout)" >&2
        exit 2
        ;;
esac

# ── run one iter of one config ──────────────────────────────
# Returns the inference-seconds parsed from the runner's stderr,
# or empty string on failure (bench keeps going).
run_one() {
    local env_prefix="$1"; shift
    local args="$1"; shift
    local out
    # env_prefix may contain multiple assignments — split into
    # words so `env` sees each K=V as its own argument, not one
    # smushed string.
    # shellcheck disable=SC2086
    if [ -n "$env_prefix" ]; then
        out=$(env $env_prefix "$BIN" "$COMPONENT_FLAG" "$COMPONENT" \
                     --model-dir "$MODEL_DIR" "${INPUT_FLAG[@]}" \
                     "${WORKLOAD_EXTRA_ARGS[@]}" $args 2>&1)
    else
        out=$("$BIN" "$COMPONENT_FLAG" "$COMPONENT" \
                     --model-dir "$MODEL_DIR" "${INPUT_FLAG[@]}" \
                     "${WORKLOAD_EXTRA_ARGS[@]}" $args 2>&1)
    fi
    echo "$out" | grep -E '^inference:' | awk '{print $2}' | sed 's/s$//'
}

# ── interleaved loop ────────────────────────────────────────
# Storage: results[<config_idx>_<rep>] = seconds
declare -A results

echo "=== bench-ort-ep-cooled (workload=$WORKLOAD, profile=$CONFIG_PROFILE, iters=$ITERS, cooldown=${COOL_SECS}s) ==="
echo "input:     $INPUT_LABEL"
echo "model-dir: $MODEL_DIR"
echo "component: $COMPONENT"
echo ""

for rep in $(seq 1 "$ITERS"); do
    echo "-- rep $rep --"
    for i in "${!CONFIGS[@]}"; do
        IFS='|' read -r label env_prefix args <<<"${CONFIGS[$i]}"
        t=$(run_one "$env_prefix" "$args")
        if [ -z "$t" ]; then
            printf '  %-30s FAIL\n' "$label"
        else
            printf '  %-30s %ss\n' "$label" "$t"
            results[${i}_${rep}]=$t
        fi
        # Cool between every config switch (even the last of a rep,
        # so rep N+1's first config isn't disadvantaged).
        sleep "$COOL_SECS"
    done
done

# ── summary ────────────────────────────────────────────────
# Outlier flagging: an iter whose value exceeds `OUTLIER_RATIO`
# × the config's min is flagged with `*` in the summary line.
# Default 2.0× — catches the "single iter 5-7× the others" pattern
# the WebGPU EP occasionally emits after cache-mode transitions
# (see spec §7.7 "Note on cooled n=3 medians").  Adjustable via
# `OUTLIER_RATIO=<float>` env var.
OUTLIER_RATIO="${OUTLIER_RATIO:-2.0}"

echo ""
echo "=== summary (min / median / max across n=$ITERS, outlier ratio=${OUTLIER_RATIO}x) ==="
any_outliers=0
for i in "${!CONFIGS[@]}"; do
    IFS='|' read -r label env_prefix args <<<"${CONFIGS[$i]}"
    vals=""
    for rep in $(seq 1 "$ITERS"); do
        v="${results[${i}_${rep}]:-}"
        [ -n "$v" ] && vals+="$v "
    done
    if [ -z "$vals" ]; then
        printf '  %-30s ALL FAILED\n' "$label"
        continue
    fi
    # shellcheck disable=SC2086
    sorted=($(printf '%s\n' $vals | sort -n))
    n="${#sorted[@]}"
    min="${sorted[0]}"
    med="${sorted[$(( n / 2 ))]}"
    max="${sorted[$(( n - 1 ))]}"
    # Count outliers: iters whose value is > OUTLIER_RATIO × min.
    outliers=0
    for v in $vals; do
        exceeds=$(awk -v v="$v" -v m="$min" -v r="$OUTLIER_RATIO" \
                      'BEGIN { print (v > m * r) ? 1 : 0 }')
        [ "$exceeds" = "1" ] && outliers=$(( outliers + 1 ))
    done
    if [ "$outliers" -gt 0 ]; then
        any_outliers=$(( any_outliers + outliers ))
        printf '  %-30s min=%s med=%s max=%s (n=%d, *outliers=%d)\n' \
            "$label" "$min" "$med" "$max" "$n" "$outliers"
    else
        printf '  %-30s min=%s med=%s max=%s (n=%d)\n' \
            "$label" "$min" "$med" "$max" "$n"
    fi
done
if [ "$any_outliers" -gt 0 ]; then
    echo ""
    echo "note: $any_outliers iter(s) flagged as outliers (>${OUTLIER_RATIO}x this config's min)."
    echo "      Common cause: WebGPU EP shader-cache invalidation after cache-mode / graph-capture transitions."
    echo "      For headline claims, either re-run with ITERS>=5 to dilute the outlier's effect on median,"
    echo "      or report on 'min' rather than 'median'.  See spec §7.7."
fi
