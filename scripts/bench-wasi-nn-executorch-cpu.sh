#!/usr/bin/env bash
# Bench harness for the ExecuTorch native lane — runs the CPU
# (xnnpack) leg AND the GPU (CoreML on macOS/Apple Silicon) leg
# back-to-back. Emits one `BENCH:` line per leg.
#
# Mirrors scripts/bench-wasi-nn-ort-webgpu.sh's `BENCH:` line shape so
# ExecuTorch numbers slot into the same aggregation table.
#
# ── Naming: -cpu vs. -webgpu ─────────────────────────────────────────
#
# The `-cpu` suffix (kept for historical reasons — this used to be
# CPU-only) disambiguates from the peer's DORMANT
# `bench-wasi-nn-executorch-webgpu.sh`, which waits on ExecuTorch-
# in-wasm + browser:webgpu wiring (v0.2+). Despite the file name,
# this script covers CPU + GPU (via the native embedder's CoreML
# delegate — the honest "GPU on this macOS host" story), not just
# CPU.
#
# ── Modes ───────────────────────────────────────────────────────────
#
# * `--mode=native-rust` (default) — spawns
#   `target/release/executorch-bench-native` directly against a
#   `.pte` fixture. NO wasi:nn, no wac plug — fastest path from a
#   fresh EXECUTORCH_RS_EXECUTORCH_LIB_DIR to real BENCH: lines.
#
# * `--mode=native-host` — invokes the wasmtime-host binary at
#   target/release/wasi-nn-native-host against the composed
#   wasi-nn-executorch smoke wasm. Follow-up: the
#   wasi-nn-native-host crate isn't landed yet (design in
#   docs/host-executorch-runtime-plan.md §5.3, §6). Stubbed.
#
# ── Leg selection ───────────────────────────────────────────────────
#
# By default runs both `cpu` (mobilenet_v2.pte) and `gpu`
# (mobilenet_v2_coreml.pte). Restrict with `--legs=cpu` or
# `--legs=gpu` (comma-separated). Both legs use the same executorch
# runtime binary — the .pte file's baked-in partitioning selects the
# backend.

set -euo pipefail

RUNS="${INFLECT_BENCH_RUNS:-10}"
MODE="native-rust"
LEGS="cpu,gpu"

for arg in "$@"; do
    case "$arg" in
        --mode=*)    MODE="${arg#*=}" ;;
        --runs=*)    RUNS="${arg#*=}" ;;
        --legs=*)    LEGS="${arg#*=}" ;;
        *) echo "unknown arg: $arg (expected --mode=native-rust|native-host, --runs=<N>, --legs=cpu[,gpu])" >&2; exit 2 ;;
    esac
done

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

COGNITION_MODELS_DIR="${COGNITION_MODELS_DIR:-$HOME/git/cognition-models}"
FIXTURE_DIR="$COGNITION_MODELS_DIR/mobilenet-v2-executorch"

if [ -z "${EXECUTORCH_RS_EXECUTORCH_LIB_DIR:-}" ]; then
    # Auto-discover: probe the two canonical locations before giving up
    # with an instructional SKIP. Both patterns end in a dir that
    # contains libexecutorch.a (verified via the presence check below).
    #
    #   1. pip-install temp cmake-out (the path produced by
    #      `install_executorch.sh` / `pip install -e .`). Python
    #      version varies per interpreter so glob it.
    #   2. Manual `cmake --build cmake-out --target install` at the
    #      ExecuTorch repo root — CMAKE_INSTALL_PREFIX=cmake-out puts
    #      the built libs under cmake-out/lib.
    _EXECUTORCH_ROOT="${EXECUTORCH_ROOT:-$HOME/git/executorch}"
    for _cand in "$_EXECUTORCH_ROOT"/pip-out/temp.macosx-*/cmake-out \
                 "$_EXECUTORCH_ROOT/cmake-out/lib" \
                 "$_EXECUTORCH_ROOT/cmake-out"; do
        # Expand the glob; skip literal patterns that didn't match.
        [ -d "$_cand" ] || continue
        [ -f "$_cand/libexecutorch.a" ] || continue
        EXECUTORCH_RS_EXECUTORCH_LIB_DIR="$_cand"
        export EXECUTORCH_RS_EXECUTORCH_LIB_DIR
        echo "==> auto-detected EXECUTORCH_RS_EXECUTORCH_LIB_DIR=$_cand" >&2
        break
    done
    unset _EXECUTORCH_ROOT _cand
fi

if [ -z "${EXECUTORCH_RS_EXECUTORCH_LIB_DIR:-}" ]; then
    cat >&2 <<'EOF'

