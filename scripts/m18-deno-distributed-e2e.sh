#!/usr/bin/env bash
#
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# Milestone 18-deno — cross-runtime distributed pub/sub end-to-end.
#
# Extends scripts/m16a-distributed-demo-e2e.sh with a Deno publisher
# pool spawned alongside the Node pool. Same zenohd + same static
# server + same browser page. What's new:
#
#   * DENO_PUBLISHERS=M Deno processes running server/publisher-
#     distributed-deno.ts. Each stamps `runtime: 'deno'` into every
#     heartbeat payload.
#   * server/probe-cross-runtime-sub.mjs — asserts BOTH runtimes are
#     represented in the received stream (>=MIN_PER_RUNTIME_SAMPLES
#     samples per runtime tag, >=MIN_TILE_COUNT distinct users, >=
#     MIN_SAMPLES total).
#   * Browser path: same distributed.html page — asserts #sample-count
#     >= MIN_SAMPLES AND #tile-count >= (USERS + DENO_PUBLISHERS).
#     The browser doesn't distinguish per-runtime today (that would
#     be a distributed.js UI extension); the SKIP_BROWSER path uses
#     the cross-runtime probe for the strong assertion.
#
# Prerequisites:
#   * cargo, Node.js >= 22.4, npm
#   * deno >= 2.0 (stable JSPI via V8 12.6+; global WebSocket)
#   * geckodriver + Firefox (or SKIP_BROWSER=1 for the probe path)
#
# Exit codes:
#   0 — cross-runtime assertions pass
#   1 — assertion failure
#   2 — preflight failure
#   3 — patch state incorrect
#   4 — orchestrator/zenohd never came up

set -Eeuo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

: "${WS_PORT:=7458}"
: "${HTTP_PORT:=8098}"
: "${USERS:=2}"
: "${DENO_PUBLISHERS:=2}"
: "${M16A_RATE_HZ:=8}"
: "${M16A_DURATION_MS:=45000}"
: "${CHURN_AT_MS:=0}"
: "${CHURN_KILL_MS:=2500}"
: "${GECKODRIVER_PORT:=4449}"
: "${GECKODRIVER:=$(command -v geckodriver || true)}"
: "${LOG_DIR:=$(mktemp -d -t m18-deno-XXXXXX)}"
: "${RUST_LOG:=info}"
: "${MIN_SAMPLES:=60}"
: "${MIN_PER_RUNTIME_SAMPLES:=15}"
: "${MIN_TILE_COUNT:=$((USERS + DENO_PUBLISHERS))}"
: "${OVERALL_TIMEOUT_S:=60}"

WS_URL="ws://127.0.0.1:${WS_PORT}/"
DEMO_DIR="crates/zenoh-wasm-demo-consumer-app"
PKG_DIR="crates/zenoh-wasm-npm-package"
EXPECTED_TILES=$((USERS + DENO_PUBLISHERS))

echo "[m18-e2e] repo root:      $REPO_ROOT"
echo "[m18-e2e] demo dir:       $DEMO_DIR"
echo "[m18-e2e] ws port:        $WS_PORT ($WS_URL)"
echo "[m18-e2e] http port:      $HTTP_PORT"
echo "[m18-e2e] node pubs:      $USERS at ${M16A_RATE_HZ} Hz"
echo "[m18-e2e] deno pubs:      $DENO_PUBLISHERS at ${M16A_RATE_HZ} Hz"
echo "[m18-e2e] duration:       ${M16A_DURATION_MS} ms"
echo "[m18-e2e] churn at ms:    ${CHURN_AT_MS} (kill ${CHURN_KILL_MS} ms)"
echo "[m18-e2e] min samples:    $MIN_SAMPLES (>=${MIN_PER_RUNTIME_SAMPLES}/runtime, tiles>=${MIN_TILE_COUNT})"
echo "[m18-e2e] overall t/o:    ${OVERALL_TIMEOUT_S}s"
echo "[m18-e2e] log dir:        $LOG_DIR"

# ---- (1) preflight ----
echo "[m18-e2e] step 1: preflight"
for tool in cargo node npm deno; do
    command -v "$tool" >/dev/null 2>&1 || { echo "  MISSING: $tool" >&2; exit 2; }
    echo "  ok: $tool"
done
NODE_MAJOR="$(node --version | sed 's/^v//' | cut -d. -f1)"
if [[ "$NODE_MAJOR" -lt 22 ]]; then
    echo "  Node >= 22.4 required (got $NODE_MAJOR)" >&2
    exit 2
