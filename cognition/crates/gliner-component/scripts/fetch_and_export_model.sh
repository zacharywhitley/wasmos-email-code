#!/usr/bin/env bash
# Fetch, ONNX-export, and INT8-quantize the reference GLiNER model.
#
# Reference model: knowledgator/gliner-multitask-v1.0 (apache-2.0). The
# HuggingFace repo ships PyTorch weights only (`pytorch_model.bin`,
# ~3.64 GB) — no ONNX. Stock `optimum-cli export onnx` does not
# understand GLiNER's custom `gliner_config.json`; the export path goes
# through the `gliner` Python package's own `GLiNER.to_onnx()` method.
#
# After the fp32 ONNX export we INT8-quantize via
# `onnxruntime.quantization.quantize_dynamic` — the fp32 export is
# ~3.64 GB which does not fit browser wasm32 memory alongside session
# activations (4 GB ceiling). INT8-quantized lands at ~900 MB.
#
# Prerequisites:
#   - Python 3.10+
#   - pip install: gliner, onnx, onnxruntime, huggingface-hub
#   - ~5 GB free disk for the transient fp32 export
#
# Environment variables (all optional):
#   GLINER_MODEL_DIR    — where to stage the fetched + exported model.
#                         Default: $HOME/git/cognition-models/gliner-multitask-v1.0
#   GLINER_MODEL_ID     — HF repo id. Default: knowledgator/gliner-multitask-v1.0
#   GLINER_SKIP_FETCH   — set to 1 to skip the huggingface-hub download
#                         step (assume weights already present).
#   GLINER_SKIP_ONNX    — set to 1 to skip the ONNX export step
#                         (both fp32 + INT8 skipped; they run together
#                         in a single `export_to_onnx(quantize=True)`
#                         call).
#
# Post-run layout (under $GLINER_MODEL_DIR):
#   pytorch_model.bin           — original weights (~3.64 GB)
#   tokenizer.json              — HF tokenizer, ships with the repo
#   spm.model                   — SentencePiece backing
#   gliner_config.json          — GLiNER-specific architecture config
#   onnx/model.onnx             — full-precision export (~3.64 GB)
#   onnx/model_quantized.onnx   — dynamic-INT8 export (~900 MB) ← shippable
#   model.onnx                  — symlink → onnx/model_quantized.onnx (adopt-mode
#                                 + native-embedder loaders look here first)
set -euo pipefail

MODEL_ID="${GLINER_MODEL_ID:-knowledgator/gliner-multitask-v1.0}"
MODEL_DIR="${GLINER_MODEL_DIR:-$HOME/git/cognition-models/gliner-multitask-v1.0}"

mkdir -p "$MODEL_DIR"
mkdir -p "$MODEL_DIR/onnx"

if [[ "${GLINER_SKIP_FETCH:-0}" != "1" ]]; then
  echo "==> Fetching $MODEL_ID into $MODEL_DIR"
  # hf CLI ships with huggingface-hub >= 0.23; falls back to hf_transfer
  # for parallelised downloads if `HF_HUB_ENABLE_HF_TRANSFER=1` is set
  # and `pip install hf_transfer` succeeded. Neither is required.
  hf download "$MODEL_ID" --local-dir "$MODEL_DIR" \
    --include "pytorch_model.bin" \
    --include "tokenizer.json" \
    --include "tokenizer_config.json" \
    --include "special_tokens_map.json" \
    --include "added_tokens.json" \
    --include "spm.model" \
    --include "gliner_config.json" \
    --include "README.md"
else
  echo "==> Skipping fetch (GLINER_SKIP_FETCH=1)"
fi

# Export MODEL_DIR_PY so the heredoc'd python step can pick it up
# via os.environ.
export MODEL_DIR_PY="$MODEL_DIR"

if [[ "${GLINER_SKIP_ONNX:-0}" != "1" ]]; then
  echo "==> Exporting fp32 + INT8 ONNX via GLiNER.export_to_onnx(quantize=True)"
  # gliner 0.2.28's `export_to_onnx(save_dir, quantize=True, opset=19)`
  # runs both the fp32 torch.onnx.export AND the
  # onnxruntime.quantization.quantize_dynamic in a single method call —
  # much simpler than driving them separately (and it knows the
  # GLiNER-specific ONNX input spec so the concrete-exporter subclass
  # picks the right dummy-input keys). Produces `model.onnx` (fp32) +
  # `model_quantized.onnx` (INT8) side by side.
  python3 <<'PYEOF'
import os, sys
try:
    from gliner import GLiNER
except ImportError:
    sys.stderr.write("gliner not installed — run: pip install gliner\n")
    sys.exit(1)
model_dir = os.environ["MODEL_DIR_PY"]
save_dir = os.path.join(model_dir, "onnx")
print(f"    loading GLiNER from {model_dir}...")
m = GLiNER.from_pretrained(model_dir, load_tokenizer=True)
print(f"    exporting to {save_dir}/ (quantize=True)...")
paths = m.export_to_onnx(save_dir=save_dir, quantize=True, opset=19)
print("    export results:")
for k, v in paths.items():
    if v and os.path.exists(v):
        print(f"      {k}: {v}  ({os.path.getsize(v) / 1e9:.2f} GB)")
PYEOF
else
  echo "==> Skipping ONNX export (GLINER_SKIP_ONNX=1)"
fi

# Symlink so the adopt-mode + native loaders find model.onnx at the
# standard location. Point at model_quantized.onnx (INT8) — the fp32
# won't fit browser wasm32 memory alongside session activations. Same
# pattern crates/embed-component/scripts/fetch_model.sh uses.
if [[ -f "$MODEL_DIR/onnx/model_quantized.onnx" ]]; then
  ln -sf "onnx/model_quantized.onnx" "$MODEL_DIR/model.onnx"
elif [[ -f "$MODEL_DIR/onnx/model.onnx" ]]; then
  # No quantized version — fall back to the fp32 export.
  ln -sf "onnx/model.onnx" "$MODEL_DIR/model.onnx"
fi

echo ""
echo "==> Done. Layout:"
ls -lh "$MODEL_DIR" | grep -v '^total' | awk '{print "    " $NF ":", $5}'
echo ""
echo "    model.onnx -> $(readlink "$MODEL_DIR/model.onnx")"
