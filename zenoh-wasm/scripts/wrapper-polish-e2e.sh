#!/usr/bin/env bash
#
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# Unified wrapper-polish e2e harness (M22 fold).
#
# Folds the four legacy per-milestone scripts (m18/m19/m20/m21) into a
# single driver that runs one preflight + one zenohd for the union of
# requested phases, then dispatches each phase in turn. The four legacy
# scripts remain as thin shims that call this harness with the right
# --phase flag; external callers / CI can keep referencing them.
#
# Usage:
#
#   scripts/wrapper-polish-e2e.sh                 # all phases (M18+M19+M21)
#   scripts/wrapper-polish-e2e.sh --phase all
#   scripts/wrapper-polish-e2e.sh --phase m18
#   scripts/wrapper-polish-e2e.sh --phase m18-a
#   scripts/wrapper-polish-e2e.sh m18 m21         # positional: same as --phase
#   scripts/wrapper-polish-e2e.sh --phase m21-observability
#   scripts/wrapper-polish-e2e.sh --no-preflight  # skip zenohd/npm bootstrap
#   scripts/wrapper-polish-e2e.sh --continue-on-fail
#
# Phase selectors (canonical + aliases):
#
#   m18                  -> m18-a m18-b m18-c    (m18-d gated by env)
#     m18-a | m18-high-rate         high-rate throughput regression
#     m18-b | m18-backoff           putBackoff sanity
#     m18-c | m18-replay            replay-on-reconnect (two-process)
#     m18-d | m18-put-ack           put-with-ack (two-process; opt-in via
#                                   M18_INCLUDE_PUT_ACK=1 unless picked
#                                   explicitly)
#
#   m19                  -> m19-a m19-b m19-c m19-d
#     m19-a | m19-adaptive          adaptiveBackoffMaxMs tuning
#     m19-b | m19-strict            strictConcurrency modes
#     m19-c | m19-put-ack-backoff   putWithAckBackoff (two-process)
#     m19-d | m19-replay-queryable  BoundedReplayQueryable (two-process)
#
#   m21                  -> m21-a m21-b
#     m21-a | m21-perkey-ttl        PerKey + TTL replay storage (pure JS)
#     m21-b | m21-observability     onConcurrencyCollision + backoff +
#                                   resetPutStats (needs zenohd)
#
# NOTE on m20: milestone 20's wrapper deliverables were never landed on
# main (the M20-wrapper worktree was force-removed before merge). Every
# item they intended to ship is covered by M21-wrapper-polish's
# perkey-ttl + observability examples, so the M22 fold treats M21 as
# the M20-wrapper superset and does not expose an `m20` phase target.
# The old `scripts/m20-wrapper-polish-e2e.sh` shim redirects to the
# M21 phases; see `docs/milestone-22-harness-fold.md` for the fuller
# story.
#
# Exit codes (compatible with the legacy per-milestone scripts):
#   0 — all requested phases passed (or SKIPped cleanly)
#   1 — a phase failed
#   2 — preflight failure
#   3 — patch state incorrect
#   4 — zenohd not ready in time

set -Eeuo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

: "${ZENOH_WS_PORT:=7454}"
: "${LOG_DIR:=$(mktemp -d -t wrapper-polish-e2e-XXXXXX)}"
: "${RUST_LOG:=info,zenoh_transport=warn}"

