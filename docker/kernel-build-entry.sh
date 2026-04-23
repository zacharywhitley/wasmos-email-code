#!/bin/bash
# K2.E — Container entrypoint for kernel builds.
#
# Consumes K1-generated fragments from /work/assets/kernel-fragments/
# and produces artifacts to /work/artifacts/kernels/
#
# Usage (inside container):
#   kernel-build <profile-name>
#   kernel-build all          # build all profiles
#
# DOCTRINE: This script does NOT create or edit config fragments.

set -euo pipefail

PROFILE="${1:?Usage: kernel-build <profile-name|all>}"
WORK_DIR="/work"
FRAGMENT_DIR="$WORK_DIR/assets/kernel-fragments"
LINUX_DIR="${LINUX_DIR:-/opt/linux-6.8.12}"
CROSS="${CROSS_COMPILE:-i686-linux-gnu-}"

build_profile() {
    local profile="$1"
    local fragment="$FRAGMENT_DIR/kernel-${profile}.fragment"

    if [[ ! -f "$fragment" ]]; then
        echo "ERROR: Fragment not found: $fragment"
        return 1
    fi

    # Determine kernel version
    local kver
    kver=$(head -5 "$LINUX_DIR/Makefile" | grep -E "^VERSION|^PATCHLEVEL|^SUBLEVEL" | \
        awk -F'= ' '{printf "%s.", $2}' | sed 's/\.$//')

    # Compute fragment hash
    local fhash
    fhash=$(sha256sum "$fragment" | cut -c1-16)

    # Output directory
    local outdir="$WORK_DIR/artifacts/kernels/$profile/$kver/$fhash"
    mkdir -p "$outdir"

    echo ""
    echo "=========================================="
    echo "  K2 Build: $profile"
    echo "  kernel:   $kver"
    echo "  fragment: $fragment"
    echo "  hash:     $fhash"
    echo "  output:   $outdir"
    echo "=========================================="

    # Copy fragment
    cp "$fragment" "$outdir/config.fragment"

    # Clean kernel tree for fresh build
    cd "$LINUX_DIR"
    make ARCH=x86 mrproper 2>/dev/null || true

    # Configure: allnoconfig + K1 fragment
    echo ""
    echo "=== Configuring ==="
    make ARCH=x86 CROSS_COMPILE="$CROSS" allnoconfig \
        KCONFIG_ALLCONFIG="$fragment" 2>&1 | tail -3
    make ARCH=x86 CROSS_COMPILE="$CROSS" olddefconfig 2>&1 | tail -3

    # Save final config
    cp .config "$outdir/config.final"
    local final_hash
    final_hash=$(sha256sum "$outdir/config.final" | cut -c1-16)

    # Verify K1 requirements
    echo ""
    echo "=== Config verification ==="
    local ok=0 missing=0
    while IFS= read -r line; do
        if [[ "$line" =~ ^CONFIG_[A-Z0-9_]+=y$ ]]; then
            local symbol="${line%%=*}"
            if grep -q "^${symbol}=y" .config; then
                echo "  [OK] $symbol"
                ((ok++)) || true
            else
                echo "  [MISSING] $symbol"
                ((missing++)) || true
            fi
        fi
    done < "$fragment"
    echo "  verified: $ok ok, $missing missing"

    if [[ $missing -gt 0 ]]; then
        echo "ERROR: K1 requirements not satisfied. Fix resolve_config_requirements()."
        return 1
    fi

    # Build
    echo ""
    echo "=== Building bzImage ==="
    make ARCH=x86 CROSS_COMPILE="$CROSS" -j"$(nproc)" bzImage \
        2>&1 | tee "$outdir/build.log" | tail -15

    if [[ -f arch/x86/boot/bzImage ]]; then
        cp arch/x86/boot/bzImage "$outdir/bzImage"
        local size
        size=$(stat -c%s "$outdir/bzImage" 2>/dev/null || echo 0)

        # Generate artifact manifest
        cat > "$outdir/artifact.json" << MANIFEST
{
  "profile_name": "$profile",
  "kernel_version": "$kver",
  "source_identity": "kernel.org/linux-${kver}.tar.xz",
  "fragment_hash": "$fhash",
  "final_config_hash": "$final_hash",
  "artifact_path": "artifacts/kernels/$profile/$kver/$fhash/bzImage",
  "artifact_size": $size,
  "build_timestamp": "$(date -u +%Y-%m-%dT%H:%M:%SZ)",
  "build_host": "$(uname -m)-linux-docker",
  "cross_compile": "$CROSS",
  "boot_mode": "initramfs-assisted",
  "networking": $(grep -q "^CONFIG_NET=y" .config && echo true || echo false),
  "modules": $(grep -q "^CONFIG_MODULES=y" .config && echo true || echo false),
  "block_ata": $(grep -q "^CONFIG_ATA=y" .config && echo true || echo false),
  "ne2k_pci": $(grep -q "^CONFIG_NE2K_PCI=y" .config && echo true || echo false)
}
MANIFEST

        echo ""
        echo "=== SUCCESS ==="
        echo "  bzImage: $outdir/bzImage ($(du -h "$outdir/bzImage" | cut -f1))"
        echo "  config:  $outdir/config.final"
        echo "  manifest: $outdir/artifact.json"
        cat "$outdir/artifact.json"
        return 0
    else
        echo ""
        echo "=== BUILD FAILED ==="
        echo "See: $outdir/build.log"
        return 1
    fi
}

if [[ "$PROFILE" == "all" ]]; then
    RESULTS=()
    for frag in "$FRAGMENT_DIR"/kernel-*.fragment; do
        name=$(basename "$frag" | sed 's/^kernel-//; s/\.fragment$//')
        if build_profile "$name"; then
            RESULTS+=("$name: OK")
        else
            RESULTS+=("$name: FAILED")
        fi
    done
    echo ""
    echo "=========================================="
    echo "  K2 Build Summary"
    echo "=========================================="
    for r in "${RESULTS[@]}"; do
        echo "  $r"
    done
else
    build_profile "$PROFILE"
fi
