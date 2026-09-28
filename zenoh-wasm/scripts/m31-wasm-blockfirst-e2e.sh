#!/usr/bin/env bash
#
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# Milestone 31 — wasm probe for the canonical BlockFirst transport-
# side deadline path.
#
# Runs `examples/m31-blockfirst-tx-stall-probe.mjs` against a live
# zenohd. The probe spawns itself as a child Node process for the
# subscriber role so pub + sub live in DISTINCT wasm modules (no
# nested-block_on hazard the M24-faceclosed retro flagged for
# two-Session-same-process shapes).
#
# What the probe attempts:
#
#   1. Subscriber subprocess opens a wasm session, subscribes on
#      `demo/m31/txstall/**`, and slow-drains samples (200ms sleep
#      per sample).
#   2. Publisher opens a second wasm session, sends a 5-sample warmup
#      burst to prove the fanout route is live, then bursts 500 ×
#      4-KiB BlockFirst puts with wait_before_drop=100µs.
#   3. Both sessions are opened with an aggressive TX queue config
#      (queue.size=1 per priority, batch_size=4096) so the local
#      transmission pipeline is easy to saturate on loopback.
#
# Path classification the probe prints:
#
#   * `canonical` — timeout > 0 AND subscriber saw a warmup sample.
#     The distinct "TX-drain-timeout with a real subscriber" path
#     fired.
#   * `fanout`    — timeout > 0 AND subscriber saw no warmup.
#     Matches the M30-wit-observability accidental observation
#     ("no matching subscriber + BlockFirst fanout wait" path).
#   * `none`      — timeout == 0. Loopback + the current wasm config
#     surface is too weak to force the transport-side deadline path
#     from a wasm publisher. Matches the M31 scope-discipline
#     finding.
#
# The script exits 0 as long as the probe's success line lands (the
# probe is best-effort per the M30-timeout / M24-faceclosed shape).
# It logs the observed `path` classification so downstream CI can
# gate on it if desired.
#
# Exit codes:
#   0 — probe printed its success line
#   1 — probe crashed / never printed success line
#   2 — preflight failure
#   3 — patch canary mismatch
#   4 — zenohd not ready

set -Eeuo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

: "${ZENOH_WS_PORT:=7464}"
: "${LOG_DIR:=$(mktemp -d -t m31-wasm-blockfirst-e2e-XXXXXX)}"
: "${RUST_LOG:=info,zenoh_transport=warn}"
: "${M31_PROBE_TIMEOUT_S:=60}"
: "${M31_BURST:=500}"
: "${M31_PAYLOAD_BYTES:=4096}"
: "${M31_WAIT_BEFORE_DROP_US:=100}"
: "${M31_QUEUE_SIZE:=1}"
: "${M31_BATCH_SIZE:=4096}"
: "${M31_SUB_POLL_SLEEP_MS:=200}"

export M31_BURST
export M31_PAYLOAD_BYTES
export M31_WAIT_BEFORE_DROP_US
export M31_QUEUE_SIZE
export M31_BATCH_SIZE
export M31_SUB_POLL_SLEEP_MS

PKG_DIR="crates/zenoh-wasm-npm-package"

echo "[m31-e2e] repo root:          $REPO_ROOT"
echo "[m31-e2e] package dir:        $PKG_DIR"
echo "[m31-e2e] ws port:            $ZENOH_WS_PORT"
echo "[m31-e2e] burst:              $M31_BURST × $M31_PAYLOAD_BYTES bytes"
echo "[m31-e2e] wait_before_drop:   ${M31_WAIT_BEFORE_DROP_US}µs"
echo "[m31-e2e] queue_size:         $M31_QUEUE_SIZE batches × $M31_BATCH_SIZE bytes"
echo "[m31-e2e] sub poll sleep:     ${M31_SUB_POLL_SLEEP_MS}ms"
echo "[m31-e2e] log dir:            $LOG_DIR"

# ---- (1) preflight ----
echo "[m31-e2e] step 1: preflight"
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
# M31 depends on the same patch surface M30-wit-observability locked
# in (patches 0046 widen-schedule + 0047/0049 primitives-cap + M30
# WIT-level congestion-control). The observable signal is the
# `wit_congestion_to_upstream` helper in the guest.
if [[ "${M31_SKIP_PATCH_CANARY:-0}" == "1" ]]; then
    echo "  patch canary skipped (M31_SKIP_PATCH_CANARY=1)"
