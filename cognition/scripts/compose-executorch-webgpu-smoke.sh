#!/usr/bin/env bash
# Item 2.1 (executorch-browser-deployment-fanout-2026-08-14.md) — compose
# the pre-built ExecuTorch WebGPU smoke component through the wasmos
# adopt pipeline so it can be loaded by a real browser tab.
#
# Input: peer's smoke.component.wasm at
#   $EXECUTORCH_WASM_ROOT/examples/smoke-wasi-sdk-webgpu/build/
# built by ~/git/executorch-wasm/examples/smoke-wasi-sdk-webgpu/run-smoke-webgpu.sh
# (see that script's header for the compile recipe). This script does NOT
# rebuild the smoke — it only stitches the pre-built component into the
# wasmos adopt lane.
#
# Compose shape (parallel to compose-wasi-nn-ort-smoke.sh, minus the
# provider-crate build — ExecuTorch's WebGPU delegate + wasi-dawn-shim
# live INSIDE the smoke.component.wasm already, so there's no separate
# host:executorch-runtime satisfier plug):
#
#   smoke.component.wasm
#     (imports wasi:*@0.2.0 + browser:webgpu@0.8.0;
#      exports wasi:cli/run@0.2.0#run — reads .pte from preopen,
#      writes SMOKE OK/FAIL line via wasi:cli/stdout)
#     ⇕  wasmos-compose — wasi-rs shim stack (wasi:*@0.2.3 → wasi:*@0.2.0
#                                        via semver-satisfy, same
#                                        mechanism the ORT lane relies
#                                        on for @0.2.3 → @0.2.6)
#     ⇕  wasmos-compose — terminal-null-shim (satisfies wasi:cli/terminal-*
#                                        the shim stack doesn't cover)
#     ⇕  wasmcm-transpile against RUNTIME_GUEST_RAW
#     ⇕
#   smoke-executorch.runtime.wasm + .transpiled.wasm → web/public/runtime/
#
# Remaining outer imports the JS harness satisfies:
#   * wasip2:host/primitives@0.1.0  (leaf-op boundary; JS wires
#                                    fs/stdout/args via speech.js's
#                                    makePrimitivesRouter)
#   * browser:webgpu/{gpu,types}@0.8.0  (JS wires the 26-slot
#                                        ExecuTorch variant — see
#                                        WEBGPU_NAMES_EXECUTORCH in
#                                        web/src/runtime/speech.js)
#
# Success criterion for the composed artifact: `wasm-tools component
# wit` shows exactly the three outer imports above and the single
# wasi:cli/run@0.2.0 export.

set -euo pipefail

# Migrated off cargo-component to `wit-bindgen` macro + `wasm-tools component new`.
# See [[cargo-component-migration-recipe]].
. "$(dirname "$0")/lib/componentize.sh"

cd "$(dirname "$0")/.."

TARGET=target/wasm32-wasip1/release
EXECUTORCH_WASM_ROOT="${EXECUTORCH_WASM_ROOT:-$HOME/git/executorch-wasm}"
SMOKE_COMPONENT="$EXECUTORCH_WASM_ROOT/examples/smoke-wasi-sdk-webgpu/build/smoke.component.wasm"
SMOKE_PTE="$EXECUTORCH_WASM_ROOT/examples/smoke-wasi-sdk-webgpu/webgpu_smoke.pte"

WASM_CM_ROOT="${WASM_CM_ROOT:-$HOME/git/wasm-cm}"
WASMCM_TRANSPILE="${WASMCM_TRANSPILE:-$WASM_CM_ROOT/target/release/wasmcm-transpile}"
# Default to the deployed runtime-guest (SHA-pinned) — the same discipline
# compose-runtime.sh follows so the transpiled artifact and the runtime the
# browser loads share the same wasm-cm SHA.
DEPLOYED_RUNTIME_GUEST="web/public/runtime/wasmcm_runtime_guest.wasm"
RUNTIME_GUEST_RAW="${RUNTIME_GUEST_RAW:-$DEPLOYED_RUNTIME_GUEST}"

for f in "$SMOKE_COMPONENT" "$SMOKE_PTE" "$WASMCM_TRANSPILE" "$RUNTIME_GUEST_RAW"; do
    if [ ! -f "$f" ]; then
        echo "error: input missing: $f" >&2
        if [ "$f" = "$SMOKE_COMPONENT" ]; then
            echo "       Build the ExecuTorch WebGPU smoke first:" >&2
            echo "         (cd $EXECUTORCH_WASM_ROOT/examples/smoke-wasi-sdk-webgpu && bash run-smoke-webgpu.sh)" >&2
        elif [ "$f" = "$SMOKE_PTE" ]; then
            echo "       Regenerate via:" >&2
            echo "         (cd $EXECUTORCH_WASM_ROOT/examples/smoke-wasi-sdk-webgpu && python3 export_webgpu_model.py)" >&2
        fi
        exit 1
    fi
done

