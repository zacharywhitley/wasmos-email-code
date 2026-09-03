#!/usr/bin/env bash
#
# demos/kv-store/smoke.sh — end-to-end smoke test for the
# "wasi:http/proxy component + kv capability grant" framing (round 12).
# Builds the component, boots the CLI with a seeded --kv-bucket, and
# drives every route the wasmos-app-kv crate claims to support.
#
# Exits non-zero on the first failing assertion. Prints
# "kv-store demo OK" and exits 0 on full success.

set -eu

REPO_ROOT="$(cd "$(dirname "$0")/../.." && pwd)"

# Unusual localhost port so we don't collide with a routine
# `wasmos http serve --listen 127.0.0.1:8080` a developer might have
# running elsewhere. Round 10's static-site demo uses 9099; round 11's
# reverse-proxy uses 9200; keep the pattern going with 9300.
LISTEN="127.0.0.1:9300"
BASE="http://$LISTEN"
BUCKET="default"
SEED_JSON='{"greeting":"hello"}'

# --- helpers ---------------------------------------------------------

log() { printf '[smoke] %s\n' "$*" >&2; }
die() { printf '[smoke] FAIL: %s\n' "$*" >&2; exit 1; }

# Status-only fetch — do not follow redirects, do not print body.
status_of() { curl -s -o /dev/null -w '%{http_code}' "$@"; }

# --- 1. build the component ------------------------------------------

log "building wasmos-app-kv (wasm32-wasip2)"
cargo build --release -p wasmos-app-kv --target wasm32-wasip2 \
    --manifest-path "$REPO_ROOT/Cargo.toml" >/dev/null \
    || die "wasmos-app-kv build failed"

COMPONENT="$REPO_ROOT/target/wasm32-wasip2/release/wasmos-app-kv.wasm"
[[ -f "$COMPONENT" ]] || die "expected component at $COMPONENT (build succeeded but artifact missing)"

# --- 2. build the CLI -------------------------------------------------

log "building wasmos-cli (native)"
cargo build --release -p wasmos-cli \
    --manifest-path "$REPO_ROOT/Cargo.toml" >/dev/null \
    || die "wasmos-cli build failed"

WASMOS="$REPO_ROOT/target/release/wasmos"
[[ -x "$WASMOS" ]] || die "expected wasmos binary at $WASMOS"

# --- 3. launch the server --------------------------------------------

LOG_FILE="$(mktemp -t wasmos-kv-smoke-XXXXXX.log)"
log "starting: $WASMOS http serve $COMPONENT \\"
log "    --listen $LISTEN \\"
log "    --env WASMOS_KV_BUCKET=$BUCKET \\"
log "    --kv-bucket '$BUCKET:$SEED_JSON'"
"$WASMOS" http serve "$COMPONENT" \
    --listen "$LISTEN" \
    --env "WASMOS_KV_BUCKET=$BUCKET" \
    --kv-bucket "$BUCKET:$SEED_JSON" \
    >"$LOG_FILE" 2>&1 &
PID=$!

# Kill the server on any exit (assertion failure, ctrl-c, normal
# completion). Also dump the server log on failure so the operator
# doesn't have to hunt for /tmp/wasmos-kv-smoke-*.log.
cleanup() {
    local rc=$?
    if kill -0 "$PID" 2>/dev/null; then
        kill "$PID" 2>/dev/null || true
        wait "$PID" 2>/dev/null || true
    fi
    if [[ $rc -ne 0 ]]; then
        printf '\n[smoke] server log follows:\n' >&2
        cat "$LOG_FILE" >&2 || true
    fi
    rm -f "$LOG_FILE"
    exit $rc
}
trap cleanup EXIT

# --- 4. wait for readiness -------------------------------------------

log "waiting for $BASE to become reachable"
# The seed added a `greeting` key, so `/kv/greeting` is guaranteed to
# resolve to a live 200 once the server is up — using that as the
# readiness probe doubles as a first assertion.
if ! curl --retry 30 --retry-delay 1 --retry-connrefused -sf \
    "$BASE/kv/greeting" >/dev/null; then
    die "server did not become ready (see log above)"
fi

# --- 5. assertions ---------------------------------------------------

# 5a: GET /kv/greeting — the seeded key must return `hello`, no more,
# no less. `-D -` writes response headers to stdout together with the
# body so we can also check Content-Type in one shot.
log "GET /kv/greeting (expect body 'hello')"
BODY="$(curl -sSf "$BASE/kv/greeting")"
[[ "$BODY" == "hello" ]] \
    || die "/kv/greeting body expected 'hello', got: '$BODY'"

