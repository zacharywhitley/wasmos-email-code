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
#   * wasm-strip (wabt) + wasm-opt (binaryen) for the M8 size pass
#   * upstream/zenoh submodule initialized with patches 0001..0019
#     applied (`scripts/m6-node-session-e2e.sh` performs both).
#
# Steps:
#   1. Build ws-browser-component + session-component (wasm32-wasip2).
#      The session-component `Cargo.toml` carries the M8 size-optimized
#      `[profile.release]` block (opt-level="z", lto="fat",
#      codegen-units=1, panic="abort", strip="symbols") — the profile
#      is the single biggest size win (~60% before any post-processing).
#   2. wac plug -> target/npm-package/session-ws.wasm
#   3. jco transpile --async-mode jspi (splits the wasm component into
#      core wasm modules + JS glue).
#   4. M8 size pass on each `session.core*.wasm`:
#        * wasm-strip  (drops the wasm `name` section + any residual
#          custom sections that survived `cargo strip="symbols"`).
#        * wasm-opt -Oz (size-optimized binaryen pass; requires
#          --enable-nontrapping-float-to-int + friends because
#          cargo-component emits post-MVP wasm features by default).
#      The pass runs on the JCO output rather than the composed wasm
#      because `wasm-strip` (wabt) does not support wasm components,
#      and `wasm-opt` treats components as opaque. Post-jco each core
#      module is a plain wasm module — both tools work on them.
#   5. Copy js-out -> runtime/wasm.
#   6. runtime/host-impl/ — vendored M5P5 socket; do NOT overwrite
#      (see the note near the end).
#
# The output should be committed to git (small, self-contained, no
# consumer install-time toolchain requirement).

set -Eeuo pipefail
PKG_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
REPO_ROOT="$(cd "$PKG_DIR/../.." && pwd)"

echo "[regen] repo root: $REPO_ROOT"
echo "[regen] package:   $PKG_DIR"

for tool in cargo cargo-component wasm-tools wac wasm-strip wasm-opt; do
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

SZ_COMPOSED=$(wc -c < "$COMPOSED_WASM" | tr -d ' ')
GZ_COMPOSED=$(gzip -9 -c "$COMPOSED_WASM" | wc -c | tr -d ' ')
printf "[regen]   composed wasm:        %10s bytes (gzip9=%s)\n" "$SZ_COMPOSED" "$GZ_COMPOSED"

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
    --async-exports 'zenoh:runtime/session@0.1.0#[method]session.close-async' \
    --async-exports 'zenoh:runtime/session@0.1.0#[method]session.pump' \
    --async-exports 'zenoh:runtime/session@0.1.0#[method]session.declare-queryable' \
    --async-exports 'zenoh:runtime/session@0.1.0#[method]session.get' \
    --async-exports 'zenoh:runtime/session@0.1.0#[method]subscription.next-sample' \
    --async-exports 'zenoh:runtime/session@0.1.0#[method]subscription.next-sample-batch' \
    --async-exports 'zenoh:runtime/session@0.1.0#[method]subscription.close' \
    --async-exports 'zenoh:runtime/session@0.1.0#[method]queryable.next-query' \
    --async-exports 'zenoh:runtime/session@0.1.0#[method]queryable.close' \
    --async-exports 'zenoh:runtime/session@0.1.0#[method]query.reply' \
    --async-exports 'zenoh:runtime/session@0.1.0#[method]query.reply-error' \
    --async-exports 'zenoh:runtime/session@0.1.0#[method]reply-stream.next-reply' \
    --async-exports 'zenoh:runtime/session@0.1.0#[method]reply-stream.close' \
    --map 'zenoh:host/websocket=../host-impl/websocket.js' >/dev/null

