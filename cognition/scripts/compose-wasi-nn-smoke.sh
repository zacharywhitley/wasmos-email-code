#!/usr/bin/env bash
# M16.9 — compose the wasi-nn-vits-smoke CONSUMER onto the composed
# wasi-nn-tvm-webgpu PROVIDER, then apply the wasi-rs shim stack and
# wasmcm-transpile so the Node harness can drive it via wasmos-browser.
#
# Cross-reference: docs/milestone-16-plan.md §9; sibling recipes at
# scripts/compose-runtime.sh (M13/M14/M16.7).
#
# ## Modes
#
# The script produces two families of composed artifacts:
#
#   * `--mode=browser` (default) — full wasmos-browser adopt pipeline:
#     wac-plug in the smoke + wasi-nn provider, then wac-plug the
#     wasi-rs shim stack (`wasi_stack.wasm`) satisfying every wasi:*
#     surface via `wasip2:host/primitives@0.1.0`, then wasmcm-transpile.
#     Output artifact is JS-harness-shaped, exports
#     `tegmentum:wasi-nn-vits-smoke/tester` via a custom-frame ABI.
#
#   * `--mode=native` — cognition-side companion for browser-wit's
#     M18.9 regression (see `browser-webgpu-host/M18_9_REGRESSION.md`).
#     Skips the wasi_stack.wasm plug AND the wasmcm-transpile step —
#     leaves the composed artifact importing standard wasi:*@0.2.3 +
#     browser:webgpu/*@0.8.0, exporting wasi:cli/run@0.2.3 (which the
#     M18.9-A wasi-nn-vits-smoke crate declares alongside `tester`).
#     Output is a wasi:cli/command-shaped component wasmtime-wasi
#     satisfies natively, runnable directly under
#     `browser-webgpu-host` for byte-parity regression.
#
# ## Variants
#
# Each mode produces two composed artifacts by default (hybrid + full).
# Pass `--variant=hybrid` or `--variant=full` to build just one.

set -euo pipefail

# Migrated off cargo-component to `wit-bindgen` macro + `wasm-tools component new`.
# See [[cargo-component-migration-recipe]].
. "$(dirname "$0")/lib/componentize.sh"

cd "$(dirname "$0")/.."

VARIANT_FILTER=""
MODE="browser"
for arg in "$@"; do
    case "$arg" in
        --variant=*) VARIANT_FILTER="${arg#*=}" ;;
        --mode=*) MODE="${arg#*=}" ;;
        *) echo "unknown arg: $arg (expected --variant={hybrid,full} or --mode={browser,native})" >&2; exit 2 ;;
    esac
done
case "$VARIANT_FILTER" in
    ""|hybrid|full) ;;
    *)
        echo "error: --variant must be one of hybrid, full (got '$VARIANT_FILTER')" >&2
        exit 2
        ;;
esac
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
echo "==> cargo component build (wasi-nn-vits-smoke)"
componentize_crate wasi-nn-vits-smoke
SMOKE="$TARGET/wasi_nn_vits_smoke.wasm"
if [ ! -f "$SMOKE" ]; then
    echo "error: smoke consumer wasm missing: $SMOKE" >&2
    exit 1
fi
echo "    smoke consumer: $SMOKE ($(du -h "$SMOKE" | cut -f1))"

# ── 2. Prerequisite checks (mode-dependent) ──────────────────────────
if [ "$MODE" = "browser" ]; then
    # wasi-rs shim stack must exist (produced by compose-runtime.sh
    # or by the local recipe below). Reuse if present.
    WASI_STACK="$TARGET/wasi_stack.wasm"
    if [ ! -f "$WASI_STACK" ]; then
        echo "error: $WASI_STACK missing — run scripts/compose-runtime.sh once first" >&2
        echo "       (any provider variant is fine; the wasi_stack.wasm is the same)" >&2
        exit 1
    fi

    # wasmcm-transpile prereqs.
    for f in "$WASMCM_TRANSPILE" "$RUNTIME_GUEST_RAW"; do
        if [ ! -f "$f" ]; then
            echo "error: transpile input missing: $f" >&2
            echo "       Set WASM_CM_ROOT / WASMCM_TRANSPILE / RUNTIME_GUEST_RAW to override." >&2
            exit 1
        fi
    done
fi