fi
DENO_MAJOR="$(deno --version | head -1 | awk '{print $2}' | cut -d. -f1)"
if [[ "$DENO_MAJOR" -lt 2 ]]; then
    echo "  Deno >= 2.0 required (got $(deno --version | head -1))" >&2
    exit 2
fi
echo "  ok: deno $(deno --version | head -1 | awk '{print $2}')"

if [[ -z "$GECKODRIVER" ]] && [[ -z "${SKIP_BROWSER:-}" ]]; then
    echo "  no geckodriver on PATH — auto-selecting SKIP_BROWSER path (cross-runtime probe)"
    SKIP_BROWSER=1
fi

# ---- (2) patch canary ----
# If the operator passes ZENOHD_BIN via env (e.g. pointing at a build
# outside this worktree, common when multiple worktrees share one
# submodule checkout), we skip the source-tree canary — the external
# binary is the caller's responsibility. Otherwise we require the
# submodule to be populated with patch 0025 applied.
if [[ -n "${ZENOHD_BIN:-}" ]]; then
    if [[ ! -x "$ZENOHD_BIN" ]]; then
        echo "  ZENOHD_BIN=$ZENOHD_BIN is not executable" >&2
        exit 3
    fi
    echo "  ok: external ZENOHD_BIN=$ZENOHD_BIN (skipping in-tree patch canary)"
else
    if ! grep -q "yield_now" upstream/zenoh/io/zenoh-transport/src/unicast/universal/link.rs 2>/dev/null; then
        echo "  patch 0025 not applied (yield_now canary missing in read_loop)" >&2
        echo "  apply with: for p in patches/00*.patch; do git -C upstream/zenoh apply \"\$p\"; done" >&2
        echo "  (or set ZENOHD_BIN to a pre-built zenohd from another worktree)" >&2
        exit 3
    fi
    echo "  ok: patch 0025 canary present"
    ZENOHD_BIN="upstream/zenoh/target/release/zenohd"
fi

# ---- (3) zenohd ----
if [[ ! -x "$ZENOHD_BIN" ]]; then
    echo "[m18-e2e] step 3: build zenohd (release)"
    cargo build --release --package zenohd \
        --manifest-path upstream/zenoh/Cargo.toml >&2
else
    echo "[m18-e2e] step 3: zenohd already built ($ZENOHD_BIN)"
fi

# ---- (4) wrapper build ----
echo "[m18-e2e] step 4: build the npm wrapper"
(cd "$PKG_DIR" && npm install --no-audit --no-fund >/dev/null && \
    npx tsc -p tsconfig.json --noEmitOnError false) 2>&1 | tail -3 || true
if [[ ! -f "$PKG_DIR/dist/session.js" ]]; then
    echo "  FAIL: wrapper dist/session.js not produced"
    exit 1
fi
echo "  ok: wrapper built"

# ---- (5) demo install ----
echo "[m18-e2e] step 5: install demo consumer (npm — Deno also reads this tree via deno.json 'manual' mode)"
(cd "$DEMO_DIR" && npm install --no-audit --no-fund) 2>&1 | tail -3
if [[ ! -e "$DEMO_DIR/node_modules/@tegmentum/zenoh-wasm" ]]; then
    echo "  FAIL: demo did not link the wrapper"; exit 1
fi
echo "  ok: demo linked wrapper"

# Sanity: deno.json present and points at the same node_modules tree.
if [[ ! -f "$DEMO_DIR/deno.json" ]]; then
    echo "  FAIL: $DEMO_DIR/deno.json missing (needed for Deno wrapper resolution)"; exit 1
fi
echo "  ok: deno.json present"

