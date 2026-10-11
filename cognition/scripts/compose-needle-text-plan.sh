#!/usr/bin/env bash
# Browser-compose Cactus's shipped needle.component.wasm +
# dist/needle-text.composed.wasm into the final browser-lane artifact.
# See docs/whistle-integration-plan-2026-10-09.md follow-up for context.
#
# Output: web/public/runtime/needle-text.wit-composed.wasm

set -euo pipefail
cd "$(dirname "$0")/.."

WASMOS="${WASMOS:-$HOME/git/wasmos}"
WASMOS_WASIP2_RELEASE="$WASMOS/components/target/wasm32-wasip2/release"
APP="dist/needle-text.composed.wasm"
CACTUS_NEEDLE="web/public/runtime/needle.component.wasm"  # fetched by scripts/fetch-cactus-needle-component.sh
OUT="web/public/runtime/needle-text.wit-composed.wasm"

# Auto-fetch Cactus's prebuilt if missing — gitignored by *.wasm.
if [ ! -e "$CACTUS_NEEDLE" ]; then
    echo "==> fetching Cactus needle.component.wasm"
    bash scripts/fetch-cactus-needle-component.sh
fi
PLAN_DIR="scripts/plan-composition/needle-text-browser"
COMPONENTS_DIR="$PLAN_DIR/components"
COGNITIONC="${COGNITIONC:-$HOME/git/xet-wasm/target/debug/cognitionc}"

for f in "$APP" \
         "$CACTUS_NEEDLE" \
         "$WASMOS_WASIP2_RELEASE/wasi_browser_io.wasm" \
         "$WASMOS_WASIP2_RELEASE/wasi_browser_cli.wasm" \
         "$WASMOS_WASIP2_RELEASE/wasi_browser_clocks.wasm" \
         "$WASMOS_WASIP2_RELEASE/wasi_browser_fs.wasm" \
         "$COGNITIONC" ; do
    [ -e "$f" ] || { echo "error: missing $f" >&2; exit 2; }
done

echo "==> staging components → $COMPONENTS_DIR/"
mkdir -p "$COMPONENTS_DIR"
cp -f "$APP" "$COMPONENTS_DIR/needle_text_composed.wasm"
cp -f "$CACTUS_NEEDLE" "$COMPONENTS_DIR/needle.component.wasm"
cp -f "$WASMOS_WASIP2_RELEASE/wasi_browser_io.wasm"     "$COMPONENTS_DIR/"
cp -f "$WASMOS_WASIP2_RELEASE/wasi_browser_cli.wasm"    "$COMPONENTS_DIR/"
cp -f "$WASMOS_WASIP2_RELEASE/wasi_browser_clocks.wasm" "$COMPONENTS_DIR/"
cp -f "$WASMOS_WASIP2_RELEASE/wasi_browser_fs.wasm"     "$COMPONENTS_DIR/"

TARGET="target/wasm32-wasip1/release"
mkdir -p "$TARGET"
BLOB_DIR="$TARGET/needle-text.plan-blobs"
mkdir -p "$BLOB_DIR"
for f in "$COMPONENTS_DIR"/*.wasm; do
    digest=$(shasum -a 256 "$f" | awk '{print $1}')
    cp -f "$f" "$BLOB_DIR/$digest"
done

PLAN_CBOR="$TARGET/needle-text.plan.cbor"
"$COGNITIONC" plan "$PLAN_DIR" --resolve-digests --emit cbor > "$PLAN_CBOR"
mkdir -p "$(dirname "$OUT")"
"$COGNITIONC" submit-plan "$PLAN_CBOR" --blob-dir "$BLOB_DIR" --output "$OUT" 2>&1 | tail -5

echo "    composed: $OUT ($(du -h "$OUT" | cut -f1))"
echo "==> remaining imports:"
wasm-tools component wit "$OUT" | grep -E "^  import" || true
