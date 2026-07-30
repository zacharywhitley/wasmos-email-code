#!/usr/bin/env bash
#
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# Milestone 6 — Node.js host session round-trip.
#
# Composes the M5 Phase 4 session component with the M5 Phase 2b
# ws-browser link component via `wac plug`, transpiles the result via
# jco with --async-mode jspi, and drives it directly from Node.js
# (no HTML, no HTTP server, no geckodriver, no Firefox). The same
# composed .wasm the browser demo uses; the same JSPI-aware host-impl
# (byte-identical via a symlink into the M5 P5 crate); a Node-native
# driver replaces the browser harness.
#
# See docs/milestone-6-node-session.md for the design/landing record.
#
# Prerequisites (checked at startup):
#   * cargo, cargo-component, rustup with wasm32-wasip2 target
#   * wac (cargo install wac-cli, or from BA releases)
#   * jco (npm i -g @bytecodealliance/jco, or via npx)
#   * wasm-tools
#   * Node.js ≥ 22.4 (built-in global WebSocket + stable JSPI). Older
#     Node ≥ 22.0 with --experimental-wasm-jspi also works; the script
#     detects and passes the flag when needed.
#   * Zero browser dependencies. That is the M6 simplification.
#
# Steps:
#   1. Preflight tools + Node version + JSPI availability
#   2. Assume patches 0001..0019 applied to upstream/zenoh (canary check)
#   3. Build zenohd (release, default features — transport_ws is default)
#   4. Build session-component + ws-browser-component (wasm32-wasip2)
#   5. wac plug -> target/m6/session-ws-node.wasm
#   6. jco transpile --async-mode jspi + --async-imports + --async-exports
#   7. Launch zenohd on ws/127.0.0.1:${ZENOH_WS_PORT}
#   8. Run Node driver: node [--experimental-wasm-jspi] driver/main.mjs
#   9. Assert "session roundtrip OK" and exit 0

set -Eeuo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

: "${ZENOH_WS_PORT:=7449}"
: "${RUST_LOG:=info,zenoh_transport=debug}"
: "${LOG_DIR:=$(mktemp -d -t m6-e2e-XXXXXX)}"

ZENOH_WS_URL="ws://127.0.0.1:${ZENOH_WS_PORT}/"
export ZENOH_WS_URL

echo "[m6-e2e] repo root:        $REPO_ROOT"
echo "[m6-e2e] zenoh ws url:     $ZENOH_WS_URL"
echo "[m6-e2e] log dir:          $LOG_DIR"

# ---- (1) preflight ----
echo "[m6-e2e] step 1/9: preflight"
for tool in cargo cargo-component wasm-tools wac node; do
    if ! command -v "$tool" >/dev/null 2>&1; then
        echo "  MISSING: $tool" >&2
        exit 2
    fi
    echo "  ok: $tool"
done

if ! command -v jco >/dev/null 2>&1; then
    echo "  jco not on PATH; will use 'npx @bytecodealliance/jco'"
    JCO_CMD=(npx --yes @bytecodealliance/jco)
else
    JCO_CMD=(jco)
    echo "  ok: jco ($(jco --version 2>&1 | head -1))"
fi

# Node version check: Node ≥ 22 has JSPI (flagged pre-22.4, stable
# 22.4+ per V8 release notes). Global WebSocket lands in Node 22 with
# the --experimental-websocket flag pre-22.4 and unflagged after.
NODE_VER="$(node --version | sed 's/^v//')"
NODE_MAJOR="${NODE_VER%%.*}"
NODE_MINOR="${NODE_VER#*.}"; NODE_MINOR="${NODE_MINOR%%.*}"
echo "  ok: node v${NODE_VER} (major=${NODE_MAJOR} minor=${NODE_MINOR})"
if [[ "$NODE_MAJOR" -lt 22 ]]; then
    echo "  Node ≥ 22 required; got ${NODE_VER}" >&2
    exit 2
fi

# JSPI availability check. Two branches:
#   * default: no flag needed (Node 22.4+ has JSPI + WebSocket unflagged).
#   * fallback: --experimental-wasm-jspi (Node 22.0..22.3).
NODE_FLAGS=()
if node -e 'if (typeof WebAssembly.Suspending !== "function") process.exit(1)'; then
    echo "  ok: JSPI available without flag"
else
    echo "  JSPI absent by default; trying --experimental-wasm-jspi"
    if node --experimental-wasm-jspi -e 'if (typeof WebAssembly.Suspending !== "function") process.exit(1)'; then
        NODE_FLAGS+=(--experimental-wasm-jspi)
        echo "  ok: JSPI available with --experimental-wasm-jspi"
    else
        echo "  JSPI unavailable — need V8 ≥ 12.6 (Node ≥ 22)" >&2
        exit 2
    fi
fi

