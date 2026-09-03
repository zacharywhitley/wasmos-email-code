#!/usr/bin/env bash
#
# demos/static-site/smoke.sh — end-to-end smoke test for the
# "wasi:http/proxy component + filesystem capability grant"
# framing. Builds the component, boots the CLI with a --preopen for
# the demo tree, and drives every capability the app-static crate
# claims to support (index fallback, MIME detection, nested paths,
# 404, path-traversal rejection).
#
# Exits non-zero on the first failing assertion. Prints
# "static-site demo OK" and exits 0 on full success.

set -eu

REPO_ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
DEMO_DIR="$REPO_ROOT/demos/static-site"
WWW_DIR="$DEMO_DIR/www"
DOCS_DIR="$DEMO_DIR/docs"

# Bind to an unusual localhost port so we don't collide with a
# routine `wasmos http serve --listen 127.0.0.1:8080` a developer
# might have running elsewhere. The multi-preopen phase uses the
# adjacent port so we can run both servers in one script without
# tearing down + rebinding.
LISTEN="127.0.0.1:9099"
BASE="http://$LISTEN"
LISTEN2="127.0.0.1:9100"
BASE2="http://$LISTEN2"

# --- helpers ---------------------------------------------------------

log() { printf '[smoke] %s\n' "$*" >&2; }
die() { printf '[smoke] FAIL: %s\n' "$*" >&2; exit 1; }

# curl -f flag alone turns HTTP >= 400 into a non-zero exit, but does
# NOT print the body — for our assertions we want to see it, so we
# use -sSf and capture stdout ourselves.
curl_body() { curl -sSf "$1"; }

# Grab a header value from a full response. Case-insensitive header
# match; whitespace-strips the value.
header_of() {
    local url="$1"
    local name="$2"
    curl -sSfI "$url" \
        | awk -v h="$(echo "$name" | tr '[:upper:]' '[:lower:]')" '
            BEGIN{IGNORECASE=1}
            tolower($1) ~ "^" h ":" {
                sub(/^[^:]*:[[:space:]]*/, "")
                sub(/\r$/, "")
                print
                exit
            }
        '
}

# Full response status code, no body follow.
status_of() {
    curl -s -o /dev/null -w '%{http_code}' "$1"
}

# --- 1. build the component ------------------------------------------

log "building wasmos-app-static (wasm32-wasip2)"
cargo build --release -p wasmos-app-static --target wasm32-wasip2 \
    --manifest-path "$REPO_ROOT/Cargo.toml" >/dev/null \
    || die "wasmos-app-static build failed"

COMPONENT="$REPO_ROOT/target/wasm32-wasip2/release/wasmos-app-static.wasm"
[[ -f "$COMPONENT" ]] || die "expected component at $COMPONENT (build succeeded but artifact missing)"

# --- 2. build the CLI -------------------------------------------------
#
# Best-effort: if the CLI compiles, rebuild it so we're testing against
# the freshest host. If it doesn't (e.g. another workspace crate is
# mid-refactor), we fall back to a previously-built `wasmos` binary at
# target/release/wasmos when one is present — the app-static component
# is what this smoke test actually exercises, and the CLI is just the
# host that launches it.

WASMOS="$REPO_ROOT/target/release/wasmos"

log "building wasmos-cli (native)"
if cargo build --release -p wasmos-cli \
        --manifest-path "$REPO_ROOT/Cargo.toml" >/dev/null 2>&1; then
    log "wasmos-cli build OK"
else
    if [[ -x "$WASMOS" ]]; then
        log "wasmos-cli build failed; falling back to pre-built $WASMOS"
    else
        die "wasmos-cli build failed and no pre-built binary at $WASMOS"
    fi
fi

[[ -x "$WASMOS" ]] || die "expected wasmos binary at $WASMOS"

# --- 3. launch the server --------------------------------------------

LOG_FILE="$(mktemp -t wasmos-static-smoke-XXXXXX.log)"
# Realpath the demo tree so the preopen resolves the same way whether
# smoke.sh is invoked from the repo root or the demo directory.
WWW_ABS="$(cd "$WWW_DIR" && pwd)"

