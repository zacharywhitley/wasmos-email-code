#!/usr/bin/env bash
# Compose the image-classify-litert row through plan-v1 (wasmos-compose)
# instead of the multi-step `wac plug` chain used by
# scripts/compose-wasi-nn-image-classify-litert.sh +
# scripts/compose-runtime.sh.
#
# Why: `wac plug` chains re-embed WIT types per-component, and the
# stack for this row (smoke + wasi-nn-litert + litert-runtime +
# cognition-model-component + wasi_stack) hits a
# `type mismatch for import wasi:http/types` ResourceId skew when
# `cognition-model-component`'s wasi:http types collide with
# `wasi_stack.wasm`'s wasi:io/streams identity. wasmos-compose uses
# wac-graph as a library, registering each package by id — shared
# types unify by reference and the skew disappears.
#
# Recipe:
#   1. Build the four cognition-side .wasm components + assemble
#      wasi_stack.wasm (reuses scripts/compose-runtime.sh's --provider
#      path for the stack — same wac compose invocation on the same
#      inputs, no bespoke build).
#   2. Stage them into scripts/plan-composition/image-classify-litert/components/.
#   3. `cognitionc plan --resolve-digests --format cbor` → plan-v1 CBOR.
#   4. `cognitionc submit-plan --plan <cbor> --blob-dir <dir> --output <composed>`
#      → composed .wasm.
#   5. wasmcm-transpile the composed .wasm for wasmos-browser Node harness
#      consumption, publish to web/public/runtime/.

set -euo pipefail

# Migrated off cargo-component. See [[cargo-component-migration-recipe]].
. "$(dirname "$0")/lib/componentize.sh"

cd "$(dirname "$0")/.."

TARGET=target/wasm32-wasip1/release
PLAN_DIR=scripts/plan-composition/image-classify-litert
COMPONENTS_DIR="$PLAN_DIR/components"
COGNITIONC="${COGNITIONC:-$HOME/git/xet-wasm/target/debug/cognitionc}"
WASM_CM_ROOT="${WASM_CM_ROOT:-$HOME/git/wasm-cm}"
WASMCM_TRANSPILE="${WASMCM_TRANSPILE:-$WASM_CM_ROOT/target/release/wasmcm-transpile}"

skip() { echo "SKIP compose-image-classify-litert-plan: $1" >&2; exit 0; }

# ── 0. Preflight ──────────────────────────────────────────────────────
[ -x "$COGNITIONC" ] || {
    echo "==> building cognitionc"
    (cd "$HOME/git/xet-wasm" && cargo build -p cognitionc --bin cognitionc) || \
        skip "cognitionc build failed"
}
[ -x "$WASMCM_TRANSPILE" ] || skip "wasmcm-transpile missing: $WASMCM_TRANSPILE"

# ── 1. Build cognition-side components ────────────────────────────────
echo "==> cargo component build (smoke, satisfier, litert-runtime)"
componentize_crate wasi-nn-image-classify-smoke
componentize_crate wasi-nn-litert-component
componentize_crate litert-runtime-component

SMOKE="$TARGET/wasi_nn_image_classify_smoke.wasm"
SATISFIER="$TARGET/wasi_nn_litert_component.wasm"
RUNTIME="$TARGET/litert_runtime_component.wasm"
# Use the no-http variant of cognition-model-component for this row.
# The http-capable sibling imports wasi:http/types → transitively use's
# wasi:io/streams.input-stream; that use-cross-import is what blocked
# every wac-graph / wasmos-compose path for this row (see the
# boring_engine_api_direction memo, "Path B"). Stripping wasi:http from
# the model-store's WIT lets the plan compose cleanly through the
# native v2 emit path — no adapter synthesis required. The bench
# pre-populates the cache from a preopen, so `resolve()` never needs
# to fetch.
#
# Build it once via:
#   cd ~/git/xet-wasm && cargo component build --release \
#       --target wasm32-wasip1 -p cognition-model-component-no-http
MODEL_STORE="${MODEL_STORE:-$HOME/git/xet-wasm/target/wasm32-wasip1/release/cognition_model_component_no_http.wasm}"

for f in "$SMOKE" "$SATISFIER" "$RUNTIME" "$MODEL_STORE"; do
    [ -f "$f" ] || { echo "error: missing component: $f" >&2; exit 1; }
done

# ── 2. Assemble wasi_stack.wasm via the shared wasmos-compose recipe ─
# Reuses scripts/plan-composition/wasi-stack/ + the WASI_P2_* pins
# from setup-env.sh so this plan uses the exact same wasi-rs shim as
# the existing compose-runtime.sh path — no ABI drift between the two
# composition recipes.
WASI_P2_ROOT="${WASI_P2_ROOT:-$HOME/git/wasi-rs}"
WASI_P2_IO="${WASI_P2_IO:-$WASI_P2_ROOT/target/wasm32-wasip2/release/wasi_io_impl.wasm}"
WASI_P2_CLI="${WASI_P2_CLI:-$WASI_P2_ROOT/target/wasm32-wasip2/release/wasi_cli_impl.wasm}"
WASI_P2_CLOCKS="${WASI_P2_CLOCKS:-$WASI_P2_ROOT/target/wasm32-wasip2/release/wasi_clocks_impl.wasm}"
WASI_P2_RANDOM="${WASI_P2_RANDOM:-$WASI_P2_ROOT/target/wasm32-wasip2/release/wasi_random_impl.wasm}"
WASI_P2_FILESYSTEM="${WASI_P2_FILESYSTEM:-$WASI_P2_ROOT/target/wasm32-wasip2/release/wasi_filesystem_impl.wasm}"

