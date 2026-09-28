#!/usr/bin/env bash
#
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# Milestone 32 — canonical BlockFirst TX-drain probe via a throttled
# loopback interface.
#
# M31 (docs/milestone-31-wasm-blockfirst.md) observed `path=fanout`
# (ratio=1.00) on unthrottled loopback: subscriber presence made no
# material difference to the timeout rate because the publisher's local
# TX pipeline saturated so fast on loopback that any downstream
# backpressure was invisible. The M32 follow-up hypothesised that under
# a throttled loopback interface, the publisher's outbound WebSocket
# would legitimately fill at the KERNEL level and propagate backpressure
# to the transmission pipeline BEFORE the local queue-1 saturation
# kicks in — and the Phase 1 / Phase 2 ratio should flip if the
# downstream-TX-stall path is real.
#
# This script wraps
# `examples/m32-blockfirst-throttled-probe.mjs` with the platform-
# specific throttle setup + unwind. It supports THREE operating modes:
#
#   * Root + `M32_SETUP_THROTTLE=1` (default when running as root):
#       apply a kernel-level bandwidth cap + delay to the loopback
#       interface, run the probe, unwind the throttle on exit.
#   * Non-root + `M32_ALLOW_UNTHROTTLED=1`:
#       run the probe unthrottled (matches the M31 baseline). Useful
#       for verifying the probe infrastructure works without needing
#       root. Reports `envThrottled=no`.
#   * Anything else (non-root, no allowance):
#       fail early with a clear message about root being required.
#
# The unthrottled fallback is deliberate: the M31 baseline is a
# well-characterised comparison point. Running M32 unthrottled and
# observing `path=fanout` confirms the M31 mechanism is unchanged; the
# only way to observe `path=canonical` from this probe is with root +
# a real throttle. If you land this on a CI runner with root, flip
# `M32_SETUP_THROTTLE=1` to exercise the canonical path.
#
# Platform detection:
#
#   * Linux — `tc qdisc add dev lo root netem rate 100kbit delay 50ms`
#     (single command; unwind is `tc qdisc del dev lo root`). Requires
#     the `sch_netem` kernel module and iproute2.
#
#   * macOS (Darwin) — `dnctl pipe 1 config bw 100Kbit/s delay 50` +
#     an in-memory pf rule `dummynet in from any to any pipe 1`
#     activated via `pfctl -e`. Unwind flushes the pf state and
#     deletes the dummynet pipe. Requires `dnctl` and `pfctl`
#     (both ship with macOS in /usr/sbin and /sbin).
#
# Exit codes:
#   0 — probe printed its success line (path=<canonical|fanout|none>)
#   1 — probe crashed / never printed success line
#   2 — preflight failure (missing tool, wrong node version, ...)
#   3 — patch canary mismatch
#   4 — zenohd not ready in time
#   5 — root required but not available AND unthrottled fallback not
#       enabled (set M32_ALLOW_UNTHROTTLED=1 to opt in)
#   6 — throttle setup failed (unwind attempted anyway)

set -Eeuo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

: "${ZENOH_WS_PORT:=7466}"
: "${LOG_DIR:=$(mktemp -d -t m32-throttle-probe-e2e-XXXXXX)}"
: "${RUST_LOG:=info,zenoh_transport=warn}"
: "${M32_PROBE_TIMEOUT_S:=180}"
: "${M32_BURST:=100}"
: "${M32_PAYLOAD_BYTES:=4096}"
: "${M32_WAIT_BEFORE_DROP_US:=100}"
: "${M32_QUEUE_SIZE:=1}"
: "${M32_BATCH_SIZE:=4096}"
: "${M32_SUB_POLL_SLEEP_MS:=200}"
: "${M32_THROTTLE_BW:=100Kbit/s}"
: "${M32_THROTTLE_DELAY_MS:=50}"
# Whether to try setting up the throttle. Defaults to 1 iff we're
# running as root; 0 otherwise. The user can override in either
# direction.
if [[ "$(id -u)" == "0" ]]; then
    : "${M32_SETUP_THROTTLE:=1}"
else
    : "${M32_SETUP_THROTTLE:=0}"
fi
: "${M32_ALLOW_UNTHROTTLED:=0}"

export M32_BURST
export M32_PAYLOAD_BYTES
export M32_WAIT_BEFORE_DROP_US
export M32_QUEUE_SIZE
export M32_BATCH_SIZE
export M32_SUB_POLL_SLEEP_MS

PKG_DIR="crates/zenoh-wasm-npm-package"

echo "[m32-e2e] repo root:          $REPO_ROOT"
echo "[m32-e2e] package dir:        $PKG_DIR"
echo "[m32-e2e] ws port:            $ZENOH_WS_PORT"
echo "[m32-e2e] burst:              $M32_BURST × $M32_PAYLOAD_BYTES bytes"
echo "[m32-e2e] wait_before_drop:   ${M32_WAIT_BEFORE_DROP_US}µs"
echo "[m32-e2e] queue_size:         $M32_QUEUE_SIZE batches × $M32_BATCH_SIZE bytes"
echo "[m32-e2e] sub poll sleep:     ${M32_SUB_POLL_SLEEP_MS}ms"
echo "[m32-e2e] throttle bw:        $M32_THROTTLE_BW"
echo "[m32-e2e] throttle delay:     ${M32_THROTTLE_DELAY_MS}ms"
echo "[m32-e2e] setup throttle?     $M32_SETUP_THROTTLE"
echo "[m32-e2e] log dir:            $LOG_DIR"

