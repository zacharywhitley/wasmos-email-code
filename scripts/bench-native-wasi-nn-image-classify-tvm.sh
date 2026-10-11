#!/usr/bin/env bash
# Bench harness for the wasi-nn-image-classify-tvm NATIVE lane.
#
# Fourth sibling completing the quadrilateral. Same shape as the
# executorch + ORT native bench drivers; only the composed artifact
# + fixture change. Driven by the shared `wasi-nn-native-host` binary
# which registers host:tvm-runtime via
# wasmos-host-primitives-w48::tvm::add_tvm_runtime_to_linker.

set -euo pipefail

RUNS="${INFLECT_BENCH_RUNS:-10}"

for arg in "$@"; do
    case "$arg" in
        --runs=*) RUNS="${arg#*=}" ;;
        *) echo "unknown arg: $arg (expected --runs=<N>)" >&2; exit 2 ;;
    esac
done

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

# See sibling benches for the auto-detect rationale — the shared
# wasi-nn-native-host has executorch-runtime-native as a hard dep.
if [ -z "${EXECUTORCH_RS_EXECUTORCH_LIB_DIR:-}" ]; then
    _EXECUTORCH_ROOT="${EXECUTORCH_ROOT:-$HOME/git/executorch}"
    for _cand in "$_EXECUTORCH_ROOT"/pip-out/temp.macosx-*/cmake-out \
                 "$_EXECUTORCH_ROOT/cmake-out/lib" \
                 "$_EXECUTORCH_ROOT/cmake-out"; do
        [ -d "$_cand" ] || continue
        [ -f "$_cand/libexecutorch.a" ] || continue
        EXECUTORCH_RS_EXECUTORCH_LIB_DIR="$_cand"
        export EXECUTORCH_RS_EXECUTORCH_LIB_DIR
        break
    done
    unset _EXECUTORCH_ROOT _cand
fi
if [ -z "${EXECUTORCH_RS_EXECUTORCH_LIB_DIR:-}" ]; then
    echo "SKIP bench-native-wasi-nn-image-classify-tvm: EXECUTORCH_RS_EXECUTORCH_LIB_DIR required (shared host binary dep)" >&2
    exit 0
fi

# ── TVM fixture — package native .so in an ustar tar ────────────────
#
# STATUS 2026-08-28: still BLOCKED. Two layers of investigation:
#
#   1. Bytes-in-tar path works (wasi-nn-tvm-component autodetects
#      ustar magic, extracts to tempfile, hands to native TVM's
#      ffi.Module.load_from_file.so).
#   2. inflect-tvm-kernel's libtvm_runtime + libtvm_ffi load path
#      now uses RTLD_GLOBAL (2026-08-28 fix in crates/inflect-tvm-
#      kernel/src/tvm.rs::try_load) so TVM's own symbols land in
#      the flat namespace.
#   3. Even with RTLD_GLOBAL + DYLD_INSERT_LIBRARIES=libtvm_runtime,
#      TVM's C++ side ffi.Module.load_from_file.so's internal
#      dlopen of the extracted tempfile returns nullptr with empty
#      dlerror(). Same behavior via wasi-nn-native-host as via a
#      minimal Rust reproduction; a direct Python ctypes.CDLL of the
#      same tempfile with DYLD_INSERT_LIBRARIES DOES succeed.
#      Difference between the two paths is not yet root-caused —
#      likely a specific TVM C++ dlopen flag combination or
#      global-registry initialization step that Python's `import tvm`
#      performs but our Rust binding doesn't.
#
# The compose recipe (compose-wasi-nn-image-classify-tvm-native.sh)
# is valid and produces a working composed artifact; the block is
# entirely at the native TVM module-loading layer.
#
# Env-var contract if someone comes back to this:
#   * DYLD_LIBRARY_PATH must include TVM's lib dirs so libtvm_runtime.dylib
#     and libtvm_ffi.dylib resolve.
#   * DYLD_INSERT_LIBRARIES must preload libtvm_runtime.dylib so its
#     symbols (e.g. _TVMFFIErrorSetRaisedFromCStrParts) are in the
#     flat namespace when the module dlopens.

