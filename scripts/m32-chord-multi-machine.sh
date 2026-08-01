#!/usr/bin/env bash
#
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# Milestone 32-multi-machine — TWO orchestrators against TWO
# signalling-server instances, coordinated via M20's Redis pub/sub
# roster + route fan-out. Extends M31 (which used ONE sig-server +
# in-process roster map) to the multi-sig-server case; this is the
# architectural prerequisite for a genuine machine-A/machine-B
# split (where B's browsers cannot reach A's sig-server directly).
#
# ## Architecture
#
#   * Redis on port ${REDIS_PORT} (started here as a foreground
#     daemon-writing process; the trap cleans it up on exit).
#   * Sig-server A on port ${M32_SIG_A_PORT} with REDIS_URL set —
#     enters M20 pub/sub mode.
#   * Sig-server B on port ${M32_SIG_B_PORT} with same REDIS_URL —
#     joins the pub/sub channel.
#   * Orch 0 -> ws://127.0.0.1:${M32_SIG_A_PORT}
#   * Orch 1 -> ws://127.0.0.1:${M32_SIG_B_PORT}
#
# Cross-instance peer presence + offer/answer/ice routing rides
# `sig:mesh:roster:<token>` and `sig:mesh:route:<token>` Redis
# channels. See `signalling-server.mjs` §"Redis pub/sub for
# horizontal scaling".
#
# The orchestrators use the multi-MACHINE variant
# (`multi-machine-orchestrator.mjs`) — a near-copy of M31's
# `multi-orchestrator.mjs` with headers clarifying the
# multi-sig-server topology and log prefix `[multi-machine/<i>]`.
#
# ## Same-machine test of cross-machine coordination
#
# Both sig-servers + both orchestrators run on THIS host. The
# validation is architectural — peers joined via sig-server A
# converge on the same mesh as peers joined via sig-server B,
# proving Redis fan-out works. Splitting across two physical hosts
# is just about bind hosts and network reachability, no code
# change.
#
# ## Redis preflight
#
# Requires `redis-server` on PATH (Homebrew: `brew install redis`).
# Docker Redis works too — set `REDIS_URL=redis://<host>:6379` and
# `NO_REDIS_SPAWN=1` to skip the in-script spawn.
#
# ## Success criterion
#
# For N = TOTAL_ORCHS × PEERS_PER_ORCH, every peer observes
# distinct=(N-1)/(N-1). The script exits 0 only when BOTH
# orchestrator subprocesses exit 0 AND their `multi-machine shard
# ... roundtrip OK` marker lines are present.
#
# ## Environment variables (optional)
#
#   * TOTAL_ORCHS           — default 2.
#   * PEERS_PER_ORCH        — default 20 → N=40.
#   * MESH_TOPOLOGY         — default chord.
#   * MESH_ZENOH_MODE       — default router.
#   * M19_SETTLE_MS         — default 10000 (M28 chord-router baseline).
#   * M19_TIMEOUT_MS        — orchestrator overall timeout (default 900000).
#   * M19_COUNT             — samples-per-peer (default 5).
#   * M19_CDP_PORT_BASE     — default 9340.
#   * CHROME_BINARY         — default macOS Google Chrome.
#   * M32_SIG_A_PORT        — default 9989 (sig-server A).
#   * M32_SIG_B_PORT        — default 9988 (sig-server B).
#   * REDIS_PORT            — default 6390 (out of the way of any
#                             brew-services default redis).
#   * REDIS_URL             — if pre-set, the script honours it and
#                             skips its own redis-server spawn.
#   * NO_REDIS_SPAWN=1      — skip the in-script redis-server spawn
#                             (useful when Redis is already running).
#
# ## Wall-clock budget at N=40 (2 orch × 20 peers)
#
#   * Redis start: <500ms.
#   * Two sig-server boots + Redis subscribe: <1s.
#   * Two-orch boot phase-shift: PEERS_PER_ORCH * 50ms ≈ 1s.
#   * Per-orch Chrome spawn: 20 * 50ms = 1s.
#   * CDP attach + navigate (parallel across shard): ~8-12s.
#   * Mesh formation + tree convergence + Redis route hop: ~30-45s.
#   * M19_SETTLE_MS: 10s.
#   * Publish loop + Chord multi-hop propagation: ~30-40s.
#   → Default 15 min budget is comfortable.

