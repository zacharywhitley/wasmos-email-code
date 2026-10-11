#!/usr/bin/env bash
# Shared helpers for scripts/bench-native-wasi-nn-image-classify-*.sh
#
# Sourced by each lane's bench script AFTER the lane sets:
#   PROVIDER            e.g. "wasi-nn-image-classify-litert-native"
#   MODEL_LABEL         e.g. "mobilenetv2"
#   FIXTURE_DIR         host dir containing the model file
#   MODEL_FILENAME      basename of the model file (relative to FIXTURE_DIR)
#   MODEL_ENCODING      wasi:nn encoding suffix (e.g. "tensorflowlite", "pte", "onnx", "autodetect")
#                       or empty for LiteRT default
#   COMPOSED_NAME       basename of the composed .wasm (without dir)
#   COMPOSE_SCRIPT      path to scripts/compose-...-native.sh
#
# Then calls: native_ic_run
#
# Env vars the shared block honors:
#   INFLECT_BENCH_RUNS  N warm iters (default 5). Actual --inner-runs = N+1 (1 cold + N warm).
#   IMAGENET_SAMPLE_IMAGE  if set + file exists, uses it as the image; otherwise
#                          generates a hermetic synthetic 300x300 gradient PNG.
#   EXECUTORCH_RS_EXECUTORCH_LIB_DIR  auto-discovered from $HOME/git/executorch/pip-out/...
#   LITERT_LIB_DIR      auto-discovered from $HOME/git/LiteRT/cmake_build_c_api;
#                       required at build time + run time for the shared host binary.

_ic_auto_discover_executorch() {
    if [ -n "${EXECUTORCH_RS_EXECUTORCH_LIB_DIR:-}" ]; then return 0; fi
    local root="${EXECUTORCH_ROOT:-$HOME/git/executorch}"
    for cand in "$root"/pip-out/temp.macosx-*/cmake-out "$root/cmake-out/lib" "$root/cmake-out"; do
        [ -f "$cand/libexecutorch.a" ] || continue
        EXECUTORCH_RS_EXECUTORCH_LIB_DIR="$cand"
        export EXECUTORCH_RS_EXECUTORCH_LIB_DIR
        return 0
    done
    return 1
}

_ic_auto_discover_litert() {
    if [ -n "${LITERT_LIB_DIR:-}" ]; then return 0; fi
    local root="${LITERT_ROOT:-$HOME/git/LiteRT}"
    for cand in "$root/cmake_build_c_api"; do
        [ -f "$cand/libtensorflowlite_c.dylib" ] || continue
        LITERT_LIB_DIR="$cand"
        export LITERT_LIB_DIR
        return 0
    done
    return 1
}

_ic_generate_synthetic_png() {
    local out="$1"
    python3 - "$out" <<'PY'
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
}

