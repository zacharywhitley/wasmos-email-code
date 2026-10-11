#!/usr/bin/env bash
# Option E Deployment Phase 1.1 — Build-time wit-js-bindgen transpile
# of the ORT adopt component.
#
# Consumes `web/public/runtime/wasi-nn-ort-smoke.runtime.wasm` (the
# fully-shimmed composed artifact produced by
# `scripts/compose-wasi-nn-ort-smoke.sh`) and emits a self-contained
# JS module at `web/public/runtime/wasi-nn-ort-smoke.adopt.transpiled.mjs`
# via the Option E Phase 2c transpile pipeline (base64-embeds every
# core module, chains the `WebAssembly.instantiate` calls, JSPI-wraps
# imports listed in `--async-imports`, exposes the top-level exports
# as JS async functions).
#
# This is the transpile-path alternative to the wasmcm-runtime-guest
# interpreter path the existing `wasi-nn-ort-smoke.adopt.transpiled.wasm`
# (note: DIFFERENT artifact) targets. See
# `docs/wasmcm-interpreter-replacement-option-e-deployment-phase1.md`
# for the deployment story + attribution notes.
#
# ## Pin
#
# Requires `wit-js-bindgen` built from
# github.com/tegmentum/wit-js-bindgen main @ 1759c3d35ed3 (or later —
# the load-bearing surface is the Phase 2k `--async-imports` flag which
# lands at 6d889b3, PLUS the 2c transpile subcommand). Override with
# `WIT_JS_BINDGEN=/path/to/wit-js-bindgen`; otherwise defaults to the
# release binary under `~/git/wit-js-bindgen/target/release/`.
#
# ## Async-imports rationale
#
# The outer imports of `wasi-nn-ort-smoke.runtime.wasm` are:
#   * browser:webgpu/gpu@0.8.0    — WebGPU compute surface
#   * browser:webgpu/types@0.8.0  — types-only (no functions)
#   * wasip2:host/primitives@0.1.0 — WASI primitives
#
# Per web/src/runtime/webgpu-host-impl.js §"Async surfaces": `request-
# adapter`, `adapter.request-device`, `buffer.map-async`, `device.on-
# submitted-work-done` are declared sync in the WIT but the JS impls
# return Promises (the underlying WebGPU JS API is async). Passing
# `--async-imports=browser:webgpu/gpu@0.8.0` matches every method +
# constructor + static in that interface via interface-wildcard, so
# every async JS impl in webgpu-host-impl.js is JSPI-wrapped
# (`new WebAssembly.Suspending(async (...args) => { ... })`) and the
# wasm caller correctly suspends for each Promise.
#
# wasip2:host/primitives is sync-only on both sides — no JSPI wrap
# needed. Not listed in --async-imports.

set -euo pipefail

cd "$(dirname "$0")/.."

# ── Resolve wit-js-bindgen binary ────────────────────────────────────
WIT_JS_BINDGEN="${WIT_JS_BINDGEN:-$HOME/git/wit-js-bindgen/target/release/wit-js-bindgen}"
if [ ! -x "$WIT_JS_BINDGEN" ]; then
    echo "error: wit-js-bindgen binary missing or not executable: $WIT_JS_BINDGEN" >&2
    echo "       Build with:" >&2
    echo "         (cd ~/git/wit-js-bindgen && cargo build --release --bin wit-js-bindgen)" >&2
    echo "       Or set WIT_JS_BINDGEN=/path/to/wit-js-bindgen." >&2
    exit 1
fi

# Pin check — the load-bearing feature is --async-imports on `transpile`.
# Fail loud if the binary predates 6d889b3 (Phase 2k.1).
if ! "$WIT_JS_BINDGEN" transpile --help 2>&1 | grep -q "async-imports"; then
    echo "error: wit-js-bindgen binary at $WIT_JS_BINDGEN predates Phase 2k.1" >&2
    echo "       (--async-imports flag missing on the transpile subcommand)." >&2
    echo "       Rebuild from wit-js-bindgen main @ 1759c3d or later:" >&2
    echo "         (cd ~/git/wit-js-bindgen && git pull && cargo build --release --bin wit-js-bindgen)" >&2
    exit 1
fi

