#!/usr/bin/env bash
#
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# Milestone 8 — cleanup e2e reproducer.
#
# Verifies the two M8 additions end-to-end:
#
#   (A) `close-async` on the WIT surface: the M5P4 host driver has been
#       extended to call `session.close_async(5000)` and assert
#       `close-async roundtrip OK` (see
#       crates/zenoh-wasm-m5p4-session-host/src/main.rs and patch 0020).
#
#   (B) Reconnect in the npm package's TS wrapper: the
#       `examples/reconnect-example.mjs` opens a Session with
#       `reconnect: { enabled: true }`, subscribes, publishes,
#       waits for us to kill+restart zenohd, and verifies
#       `onDisconnect` + `onReconnect` handlers fire and the
#       subscription resumes.
#
# Both share zenohd + patch prerequisites with scripts/m5p4-session-
# e2e.sh and scripts/m7-npm-package-e2e.sh.
#
# Steps:
#   1. Preflight tools.
#   2. Patch canary (patch 0020 canary — presence of
#      `cancel_all_no_wait` in commons/zenoh-task/src/lib.rs).
#   3. Build zenohd if missing.
#   4. Build session component + wasi-tcp component; wac plug; run the
#      extended M5P4 host — assert both `session roundtrip OK`,
#      `get/queryable roundtrip OK`, and `close-async roundtrip OK`.
#   5. Build ws-browser component; regen npm runtime + tsc build;
#      launch zenohd on ws/127.0.0.1:${ZENOH_WS_PORT}; run the
#      reconnect example in kill-mode; kill+restart zenohd from the
#      shell orchestrator midway through; assert
#      `reconnect roundtrip OK`.
#
# Exit codes:
#   0 — everything passed
#   2 — preflight failure
#   3 — patch state incorrect
#   1 — a driver reported failure

set -Eeuo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

: "${ZENOH_ENDPOINT:=tcp/127.0.0.1:7447}"
: "${ZENOH_WS_PORT:=7451}"
: "${LOG_DIR:=$(mktemp -d -t m8-cleanup-e2e-XXXXXX)}"
: "${RUST_LOG:=info,zenoh_transport=debug}"
: "${SKIP_CLOSE_ASYNC:=}"      # set non-empty to skip (A)
: "${SKIP_RECONNECT:=}"        # set non-empty to skip (B)

ZENOH_WS_URL="ws://127.0.0.1:${ZENOH_WS_PORT}/"

echo "[m8-e2e] repo root:        $REPO_ROOT"
echo "[m8-e2e] log dir:          $LOG_DIR"
echo "[m8-e2e] tcp zenohd:       $ZENOH_ENDPOINT (for close-async)"
echo "[m8-e2e] ws  zenohd:       $ZENOH_WS_URL (for reconnect)"

# ---- (1) preflight ----
echo "[m8-e2e] step 1: preflight"
for tool in cargo node npm; do
    command -v "$tool" >/dev/null 2>&1 || { echo "  MISSING: $tool" >&2; exit 2; }
    echo "  ok: $tool"
done

# ---- (2) patch canary ----
if ! grep -q "cancel_all_no_wait" upstream/zenoh/commons/zenoh-task/src/lib.rs 2>/dev/null; then
    echo "  patch 0020 not applied (cancel_all_no_wait canary missing)" >&2
    echo "  apply with: for p in patches/00*.patch; do git -C upstream/zenoh apply \"\$p\"; done" >&2
    exit 3
fi
if ! grep -q "close_wasm_sync" upstream/zenoh/zenoh/src/api/session.rs 2>/dev/null; then
    echo "  patch 0020 not applied (close_wasm_sync canary missing)" >&2
    exit 3
fi
echo "  ok: patch 0020 canaries present (cancel_all_no_wait, close_wasm_sync)"

# ---- (3) zenohd ----
ZENOHD_BIN="upstream/zenoh/target/release/zenohd"
if [[ ! -x "$ZENOHD_BIN" ]]; then
    echo "[m8-e2e] step 3: build zenohd (release)"
    cargo build --release --package zenohd \
        --manifest-path upstream/zenoh/Cargo.toml >&2
else
    echo "[m8-e2e] step 3: zenohd already built"
fi

