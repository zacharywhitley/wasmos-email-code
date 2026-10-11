#!/usr/bin/env bash
# wasmos-compose composition recipe. Milestone 7.4 landed the Inflect
# composition; Milestone 10 extended the script with the Detect
# workload's parallel recipe; Milestone 11 added the Embed workload;
# Milestone 11 revised the Embed recipe to plug in a Layer-2
# tokenizer_component.wasm alongside inference-provider-ort;
# docs/host-tvm-runtime-plan.md added the `inflect-tvm` mode below
# that plugs inference-provider-tvm in place of inference-provider-ort
# to produce inflect.composed.tvm.wasm.
#
# Mode selection: first argument is the mode. Default (unset or "all")
# builds everything; `inflect-tvm` builds ONLY the TVM composed Inflect
# artifact so the M9 iteration loop stays fast (no ORT rebuild needed
# on TVM-only edits); `piper` delegates to scripts/compose-piper-tts.sh
# to build the Phase-6 audio-wasm Piper composed artifact
# (wasm32-wasip2 target, drops at dist/piper.static-table.wasm).
#
# The embed / embed-e5 / gliner compose recipes plug the shared
# `stringcheese-tokenizer-component-hf-source.wasm` for their
# tokenizer boundary (retrofit from the legacy hf:tokenizers/
# tokenizer-interface WIT to tegmentum:tokenizer/tokenizer-source).
# Build the pack from the stringcheese sibling checkout via
#     cd ../stringcheese/crates/stringcheese-tokenizer-component-hf-source
#     cargo component build --release --target wasm32-wasip1 \
#         --features wit-component
# or set STRINGCHEESE_TOKENIZER_HF_SOURCE_WASM=/path/to/other.wasm
# to override the default sibling-checkout path.
#
# As of Milestone 10.6 the image codec is bundled directly into
# detect-component, so the Detect side only produces the FULL
# composition (inference plugged in) — the previous PARTIAL
# composition would just have been a copy of detect_component.wasm.
#
# Inflect has both shapes because its phonemizer stopgap
# (tegmentum:inflect/phonemizer) survives as a separate provider:
#
#   FULL   — every provider plugged. WIT surface is only the semantic
#            export + wasi:*. Demonstrates that WasmOS's static
#            composition mechanics work end-to-end. Runs at runtime via
#            the ADR-0004 Layer-1 `host:onnx-runtime/runtime@0.1.0`
#            primitive the M7.5 embedder satisfies natively (ORT is C++
#            — cannot build for wasm32-wasip1).
#
#   PARTIAL — modality codec plugged (phonemizer). `tegmentum:ai/inference`
#             remains unresolved for the embedder to satisfy natively.
#             Kept alive as the perf-sensitive path.
#             (Detect no longer has a PARTIAL — the plain
#             *_component.wasm IS that shape after M10.6.)
#
# For M11 revised, Embed is FULL only. The tokenizer bundle became a
# Layer-2 provider (M11.3'), so the composition now has three inputs:
# embed_component.wasm + tokenizer_component.wasm +
# inference_provider_ort.wasm. The reference wasmos-host loads the
# plain embed_component.wasm directly (both providers satisfied
# natively — the tokenizers crate covers the token side) and doesn't
# need any composed artifact; the composed one is for
# wasmos-runtime-linked or artifact-service-driven deployments.
#
# For M12, embed-e5 (intfloat/e5-small-v2, MIT) is a SECOND
# implementation of the same tegmentum:ai/embed seam. Same three-input
# recipe as embed: embed_e5_component.wasm + tokenizer_component.wasm
# + inference_provider_ort.wasm → embed-e5.composed.wasm. WIT diff = 0
# for wit/embed.wit; the delta is a new `world embedder-e5` in
# wit/world.wit. See docs/milestone-12-plan.md.
#
# See docs/milestone-7-plan.md §4.4, docs/host-onnx-runtime-plan.md,
# docs/milestone-10-plan.md §10.6, docs/milestone-10-completion.md,
# docs/milestone-11-plan.md §6 (revised open-question resolution in
# docs/milestone-11-completion.md), and docs/milestone-12-plan.md.

set -euo pipefail

# Migrated off cargo-component. See [[cargo-component-migration-recipe]].
. "$(dirname "$0")/lib/componentize.sh"

cd "$(dirname "$0")/.."

MODE="${1:-all}"

# ── Piper dispatch ─────────────────────────────────────────────────────
#
# Phase 6 of the audio-wasm migration landed a separate compose recipe
# at scripts/compose-piper-tts.sh — the piper stack targets
# wasm32-wasip2 + drops output at dist/piper.static-table.wasm, which
# doesn't fit the wasm32-wasip1 + $TARGET conventions the rest of this
# script hangs off of. Rather than fork the target/artifact-path
# assumptions, the `piper` mode just delegates.
#
# `bash scripts/compose.sh piper` — build + compose the wasm-first
# Piper TTS lane. See scripts/compose-piper-tts.sh for the recipe;
# crates/piper-tts-composed-host/ for the wasmos-linked embedder.
if [ "$MODE" = "piper" ]; then
    exec bash scripts/compose-piper-tts.sh