# ── SHA pin check ────────────────────────────────────────────────────
# wit-js-bindgen is peer's active-WIP repo (batch 22/23 runtime fixups,
# etc). Without a pin, this script picks up whatever's currently
# checked out — leading to silent behavior changes between sessions
# (e.g. `Cannot convert undefined to a BigInt` regression when HEAD
# advanced from 4232ce42 → 198a9c77 mid-session on 2026-08-25). Enforce
# that the currently-built binary matches the last-known-good pin
# (updated by cognition commits like `chore(adopt/option-e): re-pin to
# wit-js-bindgen <sha>`). Override via env for pin bumps.
#
# `WIT_JS_BINDGEN_AUTO_CHECKOUT=1` auto-checks-out the pin AND rebuilds
# — useful for one-shot bench runs where drift is expected but the
# rebuild is welcome. Default is refuse-to-run so pin drift is loud.
WIT_JS_BINDGEN_SHA_PIN="${WIT_JS_BINDGEN_SHA_PIN:-1a3d87a}"
WIT_JS_BINDGEN_REPO="${WIT_JS_BINDGEN_REPO:-$HOME/git/wit-js-bindgen}"
if [ -d "$WIT_JS_BINDGEN_REPO/.git" ]; then
    ACTUAL_SHA="$(git -C "$WIT_JS_BINDGEN_REPO" rev-parse HEAD 2>/dev/null | cut -c1-7)"
    PIN_SHA="$(git -C "$WIT_JS_BINDGEN_REPO" rev-parse "$WIT_JS_BINDGEN_SHA_PIN" 2>/dev/null | cut -c1-7 || echo "$WIT_JS_BINDGEN_SHA_PIN")"
    if [ "$ACTUAL_SHA" != "$PIN_SHA" ]; then
        if [ "${WIT_JS_BINDGEN_AUTO_CHECKOUT:-0}" = "1" ]; then
            echo "==> wit-js-bindgen drift: $ACTUAL_SHA vs pin $PIN_SHA — auto-checkout enabled" >&2
            ( cd "$WIT_JS_BINDGEN_REPO" && git checkout "$WIT_JS_BINDGEN_SHA_PIN" && \
              cargo build --release --bin wit-js-bindgen ) >&2 || {
                echo "error: auto-checkout/rebuild failed" >&2; exit 1;
            }
        else
            echo "error: wit-js-bindgen HEAD ($ACTUAL_SHA) does not match pin ($PIN_SHA)" >&2
            echo "       Option E's transpile output is sensitive to wit-js-bindgen SHA;" >&2
            echo "       silent drift produces regressions like the 2026-08-25 BigInt throw." >&2
            echo "       To use the pinned SHA:" >&2
            echo "         (cd $WIT_JS_BINDGEN_REPO && git checkout $WIT_JS_BINDGEN_SHA_PIN && \\" >&2
            echo "          cargo build --release --bin wit-js-bindgen)" >&2
            echo "       Or set WIT_JS_BINDGEN_AUTO_CHECKOUT=1 to do that automatically." >&2
            echo "       Or override with WIT_JS_BINDGEN_SHA_PIN=<sha> to bump the pin." >&2
            exit 1
        fi
    fi
    echo "==> wit-js-bindgen pin OK: $ACTUAL_SHA" >&2
    WIT_JS_BINDGEN_PIN_STAMP="$ACTUAL_SHA"
else
    echo "warn: $WIT_JS_BINDGEN_REPO is not a git checkout — cannot verify pin" >&2
    WIT_JS_BINDGEN_PIN_STAMP="unknown-not-a-git-checkout"
fi

# ── Locate the composed adopt artifact ───────────────────────────────
PUBLIC_RUNTIME="web/public/runtime"
ADOPT="$PUBLIC_RUNTIME/wasi-nn-ort-smoke.runtime.wasm"
if [ ! -f "$ADOPT" ]; then
    echo "error: composed adopt artifact missing: $ADOPT" >&2
    echo "       Build it first:" >&2
    echo "         bash scripts/compose-wasi-nn-ort-smoke.sh" >&2
    exit 1
fi

# ── Transpile ────────────────────────────────────────────────────────
OUT="$PUBLIC_RUNTIME/wasi-nn-ort-smoke.adopt.transpiled.mjs"
echo "==> wit-js-bindgen transpile"
echo "    input:  $ADOPT ($(du -h "$ADOPT" | cut -f1))"
echo "    output: $OUT"
echo "    binary: $WIT_JS_BINDGEN"
echo "    async-imports: browser:webgpu/gpu@0.8.0"

