#!/usr/bin/env bash
# scripts/compose-piper-tts.sh — wasmos-compose composition for
# the Piper TTS wasm-first pipeline (Phase 6 of the audio-
# wasm migration; see docs/cognition-audio-wasm-migration.md).
#
# Layered plug:
#
#   crates/piper-tts-component/           — imports phonemize +
#                                            inference
#                                          → exports tegmentum:ai/speech
#   crates/static-table-phonemizer-component/
#                                          — provides
#                                            tegmentum:ai/phonemize
#   crates/inference-provider-ort/         — provides
#                                            tegmentum:ai/inference
#                                            (via wasm→host:onnx-runtime)
#   → dist/piper.static-table.wasm
#
# The composed artifact exports tegmentum:ai/speech and
# imports only wasi:* + host:onnx-runtime@0.1.0 (satisfied
# natively by the cognition-openai-server embedder via the
# `ort` crate).
#
# License posture matrix (change the phonemizer plug to
# swap):
#   static-table-phonemizer  MIT/Apache   demo/smoke
#   espeak-phonemizer        MIT/Apache   (future — Phase 5)
#   piper-phonemize-provider GPL-3.0+     production accuracy
#
# Override component paths with env vars for local iteration:
#   PIPER_TTS_WASM=/abs/path bash scripts/compose-piper-tts.sh
#   PHONEMIZER_WASM=/abs/path bash scripts/compose-piper-tts.sh
#   INFERENCE_PROVIDER_WASM=/abs/path bash scripts/compose-piper-tts.sh

set -euo pipefail

cd "$(dirname "$0")/.."

mkdir -p dist

PIPER_TTS_WASM="${PIPER_TTS_WASM:-target/wasm32-wasip2/debug/piper_tts_component.wasm}"
PHONEMIZER_WASM="${PHONEMIZER_WASM:-target/wasm32-wasip2/debug/static_table_phonemizer_component.wasm}"

# Default probe: piper-tts-component + static-table-phonemizer-component
# build under wasm32-wasip2 (they use wit-bindgen-rt 0.44 which needs
# the p2 sysroot). inference-provider-ort builds cleanly under either
# target — pick wasip2/release first so the composed artifact has one
# consistent wasm ABI, fall back to wasip1/release if only that's built,
# and last to wasip2/debug so a fresh checkout can `cargo build -p
# inference-provider-ort --target wasm32-wasip2` and iterate without
# a --release flag.
if [ -z "${INFERENCE_PROVIDER_WASM:-}" ]; then
    for candidate in \
        target/wasm32-wasip2/release/inference_provider_ort.wasm \
        target/wasm32-wasip1/release/inference_provider_ort.wasm \
        target/wasm32-wasip2/debug/inference_provider_ort.wasm \
        target/wasm32-wasip1/debug/inference_provider_ort.wasm
    do
        if [ -f "$candidate" ]; then
            INFERENCE_PROVIDER_WASM="$candidate"
            break
        fi
    done
fi

for f in "$PIPER_TTS_WASM" "$PHONEMIZER_WASM"; do
    if [ ! -f "$f" ]; then
        echo "==> building $(basename "$f")"
        case "$f" in
            *piper_tts_component*)
                cargo build -p piper-tts-component --target wasm32-wasip2
                ;;
            *static_table_phonemizer_component*)
                cargo build -p static-table-phonemizer-component --target wasm32-wasip2
                ;;
        esac
    fi
done

if [ -z "${INFERENCE_PROVIDER_WASM:-}" ] || [ ! -f "$INFERENCE_PROVIDER_WASM" ]; then
    echo "==> building inference_provider_ort.wasm (wasm32-wasip2 release)"
    cargo build -p inference-provider-ort --target wasm32-wasip2 --release
    INFERENCE_PROVIDER_WASM="target/wasm32-wasip2/release/inference_provider_ort.wasm"
fi

if [ ! -f "$INFERENCE_PROVIDER_WASM" ]; then
    echo "error: inference-provider-ort wasm not found at $INFERENCE_PROVIDER_WASM" >&2
    echo "       Build via cargo build -p inference-provider-ort --target wasm32-wasip2 --release" >&2
    echo "       Or override with INFERENCE_PROVIDER_WASM=/abs/path" >&2
    exit 1
fi

OUT="dist/piper.static-table.wasm"
mkdir -p "$(dirname "$OUT")"
# plan-v1 compose (task #1164 Category B)
# shellcheck source=./lib/plan-compose.sh
. "$(dirname "$0")/lib/plan-compose.sh"
plan_compose_pair \
    --package cognition:piper-tts@0.1.0 \
    --smoke "$PIPER_TTS_WASM" \
    --plug phonemizer="$PHONEMIZER_WASM" \
    --plug inference-provider="$INFERENCE_PROVIDER_WASM" \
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
echo "==> exported seam (must include tegmentum:ai/speech)"
wit_surface=$(wasm-tools component wit "$OUT")
if echo "$wit_surface" | grep -q "^  export tegmentum:ai/speech"; then
    echo "    PASS  exports tegmentum:ai/speech"
else
    echo "    FAIL  tegmentum:ai/speech not exported" >&2
    exit 1
fi

echo
echo "==> checking phonemize + inference imports satisfied by plugs"
if echo "$wit_surface" | grep -qE "^  import tegmentum:ai/(phonemize|inference)"; then
    echo "    FAIL  tegmentum:ai/{phonemize,inference} still unresolved after plug" >&2
    echo "$wit_surface" | grep -E "^  import tegmentum:ai/" >&2
    exit 1
else
    echo "    PASS  tegmentum:ai/phonemize + tegmentum:ai/inference fully satisfied"
fi

echo
echo "done."
