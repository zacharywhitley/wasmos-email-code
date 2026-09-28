#!/usr/bin/env bash
#
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# Milestone 24-probe — empirical `faceClosed` DropReason probe e2e.
#
# Runs `examples/m24-faceclosed-probe.mjs` against a live zenohd. The
# probe is best-effort: naturally winning the `Weak<TransportUnicast
# Trait>` upgrade race on loopback is timing-sensitive (see the
# example header for the full caveat). What we ALWAYS verify:
#
#   1. m24-faceclosed-probe.mjs runs to completion and prints
#      `m24-faceclosed-probe OK:` — the shape of putStats().
#      dropsByReason is what the wrapper claims (all 5 slots
#      addressable) and the probe drove the intended teardown
#      pattern without wrapper-level errors.
#   2. The observed `faceClosed=<N>` value is reported to stdout for
#      the caller to inspect. `<N>` may be 0 on a healthy laptop —
#      this is documented as advisory, not a failure.
#
# Optional strict mode: set `M24_REQUIRE_HIT=1` to hard-fail when
# faceClosed=0. Off by default because the loopback race is not
# reliably reproducible; see docs/milestone-24-probe-doc.md for the
# rationale.
#
# Exit codes:
#   0 — probe ran cleanly (regardless of faceClosed value, unless
#       M24_REQUIRE_HIT=1)
#   1 — probe reported FAIL / non-zero exit, or strict mode + zero
#       hits
#   2 — preflight failure
#   3 — patch state incorrect
#   4 — zenohd not ready in time

set -Eeuo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

: "${ZENOH_WS_PORT:=7462}"
: "${LOG_DIR:=$(mktemp -d -t m24-faceclosed-probe-e2e-XXXXXX)}"
: "${RUST_LOG:=info,zenoh_transport=warn}"

# Probe tuning knobs — thread-through to the mjs.
: "${M24_ROUNDS:=5}"
: "${M24_WARMUP_PUTS:=10}"
: "${M24_RACE_PUTS:=100}"
: "${M24_SETTLE_MS:=500}"
# Strict mode: require faceClosed > 0 for exit 0. Off by default.
: "${M24_REQUIRE_HIT:=0}"

export M24_ROUNDS M24_WARMUP_PUTS M24_RACE_PUTS M24_SETTLE_MS

ZENOH_WS_URL="ws://127.0.0.1:${ZENOH_WS_PORT}/"
export ZENOH_WS_URL

PKG_DIR="crates/zenoh-wasm-npm-package"

echo "[m24-e2e] repo root:          $REPO_ROOT"
echo "[m24-e2e] package dir:        $PKG_DIR"
echo "[m24-e2e] zenoh ws url:       $ZENOH_WS_URL"
echo "[m24-e2e] log dir:            $LOG_DIR"
echo "[m24-e2e] probe knobs:        rounds=$M24_ROUNDS warmupPuts=$M24_WARMUP_PUTS racePuts=$M24_RACE_PUTS settleMs=$M24_SETTLE_MS"
echo "[m24-e2e] strict mode:        M24_REQUIRE_HIT=$M24_REQUIRE_HIT"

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

# ---- (2) patch canary (patch 0030 canary — send_push_with_reason) ----
if [[ "${M24_SKIP_PATCH_CANARY:-0}" == "1" ]]; then
    echo "  patch canary skipped (M24_SKIP_PATCH_CANARY=1)"
elif [[ -f upstream/zenoh/zenoh/src/net/primitives/mux.rs ]]; then
    if ! grep -q "send_push_with_reason" upstream/zenoh/zenoh/src/net/primitives/mux.rs; then
        echo "  patch 0030 not applied (send_push_with_reason canary missing)" >&2
        exit 3
    fi
    echo "  ok: patch 0030 canary present (send_push_with_reason)"
else
    echo "  patch canary skipped (upstream/zenoh not initialized; assuming M24_ZENOHD_BIN carries the patch stack)"
fi

# ---- (3) build package ----
echo "[m24-e2e] step 3: build the npm package"
(cd "$PKG_DIR" && npm install --no-audit --no-fund >/dev/null 2>&1 && npm run build) 2>&1 | tail -3

for f in dist/index.js dist/session.js examples/m24-faceclosed-probe.mjs; do
    if [[ ! -f "$PKG_DIR/$f" ]]; then
        echo "  MISSING: $PKG_DIR/$f" >&2
        exit 1
    fi
done
echo "  ok: package built + M24 probe present"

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

# ---- Phase A: run the probe ----
echo
echo "[m24-e2e] phase A: faceClosed empirical probe"
P_LOG="$LOG_DIR/m24-faceclosed-probe.log"
set +e
node "$PKG_DIR/examples/m24-faceclosed-probe.mjs" > "$P_LOG" 2>&1
P_RC=$?
set -e
echo "[m24-e2e]   --- probe log tail ---"
tail -40 "$P_LOG"
if [[ $P_RC -ne 0 ]] || ! grep -q "m24-faceclosed-probe OK:" "$P_LOG"; then
    echo "FAIL: phase A rc=$P_RC (see $P_LOG)"
    exit 1
fi
OK_LINE="$(grep "m24-faceclosed-probe OK:" "$P_LOG" | tail -1)"
echo "[m24-e2e]   ${OK_LINE}"

# Extract faceClosed value from the OK line. The format is
# `faceClosed=<bigint>` — we strip the trailing `n` (bigint literal
# suffix) and anything after the token.
FACE_CLOSED="$(printf '%s\n' "$OK_LINE" | sed -n 's/.*faceClosed=\([0-9]*\)n\{0,1\}.*/\1/p')"
if [[ -z "$FACE_CLOSED" ]]; then
    echo "FAIL: could not parse faceClosed value from OK line"
    exit 1
fi
echo "[m24-e2e]   observed faceClosed=$FACE_CLOSED"

if [[ "$FACE_CLOSED" == "0" ]]; then
    if [[ "$M24_REQUIRE_HIT" == "1" ]]; then
        echo "FAIL: strict mode (M24_REQUIRE_HIT=1) and faceClosed=0"
        exit 1
    fi
    echo "[m24-e2e]   ADVISORY: faceClosed=0 on this run. The Weak-upgrade"
    echo "[m24-e2e]   race is timing-sensitive on loopback — see the probe"
    echo "[m24-e2e]   header + docs/milestone-24-probe-doc.md for the caveat."
fi

echo
echo "m24 faceclosed probe e2e OK"
echo
echo "  ${OK_LINE}"
