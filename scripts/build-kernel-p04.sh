#!/usr/bin/env bash
# Build minimal non-SMP kernel for P0.4.2 using zig cc as cross-compiler.
#
# Usage:
#   scripts/build-kernel-p04.sh /path/to/linux-6.8.12
#
# Output: assets/p04-bzimage.bin
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
LINUX_DIR="${1:-/Users/zacharywhitley/git/linux-6.8.12}"
FRAGMENT="$REPO_ROOT/assets/kernel-p0.4.fragment"
OUTPUT="$REPO_ROOT/assets/p04-bzimage.bin"

if [[ ! -d "$LINUX_DIR" ]]; then
    echo "Linux source not found at $LINUX_DIR"
    exit 1
fi

# Create wrapper scripts for zig cc/ld
WRAPPER_DIR="$(mktemp -d)"
cat > "$WRAPPER_DIR/i386-linux-gcc" << 'ZIGCC'
#!/bin/sh
exec zig cc -target x86-linux-gnu "$@"
ZIGCC
chmod +x "$WRAPPER_DIR/i386-linux-gcc"

cat > "$WRAPPER_DIR/i386-linux-ld" << 'ZIGLD'
#!/bin/sh
exec zig cc -target x86-linux-gnu -fuse-ld=lld "$@"
ZIGLD
chmod +x "$WRAPPER_DIR/i386-linux-ld"

export PATH="$WRAPPER_DIR:$PATH"

cd "$LINUX_DIR"

echo "=== Configuring ==="
gmake ARCH=x86 CROSS_COMPILE=x86_64-elf- HOSTCC=gcc allnoconfig \
    KCONFIG_ALLCONFIG="$FRAGMENT" 2>&1 | tail -3
gmake ARCH=x86 CROSS_COMPILE=x86_64-elf- HOSTCC=gcc olddefconfig 2>&1 | tail -3

echo "=== Key config ==="
grep -E "CONFIG_SMP|CONFIG_TINY_RCU|CONFIG_SERIAL_8250_CONSOLE|CONFIG_HZ=|CONFIG_NET " .config | sort

echo "=== Building ==="
# Use zig as the C compiler for the kernel (not host tools)
gmake ARCH=x86 \
    CC="zig cc -target x86-linux-gnu" \
    LD="x86_64-elf-ld" \
    AR="x86_64-elf-ar" \
    OBJCOPY="x86_64-elf-objcopy" \
    HOSTCC=gcc \
    -j8 bzImage 2>&1 | tail -10

if [[ -f arch/x86/boot/bzImage ]]; then
    cp arch/x86/boot/bzImage "$OUTPUT"
    echo "=== SUCCESS: $OUTPUT ($(du -h "$OUTPUT" | cut -f1)) ==="
else
    echo "=== BUILD FAILED ==="
    exit 1
fi

rm -rf "$WRAPPER_DIR"
