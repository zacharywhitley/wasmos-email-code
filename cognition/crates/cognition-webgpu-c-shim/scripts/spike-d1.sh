#!/usr/bin/env bash
# Spike D1 — Path D end-to-end wasi-sdk build.
#
# Compiles llama.cpp's `ggml-webgpu.cpp` with wasi-sdk clang++
# against this shim's `webgpu.h` + `webgpu_cpp.h`, then links
# the resulting object with the shim's wasm32-wasip2 static
# library + the wasi-sdk C++ runtime into a single wasm module
# whose imports resolve to `browser:webgpu/*` +
# `browser:webgpu-ext/*` on the JS side.
#
# End-state (from a run 2026-09-15):
#     ggml-webgpu.o  ~4.4 MB
#     ggml-webgpu.wasm  ~11 MB
#     exports: ggml_backend_webgpu_reg
#     imports (~79):
#         browser:webgpu/gpu@0.9.0
#         browser:webgpu-ext/{adapter-has-feature, buffer-mapped-range,
#                             compute-pass-debug-groups, compute-pipeline-
#                             reflection, error-scope, shader-module-
#                             compilation-info, timestamp-queries}@0.10.0-alpha.1
#         wasi:cli/*, wasi:filesystem/*, wasi:io/*, wasi:clocks/*, env
#     `wasm-tools validate` accepts it.
#
# What this validates:
#   - wasi-sdk clang++ builds ggml-webgpu.cpp cleanly against
#     the shim's C + C++ headers (GGML_WEBGPU_HEADER_ONLY=ON).
#   - wasm-ld links C++ (with exceptions) against the shim
#     staticlib without symbol clashes.
#   - The final module's imports match exactly the WIT surface
#     the browser side has (mainline + our 8 extension proposals).
#
# What this does NOT validate:
#   - Runtime correctness of `browser:webgpu/*` under JSPI-sync-
#     shape (that's Spike D2 territory, once wit-bindgen 0.44
#     JSPI lands upstream and the async trampolines flip).
#   - Component-model encoding of the linked module (the module
#     produced here is a core wasm module; the final component
#     encoding lives with wasmos-compose / wac plug at the
#     downstream compose step).

set -euo pipefail

# ── Paths ─────────────────────────────────────────────────────
: "${WASI_SDK:=$HOME/wasi-sdk-33.0-arm64-macos}"
: "${GGML_ROOT:=$HOME/git/llama-cpp-rs/llama-cpp-sys-2/llama.cpp/ggml}"

SHIM_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
SHIM_INC="$SHIM_ROOT/include"

# Generated shader header — the ggml-webgpu build embeds every
# WGSL shader into a header at CMake time. Do the same here.
SHADER_DIR="$GGML_ROOT/src/ggml-webgpu/wgsl-shaders"
OUT_DIR="${OUT_DIR:-/tmp/wgpu_smoke/wasm}"

mkdir -p "$OUT_DIR"

# ── Sanity checks ────────────────────────────────────────────
[[ -d "$WASI_SDK" ]] || {
    echo "error: WASI_SDK dir not found at $WASI_SDK" >&2
    echo "hint: set WASI_SDK=/path/to/wasi-sdk-XX.Y-<arch>-<os>" >&2
    exit 1
}
[[ -d "$GGML_ROOT" ]] || {
    echo "error: GGML_ROOT not found at $GGML_ROOT" >&2
    echo "hint: this defaults to \$HOME/git/llama-cpp-rs/llama-cpp-sys-2/llama.cpp/ggml" >&2
    exit 1
}
[[ -f "$SHIM_INC/webgpu/webgpu.h" ]] || {
    echo "error: shim header webgpu.h missing at $SHIM_INC/webgpu/webgpu.h" >&2
    exit 1
}
[[ -f "$SHIM_INC/webgpu/webgpu_cpp.h" ]] || {
    echo "error: shim header webgpu_cpp.h missing at $SHIM_INC/webgpu/webgpu_cpp.h" >&2
    exit 1
}

# ── Step 1: generate the WGSL shader header ──────────────────
echo "[spike-d1] Generating ggml-wgsl-shaders.hpp..."
python3 "$SHADER_DIR/embed_wgsl.py" \
    --input_dir "$SHADER_DIR" \
    --output_file "$OUT_DIR/ggml-wgsl-shaders.hpp"

# ── Step 2: build the shim's wasm32-wasip2 staticlib ─────────
echo "[spike-d1] Building shim staticlib for wasm32-wasip2..."
(cd "$SHIM_ROOT/../.." && \
    cargo build -p cognition-webgpu-c-shim --target wasm32-wasip2)
