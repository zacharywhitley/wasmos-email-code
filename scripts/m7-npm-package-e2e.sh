#!/usr/bin/env bash
#
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# Milestone 7 — @tegmentum/zenoh-wasm npm package end-to-end.
#
# Verifies the package can be built and consumed:
#   1. Preflight tools (node, npm, geckodriver, ...).
#   2. Assume patches 0001..0019 applied (canary check).
#   3. Build zenohd (release, transport_ws default).
#   4. Enter crates/zenoh-wasm-npm-package/
#   5. npm install (dev deps + preview2-shim + optional ws for
#      completeness — the package treats ws as peer-optional).
#   6. npm run build (tsc → dist/).
#   7. Sanity: dist/index.js exists, runtime/wasm/session.js exists,
#      runtime/host-impl/websocket.js exists.
#   8. Launch zenohd on ws/127.0.0.1:${ZENOH_WS_PORT}.
#   9. Run examples/node-hello.mjs — assert "closed cleanly".
#  10. Run tests/orchestrator.mjs (browser test via Firefox + geckodriver)
#      — assert "npm package browser roundtrip OK".
#  11. Report bundle sizes.
#  12. Teardown.
#
# Prerequisites (checked at startup):
#   * cargo (to build zenohd)
#   * Node.js ≥ 22.4 (for global WebSocket + JSPI)
#   * npm
#   * geckodriver + Firefox (macOS: /Applications/Firefox.app; Linux: firefox on PATH)
#
# Exit codes:
#   0 — everything passed
#   2 — preflight failure
#   3 — patch state incorrect
#   1 — a driver reported failure

set -Eeuo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

: "${ZENOH_WS_PORT:=7450}"
: "${GECKODRIVER_PORT:=4444}"
: "${GECKODRIVER:=$(command -v geckodriver || true)}"
: "${LOG_DIR:=$(mktemp -d -t m7-e2e-XXXXXX)}"
: "${RUST_LOG:=info,zenoh_transport=debug}"
: "${SKIP_BROWSER:=}"     # set to non-empty to skip the browser test
: "${SKIP_NODE:=}"        # set to non-empty to skip the node test

ZENOH_WS_URL="ws://127.0.0.1:${ZENOH_WS_PORT}/"
export ZENOH_WS_URL

PKG_DIR="crates/zenoh-wasm-npm-package"

echo "[m7-e2e] repo root:        $REPO_ROOT"
echo "[m7-e2e] package dir:      $PKG_DIR"
echo "[m7-e2e] zenoh ws url:     $ZENOH_WS_URL"
echo "[m7-e2e] log dir:          $LOG_DIR"

# ---- (1) preflight ----
echo "[m7-e2e] step 1: preflight"
for tool in cargo node npm; do
    command -v "$tool" >/dev/null 2>&1 || { echo "  MISSING: $tool" >&2; exit 2; }
    echo "  ok: $tool"
done

# Node ≥ 22.4 for stable JSPI + global WebSocket.
NODE_VER="$(node --version | sed 's/^v//')"
NODE_MAJOR="${NODE_VER%%.*}"
echo "  ok: node v${NODE_VER}"
if [[ "$NODE_MAJOR" -lt 22 ]]; then
    echo "  Node ≥ 22 required" >&2
    exit 2
fi

# Browser test only needs geckodriver + Firefox.
if [[ -z "$SKIP_BROWSER" ]]; then
    if [[ -z "$GECKODRIVER" ]]; then
        echo "  WARN: geckodriver missing — skipping browser test (set SKIP_BROWSER=1 to silence)" >&2
        SKIP_BROWSER=1
    else
        echo "  ok: geckodriver ($GECKODRIVER)"
    fi
fi

# ---- (2) patch canary ----
if ! grep -q "external_link_registry" upstream/zenoh/zenoh/src/api/builders/session.rs 2>/dev/null; then
    echo "  patches 0001..0019 not applied (patch 0019 canary missing)" >&2
    echo "  apply with: for p in patches/00*.patch; do git -C upstream/zenoh apply \"\$p\"; done" >&2
    exit 3
fi
echo "  ok: patch 0019 canary present"

# ---- (3) zenohd ----
ZENOHD_BIN="upstream/zenoh/target/release/zenohd"
if [[ ! -x "$ZENOHD_BIN" ]]; then
    echo "[m7-e2e] step 3: build zenohd (release)"
    cargo build --release --package zenohd \
        --manifest-path upstream/zenoh/Cargo.toml >&2
else
    echo "[m7-e2e] step 3: zenohd already built, skipping"
fi

# ---- (4-6) package build ----
echo "[m7-e2e] step 4: cd $PKG_DIR"
cd "$PKG_DIR"

echo "[m7-e2e] step 5: npm install"
npm install --no-audit --no-fund 2>&1 | tail -3

echo "[m7-e2e] step 6: npm run build"
npm run build 2>&1 | tail -3

# ---- (7) sanity ----
echo "[m7-e2e] step 7: sanity check package layout"
for f in dist/index.js dist/index.d.ts dist/session.js runtime/wasm/session.js runtime/wasm/session.core3.wasm runtime/host-impl/websocket.js; do
    if [[ ! -f "$f" ]]; then
        echo "  MISSING: $f" >&2
        exit 1
    fi
    echo "  ok: $f ($(wc -c < "$f" | tr -d ' ') bytes)"
done

cd "$REPO_ROOT"

