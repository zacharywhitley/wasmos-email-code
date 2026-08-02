#!/usr/bin/env bash
#
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# Milestone 38 — Phase 1 NAT impl (STUN reflexive-address discovery)
# end-to-end reproducer.
#
# What this script proves:
#
#   * The orchestrator queries the configured STUN server (default
#     stun.l.google.com:19302) BEFORE launching browser peers, logs
#     the discovered public IP, and threads the value through as a
#     URL param to every browser.
#
#   * The signalling server records the peer's advertised
#     `publicAddress` at WS-upgrade time and exposes the per-peer
#     entries under `/status`'s `roster.<token>.<peerId>.publicAddress`
#     field.
#
#   * At least one peer in the running mesh reaches the assertion
#     window with a non-null `publicAddress` in the sig-server's
#     live roster.
#
# The script does NOT re-verify the full m19 mesh end-to-end (that's
# `scripts/m19-webrtc-mesh-e2e.sh`'s job); it just runs a small
# 2-peer mesh with STUN enabled and polls `/status` until the
# assertion resolves.
#
# Environment variables (all optional):
#   * CHROME_BINARY          — path to Chrome (default: macOS Chrome.app)
#   * MESH_SIZE              — number of peers (default 2, minimum 2)
#   * M19_TIMEOUT_MS         — orchestrator overall timeout (default 90000)
#   * M19_STUN_SERVERS       — CSV of STUN host:port
#                              (default `stun.l.google.com:19302`)
#   * M19_STUN_TIMEOUT_MS    — per-STUN-server timeout (default 3000)
#   * M19_STUN_DISABLED      — set '1' to skip STUN (asserts fallback
#                              — every peer's publicAddress==null)
#   * M38_ASSERT_TIMEOUT_MS  — how long to poll /status for the
#                              publicAddress condition (default 30000)
#
# Prints on success (STUN enabled):
#   `m38 STUN reflexive-address discovery OK: peer <id> publicAddress=<host>:<port>`
#
# Prints on success (STUN disabled — fallback path):
#   `m38 STUN fallback OK: all N peers registered publicAddress=null`
#
# Preconditions:
#   * Full m19 build (patches, cargo-component, jco transpile) must
#     already have run — this script does NOT rebuild. Run
#     `scripts/m19-webrtc-mesh-e2e.sh` at least once beforehand OR
#     rely on cached wasm output at target/m8/session-webrtc.wasm.

set -Eeuo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

: "${LOG_DIR:=$(mktemp -d -t m38-nat-phase1-XXXXXX)}"
: "${CHROME_BINARY:=/Applications/Google Chrome.app/Contents/MacOS/Google Chrome}"
: "${MESH_SIZE:=2}"
: "${M19_TIMEOUT_MS:=90000}"
: "${M19_COUNT:=3}"
: "${M38_ASSERT_TIMEOUT_MS:=30000}"

if [[ "$MESH_SIZE" -lt 2 ]]; then
    echo "[m38-e2e] MESH_SIZE must be >= 2 (got $MESH_SIZE)" >&2
    exit 2
fi

export CHROME_BINARY MESH_SIZE M19_TIMEOUT_MS M19_COUNT

echo "[m38-e2e] repo root:            $REPO_ROOT"
echo "[m38-e2e] chrome:               $CHROME_BINARY"
echo "[m38-e2e] mesh size:            $MESH_SIZE"
echo "[m38-e2e] STUN servers:         ${M19_STUN_SERVERS:-stun.l.google.com:19302 (default)}"
echo "[m38-e2e] STUN disabled:        ${M19_STUN_DISABLED:-0}"
echo "[m38-e2e] STUN timeout ms:      ${M19_STUN_TIMEOUT_MS:-3000 (default)}"
echo "[m38-e2e] assert timeout ms:    $M38_ASSERT_TIMEOUT_MS"
echo "[m38-e2e] log dir:              $LOG_DIR"

# ---- (1) preflight ----
echo "[m38-e2e] step 1/4: preflight"
for tool in node; do
    if ! command -v "$tool" >/dev/null 2>&1; then
        echo "  MISSING: $tool" >&2
        exit 2
    fi
    echo "  ok: $tool"
done
if [[ ! -x "$CHROME_BINARY" ]]; then
    echo "  MISSING: Chrome at $CHROME_BINARY" >&2
    exit 2
fi
echo "  ok: chrome"

COMPOSED_WASM="target/m8/session-webrtc.wasm"
JS_OUT="crates/zenoh-wasm-m8-webrtc-two-browser-demo/js-out"
if [[ ! -f "$COMPOSED_WASM" ]]; then
    echo "  MISSING: $COMPOSED_WASM — run scripts/m19-webrtc-mesh-e2e.sh first" >&2
    exit 2
fi
if [[ ! -d "$JS_OUT" ]]; then
    echo "  MISSING: $JS_OUT — run scripts/m19-webrtc-mesh-e2e.sh first" >&2
    exit 2
fi
echo "  ok: prebuilt wasm + js-out"

# ---- (2) standalone STUN client smoke ----
echo "[m38-e2e] step 2/4: standalone STUN client smoke"
STUN_SMOKE_LOG="$LOG_DIR/stun-smoke.log"
set +e
node -e '
import("./crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/stun-client.mjs").then(async (m) => {
    const res = await m.discoverPublicAddressFromEnv(process.env, (msg) => console.error("[stun]", msg));
    console.log(JSON.stringify(res));
});
' 2>&1 | tee "$STUN_SMOKE_LOG"
STUN_RC=${PIPESTATUS[0]}
set -e
if [[ $STUN_RC -ne 0 ]]; then
    echo "FAIL: STUN client smoke exited $STUN_RC" >&2
    exit "$STUN_RC"
