#!/usr/bin/env bash
#
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# Milestone 16-a — distributed demo end-to-end reproducer.
#
# Boots the distributed presence-board stack (zenohd + N Node
# publishers + static server) via the M16-a orchestrator, drives
# Firefox headless via geckodriver to open the distributed.html page,
# and waits for the browser to accumulate at least MIN_SAMPLES samples
# from remote publishers. Optional churn (mid-run zenohd kill/restart)
# is enabled by default so we exercise reconnect too.
#
# Distinct from scripts/m9-demo-app-e2e.sh in three ways:
#   1. Cross-session mode: publishers live in separate Node processes;
#      the browser is a subscriber-only. No local-sim fallback.
#   2. Sustained: publishers run for M16A_DURATION_MS (default 65 s).
#   3. Churn: orchestrator kills zenohd at CHURN_AT_MS for CHURN_KILL_MS
#      so reconnect is exercised.
#
# Prerequisites:
#   * cargo, Node.js >= 22.4, npm
#   * geckodriver + Firefox (or SKIP_BROWSER=1 to just verify sample
#     delivery via a Node subscriber)
#
# Exit codes:
#   0 — sample count reached MIN_SAMPLES
#   1 — driver / assertion failure
#   2 — preflight failure
#   3 — patch state incorrect
#   4 — orchestrator/zenohd never came up

set -Eeuo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

: "${WS_PORT:=7456}"
: "${HTTP_PORT:=8092}"
: "${USERS:=3}"
: "${M16A_RATE_HZ:=8}"
: "${M16A_DURATION_MS:=65000}"
: "${CHURN_AT_MS:=25000}"
: "${CHURN_KILL_MS:=2500}"
: "${GECKODRIVER_PORT:=4447}"
: "${GECKODRIVER:=$(command -v geckodriver || true)}"
: "${LOG_DIR:=$(mktemp -d -t m16a-distributed-XXXXXX)}"
: "${RUST_LOG:=info}"
: "${MIN_SAMPLES:=100}"
: "${OVERALL_TIMEOUT_S:=90}"

WS_URL="ws://127.0.0.1:${WS_PORT}/"
DEMO_DIR="crates/zenoh-wasm-demo-consumer-app"
PKG_DIR="crates/zenoh-wasm-npm-package"

echo "[m16a-e2e] repo root:      $REPO_ROOT"
echo "[m16a-e2e] demo dir:       $DEMO_DIR"
echo "[m16a-e2e] ws port:        $WS_PORT ($WS_URL)"
echo "[m16a-e2e] http port:      $HTTP_PORT"
echo "[m16a-e2e] users:          $USERS at ${M16A_RATE_HZ} Hz"
echo "[m16a-e2e] duration:       ${M16A_DURATION_MS} ms"
echo "[m16a-e2e] churn at ms:    ${CHURN_AT_MS} (kill ${CHURN_KILL_MS} ms)"
echo "[m16a-e2e] min samples:    $MIN_SAMPLES"
echo "[m16a-e2e] overall t/o:    ${OVERALL_TIMEOUT_S}s"
echo "[m16a-e2e] log dir:        $LOG_DIR"

# ---- (1) preflight ----
echo "[m16a-e2e] step 1: preflight"
for tool in cargo node npm; do
    command -v "$tool" >/dev/null 2>&1 || { echo "  MISSING: $tool" >&2; exit 2; }
    echo "  ok: $tool"
done
NODE_MAJOR="$(node --version | sed 's/^v//' | cut -d. -f1)"
if [[ "$NODE_MAJOR" -lt 22 ]]; then
    echo "  Node >= 22.4 required (got $NODE_MAJOR)" >&2
    exit 2
fi
if [[ -z "$GECKODRIVER" ]]; then
    if [[ -z "${SKIP_BROWSER:-}" ]]; then
        echo "  MISSING: geckodriver (set SKIP_BROWSER=1 to use Node probe subscriber)" >&2
        exit 2
    fi
else
    echo "  ok: geckodriver ($GECKODRIVER)"
fi

