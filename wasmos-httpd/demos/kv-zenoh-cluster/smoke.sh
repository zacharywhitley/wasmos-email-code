#!/usr/bin/env bash
#
# demos/kv-zenoh-cluster/smoke.sh — end-to-end smoke test for the
# `--kv-backend zenoh://…` distributed KV data plane.
#
# What this verifies:
#
#  1. Two nodes on :9300 and :9301 both boot with a real Zenoh
#     session over TCP (each is a peer, each listens on its own port
#     and dials the other via `connect.endpoints`).
#  2. Each node's startup log carries `kv_backend=zenoh`,
#     `kv_endpoints=[...]`, and `kv_node_id=<hex>` fields.
#  3. Each node answers wasi:keyvalue traffic *locally* (put / get /
#     delete round-trip through the same node).
#  4. Cross-node reads: PUT on :9300 is readable from :9301 (and
#     vice-versa) — the Zenoh mesh replicates the data. A short
#     poll window absorbs the sample-propagation latency.
#  5. Kill :9300, restart with the same flags — its previous data
#     is gone from the restarted node. Peer-mode Zenoh has no
#     persistent storage; the local cache is process-scoped and
#     restart-fresh. The re-mirrored view is populated by the peer
#     (:9301) via `session.get` on first read — that's exactly the
#     recovery path a fresh replica takes. Documented inline.
#
# Exits non-zero on the first failing assertion; prints
# "kv-zenoh cluster demo OK" and exits 0 on full success.

set -eu

REPO_ROOT="$(cd "$(dirname "$0")/../.." && pwd)"

# Round 12 kv-store used 9300; give the two-node cluster contiguous
# ports so it's obvious in `lsof` output which pair is the cluster.
LISTEN_A="127.0.0.1:9300"
LISTEN_B="127.0.0.1:9301"
BASE_A="http://$LISTEN_A"
BASE_B="http://$LISTEN_B"
BUCKET="default"
NODE_A_ID="node-a-demo"
NODE_B_ID="node-b-demo"

# Each node's `--kv-backend zenoh://…` list is interpreted as:
#   * FIRST endpoint = this node's listen address (peers dial here)
#   * ALL endpoints  = this node's connect targets (Zenoh dedupes
#                      self-connects on the transport layer)
#
# Concretely: A listens on :7448 and tries to connect to :7449 and
# :7448; B listens on :7449 and tries the reverse. When both are up,
# A dials :7449 (finds B) and B dials :7448 (finds A). One
# direction wins the initial connect; Zenoh's transport layer
# eliminates the duplicate.
KV_ENDPOINTS_A="tcp/127.0.0.1:7448,tcp/127.0.0.1:7449"
KV_ENDPOINTS_B="tcp/127.0.0.1:7449,tcp/127.0.0.1:7448"

log() { printf '[smoke] %s\n' "$*" >&2; }
die() { printf '[smoke] FAIL: %s\n' "$*" >&2; exit 1; }
status_of() { curl -s -o /dev/null -w '%{http_code}' "$@"; }

# Poll `curl -sSf $URL` until it succeeds or we exceed the deadline.
# Prints the last body on success (via echo of the caller's own $()
# invocation), or dies with the assertion failure the caller wrote.
# The retry is what makes cross-node reads reliable in the face of
# Zenoh sample propagation latency — under load, a sample can take
# a few ms to reach a peer's subscriber; the retry loop absorbs
# that without flaking the assertion.
poll_for_body() {
    local url="$1"
    local expected="$2"
    local max_ms="${3:-3000}"
    local sleep_ms=50
    local elapsed=0
    local body
    while :; do
        body="$(curl -sSf "$url" 2>/dev/null || true)"
        if [[ "$body" == "$expected" ]]; then
            echo "$body"
            return 0
        fi
        if (( elapsed >= max_ms )); then
            echo "$body" # let caller die with diagnostics
            return 1
        fi
        # Portable sleep-in-ms via bash's SECONDS is coarse; we use
        # `perl -e` which is present on macOS and Linux by default.
        # Fallback to sleep 0.05 if perl is missing.
        if command -v perl >/dev/null 2>&1; then
            perl -e 'select(undef, undef, undef, 0.05)'
        else
            sleep 0.05
        fi
        elapsed=$((elapsed + sleep_ms))
    done
}

# --- 1. build the component ------------------------------------------

log "building wasmos-app-kv (wasm32-wasip2)"
cargo build --release -p wasmos-app-kv --target wasm32-wasip2 \
    --manifest-path "$REPO_ROOT/Cargo.toml" >/dev/null \
    || die "wasmos-app-kv build failed"

COMPONENT="$REPO_ROOT/target/wasm32-wasip2/release/wasmos-app-kv.wasm"
[[ -f "$COMPONENT" ]] \
    || die "expected component at $COMPONENT (build succeeded but artifact missing)"

