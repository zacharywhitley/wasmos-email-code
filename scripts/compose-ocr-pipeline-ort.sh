#!/usr/bin/env bash
# scripts/compose-ocr-pipeline-ort.sh — plan-v1 composition
# recipe for the full OCR pipeline artifact.
#
# Layered plug (hand-wired; see scripts/plan-composition/
# ocr-pipeline-ort/pipeline.wac for the wiring rationale):
#
#   crates/text-detect-component/            — imports inference +
#                                              cancel; exports
#                                              tegmentum:ai/vision
#                                              (empty-label per-region
#                                              boxes)
#   crates/trocr-recognize-component/        — imports inference +
#                                              cancel +
#                                              tegmentum:tokenizer/
#                                              tokenizer-source;
#                                              exports vision +
#                                              text-recognize
#   crates/ocr-pipeline-component/           — imports vision +
#                                              text-recognize +
#                                              cancel; exports
#                                              tegmentum:ai/vision
#   crates/inference-provider-ort/           — provides
#                                              tegmentum:ai/inference
#   stringcheese-tokenizer-component-hf-source
#                                            — provides
#                                              tegmentum:tokenizer/
#                                              tokenizer-source
#   → dist/ocr-pipeline-ort.wasm
#
# text-detect and trocr both import inference and both export
# vision under different roles, so the wac source doesn't fit the
# spread-only plan_compose_pair helper — it lives at
# scripts/plan-composition/ocr-pipeline-ort/pipeline.wac and is
# driven through the raw cognitionc plan + submit-plan pair
# (same shape as scripts/compose-image-classify-litert-plan.sh).
#
# The composed artifact imports host:onnx-runtime@0.1.0 +
# host:artifact-service@0.2.1 + cancel + wasi:*, all satisfied by
# the wasmos-linked runner at crates/ocr-pipeline-composed-host/.
# Exports tegmentum:ai/vision — one Detection per source-image
# region carrying both the bbox AND the recognized text as its
# label.
#
# Override component paths with env vars for local iteration:
#   OCR_PIPELINE_WASM=/abs/path bash scripts/compose-ocr-pipeline-ort.sh
#   TEXT_DETECT_WASM=/abs/path bash scripts/compose-ocr-pipeline-ort.sh
#   TROCR_RECOGNIZE_WASM=/abs/path bash scripts/compose-ocr-pipeline-ort.sh
#   INFERENCE_PROVIDER_WASM=/abs/path bash scripts/compose-ocr-pipeline-ort.sh
#   STRINGCHEESE_TOKENIZER_HF_SOURCE_WASM=/abs/path bash scripts/compose-ocr-pipeline-ort.sh

set -euo pipefail

# Migrated off cargo-component. See [[cargo-component-migration-recipe]].
. "$(dirname "$0")/lib/componentize.sh"

cd "$(dirname "$0")/.."

mkdir -p dist

TARGET=target/wasm32-wasip1/release
PLAN_DIR=scripts/plan-composition/ocr-pipeline-ort
COMPONENTS_DIR="$PLAN_DIR/components"
COGNITIONC="${COGNITIONC:-$HOME/git/xet-wasm/target/debug/cognitionc}"

# ── 0. Preflight ──────────────────────────────────────────────────────
if [ ! -x "$COGNITIONC" ]; then
    echo "==> building cognitionc"
    (cd "$HOME/git/xet-wasm" && cargo build -p cognitionc --bin cognitionc) || {
        echo "error: cognitionc build failed" >&2
        exit 1
    }
fi

# ── 1. Locate / build the five inputs ─────────────────────────────────
OCR_PIPELINE_WASM="${OCR_PIPELINE_WASM:-$TARGET/ocr_pipeline_component.wasm}"
TEXT_DETECT_WASM="${TEXT_DETECT_WASM:-$TARGET/text_detect_component.wasm}"
TROCR_RECOGNIZE_WASM="${TROCR_RECOGNIZE_WASM:-$TARGET/trocr_recognize_component.wasm}"
INFERENCE_PROVIDER_WASM="${INFERENCE_PROVIDER_WASM:-$TARGET/inference_provider_ort.wasm}"
# Runtime-bytes satisfier for tegmentum:tokenizer/tokenizer-source.
# Built from the stringcheese sibling checkout — same path
# scripts/compose.sh's Embed/E5/GLiNER recipes use.
TOKENIZER_HF_SOURCE_DEFAULT_COMPONENT="../stringcheese/crates/stringcheese-tokenizer-component-hf-source/target/wasm32-wasip1/release/stringcheese_tokenizer_component_hf_source.component.wasm"
TOKENIZER_HF_SOURCE_DEFAULT_CORE="../stringcheese/crates/stringcheese-tokenizer-component-hf-source/target/wasm32-wasip1/release/stringcheese_tokenizer_component_hf_source.wasm"
if [ -n "${STRINGCHEESE_TOKENIZER_HF_SOURCE_WASM:-}" ]; then
    TOKENIZER_HF_SOURCE="$STRINGCHEESE_TOKENIZER_HF_SOURCE_WASM"
elif [ -f "$TOKENIZER_HF_SOURCE_DEFAULT_COMPONENT" ]; then
    TOKENIZER_HF_SOURCE="$TOKENIZER_HF_SOURCE_DEFAULT_COMPONENT"
