#!/usr/bin/env bash
#
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# Milestone 31-chord-multi-orch — two-orchestrator harness pilot.
#
# Runs TWO instances of the multi-orchestrator (co-located on this
# machine) against ONE shared M20 signalling server. Every peer lands
# in the same signalling-server groups map (single-instance mode is
# sufficient — Redis is only needed when the signalling server itself
# is horizontally scaled across processes/machines, which we're not
# doing here).
#
# The two orchestrators split the mesh: orch 0 owns peers
# p1..p<PEERS_PER_ORCH>, orch 1 owns p<PEERS_PER_ORCH+1>..p<TOTAL>.
# Both use the same shared TOKEN and pass the FULL peer roster to
# every browser so Chord topology computes identically everywhere.
#
# ## Why this beats the single-orch ceiling
#
# M30 hit a Chromium simultaneous-boot ceiling at N ≈ 30-40 on this
# hardware. Splitting the boot burst across two orchestrator processes
# (with a phase-shift offset — see multi-orchestrator.mjs) halves the
# effective parallel-boot count and lets each orchestrator's spawn
# stagger run independently.
#
# ## Redis (optional)
#
# If REDIS_URL is set in the environment (and Redis is reachable),
# the signalling server enters its M20 pub/sub mode. That is only
# useful when running multiple signalling-server instances (e.g.
# one per machine in a multi-machine deployment). For a single
# signalling server serving multiple orchestrators, Redis is a no-op.
# This script does NOT require Redis.
#
# ## Success criterion
#
# For N = TOTAL_ORCHS × PEERS_PER_ORCH, every peer observes
# distinct=(N-1)/(N-1). The script exits 0 only when BOTH
# orchestrator subprocesses exit 0 AND their `multi-orch shard ...
# roundtrip OK` marker lines are present.
#
# ## Environment variables (optional)
#
#   * TOTAL_ORCHS       — default 2.
#   * PEERS_PER_ORCH    — default 15 → N=30.
#   * MESH_TOPOLOGY     — default chord.
#   * MESH_ZENOH_MODE   — default router.
#   * M19_SETTLE_MS     — default 10000 (M28 chord-router baseline).
#   * M19_TIMEOUT_MS    — orchestrator overall timeout (default 600000).
#   * M19_COUNT         — samples-per-peer (default 5).
#   * M19_CDP_PORT_BASE — default 9340.
#   * CHROME_BINARY     — default macOS Google Chrome.
#   * REDIS_URL         — optional; enables signalling-server Redis
#                         mode (no-op for a single sig-server).
#
# ## Wall-clock budget at N=30
#
#   * Two-orch boot phase-shift: PEERS_PER_ORCH * 50ms ≈ 750ms.
#   * Per-orch Chrome spawn: 15 * 50ms = 750ms.
#   * CDP attach + navigate (parallel across shard): ~6-8s.
#   * Mesh formation + tree convergence: ~20-30s at N=30.
#   * M19_SETTLE_MS: 10s.
#   * Publish loop + Chord multi-hop propagation: ~20-30s.
#   * Slack.
#   → Default 10 min budget is comfortable.

set -Eeuo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

: "${LOG_DIR:=$(mktemp -d -t m31-multi-orch-XXXXXX)}"
: "${CHROME_BINARY:=/Applications/Google Chrome.app/Contents/MacOS/Google Chrome}"
: "${TOTAL_ORCHS:=2}"
: "${PEERS_PER_ORCH:=15}"
: "${MESH_TOPOLOGY:=chord}"
: "${MESH_ZENOH_MODE:=router}"
: "${M19_SETTLE_MS:=10000}"
: "${M19_TIMEOUT_MS:=600000}"
: "${M19_COUNT:=5}"
: "${M19_CDP_PORT_BASE:=9340}"
: "${M31_SIG_PORT:=9989}"

TOTAL_PEERS=$(( TOTAL_ORCHS * PEERS_PER_ORCH ))

export CHROME_BINARY TOTAL_ORCHS PEERS_PER_ORCH MESH_TOPOLOGY MESH_ZENOH_MODE
export M19_SETTLE_MS M19_TIMEOUT_MS M19_COUNT M19_CDP_PORT_BASE

