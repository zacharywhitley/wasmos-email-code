#!/usr/bin/env bash
#
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# Milestone 30-wit-observability e2e reproducer.
#
# Runs the two M30 probes end-to-end against a live zenohd:
#
#   * `examples/m30-timeout-wasm-probe.mjs` — exercises the WIT
#     `CongestionControl` variant + `Session.putWithOptions` on a
#     client-mode session. Verifies every variant round-trips
#     (block / drop / block-first / undefined / omitted) and reports
#     the empirical `dropsByReason.timeout` delta. Does NOT fail on
#     `timeout=0` — loopback is too fast to reliably force the
#     transport-side deadline; empirical timeout observation is
#     covered by an M30-followup native test (see docs/milestone-30-
#     wit-observability.md).
#
#   * `examples/m30-cap-observability-probe.mjs` — exercises the
#     additive `PutStats.dropsBySubscriberCap` field. Reads the
#     baseline, calls `updateConfig({observability:{dropsBySubscriberCap:
#     N}})`, and asserts the reported cap moved to `Math.ceil(N/16)*16`
#     (upstream `BoundedDropsBySubscriber` per-shard rounding).
#
# Runs against zenohd (M27 shape — router listening on ws/) so the
# router-mode probe can dial an `ext/` locator through the ws-browser
# link factory.
#
# Exit codes:
#   0 — both probes passed
#   1 — a probe failed
#   2 — preflight failure
#   3 — patch state incorrect
#   4 — zenohd not ready in time

set -Eeuo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

: "${ZENOH_WS_PORT_TIMEOUT:=7462}"
: "${ZENOH_WS_PORT_CAP:=7463}"
: "${LOG_DIR:=$(mktemp -d -t m30-wit-observability-e2e-XXXXXX)}"
: "${RUST_LOG:=info,zenoh_transport=warn}"
: "${M30_PROBE_TIMEOUT_S:=60}"
: "${M30_CAP_1:=500}"
: "${M30_CAP_2:=1024}"
: "${M30_TIMEOUT_BURST:=200}"
: "${M30_BLOCK_FIRST_MS:=100}"

export M30_CAP_1
export M30_CAP_2
export M30_TIMEOUT_BURST
export M30_BLOCK_FIRST_MS

PKG_DIR="crates/zenoh-wasm-npm-package"

echo "[m30-e2e] repo root:          $REPO_ROOT"
echo "[m30-e2e] package dir:        $PKG_DIR"
echo "[m30-e2e] ws port (timeout):  $ZENOH_WS_PORT_TIMEOUT"
echo "[m30-e2e] ws port (cap):      $ZENOH_WS_PORT_CAP"
echo "[m30-e2e] caps [1, 2]:        [$M30_CAP_1, $M30_CAP_2]"
echo "[m30-e2e] log dir:            $LOG_DIR"

# ---- (1) preflight ----
echo "[m30-e2e] step 1: preflight"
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
# Fingerprint: patch 0044 (M28-live-config-hook) MUST be applied so
# the cap probe's `updateConfig` path actually resizes the running
# faces' LRU containers. Also verifies the M30 addition to the
# `Primitives` trait shipped — otherwise `dropsBySubscriberCap` will
# always read `0n` and the cap probe will report a bogus baseline.
if [[ "${M30_SKIP_PATCH_CANARY:-0}" == "1" ]]; then
    echo "  patch canary skipped (M30_SKIP_PATCH_CANARY=1)"
elif [[ -f upstream/zenoh/zenoh/src/net/primitives/mod.rs ]]; then
    if ! grep -q "observability/" upstream/zenoh/zenoh/src/api/config.rs; then
        echo "  patch 0044 not applied (observability/ allow-list canary missing)" >&2
        exit 3
    fi
    if ! grep -q "push_drops_by_subscriber_cap" upstream/zenoh/zenoh/src/net/primitives/mod.rs; then
        echo "  M30 primitives extension not present (push_drops_by_subscriber_cap missing)" >&2
        exit 3
    fi
    echo "  ok: patch 0044 canary + M30 primitives extension present"
else
    echo "  patch canary skipped (upstream/zenoh not initialized; assuming M30_ZENOHD_BIN carries the patch stack)"
fi

# ---- (3) build package ----
echo "[m30-e2e] step 3: build the npm package"
(cd "$PKG_DIR" && npm install --no-audit --no-fund >/dev/null 2>&1 && npm run build) 2>&1 | tail -3

for f in dist/index.js dist/session.js dist/config.js \
         examples/m30-timeout-wasm-probe.mjs \
         examples/m30-cap-observability-probe.mjs; do
    if [[ ! -f "$PKG_DIR/$f" ]]; then
        echo "  MISSING: $PKG_DIR/$f" >&2
        exit 1
    fi
done
echo "  ok: package built + M30 artifacts present"

