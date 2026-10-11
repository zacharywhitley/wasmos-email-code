#!/usr/bin/env bash
# Browser-compose text-generation.via-ggml-webgpu.composed.wasm via
# wasmos-compose (cognitionc plan + submit-plan), not wac compose.
#
# wac compose fails on this chain because ggml-webgpu-consumer and
# wasi-browser-clocks each wit-bindgen their own wasi:io/poll::pollable
# resource type, with distinct interned IDs — wac compose rejects the
# type-identity divergence.  wac-graph (which wasmos-compose uses as a
# library) registers packages by id, so shared types unify by reference
# instead of being re-embedded per component.
#
# Output: web/public/runtime/generate-via-ggml-webgpu.wit-composed.wasm

set -euo pipefail

cd "$(dirname "$0")/.."

WASMOS="${WASMOS:-$HOME/git/wasmos}"
WASMOS_WASIP2_RELEASE="$WASMOS/components/target/wasm32-wasip2/release"
APP="dist/text-generation.via-ggml-webgpu.composed.wasm"
OUT="web/public/runtime/generate-via-ggml-webgpu.wit-composed.wasm"

PLAN_DIR="scripts/plan-composition/generate-via-ggml-webgpu-browser"
COMPONENTS_DIR="$PLAN_DIR/components"

COGNITIONC="${COGNITIONC:-$HOME/git/xet-wasm/target/debug/cognitionc}"

# ── 0. Preflight ──────────────────────────────────────────────────────
for f in "$APP" \
         "$WASMOS_WASIP2_RELEASE/wasi_browser_io.wasm" \
         "$WASMOS_WASIP2_RELEASE/wasi_browser_cli.wasm" \
         "$WASMOS_WASIP2_RELEASE/wasi_browser_fs.wasm" \
         "$WASMOS_WASIP2_RELEASE/wasi_browser_clocks.wasm" \
         "$WASMOS_WASIP2_RELEASE/wasi_browser_random.wasm" \
         "$COGNITIONC" ; do
    [ -e "$f" ] || { echo "error: missing $f" >&2; exit 2; }
done

# ── 1. Stage components into plan dir + blob dir ──────────────────────
echo "==> staging components → $COMPONENTS_DIR/ + blob dir"
mkdir -p "$COMPONENTS_DIR"
cp -f "$APP" "$COMPONENTS_DIR/text_generation_via_ggml_webgpu.wasm"
cp -f "$WASMOS_WASIP2_RELEASE/wasi_browser_io.wasm"     "$COMPONENTS_DIR/"
cp -f "$WASMOS_WASIP2_RELEASE/wasi_browser_cli.wasm"    "$COMPONENTS_DIR/"
cp -f "$WASMOS_WASIP2_RELEASE/wasi_browser_fs.wasm"     "$COMPONENTS_DIR/"
cp -f "$WASMOS_WASIP2_RELEASE/wasi_browser_clocks.wasm" "$COMPONENTS_DIR/"
cp -f "$WASMOS_WASIP2_RELEASE/wasi_browser_random.wasm" "$COMPONENTS_DIR/"

TARGET="target/wasm32-wasip1/release"
mkdir -p "$TARGET"
BLOB_DIR="$TARGET/generate-via-ggml-webgpu.plan-blobs"
mkdir -p "$BLOB_DIR"
for f in "$COMPONENTS_DIR"/*.wasm; do
    digest=$(shasum -a 256 "$f" | awk '{print $1}')
    cp -f "$f" "$BLOB_DIR/$digest"
done
echo "    blob dir: $BLOB_DIR ($(ls "$BLOB_DIR" | wc -l | tr -d ' ') digest-named files)"

# ── 2. cognitionc plan → plan-v1 CBOR ────────────────────────────────
PLAN_CBOR="$TARGET/generate-via-ggml-webgpu.plan.cbor"
echo "==> cognitionc plan → $PLAN_CBOR"
"$COGNITIONC" plan "$PLAN_DIR" \
    --resolve-digests \
    --emit cbor \
    > "$PLAN_CBOR"

# ── 3. cognitionc submit-plan → composed .wasm ───────────────────────
echo "==> cognitionc submit-plan → $OUT"
mkdir -p "$(dirname "$OUT")"
"$COGNITIONC" submit-plan \
    "$PLAN_CBOR" \
    --blob-dir "$BLOB_DIR" \
    --output "$OUT" \
    2>&1 | tail -8

if [ ! -f "$OUT" ]; then
    echo "error: submit-plan produced no output" >&2
    exit 1
fi
echo "    composed: $OUT ($(du -h "$OUT" | cut -f1))"

# ── 4. Print remaining imports ───────────────────────────────────────
echo "==> composed remaining imports:"
wasm-tools component wit "$OUT" | grep -E "^  import" || true