elif [[ -f upstream/zenoh/zenoh/src/net/primitives/mod.rs ]]; then
    if ! grep -q "push_drops_by_subscriber_cap" upstream/zenoh/zenoh/src/net/primitives/mod.rs; then
        echo "  M30 primitives extension not present (push_drops_by_subscriber_cap missing)" >&2
        exit 3
    fi
    if ! grep -q "SendOutcome" upstream/zenoh/io/zenoh-transport/src/unicast/universal/tx.rs 2>/dev/null; then
        echo "  patch 0046 not applied (SendOutcome widening on TransportUnicastUniversal missing)" >&2
        exit 3
    fi
    echo "  ok: M30 primitives extension + patch 0046 SendOutcome widening present"
else
    echo "  patch canary skipped (upstream/zenoh not initialized; assuming M31_ZENOHD_BIN carries the patch stack)"
fi

# ---- (3) build package ----
echo "[m31-e2e] step 3: build the npm package"
(cd "$PKG_DIR" && npm install --no-audit --no-fund >/dev/null 2>&1 && npm run build) 2>&1 | tail -3

for f in dist/index.js dist/session.js dist/config.js \
         examples/m31-blockfirst-tx-stall-probe.mjs; do
    if [[ ! -f "$PKG_DIR/$f" ]]; then
        echo "  MISSING: $PKG_DIR/$f" >&2
        exit 1
    fi
done
echo "  ok: package built + M31 probe present"

# ---- (4) zenohd ----
ZENOHD_BIN="${M31_ZENOHD_BIN:-upstream/zenoh/target/release/zenohd}"
if [[ ! -x "$ZENOHD_BIN" ]]; then
    echo "[m31-e2e] step 4: build zenohd (release)"
    cargo build --release --package zenohd \
        --manifest-path upstream/zenoh/Cargo.toml >&2
else
    echo "[m31-e2e] step 4: zenohd already built ($ZENOHD_BIN)"
fi

# ---- (5) launch zenohd ----
ZENOHD_LOG="$LOG_DIR/zenohd.log"
ZENOHD_PID=""
cleanup() {
    local rc=$?
    if [[ -n "$ZENOHD_PID" ]] && kill -0 "$ZENOHD_PID" 2>/dev/null; then
        echo "[m31-e2e] stopping zenohd pid=$ZENOHD_PID"
        kill "$ZENOHD_PID" 2>/dev/null || true
        wait "$ZENOHD_PID" 2>/dev/null || true
    fi
    echo "[m31-e2e] logs preserved: $LOG_DIR"
    exit "$rc"
}
trap cleanup EXIT INT TERM

echo "[m31-e2e] step 5: start zenohd (ws/127.0.0.1:${ZENOH_WS_PORT})"
RUST_LOG="$RUST_LOG" "$ZENOHD_BIN" \
    --no-multicast-scouting \
    -l "ws/127.0.0.1:${ZENOH_WS_PORT}" \
    > "$ZENOHD_LOG" 2>&1 &
ZENOHD_PID=$!
echo "[m31-e2e]   zenohd pid=$ZENOHD_PID log=$ZENOHD_LOG"

for _ in $(seq 1 100); do
    if grep -q "Zenoh can be reached at" "$ZENOHD_LOG" 2>/dev/null; then break; fi
    sleep 0.1
done
if ! grep -q "Zenoh can be reached at" "$ZENOHD_LOG"; then
    echo "[m31-e2e] zenohd did not report readiness within 10s"
    tail -30 "$ZENOHD_LOG" || true
    exit 4
fi
echo "[m31-e2e]   zenohd ready"

# ---- (6) run probe ----
echo
echo "[m31-e2e] step 6: run m31 probe"
PROBE_LOG="$LOG_DIR/probe.log"
set +e
ZENOH_WS_URL="ws://127.0.0.1:${ZENOH_WS_PORT}/" \
    timeout "${M31_PROBE_TIMEOUT_S}" \
    node "$PKG_DIR/examples/m31-blockfirst-tx-stall-probe.mjs" \
    > "$PROBE_LOG" 2>&1
PROBE_RC=$?
set -e
echo "[m31-e2e]   --- probe log ---"
tail -80 "$PROBE_LOG"

if [[ $PROBE_RC -ne 0 ]] || ! grep -q "m31-blockfirst-tx-stall-probe OK:" "$PROBE_LOG"; then
    echo "FAIL: m31 probe rc=$PROBE_RC (see $PROBE_LOG)"
    exit 1
fi

# Extract the path classification from the success line for the
# harness to surface in its final banner.
OK_LINE="$(grep -m1 "m31-blockfirst-tx-stall-probe OK:" "$PROBE_LOG")"
PATH_CLASS="$(echo "$OK_LINE" | sed -n 's/.*path=\([a-z]*\).*/\1/p')"
echo
echo "m31 wasm-blockfirst e2e OK"
echo "  ${OK_LINE}"
echo "  path classification: ${PATH_CLASS}"
