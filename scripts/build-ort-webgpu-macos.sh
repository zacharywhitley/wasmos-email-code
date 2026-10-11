#!/usr/bin/env bash
# Build ONNX Runtime from source on macOS with WebGPU EP enabled
# (Slice B.2 of the host:onnx-runtime execution-provider arc —
# see `docs/spec/host-onnx-runtime-execution-providers.md` §3.2).
#
# The prebuilt `download-binaries` ORT for macOS ships CoreML but
# NOT WebGPU (upstream picks the platform's most-native EP).  To
# get WebGPU on macOS, we source-build the fork with `--use_webgpu`
# which pulls Dawn as a submodule and links it as the WebGPU
# backend on Metal.
#
# Prerequisites:
#   * Xcode Command Line Tools (Apple clang ≥ 15) — required for
#     Dawn's C++20 features.
#   * CMake ≥ 3.28 (`brew install cmake`).
#   * Python 3.10+ with pip.
#   * The ORT fork checkout at `${ORT_SRC:-$HOME/git/onnxruntime-wasm}`.
#
# Build time: ~30 min on an M2 Max, ~60+ min on lesser hardware.
# The build consumes ~15 GB of scratch space (Dawn + ORT + all
# CMake artifacts).
#
# Output: `${OUT_DIR:-$HOME/.tegmentum/ort-webgpu-macos}/libonnxruntime.dylib`
# (plus the sibling `libonnxruntime.<version>.dylib` symlink).
# Point the cognition build at this via:
#   export ORT_DYLIB_PATH=$HOME/.tegmentum/ort-webgpu-macos/libonnxruntime.dylib
# and rebuild `wasmos-host-primitives-w48` with `--features
# webgpu-macos` (which turns on `ort/load-dynamic`).
#
# Slice B.2 status (2026-09-25): the build recipe is captured here.
# The cognition-side `webgpu-macos` feature landing waits until a
# maintainer runs this script and reports the exact link
# characteristics of the resulting dylib.

set -euo pipefail

: "${ORT_SRC:=$HOME/git/onnxruntime-wasm}"
: "${OUT_DIR:=$HOME/.tegmentum/ort-webgpu-macos}"
: "${CONFIG:=Release}"
: "${JOBS:=$(sysctl -n hw.ncpu 2>/dev/null || echo 8)}"

if [[ ! -d "$ORT_SRC/onnxruntime" ]]; then
    echo "error: ORT source not found at $ORT_SRC/onnxruntime" >&2
    echo "       set ORT_SRC to the fork checkout (currently expects" >&2
    echo "       the layout at ~/git/onnxruntime-wasm/onnxruntime/)." >&2
    exit 1
fi

if ! command -v cmake >/dev/null 2>&1; then
    echo "error: cmake not on PATH.  brew install cmake" >&2
    exit 1
fi
CMAKE_VERSION=$(cmake --version | head -1 | awk '{print $3}')
echo "==> cmake $CMAKE_VERSION"

if ! command -v python3 >/dev/null 2>&1; then
    echo "error: python3 not on PATH" >&2
    exit 1
fi
PYTHON_VERSION=$(python3 --version | awk '{print $2}')
echo "==> python $PYTHON_VERSION"

echo "==> Building ORT with --use_webgpu at $ORT_SRC (JOBS=$JOBS)"
cd "$ORT_SRC/onnxruntime"

# --build_shared_lib: emit libonnxruntime.dylib (vs static .a).
# --skip_tests: don't wire the unit-test suite — we only need the
#   dylib for cognition to link against.
# --parallel: use all cores.
# --config Release: production numerics + optimizations.
# --use_webgpu: enable the WebGPU EP; pulls Dawn as a submodule
#   and builds it inline.
# --skip_submodule_sync: don't clobber the fork's patch state —
#   Dawn will still resolve because it's declared in
#   CMakeLists.txt.  If your fork is a fresh clone, drop this flag
#   for the first run.
# --cmake_extra_defines FETCHCONTENT_TRY_FIND_PACKAGE_MODE=NEVER:
#   ORT's CMakeLists uses FetchContent for its own Abseil vendoring.
#   With `TRY_FIND_PACKAGE_MODE=OPT_IN` (cmake ≥ 3.28 default),
#   cmake tries `find_package(absl)` before falling back to fetch —
#   and if brew has installed abseil (via a sibling package like
#   googletest or protobuf), find_package succeeds and defines the
#   `absl::*` targets from the brew tree.  ORT then also declares
#   its own `absl::*` targets from FetchContent and cmake trips
#   "Some (but not all) targets in this export set were already
#   defined".  Forcing FetchContent to NEVER find_package first
#   makes ORT always use its bundled Abseil, avoiding the clash.
./build.sh \
    --config "$CONFIG" \
    --parallel "$JOBS" \
    --build_shared_lib \
    --skip_tests \
    --use_webgpu \
    --skip_submodule_sync \
    --cmake_extra_defines FETCHCONTENT_TRY_FIND_PACKAGE_MODE=NEVER

# The build lands artifacts under `build/MacOS/$CONFIG/`.
BUILD_OUT="$ORT_SRC/onnxruntime/build/MacOS/$CONFIG"
if [[ ! -f "$BUILD_OUT/libonnxruntime.dylib" ]]; then
    echo "error: expected $BUILD_OUT/libonnxruntime.dylib not found" >&2
    echo "       inspect $BUILD_OUT/ for what the build actually produced." >&2
    exit 1
fi

echo "==> Staging dylib to $OUT_DIR"
mkdir -p "$OUT_DIR"
# The build emits both `libonnxruntime.dylib` (symlink) and
# `libonnxruntime.<version>.dylib` (real file).  The wildcard glob
# `libonnxruntime.dylib*` on some shells expands to just the
# symlink, missing the versioned target — enumerate both
# explicitly so the staging is complete.
for f in "$BUILD_OUT"/libonnxruntime.dylib \
         "$BUILD_OUT"/libonnxruntime.[0-9]*.dylib; do
    if [[ -e "$f" ]]; then
        cp -a "$f" "$OUT_DIR/"
    fi
done

# Additionally stage Dawn's dylib if it's a separate artifact —
# some ORT build configs emit `libwebgpu_dawn.dylib` alongside.
if [[ -f "$BUILD_OUT/libwebgpu_dawn.dylib" ]]; then
    cp -a "$BUILD_OUT/libwebgpu_dawn.dylib" "$OUT_DIR/"
    echo "==> Also staged libwebgpu_dawn.dylib"
fi

echo
echo "==> Done."
echo "    Set: export ORT_DYLIB_PATH=$OUT_DIR/libonnxruntime.dylib"
echo "    Then rebuild wasmos-host-primitives-w48 with the"
echo "    webgpu-macos feature (see the crate's Cargo.toml, once"
echo "    Slice B.2 is landed cognition-side)."
