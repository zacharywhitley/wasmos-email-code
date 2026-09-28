#!/usr/bin/env bash
#
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# Milestone 10-interim — JSPI concurrency guard e2e reproducer.
#
# Verifies the per-Session async mutex added to the TS wrapper prevents
# the silent starvation of concurrent JSPI-suspending calls documented
# in docs/milestone-9-demo-app.md §"friction 3" and
# docs/milestone-8-wrapper-catch-up.md §"retro/3".
#
# Concretely: examples/concurrent-safe.mjs fires session.get() in
# parallel with a for-await subscription drain and a for-await
# queryable drain — the exact shape that pre-M10i wrappers hung on.
# With the mutex serializing raw wasm crossings, all three flows
# complete without deadlock.
#
# Steps:
#   1. Preflight tools (cargo, node, npm).
#   2. Patch canary — reuse the M8/M9 patch-0020 canary; M10-interim
#      is wrapper-only, no upstream changes.
#   3. Build zenohd if missing.
#   4. Build & tsc the npm package.
#   5. Launch zenohd on ws/127.0.0.1:${ZENOH_WS_PORT}.
#   6. Run examples/concurrent-safe.mjs — assert
#      `concurrent-safe roundtrip OK`.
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

: "${ZENOH_WS_PORT:=7455}"
: "${LOG_DIR:=$(mktemp -d -t m10i-concurrent-safe-e2e-XXXXXX)}"
: "${RUST_LOG:=info,zenoh_transport=debug}"

ZENOH_WS_URL="ws://127.0.0.1:${ZENOH_WS_PORT}/"
export ZENOH_WS_URL

PKG_DIR="crates/zenoh-wasm-npm-package"

echo "[m10i-e2e] repo root:        $REPO_ROOT"
echo "[m10i-e2e] package dir:      $PKG_DIR"
echo "[m10i-e2e] zenoh ws url:     $ZENOH_WS_URL"
echo "[m10i-e2e] log dir:          $LOG_DIR"

# ---- (1) preflight ----
echo "[m10i-e2e] step 1: preflight"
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

# ---- (2) patch canary (reuse M8/M9's — M10-interim adds no upstream patches) ----
if ! grep -q "close_wasm_sync" upstream/zenoh/zenoh/src/api/session.rs 2>/dev/null; then
    echo "  patch 0020 not applied (close_wasm_sync canary missing)" >&2
    echo "  apply with: for p in patches/00*.patch; do git -C upstream/zenoh apply \"\$p\"; done" >&2
    exit 3
fi
echo "  ok: patch 0020 canary present (close_wasm_sync)"

# ---- (3) zenohd ----
ZENOHD_BIN="upstream/zenoh/target/release/zenohd"
if [[ ! -x "$ZENOHD_BIN" ]]; then
    echo "[m10i-e2e] step 3: build zenohd (release)"
    cargo build --release --package zenohd \
        --manifest-path upstream/zenoh/Cargo.toml >&2
else
    echo "[m10i-e2e] step 3: zenohd already built, skipping"
fi

# ---- (4) package build ----
echo "[m10i-e2e] step 4: build the npm package"
(cd "$PKG_DIR" && npm install --no-audit --no-fund >/dev/null 2>&1 && npm run build) 2>&1 | tail -3

for f in dist/index.js dist/session.js dist/async-mutex.js runtime/wasm/session.js runtime/host-impl/websocket.js; do
    if [[ ! -f "$PKG_DIR/$f" ]]; then
        echo "  MISSING: $PKG_DIR/$f" >&2
        exit 1
    fi
done
echo "  ok: package built (async-mutex.js present)"

# ---- (5) zenohd launch ----
ZENOHD_LOG="$LOG_DIR/zenohd.log"
echo "[m10i-e2e] step 5: start zenohd (listen ws/127.0.0.1:${ZENOH_WS_PORT})"
RUST_LOG="$RUST_LOG" "$ZENOHD_BIN" \
    --no-multicast-scouting \
    -l "ws/127.0.0.1:${ZENOH_WS_PORT}" \
    > "$ZENOHD_LOG" 2>&1 &
ZENOHD_PID=$!
echo "[m10i-e2e]   zenohd pid=$ZENOHD_PID log=$ZENOHD_LOG"

cleanup() {
    local rc=$?
    if [[ -n "${ZENOHD_PID:-}" ]] && kill -0 "$ZENOHD_PID" 2>/dev/null; then
        echo "[m10i-e2e] stopping zenohd (pid=$ZENOHD_PID)"
        kill "$ZENOHD_PID" 2>/dev/null || true
        wait "$ZENOHD_PID" 2>/dev/null || true
    fi
    echo "[m10i-e2e] logs preserved: $LOG_DIR"
    exit "$rc"
}
trap cleanup EXIT INT TERM

for _ in $(seq 1 100); do
    if grep -q "Zenoh can be reached at" "$ZENOHD_LOG" 2>/dev/null; then break; fi
    sleep 0.1
done
if ! grep -q "Zenoh can be reached at" "$ZENOHD_LOG"; then
    echo "[m10i-e2e] zenohd did not report readiness within 10s"
    tail -30 "$ZENOHD_LOG" || true
    exit 4
fi
echo "[m10i-e2e]   zenohd ready"

# ---- (6) concurrent-safe example ----
EXAMPLE_LOG="$LOG_DIR/concurrent-safe.log"
echo "[m10i-e2e] step 6: run concurrent-safe.mjs"
set +e
ZENOH_WS_URL="$ZENOH_WS_URL" \
    node "$PKG_DIR/examples/concurrent-safe.mjs" 2>&1 | tee "$EXAMPLE_LOG"
EXAMPLE_RC=${PIPESTATUS[0]}
set -e

if [[ $EXAMPLE_RC -ne 0 ]]; then
    echo "  FAIL: concurrent-safe example exited $EXAMPLE_RC"
    exit 1
fi
if ! grep -q "^concurrent-safe roundtrip OK$" "$EXAMPLE_LOG"; then
    echo "  FAIL: concurrent-safe roundtrip line not present"
    exit 1
fi
echo "[m10i-e2e]   concurrent-safe roundtrip OK"

echo
echo "m10i concurrency-guard e2e OK"
echo
echo "  concurrent-safe roundtrip OK"
