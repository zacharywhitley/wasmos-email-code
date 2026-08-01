#!/usr/bin/env bash
#
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# Milestone 18 — wrapper-polish e2e reproducer.
#
# Runs three assertions in sequence:
#
#   1. m17bc high-rate re-run at M17BC_RATE_HZ=100 (the previously
#      bimodal case). Post-M18 the pump-priority + adaptive backoff
#      should sustain throughput vs. the pre-M18 "delivers 0" flake.
#
#   2. backoff-example: verifies the wrapper-side backoff loop can
#      complete N puts against a live zenohd with no failures.
#
#   3. replay-on-reconnect-example: verifies the cooperating-queryable
#      replay recipe backfills all samples after a forced disconnect.
#
# put-with-ack-example runs as a fourth optional check when
# M18_INCLUDE_PUT_ACK=1. Deferred behind an env-gate because it needs
# a cooperating queryable in the same process (a common pattern but
# not the same shape as the other reproducers).
#
# Exit codes (same convention as m11-cross-session-e2e.sh):
#   0 — all requested phases passed
#   1 — a phase failed
#   2 — preflight failure
#   3 — patch state incorrect
#   4 — zenohd not ready in time

set -Eeuo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

: "${ZENOH_WS_PORT:=7454}"
: "${LOG_DIR:=$(mktemp -d -t m18-wrapper-polish-e2e-XXXXXX)}"
: "${RUST_LOG:=info,zenoh_transport=warn}"

# Phase toggles.
: "${M18_RUN_HIGH_RATE:=1}"
: "${M18_RUN_BACKOFF:=1}"
: "${M18_RUN_REPLAY:=1}"
: "${M18_INCLUDE_PUT_ACK:=0}"

# High-rate phase — item 1's regression test. 100Hz publish, 5s
# window. Reasonable regression: at least 50 samples received.
: "${M18_HIGH_RATE_HZ:=100}"
: "${M18_HIGH_DURATION_MS:=5000}"
: "${M18_HIGH_TARGET:=50}"
: "${M18_HIGH_MIN_MAX_BATCH:=5}"
: "${M18_HIGH_MIN_RATE:=15}"

ZENOH_WS_URL="ws://127.0.0.1:${ZENOH_WS_PORT}/"
export ZENOH_WS_URL

PKG_DIR="crates/zenoh-wasm-npm-package"

echo "[m18-e2e] repo root:          $REPO_ROOT"
echo "[m18-e2e] package dir:        $PKG_DIR"
echo "[m18-e2e] zenoh ws url:       $ZENOH_WS_URL"
echo "[m18-e2e] log dir:            $LOG_DIR"
echo "[m18-e2e] phase toggles:      high-rate=$M18_RUN_HIGH_RATE backoff=$M18_RUN_BACKOFF replay=$M18_RUN_REPLAY put-ack=$M18_INCLUDE_PUT_ACK"

# ---- (1) preflight ----
echo "[m18-e2e] step 1: preflight"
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

# ---- (2) patch canary ----
if ! grep -q "wasm_default_handover" upstream/zenoh/commons/zenoh-runtime/src/lib.rs 2>/dev/null; then
    echo "  patch 0022 not applied (wasm_default_handover canary missing)" >&2
    exit 3
fi
echo "  ok: patch 0022 canary present"

# ---- (3) zenohd ----
ZENOHD_BIN="upstream/zenoh/target/release/zenohd"
if [[ ! -x "$ZENOHD_BIN" ]]; then
    echo "[m18-e2e] step 3: build zenohd (release)"
    cargo build --release --package zenohd \
        --manifest-path upstream/zenoh/Cargo.toml >&2
else
    echo "[m18-e2e] step 3: zenohd already built"
fi

# ---- (4) package build ----
echo "[m18-e2e] step 4: build the npm package"
(cd "$PKG_DIR" && npm install --no-audit --no-fund >/dev/null 2>&1 && npm run build) 2>&1 | tail -3

for f in dist/index.js dist/session.js \
         examples/backoff-example.mjs \
         examples/replay-on-reconnect-pub.mjs examples/replay-on-reconnect-sub.mjs \
         examples/put-with-ack-pub.mjs examples/put-with-ack-sub.mjs; do
    if [[ ! -f "$PKG_DIR/$f" ]]; then
        echo "  MISSING: $PKG_DIR/$f" >&2
        exit 1
    fi
