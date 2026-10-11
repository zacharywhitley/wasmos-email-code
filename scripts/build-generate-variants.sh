#!/usr/bin/env bash
# Build the text-generation.via-{mock,scripted} composed artifacts
# at the @0.2.12 WASI version needed by the browser lane.
#
# Recipe:
#   1. cargo build --release --target wasm32-wasip1 the adapter + each satisfier
#   2. wasm-tools component new --adapt wasi_snapshot_preview1=<46.0.1 adapter>
#      to wrap each core module as a wasip2 component (emits @0.2.12 WASI imports)
#   3. cargo run --release -p text-generation-runner --bin compose-via-<variant>
#      to compose adapter + satisfier into dist/text-generation.via-<variant>.composed.wasm
#
# This script captures the manual dance so a `bash scripts/build-generate-variants.sh`
# can rebuild from scratch.

set -euo pipefail

cd "$(dirname "$0")/.."

ADAPTER="$(find "$HOME/.cargo/registry/src" -name 'wasi_snapshot_preview1.reactor.wasm' -path '*46.0.1*' 2>/dev/null | head -1)"
if [ -z "$ADAPTER" ] || [ ! -f "$ADAPTER" ]; then
    echo "error: wasi-preview1-component-adapter-provider 46.0.1 artefact not found" >&2
    exit 2
fi

TARGET=target/wasm32-wasip1/release

echo "==> cargo build (wasm32-wasip1) adapter + mock + scripted"
cargo build --release --target wasm32-wasip1 \
    -p text-generation-llm-adapter \
    -p mock-llm-runtime-component \
    -p scripted-llm-runtime-component

for crate in text_generation_llm_adapter mock_llm_runtime_component scripted_llm_runtime_component; do
    [ -f "$TARGET/$crate.wasm" ] || { echo "error: missing $TARGET/$crate.wasm" >&2; exit 2; }
    echo "==> wasm-tools component new $crate"
    wasm-tools component new "$TARGET/$crate.wasm" \
        --adapt "wasi_snapshot_preview1=$ADAPTER" \
        -o "$TARGET/$crate.component.wasm"
done

echo "==> compose via-mock"
cargo run --release -p text-generation-runner --bin compose-via-mock
echo "==> compose via-scripted"
cargo run --release -p text-generation-runner --bin compose-via-scripted

echo "done.  Verify WASI version:"
wasm-tools component wit dist/text-generation.via-mock.composed.wasm | head -5
echo "---"
wasm-tools component wit dist/text-generation.via-scripted.composed.wasm | head -5
