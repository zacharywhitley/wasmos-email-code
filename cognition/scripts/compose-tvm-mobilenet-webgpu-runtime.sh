#!/usr/bin/env bash
# Compose the TVM MobileNetV2 WebGPU wasm-side loader into an
# adopt-mode artifact runnable through wasmos-browser. Sibling of
# scripts/compose-executorch-webgpu-smoke.sh — same shape, different
# workload (TVM's Relax VM driving 58 WGSL kernels through wgpu-native
# instead of ExecuTorch's XNNPACK CPU delegate).

set -euo pipefail

# Migrated off cargo-component to `wit-bindgen` macro + `wasm-tools component new`.
# See [[cargo-component-migration-recipe]].
. "$(dirname "$0")/lib/componentize.sh"

cd "$(dirname "$0")/.."

TARGET=target/wasm32-wasip1/release
# VARIANT: "" (default, ORT-derived TAR) or "litert" (TFLite→ONNX→TVM
# pipeline). Selects which loader build dir + output name suffix to
# use so both compose flavors coexist under web/public/runtime/.
VARIANT="${TVM_LOADER_VARIANT:-}"
if [ -n "$VARIANT" ]; then
    CORE_WASM="scripts/tvm-mobilenet-webgpu-loader/build-$VARIANT-wasip2/mobilenet_webgpu_test.wasm"
    ARTIFACT_STEM="tvm-mobilenet-webgpu-$VARIANT"
    LOADER_OUT_DIR="scripts/tvm-mobilenet-webgpu-loader/build-$VARIANT-wasip2"
else
    CORE_WASM="scripts/tvm-mobilenet-webgpu-loader/build-wasip2/mobilenet_webgpu_test.wasm"
    ARTIFACT_STEM="tvm-mobilenet-webgpu"
    LOADER_OUT_DIR="scripts/tvm-mobilenet-webgpu-loader/build-wasip2"
fi

# Auto-rebuild the loader as wasip2 (adopt-mode) into its own OUT_DIR
# so `build/` (wasip1, consumed by scripts/bench-tvm-mobilenet-webgpu.sh
# for the standalone leg) stays intact when the aggregator runs both
# legs back-to-back.
if [ ! -f "$CORE_WASM" ] || [ "$0" -nt "$CORE_WASM" ]; then
    echo "==> [$ARTIFACT_STEM] rebuild loader for wasm32-wasip2 → $LOADER_OUT_DIR" >&2
    TARGET_ARCH=wasm32-wasip2 OUT_DIR="$LOADER_OUT_DIR" \
        TVM_LOADER_VARIANT="${VARIANT:-}" \
        bash scripts/tvm-mobilenet-webgpu-loader/build.sh >&2
fi

EXECUTORCH_WASM_ROOT="${EXECUTORCH_WASM_ROOT:-$HOME/git/executorch-wasm}"
PEER_WIT="$EXECUTORCH_WASM_ROOT/examples/smoke-wasi-sdk-webgpu/wit"
EMBED_WORLD="smoke:webgpu/smoke"

PP1_ADAPTER="${PP1_ADAPTER:-$HOME/git/pglite-wasm/adapters/wasi_snapshot_preview1.command.wasm}"

WASM_CM_ROOT="${WASM_CM_ROOT:-$HOME/git/wasm-cm}"
WASMCM_TRANSPILE="${WASMCM_TRANSPILE:-$WASM_CM_ROOT/target/release/wasmcm-transpile}"
DEPLOYED_RUNTIME_GUEST="web/public/runtime/wasmcm_runtime_guest.wasm"
RUNTIME_GUEST_RAW="${RUNTIME_GUEST_RAW:-$DEPLOYED_RUNTIME_GUEST}"

skip() { echo "SKIP compose-tvm-mobilenet-webgpu-runtime: $1" >&2; exit 0; }

[ -f "$CORE_WASM" ]           || skip "core wasm missing: $CORE_WASM (run scripts/tvm-mobilenet-webgpu-loader/build.sh)"
[ -d "$PEER_WIT" ]            || skip "peer WIT missing: $PEER_WIT (set EXECUTORCH_WASM_ROOT)"
[ -f "$PP1_ADAPTER" ]         || skip "preview1 adapter missing: $PP1_ADAPTER (set PP1_ADAPTER)"
[ -f "$RUNTIME_GUEST_RAW" ]   || skip "runtime-guest missing: $RUNTIME_GUEST_RAW"
[ -x "$WASMCM_TRANSPILE" ]    || skip "wasmcm-transpile missing: $WASMCM_TRANSPILE"