echo "[m31-multi] repo root:      $REPO_ROOT"
echo "[m31-multi] chrome:         $CHROME_BINARY"
echo "[m31-multi] total orchs:    $TOTAL_ORCHS"
echo "[m31-multi] peers per orch: $PEERS_PER_ORCH"
echo "[m31-multi] TOTAL PEERS:    $TOTAL_PEERS"
echo "[m31-multi] topology:       $MESH_TOPOLOGY"
echo "[m31-multi] zenoh mode:     $MESH_ZENOH_MODE"
echo "[m31-multi] settle:         ${M19_SETTLE_MS}ms"
echo "[m31-multi] sig port:       $M31_SIG_PORT"
echo "[m31-multi] log dir:        $LOG_DIR"

# ---- (1) preflight ----
echo "[m31-multi] step 1/6: preflight"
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

if [[ -n "${REDIS_URL:-}" ]]; then
    echo "  REDIS_URL set — signalling server will attempt pub/sub mode"
    echo "  (not required at this scale — single sig-server + Redis is a no-op)"
fi

# ---- (2) patch canary ----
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
echo "[m31-multi] step 3/6: build webrtc + session components (cargo incremental)"
cargo component build --release --target wasm32-wasip2 \
    --manifest-path "${WEBRTC_CRATE}/Cargo.toml" >&2
cargo component build --release --target wasm32-wasip2 \
    --manifest-path "${SESSION_CRATE}/Cargo.toml" >&2
mkdir -p target/m8
COMPOSED_WASM="target/m8/session-webrtc.wasm"
wac plug "$SESSION_WASM" --plug "$WEBRTC_WASM" -o "$COMPOSED_WASM"
echo "[m31-multi]   composed session-webrtc: $(wc -c < "$COMPOSED_WASM" | tr -d ' ') bytes"

# ---- (4) jco transpile ----
JS_OUT="crates/zenoh-wasm-m8-webrtc-two-browser-demo/js-out"
rm -rf "$JS_OUT"
echo "[m31-multi] step 4/6: jco transpile (--async-mode jspi)"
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

# ---- (5) start shared signalling server ----
echo "[m31-multi] step 5/6: start shared signalling server on port $M31_SIG_PORT"
SIG_LOG="$LOG_DIR/signalling-server.log"
# M32-sigport-fix — SIG_STRICT_PORT enables pidfile-based ownership in
# signalling-server.mjs so we (a) fail loudly on EADDRINUSE instead of
# letting a sibling test's sig-server answer our peers and (b) refuse
# to launch when a live pidfile already owns the port. The pidfile
# lives in $SIG_SOCK_DIR (default os.tmpdir()) so its collision-
# detection window spans concurrent runs from any shell.
SIG_SOCK_DIR_DEFAULT="${TMPDIR:-/tmp}"
: "${SIG_SOCK_DIR:=$SIG_SOCK_DIR_DEFAULT}"
SIG_PIDFILE="$SIG_SOCK_DIR/zenoh-wasm-sig-server-${M31_SIG_PORT}.pid"
echo "[m31-multi]   sig sock dir:   $SIG_SOCK_DIR"
echo "[m31-multi]   sig pidfile:    $SIG_PIDFILE"

SIG_ENV=(env "SIG_PORT=$M31_SIG_PORT" "SIG_STRICT_PORT=1" "SIG_SOCK_DIR=$SIG_SOCK_DIR")
if [[ -n "${REDIS_URL:-}" ]]; then
    SIG_ENV+=("REDIS_URL=$REDIS_URL")
fi
"${SIG_ENV[@]}" node \
    crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/signalling-server.mjs \
    >"$SIG_LOG" 2>&1 &
SIG_PID=$!
echo "[m31-multi]   sig server pid=$SIG_PID log=$SIG_LOG"

cleanup_sig() {
    if kill -0 "$SIG_PID" 2>/dev/null; then
        kill -TERM "$SIG_PID" 2>/dev/null || true
        sleep 0.5
        kill -KILL "$SIG_PID" 2>/dev/null || true
    fi
}
trap cleanup_sig EXIT INT TERM

# Wait for sig server ready.
for i in {1..100}; do
    if curl -fsS "http://127.0.0.1:$M31_SIG_PORT/" >/dev/null 2>&1; then
        echo "[m31-multi]   sig server ready"
        break
    fi
    if ! kill -0 "$SIG_PID" 2>/dev/null; then
        echo "  sig server died — log tail:" >&2
        tail -30 "$SIG_LOG" >&2 || true
        exit 4
    fi
    sleep 0.1