set -Eeuo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

: "${LOG_DIR:=$(mktemp -d -t m32-multi-machine-XXXXXX)}"
: "${CHROME_BINARY:=/Applications/Google Chrome.app/Contents/MacOS/Google Chrome}"
: "${TOTAL_ORCHS:=2}"
: "${PEERS_PER_ORCH:=20}"
: "${MESH_TOPOLOGY:=chord}"
: "${MESH_ZENOH_MODE:=router}"
: "${M19_SETTLE_MS:=10000}"
: "${M19_TIMEOUT_MS:=900000}"
: "${M19_COUNT:=5}"
: "${M19_CDP_PORT_BASE:=9340}"
: "${M32_SIG_A_PORT:=9989}"
: "${M32_SIG_B_PORT:=9988}"
: "${REDIS_PORT:=6390}"
: "${NO_REDIS_SPAWN:=0}"

# NOTE: TOTAL_ORCHS must equal the number of sig-server ports we
# start (this script wires exactly two: A and B). If you want > 2
# orchs you need to extend the sig-server spawn loop below too.
if [[ "$TOTAL_ORCHS" -ne 2 ]]; then
    echo "  ERROR: this script wires exactly 2 sig-servers; TOTAL_ORCHS must be 2 (got $TOTAL_ORCHS)" >&2
    exit 2
fi

TOTAL_PEERS=$(( TOTAL_ORCHS * PEERS_PER_ORCH ))

export CHROME_BINARY TOTAL_ORCHS PEERS_PER_ORCH MESH_TOPOLOGY MESH_ZENOH_MODE
export M19_SETTLE_MS M19_TIMEOUT_MS M19_COUNT M19_CDP_PORT_BASE

echo "[m32-multi] repo root:      $REPO_ROOT"
echo "[m32-multi] chrome:         $CHROME_BINARY"
echo "[m32-multi] total orchs:    $TOTAL_ORCHS"
echo "[m32-multi] peers per orch: $PEERS_PER_ORCH"
echo "[m32-multi] TOTAL PEERS:    $TOTAL_PEERS"
echo "[m32-multi] topology:       $MESH_TOPOLOGY"
echo "[m32-multi] zenoh mode:     $MESH_ZENOH_MODE"
echo "[m32-multi] settle:         ${M19_SETTLE_MS}ms"
echo "[m32-multi] sig A port:     $M32_SIG_A_PORT"
echo "[m32-multi] sig B port:     $M32_SIG_B_PORT"
echo "[m32-multi] redis port:     $REDIS_PORT"
echo "[m32-multi] log dir:        $LOG_DIR"

# ---- (1) preflight ----
echo "[m32-multi] step 1/7: preflight"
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
CHROME_VERSION="$("$CHROME_BINARY" --version 2>&1)"
echo "  ok: chrome ($CHROME_VERSION)"

NODE_MAJOR="$(node -e 'console.log(process.versions.node.split(".")[0])')"
if [[ "$NODE_MAJOR" -lt 22 ]]; then
    echo "  MISSING: Node.js >= 22" >&2
    exit 2
fi
echo "  ok: node ($NODE_MAJOR)"

# Redis preflight — either REDIS_URL is already set, or we spawn
# redis-server locally on REDIS_PORT.
REDIS_SPAWNED=0
REDIS_PID=""
if [[ -n "${REDIS_URL:-}" ]]; then
    echo "  REDIS_URL preset: $REDIS_URL (skipping in-script spawn)"
elif [[ "$NO_REDIS_SPAWN" == "1" ]]; then
    echo "  NO_REDIS_SPAWN=1 but REDIS_URL empty — refusing to run without Redis" >&2
    echo "  either set REDIS_URL=redis://<host>:6379 or unset NO_REDIS_SPAWN" >&2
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
    echo "[m32-multi]   redis pid=$REDIS_PID port=$REDIS_PORT (log $REDIS_LOG)"
    # Wait for redis to accept connections.
    for i in {1..50}; do
        if command -v redis-cli >/dev/null 2>&1; then
            if redis-cli -p "$REDIS_PORT" ping 2>/dev/null | grep -q PONG; then
                echo "[m32-multi]   redis ready"
                break
            fi
        else
            # Portable readiness check with /dev/tcp.
            if (echo > "/dev/tcp/127.0.0.1/$REDIS_PORT") >/dev/null 2>&1; then
                echo "[m32-multi]   redis ready (tcp probe)"
                break
            fi
        fi
        if ! kill -0 "$REDIS_PID" 2>/dev/null; then
            echo "  redis-server died — log tail:" >&2
            tail -30 "$REDIS_LOG" >&2 || true
            exit 4
        fi
        sleep 0.1
    done
