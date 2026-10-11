#!/usr/bin/env bash
# Same as compose-wasi-nn-image-classify-litert-native.sh + one more
# wac plug step: cognition-model-component (from xet-wasm) satisfies
# the tegmentum:cognition-model-store/store WIT the smoke now imports.
#
# Produces target/wasm32-wasip1/release/wasi-nn-image-classify-litert-
# native-cas.wasm. Requires ~/git/xet-wasm/target/wasm32-wasip1/release/
# cognition_model_component.wasm (built via `cd ~/git/xet-wasm && cargo
# component build --release --target wasm32-wasip1 -p
# cognition-model-component`).

set -euo pipefail
cd "$(dirname "$0")/.."

MODEL_COMPONENT="${COGNITION_MODEL_COMPONENT:-$HOME/git/xet-wasm/target/wasm32-wasip1/release/cognition_model_component.wasm}"
[ -f "$MODEL_COMPONENT" ] || {
    echo "SKIP: cognition-model-component missing at $MODEL_COMPONENT" >&2
    echo "SKIP: build via 'cd ~/git/xet-wasm && cargo component build --release --target wasm32-wasip1 -p cognition-model-component'" >&2
    exit 0
}

bash scripts/compose-wasi-nn-image-classify-litert-native.sh >&2

TARGET=target/wasm32-wasip1/release
STAGE_1="$TARGET/wasi-nn-image-classify-litert-native-composed.wasm"
CAS="$TARGET/wasi-nn-image-classify-litert-native-cas.wasm"

# plan-v1 (task #1164 Category B): as of the base litert-native compose
# migration, `compose-wasi-nn-image-classify-litert-native.sh` already
# fuses cognition-model-component when it's available. The `-cas`
# variant's extra `wac plug` step is now a redundant re-plug of an
# already-plugged edge; wac-graph would emit a no-op composition. Just
# copy the base artifact through to the -cas output path so existing
# callers that consume `-cas.wasm` by filename keep working.
echo "==> copy litert-native composed → -cas (model-store already plugged upstream)"
cp -f "$STAGE_1" "$CAS"

echo "==> wasm-tools validate"
wasm-tools validate "$CAS" >/dev/null

echo "==> imports:"
wasm-tools component wit "$CAS" | grep -E "^  import" || true

echo
echo "wrote $CAS ($(du -h "$CAS" | cut -f1))"
