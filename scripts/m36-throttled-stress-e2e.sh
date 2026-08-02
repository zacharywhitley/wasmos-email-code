#!/usr/bin/env bash
#
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# Milestone 36 — canonical M34 OAM_DROP_NOTICE wire delivery observed
# live from a wasm publisher under a throttled loopback interface.
#
# M35-stress-probe (docs/milestone-35-stress-probe.md) shipped
# `examples/m35-remote-drop-stress-probe.mjs` and its outer harness
# `scripts/m35-stress-probe-e2e.sh`, and hit the loopback-too-fast
# limitation: even with a slow subscriber and aggressive router TX
# knobs, the subscriber's WebSocket recv drains at line rate on
# loopback so TCP-level backpressure never propagates back to
# zenohd's outbound queue and `remoteDropped` stays at zero. The
# M35 doc's "M36-followup" section spells out the fix — reuse the
# M32-throttle-probe pfctl+dnctl (macOS) / tc netem (Linux) wrapper
# to cap loopback bandwidth so subscriber-mediated backpressure
# BECOMES kernel-visible.
#
# This script wraps `examples/m35-remote-drop-stress-probe.mjs`
# with the platform-specific throttle setup + unwind, exactly the
# way `scripts/m32-throttle-probe-e2e.sh` wraps the M32 probe. It
# supports THREE operating modes:
#
#   * Root + `M36_SETUP_THROTTLE=1` (default when running as root):
#       apply a kernel-level bandwidth cap + delay to the loopback
#       interface, run the M35 probe, unwind the throttle on exit.
#   * Non-root + `M36_ALLOW_UNTHROTTLED=1`:
#       run the M35 probe unthrottled (matches the M35 baseline).
#       Useful for verifying the probe infrastructure works without
#       needing root. Reports `envThrottled=no`.
#   * Anything else (non-root, no allowance):
#       fail early with a clear message about root being required.
#
# The unthrottled fallback is deliberate: the M35 baseline is a
# well-characterised comparison point. Running M36 unthrottled and
# observing `path=degraded-loopback` confirms the M35 mechanism is
# unchanged; the only way to observe `path=canonical` on every run
# from this probe is with root + a real throttle. On a CI runner
# with root, flip `M36_SETUP_THROTTLE=1` to exercise the canonical
# path.
#
# Platform detection (identical to M32):
#
#   * Linux — `tc qdisc add dev lo root netem rate 100kbit delay 50ms`
#     (single command; unwind is `tc qdisc del dev lo root`).
#     Requires the `sch_netem` kernel module and iproute2.
#
#   * macOS (Darwin) — `dnctl pipe 1 config bw 100Kbit/s delay 50` +
#     an in-memory pf rule `dummynet in/out on lo0 all pipe 1`
#     activated via `pfctl -e`. Unwind flushes the pf state and
#     deletes the dummynet pipe. Requires `dnctl` and `pfctl`
#     (both ship with macOS in /usr/sbin and /sbin).
#
# The throttle parameters (100 Kbit/s, 50 ms) come straight from
# M32 — that config was already validated as producing kernel-level
# backpressure without pushing outside the M32 probe's per-phase
# timeout budget.
#
# # Reliability model
#
# The M35 probe classifies each run's outcome as:
#
#   * canonical         — `remoteDropped > 0n` (M36 target: end-to-end
#                         drop-notice pipeline observed live under
#                         throttle).
#   * degraded-loopback — `remoteDropped == 0n` (unthrottled fallback
#                         or throttle insufficient to force drops).
#
# `M36_ITERATIONS` runs (default 3, matching M35). The script exits
# 0 on any successful run when `M36_CANONICAL_GATE=0`. When the
# throttle actually applied (root + `M36_SETUP_THROTTLE=1`), the
# gate defaults ON with `M36_CANONICAL_MIN=1`: we expect the
# throttle to force `remoteDropped > 0` on at least one iteration,
# and treat "throttle applied but no canonical run" as a
# regression. Under unthrottled fallback the gate is forced OFF —
# the M35 finding says the loopback path can't guarantee drops.
#
# # Exit codes
#
#   0 — probe printed its success line for ALL iterations AND
#       (when gate on) enough iterations observed the canonical
#       path.
#   1 — probe crashed on any iteration, OR gate on and fewer than
#       `M36_CANONICAL_MIN` iterations observed canonical.
#   2 — preflight failure (missing tool, wrong node version, ...)
#   3 — patch canary mismatch (M33 + M34 patches must be applied).
#   4 — zenohd not ready in time.
#   5 — root required for throttle but not available AND
#       unthrottled fallback not enabled (set
#       `M36_ALLOW_UNTHROTTLED=1` to opt in).
#   6 — throttle setup failed (unwind attempted anyway).

