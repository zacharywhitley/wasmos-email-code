#!/usr/bin/env bash
#
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# Milestone 19 — wrapper-polish-2 e2e reproducer.
#
# Runs each M19 shipped item as a phase, in order:
#
#   A. Item 5 — adaptiveBackoffMaxMs tuning knob (single-process,
#      opens 3 sessions sequentially).
#   B. Item 4 — strictConcurrency 'consumer' vs 'all' vs off
#      (single-process, opens 3 sessions sequentially).
#   C. Item 2 — putWithAckBackoff composition (two-process pub+sub).
#   D. Items 3+6 — BoundedReplayQueryable + InMemoryReplayStorage
#      (two-process pub+sub).
#
# Same convention as m18-wrapper-polish-e2e.sh — reuses that script's
# preflight + zenohd launch pattern.
#
# Exit codes:
#   0 — all requested phases passed
#   1 — a phase failed
#   2 — preflight failure
#   3 — patch state incorrect
#   4 — zenohd not ready in time

set -Eeuo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

: "${ZENOH_WS_PORT:=7454}"
: "${LOG_DIR:=$(mktemp -d -t m19-wrapper-polish-e2e-XXXXXX)}"
: "${RUST_LOG:=info,zenoh_transport=warn}"

# Phase toggles.
: "${M19_RUN_ADAPTIVE:=1}"
: "${M19_RUN_STRICT:=1}"
: "${M19_RUN_PUT_ACK_BACKOFF:=1}"
: "${M19_RUN_REPLAY_QUERYABLE:=1}"

ZENOH_WS_URL="ws://127.0.0.1:${ZENOH_WS_PORT}/"
export ZENOH_WS_URL

PKG_DIR="crates/zenoh-wasm-npm-package"

echo "[m19-e2e] repo root:          $REPO_ROOT"
echo "[m19-e2e] package dir:        $PKG_DIR"
echo "[m19-e2e] zenoh ws url:       $ZENOH_WS_URL"
echo "[m19-e2e] log dir:            $LOG_DIR"
echo "[m19-e2e] phases: adaptive=$M19_RUN_ADAPTIVE strict=$M19_RUN_STRICT put-ack-backoff=$M19_RUN_PUT_ACK_BACKOFF replay-queryable=$M19_RUN_REPLAY_QUERYABLE"

# ---- (1) preflight ----
echo "[m19-e2e] step 1: preflight"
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
    echo "[m19-e2e] step 3: build zenohd (release)"
    cargo build --release --package zenohd \
        --manifest-path upstream/zenoh/Cargo.toml >&2
else
    echo "[m19-e2e] step 3: zenohd already built"
fi

# ---- (4) package build ----
echo "[m19-e2e] step 4: build the npm package"
(cd "$PKG_DIR" && npm install --no-audit --no-fund >/dev/null 2>&1 && npm run build) 2>&1 | tail -3

for f in dist/index.js dist/session.js dist/replay-queryable.js \
         examples/put-with-ack-backoff-pub.mjs examples/put-with-ack-backoff-sub.mjs \
         examples/replay-queryable-pub.mjs examples/replay-queryable-sub.mjs \
         examples/strict-consumer-example.mjs examples/adaptive-tuning-example.mjs; do
    if [[ ! -f "$PKG_DIR/$f" ]]; then
        echo "  MISSING: $PKG_DIR/$f" >&2
        exit 1
    fi
done
echo "  ok: package built + M19 example scripts present"

# ---- (5) zenohd launch ----
ZENOHD_LOG="$LOG_DIR/zenohd.log"
echo "[m19-e2e] step 5: start zenohd (listen ws/127.0.0.1:${ZENOH_WS_PORT})"
RUST_LOG="$RUST_LOG" "$ZENOHD_BIN" \
    --no-multicast-scouting \
    -l "ws/127.0.0.1:${ZENOH_WS_PORT}" \
    > "$ZENOHD_LOG" 2>&1 &
ZENOHD_PID=$!
echo "[m19-e2e]   zenohd pid=$ZENOHD_PID log=$ZENOHD_LOG"

cleanup() {
    local rc=$?
    if kill -0 "$ZENOHD_PID" 2>/dev/null; then
        echo "[m19-e2e] stopping zenohd pid=$ZENOHD_PID"
        kill "$ZENOHD_PID" 2>/dev/null || true
        wait "$ZENOHD_PID" 2>/dev/null || true
    fi
    echo "[m19-e2e] logs preserved: $LOG_DIR"
    exit "$rc"
}
trap cleanup EXIT INT TERM

for _ in $(seq 1 100); do
    if grep -q "Zenoh can be reached at" "$ZENOHD_LOG" 2>/dev/null; then break; fi
    sleep 0.1
done
if ! grep -q "Zenoh can be reached at" "$ZENOHD_LOG"; then
    echo "[m19-e2e] zenohd did not report readiness within 10s"
    tail -30 "$ZENOHD_LOG" || true
    exit 4
fi
echo "[m19-e2e]   zenohd ready"

