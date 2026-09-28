#!/usr/bin/env bash
#
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# Milestone 34-redis-manifest — cross-machine sig-server discovery
# via Redis-published manifest.
#
# Extends M33-manifest by publishing every sig-server's manifest
# entry into Redis under `manifest:<SIG_MANIFEST_REDIS_KEY>:<shard-id>`
# (SET+EXPIRE, refreshed every SIG_MANIFEST_REDIS_HEARTBEAT_MS).
# The orchestrator then discovers its `--sig-url` by shard-id via
# Redis rather than reading `$SIG_SOCK_DIR/manifest.json`. This is
# the discovery flow drivers on a machine that lacks filesystem
# access to the per-sig-server SOCK_DIR need — cross-machine
# harnesses in particular.
#
# ## Architecture
#
#   * Redis on port ${REDIS_PORT} (required — cross-instance peer
#     roster + Redis-manifest discovery share the same server).
#   * N sig-servers, each `SIG_PORT=0` (ephemeral),
#     `SIG_SHARD_ID=orch-<i>`, `SIG_SOCK_DIR=<per-run>`, and
#     `SIG_MANIFEST_REDIS_KEY=<run-id>` — they publish their
#     kernel-assigned wsUrl into both the fs manifest AND the
#     Redis manifest.
#   * N orchestrators, no `--sig-url` explicit. Each reads the Redis
#     manifest at boot to resolve its own shard's URL, falling back
#     to the fs manifest if Redis lookup fails.
#
# ## Difference vs M33
#
#   * M33-chord-n-shard-e2e.sh: shell script reads fs manifest,
#     passes `--sig-url` to each orchestrator.
#   * M34 (this script): shell script does NOT resolve --sig-url;
#     orchestrator reads Redis manifest itself. The whole
#     discovery-round-trip lives on the orchestrator side, closer
#     to the driver semantics a real cross-machine harness needs.
#
# ## Success criterion
#
# Same as M33-chord-n-shard: every browser observes distinct=(N-1).
# The script exits 0 only when EVERY orchestrator exits 0 AND its
# `multi-machine shard X/Y roundtrip OK` marker is present.
#
# ## Environment variables (optional)
#
#   * TOTAL_ORCHS       — default 3 (>= 2 required).
#   * PEERS_PER_ORCH    — default 5 → N=15 at the default 3 shards.
#   * MESH_TOPOLOGY     — default chord.
#   * MESH_ZENOH_MODE   — default router.
#   * M19_SETTLE_MS     — default 10000.
#   * M19_TIMEOUT_MS    — orchestrator overall timeout (default 900000).
#   * M19_COUNT         — samples-per-peer (default 5).
#   * M19_CDP_PORT_BASE — default 9340.
#   * CHROME_BINARY     — default macOS Google Chrome.
#   * REDIS_PORT        — default 6392 (out of the way of m32/m33).
#   * REDIS_URL         — if pre-set, honoured; skips in-script spawn.
#   * NO_REDIS_SPAWN=1  — skip the in-script redis-server spawn.
#   * SIG_SOCK_DIR      — per-run sockdir (default per-run tempdir).
#   * SIG_MANIFEST_REDIS_KEY — run-scoped Redis key prefix (default
#                              m34-<epoch>-<pid>).

set -Eeuo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

: "${LOG_DIR:=$(mktemp -d -t m34-chord-redis-XXXXXX)}"
: "${CHROME_BINARY:=/Applications/Google Chrome.app/Contents/MacOS/Google Chrome}"
: "${TOTAL_ORCHS:=3}"
: "${PEERS_PER_ORCH:=5}"
: "${MESH_TOPOLOGY:=chord}"
: "${MESH_ZENOH_MODE:=router}"
: "${M19_SETTLE_MS:=10000}"
: "${M19_TIMEOUT_MS:=900000}"
: "${M19_COUNT:=5}"
: "${M19_CDP_PORT_BASE:=9340}"
: "${REDIS_PORT:=6392}"
: "${NO_REDIS_SPAWN:=0}"
: "${SIG_SOCK_DIR:=$(mktemp -d -t m34-sockdir-XXXXXX)}"
: "${SIG_MANIFEST_REDIS_KEY:=m34-$(date +%s)-$$}"