else
    echo "  MISSING: redis-server (brew install redis, or set REDIS_URL to a running Redis and NO_REDIS_SPAWN=1)" >&2
    exit 2
fi

# ---- (2) patch canary ----
echo "[m32-multi] step 2/7: patch canary"
if ! grep -q "external_link_registry" upstream/zenoh/zenoh/src/api/builders/session.rs 2>/dev/null; then
    echo "  patches 0001..0026 not applied (patch 0019 canary missing)" >&2
    echo "  apply with: for p in patches/00*.patch; do git -C upstream/zenoh apply \"\$p\"; done" >&2
    exit 3
fi
echo "  ok: patch canary present"

# ---- (3) build wasm bundles (reuse M8's output) ----
WEBRTC_CRATE="crates/zenoh-wasm-link-webrtc-component"
WEBRTC_WASM="${WEBRTC_CRATE}/target/wasm32-wasip1/release/zenoh_wasm_link_webrtc_component.wasm"
SESSION_CRATE="crates/zenoh-wasm-session-component"
SESSION_WASM="${SESSION_CRATE}/target/wasm32-wasip1/release/zenoh_wasm_session_component.wasm"
echo "[m32-multi] step 3/7: build webrtc + session components (cargo incremental)"
cargo component build --release --target wasm32-wasip2 \
    --manifest-path "${WEBRTC_CRATE}/Cargo.toml" >&2
cargo component build --release --target wasm32-wasip2 \
    --manifest-path "${SESSION_CRATE}/Cargo.toml" >&2
mkdir -p target/m8
COMPOSED_WASM="target/m8/session-webrtc.wasm"
wac plug "$SESSION_WASM" --plug "$WEBRTC_WASM" -o "$COMPOSED_WASM"
echo "[m32-multi]   composed session-webrtc: $(wc -c < "$COMPOSED_WASM" | tr -d ' ') bytes"

# ---- (4) jco transpile ----
JS_OUT="crates/zenoh-wasm-m8-webrtc-two-browser-demo/js-out"
rm -rf "$JS_OUT"
echo "[m32-multi] step 4/7: jco transpile (--async-mode jspi)"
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

# ---- (5) start two signalling-server instances (both with REDIS_URL) ----
echo "[m32-multi] step 5/7: start two signalling-server instances (Redis pub/sub mode)"

SIG_A_LOG="$LOG_DIR/signalling-server-A.log"
SIG_B_LOG="$LOG_DIR/signalling-server-B.log"

# Explicit distinct instance IDs make log grep + Redis fan-out
# traces easier to read.
env SIG_PORT="$M32_SIG_A_PORT" \
    SIG_INSTANCE_ID="sigA" \
    REDIS_URL="$REDIS_URL" \
    node crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/signalling-server.mjs \
    >"$SIG_A_LOG" 2>&1 &
SIG_A_PID=$!
echo "[m32-multi]   sig A pid=$SIG_A_PID port=$M32_SIG_A_PORT log=$SIG_A_LOG"

env SIG_PORT="$M32_SIG_B_PORT" \
    SIG_INSTANCE_ID="sigB" \
    REDIS_URL="$REDIS_URL" \
    node crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/signalling-server.mjs \
    >"$SIG_B_LOG" 2>&1 &
SIG_B_PID=$!
echo "[m32-multi]   sig B pid=$SIG_B_PID port=$M32_SIG_B_PORT log=$SIG_B_LOG"

