#!/usr/bin/env bash
#
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# Milestone 5 Phase 5 — browser session round-trip.
#
# Composes the Phase 4 session component with the Phase 2b ws-browser
# link component via `wac plug`, transpiles the result via jco with
# --async-mode jspi, drives it in a Firefox headless browser through
# geckodriver, and completes a full Zenoh pub/sub round-trip against a
# live zenohd via the browser WebSocket transport.
#
# See docs/milestone-5-p5-browser-session.md for the design/landing
# record and the JSPI adoption note (Phase 4 forewarning (c)
# resolution).
#
# Prerequisites (checked at startup):
#   * cargo, cargo-component, rustup with wasm32-wasip2 target
#   * wac (cargo install wac-cli, or from BA releases)
#   * jco (npm i -g @bytecodealliance/jco, or via npx)
#   * geckodriver on PATH
#   * Firefox installed (macOS: /Applications/Firefox.app; Linux: firefox on PATH)
#   * Node.js ≥ 18 (for global fetch + top-level await)
#
# Steps:
#   1. Preflight tools
#   2. Assume patches 0001..0019 applied to upstream/zenoh (Phase 4
#      script does the same; not re-applied here).
#   3. Build zenohd (release, default features — transport_ws is in
#      the default feature set).
#   4. Build session-component + ws-browser-component (wasm32-wasip2)
#   5. wac plug: session + ws-browser -> target/m5p5/session-ws-browser.wasm
#   6. jco transpile with --async-mode jspi + --async-imports
#      'zenoh:host/websocket@0.1.0#[method]socket.recv'
#   7. Launch zenohd listening on ws/127.0.0.1:${ZENOH_WS_PORT}
#   8. Launch geckodriver
#   9. Run Node orchestrator that serves the harness and drives Firefox
#  10. Assert "session roundtrip OK" in the orchestrator output
#  11. Teardown

set -Eeuo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

: "${ZENOH_WS_PORT:=7448}"
: "${GECKODRIVER_PORT:=4444}"
: "${GECKODRIVER:=$(command -v geckodriver || true)}"
: "${RUST_LOG:=info,zenoh_transport=debug}"
: "${LOG_DIR:=$(mktemp -d -t m5p5-e2e-XXXXXX)}"

ZENOH_WS_URL="ws://127.0.0.1:${ZENOH_WS_PORT}/"
export ZENOH_WS_URL GECKODRIVER_URL="http://127.0.0.1:${GECKODRIVER_PORT}"

echo "[m5p5-e2e] repo root:        $REPO_ROOT"
echo "[m5p5-e2e] zenoh ws url:     $ZENOH_WS_URL"
echo "[m5p5-e2e] geckodriver:      $GECKODRIVER_URL"
echo "[m5p5-e2e] log dir:          $LOG_DIR"

# ---- (1) preflight ----
echo "[m5p5-e2e] step 1/11: preflight"
for tool in cargo cargo-component wasm-tools wac node npm; do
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
# Not re-applying — assumed already applied. If not, run
# `for p in patches/00*.patch; do git -C upstream/zenoh apply "$p"; done`.
# Fail loudly if a canary patch is missing.
if ! grep -q "external_link_registry" upstream/zenoh/zenoh/src/api/builders/session.rs 2>/dev/null; then
    echo "  patches 0001..0019 not applied (patch 0019 canary missing)" >&2
    echo "  apply with: for p in patches/00*.patch; do git -C upstream/zenoh apply \"\$p\"; done" >&2
    exit 3
fi
echo "  ok: patch 0019 canary present"

# ---- (3) build zenohd ----
ZENOHD_BIN="upstream/zenoh/target/release/zenohd"
if [[ ! -x "$ZENOHD_BIN" ]]; then
    echo "[m5p5-e2e] step 3/11: build zenohd (release)"
    cargo build --release --package zenohd \
        --manifest-path upstream/zenoh/Cargo.toml >&2
else
    echo "[m5p5-e2e] step 3/11: zenohd already built, skipping"
fi

