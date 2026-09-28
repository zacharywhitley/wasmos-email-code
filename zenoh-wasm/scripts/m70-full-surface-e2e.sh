#!/usr/bin/env bash
#
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# Milestone 70 — full-surface e2e reproducer.
#
# Runs `examples/m70-full-surface-probe.mjs` against a fresh local
# zenohd on ws/127.0.0.1:$ZENOH_WS_PORT. Prereq: `M70_ZENOHD_BIN`
# points at a built zenohd (default: upstream/zenoh's release build,
# or the env override — matches the m42 pattern).
#
# Exit codes:
#   0 — probe passed
#   1 — probe failed
#   2 — preflight failure
#   3 — zenohd not ready in time

set -Eeuo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

: "${ZENOH_WS_PORT:=7454}"
: "${LOG_DIR:=$(mktemp -d -t m70-full-surface-e2e-XXXXXX)}"
: "${RUST_LOG:=info,zenoh_transport=warn}"

ZENOH_WS_URL="ws://127.0.0.1:${ZENOH_WS_PORT}/"
export ZENOH_WS_URL

PKG_DIR="crates/zenoh-wasm-npm-package"

echo "[m70-e2e] repo root:        $REPO_ROOT"
echo "[m70-e2e] zenoh ws url:     $ZENOH_WS_URL"
echo "[m70-e2e] log dir:          $LOG_DIR"

# ---- (1) preflight ----
echo "[m70-e2e] step 1: preflight"
for tool in node npm; do
    command -v "$tool" >/dev/null 2>&1 || { echo "  MISSING: $tool" >&2; exit 2; }
done
NODE_VER="$(node --version | sed 's/^v//')"
NODE_MAJOR="${NODE_VER%%.*}"
# Node 24+ ships JSPI (WebAssembly.Suspending / WebAssembly.promising)
# on by default in the stable API shape the wasm bundle targets.
# Node 22 has only the older experimental WebAssembly.Function-based
# JSPI, incompatible with the bundle's imports.
[[ "$NODE_MAJOR" -lt 24 ]] && { echo "  Node >= 24 required (JSPI stable API)" >&2; exit 2; }
echo "  ok: node v${NODE_VER}"

# ---- (2) build package ----
echo "[m70-e2e] step 2: build the npm package"
(cd "$PKG_DIR" && npm install --no-audit --no-fund >/dev/null 2>&1 && npm run build) 2>&1 | tail -3
[[ -f "$PKG_DIR/dist/index.js" ]] || { echo "  MISSING: dist/index.js" >&2; exit 2; }
echo "  ok: package built"

# ---- (3) zenohd ----
ZENOHD_BIN="${M70_ZENOHD_BIN:-upstream/zenoh/target/release/zenohd}"
if [[ ! -x "$ZENOHD_BIN" ]]; then
    echo "[m70-e2e] step 3: zenohd not present at $ZENOHD_BIN"
    echo "  set M70_ZENOHD_BIN to override or build via:"
    echo "  cargo build --release --package zenohd --manifest-path upstream/zenoh/Cargo.toml"
    exit 2
fi
echo "[m70-e2e] step 3: zenohd = $ZENOHD_BIN"

ZENOHD_LOG="$LOG_DIR/zenohd.log"
echo "[m70-e2e] step 4: start zenohd (listen ws/127.0.0.1:${ZENOH_WS_PORT})"
RUST_LOG="$RUST_LOG" "$ZENOHD_BIN" \
    --no-multicast-scouting \
    -l "ws/127.0.0.1:${ZENOH_WS_PORT}" \
    > "$ZENOHD_LOG" 2>&1 &
ZENOHD_PID=$!
echo "[m70-e2e]   zenohd pid=$ZENOHD_PID log=$ZENOHD_LOG"

cleanup() {
    local rc=$?
    if [[ -n "${ZENOHD_PID:-}" ]] && kill -0 "$ZENOHD_PID" 2>/dev/null; then
        kill "$ZENOHD_PID" 2>/dev/null || true
        wait "$ZENOHD_PID" 2>/dev/null || true
    fi
    exit "$rc"
}
trap cleanup EXIT INT TERM

# Wait until zenohd's log emits "Zenoh can be reached at: ws/..." then
# yield a short settle so the accept loop is warm.
#
# DO NOT `nc -z` the port — zenoh 1.9.0's ws unicast listener
# self-disables after the first stray TCP connect that doesn't
# complete a WebSocket upgrade handshake. `nc -z` opens a TCP
# connection then closes without upgrading, and zenohd stops
# listening. Painful to debug; confirmed via debug-level upstream
# logs. Log-file grep + sleep is the reliable readiness signal.
for _ in {1..50}; do
    if grep -q "Zenoh can be reached at:" "$ZENOHD_LOG" 2>/dev/null; then
        break
    fi
    sleep 0.2
done
if ! grep -q "Zenoh can be reached at:" "$ZENOHD_LOG" 2>/dev/null; then
    echo "  FAIL: zenohd startup timeout" >&2
    tail -20 "$ZENOHD_LOG" >&2
    exit 3
fi
# Small settle for the accept loop.
sleep 1
echo "[m70-e2e]   zenohd ready"

# ---- (4) run probe ----
echo "[m70-e2e] step 5: run full-surface probe"
PROBE_LOG="$LOG_DIR/probe.log"
# JSPI (JavaScript Promise Integration) is required for the wasm's
# suspend/resume across host calls. Rollout by Node version:
#   * Node 24: under --experimental-wasm-jspi (globals exist only
#     with the flag; without it, WebAssembly.Suspending is undefined).
#   * Node 26+: stable, on by default; the flag was removed and is
#     rejected as "bad option" if passed.
NODE_JSPI_FLAG=""
if [[ "$NODE_MAJOR" -lt 26 ]]; then
    NODE_JSPI_FLAG="--experimental-wasm-jspi"
fi
if node $NODE_JSPI_FLAG "$PKG_DIR/examples/m70-full-surface-probe.mjs" > "$PROBE_LOG" 2>&1; then
    tail -3 "$PROBE_LOG"
    echo "[m70-e2e] PASS"
    exit 0
else
    echo "[m70-e2e] FAIL"
    tail -30 "$PROBE_LOG" >&2
    exit 1
fi