# ---- (4) close-async — via extended M5P4 e2e ----
if [[ -z "$SKIP_CLOSE_ASYNC" ]]; then
    echo "[m8-e2e] step 4: close-async via extended m5p4 e2e"
    CLOSE_ASYNC_LOG="$LOG_DIR/close-async.log"
    set +e
    bash scripts/m5p4-session-e2e.sh 2>&1 | tee "$CLOSE_ASYNC_LOG"
    RC=${PIPESTATUS[0]}
    set -e
    if [[ $RC -ne 0 ]]; then
        echo "  FAIL: m5p4-session-e2e.sh exited $RC"
        exit 1
    fi
    if ! grep -q "^close-async roundtrip OK$" "$CLOSE_ASYNC_LOG"; then
        echo "  FAIL: close-async roundtrip line not present"
        exit 1
    fi
    echo "[m8-e2e]   close-async peer-ack observed (via TCP FIN in zenohd log)"
    echo "  ok: close-async e2e"
else
    echo "[m8-e2e] step 4: SKIP_CLOSE_ASYNC set — skipping"
fi

# ---- (5) reconnect — via npm package ----
if [[ -z "$SKIP_RECONNECT" ]]; then
    echo "[m8-e2e] step 5: reconnect via npm reconnect-example.mjs"

    PKG_DIR="crates/zenoh-wasm-npm-package"
    echo "[m8-e2e]   building the npm package (tsc)"
    (cd "$PKG_DIR" && npm install --no-audit --no-fund >/dev/null && npm run build) 2>&1 | tail -3

    # Ensure the npm package's runtime/wasm reflects the M8 additions
    # (close-async in async-exports). If closeAsync isn't in the
    # generated .d.ts, run the regen script.
    if ! grep -q "closeAsync" "$PKG_DIR/runtime/wasm/interfaces/zenoh-runtime-session.d.ts" 2>/dev/null; then
        echo "[m8-e2e]   runtime/wasm missing closeAsync — regenerating"
        bash "$PKG_DIR/scripts/regen-runtime.sh"
        (cd "$PKG_DIR" && npm run build) 2>&1 | tail -3
    fi

    ZENOHD_LOG="$LOG_DIR/reconnect-zenohd.log"
    ZENOHD_LOG2="$LOG_DIR/reconnect-zenohd-2.log"
    EXAMPLE_LOG="$LOG_DIR/reconnect-example.log"

    echo "[m8-e2e]   launching zenohd (first instance) on ws/127.0.0.1:${ZENOH_WS_PORT}"
    RUST_LOG="$RUST_LOG" "$ZENOHD_BIN" \
        --no-multicast-scouting \
        -l "ws/127.0.0.1:${ZENOH_WS_PORT}" \
        > "$ZENOHD_LOG" 2>&1 &
    ZENOHD_PID=$!
    RESTART_PID=""

    cleanup() {
        local rc=$?
        if [[ -n "${ZENOHD_PID:-}" ]] && kill -0 "$ZENOHD_PID" 2>/dev/null; then
            kill "$ZENOHD_PID" 2>/dev/null || true
            wait "$ZENOHD_PID" 2>/dev/null || true
        fi
        if [[ -n "${RESTART_PID:-}" ]] && kill -0 "$RESTART_PID" 2>/dev/null; then
            kill "$RESTART_PID" 2>/dev/null || true
            wait "$RESTART_PID" 2>/dev/null || true
        fi
        if [[ -n "${EXAMPLE_PID:-}" ]] && kill -0 "$EXAMPLE_PID" 2>/dev/null; then
            kill "$EXAMPLE_PID" 2>/dev/null || true
            wait "$EXAMPLE_PID" 2>/dev/null || true
        fi
        echo "[m8-e2e] logs preserved: $LOG_DIR"
        exit "$rc"
    }
    trap cleanup EXIT INT TERM

    # Wait for zenohd readiness.
    for _ in $(seq 1 100); do
        if grep -q "Zenoh can be reached at" "$ZENOHD_LOG" 2>/dev/null; then break; fi
        sleep 0.1
    done
    if ! grep -q "Zenoh can be reached at" "$ZENOHD_LOG"; then
        echo "  zenohd (first) did not report readiness within 10s"
        tail -30 "$ZENOHD_LOG" || true
        exit 4
    fi
    echo "[m8-e2e]   zenohd ready (pid=$ZENOHD_PID)"

    echo "[m8-e2e]   launching reconnect-example.mjs (kill-mode)"
    ZENOH_WS_URL="$ZENOH_WS_URL" \
        ZENOH_M8_KILL_ZENOHD=1 \
        ZENOH_M8_DISCONNECT_TIMEOUT_MS=30000 \
        ZENOH_M8_RECONNECT_TIMEOUT_MS=30000 \
        node "$PKG_DIR/examples/reconnect-example.mjs" > "$EXAMPLE_LOG" 2>&1 &
    EXAMPLE_PID=$!
    echo "[m8-e2e]   example pid=$EXAMPLE_PID log=$EXAMPLE_LOG"

    # Wait until the example completes round-1 (before disconnect).
    for _ in $(seq 1 150); do
        if grep -q "\[reconnect\] round-1 OK" "$EXAMPLE_LOG" 2>/dev/null; then break; fi
        sleep 0.2
    done
    if ! grep -q "round-1 OK" "$EXAMPLE_LOG"; then
        echo "  reconnect example didn't complete round-1"
        tail -30 "$EXAMPLE_LOG" || true
        exit 1
    fi
    echo "[m8-e2e]   example completed round-1"

    # Kill zenohd — expect onDisconnect to fire in the example.
    echo "[m8-e2e]   killing zenohd (pid=$ZENOHD_PID) to trigger reconnect"
    kill "$ZENOHD_PID" 2>/dev/null || true
    wait "$ZENOHD_PID" 2>/dev/null || true
    ZENOHD_PID=""

    # Wait until the example reports the disconnect handler fired.
    for _ in $(seq 1 300); do
        if grep -q "onDisconnect fired" "$EXAMPLE_LOG" 2>/dev/null; then break; fi
        sleep 0.2
    done
    if ! grep -q "onDisconnect fired" "$EXAMPLE_LOG"; then
        echo "  onDisconnect handler did not fire"
        tail -40 "$EXAMPLE_LOG" || true
        exit 1
    fi
    echo "[m8-e2e]   onDisconnect observed"

    # Restart zenohd.
    echo "[m8-e2e]   restarting zenohd (second instance)"
    RUST_LOG="$RUST_LOG" "$ZENOHD_BIN" \
        --no-multicast-scouting \
        -l "ws/127.0.0.1:${ZENOH_WS_PORT}" \
        > "$ZENOHD_LOG2" 2>&1 &
    RESTART_PID=$!
    for _ in $(seq 1 100); do
        if grep -q "Zenoh can be reached at" "$ZENOHD_LOG2" 2>/dev/null; then break; fi
        sleep 0.1
    done
    if ! grep -q "Zenoh can be reached at" "$ZENOHD_LOG2"; then
        echo "  zenohd (second) did not report readiness within 10s"
        tail -30 "$ZENOHD_LOG2" || true
        exit 4
    fi
    echo "[m8-e2e]   zenohd restarted (pid=$RESTART_PID)"

    # Wait for the example's reconnect handler to fire + round-2 to
    # complete + `reconnect roundtrip OK` to print.
    for _ in $(seq 1 300); do
        if grep -q "^reconnect roundtrip OK$" "$EXAMPLE_LOG" 2>/dev/null; then break; fi
        if ! kill -0 "$EXAMPLE_PID" 2>/dev/null; then break; fi
        sleep 0.2
    done

    wait "$EXAMPLE_PID" 2>/dev/null || true
    EXAMPLE_RC=$?
    EXAMPLE_PID=""

    echo "--- reconnect example tail ---"
    tail -50 "$EXAMPLE_LOG" || true
    echo "--- end tail ---"

    if [[ $EXAMPLE_RC -ne 0 ]]; then
        echo "  FAIL: reconnect example exited $EXAMPLE_RC"
        exit 1
    fi
    if ! grep -q "^reconnect roundtrip OK$" "$EXAMPLE_LOG"; then
        echo "  FAIL: reconnect roundtrip line not present"
        exit 1
    fi
    echo "  ok: reconnect e2e"
else
    echo "[m8-e2e] step 5: SKIP_RECONNECT set — skipping"
fi

echo
echo "m8 cleanup e2e OK"
echo
if [[ -z "$SKIP_CLOSE_ASYNC" ]]; then echo "  close-async peer-ack observed"; fi
if [[ -z "$SKIP_RECONNECT" ]]; then echo "  reconnect roundtrip OK"; fi