# Round-11 assertions use a root-mount preopen (`--preopen HOST:/`),
# which is the compat shape the new multi-preopen router preserves.
# The round-fanout-2 phase below re-launches with two prefixed
# preopens on a different port to cover the new routing.
log "starting: $WASMOS http serve $COMPONENT --listen $LISTEN --preopen \"$WWW_ABS:/\""
"$WASMOS" http serve "$COMPONENT" \
    --listen "$LISTEN" \
    --preopen "$WWW_ABS:/" \
    >"$LOG_FILE" 2>&1 &
PID=$!

# Track the second server too; PID2 is set once we launch the
# multi-preopen phase below. Empty means "not started yet".
PID2=""
LOG_FILE2=""

# Kill both servers on any exit (assertion failure, ctrl-c, normal
# completion). Also dump the server logs on failure so the operator
# doesn't have to hunt for /tmp/wasmos-static-smoke-*.log.
cleanup() {
    local rc=$?
    if kill -0 "$PID" 2>/dev/null; then
        kill "$PID" 2>/dev/null || true
        wait "$PID" 2>/dev/null || true
    fi
    if [[ -n "$PID2" ]] && kill -0 "$PID2" 2>/dev/null; then
        kill "$PID2" 2>/dev/null || true
        wait "$PID2" 2>/dev/null || true
    fi
    if [[ $rc -ne 0 ]]; then
        printf '\n[smoke] server log follows:\n' >&2
        cat "$LOG_FILE" >&2 || true
        if [[ -n "$LOG_FILE2" && -f "$LOG_FILE2" ]]; then
            printf '\n[smoke] multi-preopen server log follows:\n' >&2
            cat "$LOG_FILE2" >&2 || true
        fi
    fi
    rm -f "$LOG_FILE"
    [[ -n "$LOG_FILE2" ]] && rm -f "$LOG_FILE2"
    exit $rc
}
trap cleanup EXIT

# --- 4. wait for readiness -------------------------------------------

log "waiting for $BASE to become reachable"
# --retry with --retry-connrefused re-tries only on connection
# failure, not on HTTP 4xx/5xx, so we don't paper over a bad startup.
if ! curl --retry 30 --retry-delay 1 --retry-connrefused -sf \
    "$BASE/index.html" >/dev/null; then
    die "server did not become ready (see log above)"
fi

# --- 5. assertions ---------------------------------------------------

# 5a: /index.html -> the exact HTML body + Content-Type text/html.
log "GET /index.html"
BODY="$(curl_body "$BASE/index.html")"
[[ "$BODY" == *"hello from a wasm static server"* ]] \
    || die "/index.html body did not contain expected marker; got: $BODY"
CT="$(header_of "$BASE/index.html" content-type)"
[[ "$CT" == text/html* ]] \
    || die "/index.html Content-Type expected text/html*, got: $CT"

# 5b: / (root) -> same body as /index.html (index fallback works).
log "GET /"
BODY_ROOT="$(curl_body "$BASE/")"
[[ "$BODY_ROOT" == *"hello from a wasm static server"* ]] \
    || die "/ (root) did not fall back to index.html; got: $BODY_ROOT"

# 5c: /style.css -> body + Content-Type text/css.
log "GET /style.css"
BODY_CSS="$(curl_body "$BASE/style.css")"
[[ "$BODY_CSS" == *"font-family: sans-serif"* ]] \
    || die "/style.css body did not contain expected marker; got: $BODY_CSS"
CT_CSS="$(header_of "$BASE/style.css" content-type)"
[[ "$CT_CSS" == text/css* ]] \
    || die "/style.css Content-Type expected text/css*, got: $CT_CSS"

