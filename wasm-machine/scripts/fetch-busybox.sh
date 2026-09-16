#!/usr/bin/env bash
# Fetch a statically-linked i686 busybox binary for the Linux-mode
# initramfs.  Uses Docker + i386 Alpine to extract busybox-static.
#
# On Apple Silicon / non-x86 hosts you need the i386 binfmt handler
# installed in the Docker VM first:
#
#     docker run --privileged --rm tonistiigi/binfmt --install 386
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
OUT="$REPO_ROOT/assets/busybox"

if [[ -f "$OUT" ]]; then
    echo "already present: $OUT"
    exit 0
fi

mkdir -p "$(dirname "$OUT")"

docker run --rm --platform linux/386 \
    -v "$(dirname "$OUT"):/out" \
    alpine:latest \
    sh -c 'apk add --no-cache busybox-static >/dev/null && cp /bin/busybox.static /out/busybox && chmod 755 /out/busybox'

echo "extracted: $(ls -lh "$OUT" | awk '{print $5}')"