# SKIP guard restored 2026-09-10 after empirical retest:
# even with DYLD_INSERT_LIBRARIES + DYLD_LIBRARY_PATH pointing at
# libtvm_runtime.dylib + libtvm_ffi.dylib, the tempfile dlopen from
# inside wasi-nn-native-host returns empty error.  Python ctypes.CDLL
# of the exact same tempfile from an unsigned python binary DOES
# succeed with the same env — so the block is that DYLD_INSERT_LIBRARIES
# is stripped by macOS SIP for cargo-signed subprocesses.  The
# resolution paths would be: (a) codesign entitlements on the host
# binary, (b) static-link libtvm_runtime + libtvm_ffi into the host,
# or (c) TVM upstream change tempfile compilation to not need a dlopen
# chain.  All non-trivial.  Deferred.  Memory `wasi_nn_tvm_native_block`
# says upstream resolved the .so-side flags on 2026-09-08 — TRUE, but
# the SIP-vs-DYLD_INSERT_LIBRARIES gap is a separate constraint.
# SKIP guard resolved 2026-09-11: the block was NEVER macOS SIP —
# the wasi-nn-tvm-component satisfier's raw-tar path was passing
# `&[]` to `Session::load` (assuming the wasm-lane's
# `session::load-discards-argument` semantic applies universally).
# The native lane's `HostSession::load` then wrote an EMPTY tempfile
# and dlopen'd it, and dlopen of an empty ELF returns nullptr with
# an empty dlerror() message — the exact symptom that got
# misdiagnosed as "SIP strips DYLD_INSERT_LIBRARIES for cargo-signed
# binaries". A minimal Rust probe (see /tmp/dlopen-probe) confirmed
# dlopen of the ACTUAL .so bytes from a tempfile succeeds cleanly
# from a cargo-signed adhoc binary. Fix in wasi-nn-tvm-component:
# unpack the raw tar and pass the extracted `.so` bytes to
# `Session::load` so the native tempfile has real content.

# Source setup-env.sh so LITERT_LIB_DIR + TVM_* env vars are set
# before the DYLD_LIBRARY_PATH export below — the LiteRT link is
# unconditional inside wasi-nn-native-host (it's the shared
# host:litert-runtime satisfier), and its dylib must resolve at
# startup even on this TVM-only lane.
if [ -f "$(dirname "$0")/setup-env.sh" ]; then
    # shellcheck source=./setup-env.sh
    . "$(dirname "$0")/setup-env.sh" >/dev/null 2>&1 || true
fi

FIXTURE_DIR="${MOBILENET_TVM_ROOT:-$HOME/git/cognition-models/mobilenet-v2-tvm}"
TVM_MODEL_SO="$FIXTURE_DIR/mobilenet_v2.so"
if [ ! -f "$TVM_MODEL_SO" ]; then
    cat >&2 <<EOF

SKIP bench-native-wasi-nn-image-classify-tvm: TVM native model missing at $TVM_MODEL_SO.
Regenerate with:
    python scripts/tvm-compile-mobilenet-native.py

EOF
    exit 0
fi

# Auto-discover TVM's dylib dirs from a Python-installed tvm package.
if [ -z "${TVM_LIB_DIR:-}" ]; then
    TVM_LIB_DIR="$(python3 -c 'import tvm, os; print(os.path.join(os.path.dirname(tvm.__file__), "lib"))' 2>/dev/null)"
fi
if [ -z "${TVM_FFI_LIB_DIR:-}" ]; then
    TVM_FFI_LIB_DIR="$(python3 -c 'import tvm_ffi, os; print(os.path.join(os.path.dirname(tvm_ffi.__file__), "lib"))' 2>/dev/null)"
fi
if [ ! -f "${TVM_LIB_DIR:-}/libtvm_runtime.dylib" ] || [ ! -f "${TVM_FFI_LIB_DIR:-}/libtvm_ffi.dylib" ]; then
    cat >&2 <<EOF

SKIP bench-native-wasi-nn-image-classify-tvm: TVM dylibs not found via python3 tvm probe.
Set TVM_LIB_DIR + TVM_FFI_LIB_DIR to override; or install tvm via pip
(the module bundles libtvm_runtime.dylib + libtvm_ffi.dylib in the
site-packages tree).

EOF
    exit 0
fi

# Package the native .so in an ustar tar so the wasi-nn-tvm satisfier's
# ustar-magic autodetect accepts it. Stage under a tmp path so the
# fixture dir doesn't accumulate.
TVM_TAR="$(mktemp -t bench-tvm-native.XXXXXX.tar)"
trap 'rm -f "$TVM_TAR"' EXIT
(cd "$FIXTURE_DIR" && tar --format=ustar -cf "$TVM_TAR" "$(basename "$TVM_MODEL_SO")")

FIXTURE_DIR_TAR="$(dirname "$TVM_TAR")"
TVM_MODEL="$(basename "$TVM_TAR")"

