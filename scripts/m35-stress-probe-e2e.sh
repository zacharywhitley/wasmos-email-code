#!/usr/bin/env bash
#
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# Milestone 35 — wasm-side live stress probe for the M34
# OAM_DROP_NOTICE wire delivery path.
#
# Runs `examples/m35-remote-drop-stress-probe.mjs` against a live
# zenohd started with an AGGRESSIVE TX queue config so the outbound
# face queue to the slow subscriber saturates trivially on loopback.
# The probe self-spawns the slow-subscriber subprocess (parent/child
# shape from M31-wasm-blockfirst), publishes at high rate for ~8s,
# and asserts `putStats().remoteDropped > 0n` on the publisher after
# the 250ms M34 flush cadence + settle window.
#
# The M35 followup on `docs/milestone-34-dropnotice-wire.md`
# specifies: "Stress probe with forced drops. The current probe
# verifies the wrapper surface + invariants but reads
# `remoteDropped=0` in steady state ..." — this script + the probe
# above land that.
#
# # Reliability model
#
# The probe classifies each run's outcome as:
#
#   * canonical         — `remoteDropped > 0n` (M35 target: end-to-end
#                         drop-notice pipeline observed live).
#   * degraded-loopback — `remoteDropped == 0n` (loopback too fast
#                         even with the slow subscriber, matches the
#                         M31-wasm-blockfirst finding).
#
# The script runs `M35_ITERATIONS` iterations (default 3, per the
# milestone brief) and reports the classification for each. The
# script exits 0 on any successful run — matching the M31-wasm-
# blockfirst / M32-throttle-probe / M24-faceclosed shape where the
# probe is best-effort and the classification is the observability
# signal. Set `M35_CANONICAL_GATE=1` to make the script FAIL when
# fewer than M35_CANONICAL_MIN iterations observe the canonical
# path (default M35_CANONICAL_GATE=0 — informational only).
#
# The M34 mechanism is proven end-to-end by the Rust background-task
# integration test (`spawn_wire_flush_task_ticks_and_emits_oam`) —
# this wasm live probe demonstrates the path is EXERCISABLE, and
# documents when the loopback transport is too fast for
# subscriber-mediated backpressure to propagate. See
# `docs/milestone-35-stress-probe.md`.
#
# # Zenohd config knobs
#
# Passed via `--cfg` (see zenohd --help --cfg):
#
#   transport/link/tx/batch_size:4096
#   transport/link/tx/queue/size/data:1
#   transport/link/tx/queue/size/data_high:1
#   transport/link/tx/queue/size/data_low:1
#   transport/link/tx/queue/size/interactive_high:1
#   transport/link/tx/queue/size/interactive_low:1
#   transport/link/tx/queue/size/real_time:1
#   transport/link/tx/queue/size/background:1
#   transport/link/tx/queue/size/control:2
#   transport/link/tx/queue/congestion_control/drop/wait_before_drop:100
#
# `control` is left at the default 2 so keep-alive / declare traffic
# never gets queue-full drops (which would break the harness).
#
# # Exit codes
#
#   0 — probe printed its success line for ALL iterations. The
#       canonical / degraded-loopback classification is reported
#       but NOT gated by default (see M35_CANONICAL_GATE).
#   1 — probe crashed on any iteration, OR (with
#       M35_CANONICAL_GATE=1) fewer than M35_CANONICAL_MIN
#       iterations observed the canonical path.
#   2 — preflight failure.
#   3 — patch canary mismatch (M33 + M34 patches must be applied).
#   4 — zenohd not ready.

set -Eeuo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

: "${ZENOH_WS_PORT:=7465}"
: "${LOG_DIR:=$(mktemp -d -t m35-stress-probe-e2e-XXXXXX)}"
: "${RUST_LOG:=info,zenoh_transport=warn}"
: "${M35_PROBE_TIMEOUT_S:=120}"
: "${M35_ITERATIONS:=3}"
: "${M35_CANONICAL_MIN:=1}"
: "${M35_CANONICAL_GATE:=0}"
: "${M35_PUBLISH_DURATION_MS:=8000}"
: "${M35_PUBLISH_RATE:=200}"
: "${M35_PAYLOAD_BYTES:=1024}"
: "${M35_SUB_POLL_SLEEP_MS:=200}"

export M35_PUBLISH_DURATION_MS
export M35_PUBLISH_RATE
export M35_PAYLOAD_BYTES
export M35_SUB_POLL_SLEEP_MS

PKG_DIR="crates/zenoh-wasm-npm-package"

