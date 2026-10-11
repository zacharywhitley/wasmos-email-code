#!/usr/bin/env bash
# scripts/bench-embed-ndcg.sh — BEIR-shaped retrieval quality
# validation for the quantization recommendation.
#
# The single-vector cosine-to-fp32 numbers in §7.9 (0.974 for
# quantized, 0.880 for q4f16) are misleading — they measure
# global rotation-like distortion that doesn't affect retrieval
# ranking.  The single-anchor rank-preservation check I did next
# (spec §7.9) showed rankings are identical across precisions,
# but only on 3 texts.  This harness runs a proper mini-BEIR
# test: an 8-doc corpus × 4 queries × hand-graded relevance,
# scored via nDCG@10 per precision.
#
# Corpus + queries + relevance labels are baked into the
# Python scorer at scripts/lib/ndcg_score.py.  The shell script
# just drives the embed runner to produce vectors for each
# text × precision, then hands the vectors to the scorer.
#
# Wall-time: each embed invocation is ~5-8s on q4f16 warm,
# ~10-15s on quantized warm; fp32 is 50-80s.  Full 12-embed run
# takes 20-30 min including cooldowns.  Fp32 opt-in via env-var
# (default off) — the rank-preservation test already shows fp32
# ranks match quantized within 0.7% pairwise cos.
#
# Env knobs:
#   BIN, COMPONENT   embed runner + composed wasm
#   PARENT_MODEL_DIR parent dir containing nomic-*/ bundles
#                    (default: /Users/…/tmp/nomic-quant-bundles)
#   PRECISIONS       space-separated list — default "quantized q4f16"
#                    (fp32 opt-in: "fp32 quantized q4f16")
#   OUT_DIR          per-precision vector output (default: /tmp/ndcg)

set -uo pipefail

BIN="${BIN:-/Users/zacharywhitley/git/cognition/target/release/embed-component-wasmos-linked}"
COMPONENT="${COMPONENT:-/Users/zacharywhitley/git/cognition/dist/nomic-ai-nomic-embed-text-v1.5.composed.wasm}"
PARENT_MODEL_DIR_BASE="${PARENT_MODEL_DIR_BASE:-/Users/zacharywhitley/.claude/jobs/6fa1b494/tmp}"
PRECISIONS="${PRECISIONS:-quantized q4f16}"
OUT_DIR="${OUT_DIR:-/tmp/ndcg}"

: "${ORT_DYLIB_PATH:?ORT_DYLIB_PATH must be set}"

unset WASI_SDK_PATH WASI_SDK_DIR WASI_SDK_PREFIX

# BEIR-shaped corpus + queries + relevance labels.  Kept short so
# a full run finishes in a reasonable wall-clock budget.  Two
# topics: computing (docs 0-3) and cooking (docs 4-7).  Queries
# span both topics with mixed specificity.
declare -a DOCS=(
    "The Rust programming language emphasizes memory safety without garbage collection."
    "Cargo is the official package manager and build tool for Rust."
    "Ownership and borrowing are Rust's core mechanisms for compile-time memory safety."
    "Concurrent programming in Rust is safe by construction via the type system."
    "Sourdough bread relies on a wild-yeast starter for its characteristic tangy flavor."
    "A properly seasoned cast-iron skillet outperforms most non-stick pans for searing."
    "Fermentation transforms flour and water into a living dough over hours or days."
    "Braising tough cuts of meat at low temperature yields tender, flavorful results."
)

declare -a QUERIES=(
    "How does Rust prevent memory corruption bugs?"
    "What tool builds and manages dependencies in a Rust project?"
    "Why does sourdough taste different from commercial yeast bread?"
    "How do you cook tough beef so it becomes tender?"
)

