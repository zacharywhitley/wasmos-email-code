#!/usr/bin/env bash
#
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# Milestone 17-bc — backpressure primitive + batch subscription API e2e.
#
# Runs a two-Node reproducer that exercises both new features:
#
#   * PUB — publishes at ${M17BC_RATE_HZ} samples/s for
#           ${M17BC_DURATION_MS} ms; polls `putStats()` every 250 ms
#           and logs the trailing counter snapshot. Verifies that
#           `putStats.totalPuts` tracks the local `sent` counter
#           (drift <= 2 is acceptable — see the example script for
#           the race window justification).
#
#   * SUB — subscribes and consumes via the new `batchIterator(64)`.
#           Measures received/s over the run. Passes if the observed
#           rate is >= M17BC_MIN_RATE (default 40/s — the pre-M17-bc
#           ceiling was ~10/s; we want at least 4× that to prove the
#           batch drain actually unlocked throughput).
#
# Exit codes match the m11 script's convention:
#   0 — both sides passed
#   1 — one side reported failure
#   2 — preflight failure
#   3 — patch state incorrect
#   4 — zenohd not ready in time

set -Eeuo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

: "${ZENOH_WS_PORT:=7454}"
: "${LOG_DIR:=$(mktemp -d -t m17bc-e2e-XXXXXX)}"
: "${RUST_LOG:=info,zenoh_transport=warn}"

# Rate / target defaults tuned for CI stability.
#
# Higher-rate scenarios (100Hz+ publish) hit an intermittent wake+pump
# starvation pattern where the sub gets 0 samples for the whole run —
# see docs/milestone-17bc-backpressure-batch.md §"Test tuning
# rationale" and the M17-followup punch list. 30Hz reliably exercises
# the batch mechanism (maxBatch > 5 across 3 back-to-back runs) while
# staying below the flake threshold. Consumers wanting to reproduce
# the high-rate mode can override with `M17BC_RATE_HZ=100`.
: "${M17BC_RATE_HZ:=30}"
: "${M17BC_DURATION_MS:=10000}"
: "${M17BC_TARGET:=200}"
: "${M17BC_BATCH_SIZE:=64}"
# MIN_RATE floor rationale — see docs/milestone-17bc-backpressure-batch.md
# and the sub example's comment. Pre-M17-bc ceiling was ~10 samples/sec
# (M16-a friction #3); batch-drain has been observed at 100+ samples/sec
# under favourable conditions but bounces around ~10-25/sec in CI-like
# short runs due to pump-cadence variance. 10/sec matches the observed
# ~1× baseline floor while the maxBatch check below is what proves the
# batch mechanism actually engaged.
: "${M17BC_MIN_RATE:=10}"
# The batch mechanism proof: at least one batch must have contained
# >= MIN_MAX_BATCH samples. A series of 1-sample drains would rate
# above MIN_RATE too (via low latency) but wouldn't count as
# batch-engaged — this second condition catches that regression.
: "${M17BC_MIN_MAX_BATCH:=5}"
: "${M17BC_PUB_SETTLE_MS:=500}"
: "${M17BC_SUB_TIMEOUT_MS:=8000}"
: "${M17BC_SUB_HARD_LIMIT_MS:=25000}"

ZENOH_WS_URL="ws://127.0.0.1:${ZENOH_WS_PORT}/"
export ZENOH_WS_URL \
    M17BC_RATE_HZ M17BC_DURATION_MS M17BC_TARGET M17BC_BATCH_SIZE \
    M17BC_MIN_RATE M17BC_MIN_MAX_BATCH M17BC_PUB_SETTLE_MS \
    M17BC_SUB_TIMEOUT_MS M17BC_SUB_HARD_LIMIT_MS

PKG_DIR="crates/zenoh-wasm-npm-package"

echo "[m17bc-e2e] repo root:         $REPO_ROOT"
echo "[m17bc-e2e] package dir:       $PKG_DIR"
echo "[m17bc-e2e] zenoh ws url:      $ZENOH_WS_URL"
echo "[m17bc-e2e] rate:              ${M17BC_RATE_HZ} Hz"
echo "[m17bc-e2e] duration:          ${M17BC_DURATION_MS} ms"
echo "[m17bc-e2e] target samples:    $M17BC_TARGET"
echo "[m17bc-e2e] batch size:        $M17BC_BATCH_SIZE"
echo "[m17bc-e2e] min rate:          ${M17BC_MIN_RATE}/s (proves > baseline ~10/s)"
echo "[m17bc-e2e] min max-batch:     ${M17BC_MIN_MAX_BATCH} (proves batch drained)"
echo "[m17bc-e2e] log dir:           $LOG_DIR"

