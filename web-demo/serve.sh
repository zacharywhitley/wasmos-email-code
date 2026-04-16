#!/usr/bin/env bash
# Serve the web demo + demo bundle for local testing.
#
# Usage:
#   scripts/demo-build.sh test-payload   # build demo first
#   web-demo/serve.sh                     # serve it
#
# Opens http://localhost:8080 with the demo UI.

set -euo pipefail

REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"

# Check if a demo bundle exists
DEMO_DIR="$REPO_ROOT/demo"
if [ ! -d "$DEMO_DIR" ]; then
    echo "No demo directory found. Run scripts/demo-build.sh first." >&2
    exit 1
fi

# Copy web-demo files into the demo directory so they can find
# the manifest via relative paths.
for demo in "$DEMO_DIR"/*/; do
    if [ -f "$demo/demo-manifest.json" ]; then
        cp "$REPO_ROOT/web-demo/index.html" "$demo/"
        cp "$REPO_ROOT/web-demo/demo.js" "$demo/"
    fi
done

echo "Serving from $DEMO_DIR on http://localhost:8080"
echo "Open a demo: http://localhost:8080/test-payload/"
echo ""

cd "$DEMO_DIR"
python3 -m http.server 8080
