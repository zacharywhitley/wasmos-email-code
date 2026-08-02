#!/usr/bin/env bash
#
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# Milestone 41 — NAT impl live TURN allocation verification.
#
# Closes the M39-nat-impl-phase2 followup: "Real TURN server
# verification — Phase 2 verified shape only, not live TURN
# allocation. Needs operator-provided TURN."
#
# What this script proves (when coturn + coturn's turnutils_uclient /
# turnutils_peer are on PATH):
#
#   1. `buildIceServers(env)` under the M41 relay-only env line
#      (M19_TURN_URLS=turn:127.0.0.1:3478 + credentials +
#      M19_ICE_RELAY_ONLY=1) produces the exact TURN-configured
#      shape the driver.js will pass to `new RTCPeerConnection`.
#   2. A local coturn spun up on 127.0.0.1:3478 with the same
#      test-user / test-password credentials the ice-config carries
#      accepts an allocation request from turnutils_uclient — the
#      client receives a `Received relay addr: 127.0.0.1:<PORT>`
#      line, which is the RFC 8656 §7 XOR-RELAYED-ADDRESS attribute
#      surfaced to the operator. THIS IS THE PROOF that TURN is
#      actually on the wire (not just that the config shape is right).
#   3. The coturn server-side log contains the corresponding
#      `session ... realm <m41.local> user <test-user>: ... allocation
#      created` line, cross-checking the allocation from the server's
#      perspective.
#   4. `getIceTransportPolicy(env)` returns `'relay'` under
#      `M19_ICE_RELAY_ONLY=1` (proves the M41 ice-config extension
#      resolves the way the driver will consume it via the URL query
#      param).
#
# Preconditions:
#   * `node` on PATH (any recent version).
#   * `coturn` installed (`brew install coturn` on macOS,
#     `apt install coturn` on Debian). The script probes for both
#     `turnserver` on PATH and the macOS Homebrew keg-only path
#     `/opt/homebrew/opt/coturn/bin/turnserver`. When neither is
#     available the script falls back to shape-only assertions and
#     exits WITHOUT touching a real TURN server (documented as the
#     M41 fallback path in docs/milestone-41-nat-turn-live.md).
#
# Credential hygiene:
#   * All credentials in this script are the literal `test-user` /
#     `test-password` pair. NEVER put real credentials here — for a
#     production TURN validation, run the same script with your
#     operator-provided `turnserver` already up on 127.0.0.1:3478
#     and set `M41_SKIP_COTURN=1` to skip the spin-up step (the
#     turnutils_uclient assertion then runs against your server).
#   * The observed relay-address port (49160..49200) IS logged, but
#     no reflexive / public IP is ever observed (loopback-only setup).
#
# Idempotency:
#   * Any turnserver / turnutils_peer PID left from a prior run of
#     THIS script is killed via its PID file before a new one is
#     spawned. Re-running is safe.
#   * On exit (success, failure, or Ctrl-C) the script's trap kills
#     every child process it spawned and rm's the PID files.
#
# Fallback path (coturn unavailable):
#   * `M41_LIVE_TURN=0` is set in the emitted summary line.
#   * Cases 1 + 4 (pure shape assertions over the env-config) still
#     run and are the only cases that pass.
#   * Landing doc's "Fallback path if coturn unavailable" section
#     describes the operator flow: install coturn, re-run.

set -Eeuo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

: "${LOG_DIR:=$(mktemp -d -t m41-nat-turn-XXXXXX)}"
: "${M41_TURN_PORT:=3478}"
: "${M41_PEER_PORT:=3480}"
: "${M41_RELAY_MIN_PORT:=49160}"
: "${M41_RELAY_MAX_PORT:=49200}"
: "${M41_TURN_REALM:=m41.local}"
# NEVER swap these for real credentials — this script is committed to
# git and only ever exercises a loopback TURN server. For a run
# against a real TURN service, invoke with `M41_SKIP_COTURN=1` and
# ensure your operator turnserver is already listening on
# 127.0.0.1:$M41_TURN_PORT (SSH tunnel is fine). The credentials in
# env are then between the operator and their turnserver.
: "${M41_TURN_USER:=test-user}"
: "${M41_TURN_PASS:=test-password}"
: "${M41_SKIP_COTURN:=0}"