# Global WebSocket check (also gated in older Node).
if ! node "${NODE_FLAGS[@]}" -e 'if (typeof WebSocket !== "function") process.exit(1)'; then
    if node "${NODE_FLAGS[@]}" --experimental-websocket -e 'if (typeof WebSocket !== "function") process.exit(1)'; then
        NODE_FLAGS+=(--experimental-websocket)
        echo "  ok: WebSocket available with --experimental-websocket"
    else
        echo "  global WebSocket unavailable — need Node ≥ 22.4 or install the 'ws' npm package" >&2
        exit 2
    fi
else
    echo "  ok: global WebSocket available without flag"
fi

# ---- (2) patch state ----
if ! grep -q "external_link_registry" upstream/zenoh/zenoh/src/api/builders/session.rs 2>/dev/null; then
    echo "  patches 0001..0019 not applied (patch 0019 canary missing)" >&2
    echo "  apply with: for p in patches/00*.patch; do git -C upstream/zenoh apply \"\$p\"; done" >&2
    exit 3
fi
echo "  ok: patch 0019 canary present"

# ---- (3) build zenohd ----
ZENOHD_BIN="upstream/zenoh/target/release/zenohd"
if [[ ! -x "$ZENOHD_BIN" ]]; then
    echo "[m6-e2e] step 3/9: build zenohd (release)"
    cargo build --release --package zenohd \
        --manifest-path upstream/zenoh/Cargo.toml >&2
else
    echo "[m6-e2e] step 3/9: zenohd already built, skipping"
fi

# ---- (4) build components ----
WS_BROWSER_WASM="crates/zenoh-wasm-link-ws-browser-component/target/wasm32-wasip1/release/zenoh_wasm_link_ws_browser_component.wasm"
SESSION_WASM="crates/zenoh-wasm-session-component/target/wasm32-wasip1/release/zenoh_wasm_session_component.wasm"

if [[ ! -f "$WS_BROWSER_WASM" ]]; then
    echo "[m6-e2e] step 4a/9: build ws-browser component"
    cargo component build --release --target wasm32-wasip2 \
        --manifest-path crates/zenoh-wasm-link-ws-browser-component/Cargo.toml >&2
fi
echo "[m6-e2e]   ws-browser: $WS_BROWSER_WASM ($(wc -c < "$WS_BROWSER_WASM" | tr -d ' ') bytes)"

if [[ ! -f "$SESSION_WASM" ]]; then
    echo "[m6-e2e] step 4b/9: build session component"
    cargo component build --release --target wasm32-wasip2 \
        --manifest-path crates/zenoh-wasm-session-component/Cargo.toml >&2
fi
echo "[m6-e2e]   session   : $SESSION_WASM ($(wc -c < "$SESSION_WASM" | tr -d ' ') bytes)"

# ---- (5) wac plug composition ----
COMPOSED_DIR="target/m6"
COMPOSED_WASM="${COMPOSED_DIR}/session-ws-node.wasm"
mkdir -p "$COMPOSED_DIR"
echo "[m6-e2e] step 5/9: wac plug -> $COMPOSED_WASM"
wac plug "$SESSION_WASM" \
    --plug "$WS_BROWSER_WASM" \
    -o "$COMPOSED_WASM"
echo "[m6-e2e]   composed: $(wc -c < "$COMPOSED_WASM" | tr -d ' ') bytes"
echo "[m6-e2e]   composed imports/exports:"
wasm-tools component wit "$COMPOSED_WASM" 2>&1 | sed -n '/^world root/,/^}/p' | sed -n 's/^  \(import [^;]*\);/    \1/p;s/^  \(export [^;]*\);/    \1/p'

# ---- (6) jco transpile with JSPI ----
JS_OUT="crates/zenoh-wasm-m6-node-session-demo/js-out"
rm -rf "$JS_OUT"
echo "[m6-e2e] step 6/9: jco transpile (--async-mode jspi)"
# Same flag set as M5 P5:
# --async-mode jspi: enables WebAssembly.Suspending on imports and
#   WebAssembly.promising on exports.
# --async-imports: recv is the sync-hostile WIT import — it needs to
#   suspend the wasm until data arrives.
# --async-exports: every guest export that transitively reaches recv
#   must be a promising boundary; a suspend without a promising
#   ancestor traps.
# --map: resolve zenoh:host/websocket to the local host-impl. Path is
#   relative to js-out/ (the transpile output directory), so
#   '../host-impl/websocket.js' resolves to
#   crates/zenoh-wasm-m6-node-session-demo/host-impl/websocket.js —
#   which is a symlink to the M5 P5 host-impl. Same file, byte for byte.
"${JCO_CMD[@]}" transpile "$COMPOSED_WASM" \
    -o "$JS_OUT" \
    --name session-node \
    --async-mode jspi \
    --async-imports 'zenoh:host/websocket@0.1.0#[method]socket.recv' \
    --async-exports 'zenoh:runtime/session@0.1.0#open' \
    --async-exports 'zenoh:runtime/session@0.1.0#[method]session.put' \
    --async-exports 'zenoh:runtime/session@0.1.0#[method]session.subscribe' \
    --async-exports 'zenoh:runtime/session@0.1.0#[method]session.close' \
    --async-exports 'zenoh:runtime/session@0.1.0#[method]subscription.next-sample' \
    --async-exports 'zenoh:runtime/session@0.1.0#[method]subscription.close' \
    --map 'zenoh:host/websocket=../host-impl/websocket.js' 2>&1 | tail -5

