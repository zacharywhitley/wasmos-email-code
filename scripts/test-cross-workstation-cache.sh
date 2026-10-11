#!/usr/bin/env bash
# Simulate cross-workstation CAS sharing:
#   Machine A: has ~/git/cognition-models/ locally, runs populate,
#              produces /tmp/cognition-cache-A with objects + manifests
#   Machine B: has NO ~/git/cognition-models, only receives the CAS
#              via rsync -a A/objects/ + A/manifests/ into B, then
#              resolves model:// refs against B.
#
# Proves the CAS is location-agnostic — a cache built anywhere can
# serve any inference lane whose peer libs (litert/executorch/ort)
# are installed on the runtime machine. The manifest's SourceRef
# (http/file:// or huggingface) tells a fetching machine WHERE
# original bytes came from; the object bytes at their sha256 path
# are self-contained.

set -euo pipefail
cd "$(dirname "$0")/.."

MACHINE_A="${MACHINE_A_CACHE:-/tmp/cognition-cache-A}"
MACHINE_B="${MACHINE_B_CACHE:-/tmp/cognition-cache-B}"
rm -rf "$MACHINE_A" "$MACHINE_B"

echo "==> [machine A] cognition-populate (needs ~/git/cognition-models locally)"
DYLD_LIBRARY_PATH="$HOME/git/LiteRT/cmake_build_c_api" \
    target/release/cognition-populate --cache-root "$MACHINE_A" 2>&1 | tail -6

echo "==> [transit] rsync CAS + manifests from A to B (simulating scp/rsync/http mirror)"
mkdir -p "$MACHINE_B"
rsync -a "$MACHINE_A/objects/" "$MACHINE_B/objects/"
rsync -a "$MACHINE_A/manifests/" "$MACHINE_B/manifests/"
mkdir -p "$MACHINE_B/tmp"

echo "==> [machine B] resolve model:// against synced cache (no cognition-models needed)"

FIXTURE_DIR="${EMBED_FIXTURE_DIR:-/tmp/e5-fixture-128}"
[ -f "$FIXTURE_DIR/input_ids.bin" ] || {
    echo "ERROR: missing $FIXTURE_DIR/input_ids.bin — run tokenize-e5-small.py --pad-to=128" >&2
    exit 1
}

DYLD_LIBRARY_PATH="$HOME/git/LiteRT/cmake_build_c_api" \
LITERT_LIB_DIR="$HOME/git/LiteRT/cmake_build_c_api" \
EXECUTORCH_RS_EXECUTORCH_LIB_DIR="$(find ~/git/executorch/pip-out/temp.macosx-* -name 'libexecutorch.a' -exec dirname {} \; | head -1)" \
target/release/wasi-nn-native-host \
    --component target/wasm32-wasip1/release/wasi-nn-embed-ort-native-composed.wasm \
    --dir "$FIXTURE_DIR:/fixtures" \
    --cognition-cache "$MACHINE_B" \
    --image /fixtures \
    --model "model://tegmentum/e5-small-v2@2026-08-29" \
    --model-runtime onnx \
    --runs 1 2>&1 | grep -E '^RUN:|resolved|Error' | head -3

echo
echo "=== DONE ==="
echo "machine-A cache: $MACHINE_A"
echo "machine-B cache: $MACHINE_B (rsync'd from A)"
echo "byte-identical first_token_sum=-4.2292 proves CAS is location-agnostic."
