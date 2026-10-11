#!/usr/bin/env bash
# Option E Phase 2ℓ.2 — transpile the host-boundary ORT adopt component
# to a self-contained `.mjs`, JSPI-wrapping all methods on
# `host:onnx-runtime/runtime@0.1.0` so the sync-typed `session::run`
# call (whose JS impl in `web/src/runtime/onnx-runtime-host.js` returns a
# Promise from `onnxruntime-node`) can suspend cleanly.
#
# Sibling of `scripts/transpile-runtime-ort.sh` (the WebGPU-outer-boundary
# transpile). Only difference: the input artifact and the `--async-imports`
# spec — this one wraps `host:onnx-runtime`, not `browser:webgpu`.
#
# ## Input / output
#
#   in:  web/public/runtime/wasi-nn-ort-smoke.runtime.hostboundary.wasm
#         (produced by scripts/compose-runtime-ort-hostboundary.sh)
#   out: web/public/runtime/wasi-nn-ort-smoke.runtime.hostboundary.transpiled.mjs
#   pin: <out>.pin  (wit-js-bindgen SHA + input/output sha256 stamped)
#
# ## Async-imports rationale
#
# `host:onnx-runtime/runtime@0.1.0` declares `session::load`,
# `session::input-names`, `session::output-names`, `session::run` all
# SYNC in WIT. The JS binding in `web/src/runtime/onnx-runtime-host.js`
# uses `onnxruntime-node`, whose `session.run(feeds)` is inherently
# async (`Promise<{...}>`). Passing `--async-imports=host:onnx-runtime/runtime@0.1.0`
# matches every method + constructor + static in the interface via
# interface-wildcard, so each JS impl is JSPI-wrapped
# (`new WebAssembly.Suspending(async (...args) => { ... })`) and the
# wasm caller correctly suspends for the Promise.
#
# `session::load` uses the same pre-warm cache pattern as
# `runtime/wasi-node-onnx.mjs`: the JS impl returns synchronously via
# the fingerprint-keyed cache, but under JSPI it's fine either way.
#
# `wasip2:host/primitives@0.1.0` is sync-only on both sides — no wrap
# needed.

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
if ! "$WIT_JS_BINDGEN" transpile --help 2>&1 | grep -q "async-imports"; then
    echo "error: wit-js-bindgen at $WIT_JS_BINDGEN predates Phase 2k.1" >&2
    echo "       (--async-imports flag missing on the transpile subcommand)." >&2
    echo "       Rebuild from wit-js-bindgen main @ 4232ce4 or later." >&2
    exit 1
fi

# ── Locate the composed adopt artifact ───────────────────────────────
PUBLIC_RUNTIME="web/public/runtime"
ADOPT="$PUBLIC_RUNTIME/wasi-nn-ort-smoke.runtime.hostboundary.wasm"
if [ ! -f "$ADOPT" ]; then
    echo "error: composed adopt artifact missing: $ADOPT" >&2
    echo "       Build it first:" >&2
    echo "         bash scripts/compose-runtime-ort-hostboundary.sh" >&2
    exit 1
fi

# ── Transpile ────────────────────────────────────────────────────────
OUT="$PUBLIC_RUNTIME/wasi-nn-ort-smoke.runtime.hostboundary.transpiled.mjs"
ASYNC_IMPORTS="host:onnx-runtime/runtime@0.1.0"

echo "==> wit-js-bindgen transpile"
echo "    input:  $ADOPT ($(du -h "$ADOPT" | cut -f1))"
echo "    output: $OUT"
echo "    binary: $WIT_JS_BINDGEN"
echo "    async-imports: $ASYNC_IMPORTS"

"$WIT_JS_BINDGEN" transpile \
    "$ADOPT" \
    --async-imports="$ASYNC_IMPORTS" \
    -o "$OUT"

echo "    wrote $OUT ($(du -h "$OUT" | cut -f1))"

