#!/usr/bin/env bash
#
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# Milestone 19 — N-browser WebRTC MESH end-to-end reproducer.
#
# What this script proves:
#   N INDEPENDENT Chromium headless windows pair up pairwise via a Node
#   WebSocket signalling server (N-peer extension of the M8 protocol),
#   each browser establishes N-1 direct RTCDataChannels to every other
#   peer, opens a Zenoh session in peer mode (patch 0021) with the
#   full mesh of endpoints in its config, and every browser both
#   publishes on `demo/m19/<peerId>` AND subscribes to `demo/m19/**`.
#   Success: every browser observes samples from every OTHER peer.
#
# Composes:
#   * M7 link-webrtc component (unchanged), built for wasm32-wasip2.
#   * Session component (unchanged), composed with link-webrtc via
#     wac plug into `target/m8/session-webrtc.wasm` (reused from M8).
#   * M19 harness (crates/zenoh-wasm-m19-webrtc-mesh-demo/) with the
#     N-peer signalling server + Map<peerId, RTCPeerConnection> driver.
#
# Prints on success:
#   `mesh session roundtrip OK: N browsers, each received samples from N-1 peers`
#   `webrtc mesh session roundtrip OK (N browsers, K distinct-source observations)`
#
# Environment variables (all optional):
#   * CHROME_BINARY   — path to code-signed Chrome (default:
#                       /Applications/Google Chrome.app/Contents/MacOS/Google Chrome)
#   * MESH_SIZE       — number of peers (default 3).
#   * M19_TIMEOUT_MS  — overall orchestrator timeout (default 240000).
#   * M19_COUNT       — samples-per-peer (default 5).
#   * ICE_SERVERS_JSON — RTCIceServer JSON array (default = []).

set -Eeuo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

: "${LOG_DIR:=$(mktemp -d -t m19-e2e-XXXXXX)}"
: "${CHROME_BINARY:=/Applications/Google Chrome.app/Contents/MacOS/Google Chrome}"
: "${MESH_SIZE:=3}"
: "${M19_TIMEOUT_MS:=240000}"
: "${M19_COUNT:=5}"

export CHROME_BINARY MESH_SIZE M19_TIMEOUT_MS M19_COUNT

echo "[m19-e2e] repo root:      $REPO_ROOT"
echo "[m19-e2e] chrome:         $CHROME_BINARY"
echo "[m19-e2e] mesh size:      $MESH_SIZE"
echo "[m19-e2e] sample count:   $M19_COUNT (per peer)"
echo "[m19-e2e] log dir:        $LOG_DIR"

# ---- (1) preflight ----
echo "[m19-e2e] step 1/5: preflight"
for tool in cargo cargo-component wasm-tools node; do
    if ! command -v "$tool" >/dev/null 2>&1; then
        echo "  MISSING: $tool" >&2
        exit 2
    fi
    echo "  ok: $tool"
done
if ! command -v jco >/dev/null 2>&1; then
    JCO_CMD=(npx --yes @bytecodealliance/jco)
    echo "  jco not on PATH; using npx"
else
    JCO_CMD=(jco)
    echo "  ok: jco ($(jco --version 2>&1 | head -1))"
fi
if ! command -v wac >/dev/null 2>&1; then
    echo "  MISSING: wac (cargo install wac-cli)" >&2
    exit 2
fi
echo "  ok: wac"
if [[ ! -x "$CHROME_BINARY" ]]; then
    echo "  MISSING: Chrome at $CHROME_BINARY" >&2
    exit 2
fi
CHROME_VERSION="$("$CHROME_BINARY" --version 2>&1)"
echo "  ok: chrome ($CHROME_VERSION)"

NODE_MAJOR="$(node -e 'console.log(process.versions.node.split(".")[0])')"
if [[ "$NODE_MAJOR" -lt 22 ]]; then
    echo "  MISSING: Node.js >= 22" >&2
    exit 2
fi
echo "  ok: node ($NODE_MAJOR)"

# ---- (2) patch canary ----
if ! grep -q "external_link_registry" upstream/zenoh/zenoh/src/api/builders/session.rs 2>/dev/null; then
    echo "  patches 0001..0026 not applied (patch 0019 canary missing)" >&2
    echo "  apply with: for p in patches/00*.patch; do git -C upstream/zenoh apply \"\$p\"; done" >&2
    exit 3
fi
echo "  ok: patch canary present"