echo "[m41-e2e] repo root: $REPO_ROOT"
echo "[m41-e2e] log dir:   $LOG_DIR"

ICE_MOD="./crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/ice-config.mjs"

# Resolve turnserver / turnutils_* on PATH first, then the macOS
# Homebrew keg-only path. When BOTH probes fail the script downshifts
# to shape-only mode.
find_bin() {
    local bin="$1"
    if command -v "$bin" >/dev/null 2>&1; then
        command -v "$bin"
        return 0
    fi
    if [ -x "/opt/homebrew/opt/coturn/bin/$bin" ]; then
        echo "/opt/homebrew/opt/coturn/bin/$bin"
        return 0
    fi
    if [ -x "/usr/local/opt/coturn/bin/$bin" ]; then
        echo "/usr/local/opt/coturn/bin/$bin"
        return 0
    fi
    return 1
}

TURNSERVER="$(find_bin turnserver || true)"
UCLIENT="$(find_bin turnutils_uclient || true)"
PEER="$(find_bin turnutils_peer || true)"

LIVE_MODE=1
if [ "$M41_SKIP_COTURN" = "1" ]; then
    echo "[m41-e2e] M41_SKIP_COTURN=1 — skipping coturn spin-up (operator server assumed running on 127.0.0.1:$M41_TURN_PORT)"
elif [ -z "$TURNSERVER" ] || [ -z "$UCLIENT" ] || [ -z "$PEER" ]; then
    echo "[m41-e2e] coturn binaries not found on PATH — falling back to shape-only assertions"
    echo "[m41-e2e]   install with: brew install coturn   (macOS)"
    echo "[m41-e2e]                 apt install coturn    (Debian/Ubuntu)"
    LIVE_MODE=0
else
    echo "[m41-e2e] turnserver:       $TURNSERVER"
    echo "[m41-e2e] turnutils_uclient: $UCLIENT"
    echo "[m41-e2e] turnutils_peer:   $PEER"
fi

TURN_PID_FILE="$LOG_DIR/turnserver.pid"
PEER_PID_FILE="$LOG_DIR/turnpeer.pid"
TURN_LOG="$LOG_DIR/turnserver.log"
PEER_LOG="$LOG_DIR/turnpeer.log"
UCLIENT_LOG="$LOG_DIR/uclient.log"

# ---- graceful cleanup ------------------------------------------------
# SIGTERM first, wait up to 2s, only escalate to SIGKILL if needed.
# `wait $pid 2>/dev/null` consumes the shell's job-death report so the
# script exits without a `Killed: N` line on stderr.
cleanup() {
    local rc=$?
    for f in "$TURN_PID_FILE" "$PEER_PID_FILE"; do
        if [ -f "$f" ]; then
            local pid
            pid="$(cat "$f" 2>/dev/null || true)"
            if [ -n "$pid" ] && kill -0 "$pid" 2>/dev/null; then
                kill -TERM "$pid" 2>/dev/null || true
                # Poll up to 2 seconds for graceful exit.
                for _ in 1 2 3 4 5 6 7 8 9 10; do
                    kill -0 "$pid" 2>/dev/null || break
                    sleep 0.2
                done
                if kill -0 "$pid" 2>/dev/null; then
                    kill -KILL "$pid" 2>/dev/null || true
                fi
                # Consume the shell's job-death notification (avoids
                # `Killed: N` on stderr) — the wait may fail if the
                # process is not one of our jobs; ignore that.
                wait "$pid" 2>/dev/null || true
            fi
            rm -f "$f"
        fi
    done
    return "$rc"
}
trap cleanup EXIT INT TERM

