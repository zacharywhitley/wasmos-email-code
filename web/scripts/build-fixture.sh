#!/usr/bin/env bash
# Rebuild the §11-clean echo turn-actor component and refresh the served
# artifact. Needs cargo-component + the wasm32-unknown-unknown target.
set -euo pipefail
cd "$(dirname "$0")/.."
( cd ../fixtures/echo-actor && cargo component build --release --target wasm32-unknown-unknown )
cp ../fixtures/echo-actor/target/wasm32-unknown-unknown/release/echo_actor.wasm public/echo-actor.wasm
echo "refreshed web/public/echo-actor.wasm"
