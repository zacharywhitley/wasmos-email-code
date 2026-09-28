#!/usr/bin/env bash
#
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# Milestone 8 — two-browser WebRTC link round-trip reproducer.
#
# What this script proves:
#   Two INDEPENDENT Chromium headless windows pair up via a Node
#   WebSocket signalling server, complete a real ICE + DTLS + SCTP
#   WebRTC handshake, and carry a link-level byte round-trip through
#   the M7 link-webrtc component (jco-transpiled with JSPI). No
#   server sits in the data path once the RTCDataChannel opens.
#
# What this script does NOT prove (M8 partial outcome — see
# docs/milestone-8-webrtc-two-browser.md for the full retro):
#   Session-level pub/sub via WebRTC direct P2P without a router.
#   That path is blocked at zenoh/src/net/runtime/orchestrator.rs
#   §start_peer wasm branch, which bails with "Peer mode is not
#   supported on wasm targets; use client mode". Two clients over
#   an RTCDataChannel cannot complete the Init/Open FSM (both send
#   InitSyn, neither sends InitAck). The demo can be extended to
#   session-level with either (a) a new patch enabling wasm peer
#   mode with pre-registered external links, or (b) a zenohd
#   router in the middle (in which case WebRTC parallels — but
#   does not replace — the WebSocket data path). This milestone
#   ships (a) as a design record, not code, for review.
#
# Composes:
#   * The Milestone 7 link-webrtc component (unchanged) built for
#     wasm32-wasip2 via cargo-component.
#   * The M8 harness (crates/zenoh-wasm-m8-webrtc-two-browser-demo/)
#     — signalling server + driver.js + orchestrator that spawns
#     two Chrome instances via CDP (--remote-debugging-port).
#
# Prints "webrtc link roundtrip OK (two browsers)" on success.
#
# Why Chrome via CDP and not chromedriver / geckodriver:
#   * macOS 15+ AMFI blocks ad-hoc-signed chromedriver binaries
#     (both Homebrew's and Chrome-for-Testing's), returning
#     "The file is adhoc signed or signed by an unknown certificate
#     chain" and killing the process before it prints a version.
#     Chrome itself is code-signed by Google and works. CDP's
#     --remote-debugging-port endpoint is a first-class control
#     surface that supersedes WebDriver for our narrow needs.
#   * Chrome 137+ ships WebAssembly.Suspending (JSPI) enabled by
#     default; no about:config pref needed. The M5 P5 / M7 Firefox
#     JSPI-pref plumbing is unnecessary here.
#
# Prerequisites (checked at startup):
#   * cargo, cargo-component, wasm-tools
#   * jco (npm i -g @bytecodealliance/jco, or via npx)
#   * Google Chrome installed at /Applications/Google Chrome.app
#     (or set CHROME_BINARY to another location; the binary must
#     be code-signed by Google to pass macOS 15 AMFI).
#   * Node.js ≥ 22 (built-in WebSocket for the CDP client)
#
# Steps:
#   1. Preflight tools
#   2. Assume patches 0001..0019 applied to upstream/zenoh (canary check)
#   3. Build webrtc link component (wasm32-wasip2) if not already built
#   4. jco transpile the link-webrtc bundle with --async-mode jspi
#   5. Run the m8 orchestrator — spawns signalling server + two
#      Chrome headless instances, drives the round-trip, waits for
#      both /report POSTs
#   6. Verify "webrtc link roundtrip OK (two browsers)"

set -Eeuo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

: "${LOG_DIR:=$(mktemp -d -t m8-e2e-XXXXXX)}"
: "${CHROME_BINARY:=/Applications/Google Chrome.app/Contents/MacOS/Google Chrome}"
: "${M8_LEVEL:=link}"
: "${M8_TIMEOUT_MS:=120000}"

export CHROME_BINARY M8_LEVEL M8_TIMEOUT_MS

echo "[m8-e2e] repo root:        $REPO_ROOT"
echo "[m8-e2e] chrome:           $CHROME_BINARY"
echo "[m8-e2e] level:            $M8_LEVEL"
echo "[m8-e2e] log dir:          $LOG_DIR"

# ---- (1) preflight ----
echo "[m8-e2e] step 1/6: preflight"
for tool in cargo cargo-component wasm-tools node; do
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
if [[ ! -x "$CHROME_BINARY" ]]; then
    echo "  MISSING: Chrome at $CHROME_BINARY" >&2
    echo "  set CHROME_BINARY to your Chrome install (must be code-signed)" >&2
    exit 2
fi
CHROME_VERSION="$("$CHROME_BINARY" --version 2>&1)"
echo "  ok: chrome ($CHROME_VERSION)"

# Chrome 137+ has JSPI on by default. Warn if older.
CHROME_MAJOR="$(printf '%s' "$CHROME_VERSION" | sed -E 's/^[^0-9]*([0-9]+)\..*/\1/')"
if [[ -n "$CHROME_MAJOR" && "$CHROME_MAJOR" -lt 137 ]]; then
    echo "  WARN: Chrome $CHROME_MAJOR predates JSPI-by-default (137). \
Session-level demo may fail on JSPI-suspending recv." >&2
fi

NODE_MAJOR="$(node -e 'console.log(process.versions.node.split(".")[0])')"
if [[ "$NODE_MAJOR" -lt 22 ]]; then
    echo "  MISSING: Node.js >= 22 (built-in WebSocket needed for CDP client)" >&2
    exit 2