CT="$(curl -sSfI "$BASE/kv/greeting" \
    | awk 'BEGIN{IGNORECASE=1}
           tolower($1) ~ "^content-type:" { sub(/^[^:]*:[[:space:]]*/, ""); sub(/\r$/, ""); print; exit }')"
[[ "$CT" == application/octet-stream* ]] \
    || die "/kv/greeting Content-Type expected application/octet-stream, got: '$CT'"

# 5b: PUT /kv/counter with body `42` — expect 204 No Content.
log "PUT /kv/counter with body '42' (expect 204)"
PUT_CODE="$(status_of -X PUT --data '42' "$BASE/kv/counter")"
[[ "$PUT_CODE" == "204" ]] \
    || die "PUT /kv/counter expected 204, got: $PUT_CODE"

# 5c: GET /kv/counter — must round-trip the freshly-PUT value.
log "GET /kv/counter (expect body '42')"
GET_BODY="$(curl -sSf "$BASE/kv/counter")"
[[ "$GET_BODY" == "42" ]] \
    || die "/kv/counter body expected '42', got: '$GET_BODY'"

# 5d: DELETE /kv/greeting — the seeded key exists, so 204.
log "DELETE /kv/greeting (expect 204)"
DEL_CODE="$(status_of -X DELETE "$BASE/kv/greeting")"
[[ "$DEL_CODE" == "204" ]] \
    || die "DELETE /kv/greeting expected 204, got: $DEL_CODE"

# 5e: GET /kv/greeting after delete — must be 404 (the guest calls
# `exists` before `delete` on the DELETE path, so it distinguishes
# absent from present-and-now-gone).
log "GET /kv/greeting after delete (expect 404)"
POST_DEL_CODE="$(status_of "$BASE/kv/greeting")"
[[ "$POST_DEL_CODE" == "404" ]] \
    || die "/kv/greeting after delete expected 404, got: $POST_DEL_CODE"

# 5f: GET /kv — expect a JSON array containing "counter" but NOT
# "greeting" (we just deleted greeting). Order isn't guaranteed by
# the WIT (list-keys iterates HashMap), so grep both directions.
log "GET /kv (expect JSON array with 'counter', without 'greeting')"
KEYS_BODY="$(curl -sSf "$BASE/kv")"
[[ "$KEYS_BODY" == \[* && "$KEYS_BODY" == *\] ]] \
    || die "/kv body must be a JSON array, got: '$KEYS_BODY'"
[[ "$KEYS_BODY" == *'"counter"'* ]] \
    || die "/kv JSON array must contain 'counter', got: '$KEYS_BODY'"
if [[ "$KEYS_BODY" == *'"greeting"'* ]]; then
    die "/kv JSON array must NOT contain 'greeting' after delete, got: '$KEYS_BODY'"
fi

# 5g: also assert that the startup log line carries the kv_buckets
# field, so a broken plumbing (dropped somewhere between parse and
# info!) can't quietly regress in a future refactor.
#
# tracing-subscriber prints field names with ANSI escapes between the
# name and the `=`; grep for the bare word plus a separate check for
# the bucket name to stay resilient to ANSI presence/absence.
log "checking startup log includes kv_buckets"
if ! grep -q 'kv_buckets' "$LOG_FILE"; then
    die "startup log missing kv_buckets field (see log above)"
fi
if ! grep -q '"default"' "$LOG_FILE"; then
    die "startup log kv_buckets missing 'default' bucket (see log above)"
fi

# --- 5h. atomics (round 13) -----------------------------------------
#
# `POST /kv/incr/{key}` runs against `wasi:keyvalue/atomics.increment`.
# The task-mandated stress test is 5 sequential +1 increments on a
# missing key, then a GET that must return the 8-byte big-endian s64
# encoding of 5. Missing key = start-at-zero is the load-bearing
# behavior; a naive implementation would return an error for the first
# call and force the caller to seed the key.
#
# Use a fresh key name (`hits`, not `counter`) so this test isn't
# entangled with the earlier PUT /kv/counter which wrote an ASCII "42"
# payload — the atomics counter format is a fixed 8-byte big-endian
# s64, and the host rejects mixing the two encodings on one key by
# design (see kv.rs `decode_counter`).
log "POST /kv/incr/hits x5 with delta=1"
for i in 1 2 3 4 5; do
    RESP="$(curl -sSf -X POST --data '1' "$BASE/kv/incr/hits")"
    # Response is `<new_value>\n`. Strip whitespace and compare.
    RESP_TRIM="$(printf '%s' "$RESP" | tr -d '[:space:]')"
    [[ "$RESP_TRIM" == "$i" ]] \
        || die "POST /kv/incr/hits iteration $i expected body '$i', got: '$RESP_TRIM'"
