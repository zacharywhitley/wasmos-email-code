#!/usr/bin/env bash
#
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# Milestone 24 — PutStatsRateReporter.resetAtEpoch e2e reproducer.
#
# Runs the M24 canonical rate-reset example against a live zenohd.
#
#   A. rate-reset-epoch-example.mjs — opens a session + reporter,
#      publishes at ~50 Hz across three phases:
#        phase 1 — no epoch stamped; every rate sample carries
#                  resetEpoch === 0n.
#        phase 2 — reporter.resetAtEpoch(1000); every sample carries
#                  resetEpoch === 1000n; rates remain non-negative.
#        phase 3 — reporter.resetAtEpoch(2000); every sample carries
#                  resetEpoch === 2000n.
#        phase 4 — reporter.reset() (plain) must NOT clear the epoch
#                  slot (regression guard).
#
# Exit codes:
#   0 — all phases passed
#   1 — a phase failed
#   2 — preflight failure
#   3 — patch state incorrect
#   4 — zenohd not ready in time

set -Eeuo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

: "${ZENOH_WS_PORT:=7456}"
: "${LOG_DIR:=$(mktemp -d -t m24-rate-reset-e2e-XXXXXX)}"
: "${RUST_LOG:=info,zenoh_transport=warn}"

# Phase toggles.
: "${M24_RUN_SMOKE:=1}"
: "${M24_RUN_RATE_RESET:=1}"

ZENOH_WS_URL="ws://127.0.0.1:${ZENOH_WS_PORT}/"
export ZENOH_WS_URL

PKG_DIR="crates/zenoh-wasm-npm-package"

echo "[m24-e2e] repo root:          $REPO_ROOT"
echo "[m24-e2e] package dir:        $PKG_DIR"
echo "[m24-e2e] zenoh ws url:       $ZENOH_WS_URL"
echo "[m24-e2e] log dir:            $LOG_DIR"
echo "[m24-e2e] phases: smoke=$M24_RUN_SMOKE rate-reset=$M24_RUN_RATE_RESET"

# ---- (1) preflight ----
echo "[m24-e2e] step 1: preflight"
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
# M24 depends on the M23 upstream patch (0031 — reset_put_stats_at_epoch)
# since the reporter's resetAtEpoch delegates to
# Session.resetPutStatsAtEpoch. Skippable via M24_SKIP_PATCH_CANARY=1
# when the caller supplies a pre-built zenohd via M24_ZENOHD_BIN.
if [[ "${M24_SKIP_PATCH_CANARY:-0}" == "1" ]]; then
    echo "  patch canary skipped (M24_SKIP_PATCH_CANARY=1)"
elif [[ -f upstream/zenoh/zenoh/src/api/session.rs ]]; then
    if ! grep -q "reset_put_stats_at_epoch" upstream/zenoh/zenoh/src/api/session.rs; then
        echo "  patch 0031 not applied (reset_put_stats_at_epoch canary missing)" >&2
        echo "  apply with: for p in patches/00*.patch; do git -C upstream/zenoh apply \"\$p\"; done" >&2
        exit 3
    fi
    echo "  ok: patch 0031 canary present (reset_put_stats_at_epoch)"
else
    echo "  patch canary skipped (upstream/zenoh not initialized; assuming M24_ZENOHD_BIN carries the patch stack)"
fi

# ---- (3) build package ----
echo "[m24-e2e] step 3: build the npm package"
(cd "$PKG_DIR" && npm install --no-audit --no-fund >/dev/null 2>&1 && npm run build) 2>&1 | tail -3

for f in dist/index.js dist/session.js dist/put-stats-rate-reporter.js \
         dist/prometheus-exporter.js \
         examples/rate-reset-epoch-example.mjs \
         examples/rate-reset-epoch-smoke.mjs \
         runtime/wasm/session.core3.wasm; do
    if [[ ! -f "$PKG_DIR/$f" ]]; then
        echo "  MISSING: $PKG_DIR/$f" >&2
        exit 1
    fi
done
echo "  ok: package built + M24 artifacts present"

# ---- Phase 0: wrapper-only smoke test (no zenohd required) ----
# Runs first so we validate the M24 code paths even when the wasm
# runtime is stale (i.e., pre-M23 — see phase A note below).
if [[ "$M24_RUN_SMOKE" == "1" ]]; then
    echo
    echo "[m24-e2e] phase 0: rate-reset-epoch-smoke (wrapper-only, no router)"
    SMOKE_LOG="$LOG_DIR/rate-reset-epoch-smoke.log"
    set +e
    node "$PKG_DIR/examples/rate-reset-epoch-smoke.mjs" > "$SMOKE_LOG" 2>&1
    SMOKE_RC=$?
    set -e
    echo "[m24-e2e]   --- smoke log ---"
    tail -20 "$SMOKE_LOG"
    if [[ $SMOKE_RC -ne 0 ]] || ! grep -q "rate-reset-epoch-smoke OK:" "$SMOKE_LOG"; then
        echo "FAIL: phase 0 rc=$SMOKE_RC (see $SMOKE_LOG)"
        exit 1
    fi
    echo "[m24-e2e]   phase 0 OK"
