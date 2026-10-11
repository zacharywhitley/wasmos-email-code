#!/usr/bin/env bash
# Build mobilenet_webgpu_test.wasm from the TVM-compiled mobilenet_v2.tar
# + tvm-rt-wasm's prebuilt libs. Out-of-tree — does NOT modify tvm-rt-wasm's
# CMake; just reuses its .a libraries.

set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
COGNITION_ROOT="$(cd "$HERE/../.." && pwd)"

TVM_RT_WASM_ROOT="${TVM_RT_WASM_ROOT:-$HOME/git/tegmentum/tvm-rt-wasm}"
WASI_SDK_PREFIX="${WASI_SDK_PREFIX:-$HOME/wasi-sdk}"

# TVM_LOADER_VARIANT: "" (default, ORT-derived TAR at
# mobilenet-v2-tvm-webgpu/mobilenet_v2.tar → 1000-class output) or
# "litert" (LiteRT-derived TFLite→ONNX→TVM TAR at
# mobilenet-v2-litert-tvm-webgpu/mobilenet_v2_wasm.tar → 1001-class
# output).  Matches the compose script's `TVM_LOADER_VARIANT` env.
# When set to `litert`, defaults OUT_DIR/TAR/OUTPUT_ELEMENTS to
# the LiteRT lane; explicit env overrides still win.
VARIANT="${TVM_LOADER_VARIANT:-}"
if [ "$VARIANT" = "litert" ]; then
    TAR="${TAR:-$HOME/git/cognition-models/mobilenet-v2-litert-tvm-webgpu/mobilenet_v2_wasm.tar}"
    OUT_DIR="${OUT_DIR:-$HERE/build-litert}"
    OUTPUT_ELEMENTS="${OUTPUT_ELEMENTS:-1001}"
else
    TAR="${TAR:-$HOME/git/cognition-models/mobilenet-v2-tvm-webgpu/mobilenet_v2.tar}"
    OUT_DIR="${OUT_DIR:-$HERE/build}"
fi

[ -d "$WASI_SDK_PREFIX" ] || { echo "SKIP: wasi-sdk missing at $WASI_SDK_PREFIX" >&2; exit 0; }
[ -f "$TAR" ] || { echo "SKIP: mobilenet_v2.tar missing at $TAR — run scripts/tvm-compile-mobilenet-webgpu.py first" >&2; exit 0; }
[ -f "$TVM_RT_WASM_ROOT/build/libtvm-rt-core.a" ] || { echo "SKIP: tvm-rt-wasm not built — cd $TVM_RT_WASM_ROOT && cmake -B build -DUSE_WASI_SDK=$WASI_SDK_PREFIX && cmake --build build" >&2; exit 0; }

mkdir -p "$OUT_DIR"

# 1. Extract .tar; rename mob_devc.o → devc.o for gen_kernel_stub's expected input.
EXTRACT="$OUT_DIR/extract"
rm -rf "$EXTRACT"
mkdir -p "$EXTRACT"
tar -xf "$TAR" -C "$EXTRACT"
[ -f "$EXTRACT/mob_devc.o" ] || { echo "expected mob_devc.o in tar" >&2; exit 1; }
mv "$EXTRACT/mob_devc.o" "$EXTRACT/devc.o"

# 2. Archive devc.o + lib0.o.
GEN_LIB="$OUT_DIR/libmobilenet_webgpu_gen.a"
"$WASI_SDK_PREFIX/bin/llvm-ar" rcs "$GEN_LIB" "$EXTRACT/devc.o" "$EXTRACT/lib0.o"

# 3. Generate kernel-stub C from lib0.o's symbols.
STUB_C="$OUT_DIR/mobilenet_webgpu_kernels_stub.c"
python3 "$TVM_RT_WASM_ROOT/test/gen_kernel_stub.py" \
    "$EXTRACT/lib0.o" \
    "$STUB_C" \
    "$WASI_SDK_PREFIX/bin/llvm-nm" \
    --sys-lib-prefix=mob_ \
    --register-fn=register_all_mob_kernels

# 4. Compile + link mobilenet_webgpu_test.wasm.
CC="$WASI_SDK_PREFIX/bin/clang"
# TARGET_ARCH: wasm32-wasip1 (default) works with the raw-wasm bench
# driver (bench-tvm-mobilenet-webgpu.mjs via node:wasi). Switch to
# wasm32-wasip2 for adopt-mode composition — the component wrapper
# needs wasip2-shaped imports so `wasm-tools component new` can
# expose a wasi:cli/run@0.2.0#run export directly (no preview1
# adapter needed). Set TARGET_ARCH=wasm32-wasip2 when building for
# the adopt-mode compose recipe.
TARGET_ARCH="${TARGET_ARCH:-wasm32-wasip1}"

# `--skip-wit-component`: recognised only by wasm-component-ld (the
# p2-target linker driver), NOT by plain wasm-ld (the p1-target
# linker). For p2 target, the linker driver otherwise auto-invokes
# `wit-component` to encode a component from the linked wasm — and
# fails on our `browser:webgpu/gpu@0.8.0` imports because that WIT
# isn't in the wasi-sysroot. Skipping it leaves a core wasm module
# that the downstream compose script then explicitly wraps with
# `wasm-tools component embed --world` + `component new`.
LINKER_EXTRA=""
[ "$TARGET_ARCH" = "wasm32-wasip2" ] && LINKER_EXTRA="-Wl,--skip-wit-component"

# OUTPUT_ELEMENTS: override the loader's compile-time output class count
# for the LiteRT-derived variant (Path A of docs/wasi-nn-litert-webgpu-
# scoping.md — LiteRT's TFLite ships with a 1001-class head; the
# ORT-derived ONNX we've been using ships 1000).  Default (unset) leaves
# the .c file's own default (1000) in place.
CLASSES_DEFINE=""
if [ -n "${OUTPUT_ELEMENTS:-}" ]; then
    CLASSES_DEFINE="-DOUTPUT_ELEMENTS=$OUTPUT_ELEMENTS"
fi

"$CC" --sysroot="$WASI_SDK_PREFIX/share/wasi-sysroot" \
    -target "$TARGET_ARCH" \
    -O3 -msimd128 \
    -I "$TVM_RT_WASM_ROOT/include" \
    -I "$TVM_RT_WASM_ROOT/3rdparty/dlpack/include" \
    -I "$TVM_RT_WASM_ROOT/3rdparty/tvm/include" \
    $CLASSES_DEFINE \
    $LINKER_EXTRA \
    -o "$OUT_DIR/mobilenet_webgpu_test.wasm" \
    "$HERE/mobilenet_webgpu_test.c" \
    "$STUB_C" \
    -Wl,--whole-archive "$GEN_LIB" \
    "$TVM_RT_WASM_ROOT/build/libtvm-rt-backend-relax-vm.a" \
    "$TVM_RT_WASM_ROOT/build/libtvm-rt-accelerator-webgpu.a" \
    -Wl,--no-whole-archive \
    "$TVM_RT_WASM_ROOT/build/libtvm-rt-core.a"

echo "wrote $OUT_DIR/mobilenet_webgpu_test.wasm ($(du -h "$OUT_DIR/mobilenet_webgpu_test.wasm" | cut -f1))"
