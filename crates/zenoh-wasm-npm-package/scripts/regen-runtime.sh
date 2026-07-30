#!/usr/bin/env bash
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# regen-runtime.sh — regenerate runtime/{wasm,host-impl} from the
# workspace source. Used during package maintenance (bump the wasm
# baseline) but NOT at install time (Option A per M7 design doc: ship
# a self-contained artifact rather than requiring cargo + jco on the
# consumer's box).
#
# Prerequisites (checked at startup):
#   * cargo, cargo-component, wasm-tools, wac, jco
#   * upstream/zenoh submodule initialized with patches 0001..0019
#     applied (`scripts/m6-node-session-e2e.sh` performs both).
#
# Steps:
#   1. Build ws-browser-component + session-component (wasm32-wasip2)
#   2. wac plug -> target/npm-package/session-ws.wasm
#   3. jco transpile --async-mode jspi
#   4. Copy js-out -> runtime/wasm, renaming session-node.* to session.*
#   5. Copy M5P5 host-impl -> runtime/host-impl (byte-identical modulo
#      the WebSocket.OPEN → constructor.OPEN change)
#
# The output should be committed to git (small, self-contained, no
# consumer install-time toolchain requirement).

set -Eeuo pipefail
PKG_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
REPO_ROOT="$(cd "$PKG_DIR/../.." && pwd)"

echo "[regen] repo root: $REPO_ROOT"
echo "[regen] package:   $PKG_DIR"

for tool in cargo cargo-component wasm-tools wac; do
    command -v "$tool" >/dev/null 2>&1 || { echo "MISSING: $tool" >&2; exit 2; }
done
if command -v jco >/dev/null 2>&1; then
    JCO_CMD=(jco)
else
    JCO_CMD=(npx --yes @bytecodealliance/jco)
fi

# Patch chain canary — patch 0019 introduces external_link_registry
if ! grep -q "external_link_registry" "$REPO_ROOT/upstream/zenoh/zenoh/src/api/builders/session.rs" 2>/dev/null; then
    echo "[regen] patches 0001..0019 not applied" >&2
    exit 3
fi

WS_BROWSER_WASM="$REPO_ROOT/crates/zenoh-wasm-link-ws-browser-component/target/wasm32-wasip1/release/zenoh_wasm_link_ws_browser_component.wasm"
SESSION_WASM="$REPO_ROOT/crates/zenoh-wasm-session-component/target/wasm32-wasip1/release/zenoh_wasm_session_component.wasm"

if [[ ! -f "$WS_BROWSER_WASM" ]]; then
    echo "[regen] building ws-browser component"
    cargo component build --release --target wasm32-wasip2 \
        --manifest-path "$REPO_ROOT/crates/zenoh-wasm-link-ws-browser-component/Cargo.toml"
fi

if [[ ! -f "$SESSION_WASM" ]]; then
    echo "[regen] building session component"
    cargo component build --release --target wasm32-wasip2 \
        --manifest-path "$REPO_ROOT/crates/zenoh-wasm-session-component/Cargo.toml"
fi

COMPOSED_DIR="$REPO_ROOT/target/npm-package"
COMPOSED_WASM="$COMPOSED_DIR/session-ws.wasm"
mkdir -p "$COMPOSED_DIR"

echo "[regen] wac plug -> $COMPOSED_WASM"
wac plug "$SESSION_WASM" \
    --plug "$WS_BROWSER_WASM" \
    -o "$COMPOSED_WASM"

JS_OUT="$COMPOSED_DIR/js-out"
rm -rf "$JS_OUT"

echo "[regen] jco transpile --async-mode jspi"
"${JCO_CMD[@]}" transpile "$COMPOSED_WASM" \
    -o "$JS_OUT" \
    --name session \
    --async-mode jspi \
    --async-imports 'zenoh:host/websocket@0.1.0#[method]socket.recv' \
    --async-exports 'zenoh:runtime/session@0.1.0#open' \
    --async-exports 'zenoh:runtime/session@0.1.0#[method]session.put' \
    --async-exports 'zenoh:runtime/session@0.1.0#[method]session.subscribe' \
    --async-exports 'zenoh:runtime/session@0.1.0#[method]session.close' \
    --async-exports 'zenoh:runtime/session@0.1.0#[method]session.declare-queryable' \
    --async-exports 'zenoh:runtime/session@0.1.0#[method]session.get' \
    --async-exports 'zenoh:runtime/session@0.1.0#[method]subscription.next-sample' \
    --async-exports 'zenoh:runtime/session@0.1.0#[method]subscription.close' \
    --async-exports 'zenoh:runtime/session@0.1.0#[method]queryable.next-query' \
    --async-exports 'zenoh:runtime/session@0.1.0#[method]queryable.close' \
    --async-exports 'zenoh:runtime/session@0.1.0#[method]query.reply' \
    --async-exports 'zenoh:runtime/session@0.1.0#[method]query.reply-error' \
    --async-exports 'zenoh:runtime/session@0.1.0#[method]reply-stream.next-reply' \
    --async-exports 'zenoh:runtime/session@0.1.0#[method]reply-stream.close' \
    --map 'zenoh:host/websocket=../host-impl/websocket.js' >/dev/null

echo "[regen] refresh runtime/wasm"
DST_WASM="$PKG_DIR/runtime/wasm"
rm -rf "$DST_WASM"
mkdir -p "$DST_WASM"
cp -r "$JS_OUT"/. "$DST_WASM"/

# The jco --name flag gives session.js as the entry, so no rename here.
# runtime/host-impl/websocket.js is edited-in-tree (adaptation of the
# M5P5 host-impl for constructor.OPEN lookup) — do NOT overwrite it.

echo "[regen] runtime layout:"
ls -la "$DST_WASM"
echo "[regen] host-impl (unchanged, edit in place if you must):"
ls -la "$PKG_DIR/runtime/host-impl"

echo "[regen] done — commit runtime/wasm/ if the wasm baseline moved"