mkdir -p "$TARGET"

EMBEDDED="$TARGET/${ARTIFACT_STEM}.embedded.wasm"
COMPONENT="$TARGET/${ARTIFACT_STEM}.component.wasm"

echo "==> wasm-tools component embed --world $EMBED_WORLD" >&2
wasm-tools component embed \
    --world "$EMBED_WORLD" \
    "$PEER_WIT" \
    "$CORE_WASM" \
    -o "$EMBEDDED"

# No preview1 adapter — the core wasm is wasip2-shaped (built via
# TARGET_ARCH=wasm32-wasip2 in scripts/tvm-mobilenet-webgpu-loader/
# build.sh). Its wasi:*@0.2.0 imports land directly on the
# component-model seam that wac plug + wasi-rs shim stack + wasmcm-
# transpile downstream consume.
echo "==> wasm-tools component new (no adapter — wasip2-shaped input)" >&2
wasm-tools component new "$EMBEDDED" -o "$COMPONENT"

echo "==> component imports:" >&2
wasm-tools component wit "$COMPONENT" | grep -E "^\s*(import|export)" >&2 || true

WASI_STACK="$TARGET/wasi_stack.wasm"
[ -f "$WASI_STACK" ] || skip "wasi_stack.wasm missing (run scripts/compose-runtime.sh once first)"

TERMINAL_SHIM="$TARGET/terminal_null_shim.wasm"
# Rebuild if missing OR if the on-disk file is a bare core module rather
# than a component (an earlier plain `cargo build` in another flow can
# leave the wrong artifact at this path — silent no-op fan-out downstream
# then leaves the outer world imports unsatisfied at instantiate time).
if [ ! -f "$TERMINAL_SHIM" ] || ! wasm-tools print "$TERMINAL_SHIM" 2>/dev/null | head -1 | grep -q "^(component"; then
    echo "==> cargo component build (terminal-null-shim)" >&2
    componentize_crate terminal-null-shim
fi

ADOPT="$TARGET/${ARTIFACT_STEM}.runtime.wasm"

# plan-v1 compose (task #1164 Category B) — single submit-plan
# replacing the two-step wac plug chain. Task #1171 version
# tolerance keeps wasi:*@0.2.3 exports plugging wasi:*@0.2.6
# consumers.
# shellcheck source=./lib/plan-compose.sh
. "$(dirname "$0")/lib/plan-compose.sh"
plan_compose_pair \
    --package "cognition:${ARTIFACT_STEM}@0.1.0" \
    --smoke "$COMPONENT" \
    --plug wasi-stack="$WASI_STACK" \
    --plug terminal-null="$TERMINAL_SHIM" \
    --output "$ADOPT"

echo "==> outer imports:" >&2
wasm-tools component wit "$ADOPT" | grep -E "^\s*import" >&2 || true

TRANSPILED="$TARGET/${ARTIFACT_STEM}.runtime.transpiled.wasm"
echo "==> wasmcm-transpile" >&2
"$WASMCM_TRANSPILE" "$ADOPT" "$TRANSPILED" --runtime-guest "$RUNTIME_GUEST_RAW"

PUBLIC_RUNTIME="web/public/runtime"
mkdir -p "$PUBLIC_RUNTIME"
cp -f "$ADOPT" "$PUBLIC_RUNTIME/${ARTIFACT_STEM}.runtime.wasm"
cp -f "$TRANSPILED" "$PUBLIC_RUNTIME/${ARTIFACT_STEM}.runtime.transpiled.wasm"

echo "    published $PUBLIC_RUNTIME/${ARTIFACT_STEM}.runtime.wasm ($(du -h "$PUBLIC_RUNTIME/${ARTIFACT_STEM}.runtime.wasm" | cut -f1))" >&2
echo "    published $PUBLIC_RUNTIME/${ARTIFACT_STEM}.runtime.transpiled.wasm ($(du -h "$PUBLIC_RUNTIME/${ARTIFACT_STEM}.runtime.transpiled.wasm" | cut -f1))" >&2
echo "done." >&2
