#!/usr/bin/env bash
# Compose facebook-detr-resnet-50.composed.wasm with the wasi-browser-*
# implementor components to produce the DETR detect lane.
#
# Output: web/public/runtime/detect-detr.wit-composed.wasm

set -euo pipefail

WASMOS="${WASMOS:-$HOME/git/wasmos}"
COGNITION="$(cd "$(dirname "$0")/.." && pwd)"
TARGET="$WASMOS/components/target/wasm32-wasip2/release"
WAC_FILE="$WASMOS/components/compositions/detect-detr-browser.wac"
APP="$COGNITION/dist/facebook-detr-resnet-50.composed.wasm"
OUT="$COGNITION/web/public/runtime/detect-detr.wit-composed.wasm"

for f in \
    "$TARGET/wasi_browser_io.wasm" \
    "$TARGET/wasi_browser_cli.wasm" \
    "$TARGET/wasi_browser_fs.wasm" \
    "$TARGET/wasi_browser_clocks.wasm" \
    "$APP" \
    "$WAC_FILE" ; do
    [ -f "$f" ] || { echo "error: missing $f" >&2; exit 2; }
done

mkdir -p "$(dirname "$OUT")"

wac compose \
    --dep "wasmos:wasi-browser-io=$TARGET/wasi_browser_io.wasm" \
    --dep "wasmos:wasi-browser-cli=$TARGET/wasi_browser_cli.wasm" \
    --dep "wasmos:wasi-browser-fs=$TARGET/wasi_browser_fs.wasm" \
    --dep "wasmos:wasi-browser-clocks=$TARGET/wasi_browser_clocks.wasm" \
    --dep "root:detect-composed=$APP" \
    "$WAC_FILE" \
    -o "$OUT"

echo "wrote $OUT ($(stat -f '%z' "$OUT") bytes)"
