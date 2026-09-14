#!/usr/bin/env bash
#
# demos/reverse-proxy/smoke.sh — end-to-end smoke test for the
# "wasmos-app-proxy = shared component + capability grants" framing.
# Builds both components + the CLI, boots an origin listener on
# :9200 and a reverse-proxy listener on :9201 (env-configured for
# the upstream), and asserts:
#
#   1. GET /hello through the proxy matches direct GET /hello on
#      the origin (basic forwarding + response headers).
#   2. POST /echo through the proxy round-trips the request body.
#   3. Strip-prefix mode: relaunched with
#      WASMOS_PROXY_STRIP_PREFIX=/api, `/api/hello` returns what
#      the origin returns for `/hello`.
#   4. Allow-list denial: relaunched with an authority that
#      doesn't match the upstream, `/hello` returns 502 (NOT the
#      origin's 200 body).
#   5. Missing WASMOS_PROXY_UPSTREAM: the proxy component returns
#      503 with a diagnostic body on every request.
#
# Exits non-zero on the first failing assertion. Prints
# "reverse-proxy demo OK" and exits 0 on full success.

set -eu

REPO_ROOT="$(cd "$(dirname "$0")/../.." && pwd)"

ORIGIN_LISTEN="127.0.0.1:9200"
PROXY_LISTEN="127.0.0.1:9201"

ORIGIN_BASE="http://$ORIGIN_LISTEN"
PROXY_BASE="http://$PROXY_LISTEN"

# --- helpers ---------------------------------------------------------

log() { printf '[smoke] %s\n' "$*" >&2; }
die() { printf '[smoke] FAIL: %s\n' "$*" >&2; exit 1; }

status_of() {
    curl -s -o /dev/null -w '%{http_code}' "$1"
}

wait_ready() {
    local url="$1"
    local retries="${2:-30}"
    # Retry only on connect failure; a legitimate 4xx/5xx from the
    # component still counts as "up" and lets us proceed to the
    # per-case assertions.
    for _ in $(seq 1 "$retries"); do
        if curl -s -o /dev/null "$url"; then
            return 0
        fi
        sleep 1
    done
    return 1
}

# --- 1. build the components + the CLI --------------------------------

log "building wasmos-app-axum (wasm32-wasip2)"
cargo build --release -p wasmos-app-axum --target wasm32-wasip2 \
    --manifest-path "$REPO_ROOT/Cargo.toml" >/dev/null \
    || die "wasmos-app-axum build failed"

log "building wasmos-app-proxy (wasm32-wasip2)"
cargo build --release -p wasmos-app-proxy --target wasm32-wasip2 \
    --manifest-path "$REPO_ROOT/Cargo.toml" >/dev/null \
    || die "wasmos-app-proxy build failed"

log "building wasmos-cli (native)"
cargo build --release -p wasmos-cli \
    --manifest-path "$REPO_ROOT/Cargo.toml" >/dev/null \
    || die "wasmos-cli build failed"

ORIGIN_WASM="$REPO_ROOT/target/wasm32-wasip2/release/wasmos-app-axum.wasm"
PROXY_WASM="$REPO_ROOT/target/wasm32-wasip2/release/wasmos-app-proxy.wasm"
WASMOS="$REPO_ROOT/target/release/wasmos"

[[ -f "$ORIGIN_WASM" ]] || die "expected $ORIGIN_WASM"
[[ -f "$PROXY_WASM"  ]] || die "expected $PROXY_WASM"
[[ -x "$WASMOS" ]] || die "expected $WASMOS"

# --- 2. shared trap-cleanup infrastructure ----------------------------

ORIGIN_LOG="$(mktemp -t wasmos-rp-origin-XXXXXX.log)"
PROXY_LOG=""     # (re)set each time the proxy is (re)launched
ORIGIN_PID=""
PROXY_PID=""

