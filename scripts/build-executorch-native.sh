#!/usr/bin/env bash
# scripts/build-executorch-native.sh — build ExecuTorch as a native
# (host-triple) static library set for the image-classify-executorch-*
# and executorch aggregator legs.
#
# Peer clone: $HOME/git/executorch/  (recursive submodules required).
#
# What this landing produces:
#   $HOME/git/executorch/cmake-out/
#     libexecutorch.a
#     libexecutorch_core.a
#     backends/xnnpack/libxnnpack_backend.a
#     backends/apple/coreml/libcoremldelegate.a          (macOS only)
#     configurations/liboptimized_native_cpu_ops_lib.a
#     kernels/portable/liboptimized_portable_kernels.a
#     ... + siblings that executorch-runtime-native/build.rs picks up
#
# Downstream: setup-env.sh probes for this layout and exports
# `EXECUTORCH_RS_EXECUTORCH_LIB_DIR=$HOME/git/executorch/cmake-out`.
#
# Recipe traced from docs/host-executorch-runtime-plan.md §5.3
# (2026-08-11).
#
# ── Env vars ────────────────────────────────────────────────────────
#
#   EXECUTORCH_ROOT   optional; defaults to $HOME/git/executorch
#   EXECUTORCH_BUILD_DIR
#                     optional; defaults to $EXECUTORCH_ROOT/cmake-out
#                     — this is where the .a files land + what
#                     downstream cargo builds point EXECUTORCH_RS_*
#                     at.
#   JOBS              optional; defaults to CPU count.
#
# ── Usage ───────────────────────────────────────────────────────────
#
#   bash scripts/build-executorch-native.sh           # first-time
#   bash scripts/build-executorch-native.sh --clean   # nuke + rebuild
#
# ~15-30 min on Apple Silicon depending on cores.

set -euo pipefail

EXECUTORCH_ROOT="${EXECUTORCH_ROOT:-$HOME/git/executorch}"
EXECUTORCH_BUILD_DIR="${EXECUTORCH_BUILD_DIR:-$EXECUTORCH_ROOT/cmake-out}"
JOBS="${JOBS:-$(sysctl -n hw.ncpu 2>/dev/null || nproc 2>/dev/null || echo 4)}"

CLEAN=0
for arg in "$@"; do
    case "$arg" in
        --clean)       CLEAN=1 ;;
        --help|-h)     sed -n '1,45p' "$0"; exit 0 ;;
        *) echo "unknown arg: $arg (try --help)" >&2; exit 2 ;;
    esac
done

if [ ! -d "$EXECUTORCH_ROOT" ]; then
    cat >&2 <<EOF

build-executorch-native: EXECUTORCH_ROOT=$EXECUTORCH_ROOT does not exist.

    git clone --recursive https://github.com/pytorch/executorch $EXECUTORCH_ROOT

Or set EXECUTORCH_ROOT= to an existing clone.

EOF
    exit 2
fi

if [ ! -d "$EXECUTORCH_ROOT/backends" ] || [ ! -f "$EXECUTORCH_ROOT/CMakeLists.txt" ]; then
    echo "build-executorch-native: $EXECUTORCH_ROOT is not an ExecuTorch clone (no CMakeLists.txt / backends/)" >&2
    exit 2
fi

# ── Version pin check ───────────────────────────────────────────────
#
# `executorch-sys 0.12.0` on the cognition side was built against
# ExecuTorch 1.4.0 C++ headers.  Newer peer clones (e.g. 1.5.0)
# drift the argument order of `executorch::extension::make_tensor_ptr`
# and downstream linkers report undefined symbols.
#
# Two remediations, whichever the caller prefers:
#   * Peer side:      (cd $EXECUTORCH_ROOT && git checkout v1.4.0 && git submodule update --recursive)
#   * Cognition side: bump the workspace's executorch / executorch-sys
#                     pin past 0.12.0 in crates/executorch-runtime-native/Cargo.toml
#                     (crates.io has 0.12.1 as of 2026-09-10; not yet vetted
#                     against 1.5.0 either).
#
# Just warn — proceed with the build so the recipe lands the .a files
# even when the wasi-nn-native-host link is deferred.
if [ -f "$EXECUTORCH_ROOT/version.txt" ]; then
    _et_version="$(cat "$EXECUTORCH_ROOT/version.txt" 2>/dev/null | tr -d ' \n')"
    if [ "$_et_version" != "1.4.0" ]; then
        cat >&2 <<EOF
build-executorch-native: ExecuTorch peer is at $_et_version, but
'executorch-sys 0.12.0' expects the 1.4.0 C++ ABI.  This build will
still produce .a files, but wasi-nn-native-host will fail to link
with an undefined 'make_tensor_ptr' symbol until one of:
  * git -C $EXECUTORCH_ROOT checkout v1.4.0 && git submodule update --recursive
  * bump the cognition-side executorch / executorch-sys pin past 0.12.0
