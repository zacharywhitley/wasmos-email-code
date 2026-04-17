#!/usr/bin/env bash
# S0.1 — Deterministic demo pipeline.
#
# Single command that produces a verified demo bundle:
#   build → boot → snapshot → verify → emit
#
# Usage:
#   scripts/demo-build.sh                      # default: test-payload demo
#   scripts/demo-build.sh test-payload          # explicit name
#   scripts/demo-build.sh seabios-boot          # SeaBIOS cold-boot demo
#   scripts/demo-build.sh linux-shell           # Linux direct-boot demo
#
# Output:
#   demo/<name>/
#     demo-manifest.json
#     snapshots/boot-ready/
#       manifest.json
#       cpu/ memory/ devices/
#
# Exit codes:
#   0  success
#   1  build failure
#   2  boot/snapshot failure
#   3  verification failure

set -euo pipefail

REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
DEMO_NAME="${1:-test-payload}"
DEMO_DIR="$REPO_ROOT/demo/$DEMO_NAME"
SNAPSHOT_DIR="$REPO_ROOT/snapshots"
WASM="$REPO_ROOT/target/wasm32-wasip2/release/v86.wasm"

# Map demo name to V86_MODE + description
case "$DEMO_NAME" in
    test-payload)
        V86_MODE="test"
        DEMO_LABEL="Test Payload"
        DEMO_DESC="Minimal test payload — writes Hi to debug port and resets"
        ;;
    seabios-boot)
        V86_MODE="seabios"
        DEMO_LABEL="SeaBIOS Cold Boot"
        DEMO_DESC="Full SeaBIOS firmware boot sequence"
        ;;
    linux-shell)
        V86_MODE="linux"
        DEMO_LABEL="Linux Shell"
        DEMO_DESC="Direct-boot Linux kernel with busybox shell"
        ;;
    *)
        echo "Unknown demo: $DEMO_NAME" >&2
        echo "Available: test-payload, seabios-boot, linux-shell" >&2
        exit 1
        ;;
esac

echo "=== S0.1 Demo Pipeline: $DEMO_NAME ==="
echo "  mode:   $V86_MODE"
echo "  output: $DEMO_DIR"
echo ""

# ---- Step 1: Build ----
echo "--- Step 1: Build wasm32-wasip2 component ---"
cargo build \
    --package v86-component \
    --target wasm32-wasip2 \
    --release \
    --quiet 2>&1 || {
    echo "FAIL: build failed" >&2
    exit 1
}
echo "  built: $WASM"

# ---- Step 2: Clean previous artifacts ----
rm -rf "$SNAPSHOT_DIR" "$DEMO_DIR"
mkdir -p "$DEMO_DIR/snapshots"

# ---- Step 3: Boot + capture snapshot ----
echo "--- Step 3: Boot + capture boot-ready snapshot ---"

# Forward V86_* env vars
env_args=()
while IFS='=' read -r k v; do
    [[ $k == V86_* ]] || continue
    env_args+=(--env "$k=$v")
done < <(env)

BOOT_OUTPUT=$(timeout 30 wasmtime run \
    -S http \
    -S inherit-network \
    --dir="$REPO_ROOT::/" \
    --env "V86_MODE=$V86_MODE" \
    "${env_args[@]}" \
    "$WASM" 2>&1) || true

# Check snapshot was created
MACHINE_ID="v86-machine"
SNAP_DIR="$SNAPSHOT_DIR/$MACHINE_ID"
if [ ! -d "$SNAP_DIR" ]; then
    echo "FAIL: no snapshot directory created" >&2
    echo "$BOOT_OUTPUT" >&2
    exit 2
fi

SNAPSHOT_ID=$(ls "$SNAP_DIR" | grep -v '^\.' | head -1)
if [ -z "$SNAPSHOT_ID" ]; then
    echo "FAIL: no snapshot found in $SNAP_DIR" >&2
    exit 2
fi

echo "  captured: $MACHINE_ID/$SNAPSHOT_ID"

# Verify manifest exists
if [ ! -f "$SNAP_DIR/$SNAPSHOT_ID/manifest.json" ]; then
    echo "FAIL: manifest.json missing" >&2
    exit 2
fi

# ---- Step 4: Verify snapshot via restore ----
echo "--- Step 4: Verify snapshot via restore ---"

RESTORE_OUTPUT=$(timeout 15 wasmtime run \
    -S http \
    -S inherit-network \
    --dir="$REPO_ROOT::/" \
    --env "V86_MODE=$V86_MODE" \
    --env "V86_RESTORE_SNAPSHOT=$MACHINE_ID/$SNAPSHOT_ID" \
    "$WASM" 2>&1) || true

if echo "$RESTORE_OUTPUT" | grep -q "snapshot integrity verified"; then
    echo "  integrity: PASS"
else
    echo "FAIL: integrity verification failed" >&2
    echo "$RESTORE_OUTPUT" >&2
    exit 3
fi

if echo "$RESTORE_OUTPUT" | grep -q "restored —"; then
    echo "  restore:   PASS"
else
    echo "FAIL: restore failed" >&2
    echo "$RESTORE_OUTPUT" >&2
    exit 3
fi

# For test-payload mode, verify the guest produced "Hi"
if [ "$V86_MODE" = "test" ]; then
    if echo "$RESTORE_OUTPUT" | grep -q "^Hi$"; then
        echo "  output:    PASS (Hi)"
    else
        echo "FAIL: expected 'Hi' in restore output" >&2
        echo "$RESTORE_OUTPUT" >&2
        exit 3
    fi
