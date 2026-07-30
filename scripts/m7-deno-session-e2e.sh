#!/usr/bin/env bash
#
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# Milestone 7 — Deno host session round-trip.
#
# Same composed session-component + ws-browser link component that
# Milestone 5 P5 drove from Firefox headless and Milestone 6 drove
# from Node.js. This script drives it from Deno instead. No new patch,
# no new component, no new host-impl (the host-impl at
# crates/zenoh-wasm-m7-deno-session-demo/host-impl/websocket.js is a
# symlink into the M5 P5 crate — SAME FILE Node uses). The M6 driver
# also runs unmodified: crates/zenoh-wasm-m7-deno-session-demo/driver/
# main.mjs is a symlink to crates/zenoh-wasm-m6-node-session-demo/
# driver/main.mjs.
#
# See docs/milestone-7-deno-session.md for the design/landing record.
#
# What changes vs. M6:
#   * Runner: `deno run` instead of `node`. No node_modules/, no
#     `npm install` — deno.json's imports map resolves
#     '@bytecodealliance/preview2-shim/*' via Deno's built-in npm cache.
#   * jco output name: --name session-node kept identical so the
#     symlinked M6 driver's `import { session } from
#     '../js-out/session-node.js';` line resolves without editing.
#   * Preflight: check Deno version (need V8 ≥ 12.6 → stable JSPI →
#     Deno 2.0+; this repo shipped against 2.9.4).
#   * Permission grants: --allow-net (WebSocket + zenoh loopback),
#     --allow-read (jco wasm + JS modules from js-out/), --allow-env
#     (driver reads ZENOH_WS_URL), --allow-sys (Node compat probes uname
#     / hostname during startup). No --allow-write, no --allow-run.
#
# Prerequisites (checked at startup):
#   * cargo, cargo-component, rustup with wasm32-wasip2 target
#   * wac (cargo install wac-cli)
#   * jco (npm i -g @bytecodealliance/jco, or via npx)
#   * wasm-tools
#   * Deno ≥ 2.0 (built-in global WebSocket + stable JSPI via V8 ≥ 12.6).
#     Deno 1.x lacks JSPI regardless of --v8-flags: JSPI is a V8 feature
#     that landed in 12.6 (Chromium M137); Deno 1.39.0 ships V8 12.0.
#     Upgrade with `deno upgrade` if too old.
#   * Zero browser dependencies. Zero Node dependencies. That is the M7
#     tightening on the M6 simplification.
#
# Steps:
#   1. Preflight tools + Deno version + JSPI + WebSocket availability
#   2. Assume patches 0001..0019 applied to upstream/zenoh (canary check)
#   3. Build zenohd (release, default features — transport_ws is default)
#   4. Build session-component + ws-browser-component (wasm32-wasip2)
#   5. wac plug -> target/m7/session-ws-deno.wasm
#   6. jco transpile --async-mode jspi + --async-imports + --async-exports
#   7. Launch zenohd on ws/127.0.0.1:${ZENOH_WS_PORT}
#   8. Run Deno driver with minimal permission grants
#   9. Assert "session roundtrip OK" and exit 0

set -Eeuo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

: "${ZENOH_WS_PORT:=7449}"
: "${RUST_LOG:=info,zenoh_transport=debug}"
: "${LOG_DIR:=$(mktemp -d -t m7-e2e-XXXXXX)}"

ZENOH_WS_URL="ws://127.0.0.1:${ZENOH_WS_PORT}/"
export ZENOH_WS_URL

echo "[m7-e2e] repo root:        $REPO_ROOT"
echo "[m7-e2e] zenoh ws url:     $ZENOH_WS_URL"
echo "[m7-e2e] log dir:          $LOG_DIR"

# ---- (1) preflight ----
echo "[m7-e2e] step 1/9: preflight"
for tool in cargo cargo-component wasm-tools wac deno; do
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

