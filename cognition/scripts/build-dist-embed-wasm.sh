#!/usr/bin/env bash
# scripts/build-dist-embed-wasm.sh — produce dist/embed.wasm,
# the composed BERT-family embedder ready for
# embed-component-wasmos-linked to load (#783).
#
# Matches the piper pattern in scripts/compose-piper-tts.sh
# and the dist/ artifacts committed to source
# (dist/piper.static-table.wasm, dist/encode-audio.ffmpeg.wasm,
# dist/ocr.tesseract.wasm).
#
# scripts/compose.sh already produces
# target/wasm32-wasip1/release/embed.composed.wasm as part of
# its `all` and `inflect` modes.  This script drives compose.sh
# (only when the composed artifact is stale relative to its
# inputs) and then copies the result to dist/embed.wasm so
# pack-embed-cmp.sh + downstream consumers find it at a stable
# location.
#
# Override with COMPOSED_SRC=/path if you already have a
# hand-built composed wasm at a non-default location.

set -euo pipefail

cd "$(dirname "$0")/.."

COMPOSED_SRC="${COMPOSED_SRC:-target/wasm32-wasip1/release/embed.composed.wasm}"
DIST_OUT="${DIST_OUT:-dist/embed.wasm}"

# Rebuild whenever the composed source is missing OR any of the
# three input crates has been touched more recently.  Bail on
# any find error via the plain `-newer` short-circuit — the
# script prefers a slightly stale artifact to a spurious rebuild.
needs_build=0
if [ ! -f "$COMPOSED_SRC" ]; then
    needs_build=1
else
    for src_dir in \
        crates/embed-component \
        crates/tokenizer-component \
        crates/inference-provider-ort
    do
        if [ -d "$src_dir" ]; then
            if find "$src_dir" -type f \
                \( -name '*.rs' -o -name 'Cargo.toml' -o -name '*.wit' \) \
                -newer "$COMPOSED_SRC" -print -quit | grep -q .; then
                needs_build=1
                break
            fi
        fi
    done
fi

if [ "$needs_build" = "1" ]; then
    echo "==> compose.sh (mode: all) — rebuilding composed embed wasm"
    bash scripts/compose.sh all
fi

if [ ! -f "$COMPOSED_SRC" ]; then
    echo "error: expected composed artifact at $COMPOSED_SRC" >&2
    echo "       (compose.sh should have written it; check the build log above)" >&2
    exit 1
fi

mkdir -p "$(dirname "$DIST_OUT")"

# Skip the copy if dist/ is already byte-identical — keeps mtime
# stable when the composition didn't actually change.
if [ -f "$DIST_OUT" ] && cmp -s "$COMPOSED_SRC" "$DIST_OUT"; then
    echo "==> $DIST_OUT already matches $COMPOSED_SRC (no-op)"
else
    cp "$COMPOSED_SRC" "$DIST_OUT"
    echo "==> copied $COMPOSED_SRC → $DIST_OUT ($(du -h "$DIST_OUT" | cut -f1))"
fi

echo
echo "==> validating $DIST_OUT"
if command -v wasm-tools >/dev/null; then
    wasm-tools validate "$DIST_OUT" && echo "    PASS  wasm-tools validate"
else
    echo "    SKIP  wasm-tools not installed"
fi

echo
echo "==> non-wasi WIT surface of $DIST_OUT"
if command -v wasm-tools >/dev/null; then
    wasm-tools component wit "$DIST_OUT" \
        | grep -E "^  (import|export)" \
        | grep -Ev "^  (import|export) wasi:" \
        || true
fi

echo
echo "next:  bash scripts/pack-embed-cmp.sh  # bundles $DIST_OUT into embed.cognition"
