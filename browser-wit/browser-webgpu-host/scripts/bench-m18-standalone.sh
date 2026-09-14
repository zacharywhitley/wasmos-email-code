#!/usr/bin/env bash
# M18.10 — standalone wasmtime+wgpu bench for the wasi:nn smoke
# consumer + wasi-nn-tvm satisfier + browser:webgpu@0.8.0 provider.
#
# Companion to cognition's `scripts/bench-wasi-nn-tvm-webgpu.sh` (Node
# + JSPI baseline; produces `wasi-nn-tvm-webgpu-hybrid` /
# `wasi-nn-tvm-webgpu-full` BENCH: rows recorded in
# `docs/perf-ort-vs-tvm.md` M16 wasi:nn section). Same workload shape
# (synthetic sine z_p, decoder-only, fixed 262144-sample output) so
# the wall/inference medians are apples-to-apples across the two hosts.
#
# ## What this measures
#
# Each iteration runs `browser-webgpu-host <artifact>` in a fresh
# subprocess (same one-shot discipline the Node bench uses — the
# wasi-nn-tvm satisfier's session cache is per-instance, and reloading
# the same graph exercises the same load+init+compute path each time).
# The smoke consumer's `wasi:cli/run.run()` prints an `INFERENCE_MS=<f>`
# line wrapping its `smoke_impl` call (M18.10 addition, mirrors the
# Node bench's `inference_ms` span). Wall time comes from `date +%s.%N`
# around the subprocess.
#
# The script aggregates N iterations per variant into a `BENCH:` line
# in the exact shape `bench-wasi-nn-tvm-webgpu.sh` emits, so a
# perf-doc row can drop in unchanged.
#
# ## Usage
#
#   scripts/bench-m18-standalone.sh                     # 5 runs (default)
#   INFLECT_BENCH_RUNS=3 scripts/bench-m18-standalone.sh
#
#   Override the cognition repo location if not at ~/git/cognition:
#     COGNITION_ROOT=/path/to/cognition scripts/bench-m18-standalone.sh
#
#   Override the inflect-tts sidecar root:
#     INFLECT_TTS_ROOT=/path/to/inflect-tts scripts/bench-m18-standalone.sh
#
# ## Prerequisites
#
#   - `target/release/browser-webgpu-host` built (`cargo build
#     --release -p browser-webgpu-host` from the browser-wit repo root).
#   - `cognition/target/wasm32-wasip1/release/inflect.native.wasi-nn-webgpu{,-full}.wasm`
#     from cognition's `scripts/compose-wasi-nn-smoke.sh --mode=native`.
#   - Inflect nano TVM sidecar at
#     `$INFLECT_TTS_ROOT/inference-nodejs/models/nano-tvm/`.

set -euo pipefail

RUNS="${INFLECT_BENCH_RUNS:-5}"
COGNITION_ROOT="${COGNITION_ROOT:-$HOME/git/cognition}"
INFLECT_TTS_ROOT="${INFLECT_TTS_ROOT:-$HOME/git/inflect-tts}"
MODEL_DIR="$INFLECT_TTS_ROOT/inference-nodejs/models/nano-tvm"

REPO_ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
HOST_BIN="$REPO_ROOT/target/release/browser-webgpu-host"

skip() {
  echo "SKIP bench-m18-standalone: $1" >&2
  exit 0
}

[ -x "$HOST_BIN" ] || skip "browser-webgpu-host missing: $HOST_BIN (cargo build --release -p browser-webgpu-host)"
[ -d "$MODEL_DIR" ] || skip "nano TVM sidecar missing: $MODEL_DIR (set INFLECT_TTS_ROOT)"
[ -f "$MODEL_DIR/decoder.so" ] || skip "nano TVM decoder missing: $MODEL_DIR/decoder.so"
[ -f "$MODEL_DIR/graph-io.json" ] || skip "nano TVM graph-io.json missing: $MODEL_DIR/graph-io.json"

