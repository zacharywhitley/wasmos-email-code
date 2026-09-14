#!/usr/bin/env bash
#
# demos/composed-app/smoke.sh — end-to-end smoke test for the
# "bundle three real components into one deployable .wasm via
# wasmos compose" framing.
#
# Steps:
#   1. Run build.sh (builds the router, the three adapters, and the
#      three real leaf apps; fuses each adapter+app pair via
#      `wac plug`; regenerates plan.json with real digests; runs
#      `wasmos compose plan.json -o dist/composed.wasm`).
#   2. Launch `wasmos http serve dist/composed.wasm` with:
#        --preopen ./www:/                        (for the static leaf; guest-root mount)
#        --env WASMOS_PROXY_UPSTREAM=…            (for the proxy leaf)
#        --allow-outbound $ORIGIN_LISTEN          (for the proxy leaf)
#      and an axum-based origin on a separate port for the proxy leaf
#      to forward to.
#   3. Curl each of the three prefixes and assert the expected
#      responses; assert a 404 for an unmatched prefix.
#
# Preopen mapping note: `--preopen $WWW_ABS:/` maps the demo's www dir
# to guest root, so app-static's URL-prefix router (see
# `crates/app-static/src/main.rs::route_preopen`) resolves the
# router-side `/static/*` URL 1:1 to files under `www/static/*`. A
# guest name other than `/` (say `/www`) would only match URLs whose
# top-level segment matches — which the router-level path passthrough
# rules out, since the router hands the static leaf the un-rewritten
# `/static/...` URL.
#
# Exits non-zero on the first failing assertion. Prints
# "composed-app demo OK" and exits 0 on full success.

set -eu

HERE="$(cd "$(dirname "$0")" && pwd)"
REPO_ROOT="$(cd "$HERE/../.." && pwd)"

COMPOSED="$HERE/dist/composed.wasm"
LISTEN="127.0.0.1:9300"
ORIGIN_LISTEN="127.0.0.1:9301"
BASE="http://$LISTEN"
ORIGIN_BASE="http://$ORIGIN_LISTEN"

# --- helpers ---------------------------------------------------------

log() { printf '[smoke] %s\n' "$*" >&2; }
die() { printf '[smoke] FAIL: %s\n' "$*" >&2; exit 1; }
status_of() { curl -s -o /dev/null -w '%{http_code}' "$1"; }

wait_ready() {
    local url="$1"
    local retries="${2:-30}"
    for _ in $(seq 1 "$retries"); do
        if curl -s -o /dev/null "$url"; then
            return 0
        fi
        sleep 1
    done
    return 1
}

# --- 1. build --------------------------------------------------------
# build.sh drives every prerequisite: wasm builds (leaves, router,
# adapters), plan regeneration, wasmos-cli --features compose,
# per-leaf `wac plug` fusion (Stage 1), and the router-level
# `wasmos compose` invocation (Stage 2). On success it creates
# $COMPOSED.
log "running build.sh"
"$HERE/build.sh" || die "build.sh exited non-zero (see output above)"

[[ -s "$COMPOSED" ]] || die "dist/composed.wasm was not produced (build.sh should have exited non-zero)"

# --- 2. build the origin the proxy leaf will forward to --------------
log "building wasmos-cli (native) — proxy origin needs one too"
cargo build --release -p wasmos-cli \
    --manifest-path "$REPO_ROOT/Cargo.toml" >/dev/null \
    || die "wasmos-cli build failed"

log "building wasmos-app-axum (origin for the proxy leaf)"
cargo build --release -p wasmos-app-axum --target wasm32-wasip2 \
    --manifest-path "$REPO_ROOT/Cargo.toml" >/dev/null \
    || die "wasmos-app-axum build failed"

WASMOS="$REPO_ROOT/target/release/wasmos"
ORIGIN_WASM="$REPO_ROOT/target/wasm32-wasip2/release/wasmos-app-axum.wasm"

# --- 3. launch origin ------------------------------------------------
ORIGIN_LOG="$(mktemp -t wasmos-composed-app-origin-XXXXXX.log)"
COMPOSED_LOG="$(mktemp -t wasmos-composed-app-composed-XXXXXX.log)"
WWW_ABS="$(cd "$HERE/www" && pwd)"
ORIGIN_PID=""
COMPOSED_PID=""