if [[ "$TOTAL_ORCHS" -lt 2 ]]; then
    echo "  ERROR: TOTAL_ORCHS must be >= 2 (got $TOTAL_ORCHS); use m19-webrtc-mesh-e2e.sh for single-shard" >&2
    exit 2
fi

TOTAL_PEERS=$(( TOTAL_ORCHS * PEERS_PER_ORCH ))

export CHROME_BINARY TOTAL_ORCHS PEERS_PER_ORCH MESH_TOPOLOGY MESH_ZENOH_MODE
export M19_SETTLE_MS M19_TIMEOUT_MS M19_COUNT M19_CDP_PORT_BASE

echo "[m34-redis] repo root:      $REPO_ROOT"
echo "[m34-redis] chrome:         $CHROME_BINARY"
echo "[m34-redis] total orchs:    $TOTAL_ORCHS"
echo "[m34-redis] peers per orch: $PEERS_PER_ORCH"
echo "[m34-redis] TOTAL PEERS:    $TOTAL_PEERS"
echo "[m34-redis] topology:       $MESH_TOPOLOGY"
echo "[m34-redis] zenoh mode:     $MESH_ZENOH_MODE"
echo "[m34-redis] settle:         ${M19_SETTLE_MS}ms"
echo "[m34-redis] sig sock dir:   $SIG_SOCK_DIR (fs fallback path)"
echo "[m34-redis] redis port:     $REDIS_PORT"
echo "[m34-redis] redis manifest: manifest:${SIG_MANIFEST_REDIS_KEY}:*"
echo "[m34-redis] log dir:        $LOG_DIR"

# ---- (1) preflight ----
echo "[m34-redis] step 1/7: preflight"
for tool in cargo cargo-component wasm-tools node; do
    if ! command -v "$tool" >/dev/null 2>&1; then
        echo "  MISSING: $tool" >&2
        exit 2
    fi
    echo "  ok: $tool"
done
if ! command -v jco >/dev/null 2>&1; then
    JCO_CMD=(npx --yes @bytecodealliance/jco)
    echo "  jco not on PATH; using npx"
else
    JCO_CMD=(jco)
    echo "  ok: jco ($(jco --version 2>&1 | head -1))"
fi
if ! command -v wac >/dev/null 2>&1; then
    echo "  MISSING: wac (cargo install wac-cli)" >&2
    exit 2
fi
echo "  ok: wac"
if [[ ! -x "$CHROME_BINARY" ]]; then
    echo "  MISSING: Chrome at $CHROME_BINARY" >&2
    exit 2
fi
echo "  ok: chrome ($("$CHROME_BINARY" --version 2>&1))"

NODE_MAJOR="$(node -e 'console.log(process.versions.node.split(".")[0])')"
if [[ "$NODE_MAJOR" -lt 22 ]]; then
    echo "  MISSING: Node.js >= 22" >&2
    exit 2
fi
echo "  ok: node ($NODE_MAJOR)"

REDIS_SPAWNED=0
REDIS_PID=""
if [[ -n "${REDIS_URL:-}" ]]; then
    echo "  REDIS_URL preset: $REDIS_URL (skipping in-script spawn)"
elif [[ "$NO_REDIS_SPAWN" == "1" ]]; then
    echo "  NO_REDIS_SPAWN=1 but REDIS_URL empty — refusing to run without Redis" >&2
    exit 2
elif command -v redis-server >/dev/null 2>&1; then
    echo "  ok: redis-server ($(redis-server --version 2>&1 | head -1))"
    REDIS_LOG="$LOG_DIR/redis.log"
    REDIS_PIDFILE="$LOG_DIR/redis.pid"
    redis-server --port "$REDIS_PORT" \
                 --daemonize no \
                 --dir "$LOG_DIR" \
                 --pidfile "$REDIS_PIDFILE" \
                 --logfile "$REDIS_LOG" \
                 --save "" \
                 --appendonly no \
                 --dbfilename "" \
                 >>"$REDIS_LOG" 2>&1 &
    REDIS_PID=$!
    REDIS_SPAWNED=1
    export REDIS_URL="redis://127.0.0.1:${REDIS_PORT}"
    echo "[m34-redis]   redis pid=$REDIS_PID port=$REDIS_PORT (log $REDIS_LOG)"
    for i in {1..50}; do
        if (echo > "/dev/tcp/127.0.0.1/$REDIS_PORT") >/dev/null 2>&1; then
            echo "[m34-redis]   redis ready"
            break
        fi
        if ! kill -0 "$REDIS_PID" 2>/dev/null; then
            echo "  redis-server died — log tail:" >&2
            tail -30 "$REDIS_LOG" >&2 || true
            exit 4
        fi
        sleep 0.1
    done
