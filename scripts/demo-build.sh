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
        DEMO_DESC="Direct-boot Linux kernel with busybox shell and storage"
        # Use storage kernel for IDE disk support; fall back to minimal
        STORAGE_KERNEL="$REPO_ROOT/artifacts/kernels/storage/6.8.12/f3522f814a163508/bzImage"
        if [ -f "$STORAGE_KERNEL" ]; then
            # Guest path (relative to wasmtime --dir=.::/)
            export V86_BZIMAGE="/artifacts/kernels/storage/6.8.12/f3522f814a163508/bzImage"
        fi
        # Create demo disk if it doesn't exist
        DEMO_DISK="$REPO_ROOT/assets/demo-disk.img"
        if [ ! -f "$DEMO_DISK" ]; then
            export PATH="/opt/homebrew/opt/e2fsprogs/sbin:/opt/homebrew/opt/e2fsprogs/bin:$PATH"
            bash "$REPO_ROOT/scripts/create-demo-disk.sh" "$DEMO_DISK" 4
        fi
        export V86_DISK="/assets/demo-disk.img"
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

# Forward V86_* env vars
env_args=()
while IFS='=' read -r k v; do
    [[ $k == V86_* ]] || continue
    env_args+=(--env "$k=$v")
done < <(env)

# For linux-shell, capture the shell-ready snapshot (after init completes).
# Other demos capture the boot-ready snapshot.
SNAPSHOT_AFTER_ENV=()
BOOT_TIMEOUT=30
SNAPSHOT_CLASS="boot-ready"
if [ "$DEMO_NAME" = "linux-shell" ]; then
    SNAPSHOT_AFTER_ENV=(--env "V86_SNAPSHOT_AFTER=SNAPSHOT_READY")
    BOOT_TIMEOUT=300
    SNAPSHOT_CLASS="shell-ready"
fi

echo "--- Step 3: Boot + capture $SNAPSHOT_CLASS snapshot ---"

