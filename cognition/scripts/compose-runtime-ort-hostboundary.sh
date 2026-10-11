#!/usr/bin/env bash
# Option E Phase 2ℓ.1 — compose the wasi-nn-ort-mobilenet-smoke CONSUMER
# onto the wasi-nn-ort-component SATISFIER *without* plugging the
# upstream ORT-wasm producer on top. Result: an adopt artifact whose
# outer boundary is `host:onnx-runtime/runtime@0.1.0` +
# `wasip2:host/primitives@0.1.0`, matching Phase 2j.2's
# `runtime/wasi-node-onnx.mjs` binding shape.
#
# Why this shape:
#
#   The default `scripts/compose-runtime.sh --provider=wasi-nn-ort-webgpu`
#   recipe wac-plugs the upstream ORT-wasm producer
#   (`~/git/onnxruntime-wasm/build-wasi-sdk/link/onnxruntime-wasi.component.wasm`)
#   onto the satisfier, closing the host:onnx-runtime seam INSIDE the
#   wasm world. That path runs ORT compiled to wasm on WebGPU compute
#   shaders — and trips the Gap D p1-adapter `unreachable` trap
#   documented in
#   docs/wasmcm-interpreter-replacement-option-e-deployment-phase3.md.
#
#   Phase 2ℓ takes the alternative composition Phase 2k §7 sketched:
#   leave the host:onnx-runtime import OPEN at the adopt boundary and
#   satisfy it JS-side via `web/src/runtime/onnx-runtime-host.js`, which
#   wraps `onnxruntime-node` (Node) using the wit-js-bindgen Phase 2j.2
#   provider pattern. Under `--async-imports=host:onnx-runtime/...`,
#   the transpile emitter installs the JSPI wrap the sync-typed
#   `session::run` requires when its JS impl returns a Promise.
#
#   This bypasses Gap D entirely — the p1-adapter `unreachable` trap
#   sat inside the ORT-wasm producer's fd/State initialisation path;
#   this composition never instantiates that module.
#
# Compose shape:
#
#   wasi-nn-ort-mobilenet-smoke.wasm  (imports wasi:nn/*, exports tester + wasi:cli/run)
#     ⇕ wasmos-compose — wasi:nn/* crossed
#   wasi_nn_ort_component.wasm  (M17.4-6 satisfier: exports wasi:nn/*,
#                                imports host:onnx-runtime/runtime@0.1.0)
#     ⇕ wasmos-compose — wasi-rs shim stack (wasi:cli/*, wasi:io/*, wasi:clocks/*,
#                                      wasi:filesystem/*, wasi:random/*)
#     ⇕ wasmos-compose — terminal-null-shim (wasi:cli/terminal-*)
#   ─────────────────────────────────────
#   wasi-nn-ort-smoke.runtime.hostboundary.wasm
#     outer imports: host:onnx-runtime/runtime@0.1.0 + wasip2:host/primitives@0.1.0
#     outer exports: tegmentum:wasi-nn-ort-mobilenet-smoke/tester + wasi:cli/run@0.2.3
#
# ## Usage
#
#   bash scripts/compose-runtime-ort-hostboundary.sh
#
# ## Prerequisites (auto-built if missing)
#
#   * target/wasm32-wasip1/release/wasi_nn_ort_mobilenet_smoke.wasm
#     (via `cargo component build --release -p wasi-nn-ort-mobilenet-smoke`)
#   * target/wasm32-wasip1/release/wasi_nn_ort_component.wasm
#     (via `cargo component build --release -p wasi-nn-ort-component`)
#   * target/wasm32-wasip1/release/wasi_stack.wasm
#     (via `bash scripts/compose-runtime.sh --provider=wasi-nn-ort-webgpu`
#     once — the script builds wasi_stack.wasm as a side effect)
#   * target/wasm32-wasip1/release/terminal_null_shim.wasm
#     (via `cargo component build --release -p terminal-null-shim`)

set -euo pipefail

# Migrated off cargo-component to `wit-bindgen` macro + `wasm-tools component new`.
# See [[cargo-component-migration-recipe]].
. "$(dirname "$0")/lib/componentize.sh"

cd "$(dirname "$0")/.."

TARGET=target/wasm32-wasip1/release
PUBLIC_RUNTIME="web/public/runtime"

SMOKE="$TARGET/wasi_nn_ort_mobilenet_smoke.wasm"
SATISFIER="$TARGET/wasi_nn_ort_component.wasm"
WASI_STACK="$TARGET/wasi_stack.wasm"
TERMINAL_SHIM="$TARGET/terminal_null_shim.wasm"

INTERMEDIATE1="$TARGET/wasi-nn-ort-smoke.hostboundary.step1.wasm"
INTERMEDIATE2="$TARGET/wasi-nn-ort-smoke.hostboundary.step2.wasm"
ADOPT="$TARGET/wasi-nn-ort-smoke.runtime.hostboundary.wasm"

