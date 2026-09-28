#!/usr/bin/env bash
#
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# Milestone 37-split-machine — SAME-machine composition of the split
# shard launcher. Runs two `m37-split-shard.sh` invocations against
# ONE shared local Redis so the split-machine wiring can be exercised
# end-to-end without a physical second host.
#
# ## Purpose
#
# WIRING TEST, not verification. The whole point of M37 is that
# same-machine RAM is the constraint at N ≥ 60 post-M35 (see
# docs/milestone-36-chord-verify.md §"Root finding from live runs").
# Doubling the number of orchestrator processes on the same host does
# NOT halve the RAM cost — every Chromium subprocess still lives in
# the same 32 GB M2 Max address space, so N=100 same-machine still
# thrashes swap regardless of how the shards are logically split.
#
# What THIS script DOES prove:
#   * the shard-launcher's Redis-manifest barrier waits for both
#     sig-server entries;
#   * two independent orchestrator processes discover their sig-urls
#     via Redis by shardId;
#   * cross-shard peer roster fan-out through Redis pub/sub still
#     lands in both browser groups;
#   * a shard-launcher exit code correctly propagates to shell.
#
# What this script CANNOT prove:
#   * that N ≥ 60 works — the M36 doc already established that RAM
#     is the constraint on this hardware, not the algorithm.
#
# ## Same-machine sanity N (override for smoke tests)
#
# By default this script targets `N=100` (PEERS_PER_SHARD=50), which
# is expected to fail on 32 GB same-machine hardware. For genuine
# wiring smoke tests set `M37_SANITY_N=<small>` on the command line
# — e.g. `M37_SANITY_N=10 bash scripts/m37-split-n100-e2e.sh` will
# use PEERS_PER_SHARD=5 (2×5=10 peers total). Any small N in the
# validated-baseline range (M32 N=40, M33 N=60) is a reasonable
# smoke test.
#
# ## For genuine N ≥ 60 verification
#
# Run `scripts/m37-split-shard.sh` on TWO physical machines — see
# the docstring at the top of that script for the exact env-var
# pattern. This script is the same-host analogue for CI+dev-loop
# convenience.
#
# ## Environment variables (optional)
#
#   * M37_SANITY_N            — total-peers override for smoke tests.
#                               Default N=100 (PEERS_PER_SHARD=50).
#   * All m37-split-shard.sh knobs (except SHARD_INDEX which this
#     script sets), passed through.
#   * M37_KEEP_LOGS=1         — keep per-shard LOG_DIR after exit
#                               (default: preserved on failure only).

set -Eeuo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

: "${M37_SANITY_N:=100}"
TOTAL_SHARDS=2
if (( M37_SANITY_N % TOTAL_SHARDS != 0 )); then
    echo "  ERROR: M37_SANITY_N ($M37_SANITY_N) must be divisible by $TOTAL_SHARDS" >&2
    exit 2
fi
PEERS_PER_SHARD=$(( M37_SANITY_N / TOTAL_SHARDS ))

: "${LOG_DIR:=$(mktemp -d -t m37-split-n${M37_SANITY_N}-XXXXXX)}"
: "${SIG_SOCK_DIR_BASE:=$(mktemp -d -t m37-sig-sockdir-base-XXXXXX)}"
: "${SHARED_TOKEN:=m37-split-$(date +%s)-$$}"
: "${SIG_MANIFEST_REDIS_KEY:=m37-sanity-$(date +%s)-$$}"
: "${REDIS_PORT:=6390}"

echo "[m37-split-n${M37_SANITY_N}] repo root:        $REPO_ROOT"
echo "[m37-split-n${M37_SANITY_N}] TOTAL_SHARDS:     $TOTAL_SHARDS"
echo "[m37-split-n${M37_SANITY_N}] PEERS_PER_SHARD:  $PEERS_PER_SHARD"
echo "[m37-split-n${M37_SANITY_N}] N (total peers):  $M37_SANITY_N"
echo "[m37-split-n${M37_SANITY_N}] shared token:     $SHARED_TOKEN"
echo "[m37-split-n${M37_SANITY_N}] redis manifest:   $SIG_MANIFEST_REDIS_KEY"
echo "[m37-split-n${M37_SANITY_N}] log dir:          $LOG_DIR"

if [[ "$M37_SANITY_N" -ge 60 ]]; then
    cat >&2 <<EOF

[m37-split-n${M37_SANITY_N}] NOTE: M37_SANITY_N=$M37_SANITY_N — same-machine execution is
                            expected to fail past the M36 RAM ceiling
                            (~N=50-60 on 32 GB M2 Max post-M35). For a
                            wiring smoke test:
                                M37_SANITY_N=10 bash scripts/m37-split-n100-e2e.sh
                            For genuine N >= 60 verification use two
                            physical machines each running
                                bash scripts/m37-split-shard.sh
                            (see that script's docstring for the
                            exact env-var pattern).

EOF
fi

SHARD_LOG_0="$LOG_DIR/shard-0.log"
SHARD_LOG_1="$LOG_DIR/shard-1.log"

