#!/usr/bin/env bash
# Rebuild the girder:actor fixture components the browser harness serves and
# refresh web/public/*.wasm. Needs cargo-component + the wasm32-unknown-unknown
# target. echo-actor imports only the type-only girder:actor/types; greet-actor
# and forward-actor also import girder:actor/host (they call self-ref/log/send).
set -euo pipefail
cd "$(dirname "$0")/.."
for f in echo-actor greet-actor forward-actor; do
  ( cd "../fixtures/$f" && cargo component build --release --target wasm32-unknown-unknown )
  cp "../fixtures/$f/target/wasm32-unknown-unknown/release/${f//-/_}.wasm" "public/${f}.wasm"
  echo "refreshed web/public/${f}.wasm"
done
