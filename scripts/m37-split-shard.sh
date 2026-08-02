#!/usr/bin/env bash
#
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# Milestone 37-split-machine — per-machine one-shard launcher.
#
# This script runs the wiring for exactly ONE Chord shard on the
# invoking machine:
#
#   * (optional) spawn a local Redis if SPAWN_REDIS=1 and REDIS_URL is
#     unset (typically shard 0 in a two-machine deployment provides
#     Redis, shard 1 sets REDIS_URL to reach it);
#   * spawn ONE ephemeral-port signalling-server, opted in to the
#     M34-redis-manifest publish path so the peer shard on the other
#     machine discovers this shard's ws:// URL via Redis;
#   * wait until ALL TOTAL_SHARDS shards have registered in the Redis
#     manifest (cross-machine barrier);
#   * spawn ONE multi-machine-orchestrator process bound to this
#     shard's index, which discovers ITS sig-url via Redis lookup by
#     shardId (M34-redis-manifest).
#
# The peer-shard machine runs its OWN invocation of this script with
# the same SHARED_TOKEN + SIG_MANIFEST_REDIS_KEY + REDIS_URL and a
# different SHARD_INDEX. Redis fans out roster + route frames between
# the two sig-servers (M32-multi-machine); browsers on machine B
# reach browsers on machine A via WebRTC ICE using the LAN-visible
# offers/answers routed through the pair of sig-servers.
#
# ## Split-machine deployment
#
# Machine A (shard 0, hosts Redis):
#   env SHARD_INDEX=0 TOTAL_SHARDS=2 PEERS_PER_SHARD=50 \
#       SHARED_TOKEN=$(uuidgen) \
#       SIG_MANIFEST_REDIS_KEY="m37-run-$(date +%s)" \
#       SIG_ANNOUNCE_HOST=10.0.0.5 \
#       SIG_HOST=0.0.0.0 \
#       SPAWN_REDIS=1 REDIS_BIND=0.0.0.0 REDIS_PORT=6390 \
#       bash scripts/m37-split-shard.sh
#
# Machine B (shard 1, joins A's Redis):
#   env SHARD_INDEX=1 TOTAL_SHARDS=2 PEERS_PER_SHARD=50 \
#       SHARED_TOKEN=<same as A> \
#       SIG_MANIFEST_REDIS_KEY=<same as A> \
#       SIG_ANNOUNCE_HOST=10.0.0.6 \
#       SIG_HOST=0.0.0.0 \
#       REDIS_URL=redis://10.0.0.5:6390 \
#       bash scripts/m37-split-shard.sh
#
# Both processes then exit 0 iff their local shard's browsers each
# observed distinct=(TOTAL_SHARDS*PEERS_PER_SHARD - 1) peers.
#
# ## Same-machine sanity harness
#
# `scripts/m37-split-n100-e2e.sh` is the composable-machinery test
# that invokes this script TWICE on one host with distinct
# LOG_DIR/SIG_SOCK_DIR/CDP-port-base bases. That harness is for
# WIRING VERIFICATION only — on 32 GB M2 Max hardware the M36
# ceiling (RAM saturation between N=50 and N=60 with the post-M35
# fingertip mesh) means the same-machine simulation cannot pass
# past N ≈ 50-60 even split across two shard-launchers.
#
# ## Environment variables
#
# Required:
#   * SHARD_INDEX             — 0-based shard number.
#   * TOTAL_SHARDS            — total shards in the run (>= 2).
#   * PEERS_PER_SHARD         — browsers this shard will spawn.
#   * SHARED_TOKEN            — cross-shard mesh identifier.
#   * SIG_MANIFEST_REDIS_KEY  — run-scoped Redis key prefix (see M34).
#
# One of:
#   * REDIS_URL               — pre-set → use as-is;
#   * SPAWN_REDIS=1           — spawn local redis-server on REDIS_PORT.
#
# Optional (with defaults):
#   * REDIS_PORT              — 6390.
#   * REDIS_BIND              — 127.0.0.1 (set 0.0.0.0 for cross-machine).
#   * SIG_ANNOUNCE_HOST       — 127.0.0.1 (set to routable IP for split).
#   * SIG_HOST                — 127.0.0.1 (set 0.0.0.0 for cross-machine).
#   * SIG_SOCK_DIR            — per-run tempdir.
#   * LOG_DIR                 — per-run tempdir.
#   * M19_CDP_PORT_BASE       — 9340 (this shard uses PORT_BASE +
#                               SHARD_INDEX*PEERS_PER_SHARD .. + N-1).
#   * MESH_TOPOLOGY           — chord.
#   * MESH_ZENOH_MODE         — router.
#   * M19_HOLD_AFTER_DONE_MS  — 180000.
#   * M19_TIMEOUT_MS          — 3600000 (60 min).
#   * M19_SETTLE_MS           — 20000.
#   * M19_PAIR_OPEN_TIMEOUT_MS — 300000 (M36 tuning).
#   * M19_MESH_SETUP_TIMEOUT_MS — 360000 (M36 tuning).
#   * M19_CHROME_SPAWN_STAGGER_MS — 300.
#   * M19_NAV_STAGGER_MS      — 500.
#   * M19_COUNT               — 5.
#   * CHROME_BINARY           — macOS default Google Chrome.
#   * SKIP_BUILD=1            — skip cargo/wac/jco rebuild (each shard
#                               builds independently; skip on later
#                               invocations against a warm target/ tree).
#   * BARRIER_TIMEOUT_S       — 900 (15 min) wait budget for all shards
#                               to publish their sig-server entries.
#
# ## Success criterion
#
# This process exits 0 iff:
#   * the local orchestrator exits 0, AND
#   * its log contains `multi-machine shard <SHARD_INDEX>/<TOTAL_SHARDS>
#     roundtrip OK`.
#
# Every peer this shard owns must have observed distinct=(N-1)/(N-1)
# where N = TOTAL_SHARDS * PEERS_PER_SHARD.

