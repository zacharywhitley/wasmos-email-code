#!/usr/bin/env bash
#
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# Milestone 16-b — router-in-browser (session-level pub/sub between
# two independent Chromium browsers over a direct WebRTC RTCDataChannel,
# with NO native router in the middle).
#
# What this script proves:
#   Two INDEPENDENT Chromium headless windows pair up via a Node
#   WebSocket signalling server, complete a WebRTC handshake, register
#   the RTCDataChannel with the M7 link-webrtc component, open a Zenoh
#   session in peer mode (via patch 0021), and then A publishes 25
#   samples on `demo/m16b/echo` while B subscribes on `demo/m16b/**`.
#   Samples flow through the wasm-side routing tables — no zenohd, no
#   TCP, just the direct browser-to-browser DataChannel.
#
# What M16-b unblocks beyond M9 (patch 0021):
#   * Patch 0021 got two wasm peers to `session opened`. The Init/Open
#     FSM converged over the DataChannel, but sample propagation stalled
#     because the wasm TX/RX loops on the ZRuntime pool never got polled
#     (H4/H8 blocker).
#   * M15 (patch 0025 + wake injection at host-impl/websocket.js) fixed
#     the same class of blocker for cross-session pub/sub over WebSocket.
#     Patch 0025 is transport-agnostic (yields inside upstream
#     `read_loop`/`write_loop`); wake injection needed to be extended
#     to WebRTC too because the WebRTC recv is JSPI-suspending.
#   * M16-b adds the wake injection to `host-impl/webrtc.js` (mirror of
#     M15's `host-impl/websocket.js`) and wires a persistent pump loop
#     into the M8 driver via the `session.pump` export (patch 0022 +
#     0023 architecture, same as npm-package `Session.startPump`).
#
# Composes:
#   * M7 link-webrtc component (unchanged), built for wasm32-wasip2.
#   * Session component (unchanged), composed with link-webrtc via
#     wac plug into `target/m8/session-webrtc.wasm`.
#   * M8 harness (`crates/zenoh-wasm-m8-webrtc-two-browser-demo/`) with
#     the M16-b `roundtripn` assert mode and pump wiring.
#
# Prints on success:
#   `webrtc session roundtrip OK (two browsers, N/25 samples received in Xms)`
#
# Environment variables (all optional):
#   * CHROME_BINARY   — path to code-signed Chrome (default:
#                       /Applications/Google Chrome.app/Contents/MacOS/Google Chrome)
#   * M16B_TIMEOUT_MS — overall orchestrator timeout (default 180000).
#   * M16B_COUNT      — publisher sends this many samples (default 25).
#   * M16B_MIN        — subscriber must observe at least this many
#                       (default = M16B_COUNT).
#   * M16B_SKIP_LINK  — set to "1" to skip the link-level warmup.
#   * ZENOH_WAKE_INTERVAL_MS — override the wake interval (default
#                       800 ms in host-impl/webrtc.js).

set -Eeuo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

: "${LOG_DIR:=$(mktemp -d -t m16b-e2e-XXXXXX)}"
: "${CHROME_BINARY:=/Applications/Google Chrome.app/Contents/MacOS/Google Chrome}"
: "${M16B_TIMEOUT_MS:=180000}"
: "${M16B_COUNT:=25}"
: "${M16B_MIN:=$M16B_COUNT}"
: "${M16B_SKIP_LINK:=0}"

export CHROME_BINARY

echo "[m16b-e2e] repo root:        $REPO_ROOT"
echo "[m16b-e2e] chrome:           $CHROME_BINARY"
echo "[m16b-e2e] sample count:     $M16B_COUNT (min pass: $M16B_MIN)"
echo "[m16b-e2e] log dir:          $LOG_DIR"

# --------------------------------------------------------------------
# (1) Optional link-level warmup — smoke-checks Chrome + JSPI + jco
#     transpile before spending build time on the session component.
# --------------------------------------------------------------------
if [[ "$M16B_SKIP_LINK" != "1" ]]; then
    echo
    echo "[m16b-e2e] ============================================"
    echo "[m16b-e2e] PART 1 / 2  —  link-level (via M8 script)"
    echo "[m16b-e2e] ============================================"
    M8_LEVEL=link M8_TIMEOUT_MS="$M16B_TIMEOUT_MS" bash "$REPO_ROOT/scripts/m8-webrtc-two-browser-e2e.sh"
else
    echo "[m16b-e2e] link-level warmup skipped (M16B_SKIP_LINK=1)"
fi

# --------------------------------------------------------------------
# (2) Session-level round-trip with N samples. Reuses the M8 script
#     under M9_ASSERT=roundtripn — that assert mode enables the M16-b
#     publisher/subscriber loop and the orchestrator's M16B_RESULT
#     grep in the subscriber log.
# --------------------------------------------------------------------
echo
echo "[m16b-e2e] ============================================"
echo "[m16b-e2e] PART 2 / 2  —  session-level roundtrip (M16-b)"
echo "[m16b-e2e]              wake-injection + pump; N=$M16B_COUNT"
echo "[m16b-e2e] ============================================"
M8_LEVEL=session \
M8_TIMEOUT_MS="$M16B_TIMEOUT_MS" \
M9_ASSERT=roundtripn \
M16B_COUNT="$M16B_COUNT" \
M16B_MIN="$M16B_MIN" \
    bash "$REPO_ROOT/scripts/m8-webrtc-two-browser-e2e.sh"

# Success line is emitted by the m8 orchestrator (with the observed
# count already included). Print a summary line here too so the outer
# scripts have a distinct sentinel.
echo
echo "[m16b-e2e] logs preserved: $LOG_DIR"
echo "[m16b-e2e] DONE"
