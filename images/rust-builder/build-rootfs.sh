#!/usr/bin/env bash
# ADR-0035 Phase-3 C2: produce rust-builder.ext4
#
# Idempotent: delete the output + re-run to rebuild.
# Linux-only — Alpine's apk-tools static expects Linux syscalls.
#
# Usage:
#   ./build-rootfs.sh \
#     --arch x86_64 \
#     --rust-toolchain stable \
#     --out /var/lib/wasmos-fc/rust-builder.ext4

set -euo pipefail

ARCH="${ARCH:-x86_64}"
RUST_TOOLCHAIN="${RUST_TOOLCHAIN:-stable}"
OUT="${OUT:-/var/lib/wasmos-fc/rust-builder.ext4}"
# Rough upper bound; Rust + clang + build tools fit in <2 GiB.
SIZE_MIB="${SIZE_MIB:-2048}"
ALPINE_VERSION="${ALPINE_VERSION:-3.19}"
APK_MIRROR="${APK_MIRROR:-https://dl-cdn.alpinelinux.org/alpine}"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --arch) ARCH="$2"; shift 2 ;;
    --rust-toolchain) RUST_TOOLCHAIN="$2"; shift 2 ;;
    --out) OUT="$2"; shift 2 ;;
    --size-mib) SIZE_MIB="$2"; shift 2 ;;
    --alpine-version) ALPINE_VERSION="$2"; shift 2 ;;
    *) echo "unknown arg: $1" >&2; exit 2 ;;
  esac
done

if [[ "$(uname -s)" != "Linux" ]]; then
  cat <<EOM >&2
build-rootfs.sh must run on Linux (uname: $(uname -s))

On macOS, use Docker:
  docker run --rm -v "\$PWD:/work" -w /work alpine:3.19 ./build-rootfs.sh ...
EOM
  exit 2
fi

# Need these tools on PATH.
for t in mkfs.ext4 truncate wget cargo; do
  command -v "$t" >/dev/null || { echo "missing tool: $t" >&2; exit 2; }
done

WORK=$(mktemp -d)
MNT="$WORK/mnt"
mkdir -p "$MNT"

cleanup() {
  if mountpoint -q "$MNT"; then
    umount "$MNT" || true
  fi
  rm -rf "$WORK"
}
trap cleanup EXIT

echo "==> allocating ${SIZE_MIB} MiB at $OUT"
mkdir -p "$(dirname "$OUT")"
truncate -s "${SIZE_MIB}M" "$OUT"
mkfs.ext4 -q -F "$OUT"
mount -o loop "$OUT" "$MNT"

ROOTFS_SKEL="$(dirname "$(readlink -f "$0")")/rootfs"

echo "==> installing Alpine base at $MNT"
APK_URL="$APK_MIRROR/v${ALPINE_VERSION}/main/${ARCH}"
APK_STATIC="$WORK/apk-static"
# Find a working apk.static URL by trying a known-good filename.
APK_INDEX=$(wget -qO- "$APK_URL/" | grep -oE 'apk-tools-static-[0-9.r-]+\.apk' | head -1)
test -n "$APK_INDEX" || { echo "could not find apk-tools-static in $APK_URL/" >&2; exit 2; }
wget -qO "$WORK/apk-static.apk" "$APK_URL/$APK_INDEX"
tar -xzf "$WORK/apk-static.apk" -C "$WORK" "sbin/apk.static"
mv "$WORK/sbin/apk.static" "$APK_STATIC"
chmod +x "$APK_STATIC"

"$APK_STATIC" \
  -X "$APK_MIRROR/v${ALPINE_VERSION}/main" \
  -X "$APK_MIRROR/v${ALPINE_VERSION}/community" \
  -U --allow-untrusted --root "$MNT" --initdb \
  add alpine-base busybox openrc musl musl-utils \
    ca-certificates coreutils bash \
    build-base clang lld pkgconf cmake git \
    curl rustup

echo "==> staging rootfs skeleton"
cp -R "$ROOTFS_SKEL/." "$MNT/"

echo "==> installing Rust toolchain into image"
# rustup inside the image, offline-friendly: fetch rustup-init in
# a chroot and provision $RUST_TOOLCHAIN.
cp /etc/resolv.conf "$MNT/etc/resolv.conf"
chroot "$MNT" sh -c "rustup-init -y --default-toolchain ${RUST_TOOLCHAIN} --profile minimal"

echo "==> copying wasmos-build-agent binary"
WORKSPACE_ROOT="$(cd "$(dirname "$(readlink -f "$0")")/.." && pwd)/.."
AGENT_BIN="$WORKSPACE_ROOT/target/${ARCH}-unknown-linux-musl/release/wasmos-build-agent"
if [[ ! -f "$AGENT_BIN" ]]; then
  echo "==> building wasmos-build-agent for ${ARCH}-unknown-linux-musl"
  (
    cd "$WORKSPACE_ROOT"
    cargo build --release --target "${ARCH}-unknown-linux-musl" \
      -p wasmos-build-agent
  )
fi
install -m 0755 "$AGENT_BIN" "$MNT/usr/sbin/wasmos-build-agent"

# PID 1: the agent itself. OpenRC is installed in the image but
# bypassed — Phase 3 only needs the one process.
ln -sf ../usr/sbin/wasmos-build-agent "$MNT/sbin/init"

echo "==> wiring loopback + /proc + /sys mounts"
mkdir -p "$MNT/proc" "$MNT/sys" "$MNT/dev" "$MNT/tmp" "$MNT/run" \
  "$MNT/workspace" "$MNT/target" "$MNT/cache"

sync
umount "$MNT"

ls -lh "$OUT"
echo "==> done: $OUT"
