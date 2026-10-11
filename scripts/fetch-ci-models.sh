#!/usr/bin/env bash
# Fetch the publicly-hosted model bundles the Strategy 2 CI job needs.
#
# Coverage today:
#   - nomic-ai/nomic-embed-text-v1.5 (ONNX + tokenizer + config) — feeds
#     embed-component-wasmos-linked/tests/e2e.rs, the cosine >= 0.9999 gate
#     against the reference embedding fixture at
#     crates/embed-component/tests/fixtures/reference_embedding.json.
#   - intfloat/e5-small-v2 (ONNX + tokenizer + config) — feeds
#     embed-e5-component-wasmos-linked/tests/e2e.rs, the five M12
#     acceptance cases (cosine >= 0.9999, dim = 384, Classification ->
#     Err(Unsupported), non-384 target-dim -> Err(InvalidInput),
#     determinism) against the reference fixture at
#     crates/embed-e5-component/tests/fixtures/reference_embedding.json.
#   - cabelo/yolov8/yolov8n.onnx (ONNX) + ultralytics bus.jpg — feeds
#     detect-component-wasmos-linked/tests/e2e.rs, the "four person + one
#     bus" IoU tolerance-band gate. The obvious Xenova/yolov8n and
#     onnx-community/yolov8n mirrors are gated (HTTP 401 without an
#     accepted Ultralytics license on a HuggingFace account); the
#     cabelo mirror is an ungated re-upload with the same
#     `[1,3,640,640] -> [1,84,8400]` graph, and the IoU >= 0.85 gate
#     is loose enough to absorb the last-bit rounding differences from
#     a different pytorch export version.
#
# Explicitly NOT covered here (documented gaps — see README §CI):
#   - Inflect nano / micro ONNX (inflect-component-wasmos-linked/tests/
#     and the local Inflect micro e2e): the ONNX graphs are derived
#     from PyTorch weights on HuggingFace via
#     inflect-tts/inference-nodejs/scripts/export_onnx.py; there is no
#     public URL for the pre-exported .onnx pair. Running the export
#     step in CI would pull torch + huggingface_hub (~1 GB) and cost
#     more than the numerics gate saves. The nano/micro MD5 gates stay
#     a local-only check today.
#   - TVM tunings: the tune wall clock is ~18 min per model per target;
#     too expensive for every-PR CI. Local-only.
#
# The script is idempotent — a file already at its destination is left
# alone, so an actions/cache hit is a no-op. Individual download
# failures are logged and swallowed (exit 0 overall); the e2e tests
# self-skip on any missing input, so a transient HuggingFace outage
# degrades the job to "the affected gate didn't run" rather than
# failing the whole workflow.
#
# Env vars:
#   MODELS_ROOT  where to stage the trees (default:
#                ${GITHUB_WORKSPACE:-$PWD}/ci-models).
#
# On success this script also prints the paths the workflow should
# export as NOMIC_MODEL_DIR, E5_MODEL_DIR, and YOLOV8N_MODEL_DIR.

set -uo pipefail

MODELS_ROOT="${MODELS_ROOT:-${GITHUB_WORKSPACE:-$PWD}/ci-models}"
NOMIC_DIR="$MODELS_ROOT/nomic-embed-text-v1.5"
E5_DIR="$MODELS_ROOT/e5-small-v2"
YOLO_DIR="$MODELS_ROOT/yolov8n"
MOBILENET_LITERT_DIR="$MODELS_ROOT/mobilenet-v2-litert"

fetch() {
  local url=$1
  local dest=$2
  if [ -s "$dest" ]; then
    printf 'cached: %s\n' "$dest"
    return 0
  fi
  mkdir -p "$(dirname "$dest")"
  printf 'fetching: %s\n         -> %s\n' "$url" "$dest"
  if curl -fL --retry 3 --retry-delay 5 --connect-timeout 30 \
       --max-time 600 -o "$dest.part" "$url"; then
    mv "$dest.part" "$dest"
    return 0
  fi
  rm -f "$dest.part"
  printf 'WARN: fetch failed for %s (dependent tests will self-skip)\n' "$url" >&2
  return 1
}

# ── nomic-embed-text-v1.5 ─────────────────────────────────────────────
# embed-component-wasmos-linked/tests/e2e.rs expects `model.onnx` and
# `tokenizer.json` directly under $NOMIC_MODEL_DIR (see the required[]
# slice in the test). Place them at the top level; the upstream repo's
# canonical layout puts model.onnx under onnx/ so download that path
# directly to the flat location the embedder expects.
NOMIC_BASE="https://huggingface.co/nomic-ai/nomic-embed-text-v1.5/resolve/main"
fetch "$NOMIC_BASE/onnx/model.onnx"   "$NOMIC_DIR/model.onnx"     || true
fetch "$NOMIC_BASE/tokenizer.json"    "$NOMIC_DIR/tokenizer.json" || true
fetch "$NOMIC_BASE/config.json"       "$NOMIC_DIR/config.json"    || true

