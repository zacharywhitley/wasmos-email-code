#!/usr/bin/env bash
# R0.1h — Hot-set policy benchmark harness.
#
# Runs snapshot restore with each memory × block policy combination,
# collects telemetry from stderr, and produces a comparison table.
#
# Usage:
#   scripts/benchmark-hotset.sh <guest-snapshot-dir> <machine-id/snapshot-id>
#
# Example:
#   scripts/benchmark-hotset.sh /.bench-snapshots v86-machine/snap-v86-machine-0001
#
# Arguments:
#   guest-snapshot-dir:  GUEST-visible path to snapshot root (relative to repo root mapped as /)
#   restore-ref:         machine-id/snapshot-id to restore
#
# The script runs wasmtime with V86_MAX_CYCLES=5000 (short run) to
# collect restore telemetry without waiting for full guest execution.
# The guest may panic after resume if lazy memory leaves critical
# pages unhydrated — this is expected and does not affect the
# pre-resume telemetry.
#
# Output: TSV table to stdout with one row per policy combination.
# All telemetry is extracted from pre-resume lines that are always
# emitted before the run loop begins.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
WASM="$REPO_ROOT/target/wasm32-wasip2/release/v86.wasm"

if [[ ! -f "$WASM" ]]; then
    echo "Build first: cargo build -p v86-component --target wasm32-wasip2 --release" >&2
    exit 1
fi

if [[ $# -lt 2 ]]; then
    echo "Usage: $0 <guest-snapshot-dir> <machine-id/snapshot-id>" >&2
    echo "" >&2
    echo "  guest-snapshot-dir:  guest-visible path (e.g. /.bench-snapshots)" >&2
    echo "  restore-ref:         machine-id/snapshot-id to restore" >&2
    echo "" >&2
    echo "Memory policies:  bootstrap, cpu-state, cpu-state-plus-neighbors" >&2
    echo "Block policies:   first-2, first-4, boot-metadata" >&2
    exit 1
fi

SNAPSHOT_DIR="$1"
RESTORE_REF="$2"
MAX_CYCLES="${V86_MAX_CYCLES:-5000}"

MEMORY_POLICIES=(bootstrap cpu-state cpu-state-plus-neighbors)
BLOCK_POLICIES=(first-2 first-4 boot-metadata)

RESULTS_DIR="$(mktemp -d)"
echo "Raw logs: $RESULTS_DIR" >&2

# Header
printf "mem_policy\tblk_policy\tresume_ms\tt0\tt1\tt2\tzero\tprefetch_chunks\tprefetch_bytes\tverify_ms\thot_prefetch_ms\n"

run_one() {
    local mem_policy="$1"
    local blk_policy="$2"
    local logfile="$RESULTS_DIR/${mem_policy}_${blk_policy}.log"

    echo "  running: mem=$mem_policy blk=$blk_policy" >&2

    # Run with a short cycle limit to collect telemetry.
    timeout 30 wasmtime run \
        -S http \
        -S inherit-network \
        --dir="$REPO_ROOT::/" \
        --env "V86_MODE=test" \
        --env "V86_RESTORE_SNAPSHOT=$RESTORE_REF" \
        --env "V86_SNAPSHOT_DIR=$SNAPSHOT_DIR" \
        --env "V86_MAX_CYCLES=$MAX_CYCLES" \
        --env "V86_HOTSET_MEMORY=$mem_policy" \
        --env "V86_HOTSET_BLOCK=$blk_policy" \
        "$WASM" \
        2>"$logfile" || true

    # Extract from pre-resume lines (always emitted before run loop).

    # time-to-resume: from "v86 restore-timing: time-to-resume: X.XXms"
    local resume_ms
    resume_ms=$(grep 'time-to-resume:' "$logfile" | \
        sed 's/.*time-to-resume: \([0-9.]*\)ms.*/\1/' 2>/dev/null || echo "N/A")

    # Memory tiers: from "v86 restore: memory tiers — T0=X T1=Y T2=Z zero=W"
    local t0 t1 t2 zero
    local tier_line
    tier_line=$(grep 'memory tiers' "$logfile" 2>/dev/null || echo "")
    t0=$(echo "$tier_line" | sed 's/.*T0=\([0-9]*\).*/\1/' 2>/dev/null || echo "0")
    t1=$(echo "$tier_line" | sed 's/.*T1=\([0-9]*\).*/\1/' 2>/dev/null || echo "0")
    t2=$(echo "$tier_line" | sed 's/.*T2=\([0-9]*\).*/\1/' 2>/dev/null || echo "0")
    zero=$(echo "$tier_line" | sed 's/.*zero=\([0-9]*\).*/\1/' 2>/dev/null || echo "0")

    # Hot prefetch: from "v86 restore: hot prefetch — T0: X chunks/Y bytes, T1: ..."
    local prefetch_chunks prefetch_bytes
    local prefetch_line
    prefetch_line=$(grep 'hot prefetch' "$logfile" 2>/dev/null || echo "")
    local t0_chunks t0_bytes t1_chunks t1_bytes
    t0_chunks=$(echo "$prefetch_line" | sed 's/.*T0: \([0-9]*\) chunks.*/\1/' 2>/dev/null || echo "0")
    t0_bytes=$(echo "$prefetch_line" | sed 's/.*T0: [0-9]* chunks\/\([0-9]*\) bytes.*/\1/' 2>/dev/null || echo "0")
    t1_chunks=$(echo "$prefetch_line" | sed 's/.*T1: \([0-9]*\) chunks.*/\1/' 2>/dev/null || echo "0")
    t1_bytes=$(echo "$prefetch_line" | sed 's/.*T1: [0-9]* chunks\/\([0-9]*\) bytes.*/\1/' 2>/dev/null || echo "0")
    prefetch_chunks=$((t0_chunks + t1_chunks))
    prefetch_bytes=$((t0_bytes + t1_bytes))

    # Span timings: integrity-verify and hot-page-prefetch
    local verify_ms hot_ms
    verify_ms=$(grep 'integrity-verify' "$logfile" | \
        sed 's/.*integrity-verify[[:space:]]*\([0-9.]*\)ms.*/\1/' 2>/dev/null || echo "N/A")
    hot_ms=$(grep 'hot-page-prefetch' "$logfile" | \
        sed 's/.*hot-page-prefetch[[:space:]]*\([0-9.]*\)ms.*/\1/' 2>/dev/null || echo "N/A")

    printf "%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\n" \
        "$mem_policy" "$blk_policy" \
        "$resume_ms" \
        "$t0" "$t1" "$t2" "$zero" \
        "$prefetch_chunks" "$prefetch_bytes" \
        "$verify_ms" "$hot_ms"
}

# Run the matrix.
for mem_pol in "${MEMORY_POLICIES[@]}"; do
    for blk_pol in "${BLOCK_POLICIES[@]}"; do
        run_one "$mem_pol" "$blk_pol"
    done
done

echo "" >&2
echo "Benchmark complete." >&2