done

# M32-sigport-fix — verify OUR sig-server (SIG_PID) is actually the one
# answering on M31_SIG_PORT. If a sibling test's sig-server owns the
# port and SIG_PID crashed silently, curl above would happily succeed
# against the foreign instance; the pidfile check catches that.
if [[ ! -f "$SIG_PIDFILE" ]]; then
    echo "FAIL: sig server pidfile missing at $SIG_PIDFILE" >&2
    echo "  sig log tail:" >&2
    tail -30 "$SIG_LOG" >&2 || true
    exit 5
fi
SIG_PIDFILE_OWNER="$(cat "$SIG_PIDFILE" 2>/dev/null | tr -d '[:space:]')"
if [[ "$SIG_PIDFILE_OWNER" != "$SIG_PID" ]]; then
    echo "FAIL: sig server pidfile owner PID $SIG_PIDFILE_OWNER != spawned PID $SIG_PID" >&2
    echo "  another sig-server is bound to port $M31_SIG_PORT on this host." >&2
    echo "  sig log tail:" >&2
    tail -30 "$SIG_LOG" >&2 || true
    exit 5
fi
echo "[m31-multi]   sig server pidfile owner verified (pid=$SIG_PID)"

# ---- (6) spawn TOTAL_ORCHS orchestrators ----
echo "[m31-multi] step 6/6: spawn $TOTAL_ORCHS orchestrator(s)"
SHARED_TOKEN="m31-multi-$(date +%s)-$$"
echo "[m31-multi]   shared token: $SHARED_TOKEN"

ORCH_LOGS=()
ORCH_PIDS=()
for orch_id in $(seq 0 $((TOTAL_ORCHS - 1))); do
    ORCH_LOG="$LOG_DIR/orchestrator-${orch_id}.log"
    ORCH_LOGS+=("$ORCH_LOG")
    node crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/multi-orchestrator.mjs \
        "--orch-id=$orch_id" \
        "--total-orchs=$TOTAL_ORCHS" \
        "--peers-per-orch=$PEERS_PER_ORCH" \
        "--token=$SHARED_TOKEN" \
        "--sig-url=ws://127.0.0.1:$M31_SIG_PORT" \
        >"$ORCH_LOG" 2>&1 &
    orch_pid=$!
    ORCH_PIDS+=("$orch_pid")
    echo "[m31-multi]   spawned orch $orch_id pid=$orch_pid log=$ORCH_LOG"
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
    cleanup_sig
}
trap cleanup_all EXIT INT TERM

# Wait for all orchestrators.
RC=0
for i in "${!ORCH_PIDS[@]}"; do
    pid="${ORCH_PIDS[$i]}"
    if ! wait "$pid"; then
        orch_rc=$?
        echo "FAIL: orch $i (pid=$pid) exited with $orch_rc"
        RC=1
    else
        echo "[m31-multi]   orch $i (pid=$pid) OK"
    fi
done

# Verify success markers per shard.
if [[ $RC -eq 0 ]]; then
    for i in "${!ORCH_LOGS[@]}"; do
        LOG="${ORCH_LOGS[$i]}"
        if ! grep -q "multi-orch shard ${i}/${TOTAL_ORCHS} roundtrip OK" "$LOG"; then
            echo "FAIL: orch $i did not emit success marker"
            echo "--- orch $i log tail ---"
            tail -80 "$LOG" || true
            RC=1
        fi
    done
fi

if [[ $RC -eq 0 ]]; then
    echo
    echo "multi-orch mesh session roundtrip OK: $TOTAL_ORCHS orchestrators × $PEERS_PER_ORCH peers = $TOTAL_PEERS browsers, each observed $((TOTAL_PEERS - 1)) distinct peers"
    echo "[m31-multi] logs preserved: $LOG_DIR"
else
    echo
    echo "FAIL: multi-orch harness"
    for i in "${!ORCH_LOGS[@]}"; do
        LOG="${ORCH_LOGS[$i]}"
        echo "--- orch $i log tail ($LOG) ---"
        tail -120 "$LOG" || true
    done
    echo "--- signalling server log tail ---"
    tail -30 "$SIG_LOG" || true
    echo "[m31-multi] logs preserved: $LOG_DIR"
fi

exit "$RC"
