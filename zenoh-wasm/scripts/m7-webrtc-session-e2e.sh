#!/usr/bin/env bash
#
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# Milestone 7 — browser WebRTC link round-trip reproducer.
#
# Composes:
#   * The Milestone 7 webrtc link component
#     (crates/zenoh-wasm-link-webrtc-component/) built for
#     wasm32-wasip2 via cargo-component.
#   * jco transpile with --async-mode jspi so the JSPI-aware host-
#     impl (host-impl/webrtc.js) can suspend the guest at recv().
#   * ONE Firefox headless instance via geckodriver + W3C WebDriver,
#     which pairs two in-browser RTCPeerConnections directly (no
#     signalling server needed for a same-window pairing — see
#     docs/milestone-7-webrtc-transport.md §retro for why the two-
#     browser + signalling design was replaced).
#
# Prints "webrtc link roundtrip OK" on success. Round-trip flow:
# in-browser peer A writes a payload, peer B (also in the same
# browser, over a real RTCDataChannel) reads it, echoes it back, and
# peer A verifies the echo.
#
# Prerequisites (checked at startup):
#   * cargo, cargo-component, wasm-tools
#   * jco (npm i -g @bytecodealliance/jco, or via npx)
#   * geckodriver on PATH
#   * Firefox 141+ installed (JSPI requires it enabled via
#     javascript.options.wasm_js_promise_integration, which the
#     orchestrator sets through moz:firefoxOptions.prefs)
#   * Node.js ≥ 18 (fetch + TLA); no --experimental-wasm-jspi needed
#     for the orchestrator (wasm runs inside Firefox, not Node)
#
# Steps:
#   1. Preflight tools
#   2. Assume patches 0001..0019 applied to upstream/zenoh (canary check)
#   3. Build webrtc component (wasm32-wasip2)
#   4. jco transpile with --async-mode jspi + --async-imports +
#      --async-exports
#   5. Launch geckodriver
#   6. Run Node orchestrator: one Firefox headless session + static HTTP
#   7. Assert "webrtc link roundtrip OK"

set -Eeuo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

: "${GECKODRIVER_PORT:=4444}"
: "${GECKODRIVER:=$(command -v geckodriver || true)}"
: "${LOG_DIR:=$(mktemp -d -t m7-e2e-XXXXXX)}"

export GECKODRIVER_URL="http://127.0.0.1:${GECKODRIVER_PORT}"

echo "[m7-e2e] repo root:        $REPO_ROOT"
echo "[m7-e2e] geckodriver:      $GECKODRIVER_URL"
echo "[m7-e2e] log dir:          $LOG_DIR"

# ---- (1) preflight ----
echo "[m7-e2e] step 1/7: preflight"
for tool in cargo cargo-component wasm-tools node; do
    if ! command -v "$tool" >/dev/null 2>&1; then
        echo "  MISSING: $tool" >&2
        exit 2
    fi
    echo "  ok: $tool"
done
if ! command -v jco >/dev/null 2>&1; then
    echo "  jco not on PATH; will use 'npx @bytecodealliance/jco'"
    JCO_CMD=(npx --yes @bytecodealliance/jco)
else
    JCO_CMD=(jco)
    echo "  ok: jco ($(jco --version 2>&1 | head -1))"
fi
if [[ -z "$GECKODRIVER" ]]; then
    echo "  MISSING: geckodriver on PATH" >&2
    exit 2
fi
echo "  ok: geckodriver ($GECKODRIVER)"

# ---- (2) patch state ----
# M7 does not add a new patch; the deepest patch is 0019.
if ! grep -q "external_link_registry" upstream/zenoh/zenoh/src/api/builders/session.rs 2>/dev/null; then
    echo "  patches 0001..0019 not applied (patch 0019 canary missing)" >&2
    echo "  apply with: for p in patches/00*.patch; do git -C upstream/zenoh apply \"\$p\"; done" >&2
    exit 3
fi
echo "  ok: patch 0019 canary present"