# Legacy env toggles — still honoured so the four shim scripts (and any
# CI that used them) keep behaving the same when they set these.
: "${M18_RUN_HIGH_RATE:=1}"
: "${M18_RUN_BACKOFF:=1}"
: "${M18_RUN_REPLAY:=1}"
: "${M18_INCLUDE_PUT_ACK:=0}"
: "${M18_HIGH_RATE_HZ:=100}"
: "${M18_HIGH_DURATION_MS:=5000}"
: "${M18_HIGH_TARGET:=50}"
: "${M18_HIGH_MIN_MAX_BATCH:=5}"
# Empty = let m17bc-batch-sub.mjs derive the floor from
# M18_HIGH_RATE_HZ * M17BC_MIN_RATE_RATIO (0.05 default -> 5/s for a
# 100Hz publish workload). See docs/milestone-23-flake.md for why the
# old hardcoded 15/s bar mis-modelled the sub-side batch cadence, and
# docs/milestone-24-probe-doc.md § "Env vars catalogue" for the full
# knob reference (M17BC_MIN_RATE_RATIO / M17BC_MIN_RATE tuning).
: "${M18_HIGH_MIN_RATE:=}"
: "${M19_RUN_ADAPTIVE:=1}"
: "${M19_RUN_STRICT:=1}"
: "${M19_RUN_PUT_ACK_BACKOFF:=1}"
: "${M19_RUN_REPLAY_QUERYABLE:=1}"
: "${M21_RUN_PERKEY_TTL:=1}"
: "${M21_RUN_OBSERVABILITY:=1}"

ZENOH_WS_URL="ws://127.0.0.1:${ZENOH_WS_PORT}/"
export ZENOH_WS_URL

PKG_DIR="crates/zenoh-wasm-npm-package"

CONTINUE_ON_FAIL=0
SKIP_PREFLIGHT=0
declare -a REQUESTED_PHASES=()

log()  { echo "[wrapper-polish-e2e] $*"; }
warn() { echo "[wrapper-polish-e2e] WARN: $*" >&2; }
err()  { echo "[wrapper-polish-e2e] ERR:  $*" >&2; }

usage() {
    sed -n '3,60p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'
}

# ---- argument parsing ----
while [[ $# -gt 0 ]]; do
    case "$1" in
        -h|--help)
            usage
            exit 0
            ;;
        --phase)
            [[ $# -ge 2 ]] || { err "--phase requires an argument"; exit 2; }
            IFS=',' read -r -a _split <<< "$2"
            REQUESTED_PHASES+=("${_split[@]}")
            shift 2
            ;;
        --phase=*)
            IFS=',' read -r -a _split <<< "${1#*=}"
            REQUESTED_PHASES+=("${_split[@]}")
            shift
            ;;
        --no-preflight)
            SKIP_PREFLIGHT=1
            shift
            ;;
        --continue-on-fail)
            CONTINUE_ON_FAIL=1
            shift
            ;;
        --)
            shift
            REQUESTED_PHASES+=("$@")
            break
            ;;
        -*)
            err "unknown flag: $1"
            usage >&2
            exit 2
            ;;
        *)
            REQUESTED_PHASES+=("$1")
            shift
            ;;
    esac
done

# Default when nothing selected: run everything.
if [[ ${#REQUESTED_PHASES[@]} -eq 0 ]]; then
    REQUESTED_PHASES=("all")
fi

# Canonical phase list (order preserved).
ALL_CANONICAL=(m18-a m18-b m18-c m18-d m19-a m19-b m19-c m19-d m21-a m21-b)

# Normalize a single selector into one or more canonical phase IDs.
# Writes canonical IDs (one per line) to stdout and returns 0, or writes
# an error to stderr and returns non-zero. Never exits the shell — the
# caller decides how to handle a bad selector (this matters because the
# invocation happens inside a process-substitution subshell).
normalize_one() {
    local sel="$1"
    case "$sel" in
        all)               printf '%s\n' "${ALL_CANONICAL[@]}" ;;
        m18)               printf 'm18-a\nm18-b\nm18-c\nm18-d\n' ;;
        m19)               printf 'm19-a\nm19-b\nm19-c\nm19-d\n' ;;
        m21)               printf 'm21-a\nm21-b\n' ;;
        m18-a|m18-high-rate)         printf 'm18-a\n' ;;
        m18-b|m18-backoff)           printf 'm18-b\n' ;;
        m18-c|m18-replay)            printf 'm18-c\n' ;;
        m18-d|m18-put-ack)           printf 'm18-d\n' ;;
        m19-a|m19-adaptive)          printf 'm19-a\n' ;;
        m19-b|m19-strict)            printf 'm19-b\n' ;;
        m19-c|m19-put-ack-backoff)   printf 'm19-c\n' ;;
        m19-d|m19-replay-queryable)  printf 'm19-d\n' ;;
        m21-a|m21-perkey-ttl)        printf 'm21-a\n' ;;
        m21-b|m21-observability)     printf 'm21-b\n' ;;
        m20|m20-*)
            err "M20 phases are not a target of this harness."
            err "M20-wrapper's deliverables were never merged to main;"
            err "M21-wrapper-polish is the intended successor."
            err "See docs/milestone-22-harness-fold.md."
            return 2
            ;;
        *)
            err "unknown phase selector: $sel"
            err "valid: all | m18 | m19 | m21 | m18-a..d | m19-a..d | m21-a..b (see --help)"
            return 2
            ;;
    esac
}