set -Eeuo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

: "${ZENOH_WS_PORT:=7467}"
: "${LOG_DIR:=$(mktemp -d -t m36-throttled-stress-e2e-XXXXXX)}"
: "${RUST_LOG:=info,zenoh_transport=warn}"
: "${M36_PROBE_TIMEOUT_S:=180}"
: "${M36_ITERATIONS:=3}"
: "${M36_CANONICAL_MIN:=1}"
# Probe knobs — retuned for throttled loopback. Defaults picked so
# a 100 Kbit/s + 50 ms delay loopback (~12.5 KiB/s effective) has
# time to (a) survive the extended WS handshake, (b) fill the
# router's outbound queue toward the slow subscriber, and (c) let
# the M34 250 ms flush cadence fire enough times to emit at least
# one OAM_DROP_NOTICE.
: "${M36_PUBLISH_DURATION_MS:=12000}"
: "${M36_PUBLISH_RATE:=200}"
: "${M36_PAYLOAD_BYTES:=1024}"
: "${M36_SUB_POLL_SLEEP_MS:=200}"
: "${M36_SUB_STARTUP_MS:=8000}"
: "${M36_THROTTLE_BW:=100Kbit/s}"
: "${M36_THROTTLE_DELAY_MS:=50}"
# Whether to try setting up the throttle. Defaults to 1 iff we're
# running as root; 0 otherwise. The user can override in either
# direction.
if [[ "$(id -u)" == "0" ]]; then
    : "${M36_SETUP_THROTTLE:=1}"
else
    : "${M36_SETUP_THROTTLE:=0}"
fi
: "${M36_ALLOW_UNTHROTTLED:=0}"
# Gate defaults to ON when the throttle will actually apply and OFF
# under unthrottled fallback. This encodes the M36 hypothesis:
# under throttle we EXPECT the canonical path; under unthrottled
# loopback we already know we won't get it (that's the whole
# reason M36 exists). Callers can force either direction by
# setting M36_CANONICAL_GATE explicitly.
if [[ "$M36_SETUP_THROTTLE" == "1" ]] && [[ "$(id -u)" == "0" ]]; then
    : "${M36_CANONICAL_GATE:=1}"
else
    : "${M36_CANONICAL_GATE:=0}"
fi

PKG_DIR="crates/zenoh-wasm-npm-package"

echo "[m36-e2e] repo root:          $REPO_ROOT"
echo "[m36-e2e] package dir:        $PKG_DIR"
echo "[m36-e2e] ws port:            $ZENOH_WS_PORT"
echo "[m36-e2e] publish:            ${M36_PUBLISH_RATE} puts/s x ${M36_PAYLOAD_BYTES} B for ${M36_PUBLISH_DURATION_MS}ms"
echo "[m36-e2e] sub poll sleep:     ${M36_SUB_POLL_SLEEP_MS}ms"
echo "[m36-e2e] sub startup budget: ${M36_SUB_STARTUP_MS}ms"
echo "[m36-e2e] iterations:         ${M36_ITERATIONS} (canonical_min=${M36_CANONICAL_MIN} gate=${M36_CANONICAL_GATE})"
echo "[m36-e2e] throttle bw:        $M36_THROTTLE_BW"
echo "[m36-e2e] throttle delay:     ${M36_THROTTLE_DELAY_MS}ms"
echo "[m36-e2e] setup throttle?     $M36_SETUP_THROTTLE"
echo "[m36-e2e] log dir:            $LOG_DIR"

# ---- (1) preflight ----
echo "[m36-e2e] step 1: preflight"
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

# ---- (1a) root / throttle capability check ----
PLATFORM="$(uname -s)"
THROTTLE_MODE="none"
THROTTLE_DESC="none (unthrottled loopback baseline)"
ENV_THROTTLED="0"
THROTTLE_APPLIED="0"

if [[ "$M36_SETUP_THROTTLE" == "1" ]]; then
    if [[ "$(id -u)" != "0" ]]; then
        echo "[m36-e2e]   root required to set up throttle (currently uid=$(id -u))"
        if [[ "$M36_ALLOW_UNTHROTTLED" == "1" ]]; then
            echo "[m36-e2e]   M36_ALLOW_UNTHROTTLED=1 — falling back to unthrottled baseline"
            M36_SETUP_THROTTLE="0"
            # Gate MUST be off in fallback mode — the M35 finding
            # says we won't get canonical here. If the caller set
            # gate=1 explicitly, honour it (they'll see a red run
            # unless throttle miraculously became available), but
            # emit a warning so the intent is auditable.
            if [[ "${M36_CANONICAL_GATE}" == "1" ]]; then
                echo "[m36-e2e]   WARN: M36_CANONICAL_GATE=1 in unthrottled fallback — will likely fail (matches M35 finding)"
            fi
        else
            echo "[m36-e2e]   set M36_ALLOW_UNTHROTTLED=1 to run the unthrottled baseline instead" >&2
            exit 5
        fi
    fi
