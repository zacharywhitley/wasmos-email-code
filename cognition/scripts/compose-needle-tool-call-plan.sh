#!/usr/bin/env bash
# Browser-compose web/public/runtime/needle-tool-call.wit-composed.wasm.
# Composes crates/needle-tool-call-component.wasm +
# cactus-engine-runtime-component.wasm (in-tree satisfier) +
# wasi-browser-{io,cli,clocks,fs} via wasmos-compose.
#
# PRECONDITIONS: see scripts/compose-needle-vlm-plan.sh header.

set -euo pipefail
cd "$(dirname "$0")/.."

WASMOS="${WASMOS:-$HOME/git/wasmos}"
WASMOS_WASIP2_RELEASE="$WASMOS/components/target/wasm32-wasip2/release"
APP="target/wasm32-wasip2/release/needle_tool_call_component.wasm"
SAT="target/wasm32-wasip2/release/cactus_engine_runtime_component.wasm"
OUT="web/public/runtime/needle-tool-call.wit-composed.wasm"
PLAN_DIR="scripts/plan-composition/needle-tool-call-browser"
COMPONENTS_DIR="$PLAN_DIR/components"
COGNITIONC="${COGNITIONC:-$HOME/git/xet-wasm/target/debug/cognitionc}"

for f in "$APP" "$SAT" \
         "$WASMOS_WASIP2_RELEASE/wasi_browser_io.wasm" \
         "$WASMOS_WASIP2_RELEASE/wasi_browser_cli.wasm" \
         "$WASMOS_WASIP2_RELEASE/wasi_browser_clocks.wasm" \
         "$WASMOS_WASIP2_RELEASE/wasi_browser_fs.wasm" \
         "$COGNITIONC" ; do
    [ -e "$f" ] || { echo "error: missing $f" >&2; exit 2; }
done

echo "==> staging components → $COMPONENTS_DIR/"
mkdir -p "$COMPONENTS_DIR"
cp -f "$APP" "$COMPONENTS_DIR/needle_tool_call_composed.wasm"
cp -f "$SAT" "$COMPONENTS_DIR/cactus_engine_runtime_component.wasm"
cp -f "$WASMOS_WASIP2_RELEASE/wasi_browser_io.wasm"     "$COMPONENTS_DIR/"
cp -f "$WASMOS_WASIP2_RELEASE/wasi_browser_cli.wasm"    "$COMPONENTS_DIR/"
cp -f "$WASMOS_WASIP2_RELEASE/wasi_browser_clocks.wasm" "$COMPONENTS_DIR/"
cp -f "$WASMOS_WASIP2_RELEASE/wasi_browser_fs.wasm"     "$COMPONENTS_DIR/"

TARGET="target/wasm32-wasip1/release"
mkdir -p "$TARGET"
BLOB_DIR="$TARGET/needle-tool-call.plan-blobs"
mkdir -p "$BLOB_DIR"
for f in "$COMPONENTS_DIR"/*.wasm; do
    digest=$(shasum -a 256 "$f" | awk '{print $1}')
    cp -f "$f" "$BLOB_DIR/$digest"
done

PLAN_CBOR="$TARGET/needle-tool-call.plan.cbor"
"$COGNITIONC" plan "$PLAN_DIR" --resolve-digests --emit cbor > "$PLAN_CBOR"
mkdir -p "$(dirname "$OUT")"
"$COGNITIONC" submit-plan "$PLAN_CBOR" --blob-dir "$BLOB_DIR" --output "$OUT" 2>&1 | tail -5

echo "    composed: $OUT ($(du -h "$OUT" | cut -f1))"
echo "==> remaining imports:"
wasm-tools component wit "$OUT" | grep -E "^  import" || true