done
echo "  ok: package built + M18 example scripts present"

# ---- (5) zenohd launch ----
ZENOHD_LOG="$LOG_DIR/zenohd.log"
echo "[m18-e2e] step 5: start zenohd (listen ws/127.0.0.1:${ZENOH_WS_PORT})"
RUST_LOG="$RUST_LOG" "$ZENOHD_BIN" \
    --no-multicast-scouting \
    -l "ws/127.0.0.1:${ZENOH_WS_PORT}" \
    > "$ZENOHD_LOG" 2>&1 &
ZENOHD_PID=$!
echo "[m18-e2e]   zenohd pid=$ZENOHD_PID log=$ZENOHD_LOG"

cleanup() {
    local rc=$?
    if kill -0 "$ZENOHD_PID" 2>/dev/null; then
        echo "[m18-e2e] stopping zenohd pid=$ZENOHD_PID"
        kill "$ZENOHD_PID" 2>/dev/null || true
        wait "$ZENOHD_PID" 2>/dev/null || true
    fi
    echo "[m18-e2e] logs preserved: $LOG_DIR"
    exit "$rc"
}
trap cleanup EXIT INT TERM

for _ in $(seq 1 100); do
    if grep -q "Zenoh can be reached at" "$ZENOHD_LOG" 2>/dev/null; then break; fi
    sleep 0.1
done
if ! grep -q "Zenoh can be reached at" "$ZENOHD_LOG"; then
    echo "[m18-e2e] zenohd did not report readiness within 10s"
    tail -30 "$ZENOHD_LOG" || true
    exit 4
fi
echo "[m18-e2e]   zenohd ready"

# ---- Phase A: high-rate regression (item 1) ----
if [[ "$M18_RUN_HIGH_RATE" == "1" ]]; then
    echo
    echo "[m18-e2e] phase A: high-rate throughput regression"
    echo "[m18-e2e]   RATE=$M18_HIGH_RATE_HZ DURATION=${M18_HIGH_DURATION_MS}ms TARGET=$M18_HIGH_TARGET"
    A_SUB_LOG="$LOG_DIR/high-rate-sub.log"
    A_PUB_LOG="$LOG_DIR/high-rate-pub.log"

    # M17BC_ overrides so the shipped m17bc examples exercise our
    # 100Hz workload against the M18-patched wrapper.
    M17BC_RATE_HZ=$M18_HIGH_RATE_HZ \
    M17BC_DURATION_MS=$M18_HIGH_DURATION_MS \
    M17BC_TARGET=$M18_HIGH_TARGET \
    M17BC_MIN_RATE=$M18_HIGH_MIN_RATE \
    M17BC_MIN_MAX_BATCH=$M18_HIGH_MIN_MAX_BATCH \
    M17BC_SUB_HARD_LIMIT_MS=20000 \
    M17BC_SUB_TIMEOUT_MS=6000 \
        node "$PKG_DIR/examples/m17bc-batch-sub.mjs" > "$A_SUB_LOG" 2>&1 &
    A_SUB_PID=$!

    sleep 1.5

    M17BC_RATE_HZ=$M18_HIGH_RATE_HZ \
    M17BC_DURATION_MS=$M18_HIGH_DURATION_MS \
        node "$PKG_DIR/examples/m17bc-batch-pub.mjs" > "$A_PUB_LOG" 2>&1 &
    A_PUB_PID=$!

    set +e
    wait "$A_PUB_PID"; A_PUB_RC=$?
    wait "$A_SUB_PID"; A_SUB_RC=$?
    set -e

    echo "[m18-e2e]   --- high-rate sub log ---"
    tail -20 "$A_SUB_LOG"
    echo "[m18-e2e]   --- high-rate pub log ---"
    tail -10 "$A_PUB_LOG"
    if [[ $A_SUB_RC -ne 0 ]] || ! grep -q "^m17bc-batch-sub OK:" "$A_SUB_LOG"; then
        echo "FAIL: phase A sub rc=$A_SUB_RC (see $A_SUB_LOG)"
        exit 1
    fi
    if [[ $A_PUB_RC -ne 0 ]] || ! grep -q "^m17bc-batch-pub OK:" "$A_PUB_LOG"; then
        echo "FAIL: phase A pub rc=$A_PUB_RC (see $A_PUB_LOG)"
        exit 1
    fi
    echo "[m18-e2e]   phase A OK"
fi