fi
echo "  ok: STUN client smoke"

# ---- (3) run orchestrator ----
echo "[m38-e2e] step 3/4: launch orchestrator ($MESH_SIZE headless Chromes)"
ORCH_LOG="$LOG_DIR/orchestrator.log"
# Fix the sig port so the assertion loop below can poll /status
# without needing to parse the ephemeral value from the log.
export M19_SIG_PORT="${M19_SIG_PORT:-9988}"

set +e
node crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/orchestrator.mjs > "$ORCH_LOG" 2>&1 &
ORCH_PID=$!
set -e

cleanup() {
    if kill -0 "$ORCH_PID" 2>/dev/null; then
        kill "$ORCH_PID" 2>/dev/null || true
        sleep 1
        kill -9 "$ORCH_PID" 2>/dev/null || true
    fi
}
trap cleanup EXIT

# ---- (4) poll sig-server /status for the publicAddress assertion ----
echo "[m38-e2e] step 4/4: poll sig-server /status for publicAddress assertion"
DEADLINE=$(( $(date +%s%N) / 1000000 + M38_ASSERT_TIMEOUT_MS ))
STATUS_URL="http://127.0.0.1:${M19_SIG_PORT}/status"

# Wait for sig-server to be up.
for _ in $(seq 1 100); do
    if curl -sf -o /dev/null "$STATUS_URL"; then
        break
    fi
    sleep 0.2
done
if ! curl -sf -o /dev/null "$STATUS_URL"; then
    echo "FAIL: sig-server never came up at $STATUS_URL"
    echo "--- orchestrator log tail ---"
    tail -80 "$ORCH_LOG" || true
    exit 1
fi
echo "  sig-server up at $STATUS_URL"

# Poll roster until at least one peer has a publicAddress or timeout.
LAST_STATUS="{}"
while :; do
    NOW=$(( $(date +%s%N) / 1000000 ))
    if [[ "$NOW" -gt "$DEADLINE" ]]; then
        break
    fi
    LAST_STATUS="$(curl -sf "$STATUS_URL" || echo '{}')"
    # Parse the roster tree with node for JSON safety (jq may not be
    # present on all dev machines). Emit one line per peer:
    #   token  peerId  publicAddress-json
    node -e '
    let body = "";
    process.stdin.on("data", (c) => body += c);
    process.stdin.on("end", () => {
        try {
            const j = JSON.parse(body);
            const roster = j.roster || {};
            for (const [token, peers] of Object.entries(roster)) {
                for (const [peerId, entry] of Object.entries(peers)) {
                    console.log(`${token}\t${peerId}\t${JSON.stringify(entry.publicAddress || null)}`);
                }
            }
        } catch (_) {}
    });
    ' <<<"$LAST_STATUS" > "$LOG_DIR/last-roster.tsv"
    if [[ -s "$LOG_DIR/last-roster.tsv" ]]; then
        break
    fi
    sleep 0.5
done

if [[ ! -s "$LOG_DIR/last-roster.tsv" ]]; then
    echo "FAIL: sig-server /status roster never populated within ${M38_ASSERT_TIMEOUT_MS}ms"
    echo "--- last /status body ---"
    echo "$LAST_STATUS" | head -60
    echo "--- orchestrator log tail ---"
    tail -80 "$ORCH_LOG" || true
    exit 1
fi

echo "  sig-server /status roster snapshot:"
sed 's/^/    /' "$LOG_DIR/last-roster.tsv"

# Assertion. When STUN is disabled we expect EVERY peer to have
# publicAddress: null (the fallback path); otherwise we expect AT
# LEAST ONE peer to have a non-null publicAddress.
DISABLED="${M19_STUN_DISABLED:-0}"
NON_NULL_COUNT=$(awk -F'\t' '$3 != "null" && $3 != "" { c++ } END { print c+0 }' "$LOG_DIR/last-roster.tsv")
TOTAL_COUNT=$(wc -l < "$LOG_DIR/last-roster.tsv" | tr -d ' ')

echo "  m38: peers seen=$TOTAL_COUNT, publicAddress non-null=$NON_NULL_COUNT"

if [[ "$DISABLED" == "1" ]]; then
    if [[ "$NON_NULL_COUNT" -gt 0 ]]; then
        echo "FAIL: STUN disabled but $NON_NULL_COUNT peer(s) advertised a publicAddress"
        exit 1
    fi
    echo
    echo "m38 STUN fallback OK: all $TOTAL_COUNT peers registered publicAddress=null"
    echo "[m38-e2e] logs preserved: $LOG_DIR"
    exit 0
fi

if [[ "$NON_NULL_COUNT" -lt 1 ]]; then
    echo "FAIL: STUN enabled but no peer advertised a publicAddress"
    echo "--- orchestrator log tail ---"
    tail -80 "$ORCH_LOG" || true
    exit 1
fi

FIRST_LINE="$(awk -F'\t' '$3 != "null" && $3 != "" { print; exit }' "$LOG_DIR/last-roster.tsv")"
FIRST_PEER="$(printf '%s' "$FIRST_LINE" | awk -F'\t' '{ print $2 }')"
FIRST_ADDR="$(printf '%s' "$FIRST_LINE" | awk -F'\t' '{ print $3 }')"
echo
echo "m38 STUN reflexive-address discovery OK: peer $FIRST_PEER publicAddress=$FIRST_ADDR"
echo "[m38-e2e] logs preserved: $LOG_DIR"
exit 0
