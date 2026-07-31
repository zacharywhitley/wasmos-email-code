#!/usr/bin/env bash
#
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# Milestone 11 — cross-session e2e reproducer.
#
# THE test that must eventually prove distributed pub/sub works on
# wasm. Runs TWO Node processes against a shared zenohd:
#
#   * PUB — opens a wasm session, publishes N samples on demo/m11/echo.
#   * SUB — opens a different wasm session, subscribes to demo/m11/**,
#           counts samples received.
#
# **Current status (post-M11 revert):** prints
# `cross-session roundtrip FAIL: 0/25 samples received`. This is the
# EXPECTED outcome — M11 discovered that its Option A design (drive
# TX/RX loops via `ZRuntime::Application.block_on` on wasm) doesn't
# work because `Handle::block_on` on wasm's tokio current_thread
# runtime does NOT drive the scheduler's queued tasks. Only
# `Runtime::block_on` does, and `zenoh-runtime` doesn't expose
# `&Runtime`. See `docs/milestone-11-net-zruntime-fix.md` for the
# full analysis and M12 remediation paths.
#
# M12 should re-run this script after landing whatever fix it picks
# (Path 1: expose `&Runtime` via a small upstream patch; Path 2:
# cfg-split the five spawn sites per M10 Option D). Success flip is
# when the SUB process prints
# `cross-session roundtrip OK: <N>/25 samples received` with N >= 20.
#
# Exit codes:
#   0 — cross-session roundtrip OK
#   1 — a driver reported failure (INCLUDING the currently-expected
#       "cross-session roundtrip FAIL"; the script does NOT treat the
#       expected-failure case specially — it's still a fail, just a
#       DOCUMENTED one)
#   2 — preflight failure
#   3 — patch state incorrect
#   4 — zenohd not ready in time

set -Eeuo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

: "${ZENOH_WS_PORT:=7454}"
: "${LOG_DIR:=$(mktemp -d -t m11-cross-session-e2e-XXXXXX)}"
: "${RUST_LOG:=info,zenoh_transport=info}"
: "${M11_TOTAL:=25}"
: "${M11_TARGET:=20}"
: "${M11_INTERVAL_MS:=200}"
: "${M11_PUB_SETTLE_MS:=500}"
: "${M11_SUB_TIMEOUT_MS:=15000}"

ZENOH_WS_URL="ws://127.0.0.1:${ZENOH_WS_PORT}/"
export ZENOH_WS_URL M11_TOTAL M11_TARGET M11_INTERVAL_MS M11_PUB_SETTLE_MS M11_SUB_TIMEOUT_MS

PKG_DIR="crates/zenoh-wasm-npm-package"

echo "[m11-e2e] repo root:        $REPO_ROOT"
echo "[m11-e2e] package dir:      $PKG_DIR"
echo "[m11-e2e] zenoh ws url:     $ZENOH_WS_URL"
echo "[m11-e2e] samples:          $M11_TOTAL total, target >=$M11_TARGET"
echo "[m11-e2e] pub interval:     ${M11_INTERVAL_MS}ms"
echo "[m11-e2e] sub idle timeout: ${M11_SUB_TIMEOUT_MS}ms"
echo "[m11-e2e] log dir:          $LOG_DIR"

# ---- (1) preflight ----
echo "[m11-e2e] step 1: preflight"
for tool in cargo node npm; do
    command -v "$tool" >/dev/null 2>&1 || { echo "  MISSING: $tool" >&2; exit 2; }
    echo "  ok: $tool"
done

NODE_VER="$(node --version | sed 's/^v//')"
NODE_MAJOR="${NODE_VER%%.*}"
echo "  ok: node v${NODE_VER}"
if [[ "$NODE_MAJOR" -lt 22 ]]; then
    echo "  Node >= 22 required" >&2
    exit 2
fi

# ---- (2) patch canary (patch 0022 canary — M11 needs it) ----
if ! grep -q "wasm_default_handover" upstream/zenoh/commons/zenoh-runtime/src/lib.rs 2>/dev/null; then
    echo "  patch 0022 not applied (wasm_default_handover canary missing)" >&2
    echo "  apply with: for p in patches/00*.patch; do git -C upstream/zenoh apply \"\$p\"; done" >&2
    exit 3
fi
echo "  ok: patch 0022 canary present (wasm_default_handover)"

# ---- (3) zenohd ----
ZENOHD_BIN="upstream/zenoh/target/release/zenohd"
if [[ ! -x "$ZENOHD_BIN" ]]; then
    echo "[m11-e2e] step 3: build zenohd (release)"
    cargo build --release --package zenohd \
        --manifest-path upstream/zenoh/Cargo.toml >&2
