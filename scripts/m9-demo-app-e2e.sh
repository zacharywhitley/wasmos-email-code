#!/usr/bin/env bash
#
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# Milestone 9 — demo-consumer-app end-to-end reproducer.
#
# Boots the full presence-board stack (zenohd + N publishers + static
# server) via the orchestrator, drives Firefox headless via
# geckodriver to open the page, waits for the browser to render at
# least one presence tile, and prints
#   demo-consumer-app roundtrip OK
#
# Prerequisites (checked at startup):
#   * cargo (to build zenohd)
#   * Node.js ≥ 22.4 (JSPI + global WebSocket)
#   * npm
#   * geckodriver + Firefox (macOS: /Applications/Firefox.app; Linux: firefox on PATH)
#
# Exit codes:
#   0 — all checks passed
#   1 — a driver reported failure
#   2 — preflight failure
#   3 — patch state incorrect
#   4 — orchestrator or zenohd never reached readiness

set -Eeuo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

: "${WS_PORT:=7455}"
: "${HTTP_PORT:=8091}"
: "${USERS:=3}"
: "${RATE_HZ:=2}"
: "${GECKODRIVER_PORT:=4446}"
: "${GECKODRIVER:=$(command -v geckodriver || true)}"
: "${LOG_DIR:=$(mktemp -d -t m9-demo-app-e2e-XXXXXX)}"
: "${RUST_LOG:=info}"
: "${MIN_TILES:=1}"          # assert at least this many tiles
: "${OVERALL_TIMEOUT_S:=90}" # e2e wall-clock cap

WS_URL="ws://127.0.0.1:${WS_PORT}/"
DEMO_DIR="crates/zenoh-wasm-demo-consumer-app"
PKG_DIR="crates/zenoh-wasm-npm-package"

echo "[m9-e2e] repo root:   $REPO_ROOT"
echo "[m9-e2e] demo dir:    $DEMO_DIR"
echo "[m9-e2e] ws port:     $WS_PORT ($WS_URL)"
echo "[m9-e2e] http port:   $HTTP_PORT"
echo "[m9-e2e] users:       $USERS at ${RATE_HZ} Hz"
echo "[m9-e2e] min tiles:   $MIN_TILES"
echo "[m9-e2e] log dir:     $LOG_DIR"

# ---- (1) preflight ----
echo "[m9-e2e] step 1: preflight"
for tool in cargo node npm; do
    command -v "$tool" >/dev/null 2>&1 || { echo "  MISSING: $tool" >&2; exit 2; }
    echo "  ok: $tool"
done

NODE_MAJOR="$(node --version | sed 's/^v//' | cut -d. -f1)"
if [[ "$NODE_MAJOR" -lt 22 ]]; then
    echo "  Node ≥ 22.4 required (got $NODE_MAJOR)" >&2
    exit 2
fi

if [[ -z "$GECKODRIVER" ]]; then
    echo "  MISSING: geckodriver (set SKIP_BROWSER=1 to skip)" >&2
    if [[ -z "${SKIP_BROWSER:-}" ]]; then exit 2; fi
else
    echo "  ok: geckodriver ($GECKODRIVER)"
fi

# ---- (2) patch canary ----
if ! grep -q "cancel_all_no_wait" upstream/zenoh/commons/zenoh-task/src/lib.rs 2>/dev/null; then
    echo "  patch 0020 not applied (cancel_all_no_wait canary missing)" >&2
    echo "  apply with: for p in patches/00*.patch; do git -C upstream/zenoh apply \"\$p\"; done" >&2
    exit 3
fi
echo "  ok: patch 0020 canary present"

# ---- (3) zenohd ----
ZENOHD_BIN="upstream/zenoh/target/release/zenohd"
if [[ ! -x "$ZENOHD_BIN" ]]; then
    echo "[m9-e2e] step 3: build zenohd (release)"
    cargo build --release --package zenohd \
        --manifest-path upstream/zenoh/Cargo.toml >&2
else
    echo "[m9-e2e] step 3: zenohd already built"
fi

# ---- (4) wrapper build ----
echo "[m9-e2e] step 4: build the npm wrapper"
(cd "$PKG_DIR" && npm install --no-audit --no-fund >/dev/null && \
    npx tsc -p tsconfig.json --noEmitOnError false) 2>&1 | tail -5 || true
if [[ ! -f "$PKG_DIR/dist/session.js" ]]; then
    echo "  FAIL: wrapper dist/session.js not produced"
    exit 1
fi
echo "  ok: wrapper built (dist/session.js present)"

