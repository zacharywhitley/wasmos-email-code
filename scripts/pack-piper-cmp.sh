#!/usr/bin/env bash
# Pack the piper composed lane as a .cognition package via the Xet
# artifact scheme.
#
# The manifest at ~/git/cognition-models/piper.cognition/cognition.toml
# references the voice bundle (config.json + model.onnx) by xet://
# pointer, not by in-archive path. This script:
#
#   1. Ensures the composed piper wasm exists (bash scripts/compose.sh piper).
#   2. Populates a local Xet-compatible CAS with the two voice files
#      via `cognitionc xet-put`.
#   3. Invokes `cognitionc pack --xet-store <path>` — the pack verifies
#      each xet pointer resolves before writing the archive.
#   4. Verifies the resulting .cognition archive.
#
# Result: archive shrinks from ~79 MiB (voice bytes inside the ZIP)
# to ~10 MiB (just the composed wasm + the tiny manifest with
# pointers). Consumers resolve the voice bundle at load time via
# whatever ArtifactResolver they wire (LocalStoreArtifactResolver
# for a local dev workflow; a remote hub client for production).

set -euo pipefail

cd "$(dirname "$0")/.."

CMP_DIR="${CMP_DIR:-$HOME/git/cognition-models/piper.cognition}"
COGNITIONC="${COGNITIONC:-$HOME/git/xet-wasm/target/debug/cognitionc}"
COMPOSED_WASM="${COMPOSED_WASM:-dist/piper.static-table.wasm}"
VOICE_DIR="${VOICE_DIR:-$HOME/git/cognition-models/piper-voice}"
XET_STORE="${XET_STORE:-$HOME/.cache/cognition/xet-store}"

echo "==> CMP source: $CMP_DIR"
echo "==> Xet store:  $XET_STORE"

if [ ! -f "$COMPOSED_WASM" ]; then
    echo "error: composed piper wasm missing at $COMPOSED_WASM" >&2
    echo "       run: bash scripts/compose.sh piper" >&2
    exit 1
fi

if [ ! -f "$VOICE_DIR/model.onnx" ]; then
    echo "error: voice bundle missing at $VOICE_DIR/model.onnx" >&2
    echo "       run: bash $VOICE_DIR/fetch.sh" >&2
    exit 1
fi

if [ ! -x "$COGNITIONC" ]; then
    echo "==> building cognitionc"
    (cd "$HOME/git/xet-wasm" && cargo build -p cognitionc --bin cognitionc)
fi

# Composed wasm lives INSIDE the archive at components/, so it
# still needs to be copied into the CMP source dir.
echo "==> copying composed wasm into CMP dir"
mkdir -p "$CMP_DIR/components"
cp "$COMPOSED_WASM" "$CMP_DIR/components/piper.static-table.wasm"

# Since the voice bundle is now xet-scheme (not path-scheme), the
# `models/` sibling dir MUST NOT exist inside the CMP source —
# otherwise cognitionc's optional-sibling-dir walk would include
# whatever's in there, defeating the whole point of the xet
# scheme. Nuke any leftover from a prior path-scheme pack.
if [ -d "$CMP_DIR/models" ]; then
    echo "==> removing stale models/ dir (voice bytes live in Xet store now)"
    rm -rf "$CMP_DIR/models"
fi

# Voice bundle goes into the Xet store instead of models/ — the
# manifest's xet:// pointers will resolve to these. Idempotent: a
# second run on the same bytes no-ops.
echo "==> populating Xet store with voice bundle"
"$COGNITIONC" xet-put "$VOICE_DIR/config.json"   --store "$XET_STORE"
"$COGNITIONC" xet-put "$VOICE_DIR/model.onnx"    --store "$XET_STORE"

# Pack via --xet-store. cognitionc verifies every xet:// pointer
# in the manifest resolves in the store before writing the
# archive. If a voice file is missing or its digest doesn't match
# what the manifest declares, the pack fails cleanly.
OUT="${OUT:-$(dirname "$CMP_DIR")/$(basename "$CMP_DIR").zip}"
echo "==> cognitionc pack --xet-store $XET_STORE $CMP_DIR -> $OUT"
"$COGNITIONC" pack "$CMP_DIR" --xet-store "$XET_STORE" --output "$OUT"

echo
echo "==> archive summary"
"$COGNITIONC" verify "$OUT" || {
    echo "error: verify failed on $OUT" >&2
    exit 1
}

echo
ls -lh "$OUT" | awk '{print "==> archive size: " $5}'
