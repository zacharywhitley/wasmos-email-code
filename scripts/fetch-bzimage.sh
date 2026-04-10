#!/usr/bin/env bash
# Fetch the buildroot Linux bzImage used by V86_MODE=linux.
#
# This is v86's own CI test kernel — a tiny buildroot-built x86 Linux
# distribution (currently 6.8.12) that is known to boot on the same
# upstream CPU core we're using. The URL is the canonical download
# documented in vendor/v86/Readme.md and referenced by
# vendor/v86/.github/workflows/ci.yml.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
OUT="$REPO_ROOT/assets/buildroot-bzimage68.bin"
URL="https://i.copy.sh/buildroot-bzimage68.bin"

mkdir -p "$(dirname "$OUT")"

if [[ -f "$OUT" ]]; then
    echo "already present: $OUT"
    exit 0
fi

echo "downloading $URL -> $OUT"
curl -sSfL -o "$OUT" "$URL"
echo "done: $(du -h "$OUT" | cut -f1)"