# ── 1. Ensure smoke consumer + satisfier are built ────────────────────
if [ ! -f "$SMOKE" ]; then
    echo "==> cargo component build (wasi-nn-ort-mobilenet-smoke)"
    componentize_crate wasi-nn-ort-mobilenet-smoke
fi
if [ ! -f "$SATISFIER" ]; then
    echo "==> cargo component build (wasi-nn-ort-component)"
    componentize_crate wasi-nn-ort-component
fi
if [ ! -f "$TERMINAL_SHIM" ]; then
    echo "==> cargo component build (terminal-null-shim)"
    componentize_crate terminal-null-shim
fi

for f in "$SMOKE" "$SATISFIER" "$TERMINAL_SHIM"; do
    if [ ! -f "$f" ]; then
        echo "error: expected artifact missing after build: $f" >&2
        exit 1
    fi
done

if [ ! -f "$WASI_STACK" ]; then
    echo "error: $WASI_STACK missing." >&2
    echo "       Run scripts/compose-runtime.sh --provider=wasi-nn-ort-webgpu once first" >&2
    echo "       (any provider variant is fine; the wasi_stack.wasm is the same)." >&2
    exit 1
fi

echo "    smoke consumer:   $SMOKE ($(du -h "$SMOKE" | cut -f1))"
echo "    ORT satisfier:    $SATISFIER ($(du -h "$SATISFIER" | cut -f1))"
echo "    wasi shim stack:  $WASI_STACK ($(du -h "$WASI_STACK" | cut -f1))"
echo "    terminal-null:    $TERMINAL_SHIM ($(du -h "$TERMINAL_SHIM" | cut -f1))"

# plan-v1 compose (tasks #1164 + #1171 + #1172). Fuses smoke +
# wasi-nn-ort satisfier + wasi-rs shim + terminal-null-shim into
# the adopt artifact in one submit-plan (was three wac plug
# steps). host:onnx-runtime lifts to the outer world here —
# this is the HOST-boundary variant that intentionally does
# not pull in the ORT-wasm producer.
# shellcheck source=./lib/plan-compose.sh
. "$(dirname "$0")/lib/plan-compose.sh"
plan_compose_pair \
    --package cognition:wasi-nn-ort-hostboundary@0.1.0 \
    --smoke "$SMOKE" \
    --plug satisfier="$SATISFIER" \
    --plug wasi-stack="$WASI_STACK" \
    --plug terminal-null="$TERMINAL_SHIM" \
    --output "$ADOPT"
echo "    wrote $ADOPT ($(du -h "$ADOPT" | cut -f1))"

# ── 5. Verify outer boundary ─────────────────────────────────────────
echo
echo "==> outer boundary check"
echo "    expect imports: host:onnx-runtime/runtime@0.1.0 + wasip2:host/primitives@0.1.0"
echo "    expect exports: tegmentum:wasi-nn-ort-mobilenet-smoke/tester + wasi:cli/run@0.2.3"
echo
wasm-tools component wit "$ADOPT" | grep -E "^  (import|export)"

IMPORTS_UNEXPECTED=$(wasm-tools component wit "$ADOPT" \
    | grep -E "^  import" \
    | grep -vE "host:onnx-runtime/runtime@0\.1\.0|wasip2:host/primitives@0\.1\.0" \
    || true)
if [ -n "$IMPORTS_UNEXPECTED" ]; then
    echo >&2
    echo "error: unexpected imports remain on the outer boundary:" >&2
    printf '%s\n' "$IMPORTS_UNEXPECTED" >&2
    echo >&2
    echo "       Phase 2ℓ expects EXACTLY host:onnx-runtime + wasip2:host/primitives." >&2
    echo "       Anything else means the shim stack missed something or the" >&2
    echo "       satisfier's world drifted. Check with:" >&2
    echo "         wasm-tools component wit $ADOPT | grep -E '^  (import|export)'" >&2
    exit 1
fi

# Guard: MUST NOT accidentally re-import browser:webgpu (would mean the
# satisfier variant got swapped for one that plugs the ORT-wasm producer).
if wasm-tools component wit "$ADOPT" | grep -q "browser:webgpu"; then
    echo >&2
    echo "error: browser:webgpu reference detected on outer boundary." >&2
    echo "       Phase 2ℓ's whole point is to route AROUND the WebGPU-mediated" >&2
    echo "       ORT-wasm producer path. Something in the composition graph is wrong." >&2
    exit 1
fi

# ── 6. Publish under web/public/runtime/ ───────────────────────────────
mkdir -p "$PUBLIC_RUNTIME"
ADOPT_BASENAME="$(basename "$ADOPT")"
cp -f "$ADOPT" "$PUBLIC_RUNTIME/$ADOPT_BASENAME"
echo
echo "    published $PUBLIC_RUNTIME/$ADOPT_BASENAME ($(du -h "$PUBLIC_RUNTIME/$ADOPT_BASENAME" | cut -f1))"

echo
echo "done."
