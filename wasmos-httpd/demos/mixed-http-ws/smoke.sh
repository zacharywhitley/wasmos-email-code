#!/usr/bin/env bash
#
# demos/mixed-http-ws/smoke.sh — end-to-end smoke test for the
# round-16 `kind = "proxy" | "duplex"` routing story.
#
# Builds both worlds' components (wasi:http/proxy via wasmos-app-axum,
# wasmos:http-duplex/server via spike-case2b) plus the CLI, then boots
# `wasmos http serve --routes routes.toml` and asserts:
#
#   1. `GET /hello` → 200 through the default proxy path
#      (wasi:http/proxy component dispatch, per-request fresh Store).
#   2. `GET /ws` without WS upgrade headers → 426 Upgrade Required
#      with the RFC 6455 hint header (`Upgrade: websocket`).
#   3. WebSocket handshake on `GET /ws` succeeds; the guest echoes a
#      text frame back byte-for-byte.
#   4. Unknown path (`/nowhere`) → 404 (falls through to default→axum,
#      which 404s on unknown paths).
#
# Prints "mixed-http-ws demo OK" and exits 0 on full success; any
# failure prints the server log tail and exits non-zero.

set -eu

REPO_ROOT="$(cd "$(dirname "$0")/../.." && pwd)"

LISTEN="127.0.0.1:9210"
BASE="http://$LISTEN"

log() { printf '[smoke] %s\n' "$*" >&2; }
die() { printf '[smoke] FAIL: %s\n' "$*" >&2; exit 1; }

status_of() {
    curl -s -o /dev/null -w '%{http_code}' "$1"
}

wait_ready() {
    local url="$1"
    local retries="${2:-30}"
    for _ in $(seq 1 "$retries"); do
        # 426 (from duplex non-WS) or 200 (from proxy) both mean "up".
        # -o /dev/null discards body; -w prints status; > 0 = server reachable.
        if curl -s -o /dev/null "$url" 2>/dev/null; then
            return 0
        fi
        sleep 1
    done
    return 1
}

# --- 1. build the components + the CLI ------------------------------

log "building wasmos-app-axum (wasi:http/proxy, wasm32-wasip2)"
cargo build --release -p wasmos-app-axum --target wasm32-wasip2 \
    --manifest-path "$REPO_ROOT/Cargo.toml" >/dev/null \
    || die "wasmos-app-axum build failed"

log "building wasmos-spike-case2b (wasmos:http-duplex/server, wasm32-wasip2)"
cargo build --release -p wasmos-spike-case2b --target wasm32-wasip2 \
    --manifest-path "$REPO_ROOT/Cargo.toml" >/dev/null \
    || die "wasmos-spike-case2b build failed"

log "building wasmos-cli (native)"
cargo build --release -p wasmos-cli \
    --manifest-path "$REPO_ROOT/Cargo.toml" >/dev/null \
    || die "wasmos-cli build failed"

PROXY_WASM="$REPO_ROOT/target/wasm32-wasip2/release/wasmos-app-axum.wasm"
DUPLEX_WASM="$REPO_ROOT/target/wasm32-wasip2/release/wasmos_spike_case2b.wasm"
WASMOS="$REPO_ROOT/target/release/wasmos"
ROUTES_TOML="$REPO_ROOT/demos/mixed-http-ws/routes.toml"

[[ -f "$PROXY_WASM"  ]] || die "expected $PROXY_WASM"
[[ -f "$DUPLEX_WASM" ]] || die "expected $DUPLEX_WASM"
[[ -x "$WASMOS"      ]] || die "expected $WASMOS"
[[ -f "$ROUTES_TOML" ]] || die "expected $ROUTES_TOML"

# --- 2. cleanup trap -----------------------------------------------

SERVER_LOG="$(mktemp -t wasmos-mixed-XXXXXX.log)"
SERVER_PID=""

cleanup() {
    local rc=$?
    if [[ -n "$SERVER_PID" ]] && kill -0 "$SERVER_PID" 2>/dev/null; then
        kill "$SERVER_PID" 2>/dev/null || true
        wait "$SERVER_PID" 2>/dev/null || true
    fi
    if [[ $rc -ne 0 && -f "$SERVER_LOG" ]]; then
        printf '\n[smoke] server log follows:\n' >&2
        tail -80 "$SERVER_LOG" >&2 || true
    fi
    rm -f "$SERVER_LOG" 2>/dev/null || true
    exit $rc
}
trap cleanup EXIT

