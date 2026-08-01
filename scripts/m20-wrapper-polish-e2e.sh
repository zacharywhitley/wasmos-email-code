#!/usr/bin/env bash
#
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# Milestone 20 — wrapper-polish-3 e2e reproducer.
#
# Runs each M20 shipped item as a phase, in order:
#
#   A. Items 3+4 — PerKeyInMemoryReplayStorage + ttlMs (pure JS,
#      no zenohd; opens no sessions).
#   B. Item 5   — putWithAckBackoff totalTimeoutMs (needs zenohd).
#   C. Items 6a+6b — onConcurrencyCollision hook +
#      Subscription.currentBackoffMs / Session.subscriptionBackoffStats
#      (needs zenohd).
#   D. Item 1   — SqliteReplayStorage round-trip (pure JS; uses
#      Node's built-in node:sqlite when available, else better-sqlite3
#      if installed; else SKIP with a clean marker).
#   E. Item 2   — IndexedDBReplayStorage round-trip via fake-indexeddb
#      (pure JS; installs fake-indexeddb on demand if missing).
#
# Same convention as m19-wrapper-polish-e2e.sh — reuses that script's
# preflight + zenohd launch pattern.
#
# Exit codes:
#   0 — all requested phases passed (or SKIPped cleanly)
#   1 — a phase failed
#   2 — preflight failure
#   3 — patch state incorrect
#   4 — zenohd not ready in time

set -Eeuo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

: "${ZENOH_WS_PORT:=7455}"
: "${LOG_DIR:=$(mktemp -d -t m20-wrapper-polish-e2e-XXXXXX)}"
: "${RUST_LOG:=info,zenoh_transport=warn}"

# Phase toggles.
: "${M20_RUN_VARIANTS:=1}"
: "${M20_RUN_PUT_ACK_TIMEOUT:=1}"
: "${M20_RUN_OBSERVABILITY:=1}"
: "${M20_RUN_SQLITE:=1}"
: "${M20_RUN_INDEXEDDB:=1}"

ZENOH_WS_URL="ws://127.0.0.1:${ZENOH_WS_PORT}/"
export ZENOH_WS_URL

PKG_DIR="crates/zenoh-wasm-npm-package"

echo "[m20-e2e] repo root:          $REPO_ROOT"
echo "[m20-e2e] package dir:        $PKG_DIR"
echo "[m20-e2e] zenoh ws url:       $ZENOH_WS_URL"
echo "[m20-e2e] log dir:            $LOG_DIR"
echo "[m20-e2e] phases: variants=$M20_RUN_VARIANTS totalTimeout=$M20_RUN_PUT_ACK_TIMEOUT observability=$M20_RUN_OBSERVABILITY sqlite=$M20_RUN_SQLITE indexeddb=$M20_RUN_INDEXEDDB"

# ---- (1) preflight ----
echo "[m20-e2e] step 1: preflight"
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
echo "[m20-e2e] step 3: build the npm package"
(cd "$PKG_DIR" && npm install --no-audit --no-fund >/dev/null 2>&1 && npm run build) 2>&1 | tail -3

for f in dist/index.js dist/session.js dist/replay-queryable.js \
         dist/replay-storage-sqlite.js dist/replay-storage-indexeddb.js \
         examples/replay-storage-variants-example.mjs \
         examples/put-with-ack-total-timeout-example.mjs \
         examples/observability-hooks-example.mjs \
         examples/sqlite-storage-example.mjs \
         examples/indexeddb-storage-example.mjs \
         examples/indexeddb-example.html; do
    if [[ ! -f "$PKG_DIR/$f" ]]; then
        echo "  MISSING: $PKG_DIR/$f" >&2
        exit 1
    fi
done
echo "  ok: package built + M20 example scripts present"

# ---- (4) zenohd (only if needed by any live phase) ----
NEED_ZENOHD=0
if [[ "$M20_RUN_PUT_ACK_TIMEOUT" == "1" || "$M20_RUN_OBSERVABILITY" == "1" ]]; then
    NEED_ZENOHD=1