# ---- Phase B: putBackoff (item 4) ----
if [[ "$M18_RUN_BACKOFF" == "1" ]]; then
    echo
    echo "[m18-e2e] phase B: putBackoff sanity"
    B_LOG="$LOG_DIR/backoff.log"
    set +e
    node "$PKG_DIR/examples/backoff-example.mjs" > "$B_LOG" 2>&1
    B_RC=$?
    set -e
    echo "[m18-e2e]   --- backoff log ---"
    tail -30 "$B_LOG"
    if [[ $B_RC -ne 0 ]] || ! grep -q "^backoff-example OK:" "$B_LOG"; then
        echo "FAIL: phase B rc=$B_RC (see $B_LOG)"
        exit 1
    fi
    echo "[m18-e2e]   phase B OK"
fi

# ---- Phase C: replay-on-reconnect (item 7) ----
if [[ "$M18_RUN_REPLAY" == "1" ]]; then
    echo
    echo "[m18-e2e] phase C: replay-on-reconnect (two-process)"
    C_PUB_LOG="$LOG_DIR/replay-pub.log"
    C_SUB_LOG="$LOG_DIR/replay-sub.log"

    # Start publisher first — declares the cooperating queryable and
    # sits ready to answer replay queries.
    node "$PKG_DIR/examples/replay-on-reconnect-pub.mjs" > "$C_PUB_LOG" 2>&1 &
    C_PUB_PID=$!
    sleep 1.5

    # Start subscriber — triggers a synthetic reconnect mid-run.
    node "$PKG_DIR/examples/replay-on-reconnect-sub.mjs" > "$C_SUB_LOG" 2>&1 &
    C_SUB_PID=$!

    set +e
    wait "$C_SUB_PID"; C_SUB_RC=$?
    wait "$C_PUB_PID"; C_PUB_RC=$?
    set -e
    echo "[m18-e2e]   --- replay pub log ---"
    tail -20 "$C_PUB_LOG"
    echo "[m18-e2e]   --- replay sub log ---"
    tail -30 "$C_SUB_LOG"
    if [[ $C_SUB_RC -ne 0 ]] || ! grep -q "^replay-on-reconnect-sub OK:" "$C_SUB_LOG"; then
        echo "FAIL: phase C sub rc=$C_SUB_RC"
        exit 1
    fi
    if [[ $C_PUB_RC -ne 0 ]] || ! grep -q "^replay-on-reconnect-pub OK:" "$C_PUB_LOG"; then
        echo "FAIL: phase C pub rc=$C_PUB_RC"
        exit 1
    fi
    echo "[m18-e2e]   phase C OK"
fi

# ---- Phase D: put-with-ack (item 3, optional, two-process) ----
if [[ "$M18_INCLUDE_PUT_ACK" == "1" ]]; then
    echo
    echo "[m18-e2e] phase D: put-with-ack (two-process, optional)"
    D_PUB_LOG="$LOG_DIR/put-ack-pub.log"
    D_SUB_LOG="$LOG_DIR/put-ack-sub.log"

    # Sub first — declares the cooperating queryable.
    node "$PKG_DIR/examples/put-with-ack-sub.mjs" > "$D_SUB_LOG" 2>&1 &
    D_SUB_PID=$!
    sleep 1.5

    node "$PKG_DIR/examples/put-with-ack-pub.mjs" > "$D_PUB_LOG" 2>&1 &
    D_PUB_PID=$!

    set +e
    wait "$D_PUB_PID"; D_PUB_RC=$?
    wait "$D_SUB_PID"; D_SUB_RC=$?
    set -e
    echo "[m18-e2e]   --- put-with-ack pub log ---"
    tail -20 "$D_PUB_LOG"
    echo "[m18-e2e]   --- put-with-ack sub log ---"
    tail -20 "$D_SUB_LOG"
    if [[ $D_PUB_RC -ne 0 ]] || ! grep -q "^put-with-ack-pub OK:" "$D_PUB_LOG"; then
        echo "FAIL: phase D pub rc=$D_PUB_RC"
        exit 1
    fi
    if [[ $D_SUB_RC -ne 0 ]] || ! grep -q "^put-with-ack-sub OK:" "$D_SUB_LOG"; then
        echo "FAIL: phase D sub rc=$D_SUB_RC"
        exit 1
    fi
    echo "[m18-e2e]   phase D OK"
fi

echo
echo "m18-wrapper-polish e2e OK"
