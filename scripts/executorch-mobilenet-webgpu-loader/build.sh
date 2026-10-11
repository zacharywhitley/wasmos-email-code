#!/usr/bin/env bash
# Build mobilenet_webgpu_runner.wasm from the ExecuTorch wasi-sdk WebGPU
# build products. Out-of-tree — does NOT modify $HOME/git/executorch;
# just consumes its libs. Cognition-side sibling of
# ~/git/executorch-wasm/examples/smoke-wasi-sdk-webgpu/CMakeLists.txt
# (peer, READ-ONLY), translated from CMake to a shell driver so this
# tree doesn't require the peer's toolchain wrapper.

set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"

WASI_SDK_PREFIX="${WASI_SDK_PREFIX:-$HOME/wasi-sdk}"
# EXECUTORCH_DIR: prefer $HOME/git/executorch when it has current build
# products; fall back to the fresh clone at $HOME/scratch/executorch-
# conv-work/executorch otherwise.
#
# As of 2026-08-25 later-session ~/git/executorch was rebased in-place
# onto pytorch/executorch main HEAD (branch `wasi-webgpu-2026-08-25`
# off the pre-rebase checkpoint), so both trees now support the
# WebGPU conv family + the wasi-dawn-shim AddRef/GetSize/GetBindGroup
# Layout additions (executorch-wasm 9911ce4) via the 0011a variant
# patch (executorch-wasm 0822954).
#
# The fresh-clone fallback remains for hosts without the primary
# rebased. Override via: EXECUTORCH_DIR=<path> bash <this>.
_default_executorch_dir() {
  local primary="$HOME/git/executorch"
  local fallback="$HOME/scratch/executorch-conv-work/executorch"
  if [ -f "$primary/build-wasi-sdk-webgpu/backends/webgpu/libwebgpu_backend.a" ]; then
    echo "$primary"
  elif [ -f "$fallback/build-wasi-sdk-webgpu/backends/webgpu/libwebgpu_backend.a" ]; then
    echo "$fallback"
  else
    echo "$primary"   # keep error message pointing at the primary
  fi
}
EXECUTORCH_DIR="${EXECUTORCH_DIR:-$(_default_executorch_dir)}"
EXECUTORCH_BUILD_DIR="${EXECUTORCH_BUILD_DIR:-$EXECUTORCH_DIR/build-wasi-sdk-webgpu}"
OUT_DIR="${OUT_DIR:-$HERE/build}"

# TARGET_ARCH: wasm32-wasip2 (default) matches peer's toolchain and is
# what the adopt-mode compose recipe wants (wasm-tools component new
# without a preview1 adapter). Override to wasm32-wasip1 only for
# alternative direct-wasi hosting experiments.
TARGET_ARCH="${TARGET_ARCH:-wasm32-wasip2}"

skip() { echo "SKIP executorch-mobilenet-webgpu-loader/build.sh: $1" >&2; exit 0; }

[ -d "$WASI_SDK_PREFIX" ] || skip "wasi-sdk missing at $WASI_SDK_PREFIX"

# Prereq set mirrors peer's CMakeLists foreach + link line. Every .a
# below is a hard requirement; a missing lib means the peer's WebGPU
# build hasn't been run against this wasi-sdk yet.
REQUIRED=(
  libexecutorch_core.a
  libexecutorch.a
  kernels/portable/libportable_ops_lib.a
  kernels/portable/libportable_kernels.a
  kernels/portable/cpu/util/libkernels_util_all_deps.a
  extension/module/libextension_module_static.a
  extension/tensor/libextension_tensor.a
  extension/data_loader/libextension_data_loader.a
  extension/flat_tensor/libextension_flat_tensor.a
  extension/named_data_map/libextension_named_data_map.a
  extension/runner_util/libextension_runner_util.a
  extension/evalue_util/libextension_evalue_util.a
  backends/webgpu/libwebgpu_backend.a
  wasi_dawn_shim/libwasi_dawn_shim.a
)
for lib in "${REQUIRED[@]}"; do
  [ -f "$EXECUTORCH_BUILD_DIR/$lib" ] || skip "missing $EXECUTORCH_BUILD_DIR/$lib — run peer's scripts/build-wasi-sdk-webgpu.sh first"