set -Eeuo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

# ---- required env-var validation ----
: "${SHARD_INDEX:?SHARD_INDEX required (0-based)}"
: "${TOTAL_SHARDS:?TOTAL_SHARDS required (>= 2)}"
: "${PEERS_PER_SHARD:?PEERS_PER_SHARD required}"
: "${SHARED_TOKEN:?SHARED_TOKEN required (must match peer shard)}"
: "${SIG_MANIFEST_REDIS_KEY:?SIG_MANIFEST_REDIS_KEY required (see M34)}"

if [[ "$TOTAL_SHARDS" -lt 2 ]]; then
    echo "  ERROR: TOTAL_SHARDS must be >= 2 (got $TOTAL_SHARDS)" >&2
    echo "  For single-shard runs use scripts/m19-webrtc-mesh-e2e.sh" >&2
    exit 2
fi
if [[ "$SHARD_INDEX" -ge "$TOTAL_SHARDS" ]]; then
    echo "  ERROR: SHARD_INDEX ($SHARD_INDEX) must be < TOTAL_SHARDS ($TOTAL_SHARDS)" >&2
    exit 2
fi

# ---- optional env-var defaults ----
: "${LOG_DIR:=$(mktemp -d -t m37-split-shard-${SHARD_INDEX}-XXXXXX)}"
: "${SIG_SOCK_DIR:=$(mktemp -d -t m37-sig-sockdir-${SHARD_INDEX}-XXXXXX)}"
: "${CHROME_BINARY:=/Applications/Google Chrome.app/Contents/MacOS/Google Chrome}"
: "${REDIS_PORT:=6390}"
: "${REDIS_BIND:=127.0.0.1}"
: "${SPAWN_REDIS:=0}"
: "${SIG_ANNOUNCE_HOST:=127.0.0.1}"
: "${SIG_HOST:=127.0.0.1}"
: "${M19_CDP_PORT_BASE:=9340}"
: "${MESH_TOPOLOGY:=chord}"
: "${MESH_ZENOH_MODE:=router}"
: "${M19_HOLD_AFTER_DONE_MS:=180000}"
: "${M19_TIMEOUT_MS:=3600000}"
: "${M19_SETTLE_MS:=20000}"
: "${M19_PAIR_OPEN_TIMEOUT_MS:=300000}"
: "${M19_MESH_SETUP_TIMEOUT_MS:=360000}"
: "${M19_CHROME_SPAWN_STAGGER_MS:=300}"
: "${M19_NAV_STAGGER_MS:=500}"
: "${M19_COUNT:=5}"
: "${SKIP_BUILD:=0}"
: "${BARRIER_TIMEOUT_S:=900}"