fi

ZENOHD_PID=""
if [[ "$NEED_ZENOHD" == "1" ]]; then
    ZENOHD_BIN="upstream/zenoh/target/release/zenohd"
    if [[ ! -x "$ZENOHD_BIN" ]]; then
        echo "[m20-e2e] step 4: build zenohd (release)"
        cargo build --release --package zenohd \
            --manifest-path upstream/zenoh/Cargo.toml >&2
    else
        echo "[m20-e2e] step 4: zenohd already built"
    fi
    ZENOHD_LOG="$LOG_DIR/zenohd.log"
    echo "[m20-e2e] step 5: start zenohd (listen ws/127.0.0.1:${ZENOH_WS_PORT})"
    RUST_LOG="$RUST_LOG" "$ZENOHD_BIN" \
        --no-multicast-scouting \
        -l "ws/127.0.0.1:${ZENOH_WS_PORT}" \
        > "$ZENOHD_LOG" 2>&1 &
    ZENOHD_PID=$!
    echo "[m20-e2e]   zenohd pid=$ZENOHD_PID log=$ZENOHD_LOG"
fi

cleanup() {
    local rc=$?
    if [[ -n "$ZENOHD_PID" ]] && kill -0 "$ZENOHD_PID" 2>/dev/null; then
        echo "[m20-e2e] stopping zenohd pid=$ZENOHD_PID"
        kill "$ZENOHD_PID" 2>/dev/null || true
        wait "$ZENOHD_PID" 2>/dev/null || true
    fi
    echo "[m20-e2e] logs preserved: $LOG_DIR"
    exit "$rc"
}
trap cleanup EXIT INT TERM

if [[ "$NEED_ZENOHD" == "1" ]]; then
    for _ in $(seq 1 100); do
        if grep -q "Zenoh can be reached at" "$ZENOHD_LOG" 2>/dev/null; then break; fi
        sleep 0.1
    done
    if ! grep -q "Zenoh can be reached at" "$ZENOHD_LOG"; then
        echo "[m20-e2e] zenohd did not report readiness within 10s"
        tail -30 "$ZENOHD_LOG" || true
        exit 4
    fi
    echo "[m20-e2e]   zenohd ready"
fi

# ---- Phase A: PerKey / TTL variants ----
if [[ "$M20_RUN_VARIANTS" == "1" ]]; then
    echo
    echo "[m20-e2e] phase A: PerKey + TTL variants (pure JS)"
    A_LOG="$LOG_DIR/replay-storage-variants.log"
    set +e
    node "$PKG_DIR/examples/replay-storage-variants-example.mjs" > "$A_LOG" 2>&1
    A_RC=$?
    set -e
    echo "[m20-e2e]   --- variants log ---"
    tail -30 "$A_LOG"
    if [[ $A_RC -ne 0 ]] || ! grep -q "^replay-storage-variants-example OK:" "$A_LOG"; then
        echo "FAIL: phase A rc=$A_RC (see $A_LOG)"
        exit 1
    fi
    echo "[m20-e2e]   phase A OK"
fi

# ---- Phase B: putWithAckBackoff totalTimeoutMs ----
if [[ "$M20_RUN_PUT_ACK_TIMEOUT" == "1" ]]; then
    echo
    echo "[m20-e2e] phase B: putWithAckBackoff totalTimeoutMs"
    B_LOG="$LOG_DIR/put-with-ack-total-timeout.log"
    set +e
    node "$PKG_DIR/examples/put-with-ack-total-timeout-example.mjs" > "$B_LOG" 2>&1
    B_RC=$?
    set -e
    echo "[m20-e2e]   --- total-timeout log ---"
    tail -30 "$B_LOG"
    if [[ $B_RC -ne 0 ]] || ! grep -q "^put-with-ack-total-timeout-example OK:" "$B_LOG"; then
        echo "FAIL: phase B rc=$B_RC (see $B_LOG)"
        exit 1
    fi
    echo "[m20-e2e]   phase B OK"
