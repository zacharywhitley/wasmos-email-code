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

# Tier A (automatic instrumentation): wasm-opt --log-execution rewrites the
# autoloop core module to call env.log_execution at each loop header (the yield
# point) with no source cooperation. Needs wasm-opt (binaryen) on PATH.
wasm-opt --log-execution ../fixtures/autoloop/autoloop.wat -o public/autoloop.instrumented.wasm
echo "refreshed web/public/autoloop.instrumented.wasm"

# Tier A (automatic instrumentation of a COMPONENT). The auto-component paths
# boot @tegmentum/wasmos-browser's runtime-guest with instrumentCore /
# instantiateCore hooks (BootRuntimeGuestOptions). We commit (a) the raw spin
# component and (b) a build-time-instrumented core the hook swaps in.
#
# Under wasmos-browser the runtime-guest interpreter drives the component's
# ORIGINAL embedded core (cargo-component's output), so we extract that core
# with `wasm-tools component unbundle` and instrument it with
# `wasm-opt --log-execution` — the interpreter's JSPI Suspending wrapper turns
# the same instrumented core into fair-yield behavior whenever `log_execution`
# resolves to a Promise, so one core serves both the sync-kill and fair-yield
# scenarios (no per-variant ABI massaging needed). Needs wasm-tools + wasm-opt.
mkdir -p public/auto
cp ../fixtures/spin-actor/target/wasm32-unknown-unknown/release/spin_actor.wasm public/auto/spin-actor.wasm

tmp=$(mktemp -d)
wasm-tools component unbundle public/auto/spin-actor.wasm --module-dir "$tmp" --threshold 0 -o "$tmp/unbundled.wasm"
# cargo-component embeds one core module; extract-and-instrument it.
wasm-opt --log-execution "$tmp/unbundled-module0.wasm" -o public/auto/spin.core.wasm --enable-bulk-memory
# Sync-kill and fair-yield share the same instrumented core — the JS-side
# `log_execution` hook decides the behavior (sync throw vs JSPI Suspending).
cp public/auto/spin.core.wasm public/auto/spin-fair.core.wasm
rm -rf "$tmp"
echo "refreshed web/public/auto/{spin-actor.wasm, spin.core.wasm, spin-fair.core.wasm}"
