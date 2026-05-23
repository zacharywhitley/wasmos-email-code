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

# Tier A (automatic instrumentation of a COMPONENT): jco-transpile the spin
# component to a browser-only glue (src/auto/spin.js, committed) + core module,
# then wasm-opt --log-execution the core (public/auto/spin.core.wasm). The runtime
# injects log_execution via jco's instantiateCore seam. Needs jco + wasm-opt.
mkdir -p src/auto public/auto
jco transpile ../fixtures/spin-actor/target/wasm32-unknown-unknown/release/spin_actor.wasm \
  -o public/auto --name spin --instantiation async --no-nodejs-compat --no-typescript
mv public/auto/spin.js src/auto/spin.js
wasm-opt --log-execution public/auto/spin.core.wasm -o public/auto/spin.core.wasm --enable-bulk-memory
echo "refreshed src/auto/spin.js + web/public/auto/spin.core.wasm (instrumented)"

# Tier A (component mid-turn FAIRNESS): JSPI glue (promising handle) + a core
# SELECTIVELY instrumented so only `handle` suspends (instrument-fair.mjs neutralizes
# yields in the non-promising ABI plumbing). Needs jco + wasm-opt + wasm-tools.
tmp=$(mktemp -d)
jco transpile ../fixtures/spin-actor/target/wasm32-unknown-unknown/release/spin_actor.wasm \
  -o "$tmp" --name spin-fair --instantiation async --async-mode jspi --async-exports handle \
  --no-nodejs-compat --no-typescript
mv "$tmp/spin-fair.js" src/auto/spin-fair.js
wasm-opt --log-execution "$tmp/spin-fair.core.wasm" -o "$tmp/inst.wasm" --enable-bulk-memory
wasm-tools print "$tmp/inst.wasm" -o "$tmp/inst.wat"
node scripts/instrument-fair.mjs "$tmp/inst.wat" "$tmp/fair.wat"
wasm-tools parse "$tmp/fair.wat" -o public/auto/spin-fair.core.wasm
rm -rf "$tmp"
echo "refreshed src/auto/spin-fair.js + web/public/auto/spin-fair.core.wasm (selectively instrumented)"