# ── 3. Per-variant compose loop ──────────────────────────────────────
compose_variant_browser() {
    local variant="$1"
    # 2026-09-27 naming update: compose-runtime.sh emits
    # `inflect.runtime.wasi-nn-tvm-webgpu[-full].wasm` (wasi-stack-
    # applied variant, ready to plug against a smoke).  The earlier
    # `inflect.adopt.*` naming from the pre-adopt-mode flow was
    # retired when adopt-mode became the default path.
    local provider="$TARGET/inflect.runtime.wasi-nn-tvm-webgpu"
    if [ "$variant" = "full" ]; then
        provider="${provider}-full.wasm"
    else
        provider="${provider}.wasm"
    fi
    if [ ! -f "$provider" ]; then
        echo "error: provider artifact missing: $provider" >&2
        echo "       Run scripts/compose-runtime.sh --provider=wasi-nn-tvm-webgpu${variant:+-$variant}" >&2
        return 1
    fi

    local composed="$TARGET/wasi-nn-smoke-${variant}.wasm"
    local adopt="$TARGET/wasi-nn-smoke-${variant}.runtime.wasm"
    local transpiled="$TARGET/wasi-nn-smoke-${variant}.adopt.transpiled.wasm"

    # plan-v1 compose (task #1164 Category B). Task #1171 handles
    # the wasi:*@0.2.3/0.2.6 version skew across the pieces; task
    # #1172's plug↔plug pass fills provider's own wasi:* imports
    # from wasi_stack transitively.
    # shellcheck source=./lib/plan-compose.sh
    . "$(dirname "$0")/lib/plan-compose.sh"
    plan_compose_pair \
        --package "cognition:wasi-nn-smoke-${variant}@0.1.0" \
        --smoke "$SMOKE" \
        --plug provider="$provider" \
        --plug wasi-stack="$WASI_STACK" \
        --output "$adopt"
    echo "    wrote $adopt ($(du -h "$adopt" | cut -f1))"
    # Preserve the pre-wasi-stack composed intermediate for
    # callers that historically consumed `wasi-nn-smoke-*.wasm` —
    # after the plan-v1 collapse it's a bit-for-bit copy since
    # the plug-order is idempotent at the wasmos-compose layer.
    cp -f "$adopt" "$composed"

    # Sanity: the composed artifact should only import
    # browser:webgpu/*, wasi:cli/terminal-*, and wasip2:host/primitives.
    # Any other wasi:* import means the shim stack didn't cover
    # something and the harness will fail on registerHostProvider.
    echo "==> [${variant}/browser] remaining imports:"
    wasm-tools component wit "$adopt" | grep -E "^  import" || true

    echo "==> [${variant}/browser] wasmcm-transpile"
    "$WASMCM_TRANSPILE" \
        "$adopt" \
        "$transpiled" \
        --runtime-guest "$RUNTIME_GUEST_RAW"
    echo "    wrote $transpiled ($(du -h "$transpiled" | cut -f1))"

    # Publish alongside the sibling adopt artifacts. The Node harness
    # reads from web/public/runtime/ via a fetch() shim.
    local public_adopt="web/public/runtime"
    mkdir -p "$public_adopt"
    cp -f "$adopt" "$public_adopt/$(basename "$adopt")"
    cp -f "$transpiled" "$public_adopt/$(basename "$transpiled")"
    echo "    published $public_adopt/$(basename "$adopt")"
    echo "    published $public_adopt/$(basename "$transpiled")"
}

# The native compose pipeline: same wac-plug cross of the smoke +
# wasi-nn provider, BUT no wasi_stack.wasm shim and no wasmcm-transpile.
# The composed artifact's outer world is a wasi:cli/command:
#
#   * imports: standard wasi:cli/*, wasi:io/*, wasi:clocks/*,
#     wasi:filesystem/*, wasi:random/* at @0.2.3 (satisfied by
#     wasmtime-wasi 47) + browser:webgpu/{gpu,types}@0.8.0 (satisfied
#     by browser-webgpu-host).
#   * exports: wasi:cli/run@0.2.3 (invoked by wasmtime's sync Command
#     bindings) alongside tegmentum:wasi-nn-vits-smoke/tester (for
#     compatibility with the Node harness — unused in this mode).
#
# Runs under `browser-webgpu-host <artifact>` for the M18.9 regression.
compose_variant_native() {
    local variant="$1"
    # Native mode must use the PRE-adopt provider
    # (`inflect.composed.wasi-nn-tvm-webgpu*.wasm`), not the adopt
    # variant. The adopt variant has already had `wasi_stack.wasm`
    # plugged in and thus imports `wasip2:host/primitives@0.1.0` — a
    # wasm-cm-runtime shim that wasmtime-wasi cannot satisfy. The
    # composed (pre-adopt) variant still imports standard wasi:*@0.2.3
    # so a subsequent wac-plug with the smoke consumer produces a
    # wasi:cli/command-shaped artifact whose only remaining imports
    # are standard wasi:* + browser:webgpu/*@0.8.0.
    local provider="$TARGET/inflect.composed.wasi-nn-tvm-webgpu"
    if [ "$variant" = "full" ]; then
        provider="${provider}-full.wasm"
    else
        provider="${provider}.wasm"
    fi
    if [ ! -f "$provider" ]; then
        echo "error: provider artifact missing: $provider" >&2
        echo "       Run scripts/compose-runtime.sh --provider=wasi-nn-tvm-webgpu${variant:+-$variant}" >&2
        echo "       (also builds the pre-adopt composed variant native mode consumes)" >&2
        return 1
    fi

    local composed="$TARGET/inflect.native.wasi-nn-webgpu"
    if [ "$variant" = "full" ]; then
        composed="${composed}-full.wasm"
    else
        composed="${composed}.wasm"
    fi

    echo
    # plan-v1 compose (task #1164 Category B, native path)
    # shellcheck source=./lib/plan-compose.sh
    . "$(dirname "$0")/lib/plan-compose.sh"
    plan_compose_pair \
        --package "cognition:wasi-nn-smoke-${variant}-native@0.1.0" \
        --smoke "$SMOKE" \
        --plug provider="$provider" \
        --output "$composed"
    echo "    wrote $composed ($(du -h "$composed" | cut -f1))"

    echo "==> [${variant}/native] outer world imports/exports:"
    wasm-tools component wit "$composed" | grep -E "^  (import|export)" | sort -u || true
}

if [ "$MODE" = "browser" ]; then
    if [ -z "$VARIANT_FILTER" ] || [ "$VARIANT_FILTER" = "hybrid" ]; then
        compose_variant_browser hybrid
    fi
    if [ -z "$VARIANT_FILTER" ] || [ "$VARIANT_FILTER" = "full" ]; then
        compose_variant_browser full
    fi
else
    if [ -z "$VARIANT_FILTER" ] || [ "$VARIANT_FILTER" = "hybrid" ]; then
        compose_variant_native hybrid
    fi
    if [ -z "$VARIANT_FILTER" ] || [ "$VARIANT_FILTER" = "full" ]; then
        compose_variant_native full
    fi
fi

echo
echo "done."