# Deno version check: Deno ≥ 2.0 has JSPI (via V8 12.6+, unflagged).
# Deno 1.x has V8 < 12.6 and JSPI is NOT gated behind a --v8-flags flag
# on 1.x either — the V8 build itself doesn't include JSPI. Upgrade
# path: `deno upgrade` (Deno's own updater) or `brew upgrade deno`.
DENO_VER="$(deno --version | head -1 | awk '{print $2}')"
DENO_MAJOR="${DENO_VER%%.*}"
echo "  ok: deno v${DENO_VER} (major=${DENO_MAJOR})"
if [[ "$DENO_MAJOR" -lt 2 ]]; then
    echo "  Deno ≥ 2.0 required for stable JSPI; got ${DENO_VER}" >&2
    echo "  upgrade with: deno upgrade" >&2
    exit 2
fi

# JSPI + global WebSocket probe. Both must be present out of the box
# on Deno 2.x. No --unstable-* flags exist for JSPI in Deno 2.x (it's
# stable), and WebSocket has been a Deno global since v1.
DENO_PROBE_JS="$LOG_DIR/deno-probe.js"
cat > "$DENO_PROBE_JS" <<'JS'
if (typeof WebAssembly.Suspending !== 'function') { console.error('no WebAssembly.Suspending'); Deno.exit(1); }
if (typeof WebAssembly.promising !== 'function') { console.error('no WebAssembly.promising'); Deno.exit(1); }
if (typeof WebSocket !== 'function') { console.error('no global WebSocket'); Deno.exit(1); }
JS
if ! deno run "$DENO_PROBE_JS" >/dev/null 2>&1; then
    echo "  JSPI or global WebSocket missing under this Deno build" >&2
    deno run "$DENO_PROBE_JS" >&2 || true
    exit 2
fi
echo "  ok: WebAssembly.Suspending / promising / global WebSocket all present"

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
    echo "[m7-e2e] step 3/9: build zenohd (release)"
    cargo build --release --package zenohd \
        --manifest-path upstream/zenoh/Cargo.toml >&2
else
    echo "[m7-e2e] step 3/9: zenohd already built, skipping"
fi

# ---- (4) build components ----
WS_BROWSER_WASM="crates/zenoh-wasm-link-ws-browser-component/target/wasm32-wasip1/release/zenoh_wasm_link_ws_browser_component.wasm"
SESSION_WASM="crates/zenoh-wasm-session-component/target/wasm32-wasip1/release/zenoh_wasm_session_component.wasm"

if [[ ! -f "$WS_BROWSER_WASM" ]]; then
    echo "[m7-e2e] step 4a/9: build ws-browser component"
    cargo component build --release --target wasm32-wasip2 \
        --manifest-path crates/zenoh-wasm-link-ws-browser-component/Cargo.toml >&2
fi
echo "[m7-e2e]   ws-browser: $WS_BROWSER_WASM ($(wc -c < "$WS_BROWSER_WASM" | tr -d ' ') bytes)"

if [[ ! -f "$SESSION_WASM" ]]; then
    echo "[m7-e2e] step 4b/9: build session component"
    cargo component build --release --target wasm32-wasip2 \
        --manifest-path crates/zenoh-wasm-session-component/Cargo.toml >&2
fi
echo "[m7-e2e]   session   : $SESSION_WASM ($(wc -c < "$SESSION_WASM" | tr -d ' ') bytes)"

# ---- (5) wac plug composition ----
COMPOSED_DIR="target/m7"
COMPOSED_WASM="${COMPOSED_DIR}/session-ws-deno.wasm"
mkdir -p "$COMPOSED_DIR"
echo "[m7-e2e] step 5/9: wac plug -> $COMPOSED_WASM"
wac plug "$SESSION_WASM" \
    --plug "$WS_BROWSER_WASM" \
    -o "$COMPOSED_WASM"
echo "[m7-e2e]   composed: $(wc -c < "$COMPOSED_WASM" | tr -d ' ') bytes"
echo "[m7-e2e]   composed imports/exports:"
wasm-tools component wit "$COMPOSED_WASM" 2>&1 | sed -n '/^world root/,/^}/p' | sed -n 's/^  \(import [^;]*\);/    \1/p;s/^  \(export [^;]*\);/    \1/p'

# ---- (6) jco transpile with JSPI ----
JS_OUT="crates/zenoh-wasm-m7-deno-session-demo/js-out"
rm -rf "$JS_OUT"
echo "[m7-e2e] step 6/9: jco transpile (--async-mode jspi)"
# --name session-node kept IDENTICAL to M6's flag so the M7 driver
# (which is a symlink to M6's driver/main.mjs — literally the same
# file) resolves `import { session } from '../js-out/session-node.js'`
# without editing. Empirically, jco does not emit a Deno-specific
# --out shape; the Node-shaped output works verbatim under Deno with
# its Node-compat layer + deno.json import map.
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