done

mkdir -p "$OUT_DIR"

CXX="$WASI_SDK_PREFIX/bin/clang++"
[ -x "$CXX" ] || skip "wasi-sdk clang++ missing at $CXX"

# Mirror peer CMakeLists' target_compile_definitions + target_compile_options
# + target_include_directories + target_link_libraries + target_link_options.
# ExecuTorch source layout: headers reference `executorch/...` from a
# parent of the source dir, hence `-I $EXECUTORCH_DIR/..`.
"$CXX" --sysroot="$WASI_SDK_PREFIX/share/wasi-sysroot" \
    -target "$TARGET_ARCH" \
    -O3 -std=c++17 \
    -fno-exceptions -fno-rtti \
    -D_WASI_EMULATED_MMAN \
    -DC10_USING_CUSTOM_GENERATED_MACROS \
    -DET_ENABLE_PROGRAM_VERIFICATION=0 \
    -DET_LOG_ENABLED=0 \
    -DET_MIN_LOG_LEVEL=Info \
    -DFLATBUFFERS_MAX_ALIGNMENT=1024 \
    -I "$EXECUTORCH_DIR/.." \
    -I "$EXECUTORCH_DIR/runtime/core/portable_type/c10" \
    -I "$EXECUTORCH_BUILD_DIR/include" \
    -I "$EXECUTORCH_BUILD_DIR/schema/include" \
    -I "$EXECUTORCH_DIR/third-party/flatbuffers/include" \
    -o "$OUT_DIR/mobilenet_webgpu_runner.wasm" \
    "$HERE/mobilenet_webgpu_runner.cpp" \
    "$HERE/eh_stubs.cpp" \
    -Wl,--whole-archive \
    "$EXECUTORCH_BUILD_DIR/libexecutorch.a" \
    "$EXECUTORCH_BUILD_DIR/kernels/portable/libportable_ops_lib.a" \
    "$EXECUTORCH_BUILD_DIR/backends/webgpu/libwebgpu_backend.a" \
    -Wl,--no-whole-archive \
    "$EXECUTORCH_BUILD_DIR/kernels/portable/libportable_kernels.a" \
    "$EXECUTORCH_BUILD_DIR/extension/module/libextension_module_static.a" \
    "$EXECUTORCH_BUILD_DIR/extension/tensor/libextension_tensor.a" \
    "$EXECUTORCH_BUILD_DIR/extension/data_loader/libextension_data_loader.a" \
    "$EXECUTORCH_BUILD_DIR/extension/flat_tensor/libextension_flat_tensor.a" \
    "$EXECUTORCH_BUILD_DIR/extension/named_data_map/libextension_named_data_map.a" \
    "$EXECUTORCH_BUILD_DIR/extension/runner_util/libextension_runner_util.a" \
    "$EXECUTORCH_BUILD_DIR/extension/evalue_util/libextension_evalue_util.a" \
    "$EXECUTORCH_BUILD_DIR/kernels/portable/cpu/util/libkernels_util_all_deps.a" \
    "$EXECUTORCH_BUILD_DIR/libexecutorch_core.a" \
    "$EXECUTORCH_BUILD_DIR/wasi_dawn_shim/libwasi_dawn_shim.a" \
    -lwasi-emulated-mman \
    -Wl,--allow-undefined \
    -Wl,--skip-wit-component \
    -Wl,--initial-memory=67108864 \
    -Wl,--max-memory=536870912 \
    -Wl,-z,stack-size=2097152

echo "wrote $OUT_DIR/mobilenet_webgpu_runner.wasm ($(du -h "$OUT_DIR/mobilenet_webgpu_runner.wasm" | cut -f1))"