TOTAL_PEERS=$(( TOTAL_SHARDS * PEERS_PER_SHARD ))

echo "[m37-split-shard/${SHARD_INDEX}] repo root:         $REPO_ROOT"
echo "[m37-split-shard/${SHARD_INDEX}] shard index:       ${SHARD_INDEX}/${TOTAL_SHARDS}"
echo "[m37-split-shard/${SHARD_INDEX}] peers per shard:   $PEERS_PER_SHARD"
echo "[m37-split-shard/${SHARD_INDEX}] TOTAL peers:       $TOTAL_PEERS"
echo "[m37-split-shard/${SHARD_INDEX}] shared token:      $SHARED_TOKEN"
echo "[m37-split-shard/${SHARD_INDEX}] redis manifest:    manifest:${SIG_MANIFEST_REDIS_KEY}:orch-*"
echo "[m37-split-shard/${SHARD_INDEX}] sig announce host: $SIG_ANNOUNCE_HOST"
echo "[m37-split-shard/${SHARD_INDEX}] sig bind host:     $SIG_HOST"
echo "[m37-split-shard/${SHARD_INDEX}] sig sock dir:      $SIG_SOCK_DIR"
echo "[m37-split-shard/${SHARD_INDEX}] log dir:           $LOG_DIR"
echo "[m37-split-shard/${SHARD_INDEX}] topology:          $MESH_TOPOLOGY / $MESH_ZENOH_MODE"
echo "[m37-split-shard/${SHARD_INDEX}] pair-open timeout: ${M19_PAIR_OPEN_TIMEOUT_MS}ms (M36)"
echo "[m37-split-shard/${SHARD_INDEX}] mesh setup t.o.:   ${M19_MESH_SETUP_TIMEOUT_MS}ms (M36)"
echo "[m37-split-shard/${SHARD_INDEX}] hold-after-done:   ${M19_HOLD_AFTER_DONE_MS}ms"

# Each shard uses its own CDP port slice so a same-machine sanity run
# doesn't collide (real cross-machine runs have distinct interfaces
# anyway). Chord slice: base + shard_index*peers .. slice_top.
SHARD_CDP_BASE=$(( M19_CDP_PORT_BASE + SHARD_INDEX * PEERS_PER_SHARD ))
SHARD_CDP_TOP=$(( SHARD_CDP_BASE + PEERS_PER_SHARD - 1 ))
if [[ "$SHARD_CDP_TOP" -gt 9999 ]]; then
    echo "  ERROR: shard CDP range ${SHARD_CDP_BASE}..${SHARD_CDP_TOP} exceeds 9999 ceiling" >&2
    echo "  reduce PEERS_PER_SHARD, TOTAL_SHARDS, or raise M19_CDP_PORT_BASE" >&2
    exit 2
fi
export M19_CDP_PORT_BASE
echo "[m37-split-shard/${SHARD_INDEX}] CDP ports:         ${SHARD_CDP_BASE}..${SHARD_CDP_TOP}"

export CHROME_BINARY MESH_TOPOLOGY MESH_ZENOH_MODE
export M19_HOLD_AFTER_DONE_MS M19_TIMEOUT_MS M19_SETTLE_MS
export M19_PAIR_OPEN_TIMEOUT_MS M19_MESH_SETUP_TIMEOUT_MS
export M19_CHROME_SPAWN_STAGGER_MS M19_NAV_STAGGER_MS M19_COUNT

# ---- (1) preflight ----
echo "[m37-split-shard/${SHARD_INDEX}] step 1/6: preflight"
for tool in cargo cargo-component wasm-tools node; do
    if ! command -v "$tool" >/dev/null 2>&1; then
        echo "  MISSING: $tool" >&2
        exit 2
    fi
done
if ! command -v jco >/dev/null 2>&1; then
    JCO_CMD=(npx --yes @bytecodealliance/jco)
    echo "  jco not on PATH; will use npx"
else
    JCO_CMD=(jco)
fi
if ! command -v wac >/dev/null 2>&1; then
    echo "  MISSING: wac (cargo install wac-cli)" >&2
    exit 2
fi
if [[ ! -x "$CHROME_BINARY" ]]; then
    echo "  MISSING: Chrome at $CHROME_BINARY" >&2
    exit 2