# ---- (5) demo install ----
echo "[m9-e2e] step 5: install demo consumer"
(cd "$DEMO_DIR" && npm install --no-audit --no-fund) 2>&1 | tail -3
if [[ ! -e "$DEMO_DIR/node_modules/@tegmentum/zenoh-wasm" ]]; then
    echo "  FAIL: demo did not link the wrapper into node_modules"
    exit 1
fi
echo "  ok: demo linked wrapper via file: dep"

# ---- (6) orchestrator up ----
ORCH_LOG="$LOG_DIR/orchestrator.log"
echo "[m9-e2e] step 6: start orchestrator (log=$ORCH_LOG)"
ORCH_LOG_DIR="$LOG_DIR" \
    WS_PORT="$WS_PORT" \
    HTTP_PORT="$HTTP_PORT" \
    USERS="$USERS" \
    RATE_HZ="$RATE_HZ" \
    ZENOHD_BIN="$REPO_ROOT/$ZENOHD_BIN" \
    RUST_LOG="$RUST_LOG" \
    node "$DEMO_DIR/server/orchestrator.mjs" > "$ORCH_LOG" 2>&1 &
ORCH_PID=$!

GECKODRIVER_PID=""
WEBDRIVER_SESSION_ID=""
cleanup() {
    local rc=$?
    if [[ -n "${WEBDRIVER_SESSION_ID:-}" ]] && [[ -n "${GECKODRIVER:-}" ]]; then
        curl -sS -X DELETE "http://127.0.0.1:${GECKODRIVER_PORT}/session/${WEBDRIVER_SESSION_ID}" >/dev/null 2>&1 || true
    fi
    if [[ -n "${ORCH_PID:-}" ]] && kill -0 "$ORCH_PID" 2>/dev/null; then
        echo "[m9-e2e] stopping orchestrator (pid=$ORCH_PID)"
        kill -TERM "$ORCH_PID" 2>/dev/null || true
        # give the orch time to shutdown children
        for _ in $(seq 1 30); do
            if ! kill -0 "$ORCH_PID" 2>/dev/null; then break; fi
            sleep 0.1
        done
        kill -KILL "$ORCH_PID" 2>/dev/null || true
    fi
    # Kill any leftover child procs (belt and suspenders — pkill by
    # binary basename).
    pkill -f "publisher.mjs --user" 2>/dev/null || true
    # Kill zenohd on our WS_PORT if still around.
    lsof -tiTCP:${WS_PORT} -sTCP:LISTEN 2>/dev/null | xargs -r kill -TERM 2>/dev/null || true
    if [[ -n "${GECKODRIVER_PID:-}" ]] && kill -0 "$GECKODRIVER_PID" 2>/dev/null; then
        kill -TERM "$GECKODRIVER_PID" 2>/dev/null || true
    fi
    echo "[m9-e2e] logs preserved: $LOG_DIR"
    exit "$rc"
}
trap cleanup EXIT INT TERM

# Wait for orchestrator's HTTP server to be up.
for _ in $(seq 1 100); do
    if curl -sS "http://127.0.0.1:${HTTP_PORT}/healthz" >/dev/null 2>&1; then break; fi
    sleep 0.2
done
if ! curl -sS "http://127.0.0.1:${HTTP_PORT}/healthz" >/dev/null 2>&1; then
    echo "  orchestrator HTTP did not come up within 20 s"
    tail -30 "$ORCH_LOG" || true
    exit 4
fi
echo "[m9-e2e]   orchestrator up"

# Give the publishers a moment to open sessions & emit initial beats.
sleep 2

# ---- (7) browser test ----
if [[ -n "${SKIP_BROWSER:-}" ]]; then
    echo "[m9-e2e] step 7: SKIP_BROWSER — checking orchestrator logs instead"
    if grep -q "session opened" "$LOG_DIR"/pub-*.log 2>/dev/null; then
        echo "[m9-e2e]   confirmed at least one publisher session opened"
    else
        echo "  FAIL: no publisher session opened"
        exit 1
    fi
    echo
    echo "demo-consumer-app roundtrip OK (no-browser)"
    exit 0
fi

GECKODRIVER_LOG="$LOG_DIR/geckodriver.log"
echo "[m9-e2e] step 7a: start geckodriver on :${GECKODRIVER_PORT}"
"$GECKODRIVER" -p "$GECKODRIVER_PORT" > "$GECKODRIVER_LOG" 2>&1 &
GECKODRIVER_PID=$!
for _ in $(seq 1 30); do
    if curl -sS "http://127.0.0.1:${GECKODRIVER_PORT}/status" >/dev/null 2>&1; then break; fi
    sleep 0.2