# ---- (2) patch canary ----
if ! grep -q "yield_now" upstream/zenoh/io/zenoh-transport/src/unicast/universal/link.rs 2>/dev/null; then
    echo "  patch 0025 not applied (yield_now canary missing in read_loop)" >&2
    echo "  apply with: for p in patches/00*.patch; do git -C upstream/zenoh apply \"\$p\"; done" >&2
    exit 3
fi
echo "  ok: patch 0025 canary present"

# ---- (3) zenohd ----
ZENOHD_BIN="upstream/zenoh/target/release/zenohd"
if [[ ! -x "$ZENOHD_BIN" ]]; then
    echo "[m16a-e2e] step 3: build zenohd (release)"
    cargo build --release --package zenohd \
        --manifest-path upstream/zenoh/Cargo.toml >&2
else
    echo "[m16a-e2e] step 3: zenohd already built"
fi

# ---- (4) wrapper build ----
echo "[m16a-e2e] step 4: build the npm wrapper"
(cd "$PKG_DIR" && npm install --no-audit --no-fund >/dev/null && \
    npx tsc -p tsconfig.json --noEmitOnError false) 2>&1 | tail -3 || true
if [[ ! -f "$PKG_DIR/dist/session.js" ]]; then
    echo "  FAIL: wrapper dist/session.js not produced"
    exit 1
fi
echo "  ok: wrapper built"

# ---- (5) demo install ----
echo "[m16a-e2e] step 5: install demo consumer"
(cd "$DEMO_DIR" && npm install --no-audit --no-fund) 2>&1 | tail -3
if [[ ! -e "$DEMO_DIR/node_modules/@tegmentum/zenoh-wasm" ]]; then
    echo "  FAIL: demo did not link the wrapper"; exit 1
fi
echo "  ok: demo linked wrapper"

# ---- (6) orchestrator up ----
ORCH_LOG="$LOG_DIR/orchestrator.log"
echo "[m16a-e2e] step 6: start distributed orchestrator (log=$ORCH_LOG)"
ORCH_LOG_DIR="$LOG_DIR" \
    WS_PORT="$WS_PORT" \
    HTTP_PORT="$HTTP_PORT" \
    USERS="$USERS" \
    M16A_RATE_HZ="$M16A_RATE_HZ" \
    M16A_DURATION_MS="$M16A_DURATION_MS" \
    CHURN_AT_MS="$CHURN_AT_MS" \
    CHURN_KILL_MS="$CHURN_KILL_MS" \
    ZENOHD_BIN="$REPO_ROOT/$ZENOHD_BIN" \
    RUST_LOG="$RUST_LOG" \
    node "$DEMO_DIR/server/orchestrator-distributed.mjs" > "$ORCH_LOG" 2>&1 &
ORCH_PID=$!

GECKODRIVER_PID=""
WEBDRIVER_SESSION_ID=""
PROBE_PID=""
cleanup() {
    local rc=$?
    if [[ -n "${WEBDRIVER_SESSION_ID:-}" ]] && [[ -n "${GECKODRIVER:-}" ]]; then
        curl -sS -X DELETE "http://127.0.0.1:${GECKODRIVER_PORT}/session/${WEBDRIVER_SESSION_ID}" >/dev/null 2>&1 || true
    fi
    if [[ -n "${ORCH_PID:-}" ]] && kill -0 "$ORCH_PID" 2>/dev/null; then
        echo "[m16a-e2e] stopping orchestrator (pid=$ORCH_PID)"
        kill -TERM "$ORCH_PID" 2>/dev/null || true
        for _ in $(seq 1 30); do
            if ! kill -0 "$ORCH_PID" 2>/dev/null; then break; fi
            sleep 0.1
        done
        kill -KILL "$ORCH_PID" 2>/dev/null || true
    fi
    pkill -f "publisher-distributed.mjs --user" 2>/dev/null || true
    lsof -tiTCP:${WS_PORT} -sTCP:LISTEN 2>/dev/null | xargs -r kill -TERM 2>/dev/null || true
    if [[ -n "${GECKODRIVER_PID:-}" ]] && kill -0 "$GECKODRIVER_PID" 2>/dev/null; then
        kill -TERM "$GECKODRIVER_PID" 2>/dev/null || true
    fi
    if [[ -n "${PROBE_PID:-}" ]] && kill -0 "$PROBE_PID" 2>/dev/null; then
        kill -TERM "$PROBE_PID" 2>/dev/null || true
    fi
    echo "[m16a-e2e] logs preserved: $LOG_DIR"
    exit "$rc"
}
trap cleanup EXIT INT TERM

