#!/usr/bin/env bash
# Compose embed-e5.composed.wasm with the wasi-browser-* implementor
# components.  Native-shape artifact is 100% @0.2.12 after the
# stringcheese tokenizer sibling's cargo-component migration.
#
# Output: web/public/runtime/embed-e5.wit-composed.wasm
#
# See cognition/docs/browser-wasi-wit-components-plan-2026-10-01.md

set -euo pipefail

WASMOS="${WASMOS:-$HOME/git/wasmos}"
COGNITION="$(cd "$(dirname "$0")/.." && pwd)"
TARGET="$WASMOS/components/target/wasm32-wasip2/release"
WAC_FILE="$WASMOS/components/compositions/embed-e5-browser.wac"
APP="$COGNITION/dist/embed-e5.composed.wasm"
OUT="$COGNITION/web/public/runtime/embed-e5.wit-composed.wasm"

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
    --dep "root:embed-e5-composed=$APP" \
    "$WAC_FILE" \
    -o "$OUT"

echo "wrote $OUT ($(stat -f '%z' "$OUT") bytes)"
