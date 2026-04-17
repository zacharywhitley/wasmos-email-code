#!/usr/bin/env bash
# Capture a shell-ready snapshot by booting Linux and waiting for
# the shell prompt to appear.
#
# Usage:
#   scripts/capture-shell-ready.sh
#
# Output:
#   /snapshots/v86-machine/snap-v86-machine-0002/  (shell-ready)
#
# The V86_SNAPSHOT_AFTER trigger watches UART output for "# "
# (the busybox shell prompt).  When it appears, the machine
# state is captured to disk including fully-booted kernel +
# initialized devices + shell process.

set -euo pipefail

REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
WASM="$REPO_ROOT/target/wasm32-wasip2/release/v86.wasm"

echo "Building component..."
cargo build --package v86-component --target wasm32-wasip2 --release --quiet 2>&1

echo "Booting Linux + waiting for shell prompt..."
echo "(This takes ~2 minutes in wasmtime)"

rm -rf "$REPO_ROOT/snapshots"

# Boot with snapshot trigger — captures when "# " appears in output
timeout 300 wasmtime run \
    -S http \
    -S inherit-network \
    --dir="$REPO_ROOT::/" \
    --env "V86_MODE=linux" \
    --env "V86_MAX_CYCLES=50000000" \
    --env "V86_SNAPSHOT_AFTER="Run /bin/sh" \ \
    "$WASM" 2>&1 | tee /dev/stderr | tail -5

echo ""

# Find the runtime snapshot (snap-0002, since boot-ready is 0001)
SNAP_DIR="$REPO_ROOT/snapshots/v86-machine"
RUNTIME_SNAP=$(ls -1 "$SNAP_DIR" | grep -v "snap-v86-machine-0001" | head -1 || true)

if [ -z "$RUNTIME_SNAP" ]; then
    echo "No runtime snapshot captured. The shell prompt may not have appeared."
    echo "Available snapshots:"
    ls "$SNAP_DIR" 2>/dev/null || echo "  (none)"
    exit 1
fi

echo "Shell-ready snapshot captured: $RUNTIME_SNAP"
du -sh "$SNAP_DIR/$RUNTIME_SNAP"
echo ""
echo "To restore:"
echo "  V86_RESTORE_SNAPSHOT=v86-machine/$RUNTIME_SNAP scripts/run.sh"
