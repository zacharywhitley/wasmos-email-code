#!/usr/bin/env bash
# fetch-mtp-fixture.sh — download an MTP-capable GGUF for the
# cognition-ggml-adapter's speculative-decoding bench.
#
# ## Context
#
# The cognition-ggml-adapter ships `mtp-speculative` as a
# feature-gated code path (`crates/cognition-ggml-adapter/src/mtp.rs`).
# Wiring is complete + graceful-fallback is verified against
# every non-MTP fixture currently in tree (commits `9d579ad7`,
# `528d04da`, `87474c6c` document the arc).
#
# What's NOT verified yet is the **speedup on an actual MTP-
# capable model** — the whole point of the code path.  The
# workspace's existing fixtures (SmolLM2-135M, Qwen2.5-0.5B,
# Llama-3.2-1B, TinyStories-656K) all lack an MTP head; they
# graceful-fallback and pay a modest MTP-init cost with no
# speculative wins.
#
# ## MTP-capable GGUFs
#
# As of 2026-09, the small-footprint MTP-capable GGUFs in
# circulation:
#
#   deepseek-v2-lite   ~15 GB Q4_K_M — MTP head confirmed
#     bartowski/DeepSeek-V2-Lite-Chat-GGUF
#     Repo: https://huggingface.co/bartowski/DeepSeek-V2-Lite-Chat-GGUF
#     15.7 B params total, ~2.4 B active. Multi-token draft head
#     trained end-to-end.  Smallest widely-available MTP model.
#
#   qwen2.5-mtp        varies — a few community remixes of Qwen2.5
#     with an MTP head grafted on.  Not first-party; skip unless
#     you're willing to source-check the specific fork.
#
#   glm-4-9b-mtp       ~5-6 GB Q4_K_M — MTP variant of GLM-4-9B
#     THUDM/glm-4-9b-mtp-gguf — check availability at fetch time.
#
# ## Disk footprint
#
# DeepSeek-V2-Lite Q4_K_M is ~15 GB.  This script refuses to
# fetch if less than 25 GB is free (the download itself plus
# headroom for llama.cpp's mmap + KV cache during a first run).
# Set MTP_FETCH_FORCE=1 to override the check.
#
# ## Usage
#
#   scripts/fetch-mtp-fixture.sh                 # DeepSeek-V2-Lite by default
#   FIXTURE=glm4-mtp scripts/fetch-mtp-fixture.sh
#
# After fetch, bench with:
#
#   COGNITION_GGML_TEST_MODEL=$PWD/fixtures/gguf/<file> \
#   COGNITION_LLM_TRACE=1 \
#   scripts/native-build.sh test --release \
#     -p cognition-ggml-adapter --features "llama-cpp,mtp-speculative" \
#     --test llama_cpp_load -- --nocapture speculative

set -euo pipefail
cd "$(dirname "$0")/.."

FIXTURE="${FIXTURE:-deepseek-v2-lite}"
case "$FIXTURE" in
    deepseek-v2-lite)
        REPO="bartowski/DeepSeek-V2-Lite-Chat-GGUF"
        FILE="DeepSeek-V2-Lite-Chat-Q4_K_M.gguf"
        MIN_FREE_GB=25
        ;;
    glm4-mtp)
        REPO="THUDM/glm-4-9b-mtp-gguf"
        FILE="glm-4-9b-mtp-q4_k_m.gguf"
        MIN_FREE_GB=15
        ;;
    *)
        echo "unknown FIXTURE=$FIXTURE — want deepseek-v2-lite | glm4-mtp" >&2
        exit 1
        ;;
esac

TARGET_DIR="fixtures/gguf"
TARGET="$TARGET_DIR/$FILE"

if [ -s "$TARGET" ]; then
    echo "$TARGET already present ($(du -h "$TARGET" | cut -f1))"
    exit 0
fi

mkdir -p "$TARGET_DIR"

# Free-space guard — MTP fixtures are big.
free_gb=$(df -g "$TARGET_DIR" | awk 'NR==2 {print $4}')
if [ "${MTP_FETCH_FORCE:-0}" != "1" ] && [ "${free_gb:-0}" -lt "$MIN_FREE_GB" ]; then
    cat >&2 <<MSG
fetch-mtp-fixture: only ${free_gb} GB free at ${TARGET_DIR},
need at least ${MIN_FREE_GB} GB for FIXTURE=$FIXTURE.

Free some disk and re-run, or set MTP_FETCH_FORCE=1 to override
(you may run out of space mid-download).
MSG
    exit 1
fi

url="https://huggingface.co/${REPO}/resolve/main/${FILE}"
echo "==> Fetching ${url}"
echo "==> Target ${TARGET} (~$(df -g "$TARGET_DIR" | awk 'NR==2 {print $4}') GB free)"

# Use curl with resume so an interrupted fetch continues from
# where it left off.
curl -L --fail --retry 3 --retry-delay 5 -C - -o "$TARGET" "$url"

echo
echo "==> Fetched $(du -h "$TARGET" | cut -f1) → $TARGET"
echo "==> Next: run speculative bench per script header."