fi

if [ "$MODE" = "inflect-tvm" ]; then
    echo "==> componentize (TVM-only: inflect + inference-tvm + phonemizer)"
    componentize_crate inflect-component
    componentize_crate inference-provider-tvm
    componentize_crate phonemizer-provider-piper
else
    echo "==> componentize (all wasm components)"
    componentize_crate inflect-component
    componentize_crate inference-provider-ort
    componentize_crate inference-provider-tvm
    componentize_crate inference-provider-executorch
    componentize_crate wasi-nn-executorch-component
    componentize_crate phonemizer-provider-piper
    componentize_crate detect-component
    componentize_crate embed-component
    componentize_crate embed-e5-component
    componentize_crate gliner-component
fi

# ExecuTorch third-sibling provider + wasi:nn satisfier build but do
# NOT get composed into a runnable Inflect (or Detect / Embed) artifact
# in v0.1 — no `.pte` bundle for those workloads has been exported yet
# in cognition-models. The build step above (a) validates the WIT
# world declarations parse and the two components emit clean, and
# (b) keeps the composed-artifact path warm for the moment a caller
# lands a real .pte bundle. Wiring an `inflect.composed.executorch.wasm`
# recipe requires either a torch.export'd `.pte` for the encoder +
# decoder pair or a `inference-provider-executorch` extension that
# accepts the existing ONNX/TVM bundle shape — neither is in scope
# for this landing.

TARGET=target/wasm32-wasip1/release
INFLECT="$TARGET/inflect_component.wasm"
INFERENCE="$TARGET/inference_provider_ort.wasm"
INFERENCE_TVM="$TARGET/inference_provider_tvm.wasm"
INFERENCE_EXECUTORCH="$TARGET/inference_provider_executorch.wasm"
WASI_NN_EXECUTORCH="$TARGET/wasi_nn_executorch_component.wasm"
PHONEMIZER="$TARGET/phonemizer_provider_piper.wasm"
DETECT="$TARGET/detect_component.wasm"
EMBED="$TARGET/embed_component.wasm"
EMBED_E5="$TARGET/embed_e5_component.wasm"
GLINER="$TARGET/gliner_component.wasm"
# Runtime-bytes satisfier for tegmentum:tokenizer/tokenizer-source.
# Built from the stringcheese sibling checkout (public repo at
# github.com/tegmentum/stringcheese) via
#     cd ../stringcheese/crates/stringcheese-tokenizer-component-hf-source
#     cargo component build --release --target wasm32-wasip1 \
#         --features wit-component
# Override with STRINGCHEESE_TOKENIZER_HF_SOURCE_WASM=... to point at
# a local build in another checkout.
TOKENIZER_HF_SOURCE="${STRINGCHEESE_TOKENIZER_HF_SOURCE_WASM:-../stringcheese/crates/stringcheese-tokenizer-component-hf-source/target/wasm32-wasip1/release/stringcheese_tokenizer_component_hf_source.wasm}"

if [ "$MODE" = "inflect-tvm" ]; then
    required=("$INFLECT" "$INFERENCE_TVM" "$PHONEMIZER")
else
    required=("$INFLECT" "$INFERENCE" "$INFERENCE_TVM" "$INFERENCE_EXECUTORCH" "$WASI_NN_EXECUTORCH" "$PHONEMIZER" "$DETECT" "$EMBED" "$EMBED_E5" "$GLINER")
fi
for f in "${required[@]}"; do
    if [ ! -f "$f" ]; then
        echo "error: missing built component: $f" >&2
        exit 1
    fi
done

# ── Inflect ────────────────────────────────────────────────────────────

# plan-v1 compose (task #1164 Category B). Was: 3 sequential
# `wac plug` calls. Now: 3 plan_compose_pair invocations
# through wasmos-compose (wac-graph as library). Tasks #1171 +
# #1172 handle the wasi-version skew + plug↔plug closure.
# shellcheck source=./lib/plan-compose.sh
. "$(dirname "$0")/lib/plan-compose.sh"

# Post-compose shrink pass. Runs `wasmos-component-opt` over each
# `.composed*.wasm` artifact after `plan_compose_pair` writes it,
# stripping name/producers/debug custom sections and (when Binaryen's
# `wasm-opt` is on PATH) running Binaryen-O2 over every embedded core
# module. The helper is opportunistic — it keeps the original on any
# failure, so this integration can't regress the build. Set
# PLAN_COMPOSE_NO_OPT=1 to skip. See scripts/lib/component-opt.sh.
# shellcheck source=./lib/component-opt.sh
. "$(dirname "$0")/lib/component-opt.sh"

