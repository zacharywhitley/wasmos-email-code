#!/usr/bin/env bash
# scripts/compose-encode-audio.sh — wasmos-compose composition recipe
# for the encode-audio workload (Phase 2 of the audio-wasm
# migration; see docs/cognition-audio-wasm-migration.md).
#
# Layered plug:
#
#   crates/ffmpeg-encoder-adapter/      — imports ffmpeg:component/ffmpeg
#                                       → exports tegmentum:ai/encode-audio
#   ~/git/ffmpeg-wasm/ffmpeg-component  — provides ffmpeg:component/*
#                                         (built via
#                                          crates/ffmpeg-component/build-wasm.sh
#                                          with --features ffmpeg-wasm)
#   →  dist/encode-audio.ffmpeg.wasm
#
# The final artifact exports tegmentum:ai/encode-audio and imports
# only wasi:*. Downstream `cognition-openai-server`'s wasmtime
# embedder instantiates it under Arc<dyn AudioEncoder> — Phase 2
# Step 6.
#
# ADR-0002 §Layer-3 composition pattern — same shape as
# scripts/compose-ocr.sh but with the sibling FFmpeg component
# living in ~/git/ffmpeg-wasm/ rather than cognition's own tree.
#
# Override component paths with env vars for local iteration:
#   FFMPEG_COMPONENT_WASM=/abs/path bash scripts/compose-encode-audio.sh
#   FFMPEG_ENCODER_ADAPTER_WASM=/abs/path bash scripts/compose-encode-audio.sh

set -euo pipefail

cd "$(dirname "$0")/.."

mkdir -p dist

# The adapter builds with plain cargo (wit-bindgen 0.41 bindings
# checked in via src/bindings.rs). The FFmpeg component build has
# to run in ~/git/ffmpeg-wasm/ against wasi-sdk-29 — see
# crates/ffmpeg-component/build-wasm.sh in that repo.
ADAPTER="${FFMPEG_ENCODER_ADAPTER_WASM:-target/wasm32-wasip2/debug/ffmpeg_encoder_adapter.wasm}"
FFMPEG_COMPONENT="${FFMPEG_COMPONENT_WASM:-$HOME/git/ffmpeg-wasm/target/wasm32-wasip2/debug/ffmpeg_component.wasm}"

if [ ! -f "$ADAPTER" ]; then
    echo "==> building ffmpeg-encoder-adapter (wasm32-wasip2)"
    cargo build -p ffmpeg-encoder-adapter --target wasm32-wasip2
fi

for f in "$ADAPTER" "$FFMPEG_COMPONENT"; do
    if [ ! -f "$f" ]; then
        echo "error: missing component: $f" >&2
        if [ "$f" = "$FFMPEG_COMPONENT" ]; then
            echo "       Build it via:" >&2
            echo "         cd ~/git/ffmpeg-wasm && bash crates/ffmpeg-component/build-wasm.sh" >&2
            echo "       Or override with FFMPEG_COMPONENT_WASM=/abs/path" >&2
        fi
        exit 1
    fi
done

OUT="dist/encode-audio.ffmpeg.wasm"
mkdir -p "$(dirname "$OUT")"
# plan-v1 compose (task #1164 Category B)
# shellcheck source=./lib/plan-compose.sh
. "$(dirname "$0")/lib/plan-compose.sh"
plan_compose_pair \
    --package cognition:encode-audio@0.1.0 \
    --smoke "$ADAPTER" \
    --plug ffmpeg="$FFMPEG_COMPONENT" \
    --output "$OUT"
echo "    wrote $OUT ($(du -h "$OUT" | cut -f1))"

echo
echo "==> validating composed artifact"
wasm-tools validate "$OUT" && echo "    PASS  wasm-tools validate"

echo
echo "==> composed artifact WIT surface (non-wasi imports/exports)"
wasm-tools component wit "$OUT" \
    | grep -E "^  (import|export)" \
    | grep -Ev "^  (import|export) wasi:" \
    || true

echo
echo "==> exported seam (must include tegmentum:ai/encode-audio)"
wit_surface=$(wasm-tools component wit "$OUT")
if echo "$wit_surface" | grep -q "^  export tegmentum:ai/encode-audio"; then
    echo "    PASS  exports tegmentum:ai/encode-audio"
else
    echo "    FAIL  tegmentum:ai/encode-audio not exported" >&2
    exit 1
fi

echo
echo "==> checking that ffmpeg:component imports were satisfied by the plug"
if echo "$wit_surface" | grep -qE "^  import ffmpeg:component/"; then
    echo "    FAIL  ffmpeg:component/* imports remain unresolved after plug" >&2
    echo "$wit_surface" | grep -E "^  import ffmpeg:component/" >&2
    exit 1
else
    echo "    PASS  ffmpeg:component/* fully satisfied"
fi

echo
echo "done."
