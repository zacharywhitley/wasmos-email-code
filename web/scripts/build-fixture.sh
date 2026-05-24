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

# Tier A (automatic instrumentation of a COMPONENT). No committed glue: the
# auto-component paths go through RuntimeBindgen (jco-in-browser) with the polyfill
# instrumentCore/instantiateCore hooks. We commit only (a) the raw spin component
# and (b) build-time-instrumented cores that instrumentCore swaps in. Needs jco +
# wasm-opt + wasm-tools.
mkdir -p public/auto
cp ../fixtures/spin-actor/target/wasm32-unknown-unknown/release/spin_actor.wasm public/auto/spin-actor.wasm

# (i) sync kill: --log-execution every loop header; instantiateCore injects a sync
#     deadline-throwing log_execution.
tmp=$(mktemp -d)
jco transpile public/auto/spin-actor.wasm -o "$tmp" --name spin --instantiation async --no-nodejs-compat --no-typescript
wasm-opt --log-execution "$tmp/spin.core.wasm" -o public/auto/spin.core.wasm --enable-bulk-memory
rm -rf "$tmp"

# (ii) JSPI fairness: SELECTIVELY instrument so only `handle` suspends
#      (instrument-fair.mjs neutralizes yields in the non-promising ABI plumbing).
tmp=$(mktemp -d)
jco transpile public/auto/spin-actor.wasm -o "$tmp" --name spin-fair --instantiation async \
  --async-mode jspi --async-exports handle --no-nodejs-compat --no-typescript
wasm-opt --log-execution "$tmp/spin-fair.core.wasm" -o "$tmp/inst.wasm" --enable-bulk-memory
wasm-tools print "$tmp/inst.wasm" -o "$tmp/inst.wat"
node scripts/instrument-fair.mjs "$tmp/inst.wat" "$tmp/fair.wat"
wasm-tools parse "$tmp/fair.wat" -o public/auto/spin-fair.core.wasm
rm -rf "$tmp"
echo "refreshed web/public/auto/{spin-actor.wasm, spin.core.wasm, spin-fair.core.wasm}"
