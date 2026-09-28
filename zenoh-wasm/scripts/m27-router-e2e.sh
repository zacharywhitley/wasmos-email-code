#!/usr/bin/env bash
#
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# Milestone 27 — router-mode Session.open + close-semantics e2e.
#
# Verifies patch 0040 (`wasm connect_peers_single_link fast-path`)
# and confirms router-mode close semantics don't leak the router
# HAT's `TreesComputationWorker` background task. Combined smoke:
#
#   (A) `m26-wasm-router-probe.mjs` — Session.open + put + sub +
#       local-echo round-trip in router mode. Pre-M27 this hung at
#       Session.open indefinitely (root-caused to `sleep(ZERO)`
#       inside `peers_connector_retry` never firing under
#       `block_in_place`'s wasm reentry-safe noop-waker spin).
#
#   (B) `m27-router-close-probe.mjs` — same shape as (A) plus an
#       explicit `sess.close()` and a check that Node exits cleanly
#       (no zombie tokio task holding the runtime alive).
#
# Prerequisites (same as m6/m26):
#   * Node.js 22.4+
#   * upstream/zenoh built (`upstream/zenoh/target/release/zenohd`)
#   * npm run build for the wasm session component (regen if patch
#     0040 was added since the last commit)
#
# Exit codes:
#   0 — both probes OK
#   1 — a probe reported failure
#   2 — preflight failure
#   4 — zenohd not ready in time

set -Eeuo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

: "${ZENOH_WS_PORT:=7458}"
: "${LOG_DIR:=$(mktemp -d -t m27-router-e2e-XXXXXX)}"
: "${RUST_LOG:=info,zenoh_transport=debug}"
: "${M27_PROBE_TIMEOUT_S:=30}"

ZENOH_WS_URL="ws://127.0.0.1:${ZENOH_WS_PORT}/"

echo "[m27-e2e] repo root: $REPO_ROOT"
echo "[m27-e2e] log dir:   $LOG_DIR"
echo "[m27-e2e] ws url:    $ZENOH_WS_URL"

# ---- (1) preflight ----
command -v node >/dev/null 2>&1 || {
    echo "[m27-e2e] MISSING: node" >&2
    exit 2
}
ZENOHD="$REPO_ROOT/upstream/zenoh/target/release/zenohd"
if [[ ! -x "$ZENOHD" ]]; then
    echo "[m27-e2e] MISSING: $ZENOHD (build first: cargo build --release --manifest-path upstream/zenoh/Cargo.toml -p zenohd)" >&2
    exit 2
fi
if [[ ! -d "$REPO_ROOT/crates/zenoh-wasm-npm-package/dist" ]]; then
    echo "[m27-e2e] MISSING: crates/zenoh-wasm-npm-package/dist (run: cd crates/zenoh-wasm-npm-package && npm install && npm run build)" >&2
    exit 2
fi

# ---- (2) launch zenohd ----
ZENOHD_LOG="$LOG_DIR/zenohd.log"
echo "[m27-e2e] launching zenohd -> $ZENOHD_LOG"
RUST_LOG="$RUST_LOG" "$ZENOHD" \
    --listen "tcp/127.0.0.1:0" \
    --listen "ws/127.0.0.1:${ZENOH_WS_PORT}" \
    --no-multicast-scouting \
    >"$ZENOHD_LOG" 2>&1 &
ZENOHD_PID=$!
cleanup() {
    if kill -0 "$ZENOHD_PID" 2>/dev/null; then
        echo "[m27-e2e] stopping zenohd (pid=$ZENOHD_PID)"
        kill "$ZENOHD_PID" 2>/dev/null || true
        wait "$ZENOHD_PID" 2>/dev/null || true
    fi
    echo "[m27-e2e] logs preserved: $LOG_DIR"
}
trap cleanup EXIT

# Wait for the ws listener to come up (poll the log; give up after 15s).
DEADLINE=$((SECONDS + 15))
until grep -q "Zenoh can be reached at: ws/" "$ZENOHD_LOG" 2>/dev/null; do
    if [[ $SECONDS -ge $DEADLINE ]]; then
        echo "[m27-e2e] zenohd never came up (see $ZENOHD_LOG)" >&2
        tail -20 "$ZENOHD_LOG" >&2 || true
        exit 4
    fi
    sleep 0.2
done
echo "[m27-e2e] zenohd ready on ws/127.0.0.1:${ZENOH_WS_PORT}"

# ---- (3) probe A: m26-wasm-router-probe (Session.open + local echo) ----
export ZENOH_WS_URL
echo "[m27-e2e] running m26-wasm-router-probe.mjs"
if ! timeout "${M27_PROBE_TIMEOUT_S}" node \
    "$REPO_ROOT/crates/zenoh-wasm-npm-package/examples/m26-wasm-router-probe.mjs" \
    > "$LOG_DIR/m26-probe.log" 2>&1
then
    echo "[m27-e2e] m26-wasm-router-probe FAILED" >&2
    tail -20 "$LOG_DIR/m26-probe.log" >&2
    exit 1
fi
grep -q "m26-wasm-router-probe OK" "$LOG_DIR/m26-probe.log" || {
    echo "[m27-e2e] m26-wasm-router-probe did not report OK" >&2
    tail -20 "$LOG_DIR/m26-probe.log" >&2
    exit 1
}
echo "[m27-e2e]   $(grep 'm26-wasm-router-probe OK' "$LOG_DIR/m26-probe.log")"

# ---- (4) probe B: m27-router-close-probe (explicit close semantics) ----
echo "[m27-e2e] running m27-router-close-probe.mjs"
if ! timeout "${M27_PROBE_TIMEOUT_S}" node \
    "$REPO_ROOT/crates/zenoh-wasm-npm-package/examples/m27-router-close-probe.mjs" \
    > "$LOG_DIR/m27-probe.log" 2>&1
then
    echo "[m27-e2e] m27-router-close-probe FAILED (timed out or non-zero exit)" >&2
    tail -20 "$LOG_DIR/m27-probe.log" >&2
    exit 1
fi
grep -q "m27-router-close-probe OK" "$LOG_DIR/m27-probe.log" || {
    echo "[m27-e2e] m27-router-close-probe did not report OK" >&2
    tail -20 "$LOG_DIR/m27-probe.log" >&2
    exit 1
}
echo "[m27-e2e]   $(grep 'm27-router-close-probe OK' "$LOG_DIR/m27-probe.log")"

echo
echo "m27-router e2e OK"
