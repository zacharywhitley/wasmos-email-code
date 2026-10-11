#!/usr/bin/env bash
# M17.11 — compose the wasi-nn-ort-mobilenet-smoke CONSUMER onto the
# composed wasi-nn-ort-webgpu PROVIDER, then apply the wasi-rs shim
# stack + terminal-null-shim + wasmcm-transpile so the Node harness
# can drive it via wasmos-browser.
#
# Cross-reference:
#   * docs/thirty-second-gap-investigation.md §10.7.1 — the two
#     blockers this script assumes are landed (Blocker 1: tester
#     export on the smoke crate; Blocker 2: terminal-null-shim).
#   * sibling recipe scripts/compose-wasi-nn-smoke.sh (M16.9 TVM lane).
#   * scripts/compose-runtime.sh --provider=wasi-nn-ort-webgpu (M17.7)
#     — produces the provider input this script consumes.
#
# ## Modes
#
# `--mode=browser` (default) — full wasmos-browser adopt pipeline:
#     wac-plug in the smoke + wasi-nn-ort provider, then wac-plug the
#     wasi-rs shim stack + terminal-null-shim, then wasmcm-transpile.
#     Output is JS-harness-shaped, exports
#     `tegmentum:wasi-nn-ort-mobilenet-smoke/tester` via a
#     custom-frame ABI. This is what the M17.11 Node+JSPI adopt bench
#     driver loads.
#
# `--mode=native` — cognition-side companion for browser-wit's
#     standalone `browser-webgpu-host` wasmtime binary. Skips the
#     wasi_stack + terminal-null-shim plugs AND the wasmcm-transpile
#     step. Reuses the compose-runtime.sh `--provider=wasi-nn-ort-mobilenet-smoke`
#     branch to produce `inflect.native.wasi-nn-ort-mobilenet.wasm`;
#     provided here for symmetry with compose-wasi-nn-smoke.sh (which
#     also exposes both modes).

set -euo pipefail

# Migrated off cargo-component to `wit-bindgen` macro + `wasm-tools component new`.
# See [[cargo-component-migration-recipe]].
. "$(dirname "$0")/lib/componentize.sh"

cd "$(dirname "$0")/.."

MODE="browser"
# Variant suffix inserted into the composed filename so per-variant
# benches (webgpu-EP vs xnnpack-EP builds of ORT) can coexist under
# `web/public/runtime/` without clobbering each other. Empty (default)
# keeps the M17.11 name `wasi-nn-ort-smoke.runtime.wasm`.
VARIANT=""
for arg in "$@"; do
    case "$arg" in
        --mode=*)    MODE="${arg#*=}" ;;
        --variant=*) VARIANT="${arg#*=}" ;;
        *) echo "unknown arg: $arg (expected --mode={browser,native} [--variant=<name>])" >&2; exit 2 ;;
    esac
done
case "$MODE" in
    browser|native) ;;
    *)
        echo "error: --mode must be one of browser, native (got '$MODE')" >&2
        exit 2
        ;;
esac

TARGET=target/wasm32-wasip1/release

WASM_CM_ROOT="${WASM_CM_ROOT:-$HOME/git/wasm-cm}"
WASMCM_TRANSPILE="${WASMCM_TRANSPILE:-$WASM_CM_ROOT/target/release/wasmcm-transpile}"
RUNTIME_GUEST_RAW="${RUNTIME_GUEST_RAW:-$WASM_CM_ROOT/target/wasm32-unknown-unknown/release/wasmcm_runtime_guest.wasm}"

# ── 1. Build the smoke consumer wasm ─────────────────────────────────
echo "==> cargo component build (wasi-nn-ort-mobilenet-smoke)"
componentize_crate wasi-nn-ort-mobilenet-smoke
SMOKE="$TARGET/wasi_nn_ort_mobilenet_smoke.wasm"
if [ ! -f "$SMOKE" ]; then
    echo "error: smoke consumer wasm missing: $SMOKE" >&2
    exit 1
fi
echo "    smoke consumer: $SMOKE ($(du -h "$SMOKE" | cut -f1))"