cleanup() {
    local rc=$?
    if [[ -n "$PROXY_PID" ]] && kill -0 "$PROXY_PID" 2>/dev/null; then
        kill "$PROXY_PID" 2>/dev/null || true
        wait "$PROXY_PID" 2>/dev/null || true
    fi
    if [[ -n "$ORIGIN_PID" ]] && kill -0 "$ORIGIN_PID" 2>/dev/null; then
        kill "$ORIGIN_PID" 2>/dev/null || true
        wait "$ORIGIN_PID" 2>/dev/null || true
    fi
    if [[ $rc -ne 0 ]]; then
        printf '\n[smoke] origin log follows:\n' >&2
        cat "$ORIGIN_LOG" >&2 || true
        if [[ -n "$PROXY_LOG" && -f "$PROXY_LOG" ]]; then
            printf '\n[smoke] proxy log follows:\n' >&2
            cat "$PROXY_LOG" >&2 || true
        fi
    fi
    rm -f "$ORIGIN_LOG" "$PROXY_LOG" 2>/dev/null || true
    exit $rc
}
trap cleanup EXIT

# Kill the current proxy PID (if any) and wait. Used between phases
# so the next launch can bind the same port cleanly.
kill_proxy() {
    if [[ -n "$PROXY_PID" ]] && kill -0 "$PROXY_PID" 2>/dev/null; then
        kill "$PROXY_PID" 2>/dev/null || true
        wait "$PROXY_PID" 2>/dev/null || true
    fi
    PROXY_PID=""
    # macOS Ventura+ takes a moment to release the port; retry
    # binding rather than hard-sleep. wait_ready in the next launch
    # handles the tail latency for us.
    :
}

# --- 3. launch the origin --------------------------------------------

log "launching origin: $WASMOS http serve $ORIGIN_WASM --listen $ORIGIN_LISTEN"
"$WASMOS" http serve "$ORIGIN_WASM" \
    --listen "$ORIGIN_LISTEN" \
    >"$ORIGIN_LOG" 2>&1 &
ORIGIN_PID=$!
wait_ready "$ORIGIN_BASE/hello" || die "origin did not become ready"

# --- 4. phase 1 — straight forwarding + POST echo --------------------

PROXY_LOG="$(mktemp -t wasmos-rp-proxy-XXXXXX.log)"
log "launching proxy (phase 1): --env WASMOS_PROXY_UPSTREAM=$ORIGIN_BASE --allow-outbound $ORIGIN_LISTEN"
"$WASMOS" http serve "$PROXY_WASM" \
    --listen "$PROXY_LISTEN" \
    --env "WASMOS_PROXY_UPSTREAM=$ORIGIN_BASE" \
    --allow-outbound "$ORIGIN_LISTEN" \
    >"$PROXY_LOG" 2>&1 &
PROXY_PID=$!
wait_ready "$PROXY_BASE/hello" || die "proxy did not become ready (phase 1)"

log "GET /hello — proxy vs direct-origin body match"
DIRECT="$(curl -sSf "$ORIGIN_BASE/hello")" || die "direct GET /hello failed"
PROXIED="$(curl -sSf "$PROXY_BASE/hello")" || die "proxied GET /hello failed"
if [[ "$DIRECT" != "$PROXIED" ]]; then
    die "body mismatch: direct=$DIRECT proxied=$PROXIED"
fi

log "POST /echo — body round-trips through the proxy"
ECHO_BODY="ping-$(date +%s)"
ECHOED="$(curl -sSf -X POST --data-binary "$ECHO_BODY" "$PROXY_BASE/echo")" \
    || die "POST /echo failed"
if [[ "$ECHOED" != "$ECHO_BODY" ]]; then
    die "echo body mismatch: sent=$ECHO_BODY got=$ECHOED"
fi

# --- 5. phase 2 — strip-prefix mode -----------------------------------

kill_proxy
rm -f "$PROXY_LOG"
PROXY_LOG="$(mktemp -t wasmos-rp-proxy-XXXXXX.log)"
log "launching proxy (phase 2): + --env WASMOS_PROXY_STRIP_PREFIX=/api"
"$WASMOS" http serve "$PROXY_WASM" \
    --listen "$PROXY_LISTEN" \
    --env "WASMOS_PROXY_UPSTREAM=$ORIGIN_BASE" \
    --env "WASMOS_PROXY_STRIP_PREFIX=/api" \
    --allow-outbound "$ORIGIN_LISTEN" \
    >"$PROXY_LOG" 2>&1 &
