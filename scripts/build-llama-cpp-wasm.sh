#!/usr/bin/env bash
# Build libllama.a + libggml{,-cpu,-base}.a for wasm32-wasip2 via
# the wasi-sdk toolchain.  Produces the static libraries that
# crates/ggml-webgpu-consumer links against for Phase C real
# inference.
#
# Usage:
#   bash scripts/build-llama-cpp-wasm.sh [--llama-src <path>] [--out <path>]
#
# Defaults:
#   --llama-src ~/git/llama-cpp-rs/llama-cpp-sys-2/llama.cpp
#   --out       vendor/llama-cpp-wasm
#
# Env:
#   WASI_SDK_PREFIX  — path to wasi-sdk install (default: ~/wasi-sdk)
#
# Outputs:
#   <out>/libllama.a
#   <out>/libggml.a
#   <out>/libggml-base.a
#   <out>/libggml-cpu.a
#
# Then build ggml-webgpu-consumer with:
#   LLAMA_LIB_DIR=<out> cargo build --release --target wasm32-wasip1 \
#     -p ggml-webgpu-consumer

set -euo pipefail

LLAMA_SRC="${LLAMA_SRC:-$HOME/git/llama-cpp-rs/llama-cpp-sys-2/llama.cpp}"
OUT_DIR="${OUT_DIR:-$(cd "$(dirname "$0")/.." && pwd)/vendor/llama-cpp-wasm}"
WASI_SDK_PREFIX="${WASI_SDK_PREFIX:-$HOME/wasi-sdk}"

while [ $# -gt 0 ]; do
    case "$1" in
        --llama-src) LLAMA_SRC="$2"; shift 2 ;;
        --out) OUT_DIR="$2"; shift 2 ;;
        *) echo "unknown arg: $1" >&2; exit 2 ;;
    esac
done

[ -d "$LLAMA_SRC" ] || { echo "error: llama.cpp src missing at $LLAMA_SRC" >&2; exit 2; }
[ -d "$WASI_SDK_PREFIX" ] || { echo "error: wasi-sdk missing at $WASI_SDK_PREFIX" >&2; exit 2; }
[ -f "$WASI_SDK_PREFIX/share/cmake/wasi-sdk-p2.cmake" ] || {
    echo "error: wasi-sdk-p2.cmake toolchain file missing — need wasi-sdk 33.0+" >&2
    exit 2
}

mkdir -p "$OUT_DIR"
BUILD_DIR="$LLAMA_SRC/build-wasm"
rm -rf "$BUILD_DIR"

# ── Configure ────────────────────────────────────────────────────────
echo "==> cmake configure (wasm32-wasip2)"
WASI_SDK_PREFIX="$WASI_SDK_PREFIX" cmake -S "$LLAMA_SRC" -B "$BUILD_DIR" \
    -DCMAKE_TOOLCHAIN_FILE="$WASI_SDK_PREFIX/share/cmake/wasi-sdk-p2.cmake" \
    -DGGML_BACKEND_DL=OFF \
    -DGGML_WEBGPU=OFF \
    -DLLAMA_BUILD_EXAMPLES=OFF \
    -DLLAMA_BUILD_TESTS=OFF \
    -DLLAMA_BUILD_TOOLS=OFF \
    -DLLAMA_CURL=OFF \
    -DBUILD_SHARED_LIBS=OFF \
    -DCMAKE_C_FLAGS="-D_WASI_EMULATED_SIGNAL -D_WASI_EMULATED_MMAN -D_WASI_EMULATED_PROCESS_CLOCKS" \
    -DCMAKE_CXX_FLAGS="-D_WASI_EMULATED_SIGNAL -D_WASI_EMULATED_MMAN -D_WASI_EMULATED_PROCESS_CLOCKS" \
    > /dev/null

# ── Build ────────────────────────────────────────────────────────────
echo "==> cmake build llama"
cmake --build "$BUILD_DIR" --target llama -j"$(sysctl -n hw.ncpu 2>/dev/null || nproc)" 2>&1 | tail -3

# ── Stage ────────────────────────────────────────────────────────────
echo "==> staging → $OUT_DIR"
cp -f "$BUILD_DIR/src/libllama.a" "$OUT_DIR/"
cp -f "$BUILD_DIR/ggml/src/libggml.a" "$OUT_DIR/"
cp -f "$BUILD_DIR/ggml/src/libggml-base.a" "$OUT_DIR/"
cp -f "$BUILD_DIR/ggml/src/libggml-cpu.a" "$OUT_DIR/"
ls -lh "$OUT_DIR"/libllama.a "$OUT_DIR"/libggml*.a

echo
echo "==> done.  To use:"
echo "    LLAMA_LIB_DIR=$OUT_DIR cargo build --release --target wasm32-wasip1 \\"
echo "        -p ggml-webgpu-consumer"
