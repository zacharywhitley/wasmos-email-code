#!/usr/bin/env bash
#
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# Milestone 42-node-integration-test — e2e reproducer for the
# `Session.dropNoticeGateStats()` end-to-end wasm → WIT → JS
# wrapper chain.
#
# Mirrors the m33-dropnotice-e2e.sh shape:
#
#   1. Preflight (node / npm / zenohd binary present).
#   2. Build the npm package (or verify a fresh build is present).
#   3. Start a local zenohd on ws/127.0.0.1:<port>.
#   4. Run examples/m42-drop-notice-gate-stats-probe.mjs against it.
#   5. Assert exit code 0 AND the OK success-line.
#   6. Cleanup zenohd.
#
# See docs/milestone-42-node-integration-test.md for the milestone
# design and docs/milestone-38-gate-audit-wit.md +
# docs/milestone-39-gate-outcome-widen.md +
# docs/milestone-40-cadence-stats-surface.md for the WIT surface
# story being exercised.
#
# Exit codes:
#   0 — probe passed
#   1 — probe failed
#   2 — preflight failure
#   4 — zenohd not ready in time

set -Eeuo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

: "${ZENOH_WS_PORT:=7456}"
: "${LOG_DIR:=$(mktemp -d -t m42-dropnotice-gate-stats-e2e-XXXXXX)}"
: "${RUST_LOG:=info,zenoh_transport=warn}"

ZENOH_WS_URL="ws://127.0.0.1:${ZENOH_WS_PORT}/"
export ZENOH_WS_URL

PKG_DIR="crates/zenoh-wasm-npm-package"
PROBE_REL="examples/m42-drop-notice-gate-stats-probe.mjs"

echo "[m42-e2e] repo root:      $REPO_ROOT"
echo "[m42-e2e] package dir:    $PKG_DIR"
echo "[m42-e2e] zenoh ws url:   $ZENOH_WS_URL"
echo "[m42-e2e] log dir:        $LOG_DIR"

# ---- (1) preflight ----
echo "[m42-e2e] step 1: preflight"
for tool in node npm; do
    command -v "$tool" >/dev/null 2>&1 || { echo "  MISSING: $tool" >&2; exit 2; }
    echo "  ok: $tool"
done
NODE_VER="$(node --version | sed 's/^v//')"
NODE_MAJOR="${NODE_VER%%.*}"
echo "  ok: node v${NODE_VER}"
if [[ "$NODE_MAJOR" -lt 22 ]]; then
    echo "  Node >= 22 required (for global WebSocket + stable JSPI)" >&2
    exit 2
fi

# ---- (2) build package ----
echo "[m42-e2e] step 2: build the npm package"
(cd "$PKG_DIR" && npm install --no-audit --no-fund >/dev/null 2>&1 && npm run build) 2>&1 | tail -3

for f in dist/index.js dist/session.js "$PROBE_REL"; do
    if [[ ! -f "$PKG_DIR/$f" ]]; then
        echo "  MISSING: $PKG_DIR/$f" >&2
        exit 1
    fi
done
echo "  ok: package built + M42 probe present"

# ---- (3) zenohd ----
ZENOHD_BIN="${M42_ZENOHD_BIN:-upstream/zenoh/target/release/zenohd}"
if [[ ! -x "$ZENOHD_BIN" ]]; then
    echo "[m42-e2e] step 3: build zenohd (release)"
    cargo build --release --package zenohd \
        --manifest-path upstream/zenoh/Cargo.toml >&2
else
    echo "[m42-e2e] step 3: zenohd already built ($ZENOHD_BIN)"
fi

ZENOHD_LOG="$LOG_DIR/zenohd.log"
echo "[m42-e2e] step 4: start zenohd (listen ws/127.0.0.1:${ZENOH_WS_PORT})"
RUST_LOG="$RUST_LOG" "$ZENOHD_BIN" \
    --no-multicast-scouting \
    -l "ws/127.0.0.1:${ZENOH_WS_PORT}" \
    > "$ZENOHD_LOG" 2>&1 &
ZENOHD_PID=$!
echo "[m42-e2e]   zenohd pid=$ZENOHD_PID log=$ZENOHD_LOG"

cleanup() {
    local rc=$?
    if [[ -n "${ZENOHD_PID:-}" ]] && kill -0 "$ZENOHD_PID" 2>/dev/null; then
        echo "[m42-e2e] stopping zenohd pid=$ZENOHD_PID"
        kill "$ZENOHD_PID" 2>/dev/null || true
        wait "$ZENOHD_PID" 2>/dev/null || true
    fi
    echo "[m42-e2e] logs preserved: $LOG_DIR"
    exit "$rc"
}
trap cleanup EXIT INT TERM

for _ in $(seq 1 100); do
    if grep -q "Zenoh can be reached at" "$ZENOHD_LOG" 2>/dev/null; then break; fi
    sleep 0.1
done
if ! grep -q "Zenoh can be reached at" "$ZENOHD_LOG"; then
    echo "[m42-e2e] zenohd did not report readiness within 10s"
    tail -30 "$ZENOHD_LOG" || true
    exit 4
fi
echo "[m42-e2e]   zenohd ready"

# ---- (5) probe ----
echo
echo "[m42-e2e] step 5: m42-drop-notice-gate-stats-probe against live zenohd"
PROBE_LOG="$LOG_DIR/probe.log"
set +e
node "$PKG_DIR/$PROBE_REL" > "$PROBE_LOG" 2>&1
PROBE_RC=$?
set -e
echo "[m42-e2e]   --- probe log ---"
tail -40 "$PROBE_LOG"
if [[ $PROBE_RC -ne 0 ]] || ! grep -q "m42-drop-notice-gate-stats-probe OK:" "$PROBE_LOG"; then
    echo "FAIL: probe rc=$PROBE_RC (see $PROBE_LOG)"
    exit 1
fi

echo
echo "m42-drop-notice-gate-stats e2e OK"
