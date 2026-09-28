#!/usr/bin/env bash
#
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# Milestone 23-lru — LRU-bounded per-subscriber drop map e2e.
#
# Runs the M23 cap-exhaustion probe against a live zenohd. The probe
# is best-effort: naturally triggering drops on the loopback test
# setup is unreliable — a healthy laptop's WebSocket link consumes
# faster than the pub burst can fill it. What we ALWAYS verify:
#
#   1. lru-cap-probe.mjs prints `lru-cap-probe OK:` (i.e., the cap
#      assertion held: `dropsBySubscriber.size <= 256`).
#   2. The upstream Rust unit tests in
#      `zenoh/src/net/routing/dispatcher/face.rs`'s `#[cfg(test)]
#      mod tests` cover the LRU semantics themselves (5 tests:
#      below-cap, at-cap, overflow-evicts-LRU, 300-insertions,
#      reset-clears-everything). These are the AUTHORITATIVE
#      verification of the LRU behaviour.
#
# Exit codes:
#   0 — cap probe OK + Rust unit tests pass
#   1 — a phase failed
#   2 — preflight failure
#   3 — patch state incorrect
#   4 — zenohd not ready in time

set -Eeuo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

: "${ZENOH_WS_PORT:=7461}"
: "${LOG_DIR:=$(mktemp -d -t m23-lru-e2e-XXXXXX)}"
: "${RUST_LOG:=info,zenoh_transport=warn}"

# Phase toggles.
: "${M23_RUN_UNIT:=1}"
: "${M23_RUN_PROBE:=1}"

ZENOH_WS_URL="ws://127.0.0.1:${ZENOH_WS_PORT}/"
export ZENOH_WS_URL

PKG_DIR="crates/zenoh-wasm-npm-package"

echo "[m23-e2e] repo root:          $REPO_ROOT"
echo "[m23-e2e] package dir:        $PKG_DIR"
echo "[m23-e2e] zenoh ws url:       $ZENOH_WS_URL"
echo "[m23-e2e] log dir:            $LOG_DIR"
echo "[m23-e2e] phases: unit=$M23_RUN_UNIT probe=$M23_RUN_PROBE"

# ---- (1) preflight ----
echo "[m23-e2e] step 1: preflight"
for tool in cargo node npm; do
    command -v "$tool" >/dev/null 2>&1 || { echo "  MISSING: $tool" >&2; exit 2; }
    echo "  ok: $tool"
done
NODE_VER="$(node --version | sed 's/^v//')"
NODE_MAJOR="${NODE_VER%%.*}"
echo "  ok: node v${NODE_VER}"
if [[ "$NODE_MAJOR" -lt 22 ]]; then
    echo "  Node >= 22 required" >&2
    exit 2
fi

# ---- (2) patch canary ----
if [[ "${M23_SKIP_PATCH_CANARY:-0}" == "1" ]]; then
    echo "  patch canary skipped (M23_SKIP_PATCH_CANARY=1)"
elif [[ -f upstream/zenoh/zenoh/src/net/routing/dispatcher/face.rs ]]; then
    if ! grep -q "BoundedDropsBySubscriber" upstream/zenoh/zenoh/src/net/routing/dispatcher/face.rs; then
        echo "  patch 0031 not applied (BoundedDropsBySubscriber canary missing)" >&2
        exit 3
    fi
    echo "  ok: patch 0031 canary present"
else
    echo "  patch canary skipped (upstream/zenoh not initialized; assuming M23_ZENOHD_BIN carries the patch stack)"
fi

# ---- Phase A: Rust unit tests (authoritative LRU verification) ----
if [[ "$M23_RUN_UNIT" == "1" ]]; then
    echo
    echo "[m23-e2e] phase A: cargo test — LRU unit tests (authoritative)"
    U_LOG="$LOG_DIR/rust-unit-tests.log"
    set +e
    (cd upstream/zenoh && cargo test -p zenoh --lib routing::dispatcher::face::tests 2>&1) > "$U_LOG"
    U_RC=$?
    set -e
    echo "[m23-e2e]   --- unit test tail ---"
    tail -25 "$U_LOG"
    if [[ $U_RC -ne 0 ]]; then
        echo "FAIL: phase A rc=$U_RC (see $U_LOG)"
        exit 1
    fi
    # M23-lru shipped with 5 tests; patch 0033 (M24-shard-lru)
    # added 6 more (m24_uniform_zids_balance_across_shards,
    # m24_skewed_zids_cap_per_shard, m24_configurable_cap_widens,
    # m24_configurable_cap_shrinks, m24_shard_idx_stable_low_nibble,
    # m24_with_cap_zero_clamps) for 11 total; patch 0035
    # (M25-shard-cap-config) added 3 more (m25_builder_cap_none_*,
    # m25_builder_cap_some_widens, m25_builder_cap_some_shrinks)
    # for 14 total; patch 0040 (M27-live-config) added 5 more
    # (m27_resize_cap_shrink_evicts_lru_and_preserves_recent,
    # m27_resize_cap_grow_updates_cap_no_eviction,
    # m27_resize_cap_noop_same_cap,
    # m27_resize_cap_zero_clamps_to_one_per_shard,
    # m27_resize_cap_multi_shard_shrink) for 19 total. Accept any
    # of these counts so this script is portable across the
    # M23-only, M23+M24, M23+M24+M25, and M23+M24+M25+M27 patch
    # stacks.
    if ! grep -qE "test result: ok\. (5|11|14|19) passed" "$U_LOG"; then
        echo "FAIL: phase A — expected 5 (M23), 11 (M23+M24), 14 (M23+M24+M25), or 19 (M23+M24+M25+M27) passing LRU unit tests"
        exit 1
    fi
    LRU_TEST_COUNT=$(grep -oE "test result: ok\. [0-9]+ passed" "$U_LOG" \
        | grep -oE "[0-9]+" | head -1)
    echo "[m23-e2e]   phase A OK — $LRU_TEST_COUNT LRU unit tests passed"
