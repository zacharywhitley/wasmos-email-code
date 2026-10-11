#!/usr/bin/env bash
# Compose the wasi-nn-litert-mobilenet-smoke consumer with the
# wasi-nn-litert-component satisfier AND the wasm-side static-linked
# litert-runtime-component built with the ML-Drift arm active —
# the 5.4b GPU leg of the litert-wasm→cognition fold (Phase 5.5c §7).
#
# Sibling of `compose-wasi-nn-litert-static-xnnpack.sh`; the ONLY
# runtime difference is that the litert-runtime-component here was
# built against a wasi-sdk tree produced with `--with-ml-drift`, and
# its build.rs emitted `cfg(litert_ml_drift_linked)`, which activates
# the `Delegate::MlDrift` arm in the Guest impl.  The composed
# artifact shape (imports/exports) is byte-identical to the XNNPACK
# variant EXCEPT for one additional import: `browser:webgpu/gpu@0.9.0`
# — the wasm-side runtime component's `litert-runtime-component-webgpu`
# world requires it because the ml-drift delegate targets a WebGPU
# device (see `crates/litert-runtime-component/wit/world.wit:43-46`).
#
# ── Env vars ────────────────────────────────────────────────────────
#
# LITERT_WASI_BUILD_DIR   passed through to litert-runtime-component's
#                         build.rs.  Default:
#                         $HOME/git/LiteRT/cmake_build_wasi_sdk.
#                         The wasi-sdk archives MUST be produced WITH
#                         --with-ml-drift for this leg:
#                           bash scripts/build-litert-wasi-sdk.sh --clean --with-ml-drift
#                         Without it, the resulting composed artifact
#                         silently falls back to the CPU reference
#                         kernels (delegate::ml-drift returns
#                         `unsupported` and load fails).

set -euo pipefail

# Migrated off cargo-component to `wit-bindgen` macro + `wasm-tools component new`.
# See [[cargo-component-migration-recipe]].
. "$(dirname "$0")/lib/componentize.sh"

cd "$(dirname "$0")/.."

LITERT_WASI_BUILD_DIR="${LITERT_WASI_BUILD_DIR:-$HOME/git/LiteRT/cmake_build_wasi_sdk}"

if [ ! -f "$LITERT_WASI_BUILD_DIR/libtensorflowlite_c.a" ]; then
    cat >&2 <<EOF

compose-wasi-nn-litert-static-ml-drift: wasi-sdk build artifacts missing at
$LITERT_WASI_BUILD_DIR/libtensorflowlite_c.a.
Produce them first (WITH --with-ml-drift):
    bash scripts/build-litert-wasi-sdk.sh --clean --with-ml-drift

EOF
    exit 2
fi

# LiteRT's ml-drift delegate ships as `libmldrift.a` (or similar; if
# upstream renames the archive, patch this check).  Presence signals
# the `--with-ml-drift` build actually ran.
ML_DRIFT_ARCHIVE=""
for candidate in \
    "$LITERT_WASI_BUILD_DIR/_deps/mldrift-build/libmldrift.a" \
    "$LITERT_WASI_BUILD_DIR/_deps/ml_drift-build/libml_drift.a" \
    "$LITERT_WASI_BUILD_DIR/libmldrift.a"; do
    if [ -f "$candidate" ]; then
        ML_DRIFT_ARCHIVE="$candidate"
        break
    fi
done
if [ -z "$ML_DRIFT_ARCHIVE" ]; then
    cat >&2 <<EOF

compose-wasi-nn-litert-static-ml-drift: ml-drift static archive not found
under $LITERT_WASI_BUILD_DIR — the wasi-sdk build was produced WITHOUT
--with-ml-drift, or LiteRT upstream has renamed the archive.  Rebuild:
    bash scripts/build-litert-wasi-sdk.sh --clean --with-ml-drift

EOF
    exit 2
fi
echo "    ml-drift archive: $ML_DRIFT_ARCHIVE"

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