SKIP bench-wasi-nn-executorch-cpu: EXECUTORCH_RS_EXECUTORCH_LIB_DIR
not set and no auto-discovered candidate under $EXECUTORCH_ROOT
(defaults to $HOME/git/executorch).

Point at your ExecuTorch cmake-out root (contains libexecutorch.a at
its root + backends/xnnpack/libxnnpack_backend.a and
backends/apple/coreml/libcoremldelegate.a under it).

Typical pip-install path (once install_executorch.sh has run):

    export EXECUTORCH_RS_EXECUTORCH_LIB_DIR="$HOME/git/executorch/pip-out/temp.macosx-*/cmake-out"

Manual cmake install path (see docs/host-executorch-runtime-plan.md
§5.3), rebuilt with CoreML + MPS added per the v0.2 GPU scope:

    cd ~/git/executorch
    cmake -S . -B cmake-out \
      -DEXECUTORCH_BUILD_XNNPACK=ON \
      -DEXECUTORCH_BUILD_EXTENSION_MODULE=ON \
      -DEXECUTORCH_BUILD_EXTENSION_DATA_LOADER=ON \
      -DEXECUTORCH_BUILD_EXTENSION_TENSOR=ON \
      -DEXECUTORCH_BUILD_COREML=ON \
      -DCMAKE_INSTALL_PREFIX=cmake-out
    cmake --build cmake-out --target install -j$(sysctl -n hw.ncpu)
    export EXECUTORCH_RS_EXECUTORCH_LIB_DIR="$PWD/cmake-out/lib"

EOF
    # Exit 0 (SKIP semantics), not 1 — the cross-runtime aggregator
    # (bench-mobilenetv2-all-runtimes.sh) treats non-zero as a hard
    # failure and swallows this leg silently. Exit 0 keeps the SKIP
    # message on stderr and produces no BENCH: line — aggregator
    # renders the row as `-` with the SKIP note.
    exit 0
fi

if [ "$MODE" = "native-host" ]; then
    # native-host = wasm+wasmtime adopt lane. Both requirements
    # landed alongside this activation:
    #
    #   1. crates/wasi-nn-native-host — wasmtime-host binary
    #      satisfying host:executorch-runtime for the composed wasm.
    #   2. scripts/compose-wasi-nn-executorch-cpu.sh — wac-plugs the
    #      smoke consumer + wasi-nn-executorch-component satisfier.
    #
    # The adopt-lane bench lives at
    # `scripts/bench-wasi-nn-executorch-runtime.sh` — same BENCH: line
    # shape as native-rust so a downstream aggregator can slot both
    # into the same table. Delegate the run.
    exec bash "$ROOT/scripts/bench-wasi-nn-executorch-runtime.sh" \
        --runs="$RUNS" --legs="$LEGS"
fi

BIN="$ROOT/target/release/executorch-bench-native"
if [ ! -x "$BIN" ]; then
    echo "==> scripts/native-build.sh build --release -p executorch-bench-native"
    NATIVE_BUILD_QUIET=1 "$ROOT/scripts/native-build.sh" \
        build --release -p executorch-bench-native
fi

# ── Leg dispatch ────────────────────────────────────────────────────
run_leg() {
    local leg="$1"
    local fixture=""
    local provider_tag=""
    case "$leg" in
        cpu) fixture="$FIXTURE_DIR/mobilenet_v2.pte";        provider_tag="executorch-native-cpu" ;;
        gpu) fixture="$FIXTURE_DIR/mobilenet_v2_coreml.pte"; provider_tag="executorch-native-gpu" ;;
        *) echo "unknown leg: $leg (expected cpu, gpu)" >&2; return 2 ;;
    esac

    if [ ! -f "$fixture" ]; then
        cat >&2 <<EOF

bench-wasi-nn-executorch-cpu: fixture missing for leg=$leg — $fixture

Regenerate under the ExecuTorch venv:
    cd ~/git/executorch
    source .venv/bin/activate
    python scripts/export_mobilenet_v2.py          # cpu leg
    python scripts/export_mobilenet_v2_coreml.py   # gpu leg
Then copy the .pte files into $FIXTURE_DIR/.
EOF
        return 1
    fi

    echo "==> leg=$leg fixture=$(basename "$fixture") runs=$RUNS"
    EXECUTORCH_BENCH_PROVIDER_TAG="$provider_tag" "$BIN" "$fixture" "$RUNS" || return 1
}

IFS=',' read -ra LEG_LIST <<<"$LEGS"
STATUS=0
for leg in "${LEG_LIST[@]}"; do
    if ! run_leg "$leg"; then
        STATUS=1
    fi
    echo
done
exit $STATUS
