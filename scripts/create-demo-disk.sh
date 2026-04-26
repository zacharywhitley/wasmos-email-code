#!/usr/bin/env bash
# Create a small ext2 disk image for the web demo.
#
# Usage: scripts/create-demo-disk.sh [output-path] [size-mb]
#
# Default: assets/demo-disk.img, 4MB

set -euo pipefail

OUTPUT="${1:-assets/demo-disk.img}"
SIZE_MB="${2:-4}"

echo "Creating ${SIZE_MB}MB ext2 disk image at ${OUTPUT}"

dd if=/dev/zero of="${OUTPUT}" bs=1M count="${SIZE_MB}" 2>/dev/null

# Create ext2 filesystem with a welcome file
mkfs.ext2 -F -q -L workspace "${OUTPUT}"

# Mount and populate
TMPDIR=$(mktemp -d)
if [[ "$(uname)" == "Darwin" ]]; then
    # macOS: use debugfs to add files (no native ext2 mount)
    echo "  (using debugfs on macOS)"
    debugfs -w "${OUTPUT}" -R "mkdir workspace" 2>/dev/null || true

    # Create welcome file via debugfs
    WELCOME="${TMPDIR}/README.md"
    cat > "${WELCOME}" << 'EOF'
# WasmMachine Workspace

This is a persistent ext2 filesystem mounted at `/workspace`.

Files written here survive across shell sessions within the same
machine instance. The disk is content-addressed — its identity
is its digest.

Try:
  echo "hello" > /workspace/hello.txt
  cat /workspace/hello.txt
  ls -la /workspace/
EOF
    debugfs -w "${OUTPUT}" -R "write ${WELCOME} README.md" 2>/dev/null || true
else
    # Linux: mount directly
    sudo mount -o loop "${OUTPUT}" "${TMPDIR}"
    cat > "${TMPDIR}/README.md" << 'EOF'
# WasmMachine Workspace

This is a persistent ext2 filesystem mounted at `/workspace`.

Files written here survive across shell sessions within the same
machine instance. The disk is content-addressed — its identity
is its digest.

Try:
  echo "hello" > /workspace/hello.txt
  cat /workspace/hello.txt
  ls -la /workspace/
EOF
    sudo umount "${TMPDIR}"
fi

rm -rf "${TMPDIR}"

echo "Created: ${OUTPUT} ($(du -h "${OUTPUT}" | cut -f1))"
