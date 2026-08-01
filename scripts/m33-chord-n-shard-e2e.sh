#!/usr/bin/env bash
#
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# Milestone 33-manifest — N-shard Chord mesh demo.
#
# Extends M32-multi-machine (fixed at 2 sig-servers + 2 orchestrators
# via hardcoded ports) to an ARBITRARY number of sig-servers on
# kernel-assigned ephemeral ports, all discovered via the per-run
# `$SIG_SOCK_DIR/manifest.json`. Each shard's sig-server writes an
# entry keyed by `shardId` (e.g. "orch-0", "orch-1", ...); each
# orchestrator reads the manifest at boot to resolve its `--sig-url`
# by shardId. No port-space coordination required.
#
# ## Architecture
#
#   * Redis on port ${REDIS_PORT} (required — cross-instance peer
#     roster + offer/answer/ice frames ride Redis pub/sub between
#     sig-servers, exactly as in M32-multi-machine).
#   * N sig-servers, each `SIG_PORT=0` (ephemeral), `SIG_SHARD_ID=orch-<i>`,
#     `SIG_SOCK_DIR=<per-run>`, `REDIS_URL=<same>` — they publish their
#     kernel-assigned `wsUrl` into manifest.json.
#   * N orchestrators, each `--sig-url=<resolved-from-manifest>`.
#     The N-shard multi-machine roundtrip is exactly the M32
#     scale-out at higher N.
#
# ## Why this exists (vs M32)
#
# M32-multi-machine's script wires exactly TWO sig-servers on TWO
# hardcoded ports. That doesn't scale — the port-space coordination
# (which script picks 9989 vs 9988 vs 9987 vs...) becomes painful
# past 2 or 3 shards, and cross-machine (N-host × K-orch) harnesses
# can't statically agree on ports at all. This script proves the
# manifest-discovery flow works for N > 2.
#
# ## Success criterion
#
# For N = TOTAL_ORCHS × PEERS_PER_ORCH browsers spread across
# TOTAL_ORCHS shards, every browser observes distinct=(N-1)/(N-1).
# The script exits 0 only when EVERY orchestrator exits 0 AND its
# `multi-machine shard X/Y roundtrip OK` marker line is present.
#
# ## Environment variables (optional)
#
#   * TOTAL_ORCHS           — default 3 (must be >= 2; there's no
#                             point in single-shard here, use m19).
#   * PEERS_PER_ORCH        — default 5 → N=15 at the default 3 shards.
#   * MESH_TOPOLOGY         — default chord.
#   * MESH_ZENOH_MODE       — default router.
#   * M19_SETTLE_MS         — default 10000 (M28 chord-router baseline).
#   * M19_TIMEOUT_MS        — orchestrator overall timeout (default 900000).
#   * M19_COUNT             — samples-per-peer (default 5).
#   * M19_CDP_PORT_BASE     — default 9340.
#   * CHROME_BINARY         — default macOS Google Chrome.
#   * REDIS_PORT            — default 6391 (out of the way of any
#                             brew-services default redis AND m32's 6390).
#   * REDIS_URL             — if pre-set, the script honours it and
#                             skips its own redis-server spawn.
#   * NO_REDIS_SPAWN=1      — skip the in-script redis-server spawn.
#   * SIG_SOCK_DIR          — per-run sockdir (default per-run tempdir).

set -Eeuo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

: "${LOG_DIR:=$(mktemp -d -t m33-chord-n-shard-XXXXXX)}"
: "${CHROME_BINARY:=/Applications/Google Chrome.app/Contents/MacOS/Google Chrome}"
: "${TOTAL_ORCHS:=3}"
: "${PEERS_PER_ORCH:=5}"
: "${MESH_TOPOLOGY:=chord}"
: "${MESH_ZENOH_MODE:=router}"
: "${M19_SETTLE_MS:=10000}"
: "${M19_TIMEOUT_MS:=900000}"
: "${M19_COUNT:=5}"
: "${M19_CDP_PORT_BASE:=9340}"
: "${REDIS_PORT:=6391}"
: "${NO_REDIS_SPAWN:=0}"
: "${SIG_SOCK_DIR:=$(mktemp -d -t m33-sockdir-XXXXXX)}"

if [[ "$TOTAL_ORCHS" -lt 2 ]]; then
    echo "  ERROR: TOTAL_ORCHS must be >= 2 (got $TOTAL_ORCHS); use m19-webrtc-mesh-e2e.sh for single-shard" >&2
    exit 2
fi

TOTAL_PEERS=$(( TOTAL_ORCHS * PEERS_PER_ORCH ))