done

# `GET /kv/hits` returns the raw stored bytes as
# application/octet-stream. For an atomics counter that's a fixed
# 8-byte big-endian s64. xxd it to hex and compare.
log "GET /kv/hits (expect 8 bytes = big-endian s64 of 5)"
HEX="$(curl -sSf "$BASE/kv/hits" | xxd -p -c 64 | tr -d '\n')"
[[ "$HEX" == "0000000000000005" ]] \
    || die "GET /kv/hits atomics bytes expected 0000000000000005, got: '$HEX'"

# Also assert negative delta works — the whole reason wasmos-cli uses
# `s64` instead of the upstream `u64`. `--data-binary` because a bare
# `-1` starting with `-` would otherwise confuse curl's --data (which
# treats `-` as "read from stdin").
log "POST /kv/incr/hits with delta=-2 (expect body '3')"
NEG_BODY="$(curl -sSf -X POST --data-binary '-2' "$BASE/kv/incr/hits")"
NEG_TRIM="$(printf '%s' "$NEG_BODY" | tr -d '[:space:]')"
[[ "$NEG_TRIM" == "3" ]] \
    || die "POST /kv/incr/hits delta=-2 expected '3', got: '$NEG_TRIM'"

# --- 5i. batch (round 13) -------------------------------------------
#
# `POST /kv/batch/set` writes several keys in one call under a single
# host-side write-lock; values are base64-encoded in the JSON body.
# echo -n so we don't append a newline that would corrupt the base64.
log "POST /kv/batch/set with three keys"
# base64: alpha->YQ==, beta->Yg==, empty->""
SET_CODE="$(status_of -X POST \
    -H 'content-type: application/json' \
    --data '{"alpha":"YQ==","beta":"Yg==","empty":""}' \
    "$BASE/kv/batch/set")"
[[ "$SET_CODE" == "204" ]] \
    || die "POST /kv/batch/set expected 204, got: $SET_CODE"

# `POST /kv/batch/get` reads them back plus one missing key. The
# response is a JSON object with base64 values (or null for missing).
# Keys come out alphabetized (BTreeMap ordering in the guest encoder).
log "POST /kv/batch/get with four keys (three present, one missing)"
GET_BODY="$(curl -sSf -X POST \
    -H 'content-type: application/json' \
    --data '["alpha","beta","empty","ghost"]' \
    "$BASE/kv/batch/get")"
# Assert each key is represented. Order is alphabetized so we can pin
# the whole shape rather than grepping piece by piece.
EXPECTED='{"alpha":"YQ==","beta":"Yg==","empty":"","ghost":null}'
[[ "$GET_BODY" == "$EXPECTED" ]] \
    || die "POST /kv/batch/get expected $EXPECTED, got: '$GET_BODY'"

# `POST /kv/batch/delete` removes both known keys plus a nonexistent
# one — missing keys must be silently skipped (matches the WIT
# contract and the host implementation).
log "POST /kv/batch/delete with two present + one missing (expect 204)"
DEL_CODE="$(status_of -X POST \
    -H 'content-type: application/json' \
    --data '["alpha","beta","ghost"]' \
    "$BASE/kv/batch/delete")"
[[ "$DEL_CODE" == "204" ]] \
    || die "POST /kv/batch/delete expected 204, got: $DEL_CODE"

# Verify the deletes landed: GET on the deleted keys must be 404, and
# the still-present "empty" key must be reachable (204/200 with an
# empty body — the get_key handler returns 200 for empty values).
log "GET /kv/alpha after batch/delete (expect 404)"
POST_DEL_ALPHA="$(status_of "$BASE/kv/alpha")"
[[ "$POST_DEL_ALPHA" == "404" ]] \
    || die "/kv/alpha after batch/delete expected 404, got: $POST_DEL_ALPHA"

log "GET /kv/empty after batch/delete (expect 200 with empty body)"
EMPTY_BODY="$(curl -sSf "$BASE/kv/empty")"
[[ -z "$EMPTY_BODY" ]] \
    || die "/kv/empty expected empty body, got: '$EMPTY_BODY'"

# --- 6. done ---------------------------------------------------------

log "kv-store demo OK"