# ── Hermetic synthetic PNG (same generator as sibling benches) ──────
IMAGE_TMP="$(mktemp -t bench-wasi-nn-image-classify-tvm-input-XXXX.png)"
trap 'rm -f "$IMAGE_TMP"' EXIT

if ! python3 - "$IMAGE_TMP" >/dev/null 2>&1 <<'PY'
import sys, struct, zlib
W, H = 300, 300
raw = bytearray()
for y in range(H):
    row = b'\x00'
    for x in range(W):
        r = (x * 255) // (W - 1)
        g = (y * 255) // (H - 1)
        b = 128
        row += bytes([r, g, b])
    raw += row
def chunk(tag, data):
    return (
        struct.pack('>I', len(data)) + tag + data
        + struct.pack('>I', zlib.crc32(tag + data) & 0xFFFFFFFF)
    )
png = (
    b'\x89PNG\r\n\x1a\n'
    + chunk(b'IHDR', struct.pack('>IIBBBBB', W, H, 8, 2, 0, 0, 0))
    + chunk(b'IDAT', zlib.compress(bytes(raw), 9))
    + chunk(b'IEND', b'')
)
with open(sys.argv[1], 'wb') as f:
    f.write(png)
PY
then
    echo "bench-native-wasi-nn-image-classify-tvm: synthetic PNG generation failed" >&2
    exit 1
fi

# ── Compose the TVM native artifact ──────────────────────────────────
COMPOSED="target/wasm32-wasip1/release/wasi-nn-image-classify-tvm-native-composed.wasm"
echo "==> bash scripts/compose-wasi-nn-image-classify-tvm-native.sh" >&2
bash scripts/compose-wasi-nn-image-classify-tvm-native.sh >&2

if [ ! -f "$COMPOSED" ]; then
    echo "bench-native-wasi-nn-image-classify-tvm: composed wasm missing: $COMPOSED" >&2
    exit 1
fi

# ── Build the wasmtime host binary ──────────────────────────────────
# TVM lane doesn't need executorch-runtime-native. Skip the executorch
# feature to avoid the C++ link — the peer's cmake-out often lacks
# some overloads that executorch-sys 0.12.1 expects.
echo "==> scripts/native-build.sh build --release -p wasi-nn-native-host --no-default-features" >&2
NATIVE_BUILD_QUIET=1 ./scripts/native-build.sh build --release -p wasi-nn-native-host --no-default-features >&2

HOST_BIN="$ROOT/target/release/wasi-nn-native-host"
if [ ! -x "$HOST_BIN" ]; then
    echo "bench-native-wasi-nn-image-classify-tvm: host binary missing: $HOST_BIN" >&2
    exit 1
fi

# Wire the TVM dylib chain — see fixture-block header for rationale.
#
# LiteRT is an unconditional dep of wasi-nn-native-host (it's the
# `host:litert-runtime@0.1.0` Layer-1 satisfier the other lanes
# register), so the binary always links `@rpath/libtensorflowlite_c.dylib`
# even when built with `--no-default-features`.  Prepend LITERT_LIB_DIR
# (setup-env auto-detects it) so dyld can resolve the link at startup;
# TVM inference itself never calls into LiteRT.
if [ -n "${LITERT_LIB_DIR:-}" ]; then
    export DYLD_LIBRARY_PATH="$TVM_LIB_DIR:$TVM_FFI_LIB_DIR:$LITERT_LIB_DIR${DYLD_LIBRARY_PATH:+:$DYLD_LIBRARY_PATH}"
else
    export DYLD_LIBRARY_PATH="$TVM_LIB_DIR:$TVM_FFI_LIB_DIR${DYLD_LIBRARY_PATH:+:$DYLD_LIBRARY_PATH}"
fi
export DYLD_INSERT_LIBRARIES="$TVM_LIB_DIR/libtvm_runtime.dylib"

# ── Preopen routes + argv routing (see sibling benches for notes) ───
GUEST_IMAGE_DIR="/img"
GUEST_MODEL_DIR="/models"
GUEST_IMAGE_PATH="$GUEST_IMAGE_DIR/$(basename "$IMAGE_TMP")"
# Autodetect encoding — the wasi-nn-tvm satisfier peeks bytes (ustar magic).
GUEST_MODEL_PATH="$GUEST_MODEL_DIR/$TVM_MODEL?encoding=autodetect"

HARNESS_SHA="$(git rev-parse --short=12 HEAD 2>/dev/null || echo unknown)"
LOG="$(mktemp -t bench-native-image-classify-tvm.log.XXXXXX)"