fi

if [[ "$M36_SETUP_THROTTLE" == "1" ]]; then
    case "$PLATFORM" in
        Linux)
            command -v tc >/dev/null 2>&1 || {
                echo "[m36-e2e]   MISSING: tc (iproute2) — cannot set up Linux throttle" >&2
                exit 2
            }
            THROTTLE_MODE="tc-netem"
            THROTTLE_DESC="tc netem rate=$M36_THROTTLE_BW delay=${M36_THROTTLE_DELAY_MS}ms on lo"
            ;;
        Darwin)
            command -v dnctl >/dev/null 2>&1 || {
                echo "[m36-e2e]   MISSING: dnctl — cannot set up macOS throttle" >&2
                exit 2
            }
            command -v pfctl >/dev/null 2>&1 || {
                echo "[m36-e2e]   MISSING: pfctl — cannot set up macOS throttle" >&2
                exit 2
            }
            THROTTLE_MODE="pfctl-dnctl"
            THROTTLE_DESC="dnctl pipe 1 bw=$M36_THROTTLE_BW delay=${M36_THROTTLE_DELAY_MS} + pf dummynet on lo0"
            ;;
        *)
            echo "[m36-e2e]   unsupported platform for throttle: $PLATFORM" >&2
            if [[ "$M36_ALLOW_UNTHROTTLED" == "1" ]]; then
                echo "[m36-e2e]   M36_ALLOW_UNTHROTTLED=1 — falling back to unthrottled baseline"
                M36_SETUP_THROTTLE="0"
            else
                exit 2
            fi
            ;;
    esac
fi

if [[ "$M36_SETUP_THROTTLE" != "1" ]]; then
    echo "[m36-e2e]   THROTTLE DISABLED — running M35-equivalent unthrottled baseline"
    echo "[m36-e2e]   under a throttled loopback interface (M36_SETUP_THROTTLE=1 as root)"
    echo "[m36-e2e]   the classification should flip to path=canonical (remoteDropped > 0)"
    echo "[m36-e2e]   as subscriber-mediated backpressure becomes kernel-visible."
fi

# ---- (2) patch canary ----
if [[ "${M36_SKIP_PATCH_CANARY:-0}" == "1" ]]; then
    echo "  patch canary skipped (M36_SKIP_PATCH_CANARY=1)"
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
    echo "  patch canary skipped (upstream/zenoh not initialized; assuming M36_ZENOHD_BIN carries the patch stack)"
fi

# ---- (3) build package ----
echo "[m36-e2e] step 3: build the npm package"
(cd "$PKG_DIR" && npm install --no-audit --no-fund >/dev/null 2>&1 && npm run build) 2>&1 | tail -3

for f in dist/index.js dist/session.js dist/config.js \
         examples/m35-remote-drop-stress-probe.mjs; do
    if [[ ! -f "$PKG_DIR/$f" ]]; then
        echo "  MISSING: $PKG_DIR/$f" >&2
        exit 1
    fi
done
echo "  ok: package built + M35 probe present (reused as-is under throttle)"

# ---- (4) zenohd ----
ZENOHD_BIN="${M36_ZENOHD_BIN:-upstream/zenoh/target/release/zenohd}"
if [[ ! -x "$ZENOHD_BIN" ]]; then
    echo "[m36-e2e] step 4: build zenohd (release)"
    cargo build --release --package zenohd \
        --manifest-path upstream/zenoh/Cargo.toml >&2
else
    echo "[m36-e2e] step 4: zenohd already built ($ZENOHD_BIN)"
fi

# ---- state ----
ZENOHD_PID=""

