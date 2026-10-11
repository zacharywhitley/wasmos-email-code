#!/usr/bin/env bash
# Compose sentence-transformers-all-MiniLM-L6-v2.composed.wasm with
# the wasi-browser-* implementor components.
#
# Output: web/public/runtime/embed-minilm.wit-composed.wasm
#
# See cognition/docs/browser-wasi-wit-components-plan-2026-10-01.md

set -euo pipefail

WASMOS="${WASMOS:-$HOME/git/wasmos}"
COGNITION="$(cd "$(dirname "$0")/.." && pwd)"
TARGET="$WASMOS/components/target/wasm32-wasip2/release"
WAC_FILE="$WASMOS/components/compositions/embed-minilm-browser.wac"
APP="$COGNITION/dist/sentence-transformers-all-MiniLM-L6-v2.composed.wasm"
OUT="$COGNITION/web/public/runtime/embed-minilm.wit-composed.wasm"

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
    --dep "root:embed-minilm-composed=$APP" \
    "$WAC_FILE" \
    -o "$OUT"

echo "wrote $OUT ($(stat -f '%z' "$OUT") bytes)"