# ── 3. Build the wasm-side litert-runtime-component (ml-drift arm) ───
#
# Same pattern as the XNNPACK compose: build.rs emits
# `cfg(litert_ml_drift_linked)` when it detects the archive under
# $LITERT_WASI_BUILD_DIR.  Rebuild forced so cargo-component notices
# the presence of libmldrift.a and re-emits the cfg — build.rs runs
# `rerun-if-env-changed=LITERT_WASI_BUILD_DIR` but not
# `rerun-if-changed=path/to/libmldrift.a`, so a stale target cache
# from a base build won't pick up a fresh --with-ml-drift rebuild
# without an explicit env-var touch.
#
# The runtime component is built against the `litert-runtime-component-webgpu`
# world (not the plain `litert-runtime-component`) — the world with
# the `browser:webgpu/gpu@0.9.0` import.  Cargo-component picks the
# world based on the crate's `[package.metadata.component.target]`
# entry; ensure the crate declares both worlds and this leg selects
# the webgpu one.
echo "==> cargo component build (litert-runtime-component, ml-drift arm)"
LITERT_WASI_BUILD_DIR="$LITERT_WASI_BUILD_DIR" \
    componentize_crate litert-runtime-component

RUNTIME="$TARGET/litert_runtime_component.wasm"
if [ ! -f "$RUNTIME" ]; then
    echo "error: litert-runtime-component wasm missing: $RUNTIME" >&2
    exit 1
fi
echo "    runtime: $RUNTIME ($(du -h "$RUNTIME" | cut -f1))"

# ── 4a. wasmos-compose: satisfier ⇔ runtime → step1 ────────────────────────
STEP1="$TARGET/wasi-nn-litert-static-ml-drift-step1.wasm"
# plan-v1 (task #1164 Category B)
# shellcheck source=./lib/plan-compose.sh
. "$(dirname "$0")/lib/plan-compose.sh"
plan_compose_pair \
    --package "cognition:wasi-nn-litert-static-ml-drift-step1@0.1.0" \
    --smoke "$SATISFIER" \
    --plug runtime="$RUNTIME" \
    --output "$STEP1"

# Sanity-check: step1 must have no host:litert-runtime import.
if wasm-tools component wit "$STEP1" | grep -qE '^\s*import host:litert-runtime'; then
    echo "error: step1 still imports host:litert-runtime — plan-v1 did not fuse" >&2
    wasm-tools component wit "$STEP1" | grep '^  import'
    exit 1
fi

# ── 4b. wasmos-compose: smoke ⇔ step1 → composed ───────────────────────────
COMPOSED="$TARGET/wasi-nn-litert-static-ml-drift-composed.wasm"
plan_compose_pair \
    --package "cognition:wasi-nn-litert-static-ml-drift@0.1.0" \
    --smoke "$SMOKE" \
    --plug provider="$STEP1" \
    --output "$COMPOSED"
echo "    wrote $COMPOSED ($(du -h "$COMPOSED" | cut -f1))"

# ── 5. Validate the composed artifact ────────────────────────────────
echo "==> wasm-tools validate"
if ! wasm-tools validate "$COMPOSED" >/dev/null 2>&1; then
    echo "error: composed artifact fails wasm-tools validation" >&2
    wasm-tools validate "$COMPOSED"
    exit 1
fi

# ── 6. Verify remaining imports (wasi:* + browser:webgpu only) ───────
#
# Unlike the CPU/XNNPACK legs, ml-drift IS EXPECTED to leave
# `import browser:webgpu/gpu@0.9.0` as an unresolved external —
# it's the GPU seam the runtime device satisfies (native lane:
# wasmtime + wgpu-native + browser-webgpu-host; browser lane:
# JS-side satisfier registered against wasmos-browser).
echo "==> composed artifact remaining imports:"
wasm-tools component wit "$COMPOSED" | grep -E "^  import" || true

UNEXPECTED=$(wasm-tools component wit "$COMPOSED" | grep -E "^  import" | \
             grep -v -E "wasi:|browser:webgpu" || true)
if [ -n "$UNEXPECTED" ]; then
    echo "error: unexpected imports remain (should only be wasi:* + browser:webgpu):" >&2
    printf '%s\n' "$UNEXPECTED" >&2
    exit 1
fi

echo
echo "done. bench with:"
echo "  bash scripts/bench-wasi-nn-litert-static-ml-drift.sh"
echo
echo "or invoke directly with wasmtime (requires a browser:webgpu"
echo "satisfier — e.g. the browser-webgpu-host wasmtime linker):"
echo "  wasmtime run --env LITERT_DELEGATE=ml-drift \\"
echo "    --dir \$HOME/git/cognition-models/mobilenet-v2-litert::/models \\"
echo "    $COMPOSED \\"
echo "    /models/mobilenet_v2_1.0_224.tflite \\"
echo "    /models/mobilenet_v2_1.0_224_sample.bin \\"
echo "    gpu"