WASI_STACK="$TARGET/wasi_stack.wasm"
if [ ! -f "$WASI_STACK" ] || \
   [ "$WASI_P2_IO" -nt "$WASI_STACK" ] || \
   [ "$WASI_P2_CLI" -nt "$WASI_STACK" ] || \
   [ "$WASI_P2_CLOCKS" -nt "$WASI_STACK" ] || \
   [ "$WASI_P2_RANDOM" -nt "$WASI_STACK" ] || \
   [ "$WASI_P2_FILESYSTEM" -nt "$WASI_STACK" ]; then
    # wasmos-compose (task #1164 Category B). Cross-wired shape via
    # scripts/plan-composition/wasi-stack/ driven through cognitionc
    # plan + submit-plan.
    # shellcheck source=./lib/plan-compose.sh
    . "$(dirname "$0")/lib/plan-compose.sh"
    echo "==> wasmos-compose (wasi-stack)"
    plan_compose_wasi_stack \
        --io         "$WASI_P2_IO" \
        --cli        "$WASI_P2_CLI" \
        --clocks     "$WASI_P2_CLOCKS" \
        --random     "$WASI_P2_RANDOM" \
        --filesystem "$WASI_P2_FILESYSTEM" \
        --output     "$WASI_STACK"
fi

# ── 3. Stage components into the plan dir + blob dir ─────────────────
# The plan dir needs FILENAME-shaped entries for cognitionc's manifest
# `[components]` map (path lookup). The blob dir handed to submit-plan
# needs DIGEST-shaped entries for wasmos-compose's `DirBlobProvider`
# (hex-digest lookup). Stage both.
echo "==> staging components → $COMPONENTS_DIR/ + blob dir"
mkdir -p "$COMPONENTS_DIR"
cp -f "$SMOKE" "$COMPONENTS_DIR/wasi_nn_image_classify_smoke.wasm"
cp -f "$SATISFIER" "$COMPONENTS_DIR/wasi_nn_litert_component.wasm"
cp -f "$RUNTIME" "$COMPONENTS_DIR/litert_runtime_component.wasm"
cp -f "$MODEL_STORE" "$COMPONENTS_DIR/cognition_model_component.wasm"
cp -f "$WASI_STACK" "$COMPONENTS_DIR/wasi_stack.wasm"

BLOB_DIR="$TARGET/image-classify-litert.plan-blobs"
mkdir -p "$BLOB_DIR"
for f in "$COMPONENTS_DIR"/*.wasm; do
    digest=$(shasum -a 256 "$f" | awk '{print $1}')
    cp -f "$f" "$BLOB_DIR/$digest"
done
echo "    blob dir: $BLOB_DIR ($(ls "$BLOB_DIR" | wc -l | tr -d ' ') digest-named files)"

# ── 4. cognitionc plan → plan-v1 CBOR ─────────────────────────────────
PLAN_CBOR="$TARGET/image-classify-litert.plan.cbor"
echo "==> cognitionc plan → $PLAN_CBOR"
"$COGNITIONC" plan "$PLAN_DIR" \
    --resolve-digests \
    --emit cbor \
    > "$PLAN_CBOR"

# ── 5. cognitionc submit-plan → composed .wasm ────────────────────────
COMPOSED="$TARGET/wasi-nn-image-classify-litert.plan-composed.wasm"
echo "==> cognitionc submit-plan → $COMPOSED"
"$COGNITIONC" submit-plan \
    "$PLAN_CBOR" \
    --blob-dir "$BLOB_DIR" \
    --output "$COMPOSED" \
    2>&1 | tail -8

if [ ! -f "$COMPOSED" ]; then
    echo "error: submit-plan produced no output" >&2
    exit 1
fi
echo "    composed: $COMPOSED ($(du -h "$COMPOSED" | cut -f1))"

# ── 6. Print remaining imports for verification ───────────────────────
echo "==> composed remaining imports:"
wasm-tools component wit "$COMPOSED" | grep -E "^  import" || true

# ── 7. wasmcm-transpile for Node harness ──────────────────────────────
TRANSPILED="$TARGET/wasi-nn-image-classify-litert.plan-composed.transpiled.wasm"
echo "==> wasmcm-transpile"
"$WASMCM_TRANSPILE" "$COMPOSED" "$TRANSPILED" \
    --runtime-guest "web/public/runtime/wasmcm_runtime_guest.wasm"

# ── 8. Publish under the aggregator's expected filename ───────────────
PUB="web/public/runtime"
mkdir -p "$PUB"
cp -f "$COMPOSED" "$PUB/wasi-nn-image-classify-litert.runtime.wasm"
cp -f "$TRANSPILED" "$PUB/wasi-nn-image-classify-litert.runtime.transpiled.wasm"
echo "    published $PUB/wasi-nn-image-classify-litert.runtime.wasm"
echo "    published $PUB/wasi-nn-image-classify-litert.runtime.transpiled.wasm"

echo "done."