# ---- (4) zenohd ----
ZENOHD_BIN="${M30_ZENOHD_BIN:-upstream/zenoh/target/release/zenohd}"
if [[ ! -x "$ZENOHD_BIN" ]]; then
    echo "[m30-e2e] step 4: build zenohd (release)"
    cargo build --release --package zenohd \
        --manifest-path upstream/zenoh/Cargo.toml >&2
else
    echo "[m30-e2e] step 4: zenohd already built ($ZENOHD_BIN)"
fi

# ---- (5) shared cleanup ----
declare -a ZENOHD_PIDS=()
cleanup() {
    local rc=$?
    for pid in "${ZENOHD_PIDS[@]}"; do
        if kill -0 "$pid" 2>/dev/null; then
            echo "[m30-e2e] stopping zenohd pid=$pid"
            kill "$pid" 2>/dev/null || true
            wait "$pid" 2>/dev/null || true
        fi
    done
    echo "[m30-e2e] logs preserved: $LOG_DIR"
    exit "$rc"
}
trap cleanup EXIT INT TERM

start_zenohd() {
    local port="$1"
    local log="$2"
    RUST_LOG="$RUST_LOG" "$ZENOHD_BIN" \
        --no-multicast-scouting \
        -l "ws/127.0.0.1:${port}" \
        > "$log" 2>&1 &
    local pid=$!
    ZENOHD_PIDS+=("$pid")
    echo "$pid"
}

wait_ready() {
    local log="$1"
    local desc="$2"
    for _ in $(seq 1 100); do
        if grep -q "Zenoh can be reached at" "$log" 2>/dev/null; then return 0; fi
        sleep 0.1
    done
    echo "[m30-e2e] $desc did not report readiness within 10s"
    tail -30 "$log" || true
    exit 4
}

# ---- probe 1: timeout / putWithOptions ----
echo
echo "[m30-e2e] probe 1: putWithOptions + CongestionControl round-trip"
ZENOHD_LOG_1="$LOG_DIR/zenohd-timeout.log"
PID1="$(start_zenohd "$ZENOH_WS_PORT_TIMEOUT" "$ZENOHD_LOG_1")"
echo "[m30-e2e]   zenohd (timeout) pid=$PID1 log=$ZENOHD_LOG_1"
wait_ready "$ZENOHD_LOG_1" "zenohd (timeout)"
PROBE_LOG_1="$LOG_DIR/probe-timeout.log"
set +e
ZENOH_WS_URL="ws://127.0.0.1:${ZENOH_WS_PORT_TIMEOUT}/" \
    timeout "${M30_PROBE_TIMEOUT_S}" \
    node "$PKG_DIR/examples/m30-timeout-wasm-probe.mjs" \
    > "$PROBE_LOG_1" 2>&1
PROBE_RC=$?
set -e
echo "[m30-e2e]   --- timeout-probe log ---"
tail -35 "$PROBE_LOG_1"
if [[ $PROBE_RC -ne 0 ]] || ! grep -q "m30-timeout-wasm-probe OK:" "$PROBE_LOG_1"; then
    echo "FAIL: timeout probe rc=$PROBE_RC (see $PROBE_LOG_1)"
    exit 1
fi
echo "[m30-e2e]   timeout probe OK"
# Kill the first zenohd so port 7462 doesn't linger between probes.
kill "$PID1" 2>/dev/null || true
wait "$PID1" 2>/dev/null || true
ZENOHD_PIDS=("${ZENOHD_PIDS[@]:1}")

# ---- probe 2: cap observability ----
echo
echo "[m30-e2e] probe 2: PutStats.dropsBySubscriberCap"
ZENOHD_LOG_2="$LOG_DIR/zenohd-cap.log"
PID2="$(start_zenohd "$ZENOH_WS_PORT_CAP" "$ZENOHD_LOG_2")"
echo "[m30-e2e]   zenohd (cap) pid=$PID2 log=$ZENOHD_LOG_2"
wait_ready "$ZENOHD_LOG_2" "zenohd (cap)"
PROBE_LOG_2="$LOG_DIR/probe-cap.log"
set +e
ZENOH_WS_URL="ws://127.0.0.1:${ZENOH_WS_PORT_CAP}/" \
    timeout "${M30_PROBE_TIMEOUT_S}" \
    node "$PKG_DIR/examples/m30-cap-observability-probe.mjs" \
    > "$PROBE_LOG_2" 2>&1
PROBE_RC=$?
set -e
echo "[m30-e2e]   --- cap-probe log ---"
tail -35 "$PROBE_LOG_2"
if [[ $PROBE_RC -ne 0 ]] || ! grep -q "m30-cap-observability-probe OK:" "$PROBE_LOG_2"; then
    echo "FAIL: cap probe rc=$PROBE_RC (see $PROBE_LOG_2)"
    exit 1
fi
echo "[m30-e2e]   cap probe OK"

echo
echo "m30-wit-observability e2e OK"
