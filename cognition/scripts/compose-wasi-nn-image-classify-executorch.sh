#!/usr/bin/env bash
# Compose the wasi-nn-image-classify-smoke consumer with the
# ExecuTorch-backed wasi:nn satisfier.
#
# Sibling of scripts/compose-wasi-nn-image-classify-litert.sh and
# scripts/compose-wasi-nn-image-classify-ort.sh. The smoke consumer
# is the SAME crate — runtime-agnostic; imports wasi:nn/* +
# wasmos:image/*.
#
# The classify contract:
#
#   tester.classify(image-path, model-path) -> result<smoke-result>
#
# Reads image bytes -> wasmos:image decode -> resize 224x224 lanczos
# -> ImageNet normalize -> NCHW -> wasi:nn compute -> argmax.
#
# ── Compose shape ─────────────────────────────────────────────────
#
# * SMOKE:     crates/wasi-nn-image-classify-smoke        (cdylib)
#   imports:   wasi:nn/*, wasmos:image/*, wasi:cli/*
#   exports:   tegmentum:wasi-nn-image-classify-smoke/tester,
#              wasi:cli/run@0.2.3
#
# * SATISFIER: crates/wasi-nn-executorch-component        (cdylib)
#   imports:   host:executorch-runtime/runtime@0.1.0, wasi:cli/*
#   exports:   wasi:nn/*
#
# * COMPOSED (wasmos-compose):
#   imports:   host:executorch-runtime/runtime@0.1.0, wasi:cli/*,
#              wasmos:image/*
#   exports:   tester, wasi:cli/run@0.2.3
#
# Unlike the LiteRT lane, no wasm-side runtime component is plugged
# in at compose time. host:executorch-runtime stays open and is
# satisfied natively by `crates/wasi-nn-native-host/` — a
# wasmtime binary that calls
# `executorch-runtime-native::add_executorch_runtime_to_linker`.
#
# For the browser lane, an ExecuTorch-wasm runtime component would
# need to land upstream (analogous to onnxruntime-wasm for ORT) and
# a `compose-runtime.sh --provider=wasi-nn-executorch-webgpu` case
# would fuse it. That's a follow-on beyond v0.1.
#
# ── Runtime lane dispatch ─────────────────────────────────────────
#
# v0.1 ships native-only. Browser lane blocks on the upstream
# ExecuTorch-wasm runtime component landing (see M17-style plan for
# ORT lane for the shape).

set -euo pipefail

# Migrated off cargo-component to `wit-bindgen` macro + `wasm-tools component new`.
# See [[cargo-component-migration-recipe]].
. "$(dirname "$0")/lib/componentize.sh"

cd "$(dirname "$0")/.."

TARGET=target/wasm32-wasip1/release

# ── 1. Build the image-classify smoke consumer ───────────────────────
echo "==> cargo component build (wasi-nn-image-classify-smoke)"
componentize_crate wasi-nn-image-classify-smoke
SMOKE="$TARGET/wasi_nn_image_classify_smoke.wasm"
if [ ! -f "$SMOKE" ]; then
    echo "error: smoke consumer wasm missing: $SMOKE" >&2
    exit 1
fi
echo "    smoke consumer: $SMOKE ($(du -h "$SMOKE" | cut -f1))"

# ── 2. Build the wasi-nn-executorch-component satisfier ──────────────
echo "==> cargo component build (wasi-nn-executorch-component)"
componentize_crate wasi-nn-executorch-component
SATISFIER="$TARGET/wasi_nn_executorch_component.wasm"
if [ ! -f "$SATISFIER" ]; then
    echo "error: satisfier wasm missing: $SATISFIER" >&2
    exit 1
fi
echo "    satisfier: $SATISFIER ($(du -h "$SATISFIER" | cut -f1))"

# plan-v1 compose (task #1164 Category B) — smoke + ExecuTorch
# satisfier + cognition-model-component in one submit-plan.
COMPOSED="$TARGET/wasi-nn-image-classify-executorch-composed.wasm"
MODEL_COMPONENT="$HOME/git/xet-wasm/target/wasm32-wasip1/release/cognition_model_component.wasm"
# shellcheck source=./lib/plan-compose.sh
. "$(dirname "$0")/lib/plan-compose.sh"
if [ -f "$MODEL_COMPONENT" ]; then
    plan_compose_pair \
        --package cognition:wasi-nn-image-classify-executorch@0.1.0 \
        --smoke "$SMOKE" \
        --plug satisfier="$SATISFIER" \
        --plug model-store="$MODEL_COMPONENT" \
        --output "$COMPOSED"
else
    echo "!! NOTE: cognition-model-component not built at $MODEL_COMPONENT" >&2
    echo "   → composed .wasm will fail 'store@0.1.0 resource implementation is missing' at load." >&2
    plan_compose_pair \
        --package cognition:wasi-nn-image-classify-executorch@0.1.0 \
        --smoke "$SMOKE" \
        --plug satisfier="$SATISFIER" \
        --output "$COMPOSED"
fi
echo "    wrote $COMPOSED ($(du -h "$COMPOSED" | cut -f1))"

# ── 4. Validate the composed artifact ────────────────────────────────
echo "==> wasm-tools validate"
if ! wasm-tools validate "$COMPOSED" >/dev/null 2>&1; then
    echo "error: composed artifact fails wasm-tools validation" >&2
    wasm-tools validate "$COMPOSED"
    exit 1
fi

# ── 5. Verify remaining imports ──────────────────────────────────────
#
# Expected open imports:
#   - wasi:* — satisfied by wasmtime (native lane) via
#     wasmtime-wasi::p2::add_to_linker_sync
#   - host:executorch-runtime — satisfied by
#     executorch-runtime-native::add_executorch_runtime_to_linker
#     (in crates/wasi-nn-native-host/, planned v0.2)
#   - wasmos:image/* — no native satisfier ships in v0.1; a Rust
#     libvips-FFI satisfier lands as a follow-on
echo "==> composed artifact remaining imports:"
wasm-tools component wit "$COMPOSED" | grep -E "^  import" || true

UNEXPECTED=$(wasm-tools component wit "$COMPOSED" | grep -E "^  import" | grep -v -E "wasi:|host:executorch-runtime|wasmos:image|tegmentum:cognition-model-store" || true)
if [ -n "$UNEXPECTED" ]; then
    echo "error: unexpected imports remain (should only be wasi:* + host:executorch-runtime + wasmos:image):" >&2
    printf '%s\n' "$UNEXPECTED" >&2
    exit 1
fi

echo
echo "done. next: extend crates/wasi-nn-native-host/ to also"
echo "satisfy wasmos:image (via libvips FFI) then invoke as:"
echo "  target/release/wasi-nn-native-host \\"
echo "    --dir \"\$HOME/git/cognition-models/mobilenet-v2-executorch:/models\" \\"
echo "    $COMPOSED \\"
echo "    /models/cat.jpg \\"
echo "    /models/mobilenet_v2.pte"