# ---- throttle apply / unwind helpers ----
setup_throttle_linux() {
    echo "[m36-e2e]   applying tc-netem throttle on lo (rate=$M36_THROTTLE_BW delay=${M36_THROTTLE_DELAY_MS}ms)"
    # netem accepts rate in tc units (kbit / mbit) directly. Strip the
    # trailing '/s' that dnctl requires so tc's parser is happy.
    local tc_rate="${M36_THROTTLE_BW%/s}"
    tc qdisc add dev lo root netem rate "$tc_rate" delay "${M36_THROTTLE_DELAY_MS}ms"
}
unwind_throttle_linux() {
    if [[ "$THROTTLE_APPLIED" == "1" ]]; then
        echo "[m36-e2e]   unwinding tc-netem throttle on lo"
        tc qdisc del dev lo root 2>/dev/null || true
    fi
}
setup_throttle_darwin() {
    echo "[m36-e2e]   applying pfctl+dnctl throttle on lo0 (bw=$M36_THROTTLE_BW delay=${M36_THROTTLE_DELAY_MS}ms)"
    dnctl pipe 1 config bw "$M36_THROTTLE_BW" delay "$M36_THROTTLE_DELAY_MS"
    # Feed pf a dummynet rule that pushes lo0 traffic through pipe 1.
    # We scope to lo0 explicitly so the throttle doesn't affect any
    # concurrent developer traffic; the wasm probe uses ws://127.0.0.1
    # which resolves to lo0.
    echo "dummynet in on lo0 all pipe 1" | pfctl -f -
    echo "dummynet out on lo0 all pipe 1" | pfctl -f - 2>/dev/null || true
    pfctl -e 2>/dev/null || true
}
unwind_throttle_darwin() {
    if [[ "$THROTTLE_APPLIED" == "1" ]]; then
        echo "[m36-e2e]   unwinding pfctl+dnctl throttle on lo0"
        pfctl -F all 2>/dev/null || true
        pfctl -d 2>/dev/null || true
        dnctl pipe delete 1 2>/dev/null || true
    fi
}

setup_throttle() {
    case "$THROTTLE_MODE" in
        tc-netem)    setup_throttle_linux ;;
        pfctl-dnctl) setup_throttle_darwin ;;
        none)        return 0 ;;
    esac
    THROTTLE_APPLIED="1"
    ENV_THROTTLED="1"
}
unwind_throttle() {
    case "$THROTTLE_MODE" in
        tc-netem)    unwind_throttle_linux ;;
        pfctl-dnctl) unwind_throttle_darwin ;;
        none)        return 0 ;;
    esac
}

cleanup() {
    local rc=$?
    if [[ -n "$ZENOHD_PID" ]] && kill -0 "$ZENOHD_PID" 2>/dev/null; then
        echo "[m36-e2e] stopping zenohd pid=$ZENOHD_PID"
        kill "$ZENOHD_PID" 2>/dev/null || true
        wait "$ZENOHD_PID" 2>/dev/null || true
    fi
    unwind_throttle
    echo "[m36-e2e] logs preserved: $LOG_DIR"
    exit "$rc"
}
trap cleanup EXIT INT TERM

# ---- (5a) apply throttle (if configured) ----
if [[ "$THROTTLE_MODE" != "none" ]]; then
    echo "[m36-e2e] step 5a: apply loopback throttle ($THROTTLE_MODE)"
    if ! setup_throttle; then
        echo "[m36-e2e]   throttle setup FAILED" >&2
        exit 6
    fi
    echo "[m36-e2e]   throttle applied: $THROTTLE_DESC"
fi

# ---- (5b) launch zenohd ----
ZENOHD_LOG="$LOG_DIR/zenohd.log"
echo "[m36-e2e] step 5b: start zenohd (ws/127.0.0.1:${ZENOH_WS_PORT})"
# Default config — the M35 landing established that aggressive
# router --cfg TX knobs undermine the probe (control channel starves,
# LOCAL drops spike, remoteDropped stays 0). The M36 hypothesis is
# that kernel-level throttle is sufficient WITHOUT --cfg knobs.
RUST_LOG="$RUST_LOG" "$ZENOHD_BIN" \
    --no-multicast-scouting \
    -l "ws/127.0.0.1:${ZENOH_WS_PORT}" \
    > "$ZENOHD_LOG" 2>&1 &
ZENOHD_PID=$!
echo "[m36-e2e]   zenohd pid=$ZENOHD_PID log=$ZENOHD_LOG"

# Under throttle the ws-bind readiness message can lag a beat; keep
# the M32-style 20 s upper bound.
for _ in $(seq 1 200); do
    if grep -q "Zenoh can be reached at" "$ZENOHD_LOG" 2>/dev/null; then break; fi
    sleep 0.1
done
if ! grep -q "Zenoh can be reached at" "$ZENOHD_LOG"; then
    echo "[m36-e2e] zenohd did not report readiness within 20s"
    tail -30 "$ZENOHD_LOG" || true
    exit 4
fi
echo "[m36-e2e]   zenohd ready"