# The wasi-rs shim stack + terminal-null-shim are cognition-side. Reuse
# them if already built by a prior compose-runtime.sh run; otherwise build.
WASI_STACK="$TARGET/wasi_stack.wasm"
TERMINAL_SHIM="$TARGET/terminal_null_shim.wasm"
if [ ! -f "$WASI_STACK" ]; then
    echo "==> wasi_stack.wasm missing — running compose-runtime.sh once to produce it"
    echo "    (any provider variant is fine; the wasi_stack.wasm is the same)"
    bash scripts/compose-runtime.sh || {
        echo "error: compose-runtime.sh failed — cannot produce $WASI_STACK" >&2
        exit 1
    }
fi
# Rebuild if missing OR if the on-disk file is a bare core module rather
# than a component (an earlier plain `cargo build` in another flow can
# leave the wrong artifact at this path — silent no-op fan-out downstream
# then leaves the outer world imports unsatisfied at instantiate time).
if [ ! -f "$TERMINAL_SHIM" ] || ! wasm-tools print "$TERMINAL_SHIM" 2>/dev/null | head -1 | grep -q "^(component"; then
    echo "==> cargo component build (terminal-null-shim)"
    componentize_crate terminal-null-shim
fi
for f in "$WASI_STACK" "$TERMINAL_SHIM"; do
    if [ ! -f "$f" ]; then
        echo "error: input missing after build: $f" >&2
        exit 1
    fi
done

echo "==> input:"
echo "    smoke.component.wasm : $SMOKE_COMPONENT ($(du -h "$SMOKE_COMPONENT" | cut -f1))"
echo "    webgpu_smoke.pte     : $SMOKE_PTE ($(du -h "$SMOKE_PTE" | cut -f1))"
echo "    wasi_stack.wasm      : $WASI_STACK ($(du -h "$WASI_STACK" | cut -f1))"
echo "    terminal_null_shim   : $TERMINAL_SHIM ($(du -h "$TERMINAL_SHIM" | cut -f1))"

ADOPT="$TARGET/smoke-executorch.runtime.wasm"
TRANSPILED="$TARGET/smoke-executorch.adopt.transpiled.wasm"

# plan-v1 compose (tasks #1164 + #1171) — replaces the sequential
# wac plug chain (smoke + wasi-rs, then + terminal-null-shim).
# shellcheck source=./lib/plan-compose.sh
. "$(dirname "$0")/lib/plan-compose.sh"
plan_compose_pair \
    --package cognition:smoke-executorch-webgpu@0.1.0 \
    --smoke "$SMOKE_COMPONENT" \
    --plug wasi-stack="$WASI_STACK" \
    --plug terminal-null="$TERMINAL_SHIM" \
    --output "$ADOPT"
echo "    wrote $ADOPT ($(du -h "$ADOPT" | cut -f1))"

echo
echo "==> composed artifact remaining imports:"
wasm-tools component wit "$ADOPT" | grep -E "^  (import|export)" || true

# Sanity: after both plugs, only browser:webgpu/* + wasip2:host/primitives
# should remain (the JS-side satisfier surface). Any lingering wasi:*
# import means the shim stack didn't cover it under semver-satisfy.
UNEXPECTED=$(wasm-tools component wit "$ADOPT" | grep -E "^  import wasi:" || true)
if [ -n "$UNEXPECTED" ]; then
    echo "warning: wasi:* imports remain — shim + terminal-null-shim should have covered these:" >&2
    printf '%s\n' "$UNEXPECTED" >&2
fi

echo
echo "==> wasmcm-transpile"
"$WASMCM_TRANSPILE" \
    "$ADOPT" \
    "$TRANSPILED" \
    --runtime-guest "$RUNTIME_GUEST_RAW"
echo "    wrote $TRANSPILED ($(du -h "$TRANSPILED" | cut -f1))"

# Publish to web/public/runtime/. Also stage the .pte fixture at
# web/public/executorch/webgpu_smoke.pte so the browser test page can
# fetch it into a virtual fs preopen.
PUBLIC_RUNTIME="web/public/runtime"
PUBLIC_EXEC="web/public/executorch"
mkdir -p "$PUBLIC_RUNTIME" "$PUBLIC_EXEC"
cp -f "$ADOPT" "$PUBLIC_RUNTIME/$(basename "$ADOPT")"
cp -f "$TRANSPILED" "$PUBLIC_RUNTIME/$(basename "$TRANSPILED")"
cp -f "$SMOKE_PTE" "$PUBLIC_EXEC/webgpu_smoke.pte"
echo "    published $PUBLIC_RUNTIME/$(basename "$ADOPT") ($(du -h "$PUBLIC_RUNTIME/$(basename "$ADOPT")" | cut -f1))"
echo "    published $PUBLIC_RUNTIME/$(basename "$TRANSPILED") ($(du -h "$PUBLIC_RUNTIME/$(basename "$TRANSPILED")" | cut -f1))"
echo "    published $PUBLIC_EXEC/webgpu_smoke.pte ($(du -h "$PUBLIC_EXEC/webgpu_smoke.pte" | cut -f1))"

echo
echo "done."
echo "    Load web/test/executorch-adopt-webgpu.html in Chrome (or Safari with"
echo "    WebGPU enabled) after \`(cd web && npm run dev)\` to run the smoke."