else
    echo "[m11-e2e] step 3: zenohd already built, skipping"
fi

# ---- (4) package build ----
echo "[m11-e2e] step 4: build the npm package"
(cd "$PKG_DIR" && npm install --no-audit --no-fund >/dev/null 2>&1 && npm run build) 2>&1 | tail -3

for f in dist/index.js dist/session.js runtime/wasm/session.js runtime/host-impl/websocket.js examples/m11-cross-session-pub.mjs examples/m11-cross-session-sub.mjs; do
    if [[ ! -f "$PKG_DIR/$f" ]]; then
        echo "  MISSING: $PKG_DIR/$f" >&2
        exit 1
    fi
done
echo "  ok: package built + M11 example scripts present"

# ---- (5) zenohd launch ----
ZENOHD_LOG="$LOG_DIR/zenohd.log"
echo "[m11-e2e] step 5: start zenohd (listen ws/127.0.0.1:${ZENOH_WS_PORT})"
RUST_LOG="$RUST_LOG" "$ZENOHD_BIN" \
    --no-multicast-scouting \
    -l "ws/127.0.0.1:${ZENOH_WS_PORT}" \
    > "$ZENOHD_LOG" 2>&1 &
ZENOHD_PID=$!
echo "[m11-e2e]   zenohd pid=$ZENOHD_PID log=$ZENOHD_LOG"

PUB_PID=""
SUB_PID=""
cleanup() {
    local rc=$?
    for name in PUB_PID SUB_PID ZENOHD_PID; do
        pid="${!name:-}"
        if [[ -n "$pid" ]] && kill -0 "$pid" 2>/dev/null; then
            echo "[m11-e2e] stopping $name (pid=$pid)"
            kill "$pid" 2>/dev/null || true
            wait "$pid" 2>/dev/null || true
        fi
    done
    echo "[m11-e2e] logs preserved: $LOG_DIR"
    exit "$rc"
}
trap cleanup EXIT INT TERM

for _ in $(seq 1 100); do
    if grep -q "Zenoh can be reached at" "$ZENOHD_LOG" 2>/dev/null; then break; fi
    sleep 0.1
done
if ! grep -q "Zenoh can be reached at" "$ZENOHD_LOG"; then
    echo "[m11-e2e] zenohd did not report readiness within 10s"
    tail -30 "$ZENOHD_LOG" || true
    exit 4
fi
echo "[m11-e2e]   zenohd ready"

# ---- (6) run subscriber + publisher in parallel ----
SUB_LOG="$LOG_DIR/sub.log"
PUB_LOG="$LOG_DIR/pub.log"
echo "[m11-e2e] step 6a: start subscriber (Node process #1)"
node "$PKG_DIR/examples/m11-cross-session-sub.mjs" > "$SUB_LOG" 2>&1 &
SUB_PID=$!
echo "[m11-e2e]   sub pid=$SUB_PID log=$SUB_LOG"

# Give the subscriber a head-start so its session is fully open before
# the publisher begins puts. The publisher also sleeps M11_PUB_SETTLE_MS
# BEFORE its first put, but starting a bit earlier here reduces the
# chance of dropped early samples.
sleep 1

echo "[m11-e2e] step 6b: start publisher (Node process #2)"
node "$PKG_DIR/examples/m11-cross-session-pub.mjs" > "$PUB_LOG" 2>&1 &
PUB_PID=$!
echo "[m11-e2e]   pub pid=$PUB_PID log=$PUB_LOG"

# Wait for both processes.
set +e
wait "$PUB_PID"
PUB_RC=$?
wait "$SUB_PID"
SUB_RC=$?
set -e
PUB_PID=""
SUB_PID=""

echo
echo "[m11-e2e] --- publisher log ---"
cat "$PUB_LOG"
echo "[m11-e2e] --- subscriber log ---"
cat "$SUB_LOG"
echo

if [[ $PUB_RC -ne 0 ]]; then
    echo "FAIL: publisher exited $PUB_RC"
    exit 1
fi
if [[ $SUB_RC -ne 0 ]]; then
    echo "FAIL: subscriber exited $SUB_RC"
    exit 1
fi
if ! grep -q "^cross-session roundtrip OK:" "$SUB_LOG"; then
    echo "FAIL: expected 'cross-session roundtrip OK:' in subscriber log"
    exit 1
fi
OK_LINE="$(grep "^cross-session roundtrip OK:" "$SUB_LOG" | tail -1)"
echo "[m11-e2e]   ${OK_LINE}"

echo
echo "m11 cross-session e2e OK"
echo
echo "  ${OK_LINE}"