if [ "$MODE" != "inflect-tvm" ]; then
    plan_compose_pair \
        --package cognition:inflect-full@0.1.0 \
        --smoke "$INFLECT" \
        --plug inference="$INFERENCE" \
        --plug phonemizer="$PHONEMIZER" \
        --output "$TARGET/inflect.composed.wasm"
    echo "    wrote $TARGET/inflect.composed.wasm ($(du -h "$TARGET/inflect.composed.wasm" | cut -f1))"
    component_opt_optimize "$TARGET/inflect.composed.wasm"

    plan_compose_pair \
        --package cognition:inflect-partial@0.1.0 \
        --smoke "$INFLECT" \
        --plug phonemizer="$PHONEMIZER" \
        --output "$TARGET/inflect.partial.wasm"
    echo "    wrote $TARGET/inflect.partial.wasm ($(du -h "$TARGET/inflect.partial.wasm" | cut -f1))"
    component_opt_optimize "$TARGET/inflect.partial.wasm"
fi

# TVM variant: same inputs as inflect.composed.wasm, but the plugged
# inference provider imports host:tvm-runtime instead of host:onnx-runtime.
# Produced by both `all` and `inflect-tvm` modes.
plan_compose_pair \
    --package cognition:inflect-full-tvm@0.1.0 \
    --smoke "$INFLECT" \
    --plug inference="$INFERENCE_TVM" \
    --plug phonemizer="$PHONEMIZER" \
    --output "$TARGET/inflect.composed.tvm.wasm"
echo "    wrote $TARGET/inflect.composed.tvm.wasm ($(du -h "$TARGET/inflect.composed.tvm.wasm" | cut -f1))"
component_opt_optimize "$TARGET/inflect.composed.tvm.wasm"

if [ "$MODE" != "inflect-tvm" ]; then

# ── Detect ─────────────────────────────────────────────────────────────

plan_compose_pair \
    --package cognition:detect-full@0.1.0 \
    --smoke "$DETECT" \
    --plug inference="$INFERENCE" \
    --output "$TARGET/detect.composed.wasm"
echo "    wrote $TARGET/detect.composed.wasm ($(du -h "$TARGET/detect.composed.wasm" | cut -f1))"
component_opt_optimize "$TARGET/detect.composed.wasm"

# Note: no `detect.partial.wasm` is produced. After M10.6 the plain
# detect_component.wasm at $DETECT already imports only tegmentum:ai/inference
# (plus wasi:*) — exactly the partial-composed shape the M10.4 embedder
# consumes.

# ── Embed ──────────────────────────────────────────────────────────────

if [ ! -f "$TOKENIZER_HF_SOURCE" ]; then
    echo "error: tokenizer-source satisfier not found at $TOKENIZER_HF_SOURCE" >&2
    echo "       Build the stringcheese sibling with:" >&2
    echo "         cd ../stringcheese/crates/stringcheese-tokenizer-component-hf-source" >&2
    echo "         cargo component build --release --target wasm32-wasip1 --features wit-component" >&2
    echo "       or override STRINGCHEESE_TOKENIZER_HF_SOURCE_WASM=... to point at a build elsewhere." >&2
    exit 1
fi

plan_compose_pair \
    --package cognition:embed-full@0.1.0 \
    --smoke "$EMBED" \
    --plug tokenizer="$TOKENIZER_HF_SOURCE" \
    --plug inference="$INFERENCE" \
    --output "$TARGET/embed.composed.wasm"
echo "    wrote $TARGET/embed.composed.wasm ($(du -h "$TARGET/embed.composed.wasm" | cut -f1))"
component_opt_optimize "$TARGET/embed.composed.wasm"

# ── Embed-e5 ───────────────────────────────────────────────────────────
# M12 second implementation of the embed seam.  Post-tegmentum:tokenizer
# retrofit (world embedder-e5 imports tegmentum:tokenizer/tokenizer-
# source@0.1.0 instead of hf:tokenizers/tokenizer-interface): the
# plugged tokenizer is stringcheese-tokenizer-component-hf-source
# (runtime-bytes satisfier for the new resource-based WIT), not the
# vendored tokenizer_component.wasm the sibling embed composition
# still uses.  The inference provider is unchanged.

if [ ! -f "$TOKENIZER_HF_SOURCE" ]; then
    echo "error: tokenizer-source satisfier not found at $TOKENIZER_HF_SOURCE" >&2
    echo "       Build the stringcheese sibling with:" >&2
    echo "         cd ../stringcheese/crates/stringcheese-tokenizer-component-hf-source" >&2
    echo "         cargo component build --release --target wasm32-wasip1 --features wit-component" >&2
    echo "       or override STRINGCHEESE_TOKENIZER_HF_SOURCE_WASM=... to point at a build elsewhere." >&2
    exit 1