export CHROME_BINARY TOTAL_ORCHS PEERS_PER_ORCH MESH_TOPOLOGY MESH_ZENOH_MODE
export M19_SETTLE_MS M19_TIMEOUT_MS M19_COUNT M19_CDP_PORT_BASE

echo "[m33-n-shard] repo root:      $REPO_ROOT"
echo "[m33-n-shard] chrome:         $CHROME_BINARY"
echo "[m33-n-shard] total orchs:    $TOTAL_ORCHS"
echo "[m33-n-shard] peers per orch: $PEERS_PER_ORCH"
echo "[m33-n-shard] TOTAL PEERS:    $TOTAL_PEERS"
echo "[m33-n-shard] topology:       $MESH_TOPOLOGY"
echo "[m33-n-shard] zenoh mode:     $MESH_ZENOH_MODE"
echo "[m33-n-shard] settle:         ${M19_SETTLE_MS}ms"
echo "[m33-n-shard] sig sock dir:   $SIG_SOCK_DIR (manifest discovery)"
echo "[m33-n-shard] redis port:     $REDIS_PORT"
echo "[m33-n-shard] log dir:        $LOG_DIR"

# ---- (1) preflight ----
echo "[m33-n-shard] step 1/7: preflight"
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

# Redis preflight — either REDIS_URL is already set, or we spawn.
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
    echo "[m33-n-shard]   redis pid=$REDIS_PID port=$REDIS_PORT (log $REDIS_LOG)"
    for i in {1..50}; do
        if (echo > "/dev/tcp/127.0.0.1/$REDIS_PORT") >/dev/null 2>&1; then
            echo "[m33-n-shard]   redis ready"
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
echo "[m33-n-shard] step 2/7: patch canary"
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
echo "[m33-n-shard] step 3/7: build webrtc + session components (cargo incremental)"
cargo component build --release --target wasm32-wasip2 \
    --manifest-path "${WEBRTC_CRATE}/Cargo.toml" >&2
cargo component build --release --target wasm32-wasip2 \
    --manifest-path "${SESSION_CRATE}/Cargo.toml" >&2
mkdir -p target/m8
COMPOSED_WASM="target/m8/session-webrtc.wasm"
wac plug "$SESSION_WASM" --plug "$WEBRTC_WASM" -o "$COMPOSED_WASM"
echo "[m33-n-shard]   composed session-webrtc: $(wc -c < "$COMPOSED_WASM" | tr -d ' ') bytes"

# ---- (4) jco transpile ----
JS_OUT="crates/zenoh-wasm-m8-webrtc-two-browser-demo/js-out"
rm -rf "$JS_OUT"
echo "[m33-n-shard] step 4/7: jco transpile (--async-mode jspi)"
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

# ---- (5) start N ephemeral sig-servers ----
echo "[m33-n-shard] step 5/7: start $TOTAL_ORCHS ephemeral signalling-server instances (Redis pub/sub + manifest)"

MANIFEST_PATH="$SIG_SOCK_DIR/manifest.json"
if [[ -f "$MANIFEST_PATH" ]]; then
    echo "[m33-n-shard]   WARN: prior manifest at $MANIFEST_PATH — clearing"
    rm -f "$MANIFEST_PATH"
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
        REDIS_URL="$REDIS_URL" \
        node crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/signalling-server.mjs \
        >"$SIG_LOG" 2>&1 &
    sig_pid=$!
    SIG_PIDS+=("$sig_pid")
    echo "[m33-n-shard]   spawned sig $i shard=orch-${i} pid=$sig_pid log=$SIG_LOG"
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

# Wait for the manifest to name every shard (== every sig-server is
# bound and ready to accept peers).
echo "[m33-n-shard]   awaiting all $TOTAL_ORCHS shards in $MANIFEST_PATH..."
for iter in {1..300}; do
    if [[ -f "$MANIFEST_PATH" ]]; then
        READY="$(node -e '
            const fs = require("fs");
            const total = parseInt(process.argv[2], 10);
            try {
                const j = JSON.parse(fs.readFileSync(process.argv[1], "utf-8"));
                const have = new Set((j.sigServers || []).map(e => e.shardId));
                let ok = true;
                for (let i = 0; i < total; i++) {
                    if (!have.has(`orch-${i}`)) { ok = false; break; }
                }
                console.log(ok ? 1 : 0);
            } catch (_) { console.log(0); }
        ' "$MANIFEST_PATH" "$TOTAL_ORCHS" 2>/dev/null || echo 0)"
        if [[ "$READY" == "1" ]]; then
            echo "[m33-n-shard]   all shards present in manifest"
            break
        fi
    fi
    for i in "${!SIG_PIDS[@]}"; do
        if ! kill -0 "${SIG_PIDS[$i]}" 2>/dev/null; then
            echo "  sig $i died before manifest ready — log tail:" >&2
            tail -30 "${SIG_LOGS[$i]}" >&2 || true
            exit 4
        fi
    done
    sleep 0.1
    if [[ $iter -eq 300 ]]; then
        echo "  manifest never gained all $TOTAL_ORCHS shards — tails:" >&2
        for L in "${SIG_LOGS[@]}"; do
            echo "--- $L ---" >&2
            tail -20 "$L" >&2 || true
        done
        exit 4
    fi