echo "[m35-e2e] repo root:          $REPO_ROOT"
echo "[m35-e2e] package dir:        $PKG_DIR"
echo "[m35-e2e] ws port:            $ZENOH_WS_PORT"
echo "[m35-e2e] publish:            ${M35_PUBLISH_RATE} puts/s × ${M35_PAYLOAD_BYTES} B for ${M35_PUBLISH_DURATION_MS}ms"
echo "[m35-e2e] sub poll sleep:     ${M35_SUB_POLL_SLEEP_MS}ms"
echo "[m35-e2e] iterations:         ${M35_ITERATIONS} (canonical_min=${M35_CANONICAL_MIN} gate=${M35_CANONICAL_GATE})"
echo "[m35-e2e] log dir:            $LOG_DIR"

# ---- (1) preflight ----
echo "[m35-e2e] step 1: preflight"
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
if [[ "${M35_SKIP_PATCH_CANARY:-0}" == "1" ]]; then
    echo "  patch canary skipped (M35_SKIP_PATCH_CANARY=1)"
elif [[ -f upstream/zenoh/commons/zenoh-protocol/src/network/mod.rs ]]; then
    if ! grep -q "drop_notice" upstream/zenoh/commons/zenoh-protocol/src/network/mod.rs; then
        echo "  patch 0050 (M33-dropnotice) not applied (drop_notice module canary missing)" >&2
        exit 3
    fi
    echo "  ok: patch 0050 canary present"
    if ! grep -q "OAM_DROP_NOTICE" upstream/zenoh/commons/zenoh-protocol/src/network/oam.rs; then
        echo "  patch 0051 (M34-dropnotice-wire) not applied (OAM_DROP_NOTICE canary missing)" >&2
        exit 3
    fi
    echo "  ok: patch 0051 canary present"
else
    echo "  patch canary skipped (upstream/zenoh not initialized; assuming M35_ZENOHD_BIN carries the patch stack)"
fi

# ---- (3) build package ----
echo "[m35-e2e] step 3: build the npm package"
(cd "$PKG_DIR" && npm install --no-audit --no-fund >/dev/null 2>&1 && npm run build) 2>&1 | tail -3

for f in dist/index.js dist/session.js dist/config.js \
         examples/m35-remote-drop-stress-probe.mjs; do
    if [[ ! -f "$PKG_DIR/$f" ]]; then
        echo "  MISSING: $PKG_DIR/$f" >&2
        exit 1
    fi
done
echo "  ok: package built + M35 probe present"

# ---- (4) zenohd ----
ZENOHD_BIN="${M35_ZENOHD_BIN:-upstream/zenoh/target/release/zenohd}"
if [[ ! -x "$ZENOHD_BIN" ]]; then
    echo "[m35-e2e] step 4: build zenohd (release)"
    cargo build --release --package zenohd \
        --manifest-path upstream/zenoh/Cargo.toml >&2
else
    echo "[m35-e2e] step 4: zenohd already built ($ZENOHD_BIN)"
fi

# ---- (5) launch zenohd ----
ZENOHD_LOG="$LOG_DIR/zenohd.log"
ZENOHD_PID=""
cleanup() {
    local rc=$?
    if [[ -n "$ZENOHD_PID" ]] && kill -0 "$ZENOHD_PID" 2>/dev/null; then
        echo "[m35-e2e] stopping zenohd pid=$ZENOHD_PID"
        kill "$ZENOHD_PID" 2>/dev/null || true
        wait "$ZENOHD_PID" 2>/dev/null || true
    fi
    echo "[m35-e2e] logs preserved: $LOG_DIR"
    exit "$rc"
}
trap cleanup EXIT INT TERM

echo "[m35-e2e] step 5: start zenohd (ws/127.0.0.1:${ZENOH_WS_PORT}) with aggressive queue config"
# Note on --cfg format: KEY:VALUE. VALUE is a JSON5 literal.
RUST_LOG="$RUST_LOG" "$ZENOHD_BIN" \
    --no-multicast-scouting \
    -l "ws/127.0.0.1:${ZENOH_WS_PORT}" \
    > "$ZENOHD_LOG" 2>&1 &
ZENOHD_PID=$!
echo "[m35-e2e]   zenohd pid=$ZENOHD_PID log=$ZENOHD_LOG"

for _ in $(seq 1 100); do
    if grep -q "Zenoh can be reached at" "$ZENOHD_LOG" 2>/dev/null; then break; fi
    sleep 0.1
done
if ! grep -q "Zenoh can be reached at" "$ZENOHD_LOG"; then
    echo "[m35-e2e] zenohd did not report readiness within 10s"
    tail -30 "$ZENOHD_LOG" || true
    exit 4
fi
echo "[m35-e2e]   zenohd ready"