cleanup() {
    local rc=$?
    if [[ -n "$COMPOSED_PID" ]] && kill -0 "$COMPOSED_PID" 2>/dev/null; then
        kill "$COMPOSED_PID" 2>/dev/null || true
        wait "$COMPOSED_PID" 2>/dev/null || true
    fi
    if [[ -n "$ORIGIN_PID" ]] && kill -0 "$ORIGIN_PID" 2>/dev/null; then
        kill "$ORIGIN_PID" 2>/dev/null || true
        wait "$ORIGIN_PID" 2>/dev/null || true
    fi
    if [[ $rc -ne 0 ]]; then
        printf '\n[smoke] composed server log:\n' >&2
        cat "$COMPOSED_LOG" >&2 || true
        printf '\n[smoke] proxy origin log:\n' >&2
        cat "$ORIGIN_LOG" >&2 || true
    fi
    rm -f "$COMPOSED_LOG" "$ORIGIN_LOG" 2>/dev/null || true
    exit $rc
}
trap cleanup EXIT

log "launching origin: $WASMOS http serve $ORIGIN_WASM --listen $ORIGIN_LISTEN"
"$WASMOS" http serve "$ORIGIN_WASM" \
    --listen "$ORIGIN_LISTEN" \
    >"$ORIGIN_LOG" 2>&1 &
ORIGIN_PID=$!
wait_ready "$ORIGIN_BASE/hello" || die "origin did not become ready"

# --- 4. launch the composed artifact ---------------------------------
log "launching composed: $WASMOS http serve $COMPOSED --listen $LISTEN"
# WASMOS_PROXY_STRIP_PREFIX=/proxy lets the proxy leaf forward
# `/proxy/hello` upstream as `/hello`, which the axum origin handles.
# Without the strip, the origin would 404 (see the router's src/lib.rs
# comment on path-passthrough).
"$WASMOS" http serve "$COMPOSED" \
    --listen "$LISTEN" \
    --preopen "$WWW_ABS:/" \
    --env "WASMOS_PROXY_UPSTREAM=$ORIGIN_BASE" \
    --env "WASMOS_PROXY_STRIP_PREFIX=/proxy" \
    --allow-outbound "$ORIGIN_LISTEN" \
    >"$COMPOSED_LOG" 2>&1 &
COMPOSED_PID=$!
wait_ready "$BASE/static/index.html" || die "composed server did not become ready"

# --- 5. assertions ---------------------------------------------------
# The router does path PREFIX dispatch, not path REWRITING — it hands
# each leaf the original `IncomingRequest` unchanged. So each assertion
# reflects what the real leaf produces given its slice of the URL space:
#   - static: filesystem mirror at www/static/index.html (see README)
#   - axum:   dispatched on axum's real route names, not a synthetic prefix
#   - proxy:  strips /proxy before forwarding upstream (env-configured)
log "GET /static/index.html — must hit the static-file leaf"
BODY="$(curl -sSf "$BASE/static/index.html")" \
    || die "GET /static/index.html failed"
[[ "$BODY" == *"hello from a composed static leaf"* ]] \
    || die "static leaf body did not contain expected marker; got: $BODY"

log "GET /hello — must hit the axum leaf (matches axum's /hello route directly)"
BODY_API="$(curl -sSf "$BASE/hello")" \
    || die "GET /hello failed"
[[ "$BODY_API" == *"hello, world"* ]] \
    || die "axum leaf body did not contain expected marker; got: $BODY_API"

log "GET /proxy/hello — must hit the proxy leaf (forwards /hello to origin after prefix strip)"
BODY_PROXY="$(curl -sSf "$BASE/proxy/hello")" \
    || die "GET /proxy/hello failed"
[[ "$BODY_PROXY" == *"hello, world"* ]] \
    || die "proxy leaf did not deliver the origin's /hello body; got: $BODY_PROXY"

log "GET /nope — unmatched prefix must be a 404 from the router"
CODE_NOPE="$(status_of "$BASE/nope")"
[[ "$CODE_NOPE" == "404" ]] \
    || die "expected 404 for unmatched prefix, got $CODE_NOPE"

echo "composed-app demo OK"