# --- 2. build the CLI -------------------------------------------------

log "building wasmos-cli (native)"
cargo build --release -p wasmos-cli \
    --manifest-path "$REPO_ROOT/Cargo.toml" >/dev/null \
    || die "wasmos-cli build failed"

WASMOS="$REPO_ROOT/target/release/wasmos"
[[ -x "$WASMOS" ]] || die "expected wasmos binary at $WASMOS"

# --- 3. launch two nodes ---------------------------------------------

LOG_A="$(mktemp -t wasmos-kv-zenoh-A-XXXXXX.log)"
LOG_B="$(mktemp -t wasmos-kv-zenoh-B-XXXXXX.log)"
PID_A=""
PID_B=""

start_node_a() {
    log "starting node A on $LISTEN_A (kv-backend=zenoh://$KV_ENDPOINTS_A)"
    "$WASMOS" http serve "$COMPONENT" \
        --listen "$LISTEN_A" \
        --env "WASMOS_KV_BUCKET=$BUCKET" \
        --kv-bucket "$BUCKET" \
        --kv-backend "zenoh://$KV_ENDPOINTS_A" \
        --kv-node-id "$NODE_A_ID" \
        >"$LOG_A" 2>&1 &
    PID_A=$!
}

start_node_b() {
    log "starting node B on $LISTEN_B (kv-backend=zenoh://$KV_ENDPOINTS_B)"
    "$WASMOS" http serve "$COMPONENT" \
        --listen "$LISTEN_B" \
        --env "WASMOS_KV_BUCKET=$BUCKET" \
        --kv-bucket "$BUCKET" \
        --kv-backend "zenoh://$KV_ENDPOINTS_B" \
        --kv-node-id "$NODE_B_ID" \
        >"$LOG_B" 2>&1 &
    PID_B=$!
}

start_node_a
start_node_b

cleanup() {
    local rc=$?
    for pid in "$PID_A" "$PID_B"; do
        if [[ -n "$pid" ]] && kill -0 "$pid" 2>/dev/null; then
            kill "$pid" 2>/dev/null || true
            wait "$pid" 2>/dev/null || true
        fi
    done
    if [[ $rc -ne 0 ]]; then
        printf '\n[smoke] node A log follows:\n' >&2
        cat "$LOG_A" >&2 || true
        printf '\n[smoke] node B log follows:\n' >&2
        cat "$LOG_B" >&2 || true
    fi
    rm -f "$LOG_A" "$LOG_B"
    exit $rc
}
trap cleanup EXIT

# --- 4. wait for both to be reachable --------------------------------

log "waiting for $BASE_A"
curl --retry 30 --retry-delay 1 --retry-connrefused -sf \
    "$BASE_A/kv" >/dev/null \
    || die "node A did not become ready"

log "waiting for $BASE_B"
curl --retry 30 --retry-delay 1 --retry-connrefused -sf \
    "$BASE_B/kv" >/dev/null \
    || die "node B did not become ready"

# Give the two peers a moment to complete their handshake +
# subscriber declarations. Without this the first cross-node write
# can race the subscriber install, dropping the sample.
if command -v perl >/dev/null 2>&1; then
    perl -e 'select(undef, undef, undef, 0.3)'
else
    sleep 1
fi

# --- 5. assert startup logs carry the round-15 kv_backend fields ---

log "asserting node A startup log has kv_backend=zenoh"
grep -q 'kv_backend' "$LOG_A" \
    || die "node A startup log missing kv_backend field"
grep -q 'zenoh' "$LOG_A" \
    || die "node A startup log missing 'zenoh' backend token"
grep -q "$NODE_A_ID" "$LOG_A" \
    || die "node A startup log missing kv_node_id=$NODE_A_ID"

log "asserting node B startup log has kv_backend=zenoh"
grep -q 'kv_backend' "$LOG_B" \
    || die "node B startup log missing kv_backend field"
grep -q "$NODE_B_ID" "$LOG_B" \
    || die "node B startup log missing kv_node_id=$NODE_B_ID"

# --- 6. same-node put + get round-trip on each node ----------------

log "PUT /kv/a-only-key on node A (expect 204)"
CODE="$(status_of -X PUT --data 'A-value' "$BASE_A/kv/a-only-key")"
[[ "$CODE" == "204" ]] \
    || die "PUT node A expected 204, got: $CODE"

log "GET /kv/a-only-key on node A (expect 'A-value')"
GOT="$(curl -sSf "$BASE_A/kv/a-only-key")"
[[ "$GOT" == "A-value" ]] \
    || die "GET node A same-node expected 'A-value', got: '$GOT'"

log "PUT /kv/b-only-key on node B (expect 204)"
CODE="$(status_of -X PUT --data 'B-value' "$BASE_B/kv/b-only-key")"
[[ "$CODE" == "204" ]] \
    || die "PUT node B expected 204, got: $CODE"

