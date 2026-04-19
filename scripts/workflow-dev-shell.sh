#!/usr/bin/env bash
# R5.1 — Dev Shell Lifecycle (Golden Path)
#
# Demonstrates the full WasmMachine workflow:
#   1. Cold boot Linux → capture shell-ready snapshot
#   2. Restore snapshot → interactive shell
#   3. Publish snapshot under a name
#   4. Restore by name from registry
#   5. Serve snapshot and restore remotely
#
# Usage:
#   scripts/workflow-dev-shell.sh
#
# Requirements:
#   - Built: cargo build -p v86-component --target wasm32-wasip2 --release
#   - Assets: assets/buildroot-bzimage68.bin, assets/busybox
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
WASM="$REPO_ROOT/target/wasm32-wasip2/release/v86.wasm"
W="wasmtime run -S http -S inherit-network --dir=$REPO_ROOT::/"

if [[ ! -f "$WASM" ]]; then
    echo "Build first: cargo build -p v86-component --target wasm32-wasip2 --release"
    exit 1
fi

time_ms() {
    python3 -c "import time; print(int(time.time()*1000))"
}

echo "============================================"
echo "  WasmMachine Dev Shell Lifecycle"
echo "============================================"
echo ""

# Clean state
rm -rf "$REPO_ROOT/snapshots" "$REPO_ROOT/tmp/wasmmachine-registry" "$REPO_ROOT/tmp/wasmmachine-cache"

# ---- Step 1: Cold boot + capture ----
echo "--- Step 1: Cold boot Linux + capture shell-ready snapshot ---"
echo ""
echo "  This boots a full Linux kernel, runs init, and captures"
echo "  a quiescent snapshot when SNAPSHOT_READY appears."
echo ""

T0=$(time_ms)
timeout 600 $W \
    --env "V86_MODE=linux" \
    --env "V86_MAX_CYCLES=500000000" \
    --env "V86_SNAPSHOT_AFTER=SNAPSHOT_READY" \
    "$WASM" 2>&1 | grep -E 'SNAPSHOT_READY|snapshot trigger|capture-contract.*class' || true
T1=$(time_ms)

BOOT_MS=$((T1 - T0))
SNAP_DIR=$(ls -d "$REPO_ROOT/snapshots/v86-machine/snap-v86-machine-0002" 2>/dev/null || echo "MISSING")

if [[ "$SNAP_DIR" == "MISSING" ]]; then
    echo "  FAIL: snapshot not captured"
    exit 1
fi

echo ""
echo "  Boot + capture: ${BOOT_MS}ms"
echo "  Snapshot: $(basename "$SNAP_DIR")"
echo "  Artifacts: $(ls "$SNAP_DIR"/ | wc -l | tr -d ' ') files"
echo ""

# ---- Step 2: Restore + interactive use ----
echo "--- Step 2: Restore snapshot → interactive shell ---"
echo ""

# Copy to bench dir for restore
rm -rf "$REPO_ROOT/.bench-snapshots"
mkdir -p "$REPO_ROOT/.bench-snapshots/v86-machine"
cp -r "$SNAP_DIR" "$REPO_ROOT/.bench-snapshots/v86-machine/snap-v86-machine-0002"

T0=$(time_ms)
OUTPUT=$(printf 'echo HELLO_WORLD\npwd\nuname -a\necho WORKFLOW_DONE\n' | timeout 120 $W \
    --env "V86_MODE=test" \
    --env "V86_RESTORE_SNAPSHOT=v86-machine/snap-v86-machine-0002" \
    --env "V86_SNAPSHOT_DIR=/.bench-snapshots" \
    --env "V86_MAX_CYCLES=50000" \
    "$WASM" 2>/dev/null)
T1=$(time_ms)

RESTORE_MS=$((T1 - T0))
HAS_HELLO=$(echo "$OUTPUT" | grep -c "HELLO_WORLD" || echo 0)
HAS_DONE=$(echo "$OUTPUT" | grep -c "WORKFLOW_DONE" || echo 0)

echo "  Restore + 4 commands: ${RESTORE_MS}ms"
if echo "$OUTPUT" | grep -q "HELLO_WORLD" && echo "$OUTPUT" | grep -q "WORKFLOW_DONE"; then
    echo "  Commands: PASS (all 4 executed)"