PROXY_PID=$!
# `/hello` is unprefixed, so the strip-prefix proxy returns 404 for
# it — poll a URL that we know it accepts.
wait_ready "$PROXY_BASE/api/hello" || die "proxy did not become ready (phase 2)"

log "GET /api/hello with strip-prefix — matches direct /hello"
PROXIED_API="$(curl -sSf "$PROXY_BASE/api/hello")" \
    || die "GET /api/hello failed"
if [[ "$DIRECT" != "$PROXIED_API" ]]; then
    die "strip-prefix mismatch: direct=$DIRECT proxied=$PROXIED_API"
fi

log "GET /hello without prefix in strip-mode → 404"
CODE_NOPREFIX="$(status_of "$PROXY_BASE/hello")"
if [[ "$CODE_NOPREFIX" != "404" ]]; then
    die "expected 404 for unprefixed URL in strip-mode, got $CODE_NOPREFIX"
fi

# --- 6. phase 3 — allow-list denial ----------------------------------

kill_proxy
rm -f "$PROXY_LOG"
PROXY_LOG="$(mktemp -t wasmos-rp-proxy-XXXXXX.log)"
log "launching proxy (phase 3): --allow-outbound example.com:443 (mismatched)"
"$WASMOS" http serve "$PROXY_WASM" \
    --listen "$PROXY_LISTEN" \
    --env "WASMOS_PROXY_UPSTREAM=$ORIGIN_BASE" \
    --allow-outbound "example.com:443" \
    >"$PROXY_LOG" 2>&1 &
PROXY_PID=$!
# The component is up and responds — but every outbound request is
# denied at the host hook, so /hello returns 502. Poll a URL that
# proves the listener is listening (we accept a 502 as "ready").
if ! wait_ready "$PROXY_BASE/hello"; then
    die "proxy did not become ready (phase 3)"
fi

log "GET /hello with mismatched --allow-outbound → expect 502, NOT 200"
CODE_DENIED="$(status_of "$PROXY_BASE/hello")"
if [[ "$CODE_DENIED" == "200" ]]; then
    die "SECURITY: mismatched allow-list returned 200 (should be 502)"
fi
if [[ "$CODE_DENIED" != "502" ]]; then
    die "expected 502 from allow-list denial, got $CODE_DENIED"
fi

# --- 7. phase 4 — missing WASMOS_PROXY_UPSTREAM ----------------------

kill_proxy
rm -f "$PROXY_LOG"
PROXY_LOG="$(mktemp -t wasmos-rp-proxy-XXXXXX.log)"
log "launching proxy (phase 4): no WASMOS_PROXY_UPSTREAM"
"$WASMOS" http serve "$PROXY_WASM" \
    --listen "$PROXY_LISTEN" \
    >"$PROXY_LOG" 2>&1 &
PROXY_PID=$!
if ! wait_ready "$PROXY_BASE/hello"; then
    die "proxy did not become ready (phase 4)"
fi

log "GET /hello with no upstream env → expect 503 with diagnostic body"
CODE_MISSING="$(status_of "$PROXY_BASE/hello")"
if [[ "$CODE_MISSING" != "503" ]]; then
    die "expected 503 for missing WASMOS_PROXY_UPSTREAM, got $CODE_MISSING"
fi
BODY_MISSING="$(curl -s "$PROXY_BASE/hello")"
case "$BODY_MISSING" in
    *WASMOS_PROXY_UPSTREAM*) : ;;  # good — diagnostic mentions the var
    *) die "expected diagnostic body naming WASMOS_PROXY_UPSTREAM, got: $BODY_MISSING" ;;
esac

# --- done ------------------------------------------------------------

echo "reverse-proxy demo OK"
