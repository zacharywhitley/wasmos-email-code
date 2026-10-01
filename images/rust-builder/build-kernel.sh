#!/usr/bin/env bash
# ADR-0035 Phase-3 C2: produce a Firecracker-compatible vmlinux
# from upstream Linux + the Firecracker-provided kernel config.
#
# Idempotent — delete the output + re-run to rebuild.

set -euo pipefail

ARCH="${ARCH:-x86_64}"
# Firecracker's recommended LTS kernel + config. Operators pin
# their own via --kernel-version / --config as needed.
KERNEL_VERSION="${KERNEL_VERSION:-5.10.223}"
KCONFIG="${KCONFIG:-}"
OUT="${OUT:-/var/lib/wasmos-fc/vmlinux}"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --arch) ARCH="$2"; shift 2 ;;
    --kernel-version) KERNEL_VERSION="$2"; shift 2 ;;
    --config) KCONFIG="$2"; shift 2 ;;
    --out) OUT="$2"; shift 2 ;;
    *) echo "unknown arg: $1" >&2; exit 2 ;;
  esac
done

if [[ "$(uname -s)" != "Linux" ]]; then
  echo "build-kernel.sh must run on Linux (got $(uname -s))" >&2
  exit 2
fi
for t in make tar wget bc flex bison; do
  command -v "$t" >/dev/null || { echo "missing tool: $t" >&2; exit 2; }
done
if [[ -z "$KCONFIG" ]]; then
  cat <<EOM >&2
--config PATH is required. Firecracker ships recommended configs at:
  https://github.com/firecracker-microvm/firecracker/tree/main/resources/guest_configs
Example for x86_64:
  --config /path/to/firecracker/resources/guest_configs/microvm-kernel-ci-x86_64-5.10.config
EOM
  exit 2
fi

WORK=$(mktemp -d)
trap "rm -rf '$WORK'" EXIT

MAJOR_MINOR="${KERNEL_VERSION%.*}"
MAJOR="${KERNEL_VERSION%%.*}"
case "$MAJOR" in
  4|5|6) ;;
  *) echo "unsupported kernel major $MAJOR" >&2; exit 2 ;;
esac

URL="https://cdn.kernel.org/pub/linux/kernel/v${MAJOR}.x/linux-${KERNEL_VERSION}.tar.xz"
echo "==> fetching $URL"
wget -qO "$WORK/linux.tar.xz" "$URL"
tar -xf "$WORK/linux.tar.xz" -C "$WORK"
SRC="$WORK/linux-${KERNEL_VERSION}"

echo "==> staging config"
cp "$KCONFIG" "$SRC/.config"
(
  cd "$SRC"
  make olddefconfig
  # Firecracker expects vmlinux (ELF), not bzImage.
  make -j"$(nproc)" vmlinux
)

mkdir -p "$(dirname "$OUT")"
cp "$SRC/vmlinux" "$OUT"
ls -lh "$OUT"
echo "==> done: $OUT"