# ---- (3) build wasm bundles (reuse M8's output) ----
WEBRTC_CRATE="crates/zenoh-wasm-link-webrtc-component"
WEBRTC_WASM="${WEBRTC_CRATE}/target/wasm32-wasip1/release/zenoh_wasm_link_webrtc_component.wasm"
SESSION_CRATE="crates/zenoh-wasm-session-component"
SESSION_WASM="${SESSION_CRATE}/target/wasm32-wasip1/release/zenoh_wasm_session_component.wasm"
echo "[m19-e2e] step 3/5: build webrtc + session components (cargo incremental)"
cargo component build --release --target wasm32-wasip2 \
    --manifest-path "${WEBRTC_CRATE}/Cargo.toml" >&2
cargo component build --release --target wasm32-wasip2 \
    --manifest-path "${SESSION_CRATE}/Cargo.toml" >&2
mkdir -p target/m8
COMPOSED_WASM="target/m8/session-webrtc.wasm"
wac plug "$SESSION_WASM" --plug "$WEBRTC_WASM" -o "$COMPOSED_WASM"
echo "[m19-e2e]   composed session-webrtc: $(wc -c < "$COMPOSED_WASM" | tr -d ' ') bytes"

# ---- (4) jco transpile ----
JS_OUT="crates/zenoh-wasm-m8-webrtc-two-browser-demo/js-out"
rm -rf "$JS_OUT"
echo "[m19-e2e] step 4/5: jco transpile (--async-mode jspi)"
"${JCO_CMD[@]}" transpile "$WEBRTC_WASM" \
    -o "$JS_OUT" \
    --name link-webrtc \
    --async-mode jspi \
    --async-imports 'zenoh:host/webrtc@0.1.0#[method]data-channel.recv' \
    --async-exports 'zenoh:runtime/link-network@0.1.0#connect' \
    --async-exports 'zenoh:runtime/link@0.1.0#[method]link.read' \
    --async-exports 'zenoh:runtime/link@0.1.0#[method]link.write' \
    --async-exports 'zenoh:runtime/link@0.1.0#[method]link.close' \
    --async-exports 'zenoh:runtime/link@0.1.0#[method]link.mtu' \
    --async-exports 'zenoh:runtime/link@0.1.0#[method]link.local-address' \
    --async-exports 'zenoh:runtime/link@0.1.0#[method]link.remote-address' \
    --async-exports 'zenoh:runtime/link@0.1.0#[method]link.reliability' \
    --async-exports 'zenoh:runtime/link@0.1.0#[method]link.framing' \
    --map 'zenoh:host/webrtc=../host-impl/webrtc.js' 2>&1 | tail -5
"${JCO_CMD[@]}" transpile "$COMPOSED_WASM" \
    -o "$JS_OUT" \
    --name session-webrtc \
    --async-mode jspi \
    --async-imports 'zenoh:host/webrtc@0.1.0#[method]data-channel.recv' \
    --async-exports 'zenoh:runtime/session@0.1.0#open' \
    --async-exports 'zenoh:runtime/session@0.1.0#[method]session.put' \
    --async-exports 'zenoh:runtime/session@0.1.0#[method]session.subscribe' \
    --async-exports 'zenoh:runtime/session@0.1.0#[method]session.close' \
    --async-exports 'zenoh:runtime/session@0.1.0#[method]session.pump' \
    --async-exports 'zenoh:runtime/session@0.1.0#[method]subscription.next-sample' \
    --async-exports 'zenoh:runtime/session@0.1.0#[method]subscription.close' \
    --map 'zenoh:host/webrtc=../host-impl/webrtc.js' 2>&1 | tail -5

# ---- (5) run orchestrator ----
ORCH_LOG="$LOG_DIR/orchestrator.log"
echo "[m19-e2e] step 5/5: orchestrator (${MESH_SIZE}× Chrome headless via CDP)"
set +e
node crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/orchestrator.mjs 2>&1 | tee "$ORCH_LOG"
ORCH_RC=${PIPESTATUS[0]}
set -e

EXPECT="mesh session roundtrip OK: ${MESH_SIZE} browsers, each received samples from $((MESH_SIZE - 1)) peers"
if [[ $ORCH_RC -eq 0 ]] && grep -q "$EXPECT" "$ORCH_LOG"; then
    echo
    echo "$EXPECT"
    echo "[m19-e2e] logs preserved: $LOG_DIR"
    exit 0
fi

echo "FAIL: orchestrator exit=$ORCH_RC"
echo "--- orchestrator log tail ---"
tail -120 "$ORCH_LOG" || true
echo "[m19-e2e] logs preserved: $LOG_DIR"
exit "$ORCH_RC"
