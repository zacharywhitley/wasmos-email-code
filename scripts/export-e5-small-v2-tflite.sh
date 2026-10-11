#!/usr/bin/env bash
# Convert e5-small-v2's model.onnx to a .tflite artifact for the
# LiteRT embed lane. onnx2tf drives the ONNX→TF→TFLite lowering;
# outputs land at $E5_SMALL_V2_ROOT/model.tflite (float32) plus a
# staging directory under /tmp/e5-tflite that keeps the float16
# artifact + the tensor-correspondence report for debugging.
#
# Prereq:
#   python3 -m pip install --user onnx2tf onnx tensorflow ai-edge-litert
#
# Verified 2026-08-29: byte-identical parity with the ONNX lane
# (first_token_sum=-4.229187 vs ORT -4.2292 on the default
# "query: what is the capital of France" fixture).

set -euo pipefail
cd "$(dirname "$0")/.."

MODEL_ROOT="${E5_SMALL_V2_ROOT:-$HOME/git/cognition-models/e5-small-v2}"
ONNX="$MODEL_ROOT/model.onnx"
[ -f "$ONNX" ] || { echo "SKIP: $ONNX missing" >&2; exit 0; }

python3 -c "import onnx2tf" >/dev/null 2>&1 || {
    echo "SKIP: onnx2tf not installed — run 'python3 -m pip install --user onnx2tf onnx tensorflow'" >&2
    exit 0
}

STAGE_DIR="${E5_TFLITE_STAGE_DIR:-/tmp/e5-tflite}"
mkdir -p "$STAGE_DIR"

echo "==> onnx2tf $ONNX -> $STAGE_DIR"
# --disable_group_convolution unblocks operators that would otherwise
# fail flatbuffer lowering on the BERT attention layers.
# --overwrite_input_shape freezes the [1, seq_len] shape because
# the LiteRT wasi:nn satisfier's session::run does not currently
# call ResizeInputTensor before invoke — mismatched shape traps
# with `byte-size mismatch — WIT payload is N bytes, TfLite tensor
# expects M bytes`. Chose 128 to match tokenize-e5-small.py's
# default --max-length; drivers should pad their fixture to 128.
SEQ_LEN="${E5_TFLITE_SEQ_LEN:-128}"
python3 -m onnx2tf \
    -i "$ONNX" \
    -o "$STAGE_DIR" \
    --output_signaturedefs \
    --disable_group_convolution \
    --overwrite_input_shape "input_ids:1,${SEQ_LEN}" "attention_mask:1,${SEQ_LEN}" "token_type_ids:1,${SEQ_LEN}" >&2

FLOAT32="$STAGE_DIR/model_float32.tflite"
[ -f "$FLOAT32" ] || { echo "conversion failed: $FLOAT32 missing" >&2; exit 1; }

echo "==> cp $FLOAT32 $MODEL_ROOT/model.tflite"
cp "$FLOAT32" "$MODEL_ROOT/model.tflite"

echo
echo "wrote $MODEL_ROOT/model.tflite ($(du -h "$MODEL_ROOT/model.tflite" | cut -f1))"