# ---- (6b) npm install preview2-shim ----
# jco's transpiled Node output imports @bytecodealliance/preview2-shim
# for its WASI polyfill (cli/*, io/*, clocks/*, filesystem/*, random/*).
# In the M5 P5 browser demo this was satisfied by a vendored copy plus
# an importmap in the HTML. Node has no importmap concept — it resolves
# bare specifiers through node_modules/ — so we install the real npm
# package here. Idempotent: if node_modules/@bytecodealliance/preview2-shim
# is already present, this is a no-op.
DEMO_DIR="crates/zenoh-wasm-m6-node-session-demo"
if [[ ! -d "$DEMO_DIR/node_modules/@bytecodealliance/preview2-shim" ]]; then
    echo "[m6-e2e]   installing @bytecodealliance/preview2-shim"
    if ! command -v npm >/dev/null 2>&1; then
        echo "  MISSING: npm (needed to install preview2-shim)" >&2
        exit 2
    fi
    (cd "$DEMO_DIR" && npm install --no-package-lock --no-audit --no-fund 2>&1 | tail -3)
else
    echo "[m6-e2e]   preview2-shim already installed"
fi

# ---- (7) launch zenohd ----
ZENOHD_LOG="$LOG_DIR/zenohd.log"
echo "[m6-e2e] step 7/9: start zenohd (listen ws/127.0.0.1:${ZENOH_WS_PORT})"
RUST_LOG="$RUST_LOG" "$ZENOHD_BIN" \
    --no-multicast-scouting \
    -l "ws/127.0.0.1:${ZENOH_WS_PORT}" \
    > "$ZENOHD_LOG" 2>&1 &
ZENOHD_PID=$!
echo "[m6-e2e]   zenohd pid=$ZENOHD_PID log=$ZENOHD_LOG"

cleanup() {
    local rc=$?
    if kill -0 "${ZENOHD_PID:-}" 2>/dev/null; then
        echo "[m6-e2e] stopping zenohd (pid=$ZENOHD_PID)"
        kill "$ZENOHD_PID" 2>/dev/null || true
        wait "$ZENOHD_PID" 2>/dev/null || true
    fi
    echo "[m6-e2e] logs preserved: $LOG_DIR"
    exit "$rc"
}
trap cleanup EXIT INT TERM

# Wait for zenohd readiness (~10s max).
for _ in $(seq 1 100); do
    if grep -q "Zenoh can be reached at" "$ZENOHD_LOG" 2>/dev/null; then break; fi
    sleep 0.1
done
if ! grep -q "Zenoh can be reached at" "$ZENOHD_LOG"; then
    echo "[m6-e2e] zenohd did not report readiness within 10s"
    tail -30 "$ZENOHD_LOG" || true
    exit 4
fi
echo "[m6-e2e]   zenohd ready"

# ---- (8) run node driver ----
DRIVER_LOG="$LOG_DIR/driver.log"
echo "[m6-e2e] step 8/9: node driver (${NODE_FLAGS[*]:-no flags} required)"
set +e
ZENOH_WS_URL="$ZENOH_WS_URL" \
    node "${NODE_FLAGS[@]}" \
    crates/zenoh-wasm-m6-node-session-demo/driver/main.mjs 2>&1 | tee "$DRIVER_LOG"
DRIVER_RC=${PIPESTATUS[0]}
set -e

# ---- (9) verify ----
echo "[m6-e2e] step 9/9: verify outcome (driver exit=$DRIVER_RC)"
if [[ $DRIVER_RC -eq 0 ]] && grep -q "session roundtrip OK" "$DRIVER_LOG"; then
    echo
    echo "--- zenohd handshake events ---"
    grep -E "InitSyn|InitAck|OpenSyn|OpenAck|New transport opened|closing|early eof" "$ZENOHD_LOG" || true
    echo
    echo "session roundtrip OK"
    exit 0
fi

echo "FAIL: driver exit=$DRIVER_RC"
echo "--- driver log tail ---"
tail -60 "$DRIVER_LOG" || true
echo "--- zenohd log tail ---"
tail -40 "$ZENOHD_LOG" || true
exit "$DRIVER_RC"