EXPLICIT_M18_D=0  # was m18-d requested explicitly (bypasses env gate)?
for sel in "${REQUESTED_PHASES[@]}"; do
    case "$sel" in
        m18-d|m18-put-ack) EXPLICIT_M18_D=1 ;;
    esac
done

# Build the canonical, de-duplicated, order-preserved list.
declare -a PHASES=()
declare -A SEEN=()
for sel in "${REQUESTED_PHASES[@]}"; do
    # Materialize the expansion first so a bad selector aborts with the
    # right exit code — reading from a failing process-substitution
    # subshell would let the outer loop swallow the failure.
    _expanded="$(normalize_one "$sel")" || exit $?
    while IFS= read -r canon; do
        [[ -n "$canon" ]] || continue
        # Honour the legacy env toggles when the user just said "m18" /
        # "m19" / "m21" / "all" — an explicit sub-phase always wins.
        case "$sel" in
            m18|m19|m21|all)
                case "$canon" in
                    m18-a) [[ "$M18_RUN_HIGH_RATE" == "1" ]] || continue ;;
                    m18-b) [[ "$M18_RUN_BACKOFF"   == "1" ]] || continue ;;
                    m18-c) [[ "$M18_RUN_REPLAY"    == "1" ]] || continue ;;
                    m18-d) [[ "$M18_INCLUDE_PUT_ACK" == "1" ]] || continue ;;
                    m19-a) [[ "$M19_RUN_ADAPTIVE"           == "1" ]] || continue ;;
                    m19-b) [[ "$M19_RUN_STRICT"             == "1" ]] || continue ;;
                    m19-c) [[ "$M19_RUN_PUT_ACK_BACKOFF"    == "1" ]] || continue ;;
                    m19-d) [[ "$M19_RUN_REPLAY_QUERYABLE"   == "1" ]] || continue ;;
                    m21-a) [[ "$M21_RUN_PERKEY_TTL"         == "1" ]] || continue ;;
                    m21-b) [[ "$M21_RUN_OBSERVABILITY"      == "1" ]] || continue ;;
                esac
                ;;
        esac
        if [[ -z "${SEEN[$canon]:-}" ]]; then
            PHASES+=("$canon")
            SEEN[$canon]=1
        fi
    done <<< "$_expanded"
done

