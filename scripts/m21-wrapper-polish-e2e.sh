#!/usr/bin/env bash
#
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# Milestone 21 — wrapper-polish (post-M20) e2e reproducer.
#
# Runs each M21 shipped item as a phase:
#
#   A. Group A items 3+4+6 — PerKeyInMemoryReplayStorage + TTL
#      eviction on InMemoryReplayStorage + PerKeyInMemoryReplayStorage.
#      Pure JS; no zenohd required (fake clock).
#   B. Group B + item 5 + item 6 — observability surface against a
#      live session: onConcurrencyCollision, Subscription.
#      currentBackoffMs, Session.subscriptionBackoffStats,
#      Session.resetPutStats + PutStats.{dropsBySubscriber,
#      dropsByReason}. Needs zenohd.
#
# Exit codes (same convention as m20-wrapper-polish-e2e.sh):
#   0 — all requested phases passed
#   1 — a phase failed
#   2 — preflight failure
#   3 — patch state incorrect
#   4 — zenohd not ready in time

set -Eeuo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

: "${ZENOH_WS_PORT:=7454}"
: "${LOG_DIR:=$(mktemp -d -t m21-wrapper-polish-e2e-XXXXXX)}"
: "${RUST_LOG:=info,zenoh_transport=warn}"

# Phase toggles.
: "${M21_RUN_PERKEY_TTL:=1}"
: "${M21_RUN_OBSERVABILITY:=1}"

ZENOH_WS_URL="ws://127.0.0.1:${ZENOH_WS_PORT}/"
export ZENOH_WS_URL

PKG_DIR="crates/zenoh-wasm-npm-package"

echo "[m21-e2e] repo root:          $REPO_ROOT"
echo "[m21-e2e] package dir:        $PKG_DIR"
echo "[m21-e2e] zenoh ws url:       $ZENOH_WS_URL"
echo "[m21-e2e] log dir:            $LOG_DIR"
echo "[m21-e2e] phases: perkey-ttl=$M21_RUN_PERKEY_TTL observability=$M21_RUN_OBSERVABILITY"

# ---- (1) preflight ----
echo "[m21-e2e] step 1: preflight"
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

# ---- (3) build package ----
echo "[m21-e2e] step 3: build the npm package"
(cd "$PKG_DIR" && npm install --no-audit --no-fund >/dev/null 2>&1 && npm run build) 2>&1 | tail -3

for f in dist/index.js dist/session.js dist/subscription.js dist/replay-queryable.js \
         examples/perkey-ttl-example.mjs \
         examples/observability-example.mjs; do
    if [[ ! -f "$PKG_DIR/$f" ]]; then
        echo "  MISSING: $PKG_DIR/$f" >&2
        exit 1
    fi
done
echo "  ok: package built + M21 example scripts present"

# ---- (4) zenohd (only if needed) ----
NEED_ZENOHD=0
if [[ "$M21_RUN_OBSERVABILITY" == "1" ]]; then
    NEED_ZENOHD=1
fi

ZENOHD_PID=""
if [[ "$NEED_ZENOHD" == "1" ]]; then
    ZENOHD_BIN="upstream/zenoh/target/release/zenohd"
    if [[ ! -x "$ZENOHD_BIN" ]]; then
        echo "[m21-e2e] step 4: build zenohd (release)"
        cargo build --release --package zenohd \
            --manifest-path upstream/zenoh/Cargo.toml >&2
    else
        echo "[m21-e2e] step 4: zenohd already built"
    fi
    ZENOHD_LOG="$LOG_DIR/zenohd.log"
    echo "[m21-e2e] step 5: start zenohd (listen ws/127.0.0.1:${ZENOH_WS_PORT})"
    RUST_LOG="$RUST_LOG" "$ZENOHD_BIN" \
        --no-multicast-scouting \
        -l "ws/127.0.0.1:${ZENOH_WS_PORT}" \
        > "$ZENOHD_LOG" 2>&1 &
    ZENOHD_PID=$!
    echo "[m21-e2e]   zenohd pid=$ZENOHD_PID log=$ZENOHD_LOG"
fi

cleanup() {
    local rc=$?
    if [[ -n "$ZENOHD_PID" ]] && kill -0 "$ZENOHD_PID" 2>/dev/null; then
        echo "[m21-e2e] stopping zenohd pid=$ZENOHD_PID"
        kill "$ZENOHD_PID" 2>/dev/null || true
        wait "$ZENOHD_PID" 2>/dev/null || true
    fi
    echo "[m21-e2e] logs preserved: $LOG_DIR"
    exit "$rc"
}
trap cleanup EXIT INT TERM

if [[ "$NEED_ZENOHD" == "1" ]]; then
    for _ in $(seq 1 100); do
        if grep -q "Zenoh can be reached at" "$ZENOHD_LOG" 2>/dev/null; then break; fi
        sleep 0.1
    done
    if ! grep -q "Zenoh can be reached at" "$ZENOHD_LOG"; then
        echo "[m21-e2e] zenohd did not report readiness within 10s"
        tail -30 "$ZENOHD_LOG" || true
        exit 4
    fi
    echo "[m21-e2e]   zenohd ready"
fi

# ---- Phase A: PerKey + TTL variants ----
if [[ "$M21_RUN_PERKEY_TTL" == "1" ]]; then
    echo
    echo "[m21-e2e] phase A: PerKey + TTL variants (pure JS)"
    A_LOG="$LOG_DIR/perkey-ttl.log"
    set +e
    node "$PKG_DIR/examples/perkey-ttl-example.mjs" > "$A_LOG" 2>&1
    A_RC=$?
    set -e
    echo "[m21-e2e]   --- perkey-ttl log ---"
    tail -20 "$A_LOG"
    if [[ $A_RC -ne 0 ]] || ! grep -q "perkey-ttl-example OK:" "$A_LOG"; then
        echo "FAIL: phase A rc=$A_RC (see $A_LOG)"
        exit 1
    fi
    echo "[m21-e2e]   phase A OK"
fi

# ---- Phase B: observability surface ----
if [[ "$M21_RUN_OBSERVABILITY" == "1" ]]; then
    echo
    echo "[m21-e2e] phase B: observability surface (onCollision + backoff + resetPutStats)"
    B_LOG="$LOG_DIR/observability.log"
    set +e
    node "$PKG_DIR/examples/observability-example.mjs" > "$B_LOG" 2>&1
    B_RC=$?
    set -e
    echo "[m21-e2e]   --- observability log ---"
    tail -30 "$B_LOG"
    if [[ $B_RC -ne 0 ]] || ! grep -q "observability-example OK:" "$B_LOG"; then
        echo "FAIL: phase B rc=$B_RC (see $B_LOG)"
        exit 1
    fi
    echo "[m21-e2e]   phase B OK"
fi

echo
echo "m21-wrapper-polish e2e OK"
