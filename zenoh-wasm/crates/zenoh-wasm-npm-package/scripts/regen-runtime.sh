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
#
# M26-canary-cache. This script now defends against a cargo
# incremental-cache bug that produced byte-identical wasm after
# patches/*.patch changed (see docs/milestone-26-canary-cache.md and
# the block near line 135 for the failure mode). Two behaviors:
#
#   * Default (no flag): before touching cargo, compute the trigger-
#     set fingerprint (patches + wit/session.wit) and compare to the
#     stored one under runtime/wasm/.baseline-hash. On drift, wipe
#     `crates/zenoh-wasm-session-component/target/wasm32-wasip1/
#     release/*.wasm` and `target/npm-package/js-out` so cargo relinks
#     and jco re-transpiles from scratch.
#   * `--clean`: instead of the targeted wipe, remove the whole
#     session-component `target/` directory (also drops the incremental
#     `.fingerprint/` + `deps/*.rlib` caches) and the composed
#     npm-package output. Slow (~5 min) but the last-resort escape
#     hatch if the fast wipe still yields byte-identical output.

set -Eeuo pipefail
PKG_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
REPO_ROOT="$(cd "$PKG_DIR/../.." && pwd)"

# M26-canary-cache — CLI flag parsing.
#
#   --clean  Force full cargo-target wipe on the session-component (and
#            npm-package/js-out) before rebuilding. Slow (full recompile
#            of the ~500-crate upstream/zenoh tree, ~5 min on a warm
#            machine) but bit-exact — the escape hatch when the default
#            fingerprint-drift wipe (session wasm + js-out) does not
#            suffice, e.g. when a suspected incremental-cache bug in
#            cargo/rustc has produced a bad .rlib deep in the dep graph.
#
# The default fast-path (below) already wipes on trigger-set drift, so
# --clean is a last-resort override; a normal `npm run regen` should
# never need it. See docs/milestone-26-canary-cache.md.
FORCE_CLEAN=0
for arg in "$@"; do
    case "$arg" in
        --clean)
            FORCE_CLEAN=1
            ;;
        -h|--help)
            cat <<USAGE
usage: regen-runtime.sh [--clean]

  --clean  Full cargo-target wipe on the session-component before
           rebuilding. Use when a suspected incremental-cache bug in
           cargo has produced byte-identical wasm despite a genuine
           source change. Default behavior is a lighter wipe of just
           the session-component wasm output + js-out, triggered
           automatically when the trigger-set fingerprint has drifted
           since the last regen.
USAGE
            exit 0
            ;;
        *)
            echo "[regen] unknown argument: $arg" >&2
            echo "[regen] see: $0 --help" >&2
            exit 2
            ;;
    esac
done

echo "[regen] repo root: $REPO_ROOT"
echo "[regen] package:   $PKG_DIR"
if [[ "$FORCE_CLEAN" -eq 1 ]]; then
    echo "[regen] mode:      --clean (full cargo-target wipe)"
fi

for tool in cargo cargo-component wasm-tools wac wasm-strip wasm-opt; do
    command -v "$tool" >/dev/null 2>&1 || { echo "MISSING: $tool" >&2; exit 2; }
done
if command -v jco >/dev/null 2>&1; then
    JCO_CMD=(jco)
else
    JCO_CMD=(npx --yes @bytecodealliance/jco)
fi

# M26-canary-cache — hash-tool discovery (used by both the pre-build
# drift check below and the post-build .baseline-hash stamp near the
# end of this script). Same algorithm as scripts/regen-canary.sh — a
# manifest of `<sha256>  <path>` lines, sorted, hashed again.
if command -v sha256sum >/dev/null 2>&1; then
    _M26_HASHER=(sha256sum)
elif command -v shasum >/dev/null 2>&1; then
    _M26_HASHER=(shasum -a 256)
else
    echo "[regen] MISSING: neither sha256sum nor shasum on PATH" >&2
    exit 2
fi