for i in $(seq 1 "$RUNS"); do
    echo "--- run $i/$RUNS ---" >&2
    iter_log="$(mktemp -t bench-native-image-classify-tvm.iter.XXXX)"
    if ! "$HOST_BIN" \
            --component "$COMPOSED" \
            --dir "$(dirname "$IMAGE_TMP"):$GUEST_IMAGE_DIR" \
            --dir "$FIXTURE_DIR_TAR:$GUEST_MODEL_DIR" \
            --image "$GUEST_IMAGE_PATH" \
            --model "$GUEST_MODEL_PATH" \
            --runs 1 \
            > "$iter_log" 2>>"$LOG.stderr"; then
        echo "bench-native-wasi-nn-image-classify-tvm: iteration $i failed" >&2
        tail -60 "$LOG.stderr" >&2
        rm -f "$iter_log"
        exit 1
    fi
    if RUN_LINE="$(grep -m1 '^RUN:' "$iter_log")"; then
        echo "  $RUN_LINE" >&2
        echo "ITER=$i $RUN_LINE" >> "$LOG"
    else
        echo "bench-native-wasi-nn-image-classify-tvm: iteration $i produced no RUN: line" >&2
        cat "$iter_log" >&2
        rm -f "$iter_log"
        exit 1
    fi
    rm -f "$iter_log"
done

# ── Aggregate ────────────────────────────────────────────────────────
bench_line="$(awk -v runs="$RUNS" -v harness_sha="$HARNESS_SHA" \
    -v model_tag="mobilenetv2" -v provider="wasi-nn-image-classify-tvm-native" '
  /^ITER=[0-9]+ RUN:/ {
    for (i = 3; i <= NF; i++) {
      split($i, kv, "=")
      k = kv[1]; v = kv[2]
      if (k == "inference_ms")      { inference[++infN] = v + 0 }
      else if (k == "wall_ms")      { wall[++wallN] = v + 0 }
      else if (k == "argmax")       argmax = v
      else if (k == "argmax_value") argmax_value = v
      else if (k == "samples")      samples = v
    }
  }
  END {
    for (i = 1; i <= infN; i++) for (j = i + 1; j <= infN; j++) if (inference[j] < inference[i]) { t = inference[i]; inference[i] = inference[j]; inference[j] = t }
    for (i = 1; i <= wallN; i++) for (j = i + 1; j <= wallN; j++) if (wall[j] < wall[i]) { t = wall[i]; wall[i] = wall[j]; wall[j] = t }
    if (infN > 0) {
      if (infN % 2 == 1) infMed = inference[(infN+1)/2]; else infMed = (inference[infN/2] + inference[infN/2+1]) / 2.0
      infMin = inference[1]
    }
    if (wallN > 0) {
      if (wallN % 2 == 1) wallMed = wall[(wallN+1)/2]; else wallMed = (wall[wallN/2] + wall[wallN/2+1]) / 2.0
      wallMin = wall[1]
    }
    coldInf = (infN > 0) ? inference[1] : 0
    coldWall = (wallN > 0) ? wall[1] : 0
    printf "BENCH: provider=%s model=%s runs=%d inference_median_ms=%.1f inference_min_ms=%.1f wall_median_ms=%.1f wall_min_ms=%.1f cold_inference_ms=%.1f cold_wall_ms=%.1f argmax=%s argmax_value=%s samples=%s harness_sha=%s\n", \
      provider, model_tag, runs, infMed, infMin, wallMed, wallMin, coldInf, coldWall, argmax, argmax_value, samples, harness_sha
  }
' "$LOG")"

echo
echo "=== Summary ==="
printf "Provider                                             inference_med   inference_min        wall_med        wall_min   argmax   argmax_value\n"
printf "%s\n" "----------------------------------------------------------------------------------------------------------------------------------------"
echo "$bench_line" | awk '{
  for (i = 1; i <= NF; i++) {
    split($i, kv, "=")
    if (kv[1] == "provider") provider = kv[2]
    if (kv[1] == "inference_median_ms") im = kv[2]
    if (kv[1] == "inference_min_ms") ii = kv[2]
    if (kv[1] == "wall_median_ms") wm = kv[2]
    if (kv[1] == "wall_min_ms") wi = kv[2]
    if (kv[1] == "argmax") ar = kv[2]
    if (kv[1] == "argmax_value") arv = kv[2]
  }
  printf "%-50s  %10.1f ms   %10.1f ms   %10.1f ms   %10.1f ms   %6s   %12s\n", provider, im, ii, wm, wi, ar, arv
}'
echo
echo "$bench_line"
rm -f "$LOG" "$LOG.stderr"
