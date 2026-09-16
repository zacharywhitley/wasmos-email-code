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
# The V86_SNAPSHOT_AFTER trigger watches UART output for the
# interactive shell prompt ("wm ", from init's PS1) and DEFERS
# capture until the guest is in HLT — i.e. the shell has printed
# its prompt and is blocked reading /dev/ttyS0.  That captures the
# fully-booted kernel + initialized devices + a shell actually
# waiting for input, so a restored console *executes* typed
# commands instead of only echoing them.  An earlier trigger
# (e.g. "busybox init") fires before init's `exec sh`, capturing a
# tty with no shell reading it.  Boots virtiofs-as-root to match
# run.sh so the snapshot restores into the same machine.

set -euo pipefail

REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
WASM="$REPO_ROOT/target/wasm32-wasip2/release/v86.wasm"

echo "Building component..."
cargo build --package v86-component --target wasm32-wasip2 --release --quiet 2>&1

echo "Booting Linux + waiting for shell prompt..."
echo "(This takes ~2 minutes in wasmtime)"

rm -rf "$REPO_ROOT/snapshots"

# Boot virtiofs-as-root and capture when the shell prompt appears
# and the guest goes idle (HLT).  V86_BZIMAGE/V86_VIRTIOFS_ROOT must
# match run.sh so the snapshot restores into the same machine.
# V86_MAX_CYCLES is a u32 ceiling; the prompt arrives a little after
# "busybox init", so allow more cycles than a bare boot needs.
# V86_SNAPSHOT_EXIT makes the component stop right after the capture
# (a quiescent point) instead of idling to the cycle cap — so this
# finishes in ~boot time; the `timeout` is just a safety net.
VIRTIOFS_BZIMAGE="${V86_BZIMAGE:-/artifacts/kernels/virtiofs/6.8.12/5b8aac174bd7e410/bzImage}"
timeout 300 wasmtime run \
    -S http \
    -S inherit-network \
    --dir="$REPO_ROOT::/" \
    --env "V86_MODE=linux" \
    --env "V86_VIRTIOFS_ROOT=1" \
    --env "V86_BZIMAGE=$VIRTIOFS_BZIMAGE" \
    --env "V86_MAX_CYCLES=200000000" \
    --env "V86_SNAPSHOT_AFTER=wm " \
    --env "V86_SNAPSHOT_EXIT=1" \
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