fi

# ---- Runtime-freshness detection ----
# The live example (phase A) exercises Session.resetPutStatsAtEpoch
# end-to-end, which requires a wasm runtime built with the
# M23-epoch-reset patches. Detect a stale runtime by grepping the
# transpiled runtime/wasm/session.js — if `resetPutStatsAtEpoch` is
# not present the raw side warns-once and no-ops, and phase A's
# assertions will fail. Skip phase A with a clear log message in
# that case (the phase 0 smoke test already validated the wrapper
# code paths against a mock session).
LIVE_RUNTIME_OK=1
if ! grep -q "resetPutStatsAtEpoch\|reset-put-stats-at-epoch" \
     "$PKG_DIR/runtime/wasm/session.js" 2>/dev/null; then
    LIVE_RUNTIME_OK=0
    echo
    echo "[m24-e2e] NOTE: runtime/wasm/session.js is pre-M23 " \
         "(no resetPutStatsAtEpoch); phase A will be skipped."
    echo "[m24-e2e]       Re-run crates/zenoh-wasm-npm-package/scripts/regen-runtime.sh" \
         "to enable phase A."
fi

if [[ "$M24_RUN_RATE_RESET" != "1" || "$LIVE_RUNTIME_OK" != "1" ]]; then
    echo
    echo "m24-rate-reset e2e OK (smoke-only)"
    exit 0
fi

# ---- (4) zenohd ----
ZENOHD_BIN="${M24_ZENOHD_BIN:-upstream/zenoh/target/release/zenohd}"
if [[ ! -x "$ZENOHD_BIN" ]]; then
    echo "[m24-e2e] step 4: build zenohd (release)"
    cargo build --release --package zenohd \
        --manifest-path upstream/zenoh/Cargo.toml >&2
else
    echo "[m24-e2e] step 4: zenohd already built ($ZENOHD_BIN)"
fi
ZENOHD_LOG="$LOG_DIR/zenohd.log"
echo "[m24-e2e] step 5: start zenohd (listen ws/127.0.0.1:${ZENOH_WS_PORT})"
RUST_LOG="$RUST_LOG" "$ZENOHD_BIN" \
    --no-multicast-scouting \
    -l "ws/127.0.0.1:${ZENOH_WS_PORT}" \
    > "$ZENOHD_LOG" 2>&1 &
ZENOHD_PID=$!
echo "[m24-e2e]   zenohd pid=$ZENOHD_PID log=$ZENOHD_LOG"

cleanup() {
    local rc=$?
    if [[ -n "${ZENOHD_PID:-}" ]] && kill -0 "$ZENOHD_PID" 2>/dev/null; then
        echo "[m24-e2e] stopping zenohd pid=$ZENOHD_PID"
        kill "$ZENOHD_PID" 2>/dev/null || true
        wait "$ZENOHD_PID" 2>/dev/null || true
    fi
    echo "[m24-e2e] logs preserved: $LOG_DIR"
    exit "$rc"
}
trap cleanup EXIT INT TERM

for _ in $(seq 1 100); do
    if grep -q "Zenoh can be reached at" "$ZENOHD_LOG" 2>/dev/null; then break; fi
    sleep 0.1
done
if ! grep -q "Zenoh can be reached at" "$ZENOHD_LOG"; then
    echo "[m24-e2e] zenohd did not report readiness within 10s"
    tail -30 "$ZENOHD_LOG" || true
    exit 4
fi
echo "[m24-e2e]   zenohd ready"

# ---- Phase A: rate-reset example ----
# Gated above by both M24_RUN_RATE_RESET and the runtime-freshness
# check; if we got here both are true.
if [[ "$M24_RUN_RATE_RESET" == "1" ]]; then
    echo
    echo "[m24-e2e] phase A: PutStatsRateReporter.resetAtEpoch over live traffic"
    A_LOG="$LOG_DIR/rate-reset-epoch.log"
    set +e
    node "$PKG_DIR/examples/rate-reset-epoch-example.mjs" > "$A_LOG" 2>&1
    A_RC=$?
    set -e
    echo "[m24-e2e]   --- rate-reset-epoch log (tail) ---"
    tail -40 "$A_LOG"
    if [[ $A_RC -ne 0 ]] || ! grep -q "rate-reset-epoch-example OK:" "$A_LOG"; then
        echo "FAIL: phase A rc=$A_RC (see $A_LOG)"
        exit 1
    fi
    echo "[m24-e2e]   phase A OK"
fi

echo
echo "m24-rate-reset e2e OK"
