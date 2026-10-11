#!/usr/bin/env bash
# Compose text-generation.t5.past-kv.composed.wasm with the wasi-browser-*
# implementor components so the T5 Generate backend runs in the browser.
#
# Output: web/public/runtime/generate-via-t5.wit-composed.wasm

set -euo pipefail

WASMOS="${WASMOS:-$HOME/git/wasmos}"
COGNITION="$(cd "$(dirname "$0")/.." && pwd)"
TARGET="$WASMOS/components/target/wasm32-wasip2/release"
WAC_FILE="$WASMOS/components/compositions/generate-via-t5-browser.wac"
APP="$COGNITION/dist/text-generation.t5.past-kv.composed.wasm"
OUT="$COGNITION/web/public/runtime/generate-via-t5.wit-composed.wasm"

for f in \
    "$TARGET/wasi_browser_io.wasm" \
    "$TARGET/wasi_browser_cli.wasm" \
    "$TARGET/wasi_browser_fs.wasm" \
    "$TARGET/wasi_browser_clocks.wasm" \
    "$TARGET/wasi_browser_random.wasm" \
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
    --dep "wasmos:wasi-browser-random=$TARGET/wasi_browser_random.wasm" \
    --dep "root:via-t5-composed=$APP" \
    "$WAC_FILE" \
    -o "$OUT"

echo "wrote $OUT ($(stat -f '%z' "$OUT") bytes)"