# ---- (6) run probe xN ----
echo
echo "[m36-e2e] step 6: run M35 stress probe x${M36_ITERATIONS} under $THROTTLE_DESC"
CANONICAL_COUNT=0
DEGRADED_COUNT=0
DROP_TOTALS=()
NOTICE_TOTALS=()
for i in $(seq 1 "$M36_ITERATIONS"); do
    echo
    echo "[m36-e2e]   --- iteration ${i}/${M36_ITERATIONS} ---"
    PROBE_LOG="$LOG_DIR/probe-iter-${i}.log"
    set +e
    ZENOH_WS_URL="ws://127.0.0.1:${ZENOH_WS_PORT}/" \
        M35_KEY="demo/m36/throttled-stress/iter${i}" \
        M35_PUBLISH_DURATION_MS="$M36_PUBLISH_DURATION_MS" \
        M35_PUBLISH_RATE="$M36_PUBLISH_RATE" \
        M35_PAYLOAD_BYTES="$M36_PAYLOAD_BYTES" \
        M35_SUB_POLL_SLEEP_MS="$M36_SUB_POLL_SLEEP_MS" \
        M35_SUB_STARTUP_MS="$M36_SUB_STARTUP_MS" \
        timeout "${M36_PROBE_TIMEOUT_S}" \
        node "$PKG_DIR/examples/m35-remote-drop-stress-probe.mjs" \
        > "$PROBE_LOG" 2>&1
    PROBE_RC=$?
    set -e
    echo "[m36-e2e]   --- probe log tail (iter ${i}) ---"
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
        echo "[m36-e2e]   iter ${i} classification: canonical (remoteDropped=${DROPPED} notices=${NOTICES})"
    else
        DEGRADED_COUNT=$((DEGRADED_COUNT + 1))
        echo "[m36-e2e]   iter ${i} classification: ${PATH_CLASS} (remoteDropped=${DROPPED})"
    fi

    # Brief inter-iteration cooldown so route state fully resets.
    # Under throttle the ws-close + undeclare cascade takes longer;
    # bump from M35's 1 s.
    sleep 2
done

# ---- (7) summary + gate ----
echo
echo "[m36-e2e] step 7: aggregate summary"
echo "  iterations:         ${M36_ITERATIONS}"
echo "  canonical:          ${CANONICAL_COUNT}"
echo "  degraded-loopback:  ${DEGRADED_COUNT}"
echo "  remoteDropped/iter: ${DROP_TOTALS[*]}"
echo "  remoteNotices/iter: ${NOTICE_TOTALS[*]}"
echo "  environment:        envThrottled=${ENV_THROTTLED} throttle=\"${THROTTLE_DESC}\""
echo "  canonical gate:     ${M36_CANONICAL_GATE} (min=${M36_CANONICAL_MIN})"

if [[ "$M36_CANONICAL_GATE" == "1" ]] && [[ $CANONICAL_COUNT -lt $M36_CANONICAL_MIN ]]; then
    echo
    echo "FAIL (gate on): only ${CANONICAL_COUNT}/${M36_ITERATIONS} iterations observed the"
    echo "      canonical path (need >= ${M36_CANONICAL_MIN}). Under a real throttle the"
    echo "      subscriber's slow drain should force the router's outbound queue to fill and"
    echo "      the publisher's remoteDropped counter should bump above zero. If the gate"
    echo "      failed here, either the throttle didn't take effect (check dnctl/tc state),"
    echo "      the M35 probe's params need tuning (raise M36_PUBLISH_RATE, lower"
    echo "      M36_SUB_POLL_SLEEP_MS), or a regression landed in the M33/M34 wire stack."
    exit 1
fi

echo
echo "m36 throttled-stress e2e OK"
if [[ "$ENV_THROTTLED" == "1" && $CANONICAL_COUNT -ge $M36_CANONICAL_MIN ]]; then
    echo "  RESULT: canonical M34 OAM_DROP_NOTICE path REACHED via throttled loopback"
    echo "  ${CANONICAL_COUNT}/${M36_ITERATIONS} iterations observed remoteDropped > 0"
elif [[ "$ENV_THROTTLED" == "1" ]]; then
    echo "  RESULT: throttle applied but ${CANONICAL_COUNT}/${M36_ITERATIONS} canonical"
    echo "          (target: >= ${M36_CANONICAL_MIN}). Kernel-level backpressure did not"
    echo "          force router-side drops on this run — see per-iteration logs."
else
    echo "  RESULT: unthrottled baseline (matches M35 loopback-too-fast finding)"
    echo "  ${CANONICAL_COUNT}/${M36_ITERATIONS} canonical (expected 0 without throttle)"
fi
