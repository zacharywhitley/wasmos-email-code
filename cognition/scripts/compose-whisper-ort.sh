#!/usr/bin/env bash
# scripts/compose-whisper-ort.sh — `wac plug` composition for
# the Whisper (whisper-ort) transcribe wasm-first pipeline
# (task #785; slice 2 of #782).
#
# Layered plug:
#
#   crates/whisper-transcribe-component/  — imports inference +
#                                            cancel + tokenizer-source;
#                                            exports
#                                            tegmentum:ai/transcribe
#   crates/inference-provider-ort/         — provides
#                                            tegmentum:ai/inference
#                                            (via wasm→host:onnx-runtime)
#   ../stringcheese/.../hf-source          — provides
#                                            tegmentum:tokenizer/tokenizer-source
#                                            (runtime-bytes; guest reads
#                                            tokenizer.json across the
#                                            model metadata seam)
#   → dist/whisper-ort.wasm
#
# The composed artifact exports tegmentum:ai/transcribe and
# imports only wasi:* + host:onnx-runtime@0.1.0 (satisfied by
# the wasmos-linked whisper-composed-host embedder).  Same
# shape as dist/piper.static-table.wasm.
#
# The tokenizer plug flipped from the baked-pack
# stringcheese-tokenizer-component-whisper to the runtime-bytes
# stringcheese-tokenizer-component-hf-source on 2026-09-25 after
# the baked variant silently drifted vs the .en/multilingual
# model exporter — see [[whisper_tokenizer_vocab_mismatch]].
# The guest now reads tokenizer.json from the model bundle at
# runtime so vocabulary and model can never disagree.
#
# Override component paths with env vars for local iteration:
#   WHISPER_TRANSCRIBE_WASM=/abs/path bash scripts/compose-whisper-ort.sh
#   INFERENCE_PROVIDER_WASM=/abs/path bash scripts/compose-whisper-ort.sh
#   STRINGCHEESE_TOKENIZER_HF_SOURCE_WASM=/abs/path bash scripts/compose-whisper-ort.sh

set -euo pipefail

# Migrated off cargo-component to `wit-bindgen` macro + `wasm-tools component new`.
# See [[cargo-component-migration-recipe]].
. "$(dirname "$0")/lib/componentize.sh"

cd "$(dirname "$0")/.."

mkdir -p dist

WHISPER_TRANSCRIBE_WASM="${WHISPER_TRANSCRIBE_WASM:-target/wasm32-wasip1/release/whisper_transcribe_component.wasm}"

# Prefer wasip2/release, fall back to wasip1/release, then
# debug — same probe ladder as compose-piper-tts.sh so a fresh
# checkout builds the right artifact by default.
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

if [ ! -f "$WHISPER_TRANSCRIBE_WASM" ]; then
    echo "==> building $(basename "$WHISPER_TRANSCRIBE_WASM")"
    componentize_crate whisper-transcribe-component
fi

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

OUT="dist/whisper-ort.wasm"
mkdir -p "$(dirname "$OUT")"

# Runtime-bytes tokenizer satisfier — same one Embed/E5/GLiNER/OCR
# recipes plug.  Path mirrors compose-ocr-pipeline-ort.sh so a
# fresh checkout with the stringcheese sibling built lands here
# without extra env-var incantation.
TOKENIZER_HF_SOURCE="${STRINGCHEESE_TOKENIZER_HF_SOURCE_WASM:-../stringcheese/crates/stringcheese-tokenizer-component-hf-source/target/wasm32-wasip1/release/stringcheese_tokenizer_component_hf_source.wasm}"

if [ ! -f "$TOKENIZER_HF_SOURCE" ]; then
    echo "error: tokenizer-source satisfier not found at $TOKENIZER_HF_SOURCE" >&2
    echo "       Build the stringcheese sibling with:" >&2
    echo "         cd ../stringcheese/crates/stringcheese-tokenizer-component-hf-source" >&2
    echo "         cargo component build --release --target wasm32-wasip1 --features wit-component" >&2
    echo "       or override STRINGCHEESE_TOKENIZER_HF_SOURCE_WASM=... to point at a build elsewhere." >&2
    exit 1
fi

# Guard against the "stub build got plugged" failure mode.  When
# hf-source is built without --features wit-component, the runtime
# module compiles as a no-op stub — the component builds clean at
# ~14 KB but every call to `tokenizer-handle::from-json` /
# `.decode()` returns `Other("enable the parity-real-vocab
# feature...")` at runtime.  Compose validation would still pass
# (interface is exported) so the failure only surfaces at first
# transcribe.  Real builds are ~2-4 MB (embedded BPE machinery +
# unicode tables); anything under 100 KB is a stub.  Same-shape
# gate that would have caught the baked-pack whisper case had it
# also been misbuilt (see [[whisper_tokenizer_vocab_mismatch]]).
TOKENIZER_HF_SOURCE_SIZE=$(wc -c < "$TOKENIZER_HF_SOURCE" | tr -d ' ')
if [ "$TOKENIZER_HF_SOURCE_SIZE" -lt 102400 ]; then
    echo "error: tokenizer-source satisfier at $TOKENIZER_HF_SOURCE looks like a STUB build (${TOKENIZER_HF_SOURCE_SIZE} bytes < 100 KB)" >&2
    echo "       Every call to decode() would return 'enable the parity-real-vocab feature'." >&2
    echo "       Rebuild the stringcheese sibling with --features wit-component:" >&2
    echo "         cd ../stringcheese/crates/stringcheese-tokenizer-component-hf-source" >&2
    echo "         cargo component build --release --target wasm32-wasip1 --features wit-component" >&2
    exit 1
fi

# plan-v1 compose (task #1164 Category B)
# shellcheck source=./lib/plan-compose.sh
. "$(dirname "$0")/lib/plan-compose.sh"
plan_compose_pair \
    --package cognition:whisper-ort@0.1.0 \
    --smoke "$WHISPER_TRANSCRIBE_WASM" \
    --plug inference-provider="$INFERENCE_PROVIDER_WASM" \
    --plug tokenizer-source="$TOKENIZER_HF_SOURCE" \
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
echo "==> exported seam (must include tegmentum:ai/transcribe)"
wit_surface=$(wasm-tools component wit "$OUT")
if echo "$wit_surface" | grep -q "^  export tegmentum:ai/transcribe"; then
    echo "    PASS  exports tegmentum:ai/transcribe"
else
    echo "    FAIL  tegmentum:ai/transcribe not exported" >&2
    exit 1
fi

echo
echo "==> checking inference import satisfied by plug"
if echo "$wit_surface" | grep -qE "^  import tegmentum:ai/inference"; then
    echo "    FAIL  tegmentum:ai/inference still unresolved after plug" >&2
    echo "$wit_surface" | grep -E "^  import tegmentum:ai/" >&2
    exit 1
else
    echo "    PASS  tegmentum:ai/inference fully satisfied"
fi

echo
echo "==> checking tokenizer-source import satisfied by plug"
if echo "$wit_surface" | grep -qE "^  import tegmentum:tokenizer/"; then
    echo "    FAIL  tegmentum:tokenizer still unresolved after plug — wrong tokenizer.wasm?" >&2
    exit 1
else
    echo "    PASS  tegmentum:tokenizer/tokenizer-source fully satisfied"
fi

echo
echo "done.  next:  bash scripts/pack-whisper-cmp.sh  # bundles $OUT into whisper.cognition"