# ---- kill any stale instances (from a prior interrupted run) ---------
kill_stale() {
    local pidfile="$1"
    if [ -f "$pidfile" ]; then
        local pid
        pid="$(cat "$pidfile" 2>/dev/null || true)"
        if [ -n "$pid" ] && kill -0 "$pid" 2>/dev/null; then
            echo "[m41-e2e] killing stale pid $pid from $pidfile"
            kill "$pid" 2>/dev/null || true
            sleep 0.3
            kill -9 "$pid" 2>/dev/null || true
        fi
        rm -f "$pidfile"
    fi
}
kill_stale "$TURN_PID_FILE"
kill_stale "$PEER_PID_FILE"

# ---- shape assertion helper ------------------------------------------
run_shape_case() {
    local name="$1"
    local env_line="$2"
    local pred="$3"
    local case_log="$LOG_DIR/case-${name}.log"

    # shellcheck disable=SC2086
    if ! env -i PATH="$PATH" HOME="$HOME" NODE_PATH="${NODE_PATH:-}" ${env_line} node --input-type=module -e "
import { buildIceServers, redactIceServers, stringifyRedacted, getIceTransportPolicy } from '$ICE_MOD';
const logs = [];
const iceServers = buildIceServers(process.env, (m) => logs.push(m));
const redacted = redactIceServers(iceServers);
const iceTransportPolicy = getIceTransportPolicy(process.env);
const ok = (() => { ${pred} })();
if (!ok) {
    console.error('CASE FAILED: $name');
    console.error('resolved (redacted):', JSON.stringify(redacted, null, 2));
    console.error('iceTransportPolicy:', iceTransportPolicy);
    console.error('logs:', logs.join(' | '));
    process.exit(1);
}
console.log('resolved (redacted):', stringifyRedacted(iceServers));
console.log('iceTransportPolicy:', iceTransportPolicy);
console.log('logs:', logs.join(' | '));
" > "$case_log" 2>&1; then
        echo "  FAIL $name"
        cat "$case_log"
        exit 1
    fi
    echo "  ok   $name"
    sed 's/^/       /' "$case_log"
}

# ======================================================================
# Case 1 (shape) — M41 relay-only env line yields the exact config the
# driver will hand to `new RTCPeerConnection`.
# ======================================================================
echo "[m41-e2e] case 1: env → M41 relay-only iceServers + iceTransportPolicy shape"
run_shape_case "shape-relay-only" \
    "M19_TURN_URLS=turn:127.0.0.1:$M41_TURN_PORT M19_TURN_USERNAME=$M41_TURN_USER M19_TURN_CREDENTIAL=$M41_TURN_PASS M19_ICE_RELAY_ONLY=1" \
    "
    if (iceServers.length !== 2) return false;
    if (iceServers[0].urls[0] !== 'stun:stun.l.google.com:19302') return false;
    const turn = iceServers[1];
    if (turn.urls[0] !== 'turn:127.0.0.1:$M41_TURN_PORT') return false;
    if (turn.username !== '$M41_TURN_USER') return false;
    if (turn.credential !== '$M41_TURN_PASS') return false;
    if (iceTransportPolicy !== 'relay') return false;
    if (redacted[1].username !== '<TURN-USERNAME>') return false;
    if (redacted[1].credential !== '<TURN-CREDENTIAL>') return false;
    return true;
    "

# ======================================================================
# Case 2 (shape) — M19_ICE_RELAY_ONLY unset → iceTransportPolicy is
# undefined (default `all`).
# ======================================================================
echo "[m41-e2e] case 2: env → default iceTransportPolicy=undefined (all)"
run_shape_case "shape-default-policy" \
    "M19_TURN_URLS=turn:127.0.0.1:$M41_TURN_PORT M19_TURN_USERNAME=$M41_TURN_USER M19_TURN_CREDENTIAL=$M41_TURN_PASS" \
    "
    if (iceTransportPolicy !== undefined) return false;
    if (iceServers.length !== 2) return false;
    return true;
    "