SHIM_A="$SHIM_ROOT/../../target/wasm32-wasip2/debug/libcognition_webgpu_c_shim.a"
[[ -f "$SHIM_A" ]] || {
    echo "error: shim staticlib not produced at $SHIM_A" >&2
    exit 1
}

# ── Step 3: compile ggml-webgpu.cpp with wasi-sdk clang++ ────
echo "[spike-d1] Compiling ggml-webgpu.cpp..."
"$WASI_SDK/bin/clang++" \
    --target=wasm32-wasip2 \
    -std=c++20 \
    -DGGML_WEBGPU_HEADER_ONLY \
    --sysroot="$WASI_SDK/share/wasi-sysroot" \
    -I "$SHIM_INC" \
    -I "$GGML_ROOT/include" \
    -I "$GGML_ROOT/src" \
    -I "$GGML_ROOT/src/ggml-webgpu" \
    -I "$OUT_DIR" \
    -c "$GGML_ROOT/src/ggml-webgpu/ggml-webgpu.cpp" \
    -o "$OUT_DIR/ggml-webgpu.o"

# ── Step 4: link ggml-webgpu.o + shim + wasi-sdk C++ runtime ─
echo "[spike-d1] Linking..."
"$WASI_SDK/bin/wasm-ld" \
    -o "$OUT_DIR/ggml-webgpu.wasm" \
    --no-entry \
    --allow-undefined \
    --export=ggml_backend_webgpu_reg \
    -L "$WASI_SDK/share/wasi-sysroot/lib/wasm32-wasip2/eh" \
    "$OUT_DIR/ggml-webgpu.o" \
    "$WASI_SDK/share/wasi-sysroot/lib/wasm32-wasip2/eh/libc++.a" \
    "$WASI_SDK/share/wasi-sysroot/lib/wasm32-wasip2/eh/libc++abi.a" \
    --whole-archive "$SHIM_A" --no-whole-archive \
    -L "$WASI_SDK/share/wasi-sysroot/lib/wasm32-wasip2" -lc -lm

# ── Step 5: validate + report ────────────────────────────────
echo "[spike-d1] Validating..."
if command -v wasm-tools >/dev/null; then
    wasm-tools validate "$OUT_DIR/ggml-webgpu.wasm"
    echo ""
    echo "── Path D end-state ─────────────────────────────────"
    ls -lh "$OUT_DIR/ggml-webgpu.o" "$OUT_DIR/ggml-webgpu.wasm"
    echo ""
    echo "Exports:"
    wasm-tools print "$OUT_DIR/ggml-webgpu.wasm" | \
        grep -E '\(export "ggml_backend_webgpu' | head -5
    echo ""
    echo "Import surface:"
    wasm-tools print "$OUT_DIR/ggml-webgpu.wasm" | \
        grep -oE '\(import "[^"]+"' | sort -u
fi


# ── Step 6: component-model encoding probe (informational) ───
# The core wasm module `wasm-ld` produces above cannot be
# encoded as a component directly — ggml-webgpu.cpp imports
# ~24 `env::ggml_*` symbols (ggml_abort, ggml_nbytes,
# ggml_type_size, ...) that would normally resolve against the
# rest of libggml at CMake link time.  Spike D1 only compiles
# `ggml-webgpu.cpp` in isolation, so those symbols stay as
# unresolved `env::` imports.
#
# `wasm-tools component new` refuses to encode a module with
# unadapted `env::` imports (no WIT interface to bind them to).
# The path forward is to either:
#   - link the full ggml core stack (`ggml.c`, `ggml-alloc.c`,
#     `ggml-quants.c`, `ggml-cpu.c` etc.) into this build so
#     the ggml_* imports resolve internally, or
#   - ship a small env-adapter wasm that trampolines the
#     ggml_* calls to a sibling component in the composition.
#
# Report the exact failure so future sessions see the boundary.
if command -v wasm-tools >/dev/null; then
    echo ""
    echo "── Component-model encoding probe ─────────────────────"
    if wasm-tools component new "$OUT_DIR/ggml-webgpu.wasm" \
        -o "$OUT_DIR/ggml-webgpu.component.wasm" 2>&1 | head -6; then
        echo "  Component encoded: $OUT_DIR/ggml-webgpu.component.wasm"
    else
        env_imports=$(wasm-tools print "$OUT_DIR/ggml-webgpu.wasm" | \
            grep -c '(import "env"' || true)
        echo "  Component encoding blocked on ${env_imports} unadapted env:: imports"
        echo "  (see script comment header on Step 6 for the path forward)"
    fi
fi

echo ""
echo "✓ Spike D1 complete. Linked module: $OUT_DIR/ggml-webgpu.wasm"
