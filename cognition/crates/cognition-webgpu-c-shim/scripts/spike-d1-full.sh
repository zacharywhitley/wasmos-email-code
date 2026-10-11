#!/usr/bin/env bash
# Spike D1-full — Path D end-to-end wasi-sdk build WITH the full
# ggml core linked in.
#
# Sibling of `spike-d1.sh`, which compiles only `ggml-webgpu.cpp`
# in isolation and leaves the ~24 `env::ggml_*` core symbols as
# unadapted imports (blocking component-model encoding).  This
# script drives the full ggml CMake build with the wasi-sdk
# toolchain, producing `libggml-base.a` + `libggml-cpu.a` +
# `libggml-webgpu.a` + `libggml.a`, then links them alongside the
# shim staticlib into one wasm module with NO env:: imports.
#
# End-state (from a run 2026-09-16):
#     ggml-webgpu.wasm ~11-13 MB
#     imports: 0 env::, ~22 browser:webgpu / wasi:* / component-model
#     `wasm-tools component new` succeeds → produces a component
#
# Sequence:
#   1. Configure CMake for wasm32-wasip2, GGML_WEBGPU_HEADER_ONLY=ON.
#   2. Build target `ggml` (also produces ggml-base, ggml-cpu,
#      ggml-webgpu as dependencies).
#   3. Link the four staticlibs + shim + wasi-sdk C++ runtime.
#   4. Attempt `wasm-tools component new` — expected to succeed.

set -euo pipefail

: "${WASI_SDK:=$HOME/wasi-sdk-33.0-arm64-macos}"
: "${LLAMA_CPP:=$HOME/git/llama-cpp-rs/llama-cpp-sys-2/llama.cpp}"

SHIM_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
SHIM_INC="$SHIM_ROOT/include"
OUT_DIR="${OUT_DIR:-/tmp/wgpu_smoke_full/wasm}"
BUILD_DIR="${BUILD_DIR:-/tmp/wgpu_smoke_full/build}"

mkdir -p "$OUT_DIR" "$BUILD_DIR"

[[ -d "$WASI_SDK" ]] || {
    echo "error: WASI_SDK dir not found at $WASI_SDK" >&2
    exit 1
}
[[ -d "$LLAMA_CPP" ]] || {
    echo "error: LLAMA_CPP not found at $LLAMA_CPP" >&2
    exit 1
}

# ── Step 1: build the shim staticlib ────────────────────────
# --features ggml-backend-export enables the
# cognition:webgpu-shim/backend#register WIT-export trampoline
# that calls into ggml_backend_webgpu_reg — that symbol is
# undefined in the standalone shim (comes from libggml-webgpu.a
# at the final link step below).  Pass `--allow-undefined` to
# wasm-ld so the cdylib build of the shim doesn't fail on the
# unresolved external — the staticlib archive is what we
# actually consume at the D1-full link step.
echo "[spike-d1-full] Building shim staticlib for wasm32-wasip2..."
(cd "$SHIM_ROOT/../.." && \
    RUSTFLAGS="-C link-arg=--allow-undefined" \
    cargo build -p cognition-webgpu-c-shim --target wasm32-wasip2 --release \
        --features ggml-backend-export)
SHIM_A="$SHIM_ROOT/../../target/wasm32-wasip2/release/libcognition_webgpu_c_shim.a"
[[ -f "$SHIM_A" ]] || {
    echo "error: shim staticlib not produced at $SHIM_A" >&2
    exit 1
}

# ── Step 2: CMake configure ggml for wasm32-wasip2 ──────────
# WASI_EMULATED_{SIGNAL,PROCESS_CLOCKS,MMAN} — wasi-sdk provides
# stubs for these C stdlib surfaces that wasm doesn't natively
# support.  ggml.c uses signal.h + clock + mmap; the emulation
# libraries are linked at step 3.
# `-fwasm-exceptions -mllvm -wasm-use-legacy-eh=false` + `-lunwind`
# at link — the documented flag set for enabling C++ exceptions on
# wasi-sdk >= 33.  See CppExceptions.md in the wasi-sdk repo.
# Without these, `throw`s escape past their own `catch` blocks —
# libllama's own try{...}catch(std::exception&) around the loader
# ctor doesn't fire, and unhandled wasm exceptions trap the host.
# Verified 2026-09-28 with a 12-line repro under wasi-sdk 34.
CXX_EH_FLAGS="-fwasm-exceptions -mllvm -wasm-use-legacy-eh=false"
LD_EH_FLAGS="-fwasm-exceptions -lunwind"
echo "[spike-d1-full] Configuring ggml build..."
(cd "$BUILD_DIR" && \
    cmake -DCMAKE_TOOLCHAIN_FILE="$WASI_SDK/share/cmake/wasi-sdk-p2.cmake" \
          -DCMAKE_BUILD_TYPE=Release \
          -DCMAKE_C_FLAGS="-D_WASI_EMULATED_SIGNAL -D_WASI_EMULATED_PROCESS_CLOCKS -D_WASI_EMULATED_MMAN" \
          -DCMAKE_CXX_FLAGS="-D_WASI_EMULATED_SIGNAL -D_WASI_EMULATED_PROCESS_CLOCKS -D_WASI_EMULATED_MMAN $CXX_EH_FLAGS" \
          -DGGML_WEBGPU=ON -DGGML_WEBGPU_HEADER_ONLY=ON \
          -DGGML_WEBGPU_HEADER_ONLY_INCLUDE_DIR="$SHIM_INC" \
          -DGGML_METAL=OFF -DGGML_BLAS=OFF -DGGML_CUDA=OFF -DGGML_VULKAN=OFF \
          -DGGML_HIP=OFF -DGGML_OPENCL=OFF -DGGML_SYCL=OFF \
          -DBUILD_SHARED_LIBS=OFF \
          -DGGML_BUILD_TESTS=OFF -DGGML_BUILD_EXAMPLES=OFF \
          -DLLAMA_BUILD_TESTS=OFF -DLLAMA_BUILD_EXAMPLES=OFF \
          -DLLAMA_BUILD_TOOLS=OFF -DLLAMA_BUILD_SERVER=OFF \
          -DLLAMA_BUILD_MTMD_ONLY=ON \
          -DLLAMA_CURL=OFF \
          "$LLAMA_CPP" >/dev/null)