done
echo "[m9-e2e]   geckodriver ready (pid=$GECKODRIVER_PID)"

echo "[m9-e2e] step 7b: create webdriver session (headless Firefox + JSPI pref)"
CAPS='{
  "capabilities": {
    "alwaysMatch": {
      "moz:firefoxOptions": {
        "args": ["-headless"],
        "prefs": {
          "javascript.options.wasm_js_promise_integration": true,
          "javascript.options.wasm_experimental_features": true
        }
      },
      "acceptInsecureCerts": true
    }
  }
}'
RESP="$(curl -sS -X POST -H 'Content-Type: application/json' \
    -d "$CAPS" "http://127.0.0.1:${GECKODRIVER_PORT}/session")"
WEBDRIVER_SESSION_ID="$(echo "$RESP" | node -e '
    let d = "";
    process.stdin.on("data", c => d += c);
    process.stdin.on("end", () => {
        try { const j = JSON.parse(d); process.stdout.write(j.value.sessionId || ""); }
        catch { process.stdout.write(""); }
    });
')"
if [[ -z "$WEBDRIVER_SESSION_ID" ]]; then
    echo "  FAIL: webdriver session creation failed: $RESP"
    exit 1
fi
echo "[m9-e2e]   session=$WEBDRIVER_SESSION_ID"

PAGE_URL="http://127.0.0.1:${HTTP_PORT}/?ws=$(node -e 'process.stdout.write(encodeURIComponent(process.argv[1]))' "$WS_URL")"
echo "[m9-e2e] step 7c: navigate to $PAGE_URL"
curl -sS -X POST -H 'Content-Type: application/json' \
    -d "{\"url\":\"$PAGE_URL\"}" \
    "http://127.0.0.1:${GECKODRIVER_PORT}/session/${WEBDRIVER_SESSION_ID}/url" >/dev/null

echo "[m9-e2e] step 7d: poll #tile-count for >= $MIN_TILES (timeout ${OVERALL_TIMEOUT_S}s)"
TILE_COUNT=0
DEADLINE=$(( $(date +%s) + OVERALL_TIMEOUT_S ))
while [[ $(date +%s) -lt $DEADLINE ]]; do
    SCRIPT='{
        "script": "return document.getElementById(\"tile-count\")?.textContent || \"0\";",
        "args": []
    }'
    R="$(curl -sS -X POST -H 'Content-Type: application/json' \
        -d "$SCRIPT" \
        "http://127.0.0.1:${GECKODRIVER_PORT}/session/${WEBDRIVER_SESSION_ID}/execute/sync" 2>/dev/null || echo '{"value":"0"}')"
    TILE_COUNT="$(echo "$R" | node -e '
        let d = "";
        process.stdin.on("data", c => d += c);
        process.stdin.on("end", () => {
            try { const j = JSON.parse(d); process.stdout.write(String(j.value || "0")); }
            catch { process.stdout.write("0"); }
        });
    ')"
    if [[ "$TILE_COUNT" -ge "$MIN_TILES" ]]; then
        echo "[m9-e2e]   tile-count=$TILE_COUNT >= $MIN_TILES — pass"
        break
    fi
    sleep 0.5
done

# Grab the browser log for the report.
DUMP_SCRIPT='{
    "script": "return document.getElementById(\"log\")?.textContent || \"(no log)\";",
    "args": []
}'
BROWSER_LOG="$(curl -sS -X POST -H 'Content-Type: application/json' \
    -d "$DUMP_SCRIPT" \
    "http://127.0.0.1:${GECKODRIVER_PORT}/session/${WEBDRIVER_SESSION_ID}/execute/sync" 2>/dev/null || echo '{"value":"(fetch failed)"}')"
echo "--- browser log tail ---"
echo "$BROWSER_LOG" | node -e '
    let d = ""; process.stdin.on("data", c => d += c);
    process.stdin.on("end", () => {
        try { const j = JSON.parse(d); process.stdout.write(String(j.value || "")); }
        catch { process.stdout.write(d); }
    });
' | tail -30
echo "--- end tail ---"

if [[ "$TILE_COUNT" -lt "$MIN_TILES" ]]; then
    echo "  FAIL: tile count $TILE_COUNT < $MIN_TILES within ${OVERALL_TIMEOUT_S}s"
    echo "  orchestrator tail:"
    tail -30 "$ORCH_LOG" || true
    for f in "$LOG_DIR"/pub-*.log; do
        echo "  --- $(basename "$f") ---"
        tail -10 "$f" 2>/dev/null || true
    done
    exit 1
fi

echo
echo "demo-consumer-app roundtrip OK"
echo "  tiles rendered: $TILE_COUNT"
