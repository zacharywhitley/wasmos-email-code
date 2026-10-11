#!/usr/bin/env bash
#
# Build the classical TensorFlow Lite C API library (`libtensorflowlite_c.a`)
# from the LiteRT umbrella repo under wasi-sdk (wasm32-wasip2). LiteRT
# analog of `~/git/executorch-wasm/scripts/build-wasi-sdk.sh`.
#
# ── Discipline mirrors scripts/build-tflite-c.sh (native build) ─────
#
# * patch 0001 (tflite/c/CMakeLists.txt layout fix) stays applied for
#   the duration of the build, reverted via `trap`
# * additional patches under `patches/litert/` applied in numeric order
# * separate BUILD_DIR from the native build — compiler flags differ,
#   the `.o` files are not compatible
# * warm FetchContent cache reuse via FETCHCONTENT_BASE_DIR
# * pre-populated tensorflow-src reuse via TENSORFLOW_SOURCE_DIR
#
# Usage:
#
#   bash scripts/build-wasi-sdk.sh                # cold or warm
#   bash scripts/build-wasi-sdk.sh --clean        # wipe BUILD_DIR
#   bash scripts/build-wasi-sdk.sh --with-xnnpack # attempt XNNPACK too
#   bash scripts/build-wasi-sdk.sh --threads      # wasm32-wasip1-threads
#                                                 # (real pthreads via
#                                                 # wasi-libc-pthread)
#
# The `--threads` flag switches to `cmake/litert/wasi-sdk-toolchain-threads.cmake`
# (target `wasm32-wasip1-threads`, real `libpthread.a`) and outputs to
# `$LITERT_SRC/cmake_build_wasi_sdk_threads/` — separate binary tree from
# the single-threaded variant so both can coexist. Sources are shared with
# both the native build and the single-thread wasi build via the same
# FETCHCONTENT_SOURCE_DIR pin scheme. Patch 0010 gates pthreadpool's real
# threaded impl on `PTHREADPOOL_WASI_THREADS=ON` (set by the threaded
# toolchain wrapper); patch 0006's shim-selection default still applies
# to the single-threaded variant.
#
# Env:
#   LITERT_SRC       LiteRT checkout root (default: $HOME/git/LiteRT)
#   BUILD_DIR        CMake binary dir. Default depends on --threads:
#                    off → $LITERT_SRC/cmake_build_wasi_sdk
#                    on  → $LITERT_SRC/cmake_build_wasi_sdk_threads
#   WASI_SDK_PREFIX  wasi-sdk install root (default: $HOME/wasi-sdk)
#   LITERT_DEPS_DIR  FetchContent binary tree (per-build; NOT shared with
#                    native). Default: $BUILD_DIR/_deps. Sharing this with
#                    the native tree overwrites native `.o`/.a with wasm
#                    equivalents — see Phase 3b findings §"Known caveat".
#                    Phase 3c isolates the `_deps/*-build/` trees per
#                    toolchain and shares sources via
#                    FETCHCONTENT_SOURCE_DIR_<UPPER> pins that point at
#                    the native tree's populated source dirs.
#   NATIVE_BUILD     native CMake build dir; source of the pre-populated
#                    per-dep source trees, patched at build time
#                    (default: $LITERT_SRC/cmake_build_c_api)
#   TENSORFLOW_SRC   pre-populated tensorflow-src to reuse
#                    (default: $NATIVE_BUILD/tensorflow-src)
#   HOST_TOOLS_DIR   directory containing the host-built `flatc`
#                    (default: $NATIVE_BUILD)
#   JOBS             parallel build jobs (default: 4)
#
# Output:
#
#   $BUILD_DIR/libtensorflowlite_c.a
set -euo pipefail

LITERT_SRC="${LITERT_SRC:-$HOME/git/LiteRT}"
WASI_SDK_PREFIX="${WASI_SDK_PREFIX:-$HOME/wasi-sdk}"
NATIVE_BUILD="${NATIVE_BUILD:-$LITERT_SRC/cmake_build_c_api}"
JOBS="${JOBS:-4}"

REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
PATCHES_DIR="$REPO_ROOT/patches/litert"