Continuing anyway (recipe useful for the CI story).
EOF
    fi
    unset _et_version
fi

if [ "$CLEAN" -eq 1 ] && [ -d "$EXECUTORCH_BUILD_DIR" ]; then
    echo "==> --clean: removing $EXECUTORCH_BUILD_DIR"
    rm -rf "$EXECUTORCH_BUILD_DIR"
fi

echo "==> ExecuTorch native build"
echo "    root:   $EXECUTORCH_ROOT"
echo "    out:    $EXECUTORCH_BUILD_DIR"
echo "    jobs:   $JOBS"

# ── Python deps (torch, etc.) ───────────────────────────────────────
#
# ExecuTorch's CMake config calls find_package_torch_headers, which
# imports the torch Python module to locate its C++ headers.  Absent
# torch, configure fails with AttributeError from
# `submodule_search_locations`.  Skip cleanly if the user already
# ran install_requirements.sh (which pins the right torch version);
# otherwise run it here.
if ! python3 -c 'import torch' >/dev/null 2>&1; then
    if [ -x "$EXECUTORCH_ROOT/install_requirements.sh" ]; then
        echo "==> torch not on python3 path; running $EXECUTORCH_ROOT/install_requirements.sh"
        (cd "$EXECUTORCH_ROOT" && ./install_requirements.sh) || {
            echo "build-executorch-native: install_requirements.sh failed." >&2
            echo "  If you use a virtualenv, activate it first, then re-run." >&2
            exit 1
        }
    else
        cat >&2 <<EOF

build-executorch-native: PyTorch is required for ExecuTorch's CMake
configure step but 'import torch' failed in python3.

Options:
  * pip3 install --user torch     (or in a virtualenv)
  * cd $EXECUTORCH_ROOT && ./install_requirements.sh
    (installs the exact torch version ExecuTorch's tooling pins to)

EOF
        exit 2
    fi
fi

# ── CMake configure ─────────────────────────────────────────────────
#
# Flags mirror docs/host-executorch-runtime-plan.md §5.3 plus the
# additional backends/ops libs that
# crates/executorch-runtime-native/build.rs unconditionally probes for
# and skips cleanly when missing.  Enabling them here means the
# aggregator's executorch legs get more coverage on first run.
cd "$EXECUTORCH_ROOT"
# Pin the Python interpreter CMake uses so ExecuTorch's
# `get_torch_base_path` runs against the python that has torch
# installed — CMake otherwise defaults to /usr/bin/python3 (macOS
# system python), which typically has no torch and fails configure
# with `'NoneType' object has no attribute 'submodule_search_locations'`.
PYTHON_BIN="${PYTHON_BIN:-$(which python3)}"
if ! "$PYTHON_BIN" -c 'import torch' >/dev/null 2>&1; then
    echo "build-executorch-native: '$PYTHON_BIN' cannot import torch — pip install torch here or set PYTHON_BIN=<python-that-has-torch>" >&2
    exit 2
fi
echo "    python: $PYTHON_BIN ($($PYTHON_BIN --version 2>&1))"

cmake -S . -B "$EXECUTORCH_BUILD_DIR" \
    -DCMAKE_BUILD_TYPE=Release \
    -DPython_EXECUTABLE="$PYTHON_BIN" \
    -DPython3_EXECUTABLE="$PYTHON_BIN" \
    -DPYTHON_EXECUTABLE="$PYTHON_BIN" \
    -DEXECUTORCH_BUILD_XNNPACK=ON \
    -DEXECUTORCH_BUILD_EXTENSION_MODULE=ON \
    -DEXECUTORCH_BUILD_EXTENSION_NAMED_DATA_MAP=ON \
    -DEXECUTORCH_BUILD_EXTENSION_TENSOR=ON \
    -DEXECUTORCH_BUILD_EXTENSION_DATA_LOADER=ON \
    -DEXECUTORCH_BUILD_EXTENSION_FLAT_TENSOR=ON \
    -DEXECUTORCH_BUILD_KERNELS_OPTIMIZED=ON \
    -DEXECUTORCH_BUILD_KERNELS_QUANTIZED=ON

# CoreML backend on macOS.  Skip silently on Linux / other hosts.
if [ "$(uname)" = "Darwin" ]; then
    cmake -S . -B "$EXECUTORCH_BUILD_DIR" \
        -DEXECUTORCH_BUILD_COREML=ON \
        -DEXECUTORCH_BUILD_APPLE=ON >/dev/null
fi

# ── Build ───────────────────────────────────────────────────────────
cmake --build "$EXECUTORCH_BUILD_DIR" -j "$JOBS"

echo
echo "==> done."
echo "    export EXECUTORCH_RS_EXECUTORCH_LIB_DIR=$EXECUTORCH_BUILD_DIR"
echo "    (or re-source scripts/setup-env.sh — it now probes here)"