# Stamp the crate source sha next to the smoke wasm so
# scripts/bench-wasi-nn-ort-webgpu.sh can detect stale variants —
# same stale-variant fingerprint discipline the M16.10 TVM bench pass
# tripped over (see docs/perf-mitigation-plan.md).
SRC_SHA_HELPER="crates/wasi-nn-ort-mobilenet-smoke/scripts/compute-src-sha.sh"
if [ -x "$SRC_SHA_HELPER" ]; then
    SRC_SHA="$(bash "$SRC_SHA_HELPER")"
    printf '%s\n' "$SRC_SHA" > "$SMOKE.srcsha"
    echo "    stamped src-sha: $SRC_SHA"
fi

# ── 2. Native mode: delegate to compose-runtime.sh's smoke branch ──────
if [ "$MODE" = "native" ]; then
    echo
    echo "==> [native] delegating to scripts/compose-runtime.sh --provider=wasi-nn-ort-mobilenet-smoke"
    bash scripts/compose-runtime.sh --provider=wasi-nn-ort-mobilenet-smoke
    exit 0
fi

# ── 3. Browser mode prerequisites ────────────────────────────────────
PROVIDER="$TARGET/inflect.composed.wasi-nn-ort-webgpu.wasm"
if [ ! -f "$PROVIDER" ]; then
    echo "error: provider artifact missing: $PROVIDER" >&2
    echo "       Run scripts/compose-runtime.sh --provider=wasi-nn-ort-webgpu" >&2
    exit 1
fi

# wasi-rs shim stack must exist (produced by compose-runtime.sh or by
# the local recipe there). Reuse if present.
WASI_STACK="$TARGET/wasi_stack.wasm"
if [ ! -f "$WASI_STACK" ]; then
    echo "error: $WASI_STACK missing — run scripts/compose-runtime.sh once first" >&2
    echo "       (any provider variant is fine; the wasi_stack.wasm is the same)" >&2
    exit 1
fi

# Build the terminal-null-shim on demand. Same crate the ORT lane in
# compose-runtime.sh depends on (see docs/thirty-second-gap-investigation.md
# §10.7.1 Blocker 2 for the rationale).
echo "==> cargo component build (terminal-null-shim)"
componentize_crate terminal-null-shim
TERMINAL_SHIM="$TARGET/terminal_null_shim.wasm"
if [ ! -f "$TERMINAL_SHIM" ]; then
    echo "error: terminal-null-shim wasm missing: $TERMINAL_SHIM" >&2
    exit 1
fi
echo "    terminal-null-shim: $TERMINAL_SHIM ($(du -h "$TERMINAL_SHIM" | cut -f1))"

for f in "$WASMCM_TRANSPILE" "$RUNTIME_GUEST_RAW"; do
    if [ ! -f "$f" ]; then
        echo "error: transpile input missing: $f" >&2
        echo "       Set WASM_CM_ROOT / WASMCM_TRANSPILE / RUNTIME_GUEST_RAW to override." >&2
        exit 1
    fi
done

# ── 4. Browser mode compose ──────────────────────────────────────────
#
# Compose shape (parallel to the M16.9 TVM lane in compose-wasi-nn-smoke.sh):
#
#   wasi-nn-ort-mobilenet-smoke.wasm  (imports wasi:nn/*, exports tester#run)
#     ⇕  wasmos-compose — wasi:nn/* crossed here
#   inflect.composed.wasi-nn-ort-webgpu.wasm
#     (satisfier: exports wasi:nn/*, imports host:onnx-runtime;
#      the host:onnx-runtime import is in turn satisfied by the
#      upstream ORT-wasm runtime component from ~/git/onnxruntime-wasm)
#     ⇕  wasmos-compose — wasi-rs shim stack (satisfies wasi:cli/*, wasi:io/*,
#                                      wasi:clocks/*, wasi:filesystem/*,
#                                      wasi:random/* at @0.2.3 → @0.2.6
#                                      via semver-satisfy)
#     ⇕  wasmos-compose — terminal-null-shim (satisfies wasi:cli/terminal-*
#                                      at @0.2.3 → @0.2.6 via semver-
#                                      satisfy; without this the ORT
#                                      producer's @0.2.6 terminal-*
#                                      imports would leak to the JS
#                                      harness's wasmcm-runtime layer
#                                      which matches by exact
#                                      interface-name+version)
#     ⇕
#   wasi-nn-ort-smoke.runtime.wasm  ← the Node harness bench loads this
#
# Remaining outer imports the JS harness satisfies:
#   * wasip2:host/primitives@0.1.0 (leaf-op boundary)
#   * browser:webgpu/{gpu,types}@0.8.0 (WebGPU compute path)

