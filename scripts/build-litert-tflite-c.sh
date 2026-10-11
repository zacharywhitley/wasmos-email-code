#!/usr/bin/env bash
#
# Build the classical TensorFlow Lite C API library from the LiteRT
# umbrella repo. Produces `libtensorflowlite_c.{dylib,so}` suitable
# for pointing `LITERT_LIB_DIR` at when building
# `litert-runtime-native`.
#
# ── LiteRT-layout patch ─────────────────────────────────────────────
#
# LiteRT's `tflite/c/CMakeLists.txt` was authored for the TF monorepo
# layout (`tensorflow/lite/c/`) and its `TF_SOURCE_DIR` /
# `TFLITE_SOURCE_DIR` derivations are wrong for the LiteRT layout
# (`tflite/c/` at repo root). We apply
# `patches/litert/0001-tflite-c-cmakelists-litert-layout.patch` before
# configure and revert on exit so `$LITERT_SRC` stays clean.
#
# ── Dep-cache warm ──────────────────────────────────────────────────
#
# The classical `tflite/c` project pulls in the whole interpreter via
# `add_subdirectory(${TFLITE_SOURCE_DIR})`, which FetchContent-pulls
# ~1.5 GB of transitive deps (Abseil, Eigen, XNNPACK, Ruy, FP16,
# farmhash, fft2d, FlatBuffers, cpuinfo, ...). We reuse the warm
# `_deps/` cache produced by prior configure runs via
# `FETCHCONTENT_BASE_DIR`. Set `LITERT_DEPS_DIR` to override; defaults
# to `$LITERT_SRC/cmake_build_c_api/_deps` (which the initial Phase 2
# probe populated).
#
# Usage:
#
#   bash scripts/build-tflite-c.sh                      # cold or warm
#   bash scripts/build-tflite-c.sh --clean              # wipe BUILD_DIR
#   BUILD_DIR=/some/path bash scripts/build-tflite-c.sh # override dir
#
# Env:
#   LITERT_SRC       LiteRT checkout root (default: $HOME/git/LiteRT)
#   BUILD_DIR        CMake binary dir (default: $LITERT_SRC/cmake_build_c_api_v2)
#   LITERT_DEPS_DIR  FetchContent cache to share
#                    (default: $LITERT_SRC/cmake_build_c_api/_deps)
#   JOBS             parallel build jobs (default: 4)
#   TFLITE_ENABLE_XNNPACK
#                    ON (default) to bundle the XNNPACK CPU delegate.
#                    Turn OFF to fall back to the reference-kernels-
#                    only build (smaller but slower).
#
# Output:
#
#   Sets $BUILD_DIR/libtensorflowlite_c.{dylib,so} — point
#   `LITERT_LIB_DIR` at $BUILD_DIR when building the runtime crate:
#
#     LITERT_LIB_DIR=/path/to/BUILD_DIR \
#       cargo build --release -p litert-runtime-native

set -euo pipefail

LITERT_SRC="${LITERT_SRC:-$HOME/git/LiteRT}"
BUILD_DIR="${BUILD_DIR:-$LITERT_SRC/cmake_build_c_api}"
LITERT_DEPS_DIR="${LITERT_DEPS_DIR:-$BUILD_DIR/_deps}"
JOBS="${JOBS:-4}"
TFLITE_ENABLE_XNNPACK="${TFLITE_ENABLE_XNNPACK:-ON}"

REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
PATCH_FILE="$REPO_ROOT/patches/litert/0001-tflite-c-cmakelists-litert-layout.patch"
PATCHED_FILE="tflite/c/CMakeLists.txt"

CLEAN=""
for arg in "$@"; do
    case "$arg" in
        --clean|-c) CLEAN=1 ;;
        --help|-h)
            sed -n '1,50p' "$0"
            exit 0
            ;;
        *)
            echo "unknown arg: $arg" >&2
            echo "run with --help" >&2
            exit 2
            ;;
    esac
done

if [ ! -d "$LITERT_SRC/tflite/c" ]; then
    echo "LiteRT tflite/c/ tree not found at $LITERT_SRC/tflite/c" >&2
    echo "clone google-ai-edge/LiteRT to \$LITERT_SRC first (or set LITERT_SRC)" >&2
    exit 1
fi

if [ ! -f "$PATCH_FILE" ]; then
    echo "patch missing: $PATCH_FILE" >&2
    exit 1
fi

