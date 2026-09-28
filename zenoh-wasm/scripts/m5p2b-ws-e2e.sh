#!/usr/bin/env bash
#
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# Milestone 5 Phase 2b-ws — turnkey reproducer for the browser
# WebSocket link component end-to-end round-trip. Assembles:
#
#   1. Build the component (cargo component build → wasm32-wasip2).
#   2. Transpile it (jco transpile with --map for the bespoke
#      zenoh:host/websocket import).
#   3. npm install the `ws` package (Node.js WebSocket server for the
#      echo peer). Idempotent — a subsequent run skips if node_modules/
#      is already populated.
#   4. Launch geckodriver in the background.
#   5. Run the Node.js orchestrator that spawns the WS echo server,
#      spawns a static HTTP server serving the harness/HTML, and
#      drives Firefox headless via W3C WebDriver over
#      http://127.0.0.1:4444.
#   6. Assert the orchestrator prints "ws-browser link roundtrip OK".
#   7. Tear geckodriver down on exit.
#
# See docs/milestone-5-p2b-ws-browser-component.md for the design
# record and the browser-runtime plumbing rationale.
#
# Prerequisites (checked at startup, fails loudly if missing):
#   - cargo, cargo-component, wasm-tools, jco (npm i -g @bytecodealliance/jco)
#   - geckodriver on PATH (`brew install geckodriver` on macOS)
#   - Firefox installed at a standard location (auto-detected;
#     macOS: /Applications/Firefox.app, Linux: firefox on PATH)
#   - Node.js ≥ 18 (for global fetch and top-level await)

set -Eeuo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

CRATE_DIR="crates/zenoh-wasm-link-ws-browser-component"
WASM_PATH="${CRATE_DIR}/target/wasm32-wasip1/release/zenoh_wasm_link_ws_browser_component.wasm"
: "${GECKODRIVER_PORT:=4444}"
: "${GECKODRIVER:=$(command -v geckodriver || true)}"

# ---- Preflight ----
echo "[m5p2b-ws] preflight"
for tool in cargo cargo-component wasm-tools jco node npm; do
    if ! command -v "$tool" >/dev/null 2>&1; then
        # jco is often installed via npx; give a friendlier error there.
        if [[ "$tool" == "jco" ]]; then
            echo "  jco not on PATH; will use 'npx @bytecodealliance/jco'"
            continue
        fi
        echo "  MISSING: $tool" >&2
        exit 2
    fi
    echo "  ok: $tool ($($tool --version 2>&1 | head -1))"
done
if [[ -z "$GECKODRIVER" ]]; then
    echo "  MISSING: geckodriver on PATH" >&2
    echo "  install with 'brew install geckodriver' (macOS) or from https://github.com/mozilla/geckodriver/releases" >&2
    exit 2
fi
echo "  ok: geckodriver ($GECKODRIVER)"

# ---- (1) Build the component ----
echo "[m5p2b-ws] step 1/6: build component (cargo component build --release)"
cargo component build --release \
    --manifest-path "${CRATE_DIR}/Cargo.toml" \
    --target wasm32-wasip2 \
    >&2

if [[ ! -f "$WASM_PATH" ]]; then
    echo "  build did not produce $WASM_PATH" >&2
    exit 3
fi
WASM_SIZE=$(wc -c < "$WASM_PATH" | tr -d ' ')
echo "  built: $WASM_PATH ($WASM_SIZE bytes)"

# ---- (2) Transpile with jco ----
echo "[m5p2b-ws] step 2/6: jco transpile (with --map for zenoh:host/websocket)"
JS_OUT="${CRATE_DIR}/js-out"
rm -rf "$JS_OUT"
# --map path is resolved relative to the OUTPUT directory (js-out/),
# so ../host-impl/websocket.js reaches our JS reference impl.
JCO_BIN="$(command -v jco || true)"
if [[ -z "$JCO_BIN" ]]; then
    JCO_CMD=(npx --yes @bytecodealliance/jco)
else
    JCO_CMD=("$JCO_BIN")
fi
"${JCO_CMD[@]}" transpile "$WASM_PATH" \
    -o "$JS_OUT" \
    --name link-ws-browser \
    --map 'zenoh:host/websocket=../host-impl/websocket.js' \
    2>&1 | tail -20

# ---- (3) npm install ws ----
echo "[m5p2b-ws] step 3/6: npm install ws (skipped if node_modules exists)"
if [[ ! -d "${CRATE_DIR}/node_modules/ws" ]]; then
    (cd "$CRATE_DIR" && npm install --no-save --no-audit --no-fund --no-progress ws >&2)
fi
echo "  ok: ws installed"

# ---- (4) launch geckodriver ----
GECKO_LOG="$(mktemp -t m5p2b-gecko.XXXXXX)"
echo "[m5p2b-ws] step 4/6: start geckodriver (log: $GECKO_LOG)"
"$GECKODRIVER" --port "$GECKODRIVER_PORT" --log warn >"$GECKO_LOG" 2>&1 &
GECKO_PID=$!

cleanup() {
    local rc=$?
    if kill -0 "$GECKO_PID" 2>/dev/null; then
        echo "[m5p2b-ws] stopping geckodriver (pid=$GECKO_PID)"
        kill "$GECKO_PID" 2>/dev/null || true
        wait "$GECKO_PID" 2>/dev/null || true
    fi
    echo "[m5p2b-ws] logs preserved: $GECKO_LOG"
    exit "$rc"
}
trap cleanup EXIT INT TERM

# Wait up to 5s for geckodriver's HTTP endpoint to accept connections.
for _ in $(seq 1 50); do
    if curl -sf "http://127.0.0.1:${GECKODRIVER_PORT}/status" >/dev/null 2>&1; then
        break
    fi
    sleep 0.1
done
if ! curl -sf "http://127.0.0.1:${GECKODRIVER_PORT}/status" >/dev/null 2>&1; then
    echo "  geckodriver did not become ready within 5s" >&2
    echo "  --- last log lines ---"
    tail -30 "$GECKO_LOG" || true
    exit 4
fi
echo "  ok: geckodriver ready on port $GECKODRIVER_PORT"

# ---- (5) & (6) run the orchestrator ----
echo "[m5p2b-ws] step 5/6: orchestrator (echo server + HTTP server + Firefox)"
ORCH_LOG="$(mktemp -t m5p2b-orch.XXXXXX)"
set +e
GECKODRIVER_URL="http://127.0.0.1:${GECKODRIVER_PORT}" \
    node "${CRATE_DIR}/harness/orchestrator.mjs" 2>&1 | tee "$ORCH_LOG"
ORCH_RC=${PIPESTATUS[0]}
set -e

echo "[m5p2b-ws] step 6/6: verify outcome (orchestrator exit=$ORCH_RC)"
if [[ $ORCH_RC -eq 0 ]] && grep -q "ws-browser link roundtrip OK" "$ORCH_LOG"; then
    echo
    echo "ws-browser link roundtrip OK"
    exit 0
fi

echo "FAIL: orchestrator exit=$ORCH_RC, log=$ORCH_LOG"
exit "$ORCH_RC"
