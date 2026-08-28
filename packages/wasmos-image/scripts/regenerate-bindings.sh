#!/usr/bin/env bash
# Regenerate the JS/TS bindings for wasmos:image@0.1.0 via
# wit-js-bindgen. Run whenever the WIT at
# `wit/deps/wasmos-image/image.wit` grows.

set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../../.." && pwd)"
WIT="$ROOT/wit/deps/wasmos-image/image.wit"
OUT="$(cd "$(dirname "$0")/.." && pwd)/src/generated"

if ! command -v wit-js-bindgen >/dev/null 2>&1; then
  echo "error: wit-js-bindgen not on PATH" >&2
  echo "install via: cd ~/git/wit-js-bindgen && cargo install --path ." >&2
  exit 1
fi

mkdir -p "$OUT"
wit-js-bindgen "$WIT" --role implementer --out "$OUT"
echo "regenerated $OUT/wasmos-image.impl.{mjs,d.ts}"