else
    echo "  MISSING: redis-server (brew install redis)" >&2
    exit 2
fi

# ---- (2) patch canary ----
echo "[m34-redis] step 2/7: patch canary"
if ! grep -q "external_link_registry" upstream/zenoh/zenoh/src/api/builders/session.rs 2>/dev/null; then
    echo "  patches 0001..0026 not applied (patch 0019 canary missing)" >&2
    exit 3
fi
echo "  ok: patch canary present"

# ---- (3) build wasm bundles (reuse M8's output) ----
WEBRTC_CRATE="crates/zenoh-wasm-link-webrtc-component"
WEBRTC_WASM="${WEBRTC_CRATE}/target/wasm32-wasip1/release/zenoh_wasm_link_webrtc_component.wasm"
SESSION_CRATE="crates/zenoh-wasm-session-component"
SESSION_WASM="${SESSION_CRATE}/target/wasm32-wasip1/release/zenoh_wasm_session_component.wasm"
echo "[m34-redis] step 3/7: build webrtc + session components (cargo incremental)"
cargo component build --release --target wasm32-wasip2 \
    --manifest-path "${WEBRTC_CRATE}/Cargo.toml" >&2
cargo component build --release --target wasm32-wasip2 \
    --manifest-path "${SESSION_CRATE}/Cargo.toml" >&2
mkdir -p target/m8
COMPOSED_WASM="target/m8/session-webrtc.wasm"
wac plug "$SESSION_WASM" --plug "$WEBRTC_WASM" -o "$COMPOSED_WASM"
echo "[m34-redis]   composed session-webrtc: $(wc -c < "$COMPOSED_WASM" | tr -d ' ') bytes"

# ---- (4) jco transpile ----
JS_OUT="crates/zenoh-wasm-m8-webrtc-two-browser-demo/js-out"
rm -rf "$JS_OUT"
echo "[m34-redis] step 4/7: jco transpile (--async-mode jspi)"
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

# ---- (5) start N ephemeral sig-servers (Redis manifest opted-in) ----
echo "[m34-redis] step 5/7: start $TOTAL_ORCHS ephemeral signalling-server instances"
echo "[m34-redis]   Redis manifest key: manifest:${SIG_MANIFEST_REDIS_KEY}:orch-<i>"

MANIFEST_PATH="$SIG_SOCK_DIR/manifest.json"
if [[ -f "$MANIFEST_PATH" ]]; then
    echo "[m34-redis]   WARN: prior fs manifest at $MANIFEST_PATH — clearing"
    rm -f "$MANIFEST_PATH"
fi

# Purge any leftover keys under our run prefix so we start clean.
# The default SIG_MANIFEST_REDIS_KEY is per-invocation unique so this
# is defence-in-depth for the case where an operator pins the key
# via env var and the prior run left stragglers.
if command -v redis-cli >/dev/null 2>&1; then
    STALE_KEYS="$(redis-cli -p "$REDIS_PORT" KEYS "manifest:${SIG_MANIFEST_REDIS_KEY}:*" || true)"
    if [[ -n "$STALE_KEYS" ]]; then
        STALE_COUNT="$(printf '%s\n' "$STALE_KEYS" | wc -l | tr -d ' ')"
        echo "[m34-redis]   WARN: $STALE_COUNT stale Redis manifest keys — clearing"
        printf '%s\n' "$STALE_KEYS" | xargs -I{} redis-cli -p "$REDIS_PORT" DEL {} >/dev/null || true
    fi
fi