fi
NODE_MAJOR="$(node -e 'console.log(process.versions.node.split(".")[0])')"
if [[ "$NODE_MAJOR" -lt 22 ]]; then
    echo "  MISSING: Node.js >= 22" >&2
    exit 2
fi

# ---- (2) Redis: either honour REDIS_URL, or spawn a local one ----
REDIS_SPAWNED=0
REDIS_PID=""
if [[ -n "${REDIS_URL:-}" ]]; then
    echo "[m37-split-shard/${SHARD_INDEX}] REDIS_URL preset: $REDIS_URL (skipping in-script spawn)"
elif [[ "$SPAWN_REDIS" == "1" ]]; then
    if ! command -v redis-server >/dev/null 2>&1; then
        echo "  MISSING: redis-server (brew install redis)" >&2
        exit 2
    fi
    REDIS_LOG="$LOG_DIR/redis.log"
    REDIS_PIDFILE="$LOG_DIR/redis.pid"
    redis-server --port "$REDIS_PORT" \
                 --bind "$REDIS_BIND" \
                 --daemonize no \
                 --dir "$LOG_DIR" \
                 --pidfile "$REDIS_PIDFILE" \
                 --logfile "$REDIS_LOG" \
                 --save "" \
                 --appendonly no \
                 --dbfilename "" \
                 --protected-mode no \
                 >>"$REDIS_LOG" 2>&1 &
    REDIS_PID=$!
    REDIS_SPAWNED=1
    export REDIS_URL="redis://127.0.0.1:${REDIS_PORT}"
    echo "[m37-split-shard/${SHARD_INDEX}] spawned redis pid=$REDIS_PID port=$REDIS_PORT bind=$REDIS_BIND (log $REDIS_LOG)"
    for i in {1..50}; do
        if (echo > "/dev/tcp/127.0.0.1/$REDIS_PORT") >/dev/null 2>&1; then
            echo "[m37-split-shard/${SHARD_INDEX}] redis ready"
            break
        fi
        if ! kill -0 "$REDIS_PID" 2>/dev/null; then
            echo "  redis-server died — log tail:" >&2
            tail -30 "$REDIS_LOG" >&2 || true
            exit 4
        fi
        sleep 0.1
        if [[ $i -eq 50 ]]; then
            echo "  redis did not accept connections in 5s" >&2
            exit 4
        fi
    done
else
    echo "  ERROR: neither REDIS_URL preset nor SPAWN_REDIS=1 — cannot proceed" >&2
    echo "  either set REDIS_URL=redis://<host>:<port> (typical for non-Redis-host shards)" >&2
    echo "  or set SPAWN_REDIS=1 (typical for the Redis-host shard)" >&2
    exit 2
fi

# ---- (3) patch canary ----
echo "[m37-split-shard/${SHARD_INDEX}] step 2/6: patch canary"
if ! grep -q "external_link_registry" upstream/zenoh/zenoh/src/api/builders/session.rs 2>/dev/null; then
    echo "  patches 0001..0026 not applied (patch 0019 canary missing)" >&2
    exit 3
fi

# ---- (4) build wasm bundles (skip if warm) ----
WEBRTC_CRATE="crates/zenoh-wasm-link-webrtc-component"
WEBRTC_WASM="${WEBRTC_CRATE}/target/wasm32-wasip1/release/zenoh_wasm_link_webrtc_component.wasm"
SESSION_CRATE="crates/zenoh-wasm-session-component"
SESSION_WASM="${SESSION_CRATE}/target/wasm32-wasip1/release/zenoh_wasm_session_component.wasm"
COMPOSED_WASM="target/m8/session-webrtc.wasm"
if [[ "$SKIP_BUILD" == "1" ]]; then
    echo "[m37-split-shard/${SHARD_INDEX}] step 3/6: SKIP_BUILD=1 — using existing $COMPOSED_WASM"
    if [[ ! -f "$COMPOSED_WASM" ]]; then
        echo "  ERROR: SKIP_BUILD=1 but $COMPOSED_WASM not present" >&2
        exit 3
    fi
