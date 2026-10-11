#!/usr/bin/env bash
# Compose the wasi-nn-litert-mobilenet-smoke consumer with the
# wasi-nn-litert-component satisfier — the wasm-side artifact
# that `litert-native-host` loads, wired to attach the cognition-
# authored WebGPU delegate (Path E, downstream plugin) at
# session load.
#
# Contrast with `compose-wasi-nn-litert-cpu.sh`:
#   * -cpu leg    → the composed artifact is identical to this one.
#                   The delegate arm chosen at run time depends on
#                   `LITERT_DELEGATE=<arm>` env → the
#                   wasi-nn-litert-component satisfier's env
#                   override → the host-side runtime's
#                   `attach_delegate` match.
#   * webgpu leg  → same composed artifact, run with
#                   `LITERT_DELEGATE=webgpu` and with
#                   `litert-native-host` built such that its build
#                   of `litert-runtime-native` had
#                   `LITERT_WEBGPU_DELEGATE_LIB_DIR` set → the
#                   `litert_webgpu_linked` cfg turned on and the
#                   `Delegate::Webgpu` arm's extern decls resolve.
#
# In other words this compose does not need to know about the
# delegate at all — the delegate lives entirely on the host side
# of the `host:litert-runtime` boundary.  The archive is not linked
# into the wasm; the wasm carries no browser:webgpu import.  The
# only remaining imports are `host:litert-runtime` + `wasi:*`.
#
# The bench script (`bench-wasi-nn-litert-webgpu-plugin.sh`)
# handles the delegate-archive build + native-host build; this
# script only produces the composed wasm.

set -euo pipefail

# Migrated off cargo-component to `wit-bindgen` macro + `wasm-tools component new`.
# See [[cargo-component-migration-recipe]].
. "$(dirname "$0")/lib/componentize.sh"

cd "$(dirname "$0")/.."

TARGET=target/wasm32-wasip1/release

# ── 1. Build the smoke consumer wasm ─────────────────────────────────
echo "==> cargo component build (wasi-nn-litert-mobilenet-smoke)"
componentize_crate wasi-nn-litert-mobilenet-smoke
SMOKE="$TARGET/wasi_nn_litert_mobilenet_smoke.wasm"
if [ ! -f "$SMOKE" ]; then
    echo "error: smoke consumer wasm missing: $SMOKE" >&2
    exit 1
fi
echo "    smoke consumer: $SMOKE ($(du -h "$SMOKE" | cut -f1))"

# ── 2. Build the wasi-nn-litert-component satisfier ──────────────────
echo "==> cargo component build (wasi-nn-litert-component)"
componentize_crate wasi-nn-litert-component
SATISFIER="$TARGET/wasi_nn_litert_component.wasm"
if [ ! -f "$SATISFIER" ]; then
    echo "error: satisfier wasm missing: $SATISFIER" >&2
    exit 1
fi
echo "    satisfier: $SATISFIER ($(du -h "$SATISFIER" | cut -f1))"

# ── 3. wasmos-compose: smoke consumer ⇔ satisfier ──────────────────────────
COMPOSED="$TARGET/wasi-nn-litert-webgpu-plugin-composed.wasm"
# plan-v1 compose (task #1164 Category B)
# shellcheck source=./lib/plan-compose.sh
. "$(dirname "$0")/lib/plan-compose.sh"
plan_compose_pair \
    --package cognition:wasi-nn-litert-webgpu-plugin@0.1.0 \
    --smoke "$SMOKE" \
    --plug satisfier="$SATISFIER" \
    --output "$COMPOSED"
echo "    wrote $COMPOSED ($(du -h "$COMPOSED" | cut -f1))"

# ── 4. Validate + report remaining imports ───────────────────────────
echo "==> wasm-tools validate"
if ! wasm-tools validate "$COMPOSED" >/dev/null 2>&1; then
    echo "error: composed artifact fails wasm-tools validation" >&2
    wasm-tools validate "$COMPOSED"
    exit 1
fi

echo "==> composed artifact remaining imports:"
wasm-tools component wit "$COMPOSED" | grep -E "^  import" || true

UNEXPECTED=$(wasm-tools component wit "$COMPOSED" | grep -E "^  import" | \
             grep -v -E "wasi:|host:litert-runtime" || true)
if [ -n "$UNEXPECTED" ]; then
    echo "warning: unexpected imports remain (should only be wasi:* and host:litert-runtime):" >&2
    printf '%s\n' "$UNEXPECTED" >&2
fi

echo
echo "done. bench with:"
echo "  bash scripts/bench-wasi-nn-litert-webgpu-plugin.sh"