BOOT_OUTPUT=$(timeout "$BOOT_TIMEOUT" wasmtime run \
    -S http \
    -S inherit-network \
    --dir="$REPO_ROOT::/" \
    --env "V86_MODE=$V86_MODE" \
    --env "V86_SNAPSHOT_DIR=/snapshots" \
    "${SNAPSHOT_AFTER_ENV[@]}" \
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

# Pick the last snapshot (shell-ready for linux, boot-ready for others).
SNAPSHOT_ID=$(ls "$SNAP_DIR" | grep -v '^\.' | sort | tail -1)
if [ -z "$SNAPSHOT_ID" ]; then
    echo "FAIL: no snapshot found in $SNAP_DIR" >&2
    exit 2
fi

echo "  captured: $MACHINE_ID/$SNAPSHOT_ID ($SNAPSHOT_CLASS)"

# Verify manifest exists
if [ ! -f "$SNAP_DIR/$SNAPSHOT_ID/manifest.json" ]; then
    echo "FAIL: manifest.json missing" >&2
    exit 2
fi

# ---- Step 4: Verify snapshot via restore ----
echo "--- Step 4: Verify snapshot via restore ---"

RESTORE_TIMEOUT=15
RESTORE_CYCLES="10000"
if [ "$DEMO_NAME" = "linux-shell" ]; then
    RESTORE_CYCLES="50000"
fi

RESTORE_OUTPUT=$(timeout "$RESTORE_TIMEOUT" wasmtime run \
    -S http \
    -S inherit-network \
    --dir="$REPO_ROOT::/" \
    --env "V86_MODE=$V86_MODE" \
    --env "V86_SNAPSHOT_DIR=/snapshots" \
    --env "V86_RESTORE_SNAPSHOT=$MACHINE_ID/$SNAPSHOT_ID" \
    --env "V86_MAX_CYCLES=$RESTORE_CYCLES" \
    "$WASM" 2>&1) || true

if echo "$RESTORE_OUTPUT" | grep -q "restored —"; then
    echo "  restore:   PASS"
else
    echo "FAIL: restore failed" >&2
    echo "$RESTORE_OUTPUT" >&2
    exit 3
fi

# Mode-specific output verification
if [ "$V86_MODE" = "test" ]; then
    if echo "$RESTORE_OUTPUT" | grep -q "^Hi$"; then
        echo "  output:    PASS (Hi)"
    else
        echo "FAIL: expected 'Hi' in restore output" >&2
        echo "$RESTORE_OUTPUT" >&2
        exit 3
    fi
fi
if [ "$DEMO_NAME" = "linux-shell" ]; then
    if echo "$RESTORE_OUTPUT" | grep -qE "~ #|wasm.*#|wm.*>|\\\$"; then
        echo "  output:    PASS (shell prompt)"
    else
        echo "FAIL: expected shell prompt in restore output" >&2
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
        # Patch jco output for Safari compatibility
        python3 "$REPO_ROOT/scripts/patch-jco-safari.py" "$JCO_DIR/v86.js"
        echo "  transpiled: $JCO_DIR/v86.js ($(du -h "$JCO_DIR/v86.js" | cut -f1))"
        echo "  core wasm:  $(ls "$JCO_DIR"/*.wasm 2>/dev/null | wc -l | tr -d ' ') modules"
    fi
    # Copy web demo files into the bundle
    cp "$REPO_ROOT/web-demo/index.html" "$DEMO_DIR/"
    cp "$REPO_ROOT/web-demo/demo.js" "$DEMO_DIR/"
    cp "$REPO_ROOT/web-demo/loader.js" "$DEMO_DIR/"
    cp "$REPO_ROOT/web-demo/worker.js" "$DEMO_DIR/"
    # W1.2 session UI + C3 console controller
    cp "$REPO_ROOT/web-demo/app.html" "$DEMO_DIR/"
    cp "$REPO_ROOT/web-demo/app.js" "$DEMO_DIR/"
    cp "$REPO_ROOT/web-demo/session-manager.js" "$DEMO_DIR/"
    cp "$REPO_ROOT/web-demo/console-controller.js" "$DEMO_DIR/"
    cp "$REPO_ROOT/web-demo/terminal-backend.js" "$DEMO_DIR/"
    cp "$REPO_ROOT/web-demo/disk-store.js" "$DEMO_DIR/"
    cp "$REPO_ROOT/web-demo/remote-session.js" "$DEMO_DIR/"
    cp "$REPO_ROOT/web-demo/server.py" "$DEMO_DIR/"
    echo "  web demo:   app.html + app.js + session-manager.js + console-controller.js + loader.js + worker.js"
else
    echo "  jco not found — skipping browser transpilation"
    echo "  install: npm install -g @bytecodealliance/jco"
fi

# ---- Step 6: Emit demo bundle ----
echo "--- Step 6: Emit demo bundle ---"

# Move snapshot into demo directory
mv "$SNAP_DIR/$SNAPSHOT_ID" "$DEMO_DIR/snapshots/$SNAPSHOT_CLASS"

# Virtio state is now co-located in the snapshot dir (same wasmtime run).
# Fall back to root-level file for backward compat with older snapshots.
if [ -f "$DEMO_DIR/snapshots/$SNAPSHOT_CLASS/virtio-state.json" ]; then
    echo "  virtio-state: co-located (same run)"
elif [ -f "$SNAPSHOT_DIR/virtio-state.json" ]; then
    cp "$SNAPSHOT_DIR/virtio-state.json" "$DEMO_DIR/snapshots/$SNAPSHOT_CLASS/virtio-state.json"
    echo "  virtio-state: copied from root (legacy)"
fi

# Copy base artifacts needed for cold boot.
ARTIFACTS_JSON="[]"
if [ "$DEMO_NAME" = "linux-shell" ]; then
    mkdir -p "$DEMO_DIR/assets" "$DEMO_DIR/vendor/v86/bios"
    # Use storage kernel if available (for IDE disk support)
    STORAGE_KERNEL_FILE="$REPO_ROOT/artifacts/kernels/storage/6.8.12/f3522f814a163508/bzImage"
    if [ -f "$STORAGE_KERNEL_FILE" ]; then
        cp "$STORAGE_KERNEL_FILE" "$DEMO_DIR/assets/bzImage"
        BZIMAGE_PATH="assets/bzImage"
        BZIMAGE_GUEST="/assets/bzImage"
    else
        cp "$REPO_ROOT/assets/p04-bzimage.bin" "$DEMO_DIR/assets/bzImage"
        BZIMAGE_PATH="assets/bzImage"
        BZIMAGE_GUEST="/assets/p04-bzimage.bin"
    fi
    cp "$REPO_ROOT/assets/busybox"         "$DEMO_DIR/assets/"
    cp "$REPO_ROOT/vendor/v86/bios/seabios.bin" "$DEMO_DIR/vendor/v86/bios/"
    cp "$REPO_ROOT/vendor/v86/bios/vgabios.bin" "$DEMO_DIR/vendor/v86/bios/"
    # Copy disk image if present
    DISK_ARTIFACTS=""
    DEMO_DISK="$REPO_ROOT/assets/demo-disk.img"
    if [ -f "$DEMO_DISK" ]; then
        cp "$DEMO_DISK" "$DEMO_DIR/assets/disk.img"
        DISK_ARTIFACTS=',
      {"id": "disk",     "path": "assets/disk.img",              "guest_path": "/assets/disk.img"}'
        echo "  artifacts: bzImage, busybox, seabios, vgabios, disk"
    else
        echo "  artifacts: bzImage, busybox, seabios, vgabios"
    fi
    ARTIFACTS_JSON="[
      {\"id\": \"bzimage\",  \"path\": \"$BZIMAGE_PATH\",               \"guest_path\": \"$BZIMAGE_GUEST\"},
      {\"id\": \"busybox\",  \"path\": \"assets/busybox\",               \"guest_path\": \"/assets/busybox\"},
      {\"id\": \"seabios\",  \"path\": \"vendor/v86/bios/seabios.bin\",  \"guest_path\": \"/vendor/v86/bios/seabios.bin\"},
      {\"id\": \"vgabios\",  \"path\": \"vendor/v86/bios/vgabios.bin\",  \"guest_path\": \"/vendor/v86/bios/vgabios.bin\"}$DISK_ARTIFACTS
    ]"
fi

# Count segments
CPU_SEGS=$(ls "$DEMO_DIR/snapshots/$SNAPSHOT_CLASS/cpu/" 2>/dev/null | wc -l | tr -d ' ')
MEM_CHUNKS=$(ls "$DEMO_DIR/snapshots/$SNAPSHOT_CLASS/memory/" 2>/dev/null | wc -l | tr -d ' ')
DEV_SEGS=$(ls "$DEMO_DIR/snapshots/$SNAPSHOT_CLASS/devices/" 2>/dev/null | wc -l | tr -d ' ')
TOTAL_BYTES=$(du -sb "$DEMO_DIR/snapshots/$SNAPSHOT_CLASS" 2>/dev/null | cut -f1 || echo "0")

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
      "id": "$SNAPSHOT_CLASS",
      "label": "$DEMO_LABEL (snapshot)",
      "kind": "snapshot-restore",
      "snapshot_path": "snapshots/$SNAPSHOT_CLASS",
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
  "base_artifacts": $ARTIFACTS_JSON
}
MANIFEST

# Generate machine-spec.json
KERNEL_PROFILE="kernel-agent"
RESTORE_MODE="snapshot"
[ -n "${V86_VIRTIOFS_ROOT:-}" ] && KERNEL_PROFILE="kernel-agent"
cat > "$DEMO_DIR/machine-spec.json" <<SPEC
{
  "schema_version": "1.0",
  "name": "wasmmachine-demo",
  "kernel_profile": {
    "profile_name": "$KERNEL_PROFILE",
    "profile_version": 1,
    "config_hash": "auto"
  },
  "capability_profile": {
    "trust_mode": "strict",
    "filesystem": true,
    "network": false,
    "compute": false,
    "repository": false,
    "memory_bytes": 67108864,
    "cpus": 1
  },
  "kernel_ref": {
    "digest": "blake3:auto",
    "size": 0,
    "media_type": "application/x-bzimage"
  },
  "restore_policy": {
    "mode": "$RESTORE_MODE",
    "hydration": "tiered"
  },
  "deployment_hints": [
    { "key": "preferred_target", "value": "browser" },
    { "key": "workspace", "value": "virtiofs" }
  ]
}
SPEC
echo "  spec:     $DEMO_DIR/machine-spec.json (profile=$KERNEL_PROFILE)"

# ---- Step 7: Pack snapshot bundle ----
echo "--- Step 7: Pack snapshot into single bundle ---"
python3 "$REPO_ROOT/scripts/pack-snapshot.py" \
    "$DEMO_DIR/snapshots/$SNAPSHOT_CLASS" \
    "$DEMO_DIR/snapshot.bin"

# ---- Done ----
echo ""
echo "=== Demo bundle ready ==="
echo "  path:     $DEMO_DIR"
echo "  manifest: $DEMO_DIR/demo-manifest.json"
echo "  snapshot: $DEMO_DIR/snapshots/$SNAPSHOT_CLASS/"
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