# ── Step 3: build the ggml + llama + mtmd targets (+ deps) ─
echo "[spike-d1-full] Building ggml + llama + mtmd (this may take a couple of minutes)..."
(cd "$BUILD_DIR" && \
    cmake --build . --target llama --config Release --parallel 4 >/dev/null && \
    cmake --build . --target mtmd --config Release --parallel 4 >/dev/null)

GGML_A="$BUILD_DIR/ggml/src/libggml.a"
GGML_BASE_A="$BUILD_DIR/ggml/src/libggml-base.a"
GGML_CPU_A="$BUILD_DIR/ggml/src/libggml-cpu.a"
GGML_WEBGPU_A="$BUILD_DIR/ggml/src/ggml-webgpu/libggml-webgpu.a"
LLAMA_A="$BUILD_DIR/src/libllama.a"
MTMD_A="$BUILD_DIR/tools/mtmd/libmtmd.a"
for lib in "$GGML_A" "$GGML_BASE_A" "$GGML_CPU_A" "$GGML_WEBGPU_A" "$LLAMA_A" "$MTMD_A"; do
    [[ -f "$lib" ]] || {
        echo "error: staticlib not produced at $lib" >&2
        exit 1
    }
done

# ── Step 3.5: compile llama_wrapper.cpp with the same wasi-sdk. ──
# Thin C++ wrapper that constructs `llama_model_default_params()`
# internally so Rust FFI doesn't have to mirror the by-value struct.
# C++ (not C) so we can try/catch libllama's std::exception throws
# (out_of_range from GGUF metadata lookups, etc.) — otherwise a
# wasm-exception propagates out through the WIT export and traps
# the host.  Uses -fwasm-exceptions to match libc++ / libllama's
# expected EH model on the wasi-sdk/eh sysroot.
LLAMA_WRAPPER_CXX="$SHIM_ROOT/src/llama_wrapper.cpp"
LLAMA_WRAPPER_O="$OUT_DIR/llama_wrapper.o"
if [[ -f "$LLAMA_WRAPPER_CXX" ]]; then
    echo "[spike-d1-full] Compiling llama_wrapper.cpp..."
    "$WASI_SDK/bin/clang++" \
        --target=wasm32-wasip2 \
        -O3 -DNDEBUG -std=c++17 \
        $CXX_EH_FLAGS \
        -I "$LLAMA_CPP/include" \
        -I "$LLAMA_CPP/ggml/include" \
        -I "$LLAMA_CPP/tools/mtmd" \
        -D_WASI_EMULATED_SIGNAL -D_WASI_EMULATED_PROCESS_CLOCKS -D_WASI_EMULATED_MMAN \
        -c "$LLAMA_WRAPPER_CXX" -o "$LLAMA_WRAPPER_O"
fi