# ── intfloat/e5-small-v2 ──────────────────────────────────────────────
# embed-e5-component-wasmos-linked/tests/e2e.rs expects `model.onnx` and
# `tokenizer.json` directly under $E5_MODEL_DIR. Unlike nomic, the
# e5-small-v2 HF repo already places model.onnx at the top level (see
# crates/embed-e5-component/scripts/fetch_model.sh), so both files
# download to their expected flat locations without symlink gymnastics.
E5_BASE="https://huggingface.co/intfloat/e5-small-v2/resolve/main"
fetch "$E5_BASE/model.onnx"        "$E5_DIR/model.onnx"     || true
fetch "$E5_BASE/tokenizer.json"    "$E5_DIR/tokenizer.json" || true
fetch "$E5_BASE/config.json"       "$E5_DIR/config.json"    || true

# ── YOLOv8n (COCO detection) ──────────────────────────────────────────
# detect-component-wasmos-linked/tests/e2e.rs needs model.onnx +
# labels.json + bus.jpg under $YOLOV8N_MODEL_DIR. Ungated public ONNX
# mirror at cabelo/yolov8; the COCO label set is fixed so we write it
# inline rather than depending on a separate download.
YOLO_BASE="https://huggingface.co/cabelo/yolov8/resolve/main"
fetch "$YOLO_BASE/yolov8n.onnx" "$YOLO_DIR/model.onnx" || true
fetch "https://raw.githubusercontent.com/ultralytics/ultralytics/main/ultralytics/assets/bus.jpg" \
      "$YOLO_DIR/bus.jpg" || true
if [ ! -s "$YOLO_DIR/labels.json" ]; then
  mkdir -p "$YOLO_DIR"
  cat > "$YOLO_DIR/labels.json" <<'JSON'
["person","bicycle","car","motorcycle","airplane","bus","train","truck","boat","traffic light","fire hydrant","stop sign","parking meter","bench","bird","cat","dog","horse","sheep","cow","elephant","bear","zebra","giraffe","backpack","umbrella","handbag","tie","suitcase","frisbee","skis","snowboard","sports ball","kite","baseball bat","baseball glove","skateboard","surfboard","tennis racket","bottle","wine glass","cup","fork","knife","spoon","bowl","banana","apple","sandwich","orange","broccoli","carrot","hot dog","pizza","donut","cake","chair","couch","potted plant","bed","dining table","toilet","tv","laptop","mouse","remote","keyboard","cell phone","microwave","oven","toaster","sink","refrigerator","book","clock","vase","scissors","teddy bear","hair drier","toothbrush"]
JSON
fi

# ── MobileNetV2 1.0 224 float (LiteRT bench fixture) ─────────────────
# bench-wasi-nn-litert-*.sh and litert-bench-native expect
# mobilenet_v2_1.0_224.tflite at $MOBILENET_LITERT_DIR. Google's
# official float mirror ships the .tflite inside a .tgz tarball, so
# unpack after fetch. Non-fatal on failure (bench targets self-skip).
MOBILENET_LITERT_FILE="$MOBILENET_LITERT_DIR/mobilenet_v2_1.0_224.tflite"
MOBILENET_LITERT_URL="https://storage.googleapis.com/download.tensorflow.org/models/tflite_11_05_08/mobilenet_v2_1.0_224.tgz"
if [ ! -s "$MOBILENET_LITERT_FILE" ]; then
  mkdir -p "$MOBILENET_LITERT_DIR"
  MOBILENET_TMP="$(mktemp -d)"
  if fetch "$MOBILENET_LITERT_URL" "$MOBILENET_TMP/model.tgz"; then
    if tar -xzf "$MOBILENET_TMP/model.tgz" -C "$MOBILENET_TMP" 2>/dev/null; then
      SRC="$(find "$MOBILENET_TMP" -maxdepth 3 -name '*.tflite' -type f | head -1)"
      if [ -n "${SRC:-}" ]; then
        mv "$SRC" "$MOBILENET_LITERT_FILE"
      else
        printf 'WARN: mobilenet-v2 tarball had no .tflite; litert bench self-skips\n' >&2
      fi
    else
      printf 'WARN: mobilenet-v2 tarball extract failed; litert bench self-skips\n' >&2
    fi
  fi
  rm -rf "$MOBILENET_TMP"
else
  printf 'cached: %s\n' "$MOBILENET_LITERT_FILE"
fi

printf '\nstaged model tree at %s:\n' "$MODELS_ROOT"
if command -v du >/dev/null 2>&1; then
  find "$MODELS_ROOT" -type f -exec du -h {} \; 2>/dev/null | sort -k2
fi

# Emit workflow-consumable paths (harmless when run outside Actions).
if [ -n "${GITHUB_ENV:-}" ] && [ -w "${GITHUB_ENV}" ]; then
  {
    printf 'NOMIC_MODEL_DIR=%s\n' "$NOMIC_DIR"
    printf 'E5_MODEL_DIR=%s\n' "$E5_DIR"
    printf 'YOLOV8N_MODEL_DIR=%s\n' "$YOLO_DIR"
    printf 'MOBILENET_LITERT_DIR=%s\n' "$MOBILENET_LITERT_DIR"
  } >> "$GITHUB_ENV"
fi

exit 0
