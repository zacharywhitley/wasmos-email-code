#!/usr/bin/env bash
# Bench harness for the wasi-nn-embed-smoke `embed-batch` verb —
# INFLECT_BATCH_PROMPTS=N runs N embeddings through ONE cached
# graph in one WIT crossing. Sibling of
# scripts/bench-native-wasi-nn-embed-ort.sh but exercises the
# bulk API instead of the single-shot verb.
#
# ## Usage
#
#   INFLECT_BATCH_PROMPTS=10 scripts/bench-native-wasi-nn-embed-batch.sh
#   scripts/bench-native-wasi-nn-embed-batch.sh --lane=xnnpack
#   scripts/bench-native-wasi-nn-embed-batch.sh --lane=ort --prompts=32

set -euo pipefail
cd "$(dirname "$0")/.."

LANE="ort"
PROMPTS="${INFLECT_BATCH_PROMPTS:-10}"
for arg in "$@"; do
  case "$arg" in
    --lane=*)     LANE="${arg#*=}" ;;
    --prompts=*)  PROMPTS="${arg#*=}" ;;
    -h|--help)    grep -E '^#' "$0" | sed 's/^# //' | head -15; exit 0 ;;
    *) echo "unknown arg: $arg" >&2; exit 2 ;;
  esac
done

if [ -z "${EXECUTORCH_RS_EXECUTORCH_LIB_DIR:-}" ]; then
    for _cand in "$HOME/git/executorch"/pip-out/temp.macosx-*/cmake-out; do
        [ -f "$_cand/libexecutorch.a" ] || continue
        EXECUTORCH_RS_EXECUTORCH_LIB_DIR="$_cand"; export EXECUTORCH_RS_EXECUTORCH_LIB_DIR; break
    done
fi
[ -n "${EXECUTORCH_RS_EXECUTORCH_LIB_DIR:-}" ] || { echo "SKIP: EXECUTORCH_RS_EXECUTORCH_LIB_DIR required" >&2; exit 0; }

if [ -z "${LITERT_LIB_DIR:-}" ]; then
    for _cand in "$HOME/git/LiteRT/cmake_build_c_api"; do
        [ -f "$_cand/libtensorflowlite_c.dylib" ] || continue
        LITERT_LIB_DIR="$_cand"; export LITERT_LIB_DIR; break
    done
fi
[ -n "${LITERT_LIB_DIR:-}" ] || { echo "SKIP: LITERT_LIB_DIR required (shared host binary dep)" >&2; exit 0; }

MODEL_DIR="${E5_SMALL_V2_ROOT:-$HOME/git/cognition-models/e5-small-v2}"
FIXTURE_DIR="${EMBED_FIXTURE_DIR:-/tmp/e5-fixture-128}"

if [ ! -f "$FIXTURE_DIR/input_ids.bin" ]; then
    echo "==> generating fixture at $FIXTURE_DIR (pad-to=128)" >&2
    python3 scripts/tokenize-e5-small.py --pad-to=128 \
        "query: what is the capital of France" \
        "$MODEL_DIR" "$FIXTURE_DIR" >&2
fi

case "$LANE" in
    ort)
        [ -f "$MODEL_DIR/model.onnx" ] || { echo "SKIP: $MODEL_DIR/model.onnx missing" >&2; exit 0; }
        bash scripts/compose-wasi-nn-embed-ort-native.sh >&2
        COMPOSED="target/wasm32-wasip1/release/wasi-nn-embed-ort-native-composed.wasm"
        MODEL_ARG="/models/model.onnx?encoding=onnx"
        DELEGATE_ENV=""
        ;;
    litert)
        [ -f "$MODEL_DIR/model.tflite" ] || { echo "SKIP: $MODEL_DIR/model.tflite missing" >&2; exit 0; }
        bash scripts/compose-wasi-nn-embed-litert-native.sh >&2
        COMPOSED="target/wasm32-wasip1/release/wasi-nn-embed-litert-native-composed.wasm"
        MODEL_ARG="/models/model.tflite?encoding=tflite"
        DELEGATE_ENV=""
        ;;
    xnnpack|litert-xnnpack)
        [ -f "$MODEL_DIR/model.tflite" ] || { echo "SKIP: $MODEL_DIR/model.tflite missing" >&2; exit 0; }
        bash scripts/compose-wasi-nn-embed-litert-native.sh >&2
        COMPOSED="target/wasm32-wasip1/release/wasi-nn-embed-litert-native-composed.wasm"
        MODEL_ARG="/models/model.tflite?encoding=tflite"
        DELEGATE_ENV="--env LITERT_DELEGATE=xnnpack"
        ;;
    *) echo "unknown --lane: $LANE (ort|litert|xnnpack)" >&2; exit 2 ;;
esac

NATIVE_BUILD_QUIET=1 ./scripts/native-build.sh build --release -p wasi-nn-native-host >&2
HOST_BIN="$(pwd)/target/release/wasi-nn-native-host"
export DYLD_LIBRARY_PATH="$LITERT_LIB_DIR${DYLD_LIBRARY_PATH:+:$DYLD_LIBRARY_PATH}"

echo "--- lane=$LANE prompts=$PROMPTS ---" >&2
inner_stderr="$(mktemp -t bench-embed-batch.stderr.XXXX)"
"$HOST_BIN" \
    --component "$COMPOSED" \
    --dir "$FIXTURE_DIR:/fixtures" \
    --dir "$MODEL_DIR:/models" \
    --image /fixtures \
    --model "$MODEL_ARG" \
    --runs 1 \
    --env INFLECT_BATCH_PROMPTS="$PROMPTS" \
    $DELEGATE_ENV \
    >/dev/null 2>"$inner_stderr" || {
        echo "subprocess failed" >&2
        tail -20 "$inner_stderr" >&2
        rm -f "$inner_stderr"
        exit 1
    }

batch_line="$(grep -m1 'BATCH:' "$inner_stderr" | sed 's/^.*BATCH:/BATCH:/')"
rm -f "$inner_stderr"
[ -n "$batch_line" ] || { echo "no BATCH: line" >&2; exit 1; }

per_prompt=$(echo "$batch_line" | grep -oE 'per_prompt_inference_ms=[^ ]+' | cut -d= -f2)
total=$(echo "$batch_line" | grep -oE 'total_inference_ms=[^ ]+' | cut -d= -f2)
fts=$(echo "$batch_line" | grep -oE 'first_token_sum=[^ ]+' | cut -d= -f2)
seq=$(echo "$batch_line" | grep -oE 'seq_len=[^ ]+' | cut -d= -f2)

echo
echo "=== embed-batch (lane=$LANE, prompts=$PROMPTS, seq_len=$seq) ==="
printf "%-14s %14s\n" "total_ms"        "$total"
printf "%-14s %14s\n" "per_prompt_ms"   "$per_prompt"
printf "%-14s %14s\n" "first_token_sum" "$fts"
echo
echo "$batch_line"
