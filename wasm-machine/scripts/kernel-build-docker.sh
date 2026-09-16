#!/usr/bin/env bash
# K2.E — Build kernel via Docker container (single-shot).
#
# Usage:
#   scripts/kernel-build-docker.sh <profile-name>
#   scripts/kernel-build-docker.sh storage
#   scripts/kernel-build-docker.sh all
#
# Downloads kernel source and installs cross-compiler inside container.
# Fragment files must exist in assets/kernel-fragments/.

set -euo pipefail

REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
PROFILE="${1:?Usage: $0 <profile-name|all>}"
KERNEL_VERSION="${KERNEL_VERSION:-6.8.12}"

echo "=== K2.E Docker Kernel Build ==="
echo "  profile: $PROFILE"
echo "  kernel:  $KERNEL_VERSION"
echo ""

docker run --rm \
    -v "$REPO_ROOT:/work" \
    -e KERNEL_VERSION="$KERNEL_VERSION" \
    -e PROFILE="$PROFILE" \
    -w /work \
    debian:bookworm-slim \
    bash -c '
set -euo pipefail

echo "=== Installing build tools ==="
apt-get update -qq
apt-get install -y -qq \
    gcc-11-i686-linux-gnu binutils-i686-linux-gnu \
    make bc bison flex libelf-dev libssl-dev \
    wget xz-utils cpio 2>&1 | tail -3

# Ensure cross-compiler is accessible as i686-linux-gnu-gcc
ln -sf /usr/bin/i686-linux-gnu-gcc-11 /usr/bin/i686-linux-gnu-gcc
ln -sf /usr/bin/i686-linux-gnu-gcc-11 /usr/bin/i686-linux-gnu-cc

KVER="${KERNEL_VERSION}"
LINUX_DIR="/tmp/linux-${KVER}"

# Download kernel source if not cached
if [[ ! -d "$LINUX_DIR" ]]; then
    echo "=== Downloading kernel ${KVER} ==="
    wget -q "https://cdn.kernel.org/pub/linux/kernel/v6.x/linux-${KVER}.tar.xz" \
        -O /tmp/linux.tar.xz
    echo "=== Extracting ==="
    tar xf /tmp/linux.tar.xz -C /tmp/
    rm /tmp/linux.tar.xz
fi

CROSS=i686-linux-gnu-
FRAG_DIR=/work/assets/kernel-fragments

build_one() {
    local profile="$1"
    local fragment="$FRAG_DIR/kernel-${profile}.fragment"

    if [[ ! -f "$fragment" ]]; then
        echo "ERROR: Fragment not found: $fragment"
        return 1
    fi

    local fhash=$(sha256sum "$fragment" | cut -c1-16)
    local outdir="/work/artifacts/kernels/$profile/$KVER/$fhash"
    mkdir -p "$outdir"

    echo ""
    echo "=========================================="
    echo "  K2 Build: $profile"
    echo "  kernel:   $KVER"
    echo "  hash:     $fhash"
    echo "=========================================="

    cp "$fragment" "$outdir/config.fragment"
    cd "$LINUX_DIR"
    make ARCH=x86 mrproper 2>/dev/null || true

    echo "=== Configuring ==="
    make ARCH=x86 CROSS_COMPILE="$CROSS" allnoconfig \
        KCONFIG_ALLCONFIG="$fragment" 2>&1 | tail -3
    make ARCH=x86 CROSS_COMPILE="$CROSS" olddefconfig 2>&1 | tail -3

    cp .config "$outdir/config.final"
    local final_hash=$(sha256sum "$outdir/config.final" | cut -c1-16)

    echo "=== Config verification ==="
    local ok=0 missing=0
    while IFS= read -r line; do
        if [[ "$line" =~ ^CONFIG_[A-Z0-9_]+=y$ ]]; then
            local sym="${line%%=*}"
            if grep -q "^${sym}=y" .config; then
                echo "  [OK] $sym"
                ((ok++)) || true
            else
                echo "  [MISS] $sym"
                ((missing++)) || true
            fi
        fi
    done < "$fragment"
    echo "  verified: $ok ok, $missing missing"

    if [[ $missing -gt 0 ]]; then
        echo "ERROR: K1 requirements not met."
        return 1
    fi

    echo "=== Building bzImage ==="
    make ARCH=x86 CROSS_COMPILE="$CROSS" -j$(nproc) bzImage \
        2>&1 | tee "$outdir/build.log" | tail -15

    if [[ -f arch/x86/boot/bzImage ]]; then
        cp arch/x86/boot/bzImage "$outdir/bzImage"
        local size=$(stat -c%s "$outdir/bzImage")

        cat > "$outdir/artifact.json" << MANIFEST
{
  "profile_name": "$profile",
  "kernel_version": "$KVER",
  "source_identity": "kernel.org/linux-${KVER}.tar.xz",
  "fragment_hash": "$fhash",
  "final_config_hash": "$final_hash",
  "artifact_path": "artifacts/kernels/$profile/$KVER/$fhash/bzImage",
  "artifact_size": $size,
  "build_timestamp": "$(date -u +%Y-%m-%dT%H:%M:%SZ)",
  "build_host": "$(uname -m)-linux-docker",
  "cross_compile": "${CROSS}",
  "networking": $(grep -q "^CONFIG_NET=y" .config && echo true || echo false),
  "modules": $(grep -q "^CONFIG_MODULES=y" .config && echo true || echo false),
  "block_ata": $(grep -q "^CONFIG_ATA=y" .config && echo true || echo false),
  "ne2k_pci": $(grep -q "^CONFIG_NE2K_PCI=y" .config && echo true || echo false)
}
MANIFEST

        echo ""
        echo "=== SUCCESS: $profile ==="
        echo "  bzImage: $outdir/bzImage ($(du -h "$outdir/bzImage" | cut -f1))"
        cat "$outdir/artifact.json"
        return 0
    else
        echo "=== BUILD FAILED: $profile ==="
        return 1
    fi
}

if [[ "$PROFILE" == "all" ]]; then
    for frag in "$FRAG_DIR"/kernel-*.fragment; do
        name=$(basename "$frag" | sed "s/^kernel-//; s/\\.fragment$//")
        build_one "$name" || echo "FAILED: $name"
    done
else
    build_one "$PROFILE"
fi
'
