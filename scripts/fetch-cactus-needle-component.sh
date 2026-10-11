#!/usr/bin/env bash
# Fetch Cactus Compute's prebuilt WIT component for Needle 3
# (text completion + embed) from Hugging Face.  Idempotent: skips
# when the file already exists and matches the expected size.
#
# Output: web/public/runtime/needle.component.wasm (~4.3 MB)
#
# Blocked out of git by `*.wasm` in .gitignore; this script is the
# project-canonical way to get the artifact onto disk.  Consumed by
# scripts/compose-needle-text-plan.sh (compose chain for the
# browser-lane text-generation artifact).

set -euo pipefail
cd "$(dirname "$0")/.."

OUT="web/public/runtime/needle.component.wasm"
URL="https://huggingface.co/Cactus-Compute/needle3/resolve/main/wasm-component/needle.component.wasm"
EXPECTED_SIZE=4459223   # 4,459,223 bytes per HF 2026-10-09

mkdir -p "$(dirname "$OUT")"

if [ -f "$OUT" ]; then
    actual=$(stat -f%z "$OUT" 2>/dev/null || stat -c%s "$OUT" 2>/dev/null || echo 0)
    if [ "$actual" = "$EXPECTED_SIZE" ]; then
        echo "✓ $OUT already present ($actual bytes)"
        exit 0
    fi
    echo "ℹ existing $OUT size=$actual != expected=$EXPECTED_SIZE; refetching"
fi

echo "==> fetching $URL"
curl -sSL --max-time 120 -o "$OUT.tmp" "$URL"
actual=$(stat -f%z "$OUT.tmp" 2>/dev/null || stat -c%s "$OUT.tmp" 2>/dev/null || echo 0)
if [ "$actual" != "$EXPECTED_SIZE" ]; then
    rm -f "$OUT.tmp"
    echo "error: downloaded size=$actual != expected=$EXPECTED_SIZE" >&2
    exit 2
fi
mv -f "$OUT.tmp" "$OUT"
echo "✓ staged $OUT ($actual bytes, Apache-2.0 from Cactus-Compute/needle3)"