# Variant suffix (e.g. `-xnnpack`) inserted before `.wasm` when set.
if [ -n "$VARIANT" ]; then
    STEM="wasi-nn-ort-${VARIANT}-smoke"
else
    STEM="wasi-nn-ort-smoke"
fi
COMPOSED="$TARGET/${STEM}.wasm"
ADOPT="$TARGET/${STEM}.runtime.wasm"
TRANSPILED="$TARGET/${STEM}.runtime.transpiled.wasm"

# plan-v1 compose (tasks #1164 + #1171 + #1172). Fuses smoke +
# ORT provider stack + wasi_stack + terminal-null-shim into the
# adopt artifact in one submit-plan.
# shellcheck source=./lib/plan-compose.sh
. "$(dirname "$0")/lib/plan-compose.sh"
plan_compose_pair \
    --package "cognition:${STEM}-adopt@0.1.0" \
    --smoke "$SMOKE" \
    --plug provider="$PROVIDER" \
    --plug wasi-stack="$WASI_STACK" \
    --plug terminal-null="$TERMINAL_SHIM" \
    --output "$ADOPT"
echo "    wrote $ADOPT ($(du -h "$ADOPT" | cut -f1))"
# Preserve the pre-shim composed intermediate for historical
# callers — after plan-v1 the pre-shim and full-plug outputs are
# effectively the same wire artifact under wasmos-compose.
cp -f "$ADOPT" "$COMPOSED"

# Sanity: the composed artifact should only import
# browser:webgpu/* + wasip2:host/primitives. Any other wasi:* import
# means the shim stack didn't cover something and the harness will
# fail on registerHostProvider.
echo "==> [browser] remaining imports:"
wasm-tools component wit "$ADOPT" | grep -E "^  import" || true

UNEXPECTED=$(wasm-tools component wit "$ADOPT" | grep -E "^  import wasi:" || true)
if [ -n "$UNEXPECTED" ]; then
    echo "warning: wasi:* imports remain — the shim + terminal-null-shim should have covered these:" >&2
    printf '%s\n' "$UNEXPECTED" >&2
fi

echo "==> [browser] wasmcm-transpile"
"$WASMCM_TRANSPILE" \
    "$ADOPT" \
    "$TRANSPILED" \
    --runtime-guest "$RUNTIME_GUEST_RAW"
echo "    wrote $TRANSPILED ($(du -h "$TRANSPILED" | cut -f1))"

# Publish alongside the sibling adopt artifacts. The Node harness
# reads from web/public/runtime/ via a fetch() shim.
PUBLIC_RUNTIME="web/public/runtime"
mkdir -p "$PUBLIC_RUNTIME"
cp -f "$ADOPT" "$PUBLIC_RUNTIME/$(basename "$ADOPT")"
cp -f "$TRANSPILED" "$PUBLIC_RUNTIME/$(basename "$TRANSPILED")"
echo "    published $PUBLIC_RUNTIME/$(basename "$ADOPT")"
echo "    published $PUBLIC_RUNTIME/$(basename "$TRANSPILED")"

# Per-provider pin manifest (see scripts/lib/runtime-pin-manifest.sh
# rationale + docs/option-e-multi-repo-baseline.md §4).
# shellcheck source=./lib/runtime-pin-manifest.sh
. "$(dirname "$0")/lib/runtime-pin-manifest.sh"
_pub_adopt="$PUBLIC_RUNTIME/$(basename "$ADOPT")"
_pub_pin="$PUBLIC_RUNTIME/$(basename "$ADOPT" .wasm).pin.json"
PIN_MANIFEST_PATH="$_pub_pin" \
    PIN_MANIFEST_ARTIFACT="$_pub_adopt" \
    write_pin_manifest

echo
echo "done."