# ---- Phase A: adaptive backoff tuning ----
if [[ "$M19_RUN_ADAPTIVE" == "1" ]]; then
    echo
    echo "[m19-e2e] phase A: adaptiveBackoffMaxMs tuning knob"
    A_LOG="$LOG_DIR/adaptive-tuning.log"
    set +e
    node "$PKG_DIR/examples/adaptive-tuning-example.mjs" > "$A_LOG" 2>&1
    A_RC=$?
    set -e
    echo "[m19-e2e]   --- adaptive-tuning log ---"
    tail -30 "$A_LOG"
    if [[ $A_RC -ne 0 ]] || ! grep -q "^adaptive-tuning-example OK:" "$A_LOG"; then
        echo "FAIL: phase A rc=$A_RC (see $A_LOG)"
        exit 1
    fi
    echo "[m19-e2e]   phase A OK"
fi

# ---- Phase B: strict-concurrency modes ----
if [[ "$M19_RUN_STRICT" == "1" ]]; then
    echo
    echo "[m19-e2e] phase B: strictConcurrency modes"
    B_LOG="$LOG_DIR/strict-consumer.log"
    set +e
    node "$PKG_DIR/examples/strict-consumer-example.mjs" > "$B_LOG" 2>&1
    B_RC=$?
    set -e
    echo "[m19-e2e]   --- strict-consumer log ---"
    tail -30 "$B_LOG"
    if [[ $B_RC -ne 0 ]] || ! grep -q "^strict-consumer-example OK:" "$B_LOG"; then
        echo "FAIL: phase B rc=$B_RC (see $B_LOG)"
        exit 1
    fi
    echo "[m19-e2e]   phase B OK"
fi

# ---- Phase C: putWithAckBackoff (two-process) ----
if [[ "$M19_RUN_PUT_ACK_BACKOFF" == "1" ]]; then
    echo
    echo "[m19-e2e] phase C: putWithAckBackoff (two-process)"
    C_PUB_LOG="$LOG_DIR/put-ack-backoff-pub.log"
    C_SUB_LOG="$LOG_DIR/put-ack-backoff-sub.log"

    # Sub first — declares queryable + waits.
    node "$PKG_DIR/examples/put-with-ack-backoff-sub.mjs" > "$C_SUB_LOG" 2>&1 &
    C_SUB_PID=$!
    sleep 1.5

    node "$PKG_DIR/examples/put-with-ack-backoff-pub.mjs" > "$C_PUB_LOG" 2>&1 &
    C_PUB_PID=$!

    set +e
    wait "$C_PUB_PID"; C_PUB_RC=$?
    wait "$C_SUB_PID"; C_SUB_RC=$?
    set -e
    echo "[m19-e2e]   --- put-with-ack-backoff pub log ---"
    tail -30 "$C_PUB_LOG"
    echo "[m19-e2e]   --- put-with-ack-backoff sub log ---"
    tail -20 "$C_SUB_LOG"
    if [[ $C_PUB_RC -ne 0 ]] || ! grep -q "^putWithAckBackoff-pub OK:" "$C_PUB_LOG"; then
        echo "FAIL: phase C pub rc=$C_PUB_RC"
        exit 1
    fi
    if [[ $C_SUB_RC -ne 0 ]] || ! grep -q "^putWithAckBackoff-sub OK:" "$C_SUB_LOG"; then
        echo "FAIL: phase C sub rc=$C_SUB_RC"
        exit 1
    fi
    echo "[m19-e2e]   phase C OK"
fi

# ---- Phase D: BoundedReplayQueryable (two-process) ----
if [[ "$M19_RUN_REPLAY_QUERYABLE" == "1" ]]; then
    echo
    echo "[m19-e2e] phase D: BoundedReplayQueryable (two-process)"
    D_PUB_LOG="$LOG_DIR/replay-queryable-pub.log"
    D_SUB_LOG="$LOG_DIR/replay-queryable-sub.log"

    # Start publisher first — attaches BoundedReplayQueryable, then
    # publishes; keeps session open for replay queries.
    node "$PKG_DIR/examples/replay-queryable-pub.mjs" > "$D_PUB_LOG" 2>&1 &
    D_PUB_PID=$!
    sleep 1.5

    node "$PKG_DIR/examples/replay-queryable-sub.mjs" > "$D_SUB_LOG" 2>&1 &
    D_SUB_PID=$!

    set +e
    wait "$D_SUB_PID"; D_SUB_RC=$?
    wait "$D_PUB_PID"; D_PUB_RC=$?
    set -e
    echo "[m19-e2e]   --- replay-queryable pub log ---"
    tail -30 "$D_PUB_LOG"
    echo "[m19-e2e]   --- replay-queryable sub log ---"
    tail -30 "$D_SUB_LOG"
    if [[ $D_SUB_RC -ne 0 ]] || ! grep -q "^replay-queryable-sub OK:" "$D_SUB_LOG"; then
        echo "FAIL: phase D sub rc=$D_SUB_RC"
        exit 1
    fi
    if [[ $D_PUB_RC -ne 0 ]] || ! grep -q "^replay-queryable-pub OK:" "$D_PUB_LOG"; then
        echo "FAIL: phase D pub rc=$D_PUB_RC"
        exit 1
    fi
    echo "[m19-e2e]   phase D OK"
fi

echo
echo "m19-wrapper-polish-2 e2e OK"