fi

# ---- Phase C: observability hooks ----
if [[ "$M20_RUN_OBSERVABILITY" == "1" ]]; then
    echo
    echo "[m20-e2e] phase C: observability hooks (onConcurrencyCollision + backoff stats)"
    C_LOG="$LOG_DIR/observability-hooks.log"
    set +e
    node "$PKG_DIR/examples/observability-hooks-example.mjs" > "$C_LOG" 2>&1
    C_RC=$?
    set -e
    echo "[m20-e2e]   --- observability log ---"
    tail -30 "$C_LOG"
    if [[ $C_RC -ne 0 ]] || ! grep -q "^observability-hooks-example OK:" "$C_LOG"; then
        echo "FAIL: phase C rc=$C_RC (see $C_LOG)"
        exit 1
    fi
    echo "[m20-e2e]   phase C OK"
fi

# ---- Phase D: SqliteReplayStorage ----
if [[ "$M20_RUN_SQLITE" == "1" ]]; then
    echo
    echo "[m20-e2e] phase D: SqliteReplayStorage (node:sqlite / better-sqlite3)"
    D_LOG="$LOG_DIR/sqlite-storage.log"
    set +e
    node "$PKG_DIR/examples/sqlite-storage-example.mjs" > "$D_LOG" 2>&1
    D_RC=$?
    set -e
    echo "[m20-e2e]   --- sqlite log ---"
    tail -30 "$D_LOG"
    if [[ $D_RC -ne 0 ]]; then
        echo "FAIL: phase D rc=$D_RC (see $D_LOG)"
        exit 1
    fi
    if grep -q "^sqlite-storage-example SKIP:" "$D_LOG"; then
        echo "[m20-e2e]   phase D SKIPPED (no sqlite backend)"
    elif ! grep -q "^sqlite-storage-example OK:" "$D_LOG"; then
        echo "FAIL: phase D did not print OK marker"
        exit 1
    else
        echo "[m20-e2e]   phase D OK"
    fi
fi

# ---- Phase E: IndexedDBReplayStorage ----
if [[ "$M20_RUN_INDEXEDDB" == "1" ]]; then
    echo
    echo "[m20-e2e] phase E: IndexedDBReplayStorage (fake-indexeddb)"
    # fake-indexeddb is a dev-only helper; install on demand so the e2e
    # can run against a clean checkout without polluting the package's
    # runtime deps.
    if ! (cd "$PKG_DIR" && node -e "require.resolve('fake-indexeddb')" >/dev/null 2>&1); then
        echo "[m20-e2e]   installing fake-indexeddb (dev-only)"
        (cd "$PKG_DIR" && npm install --no-save --no-audit --no-fund fake-indexeddb) 2>&1 | tail -3
    fi
    E_LOG="$LOG_DIR/indexeddb-storage.log"
    set +e
    node "$PKG_DIR/examples/indexeddb-storage-example.mjs" > "$E_LOG" 2>&1
    E_RC=$?
    set -e
    echo "[m20-e2e]   --- indexeddb log ---"
    tail -30 "$E_LOG"
    if [[ $E_RC -ne 0 ]]; then
        echo "FAIL: phase E rc=$E_RC (see $E_LOG)"
        exit 1
    fi
    if grep -q "^indexeddb-storage-example SKIP:" "$E_LOG"; then
        echo "[m20-e2e]   phase E SKIPPED (no IDB)"
    elif ! grep -q "^indexeddb-storage-example OK:" "$E_LOG"; then
        echo "FAIL: phase E did not print OK marker"
        exit 1
    else
        echo "[m20-e2e]   phase E OK"
    fi
fi

echo
echo "m20-wrapper-polish-3 e2e OK"