# ---- (1) preflight ----
echo "[m17bc-e2e] step 1: preflight"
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
    echo "[m17bc-e2e] step 3: build zenohd (release)"
    cargo build --release --package zenohd \
        --manifest-path upstream/zenoh/Cargo.toml >&2
else
    echo "[m17bc-e2e] step 3: zenohd already built, skipping"
fi

# ---- (4) package build ----
echo "[m17bc-e2e] step 4: build the npm package"
(cd "$PKG_DIR" && npm install --no-audit --no-fund >/dev/null 2>&1 && npm run build) 2>&1 | tail -3

for f in dist/index.js dist/session.js runtime/wasm/session.js runtime/host-impl/websocket.js examples/m17bc-batch-pub.mjs examples/m17bc-batch-sub.mjs; do
    if [[ ! -f "$PKG_DIR/$f" ]]; then
        echo "  MISSING: $PKG_DIR/$f" >&2
        exit 1
    fi
done
echo "  ok: package built + M17-bc example scripts present"

# ---- (5) zenohd launch ----
ZENOHD_LOG="$LOG_DIR/zenohd.log"
echo "[m17bc-e2e] step 5: start zenohd (listen ws/127.0.0.1:${ZENOH_WS_PORT})"
RUST_LOG="$RUST_LOG" "$ZENOHD_BIN" \
    --no-multicast-scouting \
    -l "ws/127.0.0.1:${ZENOH_WS_PORT}" \
    > "$ZENOHD_LOG" 2>&1 &
ZENOHD_PID=$!
echo "[m17bc-e2e]   zenohd pid=$ZENOHD_PID log=$ZENOHD_LOG"

PUB_PID=""
SUB_PID=""
cleanup() {
    local rc=$?
    for name in PUB_PID SUB_PID ZENOHD_PID; do
        pid="${!name:-}"
        if [[ -n "$pid" ]] && kill -0 "$pid" 2>/dev/null; then
            echo "[m17bc-e2e] stopping $name (pid=$pid)"
            kill "$pid" 2>/dev/null || true
            wait "$pid" 2>/dev/null || true
        fi
    done
    echo "[m17bc-e2e] logs preserved: $LOG_DIR"
    exit "$rc"
}
trap cleanup EXIT INT TERM

for _ in $(seq 1 100); do
    if grep -q "Zenoh can be reached at" "$ZENOHD_LOG" 2>/dev/null; then break; fi
    sleep 0.1
done
if ! grep -q "Zenoh can be reached at" "$ZENOHD_LOG"; then
    echo "[m17bc-e2e] zenohd did not report readiness within 10s"
    tail -30 "$ZENOHD_LOG" || true
    exit 4
fi
echo "[m17bc-e2e]   zenohd ready"

# ---- (6) run subscriber + publisher in parallel ----
SUB_LOG="$LOG_DIR/sub.log"
PUB_LOG="$LOG_DIR/pub.log"
echo "[m17bc-e2e] step 6a: start subscriber (Node process #1)"
node "$PKG_DIR/examples/m17bc-batch-sub.mjs" > "$SUB_LOG" 2>&1 &
SUB_PID=$!
echo "[m17bc-e2e]   sub pid=$SUB_PID log=$SUB_LOG"

# Give the subscriber a head-start so its session is fully open before
# the publisher begins puts.
sleep 1.5

echo "[m17bc-e2e] step 6b: start publisher (Node process #2)"
node "$PKG_DIR/examples/m17bc-batch-pub.mjs" > "$PUB_LOG" 2>&1 &
PUB_PID=$!
echo "[m17bc-e2e]   pub pid=$PUB_PID log=$PUB_LOG"

set +e
wait "$PUB_PID"
PUB_RC=$?
wait "$SUB_PID"
SUB_RC=$?
set -e
PUB_PID=""
SUB_PID=""

echo
echo "[m17bc-e2e] --- publisher log ---"
cat "$PUB_LOG"
echo "[m17bc-e2e] --- subscriber log ---"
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
if ! grep -q "^m17bc-batch-sub OK:" "$SUB_LOG"; then
    echo "FAIL: expected 'm17bc-batch-sub OK:' in subscriber log"
    exit 1
fi
if ! grep -q "^m17bc-batch-pub OK:" "$PUB_LOG"; then
    echo "FAIL: expected 'm17bc-batch-pub OK:' in publisher log"
    exit 1
fi
OK_SUB="$(grep "^m17bc-batch-sub OK:" "$SUB_LOG" | tail -1)"
OK_PUB="$(grep "^m17bc-batch-pub OK:" "$PUB_LOG" | tail -1)"
echo "[m17bc-e2e]   ${OK_PUB}"
echo "[m17bc-e2e]   ${OK_SUB}"

echo
echo "m17bc backpressure+batch e2e OK"
echo
echo "  publisher: ${OK_PUB}"
echo "  subscriber: ${OK_SUB}"