# ---------------------------------------------------------------------
# Milestone 8 — post-jco size optimization pass on each core wasm.
#
# Two tools, both applied to every session.core*.wasm the transpile
# produced:
#
#   * wasm-strip (wabt) drops the wasm `name` section (function/local
#     names for debugger use) and any leftover custom sections that
#     survived the Cargo `strip = "symbols"` profile flag. Small
#     absolute win (~20-50 KiB per module) but essentially free.
#
#   * wasm-opt -Oz runs binaryen's size-optimized pipeline (dead
#     code, expression simplification, function merging, local
#     coalescing, opcode reordering for better LEB128 compression).
#     The feature flags are required because cargo-component emits
#     post-MVP wasm features by default (nontrapping-float-to-int,
#     sign-ext, bulk-memory, reference-types, mutable-globals,
#     multivalue, simd). Without them wasm-opt's validator rejects.
#
# Rationale for post-jco (rather than pre-jco composed) placement:
# `wasm-strip` refuses wasm components ("wasm components are not yet
# supported in this tool"); `wasm-opt` treats components as opaque
# and no-ops. Only the split core modules that jco emits are plain
# wasm — and every byte saved on session.core3.wasm (the ~2 MiB
# main module) ships to the consumer.
# ---------------------------------------------------------------------
WASM_OPT_FEATURES=(
    --enable-bulk-memory
    --enable-nontrapping-float-to-int
    --enable-sign-ext
    --enable-multivalue
    --enable-reference-types
    --enable-mutable-globals
    --enable-simd
)

echo "[regen] post-jco wasm-strip + wasm-opt -Oz on each core wasm"
for f in "$JS_OUT"/session.core*.wasm; do
    fname=$(basename "$f")
    SZ_BEFORE=$(wc -c < "$f" | tr -d ' ')
    wasm-strip "$f"
    tmp="$f.opt-tmp"
    wasm-opt -Oz "${WASM_OPT_FEATURES[@]}" -o "$tmp" "$f"
    mv "$tmp" "$f"
    SZ_AFTER=$(wc -c < "$f" | tr -d ' ')
    GZ_AFTER=$(gzip -9 -c "$f" | wc -c | tr -d ' ')
    printf "[regen]   %-22s %10s -> %10s bytes (gzip9=%s)\n" \
        "$fname" "$SZ_BEFORE" "$SZ_AFTER" "$GZ_AFTER"
done

echo "[regen] refresh runtime/wasm"
DST_WASM="$PKG_DIR/runtime/wasm"
rm -rf "$DST_WASM"
mkdir -p "$DST_WASM"
cp -r "$JS_OUT"/. "$DST_WASM"/

# The jco --name flag gives session.js as the entry, so no rename here.
# runtime/host-impl/websocket.js is edited-in-tree (adaptation of the
# M5P5 host-impl for constructor.OPEN lookup) — do NOT overwrite it.

# M25-regen-canary — stamp the trigger-set fingerprint next to the
# regenerated wasm so `scripts/regen-canary.sh` can detect drift on
# later commits that touch patches/*.patch or wit/session.wit without
# rerunning this script. Fingerprint MUST match the algorithm in
# scripts/regen-canary.sh (sorted per-file sha256 lines, hashed
# again) or the canary will falsely fail every fresh regen. See
# docs/milestone-25-regen-canary.md.
if command -v sha256sum >/dev/null 2>&1; then
    _M25_HASHER=(sha256sum)
elif command -v shasum >/dev/null 2>&1; then
    _M25_HASHER=(shasum -a 256)
else
    echo "[regen] MISSING: neither sha256sum nor shasum on PATH — cannot stamp .baseline-hash" >&2
    exit 2
fi
_M25_HASH_FILE="$DST_WASM/.baseline-hash"
_M25_FINGERPRINT="$( {
    for p in "$REPO_ROOT"/patches/*.patch; do
        (cd "$REPO_ROOT" && "${_M25_HASHER[@]}" "patches/$(basename "$p")")
    done
    (cd "$REPO_ROOT" && "${_M25_HASHER[@]}" wit/session.wit)
} | LC_ALL=C sort | "${_M25_HASHER[@]}" | awk '{print $1}' )"
echo "$_M25_FINGERPRINT" > "$_M25_HASH_FILE"
echo "[regen] stamped .baseline-hash: $_M25_FINGERPRINT"

echo "[regen] runtime layout:"
ls -la "$DST_WASM"
echo "[regen] host-impl (unchanged, edit in place if you must):"
ls -la "$PKG_DIR/runtime/host-impl"

echo "[regen] done — commit runtime/wasm/ (including .baseline-hash) if the wasm baseline moved"