fi

plan_compose_pair \
    --package cognition:embed-e5-full@0.1.0 \
    --smoke "$EMBED_E5" \
    --plug tokenizer="$TOKENIZER_HF_SOURCE" \
    --plug inference="$INFERENCE" \
    --output "$TARGET/embed-e5.composed.wasm"
echo "    wrote $TARGET/embed-e5.composed.wasm ($(du -h "$TARGET/embed-e5.composed.wasm" | cut -f1))"
component_opt_optimize "$TARGET/embed-e5.composed.wasm"

# ── GLiNER ─────────────────────────────────────────────────────────────
# Post-tegmentum:tokenizer retrofit. `world embedder-gliner` (wit/world.wit)
# imports `tegmentum:tokenizer/tokenizer-source@0.1.0` — same shape as
# embed / embed-e5. Plugged tokenizer is
# stringcheese-tokenizer-component-hf-source (the resource-based satisfier).
# Inference provider is ORT (gliner's ONNX bundle is ORT-shaped).

plan_compose_pair \
    --package cognition:gliner-full@0.1.0 \
    --smoke "$GLINER" \
    --plug tokenizer="$TOKENIZER_HF_SOURCE" \
    --plug inference="$INFERENCE" \
    --output "$TARGET/gliner.composed.wasm"
echo "    wrote $TARGET/gliner.composed.wasm ($(du -h "$TARGET/gliner.composed.wasm" | cut -f1))"
component_opt_optimize "$TARGET/gliner.composed.wasm"

fi  # end MODE != inflect-tvm

# Note: the composed embed / embed-e5 artifacts above are the ones
# the `-wasmos-linked` embedders and any artifact-service-driven
# deployment consume. The parallel `-wasmos-host` embedders that
# loaded `embed_component.wasm` directly (natively satisfying both
# `tegmentum:ai/inference` and `hf:tokenizers/tokenizer-interface`)
# were retired in the Q3 dep-discipline revisit.

# ── Verification ───────────────────────────────────────────────────────

if [ "$MODE" != "inflect-tvm" ]; then
    echo
    echo "==> verifying inflect.composed.wasm (only wasi:* imports, exports speech)"
    wasm-tools component wit "$TARGET/inflect.composed.wasm" \
        | grep -E "^  (import|export)" \
        | grep -Ev "^  (import|export) wasi:" \
        || true

    echo
    echo "==> verifying inflect.partial.wasm (imports tegmentum:ai/inference)"
    wasm-tools component wit "$TARGET/inflect.partial.wasm" \
        | grep -E "^  (import|export)" \
        | grep -Ev "^  (import|export) wasi:" \
        || true

    echo
    echo "==> verifying detect.composed.wasm (only wasi:* imports, exports vision)"
    wasm-tools component wit "$TARGET/detect.composed.wasm" \
        | grep -E "^  (import|export) [^w]" \
        | head -5 \
        || true

    echo
    echo "==> verifying detect_component.wasm (imports tegmentum:ai/inference, exports vision)"
    wasm-tools component wit "$TARGET/detect_component.wasm" \
        | grep -E "^  (import|export) [^w]" \
        | head -5 \
        || true

    echo
    echo "==> verifying embed.composed.wasm (only host:onnx-runtime + wasi:* imports, exports embed)"
    wasm-tools component wit "$TARGET/embed.composed.wasm" \
        | grep -E "^  (import|export) [^w]" \
        | head -5 \
        || true

    echo
    echo "==> verifying embed_component.wasm (imports tegmentum:ai/inference + tegmentum:tokenizer/tokenizer-source, exports embed)"
    wasm-tools component wit "$TARGET/embed_component.wasm" \
        | grep -E "^  (import|export) [^w]" \
        | head -5 \
        || true

    echo
    echo "==> verifying embed-e5.composed.wasm (only host:onnx-runtime + wasi:* imports, exports embed)"
    wasm-tools component wit "$TARGET/embed-e5.composed.wasm" \
        | grep -E "^  (import|export) [^w]" \
        | head -5 \
        || true

    echo
    echo "==> verifying embed_e5_component.wasm (imports tegmentum:ai/inference + tegmentum:tokenizer/tokenizer-source, exports embed)"
    wasm-tools component wit "$TARGET/embed_e5_component.wasm" \
        | grep -E "^  (import|export) [^w]" \
        | head -5 \
        || true
fi

echo
echo "==> verifying inflect.composed.tvm.wasm (only host:tvm-runtime + wasi:* imports, exports speech)"
wasm-tools component wit "$TARGET/inflect.composed.tvm.wasm" \
    | grep -E "^  (import|export) [^w]" \
    | head -5 \
    || true

echo
echo "done."
