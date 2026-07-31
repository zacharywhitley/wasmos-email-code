#!/usr/bin/env bash
#
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# Milestone 9 / patch 0021 — two-browser WebRTC SESSION-level round-trip
# reproducer.
#
# What this script proves:
#   Two INDEPENDENT Chromium headless windows pair up via a Node
#   WebSocket signalling server, complete a WebRTC handshake, register
#   the resulting RTCDataChannel with the M7 link-webrtc component,
#   and drive a real Zenoh SESSION-level pub/sub round-trip in peer
#   mode — with NO router process in the data path. Once ICE + DTLS +
#   SCTP complete, the byte round-trip goes strictly between the two
#   browsers over the RTCDataChannel; the signalling server is unused.
#
# What patch 0021 unblocks:
#   Prior to patch 0021, upstream Zenoh's wasm `start_peer` bailed
#   with "Peer mode is not supported on wasm targets; use client mode",
#   and client mode over a duplex link deadlocks the Init/Open FSM
#   (both peers call open_link, both send InitSyn, neither sends
#   InitAck). Patch 0021 (a) enables wasm peer-mode's connect side
#   with pre-registered external links; (b) adds a wasm-side accept
#   entry point (`TransportManager::accept_external_endpoints`) that
#   drains links registered under `listen.endpoints.peer` and routes
#   them into `accept_link`, giving one browser the responder role
#   for the FSM handshake. The M9 driver applies role B = responder
#   asymmetrically via `listen.endpoints`.
#
# Composes:
#   * The M7 link-webrtc component (unchanged), built for wasm32-wasip2
#     via cargo-component.
#   * The session component (unchanged), composed with link-webrtc via
#     wac plug into target/m8/session-webrtc.wasm.
#   * The M8 harness (crates/zenoh-wasm-m8-webrtc-two-browser-demo/)
#     with the driver.js session-mode block updated for asymmetric role
#     config (see patch 0021 landing doc).
#
# Prints:
#   * "webrtc link roundtrip OK (two browsers)"  — link-level reproducer
#   * "session roundtrip OK (two browsers)"       — session-level (M9)
#
# Environment variables (all optional):
#   * CHROME_BINARY   — path to code-signed Chrome (default:
#                       /Applications/Google Chrome.app/Contents/MacOS/Google Chrome)
#   * M9_TIMEOUT_MS   — overall orchestrator timeout (default 120000).
#   * M9_SKIP_LINK    — set to "1" to skip the link-level warmup and go
#                       straight to session-level.

set -Eeuo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

: "${LOG_DIR:=$(mktemp -d -t m9-e2e-XXXXXX)}"
: "${CHROME_BINARY:=/Applications/Google Chrome.app/Contents/MacOS/Google Chrome}"
: "${M9_TIMEOUT_MS:=120000}"
: "${M9_SKIP_LINK:=0}"

export CHROME_BINARY

echo "[m9-e2e] repo root:        $REPO_ROOT"
echo "[m9-e2e] chrome:           $CHROME_BINARY"
echo "[m9-e2e] log dir:          $LOG_DIR"

# --------------------------------------------------------------------
# (1) Optional link-level warmup — reuses the M8 link path unchanged.
#     Skipped if M9_SKIP_LINK=1. Purpose: catch environmental issues
#     (Chrome, JSPI, jco) before spending build time on the session
#     component + wac plug pipeline.
# --------------------------------------------------------------------
if [[ "$M9_SKIP_LINK" != "1" ]]; then
    echo
    echo "[m9-e2e] ============================================"
    echo "[m9-e2e] PART 1 / 2  —  link-level (via M8 script)"
    echo "[m9-e2e] ============================================"
    M8_LEVEL=link M8_TIMEOUT_MS="$M9_TIMEOUT_MS" bash "$REPO_ROOT/scripts/m8-webrtc-two-browser-e2e.sh"
else
    echo "[m9-e2e] link-level warmup skipped (M9_SKIP_LINK=1)"
fi

# --------------------------------------------------------------------
# (2) Session-level: run the M8 script with M8_LEVEL=session. That
#     script:
#       * builds the link-webrtc + session components,
#       * runs `wac plug` to compose target/m8/session-webrtc.wasm,
#       * jco-transpiles both,
#       * spawns two Chrome instances,
#       * asserts "session roundtrip OK (two browsers)".
# --------------------------------------------------------------------
echo
echo "[m9-e2e] ============================================"
echo "[m9-e2e] PART 2 / 2  —  session-level (M9, patch 0021)"
echo "[m9-e2e] ============================================"
M8_LEVEL=session M8_TIMEOUT_MS="$M9_TIMEOUT_MS" bash "$REPO_ROOT/scripts/m8-webrtc-two-browser-e2e.sh"

echo
echo "webrtc session roundtrip OK (two browsers)"
echo "[m9-e2e] logs preserved: $LOG_DIR"