# Shard 0 spawns Redis (SPAWN_REDIS=1) — the same instance both shards
# use. Shard 1 joins via REDIS_URL. This mirrors the real split-machine
# pattern where machine A hosts the shared Redis and machine B connects
# to it.
echo "[m37-split-n${M37_SANITY_N}] spawning shard 0 (Redis host, orchestrator 0)"
env \
    SHARD_INDEX=0 \
    TOTAL_SHARDS="$TOTAL_SHARDS" \
    PEERS_PER_SHARD="$PEERS_PER_SHARD" \
    SHARED_TOKEN="$SHARED_TOKEN" \
    SIG_MANIFEST_REDIS_KEY="$SIG_MANIFEST_REDIS_KEY" \
    SPAWN_REDIS=1 \
    REDIS_PORT="$REDIS_PORT" \
    REDIS_BIND=127.0.0.1 \
    SIG_HOST=127.0.0.1 \
    SIG_ANNOUNCE_HOST=127.0.0.1 \
    LOG_DIR="$LOG_DIR/shard-0-logs" \
    SIG_SOCK_DIR="$SIG_SOCK_DIR_BASE/shard-0" \
    M19_CDP_PORT_BASE="${M19_CDP_PORT_BASE:-9340}" \
    ${SKIP_BUILD:+SKIP_BUILD=$SKIP_BUILD} \
    bash "$REPO_ROOT/scripts/m37-split-shard.sh" \
    >"$SHARD_LOG_0" 2>&1 &
SHARD_0_PID=$!
echo "[m37-split-n${M37_SANITY_N}]   shard 0 pid=$SHARD_0_PID log=$SHARD_LOG_0"

# Wait for shard 0 to bring Redis up before shard 1 tries to connect.
# The barrier logic inside each shard handles cross-shard sig-server
# registration, but Redis itself must be alive first.
for i in {1..100}; do
    if (echo > "/dev/tcp/127.0.0.1/$REDIS_PORT") >/dev/null 2>&1; then
        echo "[m37-split-n${M37_SANITY_N}]   redis reachable — spawning shard 1"
        break
    fi
    if ! kill -0 "$SHARD_0_PID" 2>/dev/null; then
        echo "  shard 0 died before Redis came up — tail:" >&2
        tail -50 "$SHARD_LOG_0" >&2 || true
        exit 4
    fi
    sleep 0.1
    if [[ $i -eq 100 ]]; then
        echo "  shard 0 did not bring Redis up in 10s" >&2
        exit 4
    fi
done

echo "[m37-split-n${M37_SANITY_N}] spawning shard 1 (joins Redis, orchestrator 1)"
env \
    SHARD_INDEX=1 \
    TOTAL_SHARDS="$TOTAL_SHARDS" \
    PEERS_PER_SHARD="$PEERS_PER_SHARD" \
    SHARED_TOKEN="$SHARED_TOKEN" \
    SIG_MANIFEST_REDIS_KEY="$SIG_MANIFEST_REDIS_KEY" \
    REDIS_URL="redis://127.0.0.1:${REDIS_PORT}" \
    SIG_HOST=127.0.0.1 \
    SIG_ANNOUNCE_HOST=127.0.0.1 \
    LOG_DIR="$LOG_DIR/shard-1-logs" \
    SIG_SOCK_DIR="$SIG_SOCK_DIR_BASE/shard-1" \
    M19_CDP_PORT_BASE="${M19_CDP_PORT_BASE:-9340}" \
    SKIP_BUILD=1 \
    bash "$REPO_ROOT/scripts/m37-split-shard.sh" \
    >"$SHARD_LOG_1" 2>&1 &
SHARD_1_PID=$!
echo "[m37-split-n${M37_SANITY_N}]   shard 1 pid=$SHARD_1_PID log=$SHARD_LOG_1"

cleanup_shards() {
    for pid in "$SHARD_0_PID" "$SHARD_1_PID"; do
        if [[ -n "${pid:-}" ]] && kill -0 "$pid" 2>/dev/null; then
            kill -TERM "$pid" 2>/dev/null || true
        fi
    done
    sleep 1
    for pid in "$SHARD_0_PID" "$SHARD_1_PID"; do
        if [[ -n "${pid:-}" ]] && kill -0 "$pid" 2>/dev/null; then
            kill -KILL "$pid" 2>/dev/null || true
        fi
    done
}
trap cleanup_shards EXIT INT TERM

# Wait for both shards to exit.
RC=0
RC_0=0
RC_1=0
if ! wait "$SHARD_0_PID"; then
    RC_0=$?
    echo "FAIL: shard 0 (pid=$SHARD_0_PID) exited with $RC_0"
    RC=1
else
    echo "[m37-split-n${M37_SANITY_N}]   shard 0 OK"
fi
if ! wait "$SHARD_1_PID"; then
    RC_1=$?
    echo "FAIL: shard 1 (pid=$SHARD_1_PID) exited with $RC_1"
    RC=1
else
    echo "[m37-split-n${M37_SANITY_N}]   shard 1 OK"
fi

if [[ $RC -eq 0 ]]; then
    echo
    echo "m37 split-machine sanity OK: $TOTAL_SHARDS shards × $PEERS_PER_SHARD peers = $M37_SANITY_N browsers, each observed $((M37_SANITY_N - 1)) distinct peers"
    echo "[m37-split-n${M37_SANITY_N}] logs preserved: $LOG_DIR"
else
    echo
    echo "FAIL: m37 split-machine sanity at N=$M37_SANITY_N"
    echo "--- shard 0 log tail ($SHARD_LOG_0) ---"
    tail -120 "$SHARD_LOG_0" || true
    echo "--- shard 1 log tail ($SHARD_LOG_1) ---"
    tail -120 "$SHARD_LOG_1" || true
    echo "[m37-split-n${M37_SANITY_N}] logs preserved: $LOG_DIR"
fi

exit "$RC"