fi

# ---- Step 5: jco transpile ----
echo "--- Step 5: Transpile component for browser ---"

if command -v jco &>/dev/null; then
    JCO_DIR="$DEMO_DIR/gen"
    jco transpile "$WASM" -o "$JCO_DIR" --instantiation --quiet 2>&1 || {
        echo "WARN: jco transpile failed (non-fatal)" >&2
    }
    if [ -f "$JCO_DIR/v86.js" ]; then
        # Patch jco output for Safari compatibility:
        # 1. Move public class fields to constructors
        # 2. Move Promise.withResolvers polyfill before class defs
        python3 -c "
import re
with open('$JCO_DIR/v86.js', 'r') as f:
    c = f.read()
# Fix ComponentAsyncState public fields
c = c.replace('waitableSets = new RepTable();', '')
c = c.replace('waitables = new RepTable();', '')
c = c.replace('mayLeave = true;', '')
c = c.replace('callingSyncImport(val) {',
    'constructor() { this.mayLeave=true; this.waitableSets=new RepTable(); this.waitables=new RepTable(); }\n    callingSyncImport(val) {', 1)
# Move Promise.withResolvers polyfill before class definitions
pf = 'if (!Promise.withResolvers) {\n  Promise.withResolvers = () => {\n    let resolve;\n    let reject;\n    const promise = new Promise((res, rej) => {\n      resolve = res;\n      reject = rej;\n    });\n    return { promise, resolve, reject };\n  };\n}'
c = c.replace(pf, '')
c = c.replace('export function instantiate(getCoreModule, imports, instantiateCore = WebAssembly.instantiate) {',
    'export function instantiate(getCoreModule, imports, instantiateCore = WebAssembly.instantiate) {\n' + pf + '\n', 1)
with open('$JCO_DIR/v86.js', 'w') as f:
    f.write(c)
" 2>/dev/null
        echo "  transpiled: $JCO_DIR/v86.js ($(du -h "$JCO_DIR/v86.js" | cut -f1))"
        echo "  core wasm:  $(ls "$JCO_DIR"/*.wasm 2>/dev/null | wc -l | tr -d ' ') modules"
    fi
    # Copy web demo files into the bundle
    cp "$REPO_ROOT/web-demo/index.html" "$DEMO_DIR/"
    cp "$REPO_ROOT/web-demo/demo.js" "$DEMO_DIR/"
    cp "$REPO_ROOT/web-demo/loader.js" "$DEMO_DIR/"
    cp "$REPO_ROOT/web-demo/worker.js" "$DEMO_DIR/"
    echo "  web demo:   index.html + demo.js + loader.js + worker.js"
else
    echo "  jco not found — skipping browser transpilation"
    echo "  install: npm install -g @bytecodealliance/jco"
fi

# ---- Step 6: Emit demo bundle ----
echo "--- Step 6: Emit demo bundle ---"

# Move snapshot into demo directory
mv "$SNAP_DIR/$SNAPSHOT_ID" "$DEMO_DIR/snapshots/boot-ready"

# Count segments
CPU_SEGS=$(ls "$DEMO_DIR/snapshots/boot-ready/cpu/" 2>/dev/null | wc -l | tr -d ' ')
MEM_CHUNKS=$(ls "$DEMO_DIR/snapshots/boot-ready/memory/" 2>/dev/null | wc -l | tr -d ' ')
DEV_SEGS=$(ls "$DEMO_DIR/snapshots/boot-ready/devices/" 2>/dev/null | wc -l | tr -d ' ')
TOTAL_BYTES=$(du -sb "$DEMO_DIR/snapshots/boot-ready" 2>/dev/null | cut -f1 || echo "0")

# Generate demo-manifest.json
cat > "$DEMO_DIR/demo-manifest.json" <<MANIFEST
{
  "schema_version": 1,
  "name": "$DEMO_LABEL",
  "description": "$DEMO_DESC",
  "machine": {
    "memory_bytes": 67108864,
    "firmware": "seabios",
    "guest_arch": "x86_32",
    "cpu_model": "v86-compatible-v1"
  },
  "entries": [
    {
      "id": "boot-ready",
      "label": "$DEMO_LABEL (snapshot)",
      "kind": "snapshot-restore",
      "snapshot_path": "snapshots/boot-ready",
      "default": true
    },
    {
      "id": "cold-boot",
      "label": "$DEMO_LABEL (cold boot)",
      "kind": "cold-boot",
      "snapshot_path": null,
      "default": false
    }
  ],
  "base_artifacts": []
}
MANIFEST

# ---- Done ----
echo ""
echo "=== Demo bundle ready ==="
echo "  path:     $DEMO_DIR"
echo "  manifest: $DEMO_DIR/demo-manifest.json"
echo "  snapshot: $DEMO_DIR/snapshots/boot-ready/"
echo "  segments: $CPU_SEGS cpu, $MEM_CHUNKS memory, $DEV_SEGS device"
echo "  size:     $TOTAL_BYTES bytes"
echo ""
echo "To restore (wasmtime):"
echo "  V86_RESTORE_SNAPSHOT=$MACHINE_ID/$SNAPSHOT_ID scripts/run.sh"
echo ""
echo "To serve web demo:"
echo "  cd $DEMO_DIR && python3 -m http.server 8080"

# Cleanup temp snapshot dir
rm -rf "$SNAPSHOT_DIR"