# ---- (4) build components ----
WS_BROWSER_WASM="crates/zenoh-wasm-link-ws-browser-component/target/wasm32-wasip1/release/zenoh_wasm_link_ws_browser_component.wasm"
SESSION_WASM="crates/zenoh-wasm-session-component/target/wasm32-wasip1/release/zenoh_wasm_session_component.wasm"

if [[ ! -f "$WS_BROWSER_WASM" ]]; then
    echo "[m5p5-e2e] step 4a/11: build ws-browser component"
    cargo component build --release --target wasm32-wasip2 \
        --manifest-path crates/zenoh-wasm-link-ws-browser-component/Cargo.toml >&2
fi
echo "[m5p5-e2e]   ws-browser: $WS_BROWSER_WASM ($(wc -c < "$WS_BROWSER_WASM" | tr -d ' ') bytes)"

if [[ ! -f "$SESSION_WASM" ]]; then
    echo "[m5p5-e2e] step 4b/11: build session component"
    cargo component build --release --target wasm32-wasip2 \
        --manifest-path crates/zenoh-wasm-session-component/Cargo.toml >&2
fi
echo "[m5p5-e2e]   session   : $SESSION_WASM ($(wc -c < "$SESSION_WASM" | tr -d ' ') bytes)"

# ---- (5) wac plug composition ----
COMPOSED_DIR="target/m5p5"
COMPOSED_WASM="${COMPOSED_DIR}/session-ws-browser.wasm"
mkdir -p "$COMPOSED_DIR"
echo "[m5p5-e2e] step 5/11: wac plug -> $COMPOSED_WASM"
wac plug "$SESSION_WASM" \
    --plug "$WS_BROWSER_WASM" \
    -o "$COMPOSED_WASM"
echo "[m5p5-e2e]   composed: $(wc -c < "$COMPOSED_WASM" | tr -d ' ') bytes"

# Show the composed imports as a sanity check.
echo "[m5p5-e2e]   composed imports/exports:"
wasm-tools component wit "$COMPOSED_WASM" 2>&1 | sed -n '/^world root/,/^}/p' | sed -n 's/^  \(import [^;]*\);/    \1/p;s/^  \(export [^;]*\);/    \1/p'

# ---- (6) jco transpile with JSPI ----
JS_OUT="crates/zenoh-wasm-m5p5-browser-session-demo/js-out"
rm -rf "$JS_OUT"
echo "[m5p5-e2e] step 6/11: jco transpile (--async-mode jspi)"
# --async-mode jspi: enables WebAssembly.Suspending on imports and
#   WebAssembly.promising on exports (see Phase 4 forewarning (c)
#   resolution in docs/milestone-5-p5-browser-session.md).
# --async-imports: recv is the sync-hostile WIT import — it needs to
#   suspend the wasm until data arrives.
# --async-exports: every guest export that transitively reaches recv
#   must be a promising boundary; a suspend without a promising
#   ancestor traps. Marking all session methods is the safe superset.
"${JCO_CMD[@]}" transpile "$COMPOSED_WASM" \
    -o "$JS_OUT" \
    --name session-browser \
    --async-mode jspi \
    --async-imports 'zenoh:host/websocket@0.1.0#[method]socket.recv' \
    --async-exports 'zenoh:runtime/session@0.1.0#open' \
    --async-exports 'zenoh:runtime/session@0.1.0#[method]session.put' \
    --async-exports 'zenoh:runtime/session@0.1.0#[method]session.subscribe' \
    --async-exports 'zenoh:runtime/session@0.1.0#[method]session.close' \
    --async-exports 'zenoh:runtime/session@0.1.0#[method]subscription.next-sample' \
    --async-exports 'zenoh:runtime/session@0.1.0#[method]subscription.close' \
    --map 'zenoh:host/websocket=../host-impl/websocket.js' 2>&1 | tail -5

# ---- (7) launch zenohd ----
ZENOHD_LOG="$LOG_DIR/zenohd.log"
echo "[m5p5-e2e] step 7/11: start zenohd (listen ws/127.0.0.1:${ZENOH_WS_PORT})"
RUST_LOG="$RUST_LOG" "$ZENOHD_BIN" \
    --no-multicast-scouting \
    -l "ws/127.0.0.1:${ZENOH_WS_PORT}" \
    > "$ZENOHD_LOG" 2>&1 &