else
    TOKENIZER_HF_SOURCE="$TOKENIZER_HF_SOURCE_DEFAULT_CORE"
fi

# Build each of the four in-tree crates if their .wasm is
# missing.  The stringcheese sibling isn't in-tree, so fail
# loudly if it's not built.
[ -f "$OCR_PIPELINE_WASM" ]     || componentize_crate ocr-pipeline-component
[ -f "$TEXT_DETECT_WASM" ]      || componentize_crate text-detect-component
[ -f "$TROCR_RECOGNIZE_WASM" ]  || componentize_crate trocr-recognize-component
[ -f "$INFERENCE_PROVIDER_WASM" ] || componentize_crate inference-provider-ort

if [ ! -f "$TOKENIZER_HF_SOURCE" ]; then
    echo "error: tokenizer-source satisfier not found at $TOKENIZER_HF_SOURCE" >&2
    echo "       Build the stringcheese sibling with:" >&2
    echo "         cd ../stringcheese/crates/stringcheese-tokenizer-component-hf-source" >&2
    echo "         cargo component build --release --target wasm32-wasip1 --features wit-component" >&2
    echo "       or override STRINGCHEESE_TOKENIZER_HF_SOURCE_WASM=... to point at a build elsewhere." >&2
    exit 1
fi

for f in "$OCR_PIPELINE_WASM" "$TEXT_DETECT_WASM" "$TROCR_RECOGNIZE_WASM" "$INFERENCE_PROVIDER_WASM" "$TOKENIZER_HF_SOURCE"; do
    [ -f "$f" ] || { echo "error: missing input: $f" >&2; exit 1; }
done

# ── 2. Stage components into the plan dir + blob dir ─────────────────
echo "==> staging components → $COMPONENTS_DIR/"
mkdir -p "$COMPONENTS_DIR"
cp -f "$OCR_PIPELINE_WASM"          "$COMPONENTS_DIR/ocr_pipeline_component.wasm"
cp -f "$TEXT_DETECT_WASM"           "$COMPONENTS_DIR/text_detect_component.wasm"
cp -f "$TROCR_RECOGNIZE_WASM"       "$COMPONENTS_DIR/trocr_recognize_component.wasm"
cp -f "$INFERENCE_PROVIDER_WASM"    "$COMPONENTS_DIR/inference_provider_ort.wasm"
cp -f "$TOKENIZER_HF_SOURCE"        "$COMPONENTS_DIR/stringcheese_tokenizer_component_hf_source.wasm"

BLOB_DIR="$TARGET/ocr-pipeline-ort.plan-blobs"
mkdir -p "$BLOB_DIR"
for f in "$COMPONENTS_DIR"/*.wasm; do
    digest=$(shasum -a 256 "$f" | awk '{print $1}')
    cp -f "$f" "$BLOB_DIR/$digest"
done
echo "    blob dir: $BLOB_DIR ($(ls "$BLOB_DIR" | wc -l | tr -d ' ') digest-named files)"

# ── 3. cognitionc plan → plan-v1 CBOR ─────────────────────────────────
PLAN_CBOR="$TARGET/ocr-pipeline-ort.plan.cbor"
echo "==> cognitionc plan → $PLAN_CBOR"
"$COGNITIONC" plan "$PLAN_DIR" \
    --resolve-digests \
    --emit cbor \
    > "$PLAN_CBOR"

# ── 4. cognitionc submit-plan → composed .wasm ────────────────────────
OUT="dist/ocr-pipeline-ort.wasm"
echo "==> cognitionc submit-plan → $OUT"
"$COGNITIONC" submit-plan \
    "$PLAN_CBOR" \
    --blob-dir "$BLOB_DIR" \
    --output "$OUT" \
    2>&1 | tail -8

if [ ! -f "$OUT" ]; then
    echo "error: submit-plan produced no output" >&2
    exit 1
fi
echo "    wrote $OUT ($(du -h "$OUT" | cut -f1))"

# ── 5. Validate + print residual WIT surface ─────────────────────────
echo
echo "==> validating composed artifact"
wasm-tools validate "$OUT" && echo "    PASS  wasm-tools validate"

echo
echo "==> composed artifact WIT surface (non-wasi imports/exports)"
wit_surface=$(wasm-tools component wit "$OUT")
echo "$wit_surface" \
    | grep -E "^  (import|export)" \
    | grep -Ev "^  (import|export) wasi:" \
    || true

echo
echo "==> exported seam (must include tegmentum:ai/vision)"
if echo "$wit_surface" | grep -q "^  export tegmentum:ai/vision"; then
    echo "    PASS  exports tegmentum:ai/vision"
else
    echo "    FAIL  tegmentum:ai/vision not exported" >&2
    exit 1
fi

echo
echo "==> inference + text-recognize + tokenizer must all be satisfied"
for iface in tegmentum:ai/inference tegmentum:ai/text-recognize tegmentum:tokenizer/tokenizer-source; do
    if echo "$wit_surface" | grep -qE "^  import ${iface}"; then
        echo "    FAIL  ${iface} still unresolved after plug" >&2
        exit 1
    else
        echo "    PASS  ${iface} fully satisfied"
    fi
done

echo
echo "done.  run with:"
echo "  cargo run -p ocr-pipeline-composed-host -- \\"
echo "    --component $OUT \\"
echo "    --model-dir /path/to/models \\"
echo "    --image /path/to/page.png"