# ---- (7) launch zenohd ----
ZENOHD_LOG="$LOG_DIR/zenohd.log"
echo "[m7-e2e] step 7/9: start zenohd (listen ws/127.0.0.1:${ZENOH_WS_PORT})"
RUST_LOG="$RUST_LOG" "$ZENOHD_BIN" \
    --no-multicast-scouting \
    -l "ws/127.0.0.1:${ZENOH_WS_PORT}" \
    > "$ZENOHD_LOG" 2>&1 &
ZENOHD_PID=$!
echo "[m7-e2e]   zenohd pid=$ZENOHD_PID log=$ZENOHD_LOG"

cleanup() {
    local rc=$?
    if kill -0 "${ZENOHD_PID:-}" 2>/dev/null; then
        echo "[m7-e2e] stopping zenohd (pid=$ZENOHD_PID)"
        kill "$ZENOHD_PID" 2>/dev/null || true
        wait "$ZENOHD_PID" 2>/dev/null || true
    fi
    echo "[m7-e2e] logs preserved: $LOG_DIR"
    exit "$rc"
}
trap cleanup EXIT INT TERM

# Wait for zenohd readiness (~10s max).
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

# ---- (8) run deno driver ----
# Permission grants, minimally scoped. The driver itself reads exactly
# one env var (ZENOH_WS_URL), but jco emits WASI 0.2 cli/environment as
# an imported host function, and the transitively-imported jco WASI
# shim (@bytecodealliance/preview2-shim) implements it via
# `Object.entries(process.env)` — which enumerates ALL env vars, so
# Deno's `--allow-env=<names>` allowlist form fails at import with
# `NotCapable: Requires env access`. The honest grant is unrestricted
# `--allow-env`. The M6 driver never invokes cli/environment from JS
# so it does not surface there; on Deno, the shim reads the whole env
# at boot as part of its cli/environment initialization.
#
#   --allow-env : full env read — enforced by preview2-shim's
#       Object.entries(process.env) initializer. The alternative would
#       be a jco flag telling the shim not to reach for env at all;
#       none is documented, so we accept the grant.
#   --allow-net=127.0.0.1:${port} : WebSocket connect to zenohd's loopback
#                                    ws listener. No other network egress
#                                    is required — zenohd itself is local.
#   --allow-read : Deno must read the jco-emitted .wasm files, the JS
#                  glue, and the transitively-imported preview2-shim from
#                  Deno's global cache ($DENO_DIR/npm/registry.npmjs.org/).
#                  Scoping this to just those paths is brittle across
#                  DENO_DIR overrides and cache directory layouts; a
#                  broad --allow-read is simpler and preserves the "same
#                  driver code as Node" claim (Node has no fs sandboxing).
#   --allow-sys : Deno's Node-compat layer + preview2-shim probe host
#                 metadata (uname / hostname / user info) at import.
#                 Without this, --experimental (Node-compat) fs paths
#                 throw NotCapable during boot.
#   NO --allow-write : the driver writes nothing to disk.
#   NO --allow-run   : the driver spawns no subprocesses.
#   NO --allow-ffi   : the driver loads no native libraries.
DRIVER_LOG="$LOG_DIR/driver.log"
echo "[m7-e2e] step 8/9: deno driver (minimal permission grants)"
set +e
ZENOH_WS_URL="$ZENOH_WS_URL" \
    deno run \
    --config crates/zenoh-wasm-m7-deno-session-demo/deno.json \
    --allow-env \
    --allow-net="127.0.0.1:${ZENOH_WS_PORT}" \
    --allow-read \
    --allow-sys \
    crates/zenoh-wasm-m7-deno-session-demo/driver/main.mjs 2>&1 | tee "$DRIVER_LOG"
DRIVER_RC=${PIPESTATUS[0]}
set -e

# ---- (9) verify ----
echo "[m7-e2e] step 9/9: verify outcome (driver exit=$DRIVER_RC)"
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