else
    echo "[m37-split-shard/${SHARD_INDEX}] step 3/6: build webrtc + session components (cargo incremental)"
    cargo component build --release --target wasm32-wasip2 \
        --manifest-path "${WEBRTC_CRATE}/Cargo.toml" >&2
    cargo component build --release --target wasm32-wasip2 \
        --manifest-path "${SESSION_CRATE}/Cargo.toml" >&2
    mkdir -p target/m8
    wac plug "$SESSION_WASM" --plug "$WEBRTC_WASM" -o "$COMPOSED_WASM"
    echo "[m37-split-shard/${SHARD_INDEX}] composed session-webrtc: $(wc -c < "$COMPOSED_WASM" | tr -d ' ') bytes"
    JS_OUT="crates/zenoh-wasm-m8-webrtc-two-browser-demo/js-out"
    rm -rf "$JS_OUT"
    echo "[m37-split-shard/${SHARD_INDEX}] jco transpile"
    "${JCO_CMD[@]}" transpile "$WEBRTC_WASM" \
        -o "$JS_OUT" \
        --name link-webrtc \
        --async-mode jspi \
        --async-imports 'zenoh:host/webrtc@0.1.0#[method]data-channel.recv' \
        --async-exports 'zenoh:runtime/link-network@0.1.0#connect' \
        --async-exports 'zenoh:runtime/link@0.1.0#[method]link.read' \
        --async-exports 'zenoh:runtime/link@0.1.0#[method]link.write' \
        --async-exports 'zenoh:runtime/link@0.1.0#[method]link.close' \
        --async-exports 'zenoh:runtime/link@0.1.0#[method]link.mtu' \
        --async-exports 'zenoh:runtime/link@0.1.0#[method]link.local-address' \
        --async-exports 'zenoh:runtime/link@0.1.0#[method]link.remote-address' \
        --async-exports 'zenoh:runtime/link@0.1.0#[method]link.reliability' \
        --async-exports 'zenoh:runtime/link@0.1.0#[method]link.framing' \
        --map 'zenoh:host/webrtc=../host-impl/webrtc.js' 2>&1 | tail -5
    "${JCO_CMD[@]}" transpile "$COMPOSED_WASM" \
        -o "$JS_OUT" \
        --name session-webrtc \
        --async-mode jspi \
        --async-imports 'zenoh:host/webrtc@0.1.0#[method]data-channel.recv' \
        --async-exports 'zenoh:runtime/session@0.1.0#open' \
        --async-exports 'zenoh:runtime/session@0.1.0#[method]session.put' \
        --async-exports 'zenoh:runtime/session@0.1.0#[method]session.subscribe' \
        --async-exports 'zenoh:runtime/session@0.1.0#[method]session.close' \
        --async-exports 'zenoh:runtime/session@0.1.0#[method]session.pump' \
        --async-exports 'zenoh:runtime/session@0.1.0#[method]subscription.next-sample' \
        --async-exports 'zenoh:runtime/session@0.1.0#[method]subscription.close' \
        --map 'zenoh:host/webrtc=../host-impl/webrtc.js' 2>&1 | tail -5
fi

# ---- (5) start THIS shard's sig-server ----
echo "[m37-split-shard/${SHARD_INDEX}] step 4/6: start signalling-server for shard orch-${SHARD_INDEX}"
SIG_LOG="$LOG_DIR/signalling-server-orch-${SHARD_INDEX}.log"
env SIG_PORT=0 \
    SIG_HOST="$SIG_HOST" \
    SIG_ANNOUNCE_HOST="$SIG_ANNOUNCE_HOST" \
    SIG_INSTANCE_ID="sig-${SHARD_INDEX}" \
    SIG_SHARD_ID="orch-${SHARD_INDEX}" \
    SIG_SOCK_DIR="$SIG_SOCK_DIR" \
    SIG_MANIFEST_REDIS_KEY="$SIG_MANIFEST_REDIS_KEY" \
    REDIS_URL="$REDIS_URL" \
    node crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/signalling-server.mjs \
    >"$SIG_LOG" 2>&1 &
SIG_PID=$!
echo "[m37-split-shard/${SHARD_INDEX}] sig pid=$SIG_PID shard=orch-${SHARD_INDEX} log=$SIG_LOG"

