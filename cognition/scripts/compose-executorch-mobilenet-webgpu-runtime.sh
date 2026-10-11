#!/usr/bin/env bash
# Compose the ExecuTorch MobileNetV2 WebGPU runner into an adopt-mode
# artifact runnable through wasmos-browser. Sibling of
# scripts/compose-tvm-mobilenet-webgpu-runtime.sh — same shape, different
# workload (ExecuTorch's Module driving VulkanBackend/WebGPU delegate
# via wasi-dawn-shim + browser:webgpu@0.8.0, instead of TVM's Relax VM).

set -euo pipefail

# Migrated off cargo-component to `wit-bindgen` macro + `wasm-tools component new`.
# See [[cargo-component-migration-recipe]].
. "$(dirname "$0")/lib/componentize.sh"

cd "$(dirname "$0")/.."

TARGET=target/wasm32-wasip1/release
CORE_WASM="scripts/executorch-mobilenet-webgpu-loader/build/mobilenet_webgpu_runner.wasm"

EXECUTORCH_WASM_ROOT="${EXECUTORCH_WASM_ROOT:-$HOME/git/executorch-wasm}"
PEER_WIT="$EXECUTORCH_WASM_ROOT/examples/smoke-wasi-sdk-webgpu/wit"
EMBED_WORLD="smoke:webgpu/smoke"

WASM_CM_ROOT="${WASM_CM_ROOT:-$HOME/git/wasm-cm}"
WASMCM_TRANSPILE="${WASMCM_TRANSPILE:-$WASM_CM_ROOT/target/release/wasmcm-transpile}"
DEPLOYED_RUNTIME_GUEST="web/public/runtime/wasmcm_runtime_guest.wasm"
RUNTIME_GUEST_RAW="${RUNTIME_GUEST_RAW:-$DEPLOYED_RUNTIME_GUEST}"

skip() { echo "SKIP compose-executorch-mobilenet-webgpu-runtime: $1" >&2; exit 0; }

[ -f "$CORE_WASM" ]           || skip "core wasm missing: $CORE_WASM (run scripts/executorch-mobilenet-webgpu-loader/build.sh)"
[ -d "$PEER_WIT" ]            || skip "peer WIT missing: $PEER_WIT (set EXECUTORCH_WASM_ROOT)"
[ -f "$RUNTIME_GUEST_RAW" ]   || skip "runtime-guest missing: $RUNTIME_GUEST_RAW"
[ -x "$WASMCM_TRANSPILE" ]    || skip "wasmcm-transpile missing: $WASMCM_TRANSPILE"

mkdir -p "$TARGET"

EMBEDDED="$TARGET/executorch-mobilenet-webgpu.embedded.wasm"
COMPONENT="$TARGET/executorch-mobilenet-webgpu.component.wasm"

echo "==> wasm-tools component embed --world $EMBED_WORLD" >&2
wasm-tools component embed \
    --world "$EMBED_WORLD" \
    "$PEER_WIT" \
    "$CORE_WASM" \
    -o "$EMBEDDED"

# No preview1 adapter — the core wasm is wasip2-shaped (peer's build
# uses wasm32-wasip2; our build.sh mirrors with TARGET_ARCH default of
# wasm32-wasip2). Its wasi:*@0.2.0 imports land directly on the
# component-model seam that wac plug + wasmcm-transpile downstream
# consume.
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

INTERMEDIATE="$TARGET/executorch-mobilenet-webgpu.pre-terminals.wasm"
ADOPT="$TARGET/executorch-mobilenet-webgpu.runtime.wasm"

# plan-v1 compose (tasks #1164 + #1171)
# shellcheck source=./lib/plan-compose.sh
. "$(dirname "$0")/lib/plan-compose.sh"
plan_compose_pair \
    --package cognition:executorch-mobilenet-webgpu-runtime@0.1.0 \
    --smoke "$COMPONENT" \
    --plug wasi-stack="$WASI_STACK" \
    --plug terminal-null="$TERMINAL_SHIM" \
    --output "$ADOPT"

echo "==> outer imports:" >&2
wasm-tools component wit "$ADOPT" | grep -E "^\s*import" >&2 || true

TRANSPILED="$TARGET/executorch-mobilenet-webgpu.runtime.transpiled.wasm"
echo "==> wasmcm-transpile" >&2
"$WASMCM_TRANSPILE" "$ADOPT" "$TRANSPILED" --runtime-guest "$RUNTIME_GUEST_RAW"

PUBLIC_RUNTIME="web/public/runtime"
mkdir -p "$PUBLIC_RUNTIME"
cp -f "$ADOPT" "$PUBLIC_RUNTIME/executorch-mobilenet-webgpu.runtime.wasm"
cp -f "$TRANSPILED" "$PUBLIC_RUNTIME/executorch-mobilenet-webgpu.runtime.transpiled.wasm"

echo "    published $PUBLIC_RUNTIME/executorch-mobilenet-webgpu.runtime.wasm ($(du -h "$PUBLIC_RUNTIME/executorch-mobilenet-webgpu.runtime.wasm" | cut -f1))" >&2
echo "    published $PUBLIC_RUNTIME/executorch-mobilenet-webgpu.runtime.transpiled.wasm ($(du -h "$PUBLIC_RUNTIME/executorch-mobilenet-webgpu.runtime.transpiled.wasm" | cut -f1))" >&2
echo "done." >&2
