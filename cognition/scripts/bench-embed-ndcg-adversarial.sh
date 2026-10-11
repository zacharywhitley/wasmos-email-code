#!/usr/bin/env bash
# scripts/bench-embed-ndcg-adversarial.sh — harder-corpus nDCG@10
# validation for the §7.9 rank-preservation claim.
#
# Companion to `bench-embed-ndcg.sh` (perfect-1.0 floor on
# well-separated topics).  This corpus DELIBERATELY packs
# topically-overlapping distractors so quantization noise has a
# chance to swap ranks.  Three-tier relevance grading (2 =
# highly relevant, 1 = tangentially relevant, 0 = unrelated)
# lets nDCG@10 discriminate finer than the binary version does.
#
# Corpus: 16 docs across three groups —
#   * Rust (mem safety, ownership, concurrency, error handling,
#     cargo, rustup, rust-analyzer, borrow checker) — 8 docs
#   * Python (dynamic typing, GC, GIL, async, pip, mypy) — 6 docs
#   * Distractors (cooking) — 2 docs
#
# Queries + graded relevance:
#   Q0 "How does Rust prevent memory corruption?"
#       highly-rel: [0 mem-safety] [1 ownership] [7 borrow-checker]
#       tangential: [2 concurrency] [3 error-handling]
#   Q1 "Rust package management workflow"
#       highly-rel: [4 cargo] [5 rustup]
#       tangential: [6 rust-analyzer] [12 pip]
#   Q2 "Python threading and parallelism limitations"
#       highly-rel: [10 gil] [11 async]
#       tangential: [9 gc] [2 concurrency]
#   Q3 "Static analysis and type checking tools"
#       highly-rel: [6 rust-analyzer] [13 mypy]
#       tangential: [0 mem-safety] [8 dynamic-typing]

set -uo pipefail

BIN="${BIN:-/Users/zacharywhitley/git/cognition/target/release/embed-component-wasmos-linked}"
COMPONENT="${COMPONENT:-/Users/zacharywhitley/git/cognition/dist/nomic-ai-nomic-embed-text-v1.5.composed.wasm}"
PARENT_MODEL_DIR_BASE="${PARENT_MODEL_DIR_BASE:-/Users/zacharywhitley/.claude/jobs/6fa1b494/tmp}"
PRECISIONS="${PRECISIONS:-quantized q4f16}"
OUT_DIR="${OUT_DIR:-/tmp/ndcg-adversarial}"

: "${ORT_DYLIB_PATH:?ORT_DYLIB_PATH must be set}"

unset WASI_SDK_PATH WASI_SDK_DIR WASI_SDK_PREFIX

declare -a DOCS=(
    # Rust — indices 0..7
    "Rust prevents memory corruption at compile time by requiring every allocation to have exactly one owner."             # 0 mem-safety
    "The ownership model in Rust transfers responsibility for freeing a value from one binding to another on move."         # 1 ownership
    "Rust's type system enforces that only one thread can mutate a value at a time, preventing data races statically."      # 2 concurrency
    "The Result type in Rust makes error paths explicit; the ? operator propagates errors up the call stack."               # 3 error-handling
    "Cargo builds Rust projects, resolves dependencies from crates.io, and runs tests defined in the manifest."             # 4 cargo
    "Rustup manages multiple Rust toolchain versions on a developer's machine, switching between stable and nightly."       # 5 rustup
    "Rust-analyzer provides on-the-fly type checking, refactoring, and autocomplete for Rust source in editors."            # 6 rust-analyzer
    "The Rust borrow checker enforces that a mutable reference is never held while another reference exists."               # 7 borrow-checker
    # Python — indices 8..13
    "Python is a dynamically typed language where variable types are determined at runtime, not declared statically."       # 8 dynamic-typing
    "Python's garbage collector uses reference counting plus a cycle-detector to reclaim memory when refs reach zero."      # 9 gc
    "The Global Interpreter Lock in CPython serializes bytecode execution, preventing true multi-threaded parallelism."     # 10 gil
    "Python's asyncio library provides cooperative multitasking via async/await, dispatching coroutines on a single thread."# 11 async
    "Pip installs Python packages from PyPI, managing dependencies declared in requirements.txt or pyproject.toml."         # 12 pip
    "Mypy performs static type checking on Python source annotated with type hints, catching type errors before runtime."   # 13 mypy
    # Distractors — indices 14..15
    "A properly seasoned cast-iron skillet outperforms non-stick pans for high-heat searing and oven-to-table cooking."     # 14 skillet
    "Sourdough bread relies on a wild-yeast starter for its characteristic tangy flavor and open crumb structure."          # 15 sourdough
)

declare -a QUERIES=(
    "How does Rust prevent memory corruption?"
    "Rust package management workflow"
    "Python threading and parallelism limitations"
    "Static analysis and type checking tools"
)

# Graded relevance: for each query, "<doc_idx>:<grade> ..." with
# grade in {1, 2}.  Docs not listed are grade 0 (unrelated).
declare -a GRADED=(
    "0:2 1:2 7:2 2:1 3:1"     # Q0
    "4:2 5:2 6:1 12:1"        # Q1
    "10:2 11:2 9:1 2:1"       # Q2
    "6:2 13:2 0:1 8:1"        # Q3
)

JSON_BKT='{"web-gpu":{"storage-buffer-cache-mode":"bucket","uniform-buffer-cache-mode":"bucket","query-resolve-buffer-cache-mode":"bucket","default-buffer-cache-mode":"bucket"}}'

mkdir -p "$OUT_DIR"

model_dir_for() {
    case "$1" in
        fp32) echo "/Users/zacharywhitley/git/cognition-models" ;;
        *)    echo "$PARENT_MODEL_DIR_BASE/nomic-$1" ;;
    esac
}

echo "=== bench-embed-ndcg-adversarial ==="
echo "corpus: ${#DOCS[@]} docs, ${#QUERIES[@]} queries, graded relevance (0/1/2)"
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
    for i in "${!DOCS[@]}"; do
        out="$pdir/doc-$i.json"
        [ -f "$out" ] && { echo "  doc-$i cached"; continue; }
        t=$(INFERENCE_PROVIDER_ORT_EP_OPTIONS_JSON="$JSON_BKT" \
            "$BIN" --component "$COMPONENT" \
                   --model-dir "$mdir" \
                   --text "${DOCS[$i]}" \
                   --execution-provider web-gpu \
                   --output "$out" 2>&1 | grep -E '^inference:' | awk '{print $2}')
        echo "  doc-$i: $t"
        sleep 5
    done
    for i in "${!QUERIES[@]}"; do
        out="$pdir/query-$i.json"
        [ -f "$out" ] && { echo "  query-$i cached"; continue; }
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

# Emit graded relevance JSON.
{
    echo '{'
    n=${#GRADED[@]}
    for i in "${!GRADED[@]}"; do
        r="${GRADED[$i]}"
        pairs=""
        for token in $r; do
            idx="${token%:*}"; grade="${token#*:}"
            [ -n "$pairs" ] && pairs+=", "
            pairs+="\"$idx\": $grade"
        done
        sep=","
        [ "$i" -eq $(( n - 1 )) ] && sep=""
        printf '  "%d": {%s}%s\n' "$i" "$pairs" "$sep"
    done
    echo '}'
} > "$OUT_DIR/relevance.json"

echo "=== scoring (graded nDCG@10) ==="
python3 /Users/zacharywhitley/git/cognition/scripts/lib/ndcg_score.py "$OUT_DIR" "$PRECISIONS" --graded