_m26_compute_trigger_fingerprint() {
    {
        for _p in "$REPO_ROOT"/patches/*.patch; do
            (cd "$REPO_ROOT" && "${_M26_HASHER[@]}" "patches/$(basename "$_p")")
        done
        (cd "$REPO_ROOT" && "${_M26_HASHER[@]}" wit/session.wit)
    } | LC_ALL=C sort | "${_M26_HASHER[@]}" | awk '{print $1}'
}

# Patch chain canary — patch 0019 introduces external_link_registry
if ! grep -q "external_link_registry" "$REPO_ROOT/upstream/zenoh/zenoh/src/api/builders/session.rs" 2>/dev/null; then
    echo "[regen] patches 0001..0019 not applied" >&2
    exit 3
fi

WS_BROWSER_WASM="$REPO_ROOT/crates/zenoh-wasm-link-ws-browser-component/target/wasm32-wasip1/release/zenoh_wasm_link_ws_browser_component.wasm"
SESSION_WASM="$REPO_ROOT/crates/zenoh-wasm-session-component/target/wasm32-wasip1/release/zenoh_wasm_session_component.wasm"
SESSION_TARGET_DIR="$REPO_ROOT/crates/zenoh-wasm-session-component/target"
COMPOSED_DIR="$REPO_ROOT/target/npm-package"

# M26-canary-cache — drift-detection wipe.
#
# Root cause. Cargo's incremental cache tracks source-file mtime + a
# content hash of Rust inputs, but has no notion of the
# patches/*.patch files that this repo applies onto upstream/zenoh.
# When a patch is edited or added, `scripts/apply-patches.sh` rewrites
# the corresponding upstream .rs source in place, and cargo *usually*
# notices; but at least once (M25-shard-cap-config, patch 0037) the
# incremental fingerprint concluded the artifact was still valid and
# reused a pre-patch .rlib deep in the dep graph. The composed wasm
# came out byte-identical to the previous baseline, the .baseline-hash
# stamp still flipped (because we compute it from the patch files, not
# the wasm bytes), and session.open then failed at runtime with a
# WIT-schema-mismatch error the moment the transpiled JS talked to
# guest bytes generated from a different rustc invocation than the
# tests expected.
#
# The observed workaround was to wipe
# `crates/zenoh-wasm-session-component/target/wasm32-wasip1/release/*.wasm`
# and `target/npm-package/js-out` and re-run. This block automates
# that: read the previously-stamped fingerprint from
# `runtime/wasm/.baseline-hash`, recompute it now, and if they diverge
# wipe just enough state to force a genuine rebuild — the session
# component's release wasm (so the `[[ ! -f "$SESSION_WASM" ]]` guard
# below falls through to cargo) plus js-out (so jco re-transpiles
# from scratch).
#
# The wipe is scoped to the session component because ws-browser has
# no upstream/zenoh path deps (see its Cargo.toml — no `zenoh*` under
# `[dependencies]`); patches cannot invalidate its artifact through
# the same failure mode.
#
# --clean escalates from "wipe the release .wasm" to "wipe the whole
# cargo target directory" (which also drops the incremental
# fingerprints under `.fingerprint/` and the .rlib artifacts under
# `deps/`). This is the escape hatch when the fast wipe still yields
# byte-identical output.
DST_WASM="$PKG_DIR/runtime/wasm"
_M26_HASH_FILE="$DST_WASM/.baseline-hash"
_M26_CURRENT_FP="$(_m26_compute_trigger_fingerprint)"
_M26_STORED_FP=""
if [[ -f "$_M26_HASH_FILE" ]]; then
    _M26_STORED_FP="$(awk 'NF{print $1; exit}' "$_M26_HASH_FILE")"
fi
_M26_DRIFTED=0
if [[ "$_M26_CURRENT_FP" != "$_M26_STORED_FP" ]]; then
    _M26_DRIFTED=1
    echo "[regen] trigger-set fingerprint drifted since last regen"
    echo "[regen]   stored:  ${_M26_STORED_FP:-<none>}"
    echo "[regen]   current: $_M26_CURRENT_FP"
fi

if [[ "$FORCE_CLEAN" -eq 1 ]]; then
    echo "[regen] --clean: wiping session-component cargo target + composed npm output"
    rm -rf "$SESSION_TARGET_DIR"
    rm -rf "$COMPOSED_DIR"
elif [[ "$_M26_DRIFTED" -eq 1 ]]; then
    echo "[regen] wiping stale session wasm + js-out to force a fresh cargo relink"
    # Only the .wasm outputs — cargo will still find its incremental
    # fingerprints and dep artifacts, but the missing output file
    # forces at least a re-link (and, if the fingerprints have moved,
    # a recompile of the affected crates).
    rm -f "$SESSION_TARGET_DIR/wasm32-wasip1/release/"*.wasm 2>/dev/null || true
    rm -rf "$COMPOSED_DIR/js-out"
fi

mkdir -p "$COMPOSED_DIR"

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

COMPOSED_WASM="$COMPOSED_DIR/session-ws.wasm"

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
# $DST_WASM was defined earlier for the M26 drift check.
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
#
# M26-canary-cache — the fingerprint helper is defined near the top of
# this script (single source of truth used both by the pre-build
# drift check and this stamp).
_M25_FINGERPRINT="$(_m26_compute_trigger_fingerprint)"
echo "$_M25_FINGERPRINT" > "$_M26_HASH_FILE"
echo "[regen] stamped .baseline-hash: $_M25_FINGERPRINT"

echo "[regen] runtime layout:"
ls -la "$DST_WASM"
echo "[regen] host-impl (unchanged, edit in place if you must):"
ls -la "$PKG_DIR/runtime/host-impl"

echo "[regen] done — commit runtime/wasm/ (including .baseline-hash) if the wasm baseline moved"