fi

# ---- (3) build package ----
if [[ "$M23_RUN_PROBE" == "1" ]]; then
    echo "[m23-e2e] step 3: build the npm package"
    (cd "$PKG_DIR" && npm install --no-audit --no-fund >/dev/null 2>&1 && npm run build) 2>&1 | tail -3

    for f in dist/index.js dist/session.js examples/lru-cap-probe.mjs; do
        if [[ ! -f "$PKG_DIR/$f" ]]; then
            echo "  MISSING: $PKG_DIR/$f" >&2
            exit 1
        fi
    done
    echo "  ok: package built + M23 probe present"

    # ---- (4) zenohd ----
    ZENOHD_BIN="${M23_ZENOHD_BIN:-upstream/zenoh/target/release/zenohd}"
    if [[ ! -x "$ZENOHD_BIN" ]]; then
        echo "[m23-e2e] step 4: build zenohd (release)"
        cargo build --release --package zenohd \
            --manifest-path upstream/zenoh/Cargo.toml >&2
    else
        echo "[m23-e2e] step 4: zenohd already built ($ZENOHD_BIN)"
    fi
    ZENOHD_LOG="$LOG_DIR/zenohd.log"
    echo "[m23-e2e] step 5: start zenohd (listen ws/127.0.0.1:${ZENOH_WS_PORT})"
    RUST_LOG="$RUST_LOG" "$ZENOHD_BIN" \
        --no-multicast-scouting \
        -l "ws/127.0.0.1:${ZENOH_WS_PORT}" \
        > "$ZENOHD_LOG" 2>&1 &
    ZENOHD_PID=$!
    echo "[m23-e2e]   zenohd pid=$ZENOHD_PID log=$ZENOHD_LOG"

    cleanup() {
        local rc=$?
        if [[ -n "${ZENOHD_PID:-}" ]] && kill -0 "$ZENOHD_PID" 2>/dev/null; then
            echo "[m23-e2e] stopping zenohd pid=$ZENOHD_PID"
            kill "$ZENOHD_PID" 2>/dev/null || true
            wait "$ZENOHD_PID" 2>/dev/null || true
        fi
        echo "[m23-e2e] logs preserved: $LOG_DIR"
        exit "$rc"
    }
    trap cleanup EXIT INT TERM

    for _ in $(seq 1 100); do
        if grep -q "Zenoh can be reached at" "$ZENOHD_LOG" 2>/dev/null; then break; fi
        sleep 0.1
    done
    if ! grep -q "Zenoh can be reached at" "$ZENOHD_LOG"; then
        echo "[m23-e2e] zenohd did not report readiness within 10s"
        tail -30 "$ZENOHD_LOG" || true
        exit 4
    fi
    echo "[m23-e2e]   zenohd ready"

    # ---- Phase B: cap probe ----
    echo
    echo "[m23-e2e] phase B: LRU cap-exhaustion probe"
    B_LOG="$LOG_DIR/lru-cap-probe.log"
    set +e
    node "$PKG_DIR/examples/lru-cap-probe.mjs" > "$B_LOG" 2>&1
    B_RC=$?
    set -e
    echo "[m23-e2e]   --- probe log tail ---"
    tail -25 "$B_LOG"
    if [[ $B_RC -ne 0 ]] || ! grep -q "lru-cap-probe OK:" "$B_LOG"; then
        echo "FAIL: phase B rc=$B_RC (see $B_LOG)"
        exit 1
    fi
    echo "[m23-e2e]   phase B OK"
fi

echo
echo "m23-lru e2e OK"