# Relevance labels: for each query, a space-separated list of
# doc indices that are relevant.  Used by the nDCG scorer.
declare -a RELEVANCE=(
    "0 2"     # Q0 (memory safety) → doc 0 (memory safety), doc 2 (ownership)
    "1"       # Q1 (build tool) → doc 1 (cargo)
    "4 6"     # Q2 (sourdough) → doc 4 (sourdough starter), doc 6 (fermentation)
    "7"       # Q3 (tender beef) → doc 7 (braising)
)

JSON_BKT='{"web-gpu":{"storage-buffer-cache-mode":"bucket","uniform-buffer-cache-mode":"bucket","query-resolve-buffer-cache-mode":"bucket","default-buffer-cache-mode":"bucket"}}'

mkdir -p "$OUT_DIR"

# Directory-per-precision layout for the scorer.  Precision name
# maps to the pre-staged nomic-<precision>/ bundle dir with the
# corresponding model.onnx.  fp32 uses the workspace's canonical
# `cognition-models` parent instead.
model_dir_for() {
    case "$1" in
        fp32) echo "/Users/zacharywhitley/git/cognition-models" ;;
        *)    echo "$PARENT_MODEL_DIR_BASE/nomic-$1" ;;
    esac
}

echo "=== bench-embed-ndcg ==="
echo "corpus: ${#DOCS[@]} docs, ${#QUERIES[@]} queries"
echo "precisions: $PRECISIONS"
echo "out-dir:    $OUT_DIR"
echo ""

for precision in $PRECISIONS; do
    mdir=$(model_dir_for "$precision")
    if [ ! -d "$mdir/nomic-embed-text-v1.5" ]; then
        echo "SKIP $precision (bundle not staged at $mdir/nomic-embed-text-v1.5)"
        continue
    fi
    pdir="$OUT_DIR/$precision"
    mkdir -p "$pdir"
    echo "── $precision (bundle: $mdir) ──"
    # docs
    for i in "${!DOCS[@]}"; do
        out="$pdir/doc-$i.json"
        [ -f "$out" ] && { echo "  doc-$i already cached"; continue; }
        t=$(INFERENCE_PROVIDER_ORT_EP_OPTIONS_JSON="$JSON_BKT" \
            "$BIN" --component "$COMPONENT" \
                   --model-dir "$mdir" \
                   --text "${DOCS[$i]}" \
                   --execution-provider web-gpu \
                   --output "$out" 2>&1 | grep -E '^inference:' | awk '{print $2}')
        echo "  doc-$i: $t"
        sleep 5
    done
    # queries
    for i in "${!QUERIES[@]}"; do
        out="$pdir/query-$i.json"
        [ -f "$out" ] && { echo "  query-$i already cached"; continue; }
        t=$(INFERENCE_PROVIDER_ORT_EP_OPTIONS_JSON="$JSON_BKT" \
            "$BIN" --component "$COMPONENT" \
                   --model-dir "$mdir" \
                   --text "${QUERIES[$i]}" \
                   --execution-provider web-gpu \
                   --output "$out" 2>&1 | grep -E '^inference:' | awk '{print $2}')
        echo "  query-$i: $t"
        sleep 5
    done
    echo ""
done

# Write the relevance labels alongside the vectors so the Python
# scorer picks them up without duplicating the corpus definition.
# Plain bash JSON emit — the earlier python-heredoc attempt tripped
# on bash-array quoting quirks.
{
    echo '{'
    for i in "${!RELEVANCE[@]}"; do
        r="${RELEVANCE[$i]}"
        idxs=$(echo "$r" | tr ' ' ',')
        sep=","
        [ "$i" -eq $(( ${#RELEVANCE[@]} - 1 )) ] && sep=""
        printf '  "%d": [%s]%s\n' "$i" "$idxs" "$sep"
    done
    echo '}'
} > "$OUT_DIR/relevance.json"

echo "=== scoring ==="
python3 /Users/zacharywhitley/git/cognition/scripts/lib/ndcg_score.py "$OUT_DIR" "$PRECISIONS"