# ---- (6) orchestrator up ----
ORCH_LOG="$LOG_DIR/orchestrator.log"
echo "[m18-e2e] step 6: start orchestrator with DENO_PUBLISHERS=$DENO_PUBLISHERS (log=$ORCH_LOG)"
ORCH_LOG_DIR="$LOG_DIR" \
    WS_PORT="$WS_PORT" \
    HTTP_PORT="$HTTP_PORT" \
    USERS="$USERS" \
    DENO_PUBLISHERS="$DENO_PUBLISHERS" \
    M16A_RATE_HZ="$M16A_RATE_HZ" \
    M16A_DURATION_MS="$M16A_DURATION_MS" \
    CHURN_AT_MS="$CHURN_AT_MS" \
    CHURN_KILL_MS="$CHURN_KILL_MS" \
    ZENOHD_BIN="$( [[ "$ZENOHD_BIN" = /* ]] && echo "$ZENOHD_BIN" || echo "$REPO_ROOT/$ZENOHD_BIN" )" \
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
        echo "[m18-e2e] stopping orchestrator (pid=$ORCH_PID)"
        kill -TERM "$ORCH_PID" 2>/dev/null || true
        for _ in $(seq 1 30); do
            if ! kill -0 "$ORCH_PID" 2>/dev/null; then break; fi
            sleep 0.1
        done
        kill -KILL "$ORCH_PID" 2>/dev/null || true
    fi
    pkill -f "publisher-distributed.mjs --user" 2>/dev/null || true
    pkill -f "publisher-distributed-deno.ts --user" 2>/dev/null || true
    lsof -tiTCP:${WS_PORT} -sTCP:LISTEN 2>/dev/null | xargs -r kill -TERM 2>/dev/null || true
    if [[ -n "${GECKODRIVER_PID:-}" ]] && kill -0 "$GECKODRIVER_PID" 2>/dev/null; then
        kill -TERM "$GECKODRIVER_PID" 2>/dev/null || true
    fi
    if [[ -n "${PROBE_PID:-}" ]] && kill -0 "$PROBE_PID" 2>/dev/null; then
        kill -TERM "$PROBE_PID" 2>/dev/null || true
    fi
    echo "[m18-e2e] logs preserved: $LOG_DIR"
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
echo "[m18-e2e]   orchestrator up"

# Give publishers a moment to open sessions (Deno cold start is ~200 ms
# heavier than Node's — the wrapper's jco raw-load hits Deno's Node-compat
# path for node:fs/promises). Empirically 2 s is enough for all N+M pubs
# to be publishing.
sleep 2

# ---- (7) SKIP_BROWSER path: cross-runtime probe ----
if [[ -n "${SKIP_BROWSER:-}" ]]; then
    echo "[m18-e2e] step 7 (SKIP_BROWSER): cross-runtime probe (asserts BOTH runtimes seen)"
    PROBE_LOG="$LOG_DIR/probe-cross-runtime.log"
    ROUTER="$WS_URL" MIN_SAMPLES="$MIN_SAMPLES" \
        OVERALL_TIMEOUT_MS=$((OVERALL_TIMEOUT_S * 1000)) \
        IDLE_TIMEOUT_MS=25000 \
        KEY_SEL="presence/*/beat" \
        REQUIRED_RUNTIMES="node,deno" \
        MIN_PER_RUNTIME_SAMPLES="$MIN_PER_RUNTIME_SAMPLES" \
        MIN_TILE_COUNT="$MIN_TILE_COUNT" \
        node "$DEMO_DIR/server/probe-cross-runtime-sub.mjs" > "$PROBE_LOG" 2>&1 &
    PROBE_PID=$!
    if wait "$PROBE_PID"; then
        PROBE_PID=""
        if grep -q "^cross-runtime-sub OK:" "$PROBE_LOG"; then
            OK_LINE="$(grep "^cross-runtime-sub OK:" "$PROBE_LOG" | tail -1)"
            echo
            echo "--- probe log tail ---"
            tail -30 "$PROBE_LOG"
            echo "--- end tail ---"
            echo
            echo "--- deno publisher summaries ---"
            for f in "$LOG_DIR"/dpub-*.log; do
                if grep -q "runtime=deno" "$f" 2>/dev/null; then
                    echo "  --- $(basename "$f") ---"
                    grep -E "session opened|SUMMARY" "$f" | head -3
                fi
            done
            echo "--- node publisher summaries ---"
            for f in "$LOG_DIR"/dpub-*.log; do
                if ! grep -q "runtime=deno" "$f" 2>/dev/null; then
                    echo "  --- $(basename "$f") ---"
                    grep -E "session opened|SUMMARY" "$f" | head -3
                fi
            done
            echo
            echo "distributed-deno-demo roundtrip OK (no-browser)"
            echo "  ${OK_LINE}"
            exit 0
        fi
    fi
    PROBE_PID=""
    echo "  FAIL: cross-runtime probe did not satisfy assertions"
    echo "--- probe log tail ---"
    tail -60 "$PROBE_LOG" || true
    echo "--- publisher tails ---"
    for f in "$LOG_DIR"/dpub-*.log; do
        echo "  --- $(basename "$f") ---"
        tail -5 "$f" 2>/dev/null || true
    done
    exit 1
fi

