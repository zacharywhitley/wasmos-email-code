#!/usr/bin/env bash
# Compose ocr-pipeline-ort.wasm with the wasi-browser-* implementor
# components to produce the WIT-composed ocr artifact the
# cognition-ocr panel loads.
#
# Output: web/public/runtime/ocr.wit-composed.wasm (~1.45 MB).
#
# Prerequisites:
#   * wasi-browser-* .wasm artifacts under
#     $WASMOS/components/target/wasm32-wasip2/release/
#     (produced by `cargo build --release --target wasm32-wasip2`
#     inside $WASMOS/components/ — see
#     wasmos/components/README.md for the per-crate build loop).
#   * cognition/dist/ocr-pipeline-ort.wasm — built as part of the
#     native-shape ocr compose chain.
#   * `wac` on PATH (install via `cargo install wac-cli`).
#
# See cognition/docs/browser-wasi-wit-components-plan-2026-10-01.md
# for context.

set -euo pipefail

WASMOS="${WASMOS:-$HOME/git/wasmos}"
COGNITION="$(cd "$(dirname "$0")/.." && pwd)"
TARGET="$WASMOS/components/target/wasm32-wasip2/release"
WAC_FILE="$WASMOS/components/compositions/ocr-browser.wac"
APP="$COGNITION/dist/ocr-pipeline-ort.wasm"
OUT="$COGNITION/web/public/runtime/ocr.wit-composed.wasm"

# Preflight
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
    --dep "root:ocr-composed=$APP" \
    "$WAC_FILE" \
    -o "$OUT"

echo "wrote $OUT ($(stat -f '%z' "$OUT") bytes)"
