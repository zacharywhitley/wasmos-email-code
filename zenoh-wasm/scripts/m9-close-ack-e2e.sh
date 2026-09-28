#!/usr/bin/env bash
#
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# Milestone 9 — close-ack e2e reproducer.
#
# Verifies the application-layer close-ack goodbye handshake added to
# the TS wrapper (`session.closeWithAck({ peerKey, timeoutMs })`):
#
#   1. Preflight tools (cargo, node, npm).
#   2. Patch canary — reuse M8's patch-0020 canary since M9 does NOT
#      add any upstream patches (wrapper-only milestone).
#   3. Build zenohd if missing.
#   4. Build & tsc the npm package.
#   5. Launch zenohd on ws/127.0.0.1:${ZENOH_WS_PORT}.
#   6. Run examples/close-ack-example.mjs — assert
#      `close-ack roundtrip OK`.
#   7. Teardown zenohd.
#
# Exit codes:
#   0 — everything passed
#   2 — preflight failure
#   3 — patch state incorrect
#   1 — a driver reported failure
#   4 — zenohd not ready in time

set -Eeuo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

: "${ZENOH_WS_PORT:=7452}"
: "${LOG_DIR:=$(mktemp -d -t m9-close-ack-e2e-XXXXXX)}"
: "${RUST_LOG:=info,zenoh_transport=debug}"

ZENOH_WS_URL="ws://127.0.0.1:${ZENOH_WS_PORT}/"
export ZENOH_WS_URL

PKG_DIR="crates/zenoh-wasm-npm-package"

echo "[m9-e2e] repo root:        $REPO_ROOT"
echo "[m9-e2e] package dir:      $PKG_DIR"
echo "[m9-e2e] zenoh ws url:     $ZENOH_WS_URL"
echo "[m9-e2e] log dir:          $LOG_DIR"

# ---- (1) preflight ----
echo "[m9-e2e] step 1: preflight"
for tool in cargo node npm; do
    command -v "$tool" >/dev/null 2>&1 || { echo "  MISSING: $tool" >&2; exit 2; }
    echo "  ok: $tool"
done

NODE_VER="$(node --version | sed 's/^v//')"
NODE_MAJOR="${NODE_VER%%.*}"
echo "  ok: node v${NODE_VER}"
if [[ "$NODE_MAJOR" -lt 22 ]]; then
    echo "  Node ≥ 22 required" >&2
    exit 2
fi

# ---- (2) patch canary (reuse M8's — M9 adds no upstream patches) ----
if ! grep -q "close_wasm_sync" upstream/zenoh/zenoh/src/api/session.rs 2>/dev/null; then
    echo "  patch 0020 not applied (close_wasm_sync canary missing)" >&2
    echo "  apply with: for p in patches/00*.patch; do git -C upstream/zenoh apply \"\$p\"; done" >&2
    exit 3
fi
echo "  ok: patch 0020 canary present (close_wasm_sync)"

# ---- (3) zenohd ----
ZENOHD_BIN="upstream/zenoh/target/release/zenohd"
if [[ ! -x "$ZENOHD_BIN" ]]; then
    echo "[m9-e2e] step 3: build zenohd (release)"
    cargo build --release --package zenohd \
        --manifest-path upstream/zenoh/Cargo.toml >&2
else
    echo "[m9-e2e] step 3: zenohd already built, skipping"
fi

# ---- (4) package build ----
echo "[m9-e2e] step 4: build the npm package"
(cd "$PKG_DIR" && npm install --no-audit --no-fund >/dev/null 2>&1 && npm run build) 2>&1 | tail -3

for f in dist/index.js dist/session.js runtime/wasm/session.js runtime/host-impl/websocket.js; do
    if [[ ! -f "$PKG_DIR/$f" ]]; then
        echo "  MISSING: $PKG_DIR/$f" >&2
        exit 1
    fi
done
echo "  ok: package built"

# ---- (5) zenohd launch ----
ZENOHD_LOG="$LOG_DIR/zenohd.log"
echo "[m9-e2e] step 5: start zenohd (listen ws/127.0.0.1:${ZENOH_WS_PORT})"
RUST_LOG="$RUST_LOG" "$ZENOHD_BIN" \
    --no-multicast-scouting \
    -l "ws/127.0.0.1:${ZENOH_WS_PORT}" \
    > "$ZENOHD_LOG" 2>&1 &
ZENOHD_PID=$!
echo "[m9-e2e]   zenohd pid=$ZENOHD_PID log=$ZENOHD_LOG"

cleanup() {
    local rc=$?
    if [[ -n "${ZENOHD_PID:-}" ]] && kill -0 "$ZENOHD_PID" 2>/dev/null; then
        echo "[m9-e2e] stopping zenohd (pid=$ZENOHD_PID)"
        kill "$ZENOHD_PID" 2>/dev/null || true
        wait "$ZENOHD_PID" 2>/dev/null || true
    fi
    echo "[m9-e2e] logs preserved: $LOG_DIR"
    exit "$rc"
}
trap cleanup EXIT INT TERM

for _ in $(seq 1 100); do
    if grep -q "Zenoh can be reached at" "$ZENOHD_LOG" 2>/dev/null; then break; fi
    sleep 0.1
done
if ! grep -q "Zenoh can be reached at" "$ZENOHD_LOG"; then
    echo "[m9-e2e] zenohd did not report readiness within 10s"
    tail -30 "$ZENOHD_LOG" || true
    exit 4
fi
echo "[m9-e2e]   zenohd ready"

# ---- (6) close-ack example ----
EXAMPLE_LOG="$LOG_DIR/close-ack.log"
echo "[m9-e2e] step 6: run close-ack-example.mjs"
set +e
ZENOH_WS_URL="$ZENOH_WS_URL" \
    node "$PKG_DIR/examples/close-ack-example.mjs" 2>&1 | tee "$EXAMPLE_LOG"
EXAMPLE_RC=${PIPESTATUS[0]}
set -e

if [[ $EXAMPLE_RC -ne 0 ]]; then
    echo "  FAIL: close-ack example exited $EXAMPLE_RC"
    exit 1
fi
if ! grep -q "^close-ack roundtrip OK$" "$EXAMPLE_LOG"; then
    echo "  FAIL: close-ack roundtrip line not present"
    exit 1
fi
echo "[m9-e2e]   close-ack roundtrip OK"

echo
echo "m9 close-ack e2e OK"
echo
echo "  close-ack roundtrip OK"