CLEAN=""
WITH_XNNPACK=0
VERBOSE=0
THREADS=0
for arg in "$@"; do
    case "$arg" in
        --clean|-c)      CLEAN=1 ;;
        --with-xnnpack)  WITH_XNNPACK=1 ;;
        --threads)       THREADS=1 ;;
        --verbose|-v)    VERBOSE=1 ;;
        --help|-h)
            sed -n '1,48p' "$0"
            exit 0
            ;;
        *)
            echo "unknown arg: $arg" >&2
            echo "run with --help" >&2
            exit 2
            ;;
    esac
done

# Toolchain + build-dir selection depends on --threads. Both variants
# share the source-pin scheme and revert-on-exit patch discipline; only
# the toolchain file and the default BUILD_DIR differ.
if [ "$THREADS" -eq 1 ]; then
    TOOLCHAIN_FILE="$REPO_ROOT/cmake/litert/wasi-sdk-toolchain-threads.cmake"
    BUILD_DIR="${BUILD_DIR:-$LITERT_SRC/cmake_build_wasi_sdk_threads}"
    TOOLCHAIN_TAG="wasm32-wasip1-threads"
else
    TOOLCHAIN_FILE="$REPO_ROOT/cmake/litert/wasi-sdk-toolchain.cmake"
    BUILD_DIR="${BUILD_DIR:-$LITERT_SRC/cmake_build_wasi_sdk}"
    TOOLCHAIN_TAG="wasm32-wasip2"
fi
# Per-build binary-only cache. Sources come from $NATIVE_BUILD via
# FETCHCONTENT_SOURCE_DIR_<UPPER> pins emitted below; binary outputs
# (`_deps/<dep>-build/*.o`, `libXNNPACK.a`, ...) stay in this build tree
# so a subsequent native `scripts/build-tflite-c.sh` never sees wasm
# objects in its own `_deps/`.
LITERT_DEPS_DIR="${LITERT_DEPS_DIR:-$BUILD_DIR/_deps}"
TENSORFLOW_SRC="${TENSORFLOW_SRC:-$NATIVE_BUILD/tensorflow-src}"
HOST_TOOLS_DIR="${HOST_TOOLS_DIR:-$NATIVE_BUILD}"

echo "==> toolchain: $TOOLCHAIN_TAG"
echo "==> build dir: $BUILD_DIR"

if [ ! -d "$LITERT_SRC/tflite/c" ]; then
    echo "LiteRT tflite/c/ tree not found at $LITERT_SRC/tflite/c" >&2
    exit 1
fi
if [ ! -x "$WASI_SDK_PREFIX/bin/clang" ]; then
    echo "wasi-sdk not found at $WASI_SDK_PREFIX" >&2
    echo "install wasi-sdk 33+ and set WASI_SDK_PREFIX" >&2
    exit 1
fi
if [ ! -f "$TOOLCHAIN_FILE" ]; then
    echo "toolchain file missing: $TOOLCHAIN_FILE" >&2
    exit 1
fi
if ! command -v git >/dev/null 2>&1; then
    echo "git not on PATH" >&2
    exit 1
fi

# ── patch apply/revert helpers ──────────────────────────────────────
#
# All numeric-prefixed patches in patches/litert/ get applied in order, reverted
# on any exit path so both $LITERT_SRC and $NATIVE_BUILD/<dep>/ stay clean.
#
# Patches may declare a target subdirectory via a `# X-Apply-In: <dep>`
# metadata comment on the first line. The <dep> is resolved to
# $NATIVE_BUILD/<dep>/ (e.g. `xnnpack`, `cpuinfo`, `pthreadpool-source`).
# Patches without the metadata apply at $LITERT_SRC (the LiteRT source tree).
#
# Apply mechanism: `cd <target> && git apply <patch>`. Works uniformly for
# git repos (xnnpack, cpuinfo, FXdiv-source) and non-git dirs
# (pthreadpool-source, FP16-source) because `git apply` is just a diff-
# applier — no repo required.
#
# Revert mechanism (per exit): iterate APPLIED_PATCHES in reverse, for each
# entry run `cd <target> && git apply --reverse <patch>`. Uniform for git
# and non-git targets, and idempotent — a partially-applied patch that
# didn't complete still won't accumulate residue because it was never
# added to APPLIED_PATCHES.

APPLIED_PATCHES=()    # parallel arrays: patch path
APPLIED_TARGETS=()    #                  target dir (absolute)

