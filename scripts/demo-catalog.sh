#!/usr/bin/env bash
# S0.5 — Build the v1 demo catalog.
#
# Produces three intentional demos:
#   1. linux-shell   — Linux direct-boot (snapshot restore = instant shell)
#   2. seabios-boot  — SeaBIOS firmware cold boot (shows full boot sequence)
#   3. test-payload  — Minimal test payload (CI verification target)
#
# Usage:
#   scripts/demo-catalog.sh
#
# Output:
#   demo/
#     catalog.json          — index of all demos
#     linux-shell/          — snapshot + web demo
#     seabios-boot/         — snapshot + web demo
#     test-payload/         — snapshot + web demo

set -euo pipefail

REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
DEMO_ROOT="$REPO_ROOT/demo"

echo "=== S0.5 Demo Catalog v1 ==="
echo ""

# Clean previous
rm -rf "$DEMO_ROOT"

# Build each demo
DEMOS=("test-payload" "linux-shell" "seabios-boot")
BUILT=()

for demo in "${DEMOS[@]}"; do
    echo "━━━ Building: $demo ━━━"
    if "$REPO_ROOT/scripts/demo-build.sh" "$demo" 2>&1; then
        BUILT+=("$demo")
        echo ""
    else
        echo "WARN: $demo failed — skipping"
        echo ""
    fi
done

# Generate catalog.json
echo "━━━ Generating catalog.json ━━━"

ENTRIES=""
for demo in "${BUILT[@]}"; do
    if [ -f "$DEMO_ROOT/$demo/demo-manifest.json" ]; then
        NAME=$(python3 -c "import json; print(json.load(open('$DEMO_ROOT/$demo/demo-manifest.json'))['name'])")
        DESC=$(python3 -c "import json; print(json.load(open('$DEMO_ROOT/$demo/demo-manifest.json'))['description'])")
        SIZE=$(du -sh "$DEMO_ROOT/$demo" | cut -f1)
        SNAP_SIZE="n/a"
        if [ -d "$DEMO_ROOT/$demo/snapshots/boot-ready" ]; then
            SNAP_SIZE=$(du -sh "$DEMO_ROOT/$demo/snapshots/boot-ready" | cut -f1)
        fi
        if [ -n "$ENTRIES" ]; then
            ENTRIES="$ENTRIES,"
        fi
        ENTRIES="$ENTRIES
    {
      \"id\": \"$demo\",
      \"name\": \"$NAME\",
      \"description\": \"$DESC\",
      \"path\": \"$demo\",
      \"snapshot_size\": \"$SNAP_SIZE\",
      \"total_size\": \"$SIZE\"
    }"
    fi
done

cat > "$DEMO_ROOT/catalog.json" <<CATALOG
{
  "schema_version": 1,
  "catalog_name": "WasmMachine Demo Catalog v1",
  "generated_at": "$(date -u +%Y-%m-%dT%H:%M:%SZ)",
  "demos": [$ENTRIES
  ]
}
CATALOG

echo ""
echo "=== Catalog ready ==="
echo "  path:  $DEMO_ROOT/catalog.json"
echo "  demos: ${#BUILT[@]} built"
echo ""
for demo in "${BUILT[@]}"; do
    SIZE=$(du -sh "$DEMO_ROOT/$demo" | cut -f1)
    echo "  $demo ($SIZE)"
done
echo ""
cat "$DEMO_ROOT/catalog.json"