# ---- (1) preflight ----
echo "[m32-e2e] step 1: preflight"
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

if [[ "$M32_SETUP_THROTTLE" == "1" ]]; then
    if [[ "$(id -u)" != "0" ]]; then
        echo "[m32-e2e]   root required to set up throttle (currently uid=$(id -u))"
        if [[ "$M32_ALLOW_UNTHROTTLED" == "1" ]]; then
            echo "[m32-e2e]   M32_ALLOW_UNTHROTTLED=1 — falling back to unthrottled baseline"
            M32_SETUP_THROTTLE="0"
        else
            echo "[m32-e2e]   set M32_ALLOW_UNTHROTTLED=1 to run the unthrottled baseline instead" >&2
            exit 5
        fi
    fi
fi

if [[ "$M32_SETUP_THROTTLE" == "1" ]]; then
    case "$PLATFORM" in
        Linux)
            command -v tc >/dev/null 2>&1 || {
                echo "[m32-e2e]   MISSING: tc (iproute2) — cannot set up Linux throttle" >&2
                exit 2
            }
            THROTTLE_MODE="tc-netem"
            THROTTLE_DESC="tc netem rate=$M32_THROTTLE_BW delay=${M32_THROTTLE_DELAY_MS}ms on lo"
            ;;
        Darwin)
            command -v dnctl >/dev/null 2>&1 || {
                echo "[m32-e2e]   MISSING: dnctl — cannot set up macOS throttle" >&2
                exit 2
            }
            command -v pfctl >/dev/null 2>&1 || {
                echo "[m32-e2e]   MISSING: pfctl — cannot set up macOS throttle" >&2
                exit 2
            }
            THROTTLE_MODE="pfctl-dnctl"
            THROTTLE_DESC="dnctl pipe 1 bw=$M32_THROTTLE_BW delay=${M32_THROTTLE_DELAY_MS} + pf dummynet on lo0"
            ;;
        *)
            echo "[m32-e2e]   unsupported platform for throttle: $PLATFORM" >&2
            if [[ "$M32_ALLOW_UNTHROTTLED" == "1" ]]; then
                echo "[m32-e2e]   M32_ALLOW_UNTHROTTLED=1 — falling back to unthrottled baseline"
                M32_SETUP_THROTTLE="0"
            else
                exit 2
            fi
            ;;
    esac
fi

if [[ "$M32_SETUP_THROTTLE" != "1" ]]; then
    echo "[m32-e2e]   THROTTLE DISABLED — running M31-equivalent unthrottled baseline"
    echo "[m32-e2e]   under a throttled loopback interface (M32_SETUP_THROTTLE=1 as root)"
    echo "[m32-e2e]   the ratio should flip to path=canonical if the downstream-TX-stall"
    echo "[m32-e2e]   path is reachable from wasm."
fi

# ---- (2) patch canary ----
if [[ "${M32_SKIP_PATCH_CANARY:-0}" == "1" ]]; then
    echo "  patch canary skipped (M32_SKIP_PATCH_CANARY=1)"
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
    echo "  patch canary skipped (upstream/zenoh not initialized; assuming M32_ZENOHD_BIN carries the patch stack)"
fi

# ---- (3) build package ----
echo "[m32-e2e] step 3: build the npm package"
(cd "$PKG_DIR" && npm install --no-audit --no-fund >/dev/null 2>&1 && npm run build) 2>&1 | tail -3

for f in dist/index.js dist/session.js dist/config.js \
         examples/m32-blockfirst-throttled-probe.mjs; do
    if [[ ! -f "$PKG_DIR/$f" ]]; then
        echo "  MISSING: $PKG_DIR/$f" >&2
        exit 1
    fi
done
echo "  ok: package built + M32 probe present"

# ---- (4) zenohd ----
ZENOHD_BIN="${M32_ZENOHD_BIN:-upstream/zenoh/target/release/zenohd}"
if [[ ! -x "$ZENOHD_BIN" ]]; then
    echo "[m32-e2e] step 4: build zenohd (release)"
    cargo build --release --package zenohd \
        --manifest-path upstream/zenoh/Cargo.toml >&2
else
    echo "[m32-e2e] step 4: zenohd already built ($ZENOHD_BIN)"
fi

# ---- state ----
ZENOHD_PID=""

