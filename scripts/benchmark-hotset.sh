#!/usr/bin/env bash
# R0.1h — Hot-set policy benchmark harness.
#
# Runs snapshot restore with each memory × block policy combination,
# collects telemetry from stderr, and produces a comparison table.
#
# Usage:
#   scripts/benchmark-hotset.sh <snapshot-dir> <machine-id/snapshot-id>
#
# Example:
#   scripts/benchmark-hotset.sh /tmp/snapshots m0/snap-m0-0001
#
# The script runs wasmtime with V86_MAX_CYCLES=5000 (short run) to
# collect restore telemetry without waiting for full guest execution.
#
# Output: TSV table to stdout with one row per policy combination.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
WASM="$REPO_ROOT/target/wasm32-wasip2/release/v86.wasm"

if [[ ! -f "$WASM" ]]; then
    echo "Build first: cargo build -p v86-component --target wasm32-wasip2 --release" >&2
    exit 1
fi

if [[ $# -lt 2 ]]; then
    echo "Usage: $0 <snapshot-dir> <machine-id/snapshot-id>" >&2
    echo "" >&2
    echo "  snapshot-dir:  directory containing the snapshot tree" >&2
    echo "  restore-ref:   machine-id/snapshot-id to restore" >&2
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
trap 'rm -rf "$RESULTS_DIR"' EXIT

# Header
printf "mem_policy\tblk_policy\ttime_to_resume_ms\tprefetch_chunks\tprefetch_bytes\thlt_chunks\thlt_bytes\tmem_state\tblk_state\n"

run_one() {
    local mem_policy="$1"
    local blk_policy="$2"
    local logfile="$RESULTS_DIR/${mem_policy}_${blk_policy}.log"

    # Run with a short cycle limit to collect telemetry.
    wasmtime run \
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

    # Extract metrics from telemetry lines.
    local time_to_resume
    time_to_resume=$(grep 'time-to-resume:' "$logfile" | \
        sed 's/.*time-to-resume: \([0-9.]*\)ms.*/\1/' || echo "N/A")

    local mem_prefetch_chunks mem_prefetch_bytes
    mem_prefetch_chunks=$(grep 'v86 telemetry:   prefetch:' "$logfile" | \
        head -1 | sed 's/.*prefetch: \([0-9]*\) chunks.*/\1/' || echo "0")
    mem_prefetch_bytes=$(grep 'v86 telemetry:   prefetch:' "$logfile" | \
        head -1 | sed 's/.* \([0-9]*\) bytes/\1/' || echo "0")

    local mem_hlt_chunks mem_hlt_bytes
    mem_hlt_chunks=$(grep 'v86 telemetry:   hlt-idle:' "$logfile" | \
        head -1 | sed 's/.*hlt-idle: \([0-9]*\) chunks.*/\1/' || echo "0")
    mem_hlt_bytes=$(grep 'v86 telemetry:   hlt-idle:' "$logfile" | \
        head -1 | sed 's/.* \([0-9]*\) bytes/\1/' || echo "0")

    local mem_state
    mem_state=$(grep 'v86 telemetry:   state:' "$logfile" | \
        head -1 | sed 's/.*state: //' || echo "unknown")

    local blk_state
    blk_state=$(grep 'v86 telemetry:   state:' "$logfile" | \
        tail -1 | sed 's/.*state: //' || echo "N/A")

    printf "%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\n" \
        "$mem_policy" "$blk_policy" \
        "$time_to_resume" \
        "$mem_prefetch_chunks" "$mem_prefetch_bytes" \
        "$mem_hlt_chunks" "$mem_hlt_bytes" \
        "$mem_state" "$blk_state"
}

# Run the matrix.
for mem_pol in "${MEMORY_POLICIES[@]}"; do
    for blk_pol in "${BLOCK_POLICIES[@]}"; do
        run_one "$mem_pol" "$blk_pol"
    done
done

echo "" >&2
echo "Benchmark complete. Raw logs in: $RESULTS_DIR" >&2
echo "To keep logs, copy them before this script exits." >&2