done

# Resolve every shard's ws:// URL from the manifest AND run one
# `/status` probe per shard to prove the endpoint is live.
echo "[m33-n-shard] step 6/7: verify /status on every shard + resolve URLs"
SIG_URLS=()
for i in $(seq 0 $((TOTAL_ORCHS - 1))); do
    URL="$(node -e '
        const j = JSON.parse(require("fs").readFileSync(process.argv[1], "utf-8"));
        const e = (j.sigServers || []).find(x => x.shardId === process.argv[2]);
        if (!e) { process.exit(1); }
        console.log(e.wsUrl);
    ' "$MANIFEST_PATH" "orch-${i}")"
    SIG_URLS+=("$URL")
    # Probe /status via the HTTP scheme (ws:// -> http://).
    HTTP_URL="${URL/ws:/http:}"
    HTTP_URL="${HTTP_URL/wss:/https:}"
    if ! STATUS_JSON="$(curl -fsS "$HTTP_URL/status")"; then
        echo "  FAIL: /status probe against $HTTP_URL failed" >&2
        exit 5
    fi
    STATUS_SHARD="$(node -e 'console.log(JSON.parse(process.argv[1]).shardId)' "$STATUS_JSON")"
    if [[ "$STATUS_SHARD" != "orch-${i}" ]]; then
        echo "  FAIL: /status shardId '$STATUS_SHARD' != 'orch-${i}'" >&2
        exit 5
    fi
    echo "[m33-n-shard]   shard orch-${i}: url=$URL /status shard=$STATUS_SHARD"
done

# Grace period for Redis PSUBSCRIBE acks.
sleep 0.5

# ---- (7) spawn TOTAL_ORCHS orchestrators ----
echo "[m33-n-shard] step 7/7: spawn $TOTAL_ORCHS orchestrator(s)"
SHARED_TOKEN="m33-n-shard-$(date +%s)-$$"
echo "[m33-n-shard]   shared token: $SHARED_TOKEN"

ORCH_LOGS=()
ORCH_PIDS=()
for orch_id in $(seq 0 $((TOTAL_ORCHS - 1))); do
    ORCH_LOG="$LOG_DIR/orchestrator-${orch_id}.log"
    ORCH_LOGS+=("$ORCH_LOG")
    node crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/multi-machine-orchestrator.mjs \
        "--orch-id=$orch_id" \
        "--total-orchs=$TOTAL_ORCHS" \
        "--peers-per-orch=$PEERS_PER_ORCH" \
        "--token=$SHARED_TOKEN" \
        "--sig-url=${SIG_URLS[$orch_id]}" \
        >"$ORCH_LOG" 2>&1 &
    orch_pid=$!
    ORCH_PIDS+=("$orch_pid")
    echo "[m33-n-shard]   spawned orch $orch_id pid=$orch_pid sig-url=${SIG_URLS[$orch_id]} log=$ORCH_LOG"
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

# Wait for all orchestrators & verify success markers.
RC=0
for i in "${!ORCH_PIDS[@]}"; do
    pid="${ORCH_PIDS[$i]}"
    if ! wait "$pid"; then
        orch_rc=$?
        echo "FAIL: orch $i (pid=$pid) exited with $orch_rc"
        RC=1
    else
        echo "[m33-n-shard]   orch $i (pid=$pid) OK"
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
    echo "n-shard mesh session roundtrip OK: $TOTAL_ORCHS orchestrators × $PEERS_PER_ORCH peers = $TOTAL_PEERS browsers, each observed $((TOTAL_PEERS - 1)) distinct peers (via $TOTAL_ORCHS ephemeral sig-servers + manifest discovery + Redis pub/sub)"
    echo "[m33-n-shard] logs preserved: $LOG_DIR"
else
    echo
    echo "FAIL: n-shard harness"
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
    echo "[m33-n-shard] logs preserved: $LOG_DIR"
fi

exit "$RC"