# ---- throttle apply / unwind helpers ----
setup_throttle_linux() {
    echo "[m32-e2e]   applying tc-netem throttle on lo (rate=$M32_THROTTLE_BW delay=${M32_THROTTLE_DELAY_MS}ms)"
    # netem accepts rate in tc units (kbit / mbit) directly. Strip the
    # trailing '/s' that dnctl requires so tc's parser is happy.
    local tc_rate="${M32_THROTTLE_BW%/s}"
    tc qdisc add dev lo root netem rate "$tc_rate" delay "${M32_THROTTLE_DELAY_MS}ms"
}
unwind_throttle_linux() {
    if [[ "$THROTTLE_APPLIED" == "1" ]]; then
        echo "[m32-e2e]   unwinding tc-netem throttle on lo"
        tc qdisc del dev lo root 2>/dev/null || true
    fi
}
setup_throttle_darwin() {
    echo "[m32-e2e]   applying pfctl+dnctl throttle on lo0 (bw=$M32_THROTTLE_BW delay=${M32_THROTTLE_DELAY_MS}ms)"
    # dnctl pipe config: bw + delay.
    dnctl pipe 1 config bw "$M32_THROTTLE_BW" delay "$M32_THROTTLE_DELAY_MS"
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
        echo "[m32-e2e]   unwinding pfctl+dnctl throttle on lo0"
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
        echo "[m32-e2e] stopping zenohd pid=$ZENOHD_PID"
        kill "$ZENOHD_PID" 2>/dev/null || true
        wait "$ZENOHD_PID" 2>/dev/null || true
    fi
    unwind_throttle
    echo "[m32-e2e] logs preserved: $LOG_DIR"
    exit "$rc"
}
trap cleanup EXIT INT TERM

# ---- (5) apply throttle (if configured) ----
if [[ "$THROTTLE_MODE" != "none" ]]; then
    echo "[m32-e2e] step 5a: apply loopback throttle ($THROTTLE_MODE)"
    if ! setup_throttle; then
        echo "[m32-e2e]   throttle setup FAILED" >&2
        exit 6
    fi
    echo "[m32-e2e]   throttle applied: $THROTTLE_DESC"
fi

# ---- (5b) launch zenohd ----
ZENOHD_LOG="$LOG_DIR/zenohd.log"
echo "[m32-e2e] step 5b: start zenohd (ws/127.0.0.1:${ZENOH_WS_PORT})"
RUST_LOG="$RUST_LOG" "$ZENOHD_BIN" \
    --no-multicast-scouting \
    -l "ws/127.0.0.1:${ZENOH_WS_PORT}" \
    > "$ZENOHD_LOG" 2>&1 &
ZENOHD_PID=$!
echo "[m32-e2e]   zenohd pid=$ZENOHD_PID log=$ZENOHD_LOG"

for _ in $(seq 1 200); do
    if grep -q "Zenoh can be reached at" "$ZENOHD_LOG" 2>/dev/null; then break; fi
    sleep 0.1
done
if ! grep -q "Zenoh can be reached at" "$ZENOHD_LOG"; then
    echo "[m32-e2e] zenohd did not report readiness within 20s"
    tail -30 "$ZENOHD_LOG" || true
    exit 4
fi
echo "[m32-e2e]   zenohd ready"

# ---- (6) run probe ----
echo
echo "[m32-e2e] step 6: run m32 probe (envThrottled=$ENV_THROTTLED)"
PROBE_LOG="$LOG_DIR/probe.log"
set +e
ZENOH_WS_URL="ws://127.0.0.1:${ZENOH_WS_PORT}/" \
    M32_ENV_THROTTLED="$ENV_THROTTLED" \
    M32_THROTTLE_DESC="$THROTTLE_DESC" \
    timeout "${M32_PROBE_TIMEOUT_S}" \
    node "$PKG_DIR/examples/m32-blockfirst-throttled-probe.mjs" \
    > "$PROBE_LOG" 2>&1
PROBE_RC=$?
set -e
echo "[m32-e2e]   --- probe log ---"
tail -100 "$PROBE_LOG"

if [[ $PROBE_RC -ne 0 ]] || ! grep -q "m32-blockfirst-throttled-probe OK:" "$PROBE_LOG"; then
    echo "FAIL: m32 probe rc=$PROBE_RC (see $PROBE_LOG)"
    exit 1
fi

OK_LINE="$(grep -m1 "m32-blockfirst-throttled-probe OK:" "$PROBE_LOG")"
PATH_CLASS="$(echo "$OK_LINE" | sed -n 's/.*path=\([a-z]*\).*/\1/p')"
RATIO="$(echo "$OK_LINE" | sed -n 's/.*ratio=\([^ ]*\) .*/\1/p')"
echo
echo "m32 throttle-probe e2e OK"
echo "  ${OK_LINE}"
echo "  environment: envThrottled=$ENV_THROTTLED throttle=\"$THROTTLE_DESC\""
echo "  path classification: ${PATH_CLASS} (ratio=${RATIO})"
if [[ "$ENV_THROTTLED" == "1" && "$PATH_CLASS" == "canonical" ]]; then
    echo "  RESULT: canonical BlockFirst TX-drain path REACHED via throttled loopback"
elif [[ "$ENV_THROTTLED" == "1" ]]; then
    echo "  RESULT: throttle applied but path=$PATH_CLASS — publisher-local pipeline"
    echo "          still dominates even under kernel-level backpressure"
else
    echo "  RESULT: unthrottled baseline (matches M31 methodology)"
fi