# ---- (3) build webrtc component ----
WEBRTC_CRATE="crates/zenoh-wasm-link-webrtc-component"
WEBRTC_WASM="${WEBRTC_CRATE}/target/wasm32-wasip1/release/zenoh_wasm_link_webrtc_component.wasm"
if [[ ! -f "$WEBRTC_WASM" ]]; then
    echo "[m7-e2e] step 3/7: build webrtc component"
    cargo component build --release --target wasm32-wasip2 \
        --manifest-path "${WEBRTC_CRATE}/Cargo.toml" >&2
else
    echo "[m7-e2e] step 3/7: webrtc component already built"
fi
echo "[m7-e2e]   webrtc: $WEBRTC_WASM ($(wc -c < "$WEBRTC_WASM" | tr -d ' ') bytes)"

echo "[m7-e2e]   webrtc component imports/exports:"
wasm-tools component wit "$WEBRTC_WASM" 2>&1 | grep -E "^  (import|export)" | sed 's/^/    /'

# ---- (4) jco transpile with JSPI ----
JS_OUT="crates/zenoh-wasm-m7-webrtc-demo/js-out"
rm -rf "$JS_OUT"
echo "[m7-e2e] step 4/7: jco transpile (--async-mode jspi)"
# Same flag shape as M5 P5:
#   --async-mode jspi:  WebAssembly.Suspending on imports + .promising
#     on exports.
#   --async-imports:    recv is the sync-hostile WIT import that must
#     suspend the wasm until data arrives on the data channel.
#   --async-exports:    every guest export that transitively reaches
#     recv is a promising boundary. link.read is the direct ancestor;
#     the rest are also promising for symmetry.
#   --map:              resolve zenoh:host/webrtc to the JS reference
#     impl. Path is relative to js-out/.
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
    --map 'zenoh:host/webrtc=../host-impl/webrtc.js' 2>&1 | tail -10

# ---- (5) launch geckodriver ----
GECKO_LOG="$LOG_DIR/geckodriver.log"
echo "[m7-e2e] step 5/7: start geckodriver"
"$GECKODRIVER" --port "$GECKODRIVER_PORT" --log warn > "$GECKO_LOG" 2>&1 &
GECKO_PID=$!
echo "[m7-e2e]   geckodriver pid=$GECKO_PID log=$GECKO_LOG"

cleanup() {
    local rc=$?
    if kill -0 "${GECKO_PID:-}" 2>/dev/null; then
        echo "[m7-e2e] stopping geckodriver (pid=$GECKO_PID)"
        kill "$GECKO_PID" 2>/dev/null || true
        wait "$GECKO_PID" 2>/dev/null || true
    fi
    echo "[m7-e2e] logs preserved: $LOG_DIR"
    exit "$rc"
}
trap cleanup EXIT INT TERM

for _ in $(seq 1 50); do
    if curl -sf "http://127.0.0.1:${GECKODRIVER_PORT}/status" >/dev/null 2>&1; then
        break
    fi
    sleep 0.1
done
if ! curl -sf "http://127.0.0.1:${GECKODRIVER_PORT}/status" >/dev/null 2>&1; then
    echo "  geckodriver did not become ready within 5s" >&2
    tail -30 "$GECKO_LOG" || true
    exit 5
fi
echo "  ok: geckodriver ready on port $GECKODRIVER_PORT"

# ---- (6) run orchestrator ----
ORCH_LOG="$LOG_DIR/orchestrator.log"
echo "[m7-e2e] step 6/7: orchestrator (Firefox headless, JSPI enabled)"
set +e
GECKODRIVER_URL="$GECKODRIVER_URL" \
    node crates/zenoh-wasm-m7-webrtc-demo/harness/orchestrator.mjs 2>&1 | tee "$ORCH_LOG"
ORCH_RC=${PIPESTATUS[0]}
set -e

# ---- (7) verify ----
echo "[m7-e2e] step 7/7: verify outcome (orchestrator exit=$ORCH_RC)"
if [[ $ORCH_RC -eq 0 ]] && grep -q "webrtc link roundtrip OK" "$ORCH_LOG"; then
    echo
    echo "webrtc link roundtrip OK"
    exit 0
fi

echo "FAIL: orchestrator exit=$ORCH_RC"
echo "--- orchestrator log tail ---"
tail -80 "$ORCH_LOG" || true
exit "$ORCH_RC"