SIG_PIDS=()
SIG_LOGS=()
for i in $(seq 0 $((TOTAL_ORCHS - 1))); do
    SIG_LOG="$LOG_DIR/signalling-server-orch-${i}.log"
    SIG_LOGS+=("$SIG_LOG")
    env SIG_PORT=0 \
        SIG_INSTANCE_ID="sig${i}" \
        SIG_SHARD_ID="orch-${i}" \
        SIG_SOCK_DIR="$SIG_SOCK_DIR" \
        SIG_MANIFEST_REDIS_KEY="$SIG_MANIFEST_REDIS_KEY" \
        REDIS_URL="$REDIS_URL" \
        node crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/signalling-server.mjs \
        >"$SIG_LOG" 2>&1 &
    sig_pid=$!
    SIG_PIDS+=("$sig_pid")
    echo "[m34-redis]   spawned sig $i shard=orch-${i} pid=$sig_pid log=$SIG_LOG"
done

cleanup_sigs() {
    for pid in "${SIG_PIDS[@]}"; do
        if kill -0 "$pid" 2>/dev/null; then
            kill -TERM "$pid" 2>/dev/null || true
        fi
    done
    sleep 0.5
    for pid in "${SIG_PIDS[@]}"; do
        if kill -0 "$pid" 2>/dev/null; then
            kill -KILL "$pid" 2>/dev/null || true
        fi
    done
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
trap 'cleanup_sigs; cleanup_redis' EXIT INT TERM

# Wait for all TOTAL_ORCHS shard entries to appear in Redis (the
# authoritative discovery path for M34). The fs manifest lands at
# the same time via M33's writer; we could poll either but the
# whole point of M34 is that Redis is the source of truth.
echo "[m34-redis]   awaiting all $TOTAL_ORCHS shards in Redis manifest..."
for iter in {1..300}; do
    KEY_COUNT="$(redis-cli -p "$REDIS_PORT" KEYS "manifest:${SIG_MANIFEST_REDIS_KEY}:*" 2>/dev/null | wc -l | tr -d ' ' || echo 0)"
    if [[ "$KEY_COUNT" -eq "$TOTAL_ORCHS" ]]; then
        echo "[m34-redis]   all $TOTAL_ORCHS shards present in Redis manifest"
        break
    fi
    for i in "${!SIG_PIDS[@]}"; do
        if ! kill -0 "${SIG_PIDS[$i]}" 2>/dev/null; then
            echo "  sig $i died before Redis manifest ready — log tail:" >&2
            tail -30 "${SIG_LOGS[$i]}" >&2 || true
            exit 4
        fi
    done
    sleep 0.1
    if [[ $iter -eq 300 ]]; then
        echo "  Redis manifest never gained all $TOTAL_ORCHS shards — tails:" >&2
        for L in "${SIG_LOGS[@]}"; do
            echo "--- $L ---" >&2
            tail -20 "$L" >&2 || true
        done
        exit 4
    fi
done

# Verify the Redis manifest content is consistent (every shard is
# discoverable by shardId + returns a valid ws:// URL). This is the
# same shape check M33's script does against the fs manifest, but
# against Redis keys.
echo "[m34-redis] step 6/7: verify Redis manifest entries"
for i in $(seq 0 $((TOTAL_ORCHS - 1))); do
    URL="$(redis-cli -p "$REDIS_PORT" GET "manifest:${SIG_MANIFEST_REDIS_KEY}:orch-${i}" \
        | node -e 'let s=""; process.stdin.on("data", d => s += d); process.stdin.on("end", () => { try { const j = JSON.parse(s); console.log(j.wsUrl); } catch (e) { process.exit(1); } })')"
    if [[ -z "$URL" ]]; then
        echo "  FAIL: Redis manifest entry for orch-${i} missing/malformed" >&2
        exit 5
    fi
    echo "[m34-redis]   shard orch-${i}: $URL (via Redis)"
done

# Grace period for Redis PSUBSCRIBE acks to land on all sig-servers
# (M32-multi-machine fix — the sub connection is separate but 200ms
# is cheap insurance).
sleep 0.5

# ---- (7) spawn TOTAL_ORCHS orchestrators (discovery via Redis) ----
echo "[m34-redis] step 7/7: spawn $TOTAL_ORCHS orchestrator(s) with Redis discovery"
SHARED_TOKEN="m34-redis-$(date +%s)-$$"
echo "[m34-redis]   shared token: $SHARED_TOKEN"

ORCH_LOGS=()
ORCH_PIDS=()
for orch_id in $(seq 0 $((TOTAL_ORCHS - 1))); do
    ORCH_LOG="$LOG_DIR/orchestrator-${orch_id}.log"
    ORCH_LOGS+=("$ORCH_LOG")
    # NOTE: no --sig-url — the orchestrator discovers via Redis. We
    # export SIG_SOCK_DIR too so the FS-manifest fallback is armed
    # in case Redis lookup fails mid-run.
    env SIG_MANIFEST_REDIS_KEY="$SIG_MANIFEST_REDIS_KEY" \
        REDIS_URL="$REDIS_URL" \
        SIG_SOCK_DIR="$SIG_SOCK_DIR" \
        node crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/multi-machine-orchestrator.mjs \
        "--orch-id=$orch_id" \
        "--total-orchs=$TOTAL_ORCHS" \
        "--peers-per-orch=$PEERS_PER_ORCH" \
        "--token=$SHARED_TOKEN" \
        "--sig-shard-id=orch-${orch_id}" \
        >"$ORCH_LOG" 2>&1 &
    orch_pid=$!
    ORCH_PIDS+=("$orch_pid")
    echo "[m34-redis]   spawned orch $orch_id pid=$orch_pid shard=orch-${orch_id} (Redis discovery) log=$ORCH_LOG"
done

cleanup_all() {
    for pid in "${ORCH_PIDS[@]}"; do
        if kill -0 "$pid" 2>/dev/null; then
            kill -TERM "$pid" 2>/dev/null || true
        fi
    done
    sleep 0.5
    for pid in "${ORCH_PIDS[@]}"; do
        if kill -0 "$pid" 2>/dev/null; then
            kill -KILL "$pid" 2>/dev/null || true
        fi
    done
    cleanup_sigs
    cleanup_redis
}
trap cleanup_all EXIT INT TERM

RC=0
for i in "${!ORCH_PIDS[@]}"; do
    pid="${ORCH_PIDS[$i]}"
    if ! wait "$pid"; then
        orch_rc=$?
        echo "FAIL: orch $i (pid=$pid) exited with $orch_rc"
        RC=1
    else
        echo "[m34-redis]   orch $i (pid=$pid) OK"
    fi
done

if [[ $RC -eq 0 ]]; then
    for i in "${!ORCH_LOGS[@]}"; do
        LOG="${ORCH_LOGS[$i]}"
        if ! grep -q "multi-machine shard ${i}/${TOTAL_ORCHS} roundtrip OK" "$LOG"; then
            echo "FAIL: orch $i did not emit success marker"
            echo "--- orch $i log tail ---"
            tail -80 "$LOG" || true
            RC=1
        fi
        # Also confirm the Redis discovery message fired (proves the
        # opt-in path is exercised, not silently falling through to
        # the fs manifest).
        if ! grep -q "sig-url discovered via Redis" "$LOG"; then
            echo "FAIL: orch $i did not report Redis discovery"
            echo "--- orch $i log grep (sig-url) ---"
            grep -n "sig-url" "$LOG" || true
            RC=1
        fi
    done
fi

if [[ $RC -eq 0 ]]; then
    echo
    echo "redis-manifest mesh session roundtrip OK: $TOTAL_ORCHS orchestrators × $PEERS_PER_ORCH peers = $TOTAL_PEERS browsers, each observed $((TOTAL_PEERS - 1)) distinct peers (via $TOTAL_ORCHS ephemeral sig-servers + Redis manifest discovery + Redis pub/sub)"
    echo "[m34-redis] logs preserved: $LOG_DIR"
else
    echo
    echo "FAIL: redis-manifest harness"
    for i in "${!ORCH_LOGS[@]}"; do
        LOG="${ORCH_LOGS[$i]}"
        echo "--- orch $i log tail ($LOG) ---"
        tail -120 "$LOG" || true
    done
    for i in "${!SIG_LOGS[@]}"; do
        echo "--- sig $i log tail (${SIG_LOGS[$i]}) ---"
        tail -30 "${SIG_LOGS[$i]}" || true
    done
    if [[ "$REDIS_SPAWNED" == "1" ]]; then
        echo "--- redis log tail ---"
        tail -30 "$LOG_DIR/redis.log" || true
    fi
    echo "[m34-redis] logs preserved: $LOG_DIR"
fi

exit "$RC"