if ! command -v git >/dev/null 2>&1; then
    echo "git not on PATH" >&2
    exit 1
fi

# Apply the LiteRT-layout patch. Revert on any exit path so $LITERT_SRC
# stays clean between builds.
apply_patch() {
    ( cd "$LITERT_SRC" && git apply "$PATCH_FILE" )
}
revert_patch() {
    ( cd "$LITERT_SRC" && git checkout -- "$PATCHED_FILE" 2>/dev/null || true )
}
if ( cd "$LITERT_SRC" && git apply --check "$PATCH_FILE" 2>/dev/null ); then
    echo "==> applying $PATCH_FILE"
    apply_patch
    trap revert_patch EXIT
else
    echo "==> patch pre-check failed; assuming already applied or upstream changed" >&2
    if ! ( cd "$LITERT_SRC" && git apply --check --reverse "$PATCH_FILE" 2>/dev/null ); then
        echo "    NOT reversible either — bailing out (inspect $PATCHED_FILE manually)" >&2
        exit 1
    fi
    echo "    reverse-apply check passed — patch is already applied; will not revert on exit"
fi

if [ -n "$CLEAN" ] && [ -d "$BUILD_DIR" ]; then
    echo "==> wiping $BUILD_DIR"
    rm -rf "$BUILD_DIR"
fi

mkdir -p "$BUILD_DIR"

# The prior Phase 2 configure ran against `-S tflite`; its CMakeCache
# pins that source dir. Wipe CMakeCache + CMakeFiles so the fresh
# `-S tflite/c` configure runs cleanly, while preserving
# `_deps/` (~1.5 GB) and `tensorflow-src/` (~962 MB) that the earlier
# run downloaded — those are keyed on names/URLs, not `-S`.
if [ -f "$BUILD_DIR/CMakeCache.txt" ] && ! grep -q "CMAKE_HOME_DIRECTORY:INTERNAL=$LITERT_SRC/tflite/c" "$BUILD_DIR/CMakeCache.txt" 2>/dev/null; then
    echo "==> stale CMakeCache detected (was configured against a different -S), wiping cache-only state"
    rm -f "$BUILD_DIR/CMakeCache.txt"
    rm -rf "$BUILD_DIR/CMakeFiles"
fi

FETCHCONTENT_ARGS=()
if [ -d "$LITERT_DEPS_DIR" ]; then
    echo "==> reusing FetchContent cache at $LITERT_DEPS_DIR"
    FETCHCONTENT_ARGS+=("-DFETCHCONTENT_BASE_DIR=$LITERT_DEPS_DIR")
else
    echo "==> WARNING: no warm _deps cache at $LITERT_DEPS_DIR" >&2
    echo "    first-time build will download ~1.5 GB of transitive deps." >&2
fi

echo "==> configure ($BUILD_DIR)"
cmake -S "$LITERT_SRC/tflite/c" -B "$BUILD_DIR" \
      -DCMAKE_BUILD_TYPE=Release \
      -DTFLITE_ENABLE_XNNPACK="$TFLITE_ENABLE_XNNPACK" \
      -DTFLITE_ENABLE_RUY=ON \
      -DTFLITE_C_BUILD_SHARED_LIBS=ON \
      -DTFLITE_ENABLE_INSTALL=OFF \
      "${FETCHCONTENT_ARGS[@]}"

echo "==> build tensorflowlite_c (j=$JOBS)"
cmake --build "$BUILD_DIR" --target tensorflowlite_c -j "$JOBS"

echo
echo "==> done"
if [ -e "$BUILD_DIR/libtensorflowlite_c.dylib" ]; then
    printf "  built: %s (%s)\n" \
        "$BUILD_DIR/libtensorflowlite_c.dylib" \
        "$(du -h "$BUILD_DIR/libtensorflowlite_c.dylib" | awk '{print $1}')"
elif [ -e "$BUILD_DIR/libtensorflowlite_c.so" ]; then
    printf "  built: %s (%s)\n" \
        "$BUILD_DIR/libtensorflowlite_c.so" \
        "$(du -h "$BUILD_DIR/libtensorflowlite_c.so" | awk '{print $1}')"
else
    echo "  WARNING: no libtensorflowlite_c.{so,dylib} in $BUILD_DIR" >&2
    exit 1
fi
echo
echo "  next: export LITERT_LIB_DIR=$BUILD_DIR"
echo "        cargo build --release -p litert-runtime-native"