if [[ ${#PHASES[@]} -eq 0 ]]; then
    err "no phases selected after env-toggle filtering"
    exit 2
fi

# Which phases need a live zenohd?
NEED_ZENOHD=0
for p in "${PHASES[@]}"; do
    case "$p" in
        m18-a|m18-b|m18-c|m18-d|m19-a|m19-b|m19-c|m19-d|m21-b) NEED_ZENOHD=1 ;;
    esac
done

log "repo root:         $REPO_ROOT"
log "package dir:       $PKG_DIR"
log "zenoh ws url:      $ZENOH_WS_URL"
log "log dir:           $LOG_DIR"
log "phases:            ${PHASES[*]}"
log "needs zenohd:      $NEED_ZENOHD"
log "continue-on-fail:  $CONTINUE_ON_FAIL"
log "skip-preflight:    $SKIP_PREFLIGHT"

# ---- shared helpers ----

check_tools() {
    log "preflight: tool check"
    for tool in cargo node npm; do
        command -v "$tool" >/dev/null 2>&1 || { err "missing tool: $tool"; exit 2; }
        log "  ok: $tool"
    done
    local node_ver node_major
    node_ver="$(node --version | sed 's/^v//')"
    node_major="${node_ver%%.*}"
    log "  ok: node v${node_ver}"
    if [[ "$node_major" -lt 22 ]]; then
        err "Node >= 22 required (have $node_ver)"
        exit 2
    fi
}

check_patch_canary() {
    log "preflight: patch canary"
    if ! grep -q "wasm_default_handover" upstream/zenoh/commons/zenoh-runtime/src/lib.rs 2>/dev/null; then
        err "patch 0022 not applied (wasm_default_handover canary missing)"
        err "apply with: for p in patches/00*.patch; do git -C upstream/zenoh apply \"\$p\"; done"
        exit 3
    fi
    log "  ok: patch 0022 canary present"
}

ensure_npm_build() {
    log "preflight: npm package build"
    (cd "$PKG_DIR" && npm install --no-audit --no-fund >/dev/null 2>&1 && npm run build) 2>&1 | tail -3
    # Union of required artifacts across every possible phase in this
    # harness. Anything missing is an error — the fold intentionally
    # over-verifies rather than per-phase-verifies to keep the check in
    # one place.
    local f
    for f in \
        dist/index.js dist/session.js dist/subscription.js dist/replay-queryable.js \
        examples/m17bc-batch-pub.mjs examples/m17bc-batch-sub.mjs \
        examples/backoff-example.mjs \
        examples/replay-on-reconnect-pub.mjs examples/replay-on-reconnect-sub.mjs \
        examples/put-with-ack-pub.mjs examples/put-with-ack-sub.mjs \
        examples/adaptive-tuning-example.mjs \
        examples/strict-consumer-example.mjs \
        examples/put-with-ack-backoff-pub.mjs examples/put-with-ack-backoff-sub.mjs \
        examples/replay-queryable-pub.mjs examples/replay-queryable-sub.mjs \
        examples/perkey-ttl-example.mjs \
        examples/observability-example.mjs \
    ; do
        if [[ ! -f "$PKG_DIR/$f" ]]; then
            err "missing artifact: $PKG_DIR/$f"
            exit 1
        fi
    done
    log "  ok: package built + all phase example scripts present"
}

ZENOHD_PID=""
ensure_zenohd() {
    local zenohd_bin="upstream/zenoh/target/release/zenohd"
    if [[ ! -x "$zenohd_bin" ]]; then
        log "preflight: build zenohd (release)"
        cargo build --release --package zenohd \
            --manifest-path upstream/zenoh/Cargo.toml >&2
    else
        log "preflight: zenohd already built"
    fi
    ZENOHD_LOG="$LOG_DIR/zenohd.log"
    log "preflight: start zenohd (listen ws/127.0.0.1:${ZENOH_WS_PORT})"
    RUST_LOG="$RUST_LOG" "$zenohd_bin" \
        --no-multicast-scouting \
        -l "ws/127.0.0.1:${ZENOH_WS_PORT}" \
        > "$ZENOHD_LOG" 2>&1 &
    ZENOHD_PID=$!
    log "  zenohd pid=$ZENOHD_PID log=$ZENOHD_LOG"

    local i
    for i in $(seq 1 100); do
        if grep -q "Zenoh can be reached at" "$ZENOHD_LOG" 2>/dev/null; then break; fi
        sleep 0.1
    done
    if ! grep -q "Zenoh can be reached at" "$ZENOHD_LOG"; then
        err "zenohd did not report readiness within 10s"
        tail -30 "$ZENOHD_LOG" || true
        exit 4
    fi
    log "  zenohd ready"
}

cleanup() {
    local rc=$?
    if [[ -n "$ZENOHD_PID" ]] && kill -0 "$ZENOHD_PID" 2>/dev/null; then
        log "stopping zenohd pid=$ZENOHD_PID"
        kill "$ZENOHD_PID" 2>/dev/null || true
        wait "$ZENOHD_PID" 2>/dev/null || true
    fi
    log "logs preserved: $LOG_DIR"
    exit "$rc"
}
trap cleanup EXIT INT TERM

# Millisecond epoch helper — uses bash 5's EPOCHREALTIME when available
# (accurate + no fork), falls back to `date +%s000` (second precision).
epoch_ms() {
    if [[ -n "${EPOCHREALTIME:-}" ]]; then
        # EPOCHREALTIME is "sec.usec" — turn into integer ms.
        local er="$EPOCHREALTIME"
        local sec="${er%.*}"
        local frac="${er#*.}"
        frac="${frac:0:3}"     # milliseconds are the first 3 digits
        while [[ "${frac:0:1}" == "0" && ${#frac} -gt 1 ]]; do frac="${frac:1}"; done
        printf '%s\n' "$(( sec * 1000 + frac ))"
    else
        printf '%s\n' "$(( $(date +%s) * 1000 ))"
    fi
}

# run_phase <phase-id> <label> <runner> — runs the corresponding phase
# function and records pass/fail into PHASE_RESULTS + PHASE_ELAPSED_MS.
# Returns the phase's rc so callers can short-circuit unless
# --continue-on-fail.
declare -a PHASE_RESULTS=()
declare -a PHASE_ELAPSED_MS=()
run_phase() {
    local id="$1"
    local label="$2"
    local runner="$3"
    echo
    log "=== phase $id ($label) ==="
    local t0 t1 rc
    t0=$(epoch_ms)
    set +e
    "$runner"
    rc=$?
    set -e
    t1=$(epoch_ms)
    local elapsed=$(( t1 - t0 ))
    PHASE_ELAPSED_MS+=("$elapsed")
    if [[ $rc -eq 0 ]]; then
        PHASE_RESULTS+=("$id PASS")
        log "phase $id OK (${elapsed}ms)"
    else
        PHASE_RESULTS+=("$id FAIL")
        err "phase $id FAILED rc=$rc (${elapsed}ms)"
    fi
    return $rc
}

# ---- phase runners ----
# Each returns 0 on success, non-zero on failure. Logs live under
# $LOG_DIR/<phase-id>-*.log so the summary can point at them.

run_m18_a() {
    log "RATE=$M18_HIGH_RATE_HZ DURATION=${M18_HIGH_DURATION_MS}ms TARGET=$M18_HIGH_TARGET"
    local sub_log="$LOG_DIR/m18-a-high-rate-sub.log"
    local pub_log="$LOG_DIR/m18-a-high-rate-pub.log"

    M17BC_RATE_HZ=$M18_HIGH_RATE_HZ \
    M17BC_DURATION_MS=$M18_HIGH_DURATION_MS \
    M17BC_TARGET=$M18_HIGH_TARGET \
    M17BC_MIN_RATE=$M18_HIGH_MIN_RATE \
    M17BC_MIN_MAX_BATCH=$M18_HIGH_MIN_MAX_BATCH \
    M17BC_SUB_HARD_LIMIT_MS=20000 \
    M17BC_SUB_TIMEOUT_MS=6000 \
        node "$PKG_DIR/examples/m17bc-batch-sub.mjs" > "$sub_log" 2>&1 &
    local sub_pid=$!

    sleep 1.5

    M17BC_RATE_HZ=$M18_HIGH_RATE_HZ \
    M17BC_DURATION_MS=$M18_HIGH_DURATION_MS \
        node "$PKG_DIR/examples/m17bc-batch-pub.mjs" > "$pub_log" 2>&1 &
    local pub_pid=$!

    set +e
    wait "$pub_pid"; local pub_rc=$?
    wait "$sub_pid"; local sub_rc=$?
    set -e

    log "  --- high-rate sub log ---"; tail -20 "$sub_log"
    log "  --- high-rate pub log ---"; tail -10 "$pub_log"
    if [[ $sub_rc -ne 0 ]] || ! grep -q "^m17bc-batch-sub OK:" "$sub_log"; then
        err "phase m18-a sub rc=$sub_rc (see $sub_log)"
        return 1
    fi
    if [[ $pub_rc -ne 0 ]] || ! grep -q "^m17bc-batch-pub OK:" "$pub_log"; then
        err "phase m18-a pub rc=$pub_rc (see $pub_log)"
        return 1
    fi
    return 0
}

run_m18_b() {
    local log_file="$LOG_DIR/m18-b-backoff.log"
    set +e
    node "$PKG_DIR/examples/backoff-example.mjs" > "$log_file" 2>&1
    local rc=$?
    set -e
    log "  --- backoff log ---"; tail -30 "$log_file"
    if [[ $rc -ne 0 ]] || ! grep -q "^backoff-example OK:" "$log_file"; then
        err "phase m18-b rc=$rc (see $log_file)"
        return 1
    fi
    return 0
}

run_m18_c() {
    local pub_log="$LOG_DIR/m18-c-replay-pub.log"
    local sub_log="$LOG_DIR/m18-c-replay-sub.log"

    node "$PKG_DIR/examples/replay-on-reconnect-pub.mjs" > "$pub_log" 2>&1 &
    local pub_pid=$!
    sleep 1.5

    node "$PKG_DIR/examples/replay-on-reconnect-sub.mjs" > "$sub_log" 2>&1 &
    local sub_pid=$!

    set +e
    wait "$sub_pid"; local sub_rc=$?
    wait "$pub_pid"; local pub_rc=$?
    set -e
    log "  --- replay pub log ---"; tail -20 "$pub_log"
    log "  --- replay sub log ---"; tail -30 "$sub_log"
    if [[ $sub_rc -ne 0 ]] || ! grep -q "^replay-on-reconnect-sub OK:" "$sub_log"; then
        err "phase m18-c sub rc=$sub_rc"
        return 1
    fi
    if [[ $pub_rc -ne 0 ]] || ! grep -q "^replay-on-reconnect-pub OK:" "$pub_log"; then
        err "phase m18-c pub rc=$pub_rc"
        return 1
    fi
    return 0
}

run_m18_d() {
    local pub_log="$LOG_DIR/m18-d-put-ack-pub.log"
    local sub_log="$LOG_DIR/m18-d-put-ack-sub.log"

    node "$PKG_DIR/examples/put-with-ack-sub.mjs" > "$sub_log" 2>&1 &
    local sub_pid=$!
    sleep 1.5

    node "$PKG_DIR/examples/put-with-ack-pub.mjs" > "$pub_log" 2>&1 &
    local pub_pid=$!

    set +e
    wait "$pub_pid"; local pub_rc=$?
    wait "$sub_pid"; local sub_rc=$?
    set -e
    log "  --- put-with-ack pub log ---"; tail -20 "$pub_log"
    log "  --- put-with-ack sub log ---"; tail -20 "$sub_log"
    if [[ $pub_rc -ne 0 ]] || ! grep -q "^put-with-ack-pub OK:" "$pub_log"; then
        err "phase m18-d pub rc=$pub_rc"
        return 1
    fi
    if [[ $sub_rc -ne 0 ]] || ! grep -q "^put-with-ack-sub OK:" "$sub_log"; then
        err "phase m18-d sub rc=$sub_rc"
        return 1
    fi
    return 0
}

run_m19_a() {
    local log_file="$LOG_DIR/m19-a-adaptive.log"
    set +e
    node "$PKG_DIR/examples/adaptive-tuning-example.mjs" > "$log_file" 2>&1
    local rc=$?
    set -e
    log "  --- adaptive-tuning log ---"; tail -30 "$log_file"
    if [[ $rc -ne 0 ]] || ! grep -q "^adaptive-tuning-example OK:" "$log_file"; then
        err "phase m19-a rc=$rc (see $log_file)"
        return 1
    fi
    return 0
}

run_m19_b() {
    local log_file="$LOG_DIR/m19-b-strict.log"
    set +e
    node "$PKG_DIR/examples/strict-consumer-example.mjs" > "$log_file" 2>&1
    local rc=$?
    set -e
    log "  --- strict-consumer log ---"; tail -30 "$log_file"
    if [[ $rc -ne 0 ]] || ! grep -q "^strict-consumer-example OK:" "$log_file"; then
        err "phase m19-b rc=$rc (see $log_file)"
        return 1
    fi
    return 0
}

run_m19_c() {
    local pub_log="$LOG_DIR/m19-c-put-ack-backoff-pub.log"
    local sub_log="$LOG_DIR/m19-c-put-ack-backoff-sub.log"

    node "$PKG_DIR/examples/put-with-ack-backoff-sub.mjs" > "$sub_log" 2>&1 &
    local sub_pid=$!
    sleep 1.5

    node "$PKG_DIR/examples/put-with-ack-backoff-pub.mjs" > "$pub_log" 2>&1 &
    local pub_pid=$!

    set +e
    wait "$pub_pid"; local pub_rc=$?
    wait "$sub_pid"; local sub_rc=$?
    set -e
    log "  --- put-with-ack-backoff pub log ---"; tail -30 "$pub_log"
    log "  --- put-with-ack-backoff sub log ---"; tail -20 "$sub_log"
    if [[ $pub_rc -ne 0 ]] || ! grep -q "^putWithAckBackoff-pub OK:" "$pub_log"; then
        err "phase m19-c pub rc=$pub_rc"
        return 1
    fi
    if [[ $sub_rc -ne 0 ]] || ! grep -q "^putWithAckBackoff-sub OK:" "$sub_log"; then
        err "phase m19-c sub rc=$sub_rc"
        return 1
    fi
    return 0
}

run_m19_d() {
    local pub_log="$LOG_DIR/m19-d-replay-queryable-pub.log"
    local sub_log="$LOG_DIR/m19-d-replay-queryable-sub.log"

    node "$PKG_DIR/examples/replay-queryable-pub.mjs" > "$pub_log" 2>&1 &
    local pub_pid=$!
    sleep 1.5

    node "$PKG_DIR/examples/replay-queryable-sub.mjs" > "$sub_log" 2>&1 &
    local sub_pid=$!

    set +e
    wait "$sub_pid"; local sub_rc=$?
    wait "$pub_pid"; local pub_rc=$?
    set -e
    log "  --- replay-queryable pub log ---"; tail -30 "$pub_log"
    log "  --- replay-queryable sub log ---"; tail -30 "$sub_log"
    if [[ $sub_rc -ne 0 ]] || ! grep -q "^replay-queryable-sub OK:" "$sub_log"; then
        err "phase m19-d sub rc=$sub_rc"
        return 1
    fi
    if [[ $pub_rc -ne 0 ]] || ! grep -q "^replay-queryable-pub OK:" "$pub_log"; then
        err "phase m19-d pub rc=$pub_rc"
        return 1
    fi
    return 0
}

run_m21_a() {
    local log_file="$LOG_DIR/m21-a-perkey-ttl.log"
    set +e
    node "$PKG_DIR/examples/perkey-ttl-example.mjs" > "$log_file" 2>&1
    local rc=$?
    set -e
    log "  --- perkey-ttl log ---"; tail -20 "$log_file"
    if [[ $rc -ne 0 ]] || ! grep -q "perkey-ttl-example OK:" "$log_file"; then
        err "phase m21-a rc=$rc (see $log_file)"
        return 1
    fi
    return 0
}

run_m21_b() {
    local log_file="$LOG_DIR/m21-b-observability.log"
    set +e
    node "$PKG_DIR/examples/observability-example.mjs" > "$log_file" 2>&1
    local rc=$?
    set -e
    log "  --- observability log ---"; tail -30 "$log_file"
    if [[ $rc -ne 0 ]] || ! grep -q "observability-example OK:" "$log_file"; then
        err "phase m21-b rc=$rc (see $log_file)"
        return 1
    fi
    return 0
}

# ---- preflight ----
if [[ "$SKIP_PREFLIGHT" != "1" ]]; then
    check_tools
    check_patch_canary
    ensure_npm_build
    if [[ "$NEED_ZENOHD" == "1" ]]; then
        ensure_zenohd
    else
        log "no live phase selected — skipping zenohd bootstrap"
    fi
else
    log "preflight skipped (--no-preflight)"
    if [[ "$NEED_ZENOHD" == "1" ]]; then
        log "  note: caller is responsible for zenohd on ws/${ZENOH_WS_PORT}"
    fi
fi

# ---- dispatch ----
TOTAL_T0=$(epoch_ms)
FIRST_FAIL=""
for p in "${PHASES[@]}"; do
    # Respect the explicit-selection-bypasses-env-gate rule: if the user
    # said `m18-d` outright, run it even when M18_INCLUDE_PUT_ACK=0.
    if [[ "$p" == "m18-d" && "$M18_INCLUDE_PUT_ACK" != "1" && "$EXPLICIT_M18_D" != "1" ]]; then
        log "skipping m18-d (M18_INCLUDE_PUT_ACK=0 and not explicitly selected)"
        continue
    fi

    case "$p" in
        m18-a) label="high-rate throughput regression"    ; runner=run_m18_a ;;
        m18-b) label="putBackoff sanity"                  ; runner=run_m18_b ;;
        m18-c) label="replay-on-reconnect (two-process)"  ; runner=run_m18_c ;;
        m18-d) label="put-with-ack (two-process)"         ; runner=run_m18_d ;;
        m19-a) label="adaptiveBackoffMaxMs tuning"        ; runner=run_m19_a ;;
        m19-b) label="strictConcurrency modes"            ; runner=run_m19_b ;;
        m19-c) label="putWithAckBackoff (two-process)"    ; runner=run_m19_c ;;
        m19-d) label="BoundedReplayQueryable (two-process)"; runner=run_m19_d ;;
        m21-a) label="PerKey + TTL replay storage"        ; runner=run_m21_a ;;
        m21-b) label="observability surface"              ; runner=run_m21_b ;;
        *)     err "internal error: unknown canonical phase $p"; exit 2 ;;
    esac

    if ! run_phase "$p" "$label" "$runner"; then
        [[ -z "$FIRST_FAIL" ]] && FIRST_FAIL="$p"
        if [[ "$CONTINUE_ON_FAIL" != "1" ]]; then
            break
        fi
    fi
done
TOTAL_T1=$(epoch_ms)
TOTAL_MS=$(( TOTAL_T1 - TOTAL_T0 ))

echo
log "=== summary ==="
i=0
for entry in "${PHASE_RESULTS[@]}"; do
    log "  ${entry}  (${PHASE_ELAPSED_MS[$i]}ms)"
    i=$((i + 1))
done
log "total elapsed: ${TOTAL_MS}ms"
log "log dir:       $LOG_DIR"

if [[ -n "$FIRST_FAIL" ]]; then
    err "one or more phases failed (first: $FIRST_FAIL)"
    exit 1
fi

echo
echo "wrapper-polish e2e OK"