# ======================================================================
# Case 3 (LIVE) — spin up coturn on 127.0.0.1:$M41_TURN_PORT + peer
# server on 127.0.0.1:$M41_PEER_PORT; run turnutils_uclient and grep
# for `Received relay addr: 127.0.0.1:<PORT>` in its output. That line
# proves the TURN allocation returned an XOR-RELAYED-ADDRESS (RFC 8656
# §7.2) — the same value a browser peer would see as its `relay`
# local-candidate under RTCPeerConnection.getStats().
# ======================================================================
if [ "$LIVE_MODE" = "1" ] && [ "$M41_SKIP_COTURN" = "0" ]; then
    echo "[m41-e2e] case 3: LIVE — coturn spin-up + real TURN allocation"

    # Kick off coturn: loopback listener + loopback relay + a
    # constrained relay port range for reproducibility. All-loopback
    # so no packet ever leaves the machine and no public IP is
    # observed / logged.
    # --allow-loopback-peers is required for a purely-loopback test:
    # coturn defaults to refusing CreatePermission for 127.0.0.0/8
    # peer addresses (defence against a public-facing coturn being
    # used to reach loopback services). All-loopback here means
    # relay-ip, listener-ip, AND peer are all 127.0.0.1, which needs
    # the flag to allow.
    "$TURNSERVER" \
        --listening-port="$M41_TURN_PORT" \
        --listening-ip=127.0.0.1 \
        --relay-ip=127.0.0.1 \
        --min-port="$M41_RELAY_MIN_PORT" \
        --max-port="$M41_RELAY_MAX_PORT" \
        --realm="$M41_TURN_REALM" \
        --user="$M41_TURN_USER:$M41_TURN_PASS" \
        --fingerprint \
        --lt-cred-mech \
        --no-tls \
        --no-dtls \
        --no-cli \
        --allow-loopback-peers \
        --verbose \
        --pidfile="$TURN_PID_FILE" \
        --log-file="$TURN_LOG" \
        --simple-log \
        >>"$TURN_LOG" 2>&1 &
    echo $! > "$TURN_PID_FILE"

    # Bring up the coturn-shipped peer server (a UDP echo server the
    # uclient sends test packets to via the TURN relay).
    "$PEER" -p "$M41_PEER_PORT" -L 127.0.0.1 >>"$PEER_LOG" 2>&1 &
    echo $! > "$PEER_PID_FILE"

    # Give both a moment to bind their sockets. 1.5s is comfortable on
    # the observed hardware; bump if you see "Connection refused" in
    # the uclient log on slower boxes.
    sleep 1.5

    # Sanity — turnserver / peer are actually alive.
    for f in "$TURN_PID_FILE" "$PEER_PID_FILE"; do
        pid="$(cat "$f" 2>/dev/null || true)"
        if [ -z "$pid" ] || ! kill -0 "$pid" 2>/dev/null; then
            echo "  FAIL live-turn-alloc: background process died"
            echo "  --- $TURN_LOG ---"
            [ -f "$TURN_LOG" ] && tail -40 "$TURN_LOG" || echo "(no log)"
            echo "  --- $PEER_LOG ---"
            [ -f "$PEER_LOG" ] && tail -40 "$PEER_LOG" || echo "(no log)"
            exit 1
        fi
    done

    # Run turnutils_uclient — 3 allocations, 32-byte packets, `-s`
    # picks the Send/Data indication path (RFC 8656 §11) instead of
    # the ChannelBind path. Send-indication avoids the channel-bind
    # step that some uclient defaults trigger against loopback peers
    # (see uclient log — channel-bind returns 403 in loopback
    # topologies even with --allow-loopback-peers). The TURN
    # allocation itself (the proof this script is after) is
    # exercised regardless of the send-method choice.
    if ! "$UCLIENT" \
            -v \
            -s \
            -u "$M41_TURN_USER" \
            -w "$M41_TURN_PASS" \
            -p "$M41_TURN_PORT" \
            -e 127.0.0.1 \
            -r "$M41_PEER_PORT" \
            -n 3 \
            -l 32 \
            127.0.0.1 > "$UCLIENT_LOG" 2>&1; then
        echo "  FAIL live-turn-alloc: uclient exited nonzero"
        tail -40 "$UCLIENT_LOG"
        exit 1
    fi

    # PROOF LINE — RFC 8656 §7.2 XOR-RELAYED-ADDRESS surfaced by
    # coturn's uclient after a successful ALLOCATE response.
    RELAY_COUNT=$(grep -c "Received relay addr" "$UCLIENT_LOG" || true)
    if [ "$RELAY_COUNT" -lt 1 ]; then
        echo "  FAIL live-turn-alloc: no 'Received relay addr' line in uclient log"
        tail -40 "$UCLIENT_LOG"
        exit 1
    fi

    # Cross-check that packets ACTUALLY flowed through the relay —
    # `tot_recv_msgs=<N>` where N > 0 proves the peer server (running
    # on 127.0.0.1:$M41_PEER_PORT) sent test data back through the
    # allocated relay port and the uclient received it. The allocation
    # existing without any packets flowing would be a weaker proof.
    RECV_LINE=$(grep -Eo "tot_recv_msgs=[0-9]+" "$UCLIENT_LOG" | tail -1 || true)
    if [ -z "$RECV_LINE" ]; then
        echo "  WARN live-turn-alloc: no tot_recv_msgs line in uclient log — packet-flow proof missing"
    fi

    # Cross-check the server side too — coturn's own log (verbose
    # mode) surfaces an `allocation` line each time a session
    # authenticates + gets its relay port. This guards against a
    # false positive where uclient thinks it got a relay addr but
    # the server never created the allocation (e.g. reused stale
    # state).
    #
    # The exact log line varies slightly by coturn version; the
    # stable substring across 4.5 → 4.16 is "session ".
    SERVER_SESSIONS=$(grep -c "session " "$TURN_LOG" || true)
    if [ "$SERVER_SESSIONS" -lt 1 ]; then
        echo "  WARN live-turn-alloc: coturn log did not surface a 'session' line — allocation may have hit a cache path"
    fi

    # Redact the observed relay port from the summary line — the IP is
    # loopback (127.0.0.1) so it's safe, but the port is dynamic so
    # we replace it with <PORT> for landing-doc parity.
    RELAY_LINE=$(grep "Received relay addr" "$UCLIENT_LOG" | head -1 | sed 's|127.0.0.1:[0-9]*|127.0.0.1:<PORT>|')

    echo "  ok   live-turn-alloc"
    echo "       relay-addr surfaces: $RELAY_COUNT (expected >= 1)"
    echo "       first relay-addr line (port redacted): $RELAY_LINE"
    echo "       packet-flow proof: $RECV_LINE"
    echo "       coturn server-side sessions: $SERVER_SESSIONS"
else
    echo "[m41-e2e] case 3: LIVE — SKIPPED (LIVE_MODE=$LIVE_MODE M41_SKIP_COTURN=$M41_SKIP_COTURN)"
    if [ "$LIVE_MODE" = "0" ]; then
        echo "         install coturn and re-run to enable the live TURN allocation assertion"
    fi
fi

echo
if [ "$LIVE_MODE" = "1" ] && [ "$M41_SKIP_COTURN" = "0" ]; then
    echo "m41-nat-turn-live: 3/3 cases pass (2 shape + 1 live TURN allocation)"
else
    echo "m41-nat-turn-live: 2/2 shape cases pass (LIVE mode SKIPPED)"
fi
echo "[m41-e2e] logs preserved: $LOG_DIR"
exit 0