# Main entry point. Assumes lane-specific env vars are set (see header).
native_ic_run() {
    local RUNS="${INFLECT_BENCH_RUNS:-5}"

    _ic_auto_discover_executorch || {
        echo "SKIP $PROVIDER: EXECUTORCH_RS_EXECUTORCH_LIB_DIR required (shared host binary transitively links executorch)" >&2
        exit 0
    }
    _ic_auto_discover_litert || {
        echo "SKIP $PROVIDER: LITERT_LIB_DIR required (shared host binary transitively links libtensorflowlite_c.dylib)" >&2
        exit 0
    }

    local MODEL_HOST_PATH="$FIXTURE_DIR/$MODEL_FILENAME"
    [ -f "$MODEL_HOST_PATH" ] || {
        echo "SKIP $PROVIDER: model missing at $MODEL_HOST_PATH" >&2
        exit 0
    }

    # Image source: IMAGENET_SAMPLE_IMAGE or hermetic synthetic PNG.
    local IMAGE_TMP
    if [ -n "${IMAGENET_SAMPLE_IMAGE:-}" ] && [ -f "$IMAGENET_SAMPLE_IMAGE" ]; then
        IMAGE_TMP="$IMAGENET_SAMPLE_IMAGE"
    else
        IMAGE_TMP="$(mktemp -t bench-native-ic-XXXX.png)"
        # shellcheck disable=SC2064
        trap "rm -f '$IMAGE_TMP'" EXIT
        _ic_generate_synthetic_png "$IMAGE_TMP" || {
            echo "$PROVIDER: synthetic PNG generation failed" >&2
            exit 1
        }
    fi

    # Compose the artifact.
    local COMPOSED="target/wasm32-wasip1/release/$COMPOSED_NAME"
    echo "==> bash $COMPOSE_SCRIPT" >&2
    bash "$COMPOSE_SCRIPT" >&2

    [ -f "$COMPOSED" ] || {
        echo "$PROVIDER: composed wasm missing: $COMPOSED" >&2
        exit 1
    }

    # Build the shared host binary. Only the executorch-lane
    # actually needs executorch-runtime-native linked in; every
    # other lane just picks up its own engine's runtime deps.
    # Executorch's C++ deps are a common workstation-env pain
    # point (peer builds go stale and link errors bury the real
    # bench log — see memory [[executorch_webgpu_op_coverage]]),
    # so any non-executorch row builds with --no-default-features
    # to keep the host lightweight.
    _host_build_flags=()
    case "$PROVIDER" in
        wasi-nn-image-classify-executorch-*)
            # Executorch-lane: keep the default so the host
            # actually satisfies host:executorch-runtime@0.1.0.
            ;;
        *)
            _host_build_flags=(--no-default-features)
            ;;
    esac
    # Route through scripts/native-build.sh so the wsvm-clang PATH
    # leak documented in .cargo/config.toml doesn't bake wasi-sysroot
    # `-L` paths into wasi-nn-native-host's link cmd (which surfaces as
    # `ld: library 'clang_rt.osx' not found` on macOS).  The wrapper
    # strips wsvm from PATH, unsets WASI_SDK_*, and wipes cached
    # build-script fingerprints for the known-emitters.  Silent
    # preflight (NATIVE_BUILD_QUIET=1) since the bench harness caller
    # already prints its own diagnostic banner.
    # Callers cd to the repo root at their top (see e.g.
    # scripts/bench-native-wasi-nn-image-classify-litert.sh line 6),
    # so ./scripts/native-build.sh resolves from the current wd.
    echo "==> scripts/native-build.sh build --release -p wasi-nn-native-host ${_host_build_flags[*]} (LITERT_LIB_DIR=$LITERT_LIB_DIR)" >&2
    NATIVE_BUILD_QUIET=1 ./scripts/native-build.sh \
        build --release -p wasi-nn-native-host "${_host_build_flags[@]}" >&2

    local HOST_BIN="$(pwd)/target/release/wasi-nn-native-host"
    [ -x "$HOST_BIN" ] || { echo "$PROVIDER: host binary missing: $HOST_BIN" >&2; exit 1; }

    if [ -f "$LITERT_LIB_DIR/libtensorflowlite_c.dylib" ]; then
        export DYLD_LIBRARY_PATH="$LITERT_LIB_DIR${DYLD_LIBRARY_PATH:+:$DYLD_LIBRARY_PATH}"
    fi

    # Single subprocess + inner-runs so the smoke's per-instance graph
    # cache carries across all iterations.
    local INNER_RUNS=$((RUNS + 1))

    local GUEST_IMAGE_DIR="/img"
    local GUEST_MODEL_DIR="/models"
    local GUEST_IMAGE_PATH="$GUEST_IMAGE_DIR/$(basename "$IMAGE_TMP")"
    local ENC_SUFFIX=""
    [ -n "${MODEL_ENCODING:-}" ] && ENC_SUFFIX="?encoding=$MODEL_ENCODING"
    local GUEST_MODEL_PATH="$GUEST_MODEL_DIR/$MODEL_FILENAME$ENC_SUFFIX"

    local HARNESS_SHA
    HARNESS_SHA="$(git rev-parse --short=12 HEAD 2>/dev/null || echo unknown)"
    local LOG
    LOG="$(mktemp -t bench-native-ic.log.XXXX)"

    echo "--- single subprocess (--inner-runs $INNER_RUNS) ---" >&2
    local inner_stdout inner_stderr
    inner_stdout="$(mktemp -t bench-native-ic.stdout.XXXX)"
    inner_stderr="$(mktemp -t bench-native-ic.stderr.XXXX)"

    if ! "$HOST_BIN" \
            --component "$COMPOSED" \
            --dir "$(dirname "$IMAGE_TMP"):$GUEST_IMAGE_DIR" \
            --dir "$FIXTURE_DIR:$GUEST_MODEL_DIR" \
            --image "$GUEST_IMAGE_PATH" \
            --model "$GUEST_MODEL_PATH" \
            --runs 1 \
            --env INFLECT_INNER_RUNS="$INNER_RUNS" \
            ${ORT_EP:+--env ORT_EP="$ORT_EP"} \
            ${LITERT_DELEGATE:+--env LITERT_DELEGATE="$LITERT_DELEGATE"} \
            > "$inner_stdout" 2>"$inner_stderr"; then
        echo "$PROVIDER: subprocess failed" >&2
        tail -60 "$inner_stderr" >&2
        rm -f "$inner_stdout" "$inner_stderr" "$LOG"
        exit 1
    fi

    local run_count=0
    while IFS= read -r line; do
        case "$line" in
            *"[guest stdout] RUN: iter="*)
                local trimmed="${line##*\[guest stdout\] }"
                local iter_field
                iter_field="$(echo "$trimmed" | grep -oE 'iter=[0-9]+' | head -1 | cut -d= -f2)"
                [ -n "$iter_field" ] || continue
                echo "  $trimmed" >&2
                echo "ITER=$iter_field $trimmed" >> "$LOG"
                run_count=$((run_count + 1))
                ;;
        esac
    done < "$inner_stderr"
    rm -f "$inner_stdout" "$inner_stderr"

    [ "$run_count" -eq "$INNER_RUNS" ] || {
        echo "$PROVIDER: expected $INNER_RUNS RUN: lines, got $run_count" >&2
        rm -f "$LOG"
        exit 1
    }

    # Aggregate warm iters (warm=1) → median + min; cold = warm=0 iter.
    local bench_line
    bench_line="$(awk -v runs="$RUNS" -v harness_sha="$HARNESS_SHA" \
        -v model_tag="$MODEL_LABEL" -v provider="$PROVIDER" '
      /^ITER=[0-9]+ RUN:/ {
        curInf = 0; warm = 0
        for (i = 3; i <= NF; i++) {
          split($i, kv, "=")
          k = kv[1]; v = kv[2]
          if (k == "inference_ms")      curInf = v + 0
          else if (k == "warm")         warm = v + 0
          else if (k == "argmax")       argmax = v
          else if (k == "argmax_value") argmax_value = v
          else if (k == "samples")      samples = v
        }
        if (warm == 0) coldInf = curInf
        else warmArr[++nWarm] = curInf
      }
      END {
        for (i = 1; i <= nWarm; i++) for (j = i + 1; j <= nWarm; j++) if (warmArr[j] < warmArr[i]) { t = warmArr[i]; warmArr[i] = warmArr[j]; warmArr[j] = t }
        if (nWarm > 0) {
          if (nWarm % 2 == 1) infMed = warmArr[(nWarm+1)/2]; else infMed = (warmArr[nWarm/2] + warmArr[nWarm/2+1]) / 2.0
          infMin = warmArr[1]
        }
        printf "BENCH: provider=%s model=%s runs=%d inference_median_ms=%.1f inference_min_ms=%.1f wall_median_ms=%.1f wall_min_ms=%.1f cold_inference_ms=%.1f cold_wall_ms=%.1f argmax=%s argmax_value=%s samples=%s harness_sha=%s\n", \
          provider, model_tag, runs, infMed, infMin, infMed, infMin, coldInf, coldInf, argmax, argmax_value, samples, harness_sha
      }
    ' "$LOG")"

    echo
    echo "=== Summary ==="
    printf "Provider                                             inference_med   inference_min        wall_med        wall_min   argmax   argmax_value\n"
    printf "%s\n" "----------------------------------------------------------------------------------------------------------------------------------------"
    echo "$bench_line" | awk '{
      for (i = 1; i <= NF; i++) {
        split($i, kv, "=")
        if (kv[1] == "provider") p = kv[2]
        if (kv[1] == "inference_median_ms") im = kv[2]
        if (kv[1] == "inference_min_ms") ii = kv[2]
        if (kv[1] == "wall_median_ms") wm = kv[2]
        if (kv[1] == "wall_min_ms") wi = kv[2]
        if (kv[1] == "argmax") ar = kv[2]
        if (kv[1] == "argmax_value") arv = kv[2]
      }
      printf "%-50s  %10.1f ms   %10.1f ms   %10.1f ms   %10.1f ms   %6s   %12s\n", p, im, ii, wm, wi, ar, arv
    }'
    echo
    echo "$bench_line"
    rm -f "$LOG"
}
