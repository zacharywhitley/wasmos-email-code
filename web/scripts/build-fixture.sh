#!/usr/bin/env bash
# Rebuild the girder:actor fixture components the browser harness serves and
# refresh web/public/*.wasm. Needs cargo-component + the wasm32-unknown-unknown
# target. echo-actor imports only the type-only girder:actor/types; greet-actor
# and forward-actor also import girder:actor/host (self-ref/log/send); faulty-actor
# traps on b"trap" (supervision gate).
set -euo pipefail
cd "$(dirname "$0")/.."
for f in echo-actor greet-actor forward-actor faulty-actor control-actor caller-actor fallible-actor loop-echo spin-actor chunk-actor; do
  ( cd "../fixtures/$f" && cargo component build --release --target wasm32-unknown-unknown )
  cp "../fixtures/$f/target/wasm32-unknown-unknown/release/${f//-/_}.wasm" "public/${f}.wasm"
  echo "refreshed web/public/${f}.wasm"
done
