#!/usr/bin/env bash
# scripts/compose-ocr.sh — wasmos-compose composition recipe for the OCR
# workload. Sibling to scripts/compose.sh (which composes inflect /
# detect / embed / embed-e5). Kept as its own file because the OCR
# pipeline pulls in components from other repos
# (~/git/tesseract-wasm/, ~/git/libpng-wasm/,
# ~/git/libjpeg-turbo-wasm/, ~/git/libtiff-wasm/) — the compose recipe
# has to know about their build outputs, stable enough to hard-code
# but not native to cognition's own `cargo component build` output
# tree.
#
# The composition is layered in two `wac plug` invocations:
#
#   Step 1 — codec plumbing (inside ~/git/tesseract-wasm/):
#     dist/tesseract.wasm        (imports png/jpeg/tiff codecs)
#     ~/git/libpng-wasm/…        (provides png:codec)
#     ~/git/libjpeg-turbo-wasm/… (provides jpeg:codec)
#     ~/git/libtiff-wasm/…       (provides tiff:codec)
#     →  dist/tesseract-composed.wasm  (imports only wasi:*)
#   Already built there via `make compose`; we just use the output
#   verbatim. `wac plug` does not resolve TRANSITIVE plug imports in
#   one pass — a plug's own imports lift up to the socket — so
#   composing everything at once leaves the codec imports unresolved
#   on the outer socket. Using the pre-composed tesseract-composed.wasm
#   sidesteps that.
#
#   Step 2 — semantic + provider plumbing:
#     crates/ocr-tesseract-adapter/          — imports tesseract:ocr/run
#                                              + tegmentum:ocr-model-provider/*
#                                            → exports tegmentum:ai/ocr
#                                              + tegmentum:ai/read
#     ~/git/tesseract-wasm/dist/tesseract-composed.wasm
#                                            — provides tesseract:ocr/{run,session}
#     crates/ocr-model-provider-static/      — provides
#                                              tegmentum:ocr-model-provider/*
#     →  dist/ocr.tesseract.wasm
#
# The final artifact exports the two semantic seams and imports only
# wasi:*.
#
# ADR-0002 §Layer-3 composition pattern — same as scripts/compose.sh
# but with an extra layered plug for the codec plumbing. Override
# component paths with env vars for local iteration:
#   TESSERACT_COMPOSED_WASM=/abs/path bash scripts/compose-ocr.sh

set -euo pipefail

# Migrated off cargo-component. See [[cargo-component-migration-recipe]].
. "$(dirname "$0")/lib/componentize.sh"

cd "$(dirname "$0")/.."

TARGET=target/wasm32-wasip1/release
mkdir -p dist

TESSERACT_COMPOSED_WASM="${TESSERACT_COMPOSED_WASM:-$HOME/git/tesseract-wasm/dist/tesseract-composed.wasm}"

ADAPTER="$TARGET/ocr_tesseract_adapter.wasm"
PROVIDER="$TARGET/ocr_model_provider_static.wasm"

echo "==> cargo component build (ocr adapter + ocr-model-provider-static)"
componentize_crate ocr-tesseract-adapter
componentize_crate ocr-model-provider-static

for f in "$ADAPTER" "$PROVIDER" "$TESSERACT_COMPOSED_WASM"; do
    if [ ! -f "$f" ]; then
        echo "error: missing component: $f" >&2
        echo "       (for tesseract-composed.wasm, run \`make compose\` in ~/git/tesseract-wasm)" >&2
        echo "       (override with TESSERACT_COMPOSED_WASM=/abs/path)" >&2
        exit 1
    fi
done

OUT="dist/ocr.tesseract.wasm"
mkdir -p "$(dirname "$OUT")"
# plan-v1 compose (task #1164 Category B)
# shellcheck source=./lib/plan-compose.sh
. "$(dirname "$0")/lib/plan-compose.sh"
plan_compose_pair \
    --package cognition:ocr-tesseract@0.1.0 \
    --smoke "$ADAPTER" \
    --plug tesseract="$TESSERACT_COMPOSED_WASM" \
    --plug model-provider="$PROVIDER" \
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
echo "==> exported seams (must include tegmentum:ai/ocr AND tegmentum:ai/read)"
wit_surface=$(wasm-tools component wit "$OUT")
if echo "$wit_surface" | grep -q "^  export tegmentum:ai/ocr"; then
    echo "    PASS  exports tegmentum:ai/ocr"
else
    echo "    FAIL  tegmentum:ai/ocr not exported" >&2
    exit 1
fi
if echo "$wit_surface" | grep -q "^  export tegmentum:ai/read"; then
    echo "    PASS  exports tegmentum:ai/read"
else
    echo "    FAIL  tegmentum:ai/read not exported" >&2
    exit 1
fi

echo
echo "done."