"$WIT_JS_BINDGEN" transpile \
    "$ADOPT" \
    --async-imports=browser:webgpu/gpu@0.8.0 \
    -o "$OUT"

echo "    wrote $OUT ($(du -h "$OUT" | cut -f1))"

# ── Verify structural well-formedness ────────────────────────────────
#
# The transpile output is a UTF-8 `.mjs` that base64-embeds every core
# module + chains their instantiate() calls. We can't fully validate
# it without instantiating (which requires the full imports bag), but
# a few cheap checks catch regressions in the emitter:
#   1. The JSPI availability guard MUST be present (--async-imports
#      was supplied) — proves the flag propagated to the transpile
#      code path (Phase 2k.1).
#   2. The `instantiate` export MUST be present and async.
#   3. The tester export MUST be present under the WIT namespace.
#   4. At least one JSPI wrap MUST be emitted on browser:webgpu/gpu
#      (proves the interface-wildcard match fired).
echo
echo "==> structural verification"

if ! grep -q "requires WebAssembly.Suspending" "$OUT"; then
    echo "error: transpile output missing JSPI availability guard" >&2
    echo "       (--async-imports=browser:webgpu/gpu@0.8.0 did not propagate)" >&2
    exit 1
fi
echo "    [ok] JSPI availability guard present"

if ! grep -q "^export async function instantiate" "$OUT"; then
    echo "error: transpile output missing 'export async function instantiate' entry point" >&2
    exit 1
fi
echo "    [ok] instantiate() async entry point present"

if ! grep -q "tegmentum:wasi-nn-ort-mobilenet-smoke/tester" "$OUT"; then
    echo "error: transpile output missing tester export" >&2
    exit 1
fi
echo "    [ok] tester export present"

JSPI_WRAP_COUNT=$(grep -c 'new WebAssembly.Suspending(async' "$OUT" || true)
if [ "$JSPI_WRAP_COUNT" -lt 10 ]; then
    echo "error: transpile output has only $JSPI_WRAP_COUNT JSPI wraps (expected >=10 for browser:webgpu/gpu)" >&2
    exit 1
fi
echo "    [ok] $JSPI_WRAP_COUNT JSPI-wrapped imports on browser:webgpu/gpu@0.8.0"

# Node parse-check — cheap way to prove the emitted JS parses. The
# `--check` flag validates syntax without executing.
if command -v node >/dev/null 2>&1; then
    if ! node --check "$OUT" 2>/dev/null; then
        echo "error: transpile output is not parseable JavaScript" >&2
        echo "       run 'node --check $OUT' for the diagnostic" >&2
        exit 1
    fi
    echo "    [ok] parseable by node --check"
fi

# ── Stamp the pin for provenance ─────────────────────────────────────
#
# Recorded next to the artifact so the bench harness + docs can prove
# which wit-js-bindgen SHA produced the transpile output. Mirrors the
# src-sha stamping compose-wasi-nn-ort-smoke.sh does for the smoke
# consumer wasm.
PIN_SHA=""
if [ -d "$HOME/git/wit-js-bindgen/.git" ]; then
    PIN_SHA="$(git -C "$HOME/git/wit-js-bindgen" rev-parse HEAD 2>/dev/null || echo unknown)"
fi
STAMP="$OUT.pin"
{
    echo "wit-js-bindgen: ${PIN_SHA:-unknown}"
    echo "wit-js-bindgen-sha-pin: ${WIT_JS_BINDGEN_SHA_PIN}"
    echo "wit-js-bindgen-pin-verified: ${WIT_JS_BINDGEN_PIN_STAMP:-unknown}"
    echo "generated-at: $(date -u +%Y-%m-%dT%H:%M:%SZ)"
    echo "input-sha256: $(shasum -a 256 "$ADOPT" | awk '{print $1}')"
    echo "output-sha256: $(shasum -a 256 "$OUT" | awk '{print $1}')"
    echo "async-imports: browser:webgpu/gpu@0.8.0"
} > "$STAMP"
echo "    stamped provenance: $STAMP"

echo
echo "done."
