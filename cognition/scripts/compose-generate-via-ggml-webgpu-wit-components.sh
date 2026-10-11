#!/usr/bin/env bash
# Compose text-generation.via-ggml-webgpu.composed.wasm with the
# wasi-browser-* implementor set.  ggml-webgpu-consumer is Phase B
# (stubbed inference) today; this composition reserves the browser
# lane for when Phase C lands real libllama.a linking.
#
# The composed guest ALSO imports cognition:ggml-webgpu-consumer/backend
# which the browser JS lane satisfies at runtime via
# web/src/runtime/ggml-webgpu-lane.js (see memory
# [[ggml-webgpu-wit-export-shipped-2026-09-22]]).
#
# Output: web/public/runtime/generate-via-ggml-webgpu.wit-composed.wasm

set -euo pipefail

WASMOS="${WASMOS:-$HOME/git/wasmos}"
COGNITION="$(cd "$(dirname "$0")/.." && pwd)"
TARGET="$WASMOS/components/target/wasm32-wasip2/release"
WAC_FILE="$WASMOS/components/compositions/generate-via-ggml-webgpu-browser.wac"
APP="$COGNITION/dist/text-generation.via-ggml-webgpu.composed.wasm"
OUT="$COGNITION/web/public/runtime/generate-via-ggml-webgpu.wit-composed.wasm"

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
    --dep "root:via-ggml-webgpu-composed=$APP" \
    "$WAC_FILE" \
    -o "$OUT"

echo "wrote $OUT ($(stat -f '%z' "$OUT") bytes)"