# Wait for orchestrator http.
for _ in $(seq 1 100); do
    if curl -sS "http://127.0.0.1:${HTTP_PORT}/healthz" >/dev/null 2>&1; then break; fi
    sleep 0.2
done
if ! curl -sS "http://127.0.0.1:${HTTP_PORT}/healthz" >/dev/null 2>&1; then
    echo "  orchestrator HTTP did not come up in 20 s"
    tail -50 "$ORCH_LOG" || true
    exit 4
fi
echo "[m16a-e2e]   orchestrator up"

# Give publishers a moment to open sessions.
sleep 2

# ---- (7) SKIP_BROWSER path — Node subscriber probe ----
if [[ -n "${SKIP_BROWSER:-}" ]] || [[ -z "$GECKODRIVER" ]]; then
    echo "[m16a-e2e] step 7 (SKIP_BROWSER): distributed-sub probe (reconnect-enabled)"
    PROBE_LOG="$LOG_DIR/probe-sub.log"
    ROUTER="$WS_URL" MIN_SAMPLES="$MIN_SAMPLES" \
        OVERALL_TIMEOUT_MS=$((OVERALL_TIMEOUT_S * 1000)) \
        IDLE_TIMEOUT_MS=45000 \
        KEY_SEL="presence/*/beat" \
        node "$DEMO_DIR/server/probe-distributed-sub.mjs" > "$PROBE_LOG" 2>&1 &
    PROBE_PID=$!
    if wait "$PROBE_PID"; then
        PROBE_PID=""
        if grep -q "^distributed-sub OK:" "$PROBE_LOG"; then
            OK_LINE="$(grep "^distributed-sub OK:" "$PROBE_LOG" | tail -1)"
            echo
            echo "--- probe-sub log tail ---"
            tail -30 "$PROBE_LOG"
            echo "--- end tail ---"
            echo
            echo "distributed-demo roundtrip OK (no-browser)"
            echo "  ${OK_LINE}"
            exit 0
        fi
    fi
    PROBE_PID=""
    echo "  FAIL: probe subscriber did not reach $MIN_SAMPLES samples"
    tail -60 "$PROBE_LOG" || true
    exit 1
fi

# ---- (7) browser path ----
GECKODRIVER_LOG="$LOG_DIR/geckodriver.log"
echo "[m16a-e2e] step 7a: start geckodriver on :${GECKODRIVER_PORT}"
"$GECKODRIVER" -p "$GECKODRIVER_PORT" > "$GECKODRIVER_LOG" 2>&1 &
GECKODRIVER_PID=$!
for _ in $(seq 1 30); do
    if curl -sS "http://127.0.0.1:${GECKODRIVER_PORT}/status" >/dev/null 2>&1; then break; fi
    sleep 0.2
done
echo "[m16a-e2e]   geckodriver ready (pid=$GECKODRIVER_PID)"

echo "[m16a-e2e] step 7b: create webdriver session (headless Firefox + JSPI pref)"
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
echo "[m16a-e2e]   session=$WEBDRIVER_SESSION_ID"

PAGE_URL="http://127.0.0.1:${HTTP_PORT}/distributed.html?ws=$(node -e 'process.stdout.write(encodeURIComponent(process.argv[1]))' "$WS_URL")&readyAfter=${MIN_SAMPLES}"
echo "[m16a-e2e] step 7c: navigate to $PAGE_URL"
curl -sS -X POST -H 'Content-Type: application/json' \
    -d "{\"url\":\"$PAGE_URL\"}" \
    "http://127.0.0.1:${GECKODRIVER_PORT}/session/${WEBDRIVER_SESSION_ID}/url" >/dev/null