bench_variant() {
  local variant="$1"
  local suffix=""
  [ "$variant" = "full" ] && suffix="-full"
  local artifact="$COGNITION_ROOT/target/wasm32-wasip1/release/inflect.native.wasi-nn-webgpu${suffix}.wasm"
  [ -f "$artifact" ] || {
    echo "SKIP bench-m18-standalone [$variant]: artifact missing: $artifact" >&2
    echo "     (cd $COGNITION_ROOT && bash scripts/compose-wasi-nn-smoke.sh --mode=native --variant=$variant)" >&2
    return 0
  }

  echo "=== M18 standalone wasi-nn-tvm-webgpu-$variant ($RUNS runs) ===" >&2
  echo "    host:     $HOST_BIN" >&2
  echo "    artifact: $artifact" >&2
  echo "    model:    $MODEL_DIR" >&2

  local run_log
  run_log="$(mktemp -t "bench-m18-standalone.log.XXXXXX")"

  for i in $(seq 1 "$RUNS"); do
    local iter_stdout iter_stderr
    iter_stdout="$(mktemp -t "bench-m18-standalone.iter.stdout.XXXXXX")"
    iter_stderr="$(mktemp -t "bench-m18-standalone.iter.stderr.XXXXXX")"

    # Wall clock around the subprocess. `date +%s.%N` gives sub-ms
    # resolution on Linux; macOS's BSD date lacks %N but macports/
    # coreutils gdate has it — fall back to `python3 time.time()` if
    # neither works.
    local t0 t1 wall_ms
    if t0=$(gdate +%s.%N 2>/dev/null); then
      "$HOST_BIN" \
        --dir "$MODEL_DIR:/models" \
        --env INFLECT_MODEL_DIR=/models \
        --env WASI_NN_SMOKE_MODEL_DIR=/models \
        "$artifact" \
        > "$iter_stdout" 2> "$iter_stderr"
      t1=$(gdate +%s.%N)
    elif t0=$(python3 -c 'import time; print(time.time())' 2>/dev/null); then
      "$HOST_BIN" \
        --dir "$MODEL_DIR:/models" \
        --env INFLECT_MODEL_DIR=/models \
        --env WASI_NN_SMOKE_MODEL_DIR=/models \
        "$artifact" \
        > "$iter_stdout" 2> "$iter_stderr"
      t1=$(python3 -c 'import time; print(time.time())')
    else
      echo "bench-m18-standalone: no sub-ms clock source" >&2
      exit 1
    fi
    wall_ms=$(awk "BEGIN { printf \"%.1f\", ($t1 - $t0) * 1000.0 }")

    local rc=0
    grep -q "^SAMPLES=" "$iter_stdout" || rc=1
    if [ "$rc" != 0 ]; then
      echo "bench-m18-standalone: iteration $i failed" >&2
      tail -20 "$iter_stderr" >&2
      exit 1
    fi

    local inf md5 samples
    inf=$(grep "^INFERENCE_MS=" "$iter_stdout" | cut -d= -f2)
    md5=$(grep "^MD5=" "$iter_stdout" | cut -d= -f2)
    samples=$(grep "^SAMPLES=" "$iter_stdout" | cut -d= -f2)

    printf "  run %d/%d: inference_ms=%s wall_ms=%s md5=%s samples=%s\n" \
      "$i" "$RUNS" "$inf" "$wall_ms" "$md5" "$samples" >&2

    printf "RUN: inference_ms=%s wall_ms=%s md5=%s samples=%s\n" \
      "$inf" "$wall_ms" "$md5" "$samples" >> "$run_log"

    rm -f "$iter_stdout" "$iter_stderr"
  done

  local bench_line
  bench_line="$(awk -v runs="$RUNS" -v provider="wasi-nn-tvm-webgpu-$variant (M18 wasmtime)" '
    /^RUN:/ {
      for (i = 2; i <= NF; i++) {
        split($i, kv, "=")
        k = kv[1]; v = kv[2]
        if (k == "inference_ms")   inference[NR] = v + 0
        else if (k == "wall_ms")   wall[NR] = v + 0
        else if (k == "md5")       md5[NR] = v
        else if (k == "samples")   samples = v
      }
    }
    END {
      n = 0
      for (idx in inference) { infArr[++n] = inference[idx] }
      m = 0
      for (idx in wall)      { wallArr[++m] = wall[idx] }
      for (i = 1; i <= n; i++) for (j = i + 1; j <= n; j++) if (infArr[j] < infArr[i]) { t = infArr[i]; infArr[i] = infArr[j]; infArr[j] = t }
      for (i = 1; i <= m; i++) for (j = i + 1; j <= m; j++) if (wallArr[j] < wallArr[i]) { t = wallArr[i]; wallArr[i] = wallArr[j]; wallArr[j] = t }
      if (n % 2 == 1) infMed = infArr[(n+1)/2]; else infMed = (infArr[n/2] + infArr[n/2+1]) / 2.0
      if (m % 2 == 1) wallMed = wallArr[(m+1)/2]; else wallMed = (wallArr[m/2] + wallArr[m/2+1]) / 2.0
      infMin = infArr[1]
      wallMin = wallArr[1]
      md5s = ""
      seen = ""
      for (idx in md5) {
        v = md5[idx]
        if (index(seen, "[" v "]") == 0) {
          seen = seen "[" v "]"
          if (md5s == "") md5s = v; else md5s = md5s "/" v
        }
      }
      printf "BENCH: provider=%s model=inflect-nano runs=%d inference_median_ms=%.1f inference_min_ms=%.1f wall_median_ms=%.1f wall_min_ms=%.1f md5=%s samples=%s\n", provider, runs, infMed, infMin, wallMed, wallMin, md5s, samples
    }
  ' "$run_log")"

  echo
  echo "$bench_line"
  echo

  rm -f "$run_log"
}

if [ "${1:-}" = "" ] || [ "${1:-}" = "hybrid" ]; then
  bench_variant hybrid
fi
if [ "${1:-}" = "" ] || [ "${1:-}" = "full" ]; then
  bench_variant full
fi