# --- 3. launch wasmos --------------------------------------------

log "launching: $WASMOS http serve --routes $ROUTES_TOML --listen $LISTEN"
"$WASMOS" http serve --routes "$ROUTES_TOML" --listen "$LISTEN" \
    >"$SERVER_LOG" 2>&1 &
SERVER_PID=$!
wait_ready "$BASE/hello" || die "wasmos did not become ready"

# --- 4. proxy path — `/hello` (default route → axum) returns 200 ---
#
# `default = "api"` in routes.toml catches everything except `/ws`,
# so plain HTTP paths go through the wasi:http/proxy dispatch
# unchanged. `/hello` is one of the axum app's canonical routes.

log "GET /hello (default proxy path → axum) — expect 200"
STATUS="$(status_of "$BASE/hello")"
if [[ "$STATUS" != "200" ]]; then
    die "expected 200 on default proxy path, got $STATUS"
fi
BODY="$(curl -sSf "$BASE/hello")" || die "GET /hello failed"
log "  body: $BODY"

# --- 5. duplex path — non-WS GET → 426 with hint headers -----------

log "GET /ws (no WS headers) — expect 426 Upgrade Required"
STATUS="$(status_of "$BASE/ws")"
if [[ "$STATUS" != "426" ]]; then
    die "expected 426 for non-WS GET on duplex route, got $STATUS"
fi
HDR_UPGRADE="$(curl -s -I "$BASE/ws" | grep -i '^upgrade:' | tr -d '\r' | awk '{print tolower($2)}' || true)"
if [[ "$HDR_UPGRADE" != "websocket" ]]; then
    die "expected 'Upgrade: websocket' header on 426, got: $HDR_UPGRADE"
fi

# --- 6. duplex path — actual WS handshake echoes a text frame ------

log "WebSocket echo on ws://$LISTEN/ws"

# Prefer `websocat` if the operator has it (single-file client, ideal
# for smoke). Fall back to a tiny inline Python `websockets` script —
# ships in the standard `websockets` PyPI package, single dep.
WS_TOOL=""
if command -v websocat >/dev/null 2>&1; then
    WS_TOOL="websocat"
elif command -v python3 >/dev/null 2>&1 && python3 -c 'import websockets' 2>/dev/null; then
    WS_TOOL="python"
fi

if [[ -z "$WS_TOOL" ]]; then
    log "  (no websocat and no python3 `websockets` — skipping frame echo)"
    log "  install with: cargo install websocat  OR  pip install websockets"
else
    ECHO_PAYLOAD="hello-round-16-$(date +%s)"
    case "$WS_TOOL" in
        websocat)
            REPLY="$(printf '%s' "$ECHO_PAYLOAD" \
                | websocat -n1 --no-close "ws://$LISTEN/ws" \
                | head -c 200)"
            ;;
        python)
            REPLY="$(python3 - "$LISTEN" "$ECHO_PAYLOAD" <<'PY'
import asyncio, sys
import websockets

async def main():
    listen, payload = sys.argv[1], sys.argv[2]
    async with websockets.connect(f"ws://{listen}/ws") as ws:
        await ws.send(payload)
        reply = await asyncio.wait_for(ws.recv(), timeout=5.0)
        print(reply, end="")

asyncio.run(main())
PY
            )"
            ;;
    esac
    if [[ "$REPLY" != "$ECHO_PAYLOAD" ]]; then
        die "WebSocket echo mismatch: sent=$ECHO_PAYLOAD got=$REPLY"
    fi
    log "  echo round-trip OK ($ECHO_PAYLOAD)"
fi

# --- 7. unknown path — 404 (axum returns 404, hit via default route)

log "GET /nowhere — expect 404 (falls to default→axum, axum 404s)"
STATUS="$(status_of "$BASE/nowhere")"
if [[ "$STATUS" != "404" ]]; then
    die "expected 404 for unrouted path, got $STATUS"
fi

# --- done ---------------------------------------------------------

echo "mixed-http-ws demo OK"