fi
echo "  ok: node ($NODE_MAJOR)"

# ---- (2) patch state ----
if ! grep -q "external_link_registry" upstream/zenoh/zenoh/src/api/builders/session.rs 2>/dev/null; then
    echo "  patches 0001..0019 not applied (patch 0019 canary missing)" >&2
    echo "  apply with: for p in patches/00*.patch; do git -C upstream/zenoh apply \"\$p\"; done" >&2
    exit 3
fi
echo "  ok: patch 0019 canary present"

# ---- (3) build components ----
# M17-a fix: always run `cargo component build` (not `if [[ ! -f ... ]]`).
# The earlier file-exists guard was a load-bearing correctness bug — it
# would happily reuse a stale `.wasm` that predates upstream source
# changes and lockfile updates (e.g. the M15 `PortableLink::read`
# `would-block`-absorption loop, which requires `tokio` on
# `zenoh-wasm-link-external`'s Cargo.toml). A stale bundle without
# that absorption fails M16-b's session round-trip at 0/25 samples
# because the wake sentinel error propagates up the read_loop and
# closes the link at ~800 ms. Cargo's own incremental detection is
# fast on no-source-change (~1–2 s of cache-hit overhead) and is the
# authoritative source of truth for "is this artifact current". See
# docs/milestone-17a-m16b-repro-investigation.md for the full retro.
WEBRTC_CRATE="crates/zenoh-wasm-link-webrtc-component"
WEBRTC_WASM="${WEBRTC_CRATE}/target/wasm32-wasip1/release/zenoh_wasm_link_webrtc_component.wasm"
echo "[m8-e2e] step 3/6: build webrtc link component (cargo incremental)"
cargo component build --release --target wasm32-wasip2 \
    --manifest-path "${WEBRTC_CRATE}/Cargo.toml" >&2
echo "[m8-e2e]   webrtc: $WEBRTC_WASM ($(wc -c < "$WEBRTC_WASM" | tr -d ' ') bytes)"

# For the session-level (attempted) path, also build the composed
# session-webrtc bundle. Skipped when M8_LEVEL=link.
if [[ "$M8_LEVEL" == "session" ]]; then
    if ! command -v wac >/dev/null 2>&1; then
        echo "  MISSING: wac (cargo install wac-cli)" >&2
        exit 2
    fi
    SESSION_CRATE="crates/zenoh-wasm-session-component"
    SESSION_WASM="${SESSION_CRATE}/target/wasm32-wasip1/release/zenoh_wasm_session_component.wasm"
    echo "[m8-e2e]   building session component (cargo incremental)"
    cargo component build --release --target wasm32-wasip2 \
        --manifest-path "${SESSION_CRATE}/Cargo.toml" >&2
    mkdir -p target/m8
    COMPOSED_WASM="target/m8/session-webrtc.wasm"
    wac plug "$SESSION_WASM" --plug "$WEBRTC_WASM" -o "$COMPOSED_WASM"
    echo "[m8-e2e]   composed session-webrtc: $(wc -c < "$COMPOSED_WASM" | tr -d ' ') bytes"
fi

# ---- (4) jco transpile ----
JS_OUT="crates/zenoh-wasm-m8-webrtc-two-browser-demo/js-out"
rm -rf "$JS_OUT"
echo "[m8-e2e] step 4/6: jco transpile (--async-mode jspi)"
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
if [[ "$M8_LEVEL" == "session" ]]; then
    "${JCO_CMD[@]}" transpile "target/m8/session-webrtc.wasm" \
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
fi

# ---- (5) run orchestrator ----
ORCH_LOG="$LOG_DIR/orchestrator.log"
echo "[m8-e2e] step 5/6: orchestrator (2× Chrome headless via CDP)"
set +e
node crates/zenoh-wasm-m8-webrtc-two-browser-demo/harness/orchestrator.mjs 2>&1 | tee "$ORCH_LOG"
ORCH_RC=${PIPESTATUS[0]}
set -e

# ---- (6) verify ----
echo "[m8-e2e] step 6/6: verify outcome (orchestrator exit=$ORCH_RC)"
if [[ "$M8_LEVEL" == "link" ]]; then
    EXPECT="webrtc link roundtrip OK (two browsers)"
elif [[ "${M9_ASSERT:-sessionopen}" == "roundtripn" ]]; then
    # M16-b: the orchestrator emits the observed-sample-count line
    # `webrtc session roundtrip OK (two browsers, N/M samples received in Xms)`;
    # match the sentinel prefix so the actual count is preserved in
    # the outer script output.
    EXPECT="webrtc session roundtrip OK (two browsers,"
else
    EXPECT="session roundtrip OK (two browsers)"
fi
if [[ $ORCH_RC -eq 0 ]] && grep -q "$EXPECT" "$ORCH_LOG"; then
    echo
    echo "$EXPECT"
    echo "[m8-e2e] logs preserved: $LOG_DIR"
    exit 0
fi

echo "FAIL: orchestrator exit=$ORCH_RC"
echo "--- orchestrator log tail ---"
tail -80 "$ORCH_LOG" || true
echo "[m8-e2e] logs preserved: $LOG_DIR"
exit "$ORCH_RC"