cleanup_sig() {
    if [[ -n "${SIG_PID:-}" ]] && kill -0 "$SIG_PID" 2>/dev/null; then
        kill -TERM "$SIG_PID" 2>/dev/null || true
    fi
    sleep 0.3
    if [[ -n "${SIG_PID:-}" ]] && kill -0 "$SIG_PID" 2>/dev/null; then
        kill -KILL "$SIG_PID" 2>/dev/null || true
    fi
}
cleanup_redis() {
    if [[ "$REDIS_SPAWNED" == "1" && -n "$REDIS_PID" ]]; then
        if kill -0 "$REDIS_PID" 2>/dev/null; then
            kill -TERM "$REDIS_PID" 2>/dev/null || true
            sleep 0.3
            kill -KILL "$REDIS_PID" 2>/dev/null || true
        fi
    fi
}
trap 'cleanup_sig; cleanup_redis' EXIT INT TERM

# Wait for THIS shard's manifest key to land in Redis (proves the
# sig-server is up and reachable at its announce URL).
echo "[m37-split-shard/${SHARD_INDEX}] awaiting local sig-server in Redis manifest..."
LOCAL_KEY="manifest:${SIG_MANIFEST_REDIS_KEY}:orch-${SHARD_INDEX}"
for iter in $(seq 1 600); do
    if command -v redis-cli >/dev/null 2>&1; then
        # Parse redis URL for host/port for redis-cli invocations.
        REDIS_HOST_ARG="$(printf '%s' "$REDIS_URL" | sed -E 's#^redis://([^:/@]+@)?([^:/]+).*#\2#')"
        REDIS_PORT_ARG="$(printf '%s' "$REDIS_URL" | sed -E 's#^redis://([^:/@]+@)?[^:/]+:([0-9]+).*#\2#')"
        if [[ -z "$REDIS_PORT_ARG" || "$REDIS_PORT_ARG" == "$REDIS_URL" ]]; then
            REDIS_PORT_ARG=6379
        fi
        VAL="$(redis-cli -h "$REDIS_HOST_ARG" -p "$REDIS_PORT_ARG" GET "$LOCAL_KEY" 2>/dev/null || true)"
        if [[ -n "$VAL" ]]; then
            echo "[m37-split-shard/${SHARD_INDEX}] local sig-server registered: $LOCAL_KEY"
            break
        fi
    fi
    if ! kill -0 "$SIG_PID" 2>/dev/null; then
        echo "  sig died before registering — log tail:" >&2
        tail -50 "$SIG_LOG" >&2 || true
        exit 4
    fi
    sleep 0.1
    if [[ $iter -eq 600 ]]; then
        echo "  sig-server never registered in Redis after 60s — log tail:" >&2
        tail -50 "$SIG_LOG" >&2 || true
        exit 4
    fi
done

# Barrier: wait for ALL TOTAL_SHARDS shards to publish their entries.
# This lets both machines proceed together and avoids the case where
# one machine's orchestrator starts before the other machine's sig-
# server is up.
echo "[m37-split-shard/${SHARD_INDEX}] step 5/6: awaiting all $TOTAL_SHARDS shards in Redis manifest (barrier)"
REDIS_HOST_ARG="$(printf '%s' "$REDIS_URL" | sed -E 's#^redis://([^:/@]+@)?([^:/]+).*#\2#')"
REDIS_PORT_ARG="$(printf '%s' "$REDIS_URL" | sed -E 's#^redis://([^:/@]+@)?[^:/]+:([0-9]+).*#\2#')"
if [[ -z "$REDIS_PORT_ARG" || "$REDIS_PORT_ARG" == "$REDIS_URL" ]]; then
    REDIS_PORT_ARG=6379