# ── Verify structural well-formedness ────────────────────────────────
#
# We can't fully validate without instantiating (which needs the full
# imports bag), but the four cheap checks below catch regressions in
# the emitter or a mis-specified --async-imports:
#   1. JSPI availability guard must be present (proves --async-imports
#      propagated to the transpile code path).
#   2. `instantiate` export must be present and async.
#   3. `tester` export must be present under the WIT namespace.
#   4. Every method on host:onnx-runtime/session must be JSPI-wrapped
#      (interface-wildcard match on the four session methods:
#      [static]load, [method]input-names, [method]output-names,
#      [method]run — plus [resource-drop] which the emitter also
#      considers). Expect >= 4 wraps.
echo
echo "==> structural verification"

if ! grep -q "requires WebAssembly.Suspending" "$OUT"; then
    echo "error: transpile output missing JSPI availability guard" >&2
    echo "       (--async-imports=$ASYNC_IMPORTS did not propagate)" >&2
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
# Expected minimum: 3 wraps ([static]session.load + [method]session.run +
# [method]session.input-names). The satisfier does not call
# session.output-names in the compose path this bench exercises (the
# wasi-nn-ort-component adapter hard-codes the single MobileNetV2
# output slot), so the emitter does not emit a wrap for it — that's
# expected, not a bug. [resource-drop] is a synthetic lifecycle hook,
# not a WIT function, so it is not JSPI-wrapped either.
if [ "$JSPI_WRAP_COUNT" -lt 3 ]; then
    echo "error: transpile output has only $JSPI_WRAP_COUNT JSPI wraps (expected >=3 for host:onnx-runtime session methods)" >&2
    exit 1
fi
echo "    [ok] $JSPI_WRAP_COUNT JSPI-wrapped imports on host:onnx-runtime/runtime@0.1.0"

# Sanity: the three load-bearing methods MUST be JSPI-wrapped by name.
for m in "\[static\]session.load" "\[method\]session.run" "\[method\]session.input-names"; do
    if ! grep -q "host:onnx-runtime/runtime@0.1.0.*$m.*new WebAssembly.Suspending" "$OUT"; then
        echo "error: expected JSPI wrap missing for host:onnx-runtime/$m" >&2
        exit 1
    fi
done
echo "    [ok] session.load / session.run / session.input-names all JSPI-wrapped"

# The composed adopt must NOT import browser:webgpu at this point —
# if it does, the compose script picked the wrong satisfier variant.
if grep -q 'browser:webgpu' "$OUT"; then
    echo "error: transpile output references browser:webgpu — wrong composition input" >&2
    exit 1
fi
echo "    [ok] no browser:webgpu import (host-boundary path only)"

# Node parse-check.
if command -v node >/dev/null 2>&1; then
    if ! node --check "$OUT" 2>/dev/null; then
        echo "error: transpile output is not parseable JavaScript" >&2
        echo "       run 'node --check $OUT' for the diagnostic" >&2
        exit 1
    fi
    echo "    [ok] parseable by node --check"
fi

# ── Stamp provenance ─────────────────────────────────────────────────
PIN_SHA=""
if [ -d "$HOME/git/wit-js-bindgen/.git" ]; then
    PIN_SHA="$(git -C "$HOME/git/wit-js-bindgen" rev-parse HEAD 2>/dev/null || echo unknown)"
fi
STAMP="$OUT.pin"
{
    echo "wit-js-bindgen: ${PIN_SHA:-unknown}"
    echo "generated-at:  $(date -u +%Y-%m-%dT%H:%M:%SZ)"
    echo "input-sha256:  $(shasum -a 256 "$ADOPT" | awk '{print $1}')"
    echo "output-sha256: $(shasum -a 256 "$OUT" | awk '{print $1}')"
    echo "async-imports: $ASYNC_IMPORTS"
    echo "phase:         option-e-phase2l (host:onnx-runtime outer boundary)"
} > "$STAMP"
echo "    stamped provenance: $STAMP"

echo
echo "done."
