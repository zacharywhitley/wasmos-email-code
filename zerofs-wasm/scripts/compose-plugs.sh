#!/usr/bin/env bash
# Build sibling codec components (xchacha20poly1305-wasm, deflate-wasm) and
# `wac plug` them into the ZeroFS guest so the composed component satisfies
# its Track 2 (compression) and Track 3A (AEAD) WIT imports from other wasm
# components instead of native host code.
#
# Layout assumption: siblings under ~/git/. Override with SIBLINGS=/some/parent.
#
# Usage:
#   scripts/compose-plugs.sh                                   # build+plug+run
#   scripts/compose-plugs.sh --skip-run                        # build+plug only
#   OUT=/some/path scripts/compose-plugs.sh                    # override output

set -euo pipefail

cd "$(dirname "$0")/.."
REPO_ROOT="$(pwd)"
SIBLINGS="${SIBLINGS:-$(cd .. && pwd)}"

AEAD_SRC="$SIBLINGS/xchacha20poly1305-wasm"
COMP_SRC="$SIBLINGS/deflate-wasm"

for src in "$AEAD_SRC" "$COMP_SRC"; do
    if [ ! -d "$src" ]; then
        echo "error: sibling missing: $src (set SIBLINGS=<parent-dir> to point elsewhere)" >&2
        exit 1
    fi
done

for tool in cargo wac wasm-tools; do
    if ! command -v "$tool" >/dev/null 2>&1; then
        echo "error: missing tool on PATH: $tool" >&2
        exit 1
    fi
done

echo "==> building ZeroFS guest (release)"
cargo component build -p guest --release --target wasm32-wasip2 --quiet

echo "==> building $AEAD_SRC (release)"
cargo component build --manifest-path "$AEAD_SRC/Cargo.toml" --release --target wasm32-wasip2 --quiet

echo "==> building $COMP_SRC (release)"
cargo component build --manifest-path "$COMP_SRC/Cargo.toml" --release --target wasm32-wasip2 --quiet

GUEST="$REPO_ROOT/target/wasm32-wasip1/release/guest.wasm"
AEAD_WASM="$AEAD_SRC/target/wasm32-wasip1/release/xchacha20poly1305_wasm.wasm"
COMP_WASM="$COMP_SRC/target/wasm32-wasip1/release/deflate_wasm.wasm"
OUT="${OUT:-$REPO_ROOT/target/composed/guest_plugged.wasm}"

mkdir -p "$(dirname "$OUT")"

echo "==> wac plug (both codecs)"
wac plug --plug "$AEAD_WASM" --plug "$COMP_WASM" "$GUEST" -o "$OUT"

echo "==> composed component -> $OUT"
ls -lh "$OUT"

echo "==> remaining imports (should be object-store + wasi:*, not the codec interfaces):"
wasm-tools component wit "$OUT" | grep -E "^  import" | sed 's/^/    /'

if [ "${1:-}" = "--skip-run" ]; then
    exit 0
fi

echo
echo "==> running composed component via zerofs demo"
cargo build --quiet
exec "$REPO_ROOT/target/debug/zerofs" demo "$OUT"