# 5d: /img/pixel.png -> bytes + Content-Type image/png.
# Binary body — sizes must match, don't compare as strings.
log "GET /img/pixel.png"
TMP_PNG="$(mktemp -t wasmos-pixel-XXXXXX.png)"
trap 'rm -f "$TMP_PNG"; cleanup' EXIT
curl -sSf "$BASE/img/pixel.png" -o "$TMP_PNG" \
    || die "/img/pixel.png request failed"
EXPECTED_BYTES="$(wc -c <"$WWW_ABS/img/pixel.png" | tr -d ' ')"
ACTUAL_BYTES="$(wc -c <"$TMP_PNG" | tr -d ' ')"
[[ "$EXPECTED_BYTES" == "$ACTUAL_BYTES" ]] \
    || die "/img/pixel.png size mismatch: expected $EXPECTED_BYTES, got $ACTUAL_BYTES"
CT_PNG="$(header_of "$BASE/img/pixel.png" content-type)"
[[ "$CT_PNG" == image/png* ]] \
    || die "/img/pixel.png Content-Type expected image/png*, got: $CT_PNG"

# 5e: /nested/deeper.html -> the nested body (proves the / -> subdir
# traversal + the recursive open works).
log "GET /nested/deeper.html"
BODY_NESTED="$(curl_body "$BASE/nested/deeper.html")"
[[ "$BODY_NESTED" == *"deeper"* ]] \
    || die "/nested/deeper.html body did not contain expected marker; got: $BODY_NESTED"

# 5f: /does-not-exist -> 404.
log "GET /does-not-exist"
CODE_404="$(status_of "$BASE/does-not-exist")"
[[ "$CODE_404" == "404" ]] \
    || die "/does-not-exist expected 404, got: $CODE_404"

# 5g: path traversal attempt — MUST NOT return 200. curl passes
# `../etc/passwd` through as-is with --path-as-is; without it curl
# would collapse the `..` client-side and we'd never reach the
# guest. The exact status is app-dependent (400 from the sanitizer,
# 404 if collapsed elsewhere), but 200 is a security failure.
log "GET /../etc/passwd (traversal attempt)"
CODE_TRAV="$(curl -s -o /dev/null -w '%{http_code}' --path-as-is "$BASE/../etc/passwd")"
if [[ "$CODE_TRAV" == "200" ]]; then
    die "path-traversal request unexpectedly returned 200 — capability escape"
fi
log "traversal attempt correctly rejected (status=$CODE_TRAV)"

# 5h: ETag round-trip.
#
# First fetch: capture the ETag header. The server MUST emit one for
# every 200 — round 11 introduces this, so absence is a regression.
# Second fetch: send If-None-Match with that value. Response MUST be
# 304 with an empty body (RFC 7232 §4.1 forbids a body on 304).
log "GET /index.html — capturing ETag"
ETAG="$(header_of "$BASE/index.html" etag)"
[[ -n "$ETAG" ]] \
    || die "/index.html did not include an ETag header"