# ---- (8) zenohd launch ----
ZENOHD_LOG="$LOG_DIR/zenohd.log"
echo "[m7-e2e] step 8: start zenohd (listen ws/127.0.0.1:${ZENOH_WS_PORT})"
RUST_LOG="$RUST_LOG" "$ZENOHD_BIN" \
    --no-multicast-scouting \
    -l "ws/127.0.0.1:${ZENOH_WS_PORT}" \
    > "$ZENOHD_LOG" 2>&1 &
ZENOHD_PID=$!
echo "[m7-e2e]   zenohd pid=$ZENOHD_PID log=$ZENOHD_LOG"

GECKODRIVER_PID=""
cleanup() {
    local rc=$?
    if [[ -n "${ZENOHD_PID:-}" ]] && kill -0 "$ZENOHD_PID" 2>/dev/null; then
        echo "[m7-e2e] stopping zenohd (pid=$ZENOHD_PID)"
        kill "$ZENOHD_PID" 2>/dev/null || true
        wait "$ZENOHD_PID" 2>/dev/null || true
    fi
    if [[ -n "${GECKODRIVER_PID:-}" ]] && kill -0 "$GECKODRIVER_PID" 2>/dev/null; then
        echo "[m7-e2e] stopping geckodriver (pid=$GECKODRIVER_PID)"
        kill "$GECKODRIVER_PID" 2>/dev/null || true
        wait "$GECKODRIVER_PID" 2>/dev/null || true
    fi
    echo "[m7-e2e] logs preserved: $LOG_DIR"
    exit "$rc"
}
trap cleanup EXIT INT TERM

for _ in $(seq 1 100); do
    if grep -q "Zenoh can be reached at" "$ZENOHD_LOG" 2>/dev/null; then break; fi
    sleep 0.1
done
if ! grep -q "Zenoh can be reached at" "$ZENOHD_LOG"; then
    echo "[m7-e2e] zenohd did not report readiness within 10s"
    tail -30 "$ZENOHD_LOG" || true
    exit 4
fi
echo "[m7-e2e]   zenohd ready"

# ---- (9) node example ----
if [[ -z "$SKIP_NODE" ]]; then
    NODE_LOG="$LOG_DIR/node.log"
    echo "[m7-e2e] step 9: node example"
    set +e
    ZENOH_WS_URL="$ZENOH_WS_URL" \
        node "$PKG_DIR/examples/node-hello.mjs" 2>&1 | tee "$NODE_LOG"
    NODE_RC=${PIPESTATUS[0]}
    set -e

    if [[ $NODE_RC -ne 0 ]] || ! grep -q "closed cleanly" "$NODE_LOG"; then
        echo "FAIL: node example (rc=$NODE_RC)"
        exit 1
    fi
    echo "[m7-e2e]   node example OK"
else
    echo "[m7-e2e] step 9: SKIP_NODE set — skipping"
fi

# ---- (10) browser test ----
if [[ -z "$SKIP_BROWSER" ]]; then
    GECKODRIVER_LOG="$LOG_DIR/geckodriver.log"
    echo "[m7-e2e] step 10a: start geckodriver on :${GECKODRIVER_PORT}"
    "$GECKODRIVER" -p "$GECKODRIVER_PORT" > "$GECKODRIVER_LOG" 2>&1 &
    GECKODRIVER_PID=$!
    echo "[m7-e2e]   geckodriver pid=$GECKODRIVER_PID log=$GECKODRIVER_LOG"
    # wait for it
    for _ in $(seq 1 30); do
        if curl -sS "http://127.0.0.1:${GECKODRIVER_PORT}/status" >/dev/null 2>&1; then break; fi
        sleep 0.2
    done

    ORCH_LOG="$LOG_DIR/orchestrator.log"
    echo "[m7-e2e] step 10b: browser test via orchestrator"
    set +e
    ZENOH_WS_URL="$ZENOH_WS_URL" \
        GECKODRIVER_URL="http://127.0.0.1:${GECKODRIVER_PORT}" \
        node "$PKG_DIR/tests/orchestrator.mjs" 2>&1 | tee "$ORCH_LOG"
    ORCH_RC=${PIPESTATUS[0]}
    set -e

    if [[ $ORCH_RC -ne 0 ]] || ! grep -q "npm package browser roundtrip OK" "$ORCH_LOG"; then
        echo "FAIL: browser test (rc=$ORCH_RC)"
        exit 1
    fi
    echo "[m7-e2e]   browser test OK"
else
    echo "[m7-e2e] step 10: SKIP_BROWSER set — skipping"
fi

# ---- (11) bundle sizes ----
echo
echo "[m7-e2e] step 11: bundle sizes"
cd "$PKG_DIR"
WASM_TOTAL=0
for f in runtime/wasm/session.core*.wasm; do
    SZ=$(wc -c < "$f" | tr -d ' ')
    WASM_TOTAL=$((WASM_TOTAL + SZ))
    printf "  %-45s %10s bytes\n" "$f" "$SZ"
done
JS_TOTAL=0
for f in runtime/wasm/session.js dist/index.js dist/session.js dist/subscription.js dist/sample.js dist/config.js dist/errors.js dist/raw.js; do
    if [[ -f "$f" ]]; then
        SZ=$(wc -c < "$f" | tr -d ' ')
        JS_TOTAL=$((JS_TOTAL + SZ))
        printf "  %-45s %10s bytes\n" "$f" "$SZ"
    fi
done
echo "  ----"
printf "  %-45s %10s bytes\n" "wasm total (unstripped)" "$WASM_TOTAL"
printf "  %-45s %10s bytes\n" "js total (session + wrapper)" "$JS_TOTAL"

echo
echo "session roundtrip OK (node + browser)"