# ── Step 4: link all staticlibs into one wasm module ────────
# --whole-archive on the shim + ggml-webgpu forces every object
# in, so wasm-ld doesn't drop the ggml_backend_webgpu_reg entry
# (or the browser:webgpu FFI trampolines the shim ships).
echo "[spike-d1-full] Linking..."
"$WASI_SDK/bin/wasm-ld" \
    -o "$OUT_DIR/ggml-webgpu.wasm" \
    --no-entry \
    --allow-undefined \
    -z stack-size=8388608 \
    --export=ggml_backend_webgpu_reg \
    --export=cabi_realloc \
    --export=_initialize \
    --export=__wasm_call_ctors \
    --export="cognition:webgpu-shim/backend@0.1.0#register" \
    --export="cognition:webgpu-shim/backend@0.1.0#probe-registry" \
    --export="cognition:webgpu-shim/backend@0.1.0#run-compute-smoke" \
    --export="cognition:webgpu-shim/backend@0.1.0#run-llm-smoke" \
    --export="cognition:webgpu-shim/backend@0.1.0#run-gguf-open-smoke" \
    --export="cognition:webgpu-shim/backend@0.1.0#run-llm-load-smoke" \
    --export="cognition:webgpu-shim/backend@0.1.0#run-matmul-smoke" \
    --export="cognition:webgpu-shim/backend@0.1.0#run-llm-generate" \
    --export="cabi_post_cognition:webgpu-shim/backend@0.1.0#run-llm-generate" \
    --export="cognition:webgpu-shim/backend@0.1.0#run-candidate-logprob" \
    --export="cognition:webgpu-shim/backend@0.1.0#run-llm-generate-start" \
    --export="cognition:webgpu-shim/backend@0.1.0#run-llm-generate-poll" \
    --export="cabi_post_cognition:webgpu-shim/backend@0.1.0#run-llm-generate-poll" \
    --export="cognition:webgpu-shim/backend@0.1.0#run-llm-generate-cancel" \
    --export="cognition:webgpu-shim/backend@0.1.0#run-vlm-smoke" \
    --export="cabi_post_cognition:webgpu-shim/backend@0.1.0#run-vlm-smoke" \
    --export="cognition:webgpu-shim/backend@0.1.0#run-vlm-generate-start" \
    -L "$WASI_SDK/share/wasi-sysroot/lib/wasm32-wasip2/eh" \
    --whole-archive "$GGML_WEBGPU_A" --no-whole-archive \
    ${LLAMA_WRAPPER_O:+"$LLAMA_WRAPPER_O"} \
    --whole-archive "$LLAMA_A" --no-whole-archive \
    "$MTMD_A" \
    "$GGML_A" "$GGML_CPU_A" "$GGML_BASE_A" \
    "$WASI_SDK/share/wasi-sysroot/lib/wasm32-wasip2/eh/libc++.a" \
    "$WASI_SDK/share/wasi-sysroot/lib/wasm32-wasip2/eh/libc++abi.a" \
    "$WASI_SDK/share/wasi-sysroot/lib/wasm32-wasip2/eh/libunwind.a" \
    --whole-archive "$SHIM_A" --no-whole-archive \
    -L "$WASI_SDK/share/wasi-sysroot/lib/wasm32-wasip2" \
    -lc -lm \
    -lwasi-emulated-signal -lwasi-emulated-process-clocks -lwasi-emulated-mman

# ── Step 5: report + component encoding probe ───────────────
if command -v wasm-tools >/dev/null; then
    wasm-tools validate "$OUT_DIR/ggml-webgpu.wasm"

    echo ""
    echo "── Path D end-state (full-ggml link) ────────────────"
    ls -lh "$OUT_DIR/ggml-webgpu.wasm"
    env_imports=$(wasm-tools print "$OUT_DIR/ggml-webgpu.wasm" | \
        grep -c '(import "env"' || echo 0)
    echo "  env:: imports: $env_imports (target: 0)"
    echo ""
    echo "  Import surface:"
    wasm-tools print "$OUT_DIR/ggml-webgpu.wasm" | \
        grep -oE '\(import "[^"]+"' | sort -u

    echo ""
    echo "── Embedding component-model type metadata ─────────"
    # Point at the shim's WIT dir + the `ggml-webgpu-component`
    # world; the tool injects a custom section describing the
    # imports + WIT-shaped exports so `wasm-tools component new`
    # (below) knows to bind `ggml:webgpu/backend@0.1.0#register`
    # to the canonical-ABI export name emitted by src/lib.rs.
    wasm-tools component embed \
        --world ggml-webgpu-component \
        "$SHIM_ROOT/wit" \
        "$OUT_DIR/ggml-webgpu.wasm" \
        -o "$OUT_DIR/ggml-webgpu.embedded.wasm"
    echo "  Embedded: $OUT_DIR/ggml-webgpu.embedded.wasm"

    echo ""
    echo "── Component-model encoding ────────────────────────"
    if wasm-tools component new "$OUT_DIR/ggml-webgpu.embedded.wasm" \
            -o "$OUT_DIR/ggml-webgpu.component.wasm" 2>&1 | head -6; then
        echo "  Component encoded: $OUT_DIR/ggml-webgpu.component.wasm"
        ls -lh "$OUT_DIR/ggml-webgpu.component.wasm"
        echo ""
        echo "  Component exports (WIT surface):"
        wasm-tools component wit "$OUT_DIR/ggml-webgpu.component.wasm" 2>&1 | \
            grep -E "^  export" | head -5
    else
        echo "  Component encoding still blocked."
    fi
fi

echo ""
echo "✓ Spike D1-full complete."