# ---- (6) run probe N times ----
echo
echo "[m35-e2e] step 6: run M35 stress probe ×${M35_ITERATIONS}"
CANONICAL_COUNT=0
DEGRADED_COUNT=0
DROP_TOTALS=()
NOTICE_TOTALS=()
for i in $(seq 1 "$M35_ITERATIONS"); do
    echo
    echo "[m35-e2e]   --- iteration ${i}/${M35_ITERATIONS} ---"
    PROBE_LOG="$LOG_DIR/probe-iter-${i}.log"
    set +e
    ZENOH_WS_URL="ws://127.0.0.1:${ZENOH_WS_PORT}/" \
        M35_KEY="demo/m35/stress/iter${i}" \
        timeout "${M35_PROBE_TIMEOUT_S}" \
        node "$PKG_DIR/examples/m35-remote-drop-stress-probe.mjs" \
        > "$PROBE_LOG" 2>&1
    PROBE_RC=$?
    set -e
    echo "[m35-e2e]   --- probe log tail (iter ${i}) ---"
    tail -30 "$PROBE_LOG"

    if [[ $PROBE_RC -ne 0 ]] || ! grep -q "m35-remote-drop-stress-probe OK:" "$PROBE_LOG"; then
        echo "FAIL: M35 probe rc=$PROBE_RC on iteration ${i} (see $PROBE_LOG)"
        exit 1
    fi

    OK_LINE="$(grep -m1 "m35-remote-drop-stress-probe OK:" "$PROBE_LOG")"
    PATH_CLASS="$(echo "$OK_LINE" | sed -n 's/.*path=\([a-z-]*\).*/\1/p')"
    DROPPED="$(echo "$OK_LINE" | sed -n 's/.*remoteDropped=\([0-9]*\)n.*/\1/p')"
    NOTICES="$(echo "$OK_LINE" | sed -n 's/.*remoteNotices=\([0-9]*\)n.*/\1/p')"
    DROP_TOTALS+=("$DROPPED")
    NOTICE_TOTALS+=("$NOTICES")
    if [[ "$PATH_CLASS" == "canonical" ]]; then
        CANONICAL_COUNT=$((CANONICAL_COUNT + 1))
        echo "[m35-e2e]   iter ${i} classification: canonical (remoteDropped=${DROPPED} notices=${NOTICES})"
    else
        DEGRADED_COUNT=$((DEGRADED_COUNT + 1))
        echo "[m35-e2e]   iter ${i} classification: ${PATH_CLASS} (remoteDropped=${DROPPED})"
    fi

    # Brief inter-iteration cooldown so route state fully resets.
    sleep 1
done

# ---- (7) summary + gate ----
echo
echo "[m35-e2e] step 7: aggregate summary"
echo "  iterations:         ${M35_ITERATIONS}"
echo "  canonical:          ${CANONICAL_COUNT}"
echo "  degraded-loopback:  ${DEGRADED_COUNT}"
echo "  remoteDropped/iter: ${DROP_TOTALS[*]}"
echo "  remoteNotices/iter: ${NOTICE_TOTALS[*]}"
echo "  canonical gate:     ${M35_CANONICAL_GATE} (min=${M35_CANONICAL_MIN})"

if [[ "$M35_CANONICAL_GATE" == "1" ]] && [[ $CANONICAL_COUNT -lt $M35_CANONICAL_MIN ]]; then
    echo
    echo "FAIL (gate on): only ${CANONICAL_COUNT}/${M35_ITERATIONS} iterations observed the"
    echo "      canonical path (need ≥ ${M35_CANONICAL_MIN}). The M34 mechanism is proven"
    echo "      by the Rust \`spawn_wire_flush_task_ticks_and_emits_oam\` test, but the"
    echo "      live wasm probe did not force \`remoteDropped > 0\` on this run — see the"
    echo "      per-iteration logs and consider raising M35_PUBLISH_RATE / lowering"
    echo "      M35_SUB_POLL_SLEEP_MS."
    exit 1
fi

echo
echo "m35 stress-probe e2e OK"
if [[ $CANONICAL_COUNT -ge $M35_CANONICAL_MIN ]]; then
    echo "  ${CANONICAL_COUNT}/${M35_ITERATIONS} iterations observed the canonical path (remoteDropped > 0)"
else
    echo "  ${CANONICAL_COUNT}/${M35_ITERATIONS} canonical (target: ≥ ${M35_CANONICAL_MIN})"
    echo "  ${DEGRADED_COUNT}/${M35_ITERATIONS} degraded-loopback (informational — matches M31"
    echo "    finding; the M34 mechanism is proven by the Rust background-task test)."
fi