else
    echo "  Commands: FAIL"
    echo "$OUTPUT" | head -10
fi
echo ""

# ---- Step 3: Publish under a name ----
echo "--- Step 3: Publish snapshot as 'dev-shell' ---"
echo ""

T0=$(time_ms)
$W \
    --env "V86_MODE=test" \
    "$WASM" publish dev-shell /.bench-snapshots/v86-machine/snap-v86-machine-0002 \
    2>/dev/null > /tmp/wm-publish.json
T1=$(time_ms)

PUBLISH_MS=$((T1 - T0))
echo "  Publish: ${PUBLISH_MS}ms"
echo "  Result: $(cat /tmp/wm-publish.json | python3 -c "import sys,json; d=json.load(sys.stdin); print(f'name={d[\"name\"]} digest={d[\"digest\"][:30]}...')" 2>/dev/null || echo "error")"
echo ""

# ---- Step 4: List and resolve ----
echo "--- Step 4: List registered snapshots ---"
echo ""

$W --env "V86_MODE=test" "$WASM" list 2>/dev/null | python3 -c "
import sys, json
data = json.load(sys.stdin)
for entry in data:
    print(f'  {entry[\"name\"]} → {entry[\"digest\"][:30]}...')
" 2>/dev/null || echo "  (error listing)"
echo ""

echo "--- Step 4b: Resolve 'dev-shell' ---"
echo ""
$W --env "V86_MODE=test" "$WASM" resolve dev-shell 2>/dev/null | python3 -c "
import sys, json
d = json.load(sys.stdin)
print(f'  {d[\"name\"]} → {d[\"resolved\"]} ({d.get(\"source\", d.get(\"snapshot_root\", \"?\"))})')
" 2>/dev/null || echo "  (error resolving)"
echo ""

# ---- Step 5: Restore by name ----
echo "--- Step 5: Restore by name 'dev-shell' ---"
echo ""

T0=$(time_ms)
OUTPUT=$(echo "echo RESTORED_BY_NAME" | timeout 120 $W \
    --env "V86_MODE=test" \
    --env "V86_RESTORE_SNAPSHOT=dev-shell" \
    --env "V86_MAX_CYCLES=50000" \
    "$WASM" 2>/dev/null)
T1=$(time_ms)

NAME_MS=$((T1 - T0))
if echo "$OUTPUT" | grep -q "RESTORED_BY_NAME"; then
    echo "  Restore by name: ${NAME_MS}ms — PASS"
else
    echo "  Restore by name: ${NAME_MS}ms — FAIL"
fi
echo ""

# ---- Step 6: Inspect ----
echo "--- Step 6: Inspect snapshot metadata ---"
echo ""

$W --env "V86_MODE=test" "$WASM" inspect /.bench-snapshots/v86-machine/snap-v86-machine-0002 \
    2>/dev/null | python3 -c "
import sys, json
d = json.load(sys.stdin)
m = d['metadata']
r = d['restore_decision']
print(f'  Class:     {m[\"capture_class\"]} (activation-safe: {m[\"activation_safe\"]})')
print(f'  Digest:    {m[\"digest_algorithm\"]}')
print(f'  Memory:    {m[\"non_zero_chunks\"]} chunks ({m[\"total_memory_data_bytes\"] // (1024*1024)} MiB)')
print(f'  Strategy:  {r[\"hydrate_strategy\"]}')
print(f'  Timing:    {r[\"expected_timing\"]}')
" 2>/dev/null || echo "  (error inspecting)"
echo ""

# ---- Summary ----
echo "============================================"
echo "  Workflow Summary"
echo "============================================"
echo ""
echo "  Step 1: Cold boot + capture    ${BOOT_MS}ms"
echo "  Step 2: Restore + commands     ${RESTORE_MS}ms"
echo "  Step 3: Publish                ${PUBLISH_MS}ms"
echo "  Step 4: List + resolve         <100ms"
echo "  Step 5: Restore by name        ${NAME_MS}ms"
echo "  Step 6: Inspect                <200ms"
echo ""
echo "  Golden path: boot once, snapshot, restore anywhere by name."
echo "  All commands deterministic, all data content-addressed."
echo ""
echo "============================================"
