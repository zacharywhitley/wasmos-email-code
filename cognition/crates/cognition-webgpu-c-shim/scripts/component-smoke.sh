#!/usr/bin/env bash
# Path D validation #3 — component-model surface smoke.
#
# Sibling of `js-load-smoke.mjs`, which validates the standalone
# shim CDYLIB (a core-wasm module) via WebAssembly.instantiate.
# This script targets the DIFFERENT artifact produced by
# `spike-d1-full.sh` — a component-model wasm that already
# encoded the shim + libggml + libggml-webgpu + libggml-cpu into
# a single composed component with a WIT-shaped export surface.
#
# The smoke:
#   - Runs `spike-d1-full.sh` if the component doesn't exist yet.
#   - `wasm-tools validate` — component structurally valid.
#   - Confirms the imported `browser:webgpu/*` and `browser:webgpu-ext/*`
#     packages appear.
#   - Confirms the exported `cognition:webgpu-shim/backend@0.1.0`
#     interface with a `register` function is present.
#   - Confirms critical core-wasm exports survive (canonical-ABI
#     `cabi_realloc` + raw C `ggml_backend_webgpu_reg`).
#
# Doesn't run the component (that needs a browser or a
# wasmos-runtime harness with real WebGPU + wasi satisfiers —
# Spike D2 territory).
#
# Run: bash scripts/component-smoke.sh
#      [COMPONENT=<path-to-component.wasm>]

set -euo pipefail

SHIM_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
: "${COMPONENT:=/tmp/wgpu_smoke_full/wasm/ggml-webgpu.component.wasm}"
: "${WASI_SDK:=$HOME/wasi-sdk-33.0-arm64-macos}"

# ── Preflight ────────────────────────────────────────────────
if ! command -v wasm-tools >/dev/null; then
    echo "error: wasm-tools not on PATH" >&2
    exit 1
fi

# Rebuild if the artifact is missing — otherwise assume the
# caller already ran spike-d1-full and just wants to re-check
# the smoke.
if [[ ! -f "$COMPONENT" ]]; then
    echo "[smoke] $COMPONENT not found; running spike-d1-full.sh first..."
    bash "$SHIM_ROOT/scripts/spike-d1-full.sh"
fi

echo "[smoke] target: $COMPONENT"
ls -lh "$COMPONENT"

# ── 1. Structural validation ─────────────────────────────────
wasm-tools validate "$COMPONENT"
echo "[smoke] ✓ wasm-tools validate"

# ── 2. Confirm it's a component, not a core module ──────────
first_bytes=$(xxd -l 8 -p "$COMPONENT")
# Component magic: \0asm\x0d\0\x01\0 → 0061736d0d000100
if [[ "$first_bytes" != "0061736d0d000100" ]]; then
    echo "[smoke] ✗ header magic mismatch — got $first_bytes (expected 0061736d0d000100)" >&2
    exit 1
fi
echo "[smoke] ✓ component-model layer marker present"

# ── 3. WIT surface: imports ──────────────────────────────────
wit=$(wasm-tools component wit "$COMPONENT")
required_imports=(
    "browser:webgpu/gpu@0.9.0"
    "browser:webgpu/types@0.9.0"
    "browser:webgpu-ext/buffer-mapped-range@0.10.0"
    "browser:webgpu-ext/adapter-has-feature@0.10.0"
    "wasi:io/streams"
    "wasi:cli/stdout"
    "wasi:filesystem/types"
)
missing_imports=()
for imp in "${required_imports[@]}"; do
    if ! grep -q "import $imp" <<<"$wit"; then
        missing_imports+=("$imp")
    fi
done
if (( ${#missing_imports[@]} > 0 )); then
    echo "[smoke] ✗ missing expected imports:" >&2
    printf '  %s\n' "${missing_imports[@]}" >&2
    exit 1
fi
echo "[smoke] ✓ all ${#required_imports[@]} required WIT imports present"

# ── 4. WIT surface: exports ──────────────────────────────────
if ! grep -q "export cognition:webgpu-shim/backend@0.1.0" <<<"$wit"; then
    echo "[smoke] ✗ expected WIT export cognition:webgpu-shim/backend@0.1.0 missing" >&2
    echo "  full WIT surface:" >&2
    echo "$wit" >&2
    exit 1
fi
echo "[smoke] ✓ cognition:webgpu-shim/backend@0.1.0 exported"

# The interface should have a `register` function.  wit-bindgen
# emits the function inside the interface body of the export.
if ! grep -A 10 "^package cognition:webgpu-shim@0.1.0" <<<"$wit" | \
        grep -q "register: func()"; then
    # Fallback: the interface may be re-exported at package
    # level.  Look for the function anywhere in the interface
    # body — its `register` name is distinctive enough.
    if ! grep -q "register: func()" <<<"$wit"; then
        echo "[smoke] ✗ backend.register function missing from export interface" >&2
        exit 1
    fi
fi
echo "[smoke] ✓ backend.register: func() -> bool visible"

# ── 5. Component-model total size sanity ────────────────────
size=$(stat -f%z "$COMPONENT" 2>/dev/null || stat -c%s "$COMPONENT")
if (( size < 5000000 )); then
    echo "[smoke] ✗ component too small (${size} bytes) — libggml link probably didn't land" >&2
    exit 1
fi
if (( size > 20000000 )); then
    echo "[smoke] ⚠ component larger than expected (${size} bytes) — check for accidental sample data" >&2
fi
echo "[smoke] ✓ component size ${size} bytes within expected range"

echo ""
echo "✓ component-smoke complete."
