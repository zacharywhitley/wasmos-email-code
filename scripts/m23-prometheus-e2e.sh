#!/usr/bin/env bash
#
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# Milestone 23 — Prometheus exporter e2e reproducer.
#
# Runs the M23 canonical Prometheus text-format exporter example
# against a live zenohd.
#
#   A. prometheus-exporter-example.mjs — publishes at ~50 Hz for 3 s,
#      renders the exporter's text output, structurally validates the
#      Prometheus text format, asserts all expected metric families
#      are present, and asserts `puts_total` tracks the observed
#      publish count.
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

: "${ZENOH_WS_PORT:=7454}"
: "${LOG_DIR:=$(mktemp -d -t m23-prometheus-e2e-XXXXXX)}"
: "${RUST_LOG:=info,zenoh_transport=warn}"

# Phase toggles.
: "${M23_RUN_EXPORTER:=1}"

ZENOH_WS_URL="ws://127.0.0.1:${ZENOH_WS_PORT}/"
export ZENOH_WS_URL

PKG_DIR="crates/zenoh-wasm-npm-package"

echo "[m23-e2e] repo root:          $REPO_ROOT"
echo "[m23-e2e] package dir:        $PKG_DIR"
echo "[m23-e2e] zenoh ws url:       $ZENOH_WS_URL"
echo "[m23-e2e] log dir:            $LOG_DIR"
echo "[m23-e2e] phases: exporter=$M23_RUN_EXPORTER"

# ---- (1) preflight ----
echo "[m23-e2e] step 1: preflight"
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
# Skippable so the harness can run against a pre-built zenohd from a
# worktree that hasn't initialized the upstream submodule (in which
# case the canary file doesn't exist — but the zenohd binary the
# caller passes via M23_ZENOHD_BIN is presumed already patched).
if [[ "${M23_SKIP_PATCH_CANARY:-0}" == "1" ]]; then
    echo "  patch canary skipped (M23_SKIP_PATCH_CANARY=1)"
elif [[ -f upstream/zenoh/commons/zenoh-runtime/src/lib.rs ]]; then
    if ! grep -q "wasm_default_handover" upstream/zenoh/commons/zenoh-runtime/src/lib.rs; then
        echo "  patch 0022 not applied (wasm_default_handover canary missing)" >&2
        exit 3
    fi
    echo "  ok: patch 0022 canary present"
else
    echo "  patch canary skipped (upstream/zenoh not initialized; assuming M23_ZENOHD_BIN carries the patch stack)"
fi

# ---- (3) build package ----
echo "[m23-e2e] step 3: build the npm package"
(cd "$PKG_DIR" && npm install --no-audit --no-fund >/dev/null 2>&1 && npm run build) 2>&1 | tail -3

for f in dist/index.js dist/session.js dist/put-stats-rate-reporter.js \
         dist/prometheus-exporter.js \
         examples/prometheus-exporter-example.mjs; do
    if [[ ! -f "$PKG_DIR/$f" ]]; then
        echo "  MISSING: $PKG_DIR/$f" >&2
        exit 1
    fi
done
echo "  ok: package built + M23 artifacts present"

# ---- (4) zenohd ----
ZENOHD_BIN="${M23_ZENOHD_BIN:-upstream/zenoh/target/release/zenohd}"
if [[ ! -x "$ZENOHD_BIN" ]]; then
    echo "[m23-e2e] step 4: build zenohd (release)"
    cargo build --release --package zenohd \
        --manifest-path upstream/zenoh/Cargo.toml >&2
else
    echo "[m23-e2e] step 4: zenohd already built ($ZENOHD_BIN)"
fi
ZENOHD_LOG="$LOG_DIR/zenohd.log"
echo "[m23-e2e] step 5: start zenohd (listen ws/127.0.0.1:${ZENOH_WS_PORT})"
RUST_LOG="$RUST_LOG" "$ZENOHD_BIN" \
    --no-multicast-scouting \
    -l "ws/127.0.0.1:${ZENOH_WS_PORT}" \
    > "$ZENOHD_LOG" 2>&1 &
ZENOHD_PID=$!
echo "[m23-e2e]   zenohd pid=$ZENOHD_PID log=$ZENOHD_LOG"

cleanup() {
    local rc=$?
    if [[ -n "${ZENOHD_PID:-}" ]] && kill -0 "$ZENOHD_PID" 2>/dev/null; then
        echo "[m23-e2e] stopping zenohd pid=$ZENOHD_PID"
        kill "$ZENOHD_PID" 2>/dev/null || true
        wait "$ZENOHD_PID" 2>/dev/null || true
    fi
    echo "[m23-e2e] logs preserved: $LOG_DIR"
    exit "$rc"
}
trap cleanup EXIT INT TERM

for _ in $(seq 1 100); do
    if grep -q "Zenoh can be reached at" "$ZENOHD_LOG" 2>/dev/null; then break; fi
    sleep 0.1
done
if ! grep -q "Zenoh can be reached at" "$ZENOHD_LOG"; then
    echo "[m23-e2e] zenohd did not report readiness within 10s"
    tail -30 "$ZENOHD_LOG" || true
    exit 4
fi
echo "[m23-e2e]   zenohd ready"

# ---- Phase A: exporter ----
if [[ "$M23_RUN_EXPORTER" == "1" ]]; then
    echo
    echo "[m23-e2e] phase A: PrometheusExporter over live traffic"
    A_LOG="$LOG_DIR/prometheus-exporter.log"
    set +e
    node "$PKG_DIR/examples/prometheus-exporter-example.mjs" > "$A_LOG" 2>&1
    A_RC=$?
    set -e
    echo "[m23-e2e]   --- prometheus-exporter log (tail) ---"
    tail -40 "$A_LOG"
    if [[ $A_RC -ne 0 ]] || ! grep -q "prometheus-exporter-example OK:" "$A_LOG"; then
        echo "FAIL: phase A rc=$A_RC (see $A_LOG)"
        exit 1
    fi
    echo "[m23-e2e]   phase A OK"
fi

echo
echo "m23-prometheus e2e OK"