ZENOHD_PID=$!
echo "[m5p5-e2e]   zenohd pid=$ZENOHD_PID log=$ZENOHD_LOG"

# ---- (8) launch geckodriver ----
GECKO_LOG="$LOG_DIR/geckodriver.log"
echo "[m5p5-e2e] step 8/11: start geckodriver"
"$GECKODRIVER" --port "$GECKODRIVER_PORT" --log warn > "$GECKO_LOG" 2>&1 &
GECKO_PID=$!
echo "[m5p5-e2e]   geckodriver pid=$GECKO_PID log=$GECKO_LOG"

cleanup() {
    local rc=$?
    if kill -0 "${GECKO_PID:-}" 2>/dev/null; then
        echo "[m5p5-e2e] stopping geckodriver (pid=$GECKO_PID)"
        kill "$GECKO_PID" 2>/dev/null || true
        wait "$GECKO_PID" 2>/dev/null || true
    fi
    if kill -0 "${ZENOHD_PID:-}" 2>/dev/null; then
        echo "[m5p5-e2e] stopping zenohd (pid=$ZENOHD_PID)"
        kill "$ZENOHD_PID" 2>/dev/null || true
        wait "$ZENOHD_PID" 2>/dev/null || true
    fi
    echo "[m5p5-e2e] logs preserved: $LOG_DIR"
    exit "$rc"
}
trap cleanup EXIT INT TERM

# Wait for zenohd
for _ in $(seq 1 100); do
    if grep -q "Zenoh can be reached at" "$ZENOHD_LOG" 2>/dev/null; then break; fi
    sleep 0.1
done
if ! grep -q "Zenoh can be reached at" "$ZENOHD_LOG"; then
    echo "[m5p5-e2e] zenohd did not report readiness within 10s"
    tail -30 "$ZENOHD_LOG" || true
    exit 4
fi
echo "[m5p5-e2e]   zenohd ready"

# Wait for geckodriver
for _ in $(seq 1 50); do
    if curl -sf "http://127.0.0.1:${GECKODRIVER_PORT}/status" >/dev/null 2>&1; then break; fi
    sleep 0.1
done
if ! curl -sf "http://127.0.0.1:${GECKODRIVER_PORT}/status" >/dev/null 2>&1; then
    echo "[m5p5-e2e] geckodriver did not become ready within 5s"
    tail -30 "$GECKO_LOG" || true
    exit 5
fi
echo "[m5p5-e2e]   geckodriver ready"

# ---- (9) run orchestrator ----
ORCH_LOG="$LOG_DIR/orchestrator.log"
echo "[m5p5-e2e] step 9/11: orchestrator (Firefox headless, JSPI enabled)"
set +e
GECKODRIVER_URL="$GECKODRIVER_URL" ZENOH_WS_URL="$ZENOH_WS_URL" \
    node crates/zenoh-wasm-m5p5-browser-session-demo/harness/orchestrator.mjs 2>&1 | tee "$ORCH_LOG"
ORCH_RC=${PIPESTATUS[0]}
set -e

# ---- (10) verify ----
echo "[m5p5-e2e] step 10/11: verify outcome (orchestrator exit=$ORCH_RC)"
if [[ $ORCH_RC -eq 0 ]] && grep -q "session roundtrip OK" "$ORCH_LOG"; then
    echo
    echo "--- zenohd handshake events ---"
    grep -E "InitSyn|InitAck|OpenSyn|OpenAck|New transport opened|closing|early eof" "$ZENOHD_LOG" || true
    echo
    echo "session roundtrip OK"
    exit 0
fi

echo "FAIL: orchestrator exit=$ORCH_RC"
echo "--- orchestrator log tail ---"
tail -60 "$ORCH_LOG" || true
echo "--- zenohd log tail ---"
tail -40 "$ZENOHD_LOG" || true
exit "$ORCH_RC"