[[ "$ETAG" == \"*\" ]] \
    || die "/index.html ETag should be a quoted opaque string, got: $ETAG"

log "GET /index.html with If-None-Match — expecting 304 + empty body"
INM_TMP="$(mktemp -t wasmos-inm-XXXXXX.body)"
trap 'rm -f "$TMP_PNG" "$INM_TMP"; cleanup' EXIT
INM_CODE="$(curl -s -o "$INM_TMP" -w '%{http_code}' \
    -H "If-None-Match: $ETAG" \
    "$BASE/index.html")"
[[ "$INM_CODE" == "304" ]] \
    || die "If-None-Match=<etag> expected 304, got: $INM_CODE"
INM_LEN="$(wc -c <"$INM_TMP" | tr -d ' ')"
[[ "$INM_LEN" == "0" ]] \
    || die "304 response body must be empty, got $INM_LEN bytes"

# Also verify a mismatched If-None-Match still returns 200 + body,
# so we know the 304 wasn't just a "handler always returns 304" bug.
log "GET /index.html with wrong If-None-Match — expecting 200"
BAD_INM_CODE="$(curl -s -o /dev/null -w '%{http_code}' \
    -H 'If-None-Match: "definitely-not-the-etag"' \
    "$BASE/index.html")"
[[ "$BAD_INM_CODE" == "200" ]] \
    || die "wrong If-None-Match expected 200, got: $BAD_INM_CODE"

# 5i: Range request — closed range.
#
# `Range: bytes=0-9` on index.html → 206 with Content-Range and
# exactly 10 bytes in the body. The exact 10-byte prefix depends on
# the file contents but bytes 0..9 of the demo index are known
# ("<h1>hello ") so we also grep for that prefix.
log "GET /index.html with Range: bytes=0-9 — expecting 206"
RANGE_TMP="$(mktemp -t wasmos-range-XXXXXX.body)"
trap 'rm -f "$TMP_PNG" "$INM_TMP" "$RANGE_TMP"; cleanup' EXIT
RANGE_CODE="$(curl -s -o "$RANGE_TMP" -w '%{http_code}' \
    -H 'Range: bytes=0-9' \
    "$BASE/index.html")"
[[ "$RANGE_CODE" == "206" ]] \
    || die "Range: bytes=0-9 expected 206, got: $RANGE_CODE"
RANGE_LEN="$(wc -c <"$RANGE_TMP" | tr -d ' ')"
[[ "$RANGE_LEN" == "10" ]] \
    || die "Range 0-9 body must be exactly 10 bytes, got $RANGE_LEN"

# Content-Range header — grab from a fresh curl since header_of takes
# only URL args. Do a HEAD-equivalent call with the same Range header.
CR="$(curl -sI -H 'Range: bytes=0-9' "$BASE/index.html" \
    | awk '
        BEGIN{IGNORECASE=1}
        tolower($1) ~ "^content-range:" {
            sub(/^[^:]*:[[:space:]]*/, "")
            sub(/\r$/, "")
            print
            exit
        }
    ')"
INDEX_SIZE="$(wc -c <"$WWW_ABS/index.html" | tr -d ' ')"
[[ "$CR" == "bytes 0-9/$INDEX_SIZE" ]] \
    || die "Content-Range expected 'bytes 0-9/$INDEX_SIZE', got: $CR"

# 5j: Range request — malformed. `bytes=cheese` must be 416.
log "GET /index.html with malformed Range — expecting 416"
BAD_RANGE_CODE="$(curl -s -o /dev/null -w '%{http_code}' \
    -H 'Range: bytes=cheese' \
    "$BASE/index.html")"
[[ "$BAD_RANGE_CODE" == "416" ]] \
    || die "malformed Range expected 416, got: $BAD_RANGE_CODE"

# 5k: gzip compression.
#
# `curl --compressed` sends `Accept-Encoding: gzip, deflate` and
# transparently decompresses. On a text/css request that should:
#   (a) return `Content-Encoding: gzip` in the raw response, AND
#   (b) yield bytes identical to the on-disk file after decompress.
#
# The raw check is done with a plain `Accept-Encoding: gzip` GET; the
# round-trip check uses `--compressed` and diffs the decoded bytes.
log "GET /style.css with Accept-Encoding: gzip — expecting Content-Encoding: gzip"
CE="$(curl -sI -H 'Accept-Encoding: gzip' "$BASE/style.css" \
    | awk '
        BEGIN{IGNORECASE=1}
        tolower($1) ~ "^content-encoding:" {
            sub(/^[^:]*:[[:space:]]*/, "")
            sub(/\r$/, "")
            print
            exit
        }
    ')"
[[ "$CE" == "gzip" ]] \
    || die "Content-Encoding on gzip request expected 'gzip', got: '$CE'"

log "GET /style.css --compressed — expecting decompressed content matches on-disk"
DECOMP_TMP="$(mktemp -t wasmos-decomp-XXXXXX.css)"
trap 'rm -f "$TMP_PNG" "$INM_TMP" "$RANGE_TMP" "$DECOMP_TMP"; cleanup' EXIT
curl -s --compressed -o "$DECOMP_TMP" "$BASE/style.css" \
    || die "gzip fetch of /style.css failed"
diff -q "$DECOMP_TMP" "$WWW_ABS/style.css" >/dev/null \
    || die "gzip-decoded /style.css does not match on-disk file"

# 5l: gzip must NOT be applied to binary types even if requested.
log "GET /img/pixel.png with Accept-Encoding: gzip — must not gzip"
PNG_CE="$(curl -sI -H 'Accept-Encoding: gzip' "$BASE/img/pixel.png" \
    | awk '
        BEGIN{IGNORECASE=1}
        tolower($1) ~ "^content-encoding:" {
            sub(/^[^:]*:[[:space:]]*/, "")
            sub(/\r$/, "")
            print
            exit
        }
    ')"
[[ -z "$PNG_CE" ]] \
    || die "image/png must not be gzip'd, but Content-Encoding was: '$PNG_CE'"

# --- 6. multi-preopen routing (round fanout-2) -----------------------
#
# Launch a SECOND server instance with two preopens: `/www` and
# `/docs`. Same component binary, different capability grant. Then
# verify:
#   - `/www/index.html` serves the www content
#   - `/docs/readme.html` serves the docs content
#   - `/nowhere` returns 404 with a body naming both preopens

DOCS_ABS="$(cd "$DOCS_DIR" && pwd)"
LOG_FILE2="$(mktemp -t wasmos-static-smoke2-XXXXXX.log)"

log "starting: $WASMOS http serve $COMPONENT --listen $LISTEN2 --preopen \"$WWW_ABS:/www\" --preopen \"$DOCS_ABS:/docs\""
"$WASMOS" http serve "$COMPONENT" \
    --listen "$LISTEN2" \
    --preopen "$WWW_ABS:/www" \
    --preopen "$DOCS_ABS:/docs" \
    >"$LOG_FILE2" 2>&1 &
PID2=$!

log "waiting for $BASE2 to become reachable"
if ! curl --retry 30 --retry-delay 1 --retry-connrefused -sf \
    "$BASE2/www/index.html" >/dev/null; then
    die "multi-preopen server did not become ready (see log above)"
fi

# 6a: /www/index.html — first preopen. Body must be the www content.
log "GET $BASE2/www/index.html"
BODY_WWW="$(curl_body "$BASE2/www/index.html")"
[[ "$BODY_WWW" == *"hello from a wasm static server"* ]] \
    || die "/www/index.html body did not contain expected www marker; got: $BODY_WWW"

# 6b: /docs/readme.html — second preopen. Body must be the docs content.
log "GET $BASE2/docs/readme.html"
BODY_DOCS="$(curl_body "$BASE2/docs/readme.html")"
[[ "$BODY_DOCS" == *"doc content"* ]] \
    || die "/docs/readme.html body did not contain expected docs marker; got: $BODY_DOCS"

# 6c: /nowhere — no preopen matches. Must be 404, and the body must
# name every preopen so the operator can see what IS mounted.
log "GET $BASE2/nowhere — expecting 404 mentioning both preopens"
NOWHERE_TMP="$(mktemp -t wasmos-nowhere-XXXXXX.body)"
trap 'rm -f "$TMP_PNG" "$INM_TMP" "$RANGE_TMP" "$DECOMP_TMP" "$NOWHERE_TMP"; cleanup' EXIT
NOWHERE_CODE="$(curl -s -o "$NOWHERE_TMP" -w '%{http_code}' "$BASE2/nowhere")"
[[ "$NOWHERE_CODE" == "404" ]] \
    || die "/nowhere expected 404, got: $NOWHERE_CODE"
NOWHERE_BODY="$(cat "$NOWHERE_TMP")"
[[ "$NOWHERE_BODY" == *"/www"* ]] \
    || die "/nowhere 404 body must mention /www preopen; got: $NOWHERE_BODY"
[[ "$NOWHERE_BODY" == *"/docs"* ]] \
    || die "/nowhere 404 body must mention /docs preopen; got: $NOWHERE_BODY"

# --- done ------------------------------------------------------------

echo "static-site demo OK"