cleanup_sigs() {
    for pid in "$SIG_A_PID" "$SIG_B_PID"; do
        if kill -0 "$pid" 2>/dev/null; then
            kill -TERM "$pid" 2>/dev/null || true
        fi
    done
    sleep 0.3
    for pid in "$SIG_A_PID" "$SIG_B_PID"; do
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

# Wait for both sig servers ready.
for label_port in "A:$M32_SIG_A_PORT" "B:$M32_SIG_B_PORT"; do
    label="${label_port%%:*}"
    port="${label_port##*:}"
    for i in {1..100}; do
        if curl -fsS "http://127.0.0.1:$port/" >/dev/null 2>&1; then
            echo "[m32-multi]   sig $label ready on port $port"
            break
        fi
        sleep 0.1
        if [[ $i -eq 100 ]]; then
            echo "  sig $label did not become ready on $port — log tails:" >&2
            tail -30 "$SIG_A_LOG" >&2 || true
            tail -30 "$SIG_B_LOG" >&2 || true
            exit 4
        fi
    done
done

# Small grace period so both sig-servers' Redis pub/sub PSUBSCRIBE
# acks land before the first browser connects. Empirically 200 ms
# is enough; 500 ms is safe.
sleep 0.5

# ---- (6) spawn TOTAL_ORCHS orchestrators (each -> its own sig-server) ----
echo "[m32-multi] step 6/7: spawn $TOTAL_ORCHS orchestrator(s), each -> its own sig-server"
SHARED_TOKEN="m32-multi-$(date +%s)-$$"
echo "[m32-multi]   shared token: $SHARED_TOKEN"

# Orch i -> sig-server at index i (A for 0, B for 1).
ORCH_SIG_PORTS=("$M32_SIG_A_PORT" "$M32_SIG_B_PORT")

ORCH_LOGS=()
ORCH_PIDS=()
for orch_id in $(seq 0 $((TOTAL_ORCHS - 1))); do
    ORCH_LOG="$LOG_DIR/orchestrator-${orch_id}.log"
    ORCH_LOGS+=("$ORCH_LOG")
    ORCH_SIG_PORT="${ORCH_SIG_PORTS[$orch_id]}"
    node crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/multi-machine-orchestrator.mjs \
        "--orch-id=$orch_id" \
        "--total-orchs=$TOTAL_ORCHS" \
        "--peers-per-orch=$PEERS_PER_ORCH" \
        "--token=$SHARED_TOKEN" \
        "--sig-url=ws://127.0.0.1:$ORCH_SIG_PORT" \
        >"$ORCH_LOG" 2>&1 &
    orch_pid=$!
    ORCH_PIDS+=("$orch_pid")
    echo "[m32-multi]   spawned orch $orch_id pid=$orch_pid sig-port=$ORCH_SIG_PORT log=$ORCH_LOG"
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

# ---- (7) wait for all orchestrators & verify success markers ----
echo "[m32-multi] step 7/7: await orch exits and verify shard success markers"
RC=0
for i in "${!ORCH_PIDS[@]}"; do
    pid="${ORCH_PIDS[$i]}"
    if ! wait "$pid"; then
        orch_rc=$?
        echo "FAIL: orch $i (pid=$pid) exited with $orch_rc"
        RC=1
    else
        echo "[m32-multi]   orch $i (pid=$pid) OK"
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
    done
fi

if [[ $RC -eq 0 ]]; then
    echo
    echo "multi-machine mesh session roundtrip OK: $TOTAL_ORCHS orchestrators × $PEERS_PER_ORCH peers = $TOTAL_PEERS browsers, each observed $((TOTAL_PEERS - 1)) distinct peers (via 2 sig-servers + Redis pub/sub)"
    echo "[m32-multi] logs preserved: $LOG_DIR"
else
    echo
    echo "FAIL: multi-machine harness"
    for i in "${!ORCH_LOGS[@]}"; do
        LOG="${ORCH_LOGS[$i]}"
        echo "--- orch $i log tail ($LOG) ---"
        tail -120 "$LOG" || true
    done
    echo "--- signalling server A log tail ---"
    tail -30 "$SIG_A_LOG" || true
    echo "--- signalling server B log tail ---"
    tail -30 "$SIG_B_LOG" || true
    if [[ "$REDIS_SPAWNED" == "1" ]]; then
        echo "--- redis log tail ---"
        tail -30 "$LOG_DIR/redis.log" || true
    fi
    echo "[m32-multi] logs preserved: $LOG_DIR"
fi

exit "$RC"
