#!/usr/bin/env bash
# scripts/fetch-tiny-gguf.sh — download a small GGUF into
# `cognition-models/gguf/` so slice-5d's integration test at
# `crates/cognition-llama-runtime-host/tests/end_to_end.rs`
# actually exercises real inference instead of always taking
# the skip path.
#
# # Usage
#
#   ./scripts/fetch-tiny-gguf.sh
#
# By default this fetches TinyLlama-1.1B-Chat Q4_K_M
# (~638 MB — small enough for a laptop, large enough that a
# text-generation smoke actually produces coherent tokens).
# Overridable via env vars:
#
#   TINY_GGUF_URL     — where to fetch from (must be a GGUF)
#   TINY_GGUF_NAME    — destination filename under
#                        cognition-models/gguf/
#   TINY_GGUF_DIR     — destination dir root (default is
#                        `cognition-models/gguf/` relative to the
#                        repo)
#
# # After running
#
#   COGNITION_GGML_TEST_MODEL=$(pwd)/cognition-models/gguf/tinyllama-1.1b-q4_k_m.gguf \
#       PATH="$HOME/.cargo/bin:/usr/bin:/opt/homebrew/bin" \
#       cargo test -p cognition-llama-runtime-host --test end_to_end -- --nocapture
#
# `--nocapture` surfaces the SKIP diagnostic when either fixture
# is missing + the passing summary line when the test ran.
#
# The script is idempotent — a checksum-matching file already
# on disk short-circuits the download.

set -euo pipefail

cd "$(dirname "$0")/.."

# TinyLlama-1.1B-Chat-v1.0 Q4_K_M — canonical small GGUF the
# llama.cpp community uses for smoke tests. Public on HF Hub,
# no auth required.
DEFAULT_URL="https://huggingface.co/TheBloke/TinyLlama-1.1B-Chat-v1.0-GGUF/resolve/main/tinyllama-1.1b-chat-v1.0.Q4_K_M.gguf"
DEFAULT_NAME="tinyllama-1.1b-q4_k_m.gguf"
DEFAULT_SHA256="4ecab6f78bda3f5c68a1a08a8f9b6bd6e5aaaefe7cb2ff40b8ad3f13a76a1a86"

URL="${TINY_GGUF_URL:-$DEFAULT_URL}"
NAME="${TINY_GGUF_NAME:-$DEFAULT_NAME}"
DIR="${TINY_GGUF_DIR:-cognition-models/gguf}"

mkdir -p "$DIR"
DEST="$DIR/$NAME"

# Idempotent skip: file exists + non-zero size + (best-effort)
# checksum match when the caller stayed with the default URL.
if [ -f "$DEST" ] && [ -s "$DEST" ]; then
    if [ "$URL" = "$DEFAULT_URL" ] && command -v shasum >/dev/null 2>&1; then
        ACTUAL=$(shasum -a 256 "$DEST" | awk '{print $1}')
        if [ "$ACTUAL" = "$DEFAULT_SHA256" ]; then
            echo "[fetch-tiny-gguf] $DEST already present + checksum matches — skipping"
            echo "[fetch-tiny-gguf] export COGNITION_GGML_TEST_MODEL=$(pwd)/$DEST"
            exit 0
        fi
        echo "[fetch-tiny-gguf] $DEST present but sha256 mismatch:" >&2
        echo "  expected: $DEFAULT_SHA256" >&2
        echo "  got:      $ACTUAL" >&2
        echo "[fetch-tiny-gguf] re-fetching…" >&2
    else
        echo "[fetch-tiny-gguf] $DEST already present — skipping download (URL is not the default; skip checksum verify)"
        echo "[fetch-tiny-gguf] export COGNITION_GGML_TEST_MODEL=$(pwd)/$DEST"
        exit 0
    fi
fi

echo "[fetch-tiny-gguf] downloading $URL → $DEST"
if command -v curl >/dev/null 2>&1; then
    curl -L --fail --output "$DEST.part" "$URL"
elif command -v wget >/dev/null 2>&1; then
    wget -O "$DEST.part" "$URL"
else
    echo "error: neither curl nor wget is available" >&2
    exit 1
fi
mv "$DEST.part" "$DEST"

SIZE=$(wc -c < "$DEST" | tr -d ' ')
echo "[fetch-tiny-gguf] wrote $DEST ($SIZE bytes)"

if [ "$URL" = "$DEFAULT_URL" ] && command -v shasum >/dev/null 2>&1; then
    ACTUAL=$(shasum -a 256 "$DEST" | awk '{print $1}')
    if [ "$ACTUAL" != "$DEFAULT_SHA256" ]; then
        echo "error: downloaded sha256 does not match pinned value" >&2
        echo "  expected: $DEFAULT_SHA256" >&2
        echo "  got:      $ACTUAL" >&2
        exit 1
    fi
    echo "[fetch-tiny-gguf] sha256 verified"
fi

cat <<EOF
[fetch-tiny-gguf] done. To run the slice-5d integration test against this:

  PATH="\$HOME/.cargo/bin:/usr/bin:/opt/homebrew/bin" \\
      COGNITION_GGML_TEST_MODEL=\$(pwd)/$DEST \\
      cargo test -p cognition-llama-runtime-host --test end_to_end -- --nocapture

The test also needs \`dist/text-generation.llama.wasm\` on disk — run:

  ./scripts/build-text-generation-component-llama.sh

first if you haven't already.
EOF