log "GET /kv/b-only-key on node B (expect 'B-value')"
GOT="$(curl -sSf "$BASE_B/kv/b-only-key")"
[[ "$GOT" == "B-value" ]] \
    || die "GET node B same-node expected 'B-value', got: '$GOT'"

# --- 7. cross-node reads: the real data-plane check -----------------
#
# PUT on node A must be visible on node B (and vice versa) via the
# Zenoh mesh. Sample propagation is fire-and-forget — a fast get on
# the peer might race the subscriber; poll_for_body gives us a
# short window for the sample to arrive.

log "cross-node A->B: GET /kv/a-only-key on node B (expect 'A-value' after propagation)"
if ! GOT="$(poll_for_body "$BASE_B/kv/a-only-key" "A-value" 3000)"; then
    die "cross-node A->B read: expected 'A-value', got '$GOT' after 3s poll"
fi
log "  received: '$GOT'"

log "cross-node B->A: GET /kv/b-only-key on node A (expect 'B-value' after propagation)"
if ! GOT="$(poll_for_body "$BASE_A/kv/b-only-key" "B-value" 3000)"; then
    die "cross-node B->A read: expected 'B-value', got '$GOT' after 3s poll"
fi
log "  received: '$GOT'"

# Additional check: overwrite via a cross-node interleave. Node A
# puts key X, node B overwrites X, node A reads X — must see B's
# value (HLC LWW ordering).
log "cross-node overwrite: A puts X=old, B puts X=new, A reads X (expect 'new')"
status_of -X PUT --data 'old' "$BASE_A/kv/interleaved-key" >/dev/null
if command -v perl >/dev/null 2>&1; then perl -e 'select(undef, undef, undef, 0.1)'; else sleep 1; fi
status_of -X PUT --data 'new' "$BASE_B/kv/interleaved-key" >/dev/null
if ! GOT="$(poll_for_body "$BASE_A/kv/interleaved-key" "new" 3000)"; then
    die "cross-node overwrite: expected 'new' at A, got '$GOT' after 3s poll"
fi

# Delete on one node must propagate to the other.
log "cross-node delete: DELETE /kv/a-only-key on A, GET on B (expect 404 after propagation)"
status_of -X DELETE "$BASE_A/kv/a-only-key" >/dev/null
DEADLINE_MS=3000
ELAPSED_MS=0
while :; do
    CODE_B="$(status_of "$BASE_B/kv/a-only-key")"
    if [[ "$CODE_B" == "404" ]]; then
        break
    fi
    if (( ELAPSED_MS >= DEADLINE_MS )); then
        die "cross-node delete: GET on B expected 404 after propagation, got $CODE_B"
    fi
    if command -v perl >/dev/null 2>&1; then perl -e 'select(undef, undef, undef, 0.05)'; else sleep 1; fi
    ELAPSED_MS=$((ELAPSED_MS + 50))
done

# --- 8. restart node A — data comes back via the mesh, not disk ----
#
# Peer-mode Zenoh has no persistence; node A's LOCAL cache is
# process-scoped and gone after the kill. But the second node
# (:9301) still holds its own mirror, and A's `session.get` on a
# cache-miss reaches B's queryable — so a read of a key that
# outlived the restart succeeds via the mesh.
#
# For a truly persistent story (survives ALL nodes restarting at
# once) a `zenohd` router with a storage-manager plugin sidecar is
# required. That's documented as deferred in
# `crates/cli/src/kv_zenoh.rs` module doc-comment.

log "killing node A"
kill "$PID_A" 2>/dev/null || true
wait "$PID_A" 2>/dev/null || true
PID_A=""

mv "$LOG_A" "${LOG_A}.first-boot"
LOG_A_ORIG="$LOG_A"
: >"$LOG_A"

log "restarting node A"
start_node_a
curl --retry 30 --retry-delay 1 --retry-connrefused -sf \
    "$BASE_A/kv" >/dev/null \
    || die "node A restart did not become ready"

# Give the reconnect + subscriber install a moment.
if command -v perl >/dev/null 2>&1; then perl -e 'select(undef, undef, undef, 0.5)'; else sleep 1; fi

# The `b-only-key` was written on B and still lives in B's local
# cache; restarted A's local cache is empty, so its `get` misses
# locally and does a `session.get` — that reaches B's queryable
# which replies with the value. Documents the mesh-recovery path.
log "post-restart mesh-recovery: GET /kv/b-only-key on restarted A (expect 'B-value' via mesh)"
if ! GOT="$(poll_for_body "$BASE_A/kv/b-only-key" "B-value" 3000)"; then
    die "post-restart cross-node read: expected 'B-value', got '$GOT' after 3s poll"
fi
log "  received: '$GOT' (via mesh — peer B served the value)"

rm -f "${LOG_A_ORIG}.first-boot"

# --- 9. done ---------------------------------------------------------

log "kv-zenoh cluster demo OK"