echo "[m16a-e2e] step 7d: poll #sample-count for >= $MIN_SAMPLES (timeout ${OVERALL_TIMEOUT_S}s)"
SAMPLE_COUNT=0
DEADLINE=$(( $(date +%s) + OVERALL_TIMEOUT_S ))
while [[ $(date +%s) -lt $DEADLINE ]]; do
    SCRIPT='{
        "script": "return document.getElementById(\"sample-count\")?.textContent || \"0\";",
        "args": []
    }'
    R="$(curl -sS -X POST -H 'Content-Type: application/json' \
        -d "$SCRIPT" \
        "http://127.0.0.1:${GECKODRIVER_PORT}/session/${WEBDRIVER_SESSION_ID}/execute/sync" 2>/dev/null || echo '{"value":"0"}')"
    SAMPLE_COUNT="$(echo "$R" | node -e '
        let d = "";
        process.stdin.on("data", c => d += c);
        process.stdin.on("end", () => {
            try { const j = JSON.parse(d); process.stdout.write(String(j.value || "0")); }
            catch { process.stdout.write("0"); }
        });
    ')"
    if [[ "$SAMPLE_COUNT" -ge "$MIN_SAMPLES" ]]; then
        echo "[m16a-e2e]   sample-count=$SAMPLE_COUNT >= $MIN_SAMPLES — pass"
        break
    fi
    sleep 0.5
done

STATE_SCRIPT='{
    "script": "return JSON.stringify({sampleCount: document.getElementById(\"sample-count\")?.textContent, tileCount: document.getElementById(\"tile-count\")?.textContent, reconnectCount: document.getElementById(\"reconnect-count\")?.textContent, rateAvg: document.getElementById(\"rate-avg\")?.textContent, ready: document.getElementById(\"ready\")?.textContent});",
    "args": []
}'
STATE_JSON="$(curl -sS -X POST -H 'Content-Type: application/json' \
    -d "$STATE_SCRIPT" \
    "http://127.0.0.1:${GECKODRIVER_PORT}/session/${WEBDRIVER_SESSION_ID}/execute/sync" 2>/dev/null || echo '{"value":"{}"}')"
STATE="$(echo "$STATE_JSON" | node -e '
    let d = ""; process.stdin.on("data", c => d += c);
    process.stdin.on("end", () => {
        try { const j = JSON.parse(d); process.stdout.write(String(j.value || "{}")); }
        catch { process.stdout.write("{}"); }
    });
')"
echo "[m16a-e2e]   state: $STATE"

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
' | tail -40
echo "--- end tail ---"

WARN_SCRIPT='{
    "script": "return document.getElementById(\"warn\")?.textContent || \"\";",
    "args": []
}'
WARN_LOG="$(curl -sS -X POST -H 'Content-Type: application/json' \
    -d "$WARN_SCRIPT" \
    "http://127.0.0.1:${GECKODRIVER_PORT}/session/${WEBDRIVER_SESSION_ID}/execute/sync" 2>/dev/null || echo '{"value":""}')"
echo "--- debugConcurrency tail ---"
echo "$WARN_LOG" | node -e '
    let d = ""; process.stdin.on("data", c => d += c);
    process.stdin.on("end", () => {
        try { const j = JSON.parse(d); process.stdout.write(String(j.value || "")); }
        catch { process.stdout.write(d); }
    });
' | tail -20
echo "--- end tail ---"

if [[ "$SAMPLE_COUNT" -lt "$MIN_SAMPLES" ]]; then
    echo "  FAIL: sample-count=$SAMPLE_COUNT < MIN_SAMPLES=$MIN_SAMPLES within ${OVERALL_TIMEOUT_S}s"
    echo "  orchestrator tail:"
    tail -40 "$ORCH_LOG" || true
    for f in "$LOG_DIR"/dpub-*.log; do
        echo "  --- $(basename "$f") ---"
        tail -10 "$f" 2>/dev/null || true
    done
    exit 1
fi

echo
echo "distributed-demo roundtrip OK"
echo "  samples: $SAMPLE_COUNT"
echo "  state:   $STATE"