fi
BARRIER_ITER_MAX=$(( BARRIER_TIMEOUT_S * 10 ))
for iter in $(seq 1 "$BARRIER_ITER_MAX"); do
    # SCAN, not KEYS (M35-redis-scan hardening).
    COUNT=$(redis-cli -h "$REDIS_HOST_ARG" -p "$REDIS_PORT_ARG" \
        --scan --pattern "manifest:${SIG_MANIFEST_REDIS_KEY}:*" 2>/dev/null | wc -l | tr -d ' ')
    if [[ "$COUNT" -ge "$TOTAL_SHARDS" ]]; then
        echo "[m37-split-shard/${SHARD_INDEX}] barrier cleared — $COUNT/$TOTAL_SHARDS shards registered"
        break
    fi
    if [[ $(( iter % 100 )) -eq 0 ]]; then
        echo "[m37-split-shard/${SHARD_INDEX}]   barrier: $COUNT/$TOTAL_SHARDS (${iter} tenths of second elapsed)"
    fi
    if ! kill -0 "$SIG_PID" 2>/dev/null; then
        echo "  sig died during barrier — log tail:" >&2
        tail -50 "$SIG_LOG" >&2 || true
        exit 4
    fi
    sleep 0.1
    if [[ $iter -eq "$BARRIER_ITER_MAX" ]]; then
        echo "  barrier timed out after ${BARRIER_TIMEOUT_S}s — only $COUNT/$TOTAL_SHARDS shards visible" >&2
        echo "  did the peer machine start its m37-split-shard.sh with the same SIG_MANIFEST_REDIS_KEY?" >&2
        exit 4
    fi
done

# Small grace period for cross-machine sig-server Redis PSUBSCRIBE
# acks to land (mirrors the m34/m32 500ms sleep). Cheap insurance.
sleep 0.5

# ---- (6) spawn THIS shard's orchestrator (discovers via Redis) ----
echo "[m37-split-shard/${SHARD_INDEX}] step 6/6: spawn orchestrator (Redis discovery)"
ORCH_LOG="$LOG_DIR/orchestrator-${SHARD_INDEX}.log"
env SIG_MANIFEST_REDIS_KEY="$SIG_MANIFEST_REDIS_KEY" \
    REDIS_URL="$REDIS_URL" \
    SIG_SOCK_DIR="$SIG_SOCK_DIR" \
    node crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/multi-machine-orchestrator.mjs \
    "--orch-id=$SHARD_INDEX" \
    "--total-orchs=$TOTAL_SHARDS" \
    "--peers-per-orch=$PEERS_PER_SHARD" \
    "--token=$SHARED_TOKEN" \
    "--sig-shard-id=orch-${SHARD_INDEX}" \
    >"$ORCH_LOG" 2>&1 &
ORCH_PID=$!
echo "[m37-split-shard/${SHARD_INDEX}] orch pid=$ORCH_PID log=$ORCH_LOG"

cleanup_all() {
    if [[ -n "${ORCH_PID:-}" ]] && kill -0 "$ORCH_PID" 2>/dev/null; then
        kill -TERM "$ORCH_PID" 2>/dev/null || true
    fi
    sleep 0.5
    if [[ -n "${ORCH_PID:-}" ]] && kill -0 "$ORCH_PID" 2>/dev/null; then
        kill -KILL "$ORCH_PID" 2>/dev/null || true
    fi
    cleanup_sig
    cleanup_redis
}
trap cleanup_all EXIT INT TERM

# Wait for orchestrator to exit.
RC=0
if ! wait "$ORCH_PID"; then
    RC=$?
    echo "FAIL: orchestrator (pid=$ORCH_PID) exited with $RC"
fi

if [[ $RC -eq 0 ]]; then
    if ! grep -q "multi-machine shard ${SHARD_INDEX}/${TOTAL_SHARDS} roundtrip OK" "$ORCH_LOG"; then
        echo "FAIL: orchestrator did not emit shard-success marker"
        echo "--- orch log tail ---"
        tail -120 "$ORCH_LOG" || true
        RC=1
    fi
fi

if [[ $RC -eq 0 ]]; then
    echo
    echo "[m37-split-shard/${SHARD_INDEX}] shard roundtrip OK: $PEERS_PER_SHARD browsers, each observed $((TOTAL_PEERS - 1)) distinct peers"
    echo "[m37-split-shard/${SHARD_INDEX}] logs preserved: $LOG_DIR"
else
    echo
    echo "FAIL: shard ${SHARD_INDEX}/${TOTAL_SHARDS}"
    echo "--- orch log tail ($ORCH_LOG) ---"
    tail -120 "$ORCH_LOG" || true
    echo "--- sig log tail ($SIG_LOG) ---"
    tail -30 "$SIG_LOG" || true
    if [[ "$REDIS_SPAWNED" == "1" ]]; then
        echo "--- redis log tail ---"
        tail -30 "$LOG_DIR/redis.log" || true
    fi
    echo "[m37-split-shard/${SHARD_INDEX}] logs preserved: $LOG_DIR"
fi

exit "$RC"