revert_patches() {
    local i
    for (( i=${#APPLIED_PATCHES[@]}-1 ; i>=0 ; i-- )) ; do
        local patch="${APPLIED_PATCHES[$i]}"
        local target="${APPLIED_TARGETS[$i]}"
        ( cd "$target" && git --git-dir=/dev/null apply --reverse "$patch" 2>/dev/null || true )
    done
}
trap revert_patches EXIT

# Derive the target dir for a patch:
# - if the patch's first line contains `# X-Apply-In: <dep>`, target is
#   $NATIVE_BUILD/<dep>/
# - else target is $LITERT_SRC/
patch_target() {
    local patch="$1"
    local first_line dep
    first_line="$(head -n1 "$patch")"
    if [[ "$first_line" =~ ^\#[[:space:]]*X-Apply-In:[[:space:]]*(.+)$ ]]; then
        dep="${BASH_REMATCH[1]}"
        # trim trailing whitespace
        dep="${dep%"${dep##*[![:space:]]}"}"
        printf '%s/%s' "$NATIVE_BUILD" "$dep"
    else
        printf '%s' "$LITERT_SRC"
    fi
}

apply_patch() {
    local patch="$1"
    local target
    target="$(patch_target "$patch")"

    if [ ! -d "$target" ]; then
        echo "!! $(basename "$patch"): target dir does not exist: $target" >&2
        echo "   (populate the warm cache via scripts/build-tflite-c.sh first)" >&2
        exit 1
    fi

    # NOTE: --git-dir=/dev/null forces git to treat the target as a bare
    # working tree with no surrounding repo. Without it, `git apply`
    # silently skips ("Skipped patch 'X'") for files whose target dir is
    # UNTRACKED inside an enclosing git repo — which is the case for the
    # native LiteRT tree at $NATIVE_BUILD/pthreadpool-source/ (the
    # containing $NATIVE_BUILD is `??` in LiteRT's index). Only visible
    # difference from the caller's POV is that the patch actually applies.
    if ( cd "$target" && git --git-dir=/dev/null apply --check "$patch" 2>/dev/null ); then
        echo "==> applying $(basename "$patch") in $(basename "$target")/"
        ( cd "$target" && git --git-dir=/dev/null apply "$patch" )
        APPLIED_PATCHES+=("$patch")
        APPLIED_TARGETS+=("$target")
    elif ( cd "$target" && git --git-dir=/dev/null apply --check --reverse "$patch" 2>/dev/null ); then
        echo "==> $(basename "$patch") already applied in $(basename "$target")/ — noted, not re-applying"
        # still record so the revert on exit sees a consistent view
        APPLIED_PATCHES+=("$patch")
        APPLIED_TARGETS+=("$target")
    else
        echo "!! $(basename "$patch") neither applies nor reverse-applies in $target" >&2
        echo "   inspect the affected files manually; bailing" >&2
        exit 1
    fi
}

# Enumerate patches. All patches under patches/litert/[0-9][0-9][0-9][0-9]-*.patch
# get applied in numeric order. Patches with an X-Apply-In: header need the
# warm cache populated at $NATIVE_BUILD; patches without it apply directly
# to $LITERT_SRC. $NATIVE_BUILD is set above under the per-build cache
# section.
#
# Phase 5.2 refinement: patches whose X-Apply-In target is `xnnpack` (i.e.
# patches to XNNPACK's own CMakeLists / sources) are skipped when
# --with-xnnpack is off, because those patches only affect XNNPACK
# compilation and XNNPACK isn't being built. This lets `--threads` (without
# `--with-xnnpack`) proceed even if an unrelated in-progress edit has
# temporarily corrupted an xnnpack-only patch. Patches targeting
# pthreadpool-source, cpuinfo, and the LiteRT source tree still apply
# unconditionally because those trees are pulled in the base build too
# (pthreadpool via TFLite's DownloadPThreadPool; cpuinfo via ruy_cpuinfo;
# LiteRT tree contains the C API sources).

should_apply_patch() {
    local patch="$1"
    local first_line
    first_line="$(head -n1 "$patch")"
    if [[ "$first_line" =~ ^\#[[:space:]]*X-Apply-In:[[:space:]]*(.+)$ ]]; then
        local dep="${BASH_REMATCH[1]}"
        dep="${dep%"${dep##*[![:space:]]}"}"
        if [ "$dep" = "xnnpack" ] && [ "$WITH_XNNPACK" -ne 1 ]; then
            return 1
        fi
    fi
    return 0
}

for patch in "$PATCHES_DIR"/[0-9][0-9][0-9][0-9]-*.patch; do
    [ -f "$patch" ] || continue
    if ! should_apply_patch "$patch"; then
        echo "==> skipping $(basename "$patch") (xnnpack-only, --with-xnnpack off)"
        continue
    fi
    apply_patch "$patch"
done

# ── build-dir setup ────────────────────────────────────────────────

if [ -n "$CLEAN" ] && [ -d "$BUILD_DIR" ]; then
    echo "==> wiping $BUILD_DIR"
    rm -rf "$BUILD_DIR"
fi
mkdir -p "$BUILD_DIR"

# The prior Phase 2/2.5b native build ran against `-S tflite/c`; if a
# stale native CMakeCache is present it'll clobber our toolchain
# selection. Guard against wrong-source-dir cache confusion.
if [ -f "$BUILD_DIR/CMakeCache.txt" ]; then
    if ! grep -q "CMAKE_TOOLCHAIN_FILE:.*wasi-sdk-toolchain.cmake" "$BUILD_DIR/CMakeCache.txt" 2>/dev/null; then
        echo "==> stale non-wasi CMakeCache detected; wiping cache-only state"
        rm -f "$BUILD_DIR/CMakeCache.txt"
        rm -rf "$BUILD_DIR/CMakeFiles"
    fi
fi

# ── FetchContent: per-build binary tree, sources shared with native ─
#
# Phase 3c isolation strategy. Two axes:
#
# 1. `FETCHCONTENT_BASE_DIR = $BUILD_DIR/_deps` (per-build). Every
#    `_deps/<dep>-build/` (native `.a`s under native's tree; wasm `.a`s
#    under this build's) stays in its own binary tree. This ends the
#    "wasi build overwrites native `_deps/*-build/`" cross-contamination
#    documented in Phase 3b findings.
#
# 2. `FETCHCONTENT_SOURCE_DIR_<UPPER>=$NATIVE_BUILD/<dep>` for every
#    FetchContent-declared dep LiteRT pulls. Sources — including any
#    patches we applied in the apply loop above — stay shared with
#    the native tree; each toolchain reads the same patched source,
#    only its compile output diverges. Sidesteps re-download (~34 MB)
#    and re-clone across builds.
#
# The `_deps/<dep>-subbuild/` metadata regenerates cheaply per build;
# with source pins in place, FetchContent short-circuits the git-clone
# populate step entirely (populate sees SOURCE_DIR already set and
# skips download). No FETCHCONTENT_UPDATES_DISCONNECTED needed either.
#
# Set of pinned deps is the observed populated set of a LiteRT
# `--with-xnnpack` native build (`ls $NATIVE_BUILD/_deps/`) minus
# `tensorflow` (already supplied via -DTENSORFLOW_SOURCE_DIR). All
# 11 deps declared via OverridableFetchContent_Declare that fire in
# the base + XNNPACK-on configuration.

FETCHCONTENT_ARGS=()
FETCHCONTENT_ARGS+=("-DFETCHCONTENT_BASE_DIR=$LITERT_DEPS_DIR")

# Enumerate ALL FetchContent deps LiteRT pulls that need source pins.
# Left of ':' is the FetchContent name uppercased (CMake convention for
# FETCHCONTENT_SOURCE_DIR_<uppercaseName>); right is the source dir
# under $NATIVE_BUILD (all populated top-level under $NATIVE_BUILD/
# because LiteRT's OverridableFetchContent_Declare overrides
# SOURCE_DIR to ${CMAKE_BINARY_DIR}/<dep>).
FC_DEPS=(
    ABSEIL-CPP:abseil-cpp
    CPUINFO:cpuinfo
    EIGEN:eigen
    FARMHASH:farmhash
    FFT2D:fft2d
    FLATBUFFERS:flatbuffers
    GEMMLOWP:gemmlowp
    ML_DTYPES:ml_dtypes
    PROTOBUF:protobuf
    RUY:ruy
    XNNPACK:xnnpack
)
missing_fc_pins=()
for fc_pin in "${FC_DEPS[@]}"; do
    upper="${fc_pin%%:*}"
    dep="${fc_pin##*:}"
    if [ -d "$NATIVE_BUILD/$dep" ]; then
        FETCHCONTENT_ARGS+=("-DFETCHCONTENT_SOURCE_DIR_${upper}=$NATIVE_BUILD/$dep")
    else
        missing_fc_pins+=("$dep")
    fi
done
if [ ${#missing_fc_pins[@]} -gt 0 ]; then
    echo "==> WARNING: native source dirs missing for: ${missing_fc_pins[*]}" >&2
    echo "    FetchContent will re-download those; run scripts/build-tflite-c.sh" >&2
    echo "    once to warm the shared source cache at $NATIVE_BUILD/" >&2
fi

# ── per-dep source-dir symlinks (non-FetchContent deps only) ───────
#
# FetchContent-declared deps (abseil, xnnpack, cpuinfo, ...) are handled
# via FETCHCONTENT_SOURCE_DIR_<UPPER> pins above — no symlinks needed.
#
# The remaining `*-source` and header-only trees are populated by
# non-FetchContent mechanisms:
#   * `pthreadpool-source`, `FP16-source` — tflite/cmake/Download*.cmake
#     `configure_file … execute_process(cmake)` dance, source dir path
#     is `${CMAKE_BINARY_DIR}/<name>-source` (per-build). We pin
#     PTHREADPOOL_SOURCE_DIR / FP16_SOURCE_DIR at cmake configure time
#     to skip re-download; symlinks let the wrappers still find them at
#     their canonical build-dir paths in case other code references them.
#   * `FXdiv-source`, `kleidiai-source` — nested downloads from
#     pthreadpool's / XNNPACK's own CMakeLists. Symlink so the nested
#     download step short-circuits (destination already exists).
if [ -d "$NATIVE_BUILD" ]; then
    for dep in FP16-source FXdiv-source kleidiai-source pthreadpool-source; do
        src="$NATIVE_BUILD/$dep"
        if [ ! -d "$src" ]; then
            continue
        fi
        dst="$BUILD_DIR/$dep"
        if [ ! -e "$dst" ]; then
            ln -sfn "$src" "$dst"
        fi
    done
fi

# ── tensorflow-src reuse (962 MB) ──────────────────────────────────

TF_ARGS=()
if [ -d "$TENSORFLOW_SRC" ] && [ -f "$TENSORFLOW_SRC/tensorflow/BUILD" ]; then
    echo "==> reusing tensorflow-src at $TENSORFLOW_SRC (skips 962 MB fetch)"
    TF_ARGS+=("-DTENSORFLOW_SOURCE_DIR=$TENSORFLOW_SRC")
else
    echo "==> WARNING: no warm tensorflow-src at $TENSORFLOW_SRC" >&2
    echo "    first-time build will git-shallow-clone tensorflow (~962 MB)." >&2
fi

# ── host-built `flatc` for cross-compilation ───────────────────────
#
# tflite/CMakeLists.txt @ L96-L114 detects CMAKE_CROSSCOMPILING (set by
# the wasi-sdk toolchain) and requires a host-built flatc — because a
# wasm-built flatc cannot be `execute_process`d during configure.
# We reuse the native build's flatc under HOST_TOOLS_DIR.
HOST_TOOLS_ARGS=()
if [ -x "$HOST_TOOLS_DIR/flatbuffers-flatc/bin/flatc" ]; then
    echo "==> reusing host flatc at $HOST_TOOLS_DIR/flatbuffers-flatc/bin/flatc"
    HOST_TOOLS_ARGS+=("-DTFLITE_HOST_TOOLS_DIR=$HOST_TOOLS_DIR")
else
    echo "!! host flatc missing at $HOST_TOOLS_DIR/flatbuffers-flatc/bin/flatc" >&2
    echo "   run scripts/build-tflite-c.sh first to bootstrap the native flatc" >&2
    exit 1
fi

# ── configure ──────────────────────────────────────────────────────

CMAKE_ARGS=(
    -DCMAKE_TOOLCHAIN_FILE="$TOOLCHAIN_FILE"
    -DWASI_SDK_PREFIX="$WASI_SDK_PREFIX"
    -DCMAKE_BUILD_TYPE=Release
    # 2026-08-27: NEGATIVE result recorded. `-O3 -flto` was tried
    # against the wasi-sdk baseline `-O2` and REGRESSED warm-median
    # LiteRT-adopt-xnnpack MobileNetV2 inference by ~9-12 ms
    # (71 ms → 80 ms, best of 3 runs each config). Suspected cause:
    # LTO's cross-module inlining disrupts XNNPACK's hand-tuned
    # SIMD microkernel register/call boundaries. XNNPACK community
    # has noted similar losses on ARM.
    #
    # Revert kept the default `-O2` behaviour (wasi-sdk Release
    # default); don't re-attempt without a mechanism to gate LTO
    # OFF for XNNPACK's microkernel translation units.
    # wasi-libc quirks the toolchain wrapper compensates for:
    #   * Abseil's examine_stack.cc pulls in <csignal>
    #     → -D_WASI_EMULATED_SIGNAL + -lwasi-emulated-signal
    #   * TFLite's logging.cc / profiling calls clock_gettime with
    #     CLOCK_PROCESS_CPUTIME_ID
    #     → -D_WASI_EMULATED_PROCESS_CLOCKS + -lwasi-emulated-process-clocks
    #   * TFLite's logging / MMAP-adjacent code calls getpid()
    #     → -D_WASI_EMULATED_GETPID + -lwasi-emulated-getpid
    # These are wasi-sdk-shipped shims (not source patches); linkage
    # remains under wasi-sdk's control. See cmake/litert/wasi-sdk-toolchain.cmake.
    -DLITERT_WASI_EMULATE_SIGNAL=ON
    -DLITERT_WASI_EMULATE_PROCESS_CLOCKS=ON
    -DLITERT_WASI_EMULATE_GETPID=ON
    # wasi-sdk-p2 has no dynamic linker; STATIC is the only viable form.
    -DTFLITE_C_BUILD_SHARED_LIBS=OFF
    -DTFLITE_ENABLE_INSTALL=OFF
    # File-backed mmap allocator requires <sys/mman.h> — swap to the
    # `mmap_allocation_disabled.cc` codepath (read-into-buffer) so we
    # don't need `-lwasi-emulated-mman` linkage. LiteRT gates this
    # cleanly via a source-list filter in tflite/CMakeLists.txt @ L740.
    -DTFLITE_ENABLE_MMAP=OFF
    # Ruy is a portable CPU GEMM library; builds cleanly on wasm.
    -DTFLITE_ENABLE_RUY=ON
    # GPU delegate is Vulkan/OpenGL/OpenCL; not on our wasi path.
    -DTFLITE_ENABLE_GPU=OFF
    # NNAPI is Android-only.
    -DTFLITE_ENABLE_NNAPI=OFF
)

if [ "$WITH_XNNPACK" -eq 1 ]; then
    CMAKE_ARGS+=(-DTFLITE_ENABLE_XNNPACK=ON)
    # Skip the DownloadFP16 / DownloadPThreadPool cmake sub-invocations by
    # pinning the SOURCE_DIRs at configure time. Both dirs are already
    # populated in the native build's cmake_build_c_api/ and symlinked into
    # $BUILD_DIR/{FP16-source,pthreadpool-source}/ above. Without these
    # pins, tflite/CMakeLists.txt's `configure_file … execute_process(cmake)`
    # dance re-runs the download-then-extract step every configure, and the
    # extract step fatals on macOS if the destination isn't pristine (Phase 3
    # findings §"XNNPACK deferred"). Pinning SOURCE_DIR makes CMake short-
    # circuit that whole block.
    for src_pin in FP16_SOURCE_DIR:FP16-source \
                   PTHREADPOOL_SOURCE_DIR:pthreadpool-source; do
        var="${src_pin%%:*}"
        dir="${src_pin##*:}"
        if [ -d "$BUILD_DIR/$dir" ]; then
            CMAKE_ARGS+=("-D${var}=$BUILD_DIR/$dir")
        else
            echo "!! --with-xnnpack: expected $BUILD_DIR/$dir to be populated" >&2
            echo "   (run scripts/build-tflite-c.sh first for the warm cache)" >&2
            exit 1
        fi
    done
    # Turn off XNNPACK's own test/bench targets so cmake doesn't reach for
    # googletest / googlebenchmark under wasi-sdk (both would fatal on the
    # network fetch and are unrelated to the runtime deliverable).
    CMAKE_ARGS+=(
        -DXNNPACK_BUILD_TESTS=OFF
        -DXNNPACK_BUILD_BENCHMARKS=OFF
    )
    # XNNPACK weight-cache file-mapping path uses mmap(MAP_SHARED, file_fd)
    # in tflite/delegates/xnnpack/mmap_handle.cc; wasi-libc's <sys/mman.h>
    # #error's without _WASI_EMULATED_MMAN and the emulation shim can't
    # back MAP_SHARED. LiteRT already ships XNNPACK_CACHE_NO_FILE_MAPPING_FOR_DEBUG
    # as an escape hatch that routes those paths through new[]/delete[]/Read.
    # Patch 0009 additionally gates the top-of-file <sys/mman.h> include on
    # the same define so the header include doesn't fire. The toolchain
    # wrapper option adds -DXNNPACK_CACHE_NO_FILE_MAPPING_FOR_DEBUG to
    # CMAKE_{C,CXX}_FLAGS_INIT (which try_compile / check_include_file probes
    # honor) rather than passing it via -DCMAKE_C_FLAGS= (which would
    # override rather than extend the toolchain's flag set).
    CMAKE_ARGS+=(
        -DLITERT_XNNPACK_NO_FILE_MAPPING=ON
    )
    # Phase 5.1 (2026-08-23). Disable XNNPACK's WASM Relaxed SIMD FP16
    # microkernels: the ukernels emit SIMD-prefix opcode 0xfd 0x13f
    # (WebAssembly half-precision proposal, phase 2/3) which wasm-tools
    # 1.254 / wasmtime 47 reject at component validation. With this OFF,
    # `src/configs/unary-elementwise-config.c` falls back to the
    # `f16-f32acc-*-wasmrelaxedsimd` kernels (fp32 accumulator variants
    # that compile without -mfp16). Companion piece to patch 0003's
    # `(d)` (no -mfp16 in the WASI arm) and `(e)` (filter the fp16
    # wasmrelaxedsimd source files from the microkernel-prod archive).
    # Reverse when wasmtime accepts opcode 0xfd 0x13f.
    CMAKE_ARGS+=(
        -DXNNPACK_ENABLE_WASMRELAXEDSIMDFP16=OFF
    )
else
    # First-pass build: disable XNNPACK to isolate the base surface.
    # XNNPACK's pthreadpool spawns threads at delegate init — wasi-sdk-p2
    # doesn't ship pthread_create. Enable as a second pass via
    # --with-xnnpack once the base build passes.
    CMAKE_ARGS+=(-DTFLITE_ENABLE_XNNPACK=OFF)
fi

CMAKE_ARGS+=("${FETCHCONTENT_ARGS[@]}" "${TF_ARGS[@]}" "${HOST_TOOLS_ARGS[@]}")

if [ "$VERBOSE" -eq 1 ]; then
    echo "==> cmake -S $LITERT_SRC/tflite/c -B $BUILD_DIR"
    for a in "${CMAKE_ARGS[@]}"; do printf '    %s\n' "$a"; done
fi

echo "==> configure ($BUILD_DIR)"
cmake -S "$LITERT_SRC/tflite/c" -B "$BUILD_DIR" "${CMAKE_ARGS[@]}"

echo "==> build tensorflowlite_c (j=$JOBS)"
cmake --build "$BUILD_DIR" --target tensorflowlite_c -j "$JOBS"

if [ "$WITH_XNNPACK" -eq 1 ]; then
    # tensorflowlite_c is a static archive that does NOT bundle its
    # transitive-dep archives (that's how CMake handles cross-library
    # static linking: each .a stays independent, the consumer wires
    # them together at the final link). Force-build the XNNPACK-lane
    # deliverables so a wasm-side consumer can `-lXNNPACK -lpthreadpool
    # -lxnnpack-delegate` alongside `-ltensorflowlite_c`. All are
    # verified `file format wasm` in the ==> verify step below.
    echo "==> build XNNPACK-lane deliverables (j=$JOBS)"
    cmake --build "$BUILD_DIR" \
          --target XNNPACK pthreadpool xnnpack-delegate \
          -j "$JOBS"
fi

# ── verify + report ────────────────────────────────────────────────

echo
echo "==> done"

OBJDUMP="$WASI_SDK_PREFIX/bin/llvm-objdump"
NM="$WASI_SDK_PREFIX/bin/llvm-nm"

verify_wasm_archive() {
    local lib="$1"
    if [ ! -e "$lib" ]; then
        echo "  MISSING: $lib" >&2
        return 1
    fi
    printf "  built: %s (%s)\n" "$lib" "$(du -h "$lib" | awk '{print $1}')"
    if [ -x "$OBJDUMP" ]; then
        local hdrs
        hdrs="$("$OBJDUMP" -h "$lib" 2>/dev/null | head -30 || true)"
        if ! printf '%s\n' "$hdrs" | grep -q 'file format wasm'; then
            echo "    WARNING: archive not wasm-format?" >&2
            return 2
        fi
    fi
    return 0
}

# Always-required base-build deliverables.
verify_wasm_archive "$BUILD_DIR/libtensorflowlite_c.a" || exit 1
verify_wasm_archive "$BUILD_DIR/tensorflow-lite/libtensorflow-lite.a" || exit 1

if [ "$WITH_XNNPACK" -eq 1 ]; then
    # XNNPACK-lane deliverable locations.
    #
    # `libpthreadpool.a` lands under `$BUILD_DIR/pthreadpool/` and
    # `libxnnpack-delegate.a` under `$BUILD_DIR/tensorflow-lite/` — both
    # are subdirectories tflite adds via `add_subdirectory(... pthreadpool)`
    # / the `tensorflow-lite` module, so their binary trees live under
    # this configure's `$BUILD_DIR`.
    #
    # `libXNNPACK.a` is different: XNNPACK is pulled in via FetchContent,
    # so its binary tree lands under `${FETCHCONTENT_BASE_DIR}/xnnpack-build/`.
    # Phase 3c pins FETCHCONTENT_BASE_DIR to $BUILD_DIR/_deps (per-build),
    # so libXNNPACK.a stays local to this wasi build — never overwrites the
    # native `_deps/xnnpack-build/libXNNPACK.a`.
    XNNPACK_LIB="$LITERT_DEPS_DIR/xnnpack-build/libXNNPACK.a"
    PTHREADPOOL_LIB="$BUILD_DIR/pthreadpool/libpthreadpool.a"
    verify_wasm_archive "$XNNPACK_LIB" || exit 1
    verify_wasm_archive "$PTHREADPOOL_LIB" || exit 1
    verify_wasm_archive "$BUILD_DIR/tensorflow-lite/libxnnpack-delegate.a" || exit 1

    # Sanity-check: XNNPACK symbols should actually be present in the
    # library (not just a stub archive from a link-failure). Expect
    # thousands of xnn_* symbols.
    if [ -x "$NM" ]; then
        XNN_SYMS="$("$NM" "$XNNPACK_LIB" 2>/dev/null | grep -ic '\bxnn_' || true)"
        printf "  XNNPACK symbol count: %s\n" "$XNN_SYMS"
        if [ "${XNN_SYMS:-0}" -lt 100 ]; then
            echo "    WARNING: XNNPACK archive suspiciously small on symbols" >&2
        fi
    fi

    # pthreadpool source-list sanity. The single-threaded shim variant
    # (`shim.c.o`) and the real threads variant (`portable-api.c.o` +
    # `memory.c.o` + `pthreads.c.o`) are mutually exclusive per patch
    # 0006 + patch 0010. Verify the archive contains the expected
    # objects for the chosen $THREADS mode via `llvm-ar t`.
    AR="$WASI_SDK_PREFIX/bin/llvm-ar"
    if [ -x "$AR" ]; then
        PTH_MEMBERS="$("$AR" t "$PTHREADPOOL_LIB" 2>/dev/null || true)"
        if [ "$THREADS" -eq 1 ]; then
            if printf '%s\n' "$PTH_MEMBERS" | grep -qE 'pthreads\.c\.o'; then
                printf "  libpthreadpool.a: pthreads.c.o present — real threaded impl OK\n"
            else
                echo "!! libpthreadpool.a lacks pthreads.c.o under --threads" >&2
                echo "   (patch 0010 gate or PTHREADPOOL_WASI_THREADS cache-var wrong)" >&2
                printf '   members: %s\n' "$PTH_MEMBERS" >&2
                exit 1
            fi
        else
            if printf '%s\n' "$PTH_MEMBERS" | grep -qE 'shim\.c\.o'; then
                printf "  libpthreadpool.a: shim.c.o present — single-thread shim OK\n"
            else
                echo "!! libpthreadpool.a lacks shim.c.o under single-thread build" >&2
                exit 1
            fi
        fi
    fi
fi