# ---- (7) browser path ----
GECKODRIVER_LOG="$LOG_DIR/geckodriver.log"
echo "[m18-e2e] step 7a: start geckodriver on :${GECKODRIVER_PORT}"
"$GECKODRIVER" -p "$GECKODRIVER_PORT" > "$GECKODRIVER_LOG" 2>&1 &
GECKODRIVER_PID=$!
for _ in $(seq 1 30); do
    if curl -sS "http://127.0.0.1:${GECKODRIVER_PORT}/status" >/dev/null 2>&1; then break; fi
    sleep 0.2
done
echo "[m18-e2e]   geckodriver ready (pid=$GECKODRIVER_PID)"

echo "[m18-e2e] step 7b: create webdriver session (headless Firefox + JSPI pref)"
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
echo "[m18-e2e]   session=$WEBDRIVER_SESSION_ID"

PAGE_URL="http://127.0.0.1:${HTTP_PORT}/distributed.html?ws=$(node -e 'process.stdout.write(encodeURIComponent(process.argv[1]))' "$WS_URL")&readyAfter=${MIN_SAMPLES}"
echo "[m18-e2e] step 7c: navigate to $PAGE_URL"
curl -sS -X POST -H 'Content-Type: application/json' \
    -d "{\"url\":\"$PAGE_URL\"}" \
    "http://127.0.0.1:${GECKODRIVER_PORT}/session/${WEBDRIVER_SESSION_ID}/url" >/dev/null

echo "[m18-e2e] step 7d: poll #sample-count >= $MIN_SAMPLES AND #tile-count >= $EXPECTED_TILES (timeout ${OVERALL_TIMEOUT_S}s)"
SAMPLE_COUNT=0
TILE_COUNT=0
DEADLINE=$(( $(date +%s) + OVERALL_TIMEOUT_S ))
while [[ $(date +%s) -lt $DEADLINE ]]; do
    SCRIPT='{
        "script": "return JSON.stringify({s: document.getElementById(\"sample-count\")?.textContent || \"0\", t: document.getElementById(\"tile-count\")?.textContent || \"0\"});",
        "args": []
    }'
    R="$(curl -sS -X POST -H 'Content-Type: application/json' \
        -d "$SCRIPT" \
        "http://127.0.0.1:${GECKODRIVER_PORT}/session/${WEBDRIVER_SESSION_ID}/execute/sync" 2>/dev/null || echo '{"value":"{\"s\":\"0\",\"t\":\"0\"}"}')"
    PAIR="$(echo "$R" | node -e '
        let d = "";
        process.stdin.on("data", c => d += c);
        process.stdin.on("end", () => {
            try { const j = JSON.parse(d); const p = JSON.parse(j.value); process.stdout.write(String(p.s) + " " + String(p.t)); }
            catch { process.stdout.write("0 0"); }
        });
    ')"
    SAMPLE_COUNT="$(echo "$PAIR" | awk '{print $1}')"
    TILE_COUNT="$(echo "$PAIR" | awk '{print $2}')"
    if [[ "$SAMPLE_COUNT" -ge "$MIN_SAMPLES" ]] && [[ "$TILE_COUNT" -ge "$EXPECTED_TILES" ]]; then
        echo "[m18-e2e]   sample-count=$SAMPLE_COUNT >= $MIN_SAMPLES; tile-count=$TILE_COUNT >= $EXPECTED_TILES — pass"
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
echo "[m18-e2e]   state: $STATE"

# Failure diagnostics: dump publisher tails so per-runtime issues are visible.
if [[ "$SAMPLE_COUNT" -lt "$MIN_SAMPLES" ]] || [[ "$TILE_COUNT" -lt "$EXPECTED_TILES" ]]; then
    echo "  FAIL: sample-count=$SAMPLE_COUNT/${MIN_SAMPLES}, tile-count=$TILE_COUNT/${EXPECTED_TILES}"
    echo "  orchestrator tail:"
    tail -40 "$ORCH_LOG" || true
    for f in "$LOG_DIR"/dpub-*.log; do
        echo "  --- $(basename "$f") ---"
        tail -10 "$f" 2>/dev/null || true
    done
    exit 1
fi

echo
echo "distributed-deno-demo roundtrip OK"
echo "  samples: $SAMPLE_COUNT (>= $MIN_SAMPLES)"
echo "  tiles:   $TILE_COUNT (>= $EXPECTED_TILES = ${USERS}N + ${DENO_PUBLISHERS}D)"
echo "  state:   $STATE"
