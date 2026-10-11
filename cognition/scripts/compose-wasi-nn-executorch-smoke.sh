#!/usr/bin/env bash
# ═════════════════════════════════════════════════════════════════════
# DORMANT — compose recipe for the wasi-nn-executorch-mobilenet-smoke
#           CONSUMER + wasi-nn-executorch PROVIDER stack.
#
# This recipe is DORMANT because the `executorch-runtime-component`
# wasm crate that answers `host:executorch-runtime@0.1.0` does not
# exist today. Peer's `~/git/executorch-wasm/README.md` §"What's
# deferred to v0.2+" explicitly lists it as v0.2+ work:
#
#   > `executorch-runtime-component`. A wasm-side ExecuTorch runtime
#   > importing `browser:webgpu` directly (analog of
#   > `tvm-runtime-component`). Requires an ExecuTorch build that runs
#   > in wasm, which does not currently exist.
#
# The preflight below refuses to compose when that component is
# missing — printing a friendly error pointing at the plan doc + the
# smoke crate's activation README instead of silently producing an
# unrunnable artifact. Activation is a small edit: land the runtime
# component, and the preflight passes.
#
# Cross-reference:
#   * crates/wasi-nn-executorch-mobilenet-smoke/README.md — the full
#     activation checklist.
#   * docs/host-executorch-runtime-plan.md §5.3 + §7 — peer plan doc.
#   * scripts/compose-wasi-nn-ort-smoke.sh — the ORT sibling this
#     mirrors line-for-line.
# ═════════════════════════════════════════════════════════════════════

set -euo pipefail

# Migrated off cargo-component to `wit-bindgen` macro + `wasm-tools component new`.
# See [[cargo-component-migration-recipe]].
. "$(dirname "$0")/lib/componentize.sh"

cd "$(dirname "$0")/.."

MODE="browser"
for arg in "$@"; do
    case "$arg" in
        --mode=*) MODE="${arg#*=}" ;;
        *) echo "unknown arg: $arg (expected --mode={browser,native})" >&2; exit 2 ;;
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

# ── DORMANT preflight — the load-bearing gate ────────────────────────
#
# The wasi-nn-executorch-component satisfier IMPORTS
# `host:executorch-runtime@0.1.0`. Some wasm-side component must EXPORT
# the same interface for wac plug to close the seam. The convention
# name (matching cognition's TVM pattern at
# `crates/tvm-runtime-component/`) is
# `executorch-runtime-component` and its wasm would land at
# `target/wasm32-wasip1/release/executorch_runtime_component.wasm`.
#
# It does not exist today. Print a friendly message + exit 1 rather
# than proceeding to a wac plug that would fail with an opaque
# "unresolved import" error.
RUNTIME_COMPONENT_WASM="$TARGET/executorch_runtime_component.wasm"

# Also probe for the fixture directory: if activation is in progress
# the fixture ships alongside the runtime component; complain loudly
# for both together so a partial activation is caught early.
EXECUTORCH_WASM_ROOT="${EXECUTORCH_WASM_ROOT:-$HOME/git/executorch-wasm}"
FIXTURE_DIR="$EXECUTORCH_WASM_ROOT/tests/fixtures"

dormancy_error() {
    cat >&2 <<EOF

compose-wasi-nn-executorch-smoke: DORMANT — required inputs missing.

Missing:
$1
Cause:
  The wasi:nn ExecuTorch lane is scaffold-only today. The
  wasi-nn-executorch-component satisfier's host:executorch-runtime
  import has no wasm-side answerer, and no .pte fixture exists to
  drive a compute call.

To activate this recipe, follow the checklist in:
  crates/wasi-nn-executorch-mobilenet-smoke/README.md

Peer prerequisites (deferred to v0.2+):
  ~/git/executorch-wasm/README.md §"What's deferred to v0.2+"
  docs/host-executorch-runtime-plan.md §5.3, §7

EOF
    exit 1
}

MISSING=""
if [ ! -f "$RUNTIME_COMPONENT_WASM" ]; then
    MISSING="$MISSING  - executorch-runtime-component wasm: $RUNTIME_COMPONENT_WASM
    (v0.2+ deferral — peer README lists this as pending)
"
fi
# The fixture check is diagnostic-only for `--mode=browser` where the
# fixture is consumed by the Node driver rather than the compose step;
# a missing fixture at compose time is still an incomplete activation.
if [ ! -d "$FIXTURE_DIR" ]; then
    MISSING="$MISSING  - fixture directory: $FIXTURE_DIR
    (set EXECUTORCH_WASM_ROOT to override — expected to contain
     identity.pte + identity_input.bin OR mobilenetv2.pte +
     mobilenetv2_sample.bin per plan §7)
"
elif [ ! -f "$FIXTURE_DIR/identity.pte" ] && [ ! -f "$FIXTURE_DIR/mobilenetv2.pte" ]; then
    MISSING="$MISSING  - .pte fixture: neither $FIXTURE_DIR/identity.pte
    nor $FIXTURE_DIR/mobilenetv2.pte present (plan §7 items 3-5)
"
fi

if [ -n "$MISSING" ]; then
    dormancy_error "$MISSING"
fi

# ═════════════════════════════════════════════════════════════════════
# Everything below runs ONLY once the DORMANT preflight above passes —
# i.e., once activation has landed. Structure mirrors
# `scripts/compose-wasi-nn-ort-smoke.sh` line-for-line; read that
# script's inline commentary for the wac-plug shape rationale.
# ═════════════════════════════════════════════════════════════════════

# ── 1. Build the smoke consumer wasm ─────────────────────────────────
echo "==> cargo component build (wasi-nn-executorch-mobilenet-smoke)"
componentize_crate wasi-nn-executorch-mobilenet-smoke
SMOKE="$TARGET/wasi_nn_executorch_mobilenet_smoke.wasm"
if [ ! -f "$SMOKE" ]; then
    echo "error: smoke consumer wasm missing: $SMOKE" >&2
    exit 1
fi
echo "    smoke consumer: $SMOKE ($(du -h "$SMOKE" | cut -f1))"

# Stamp the crate source sha next to the smoke wasm so
# scripts/bench-wasi-nn-executorch-webgpu.sh can detect stale variants
# — same stale-variant fingerprint discipline the M16.10 TVM bench pass
# tripped over (see docs/perf-mitigation-plan.md).
SRC_SHA_HELPER="crates/wasi-nn-executorch-mobilenet-smoke/scripts/compute-src-sha.sh"
if [ -x "$SRC_SHA_HELPER" ]; then
    SRC_SHA="$(bash "$SRC_SHA_HELPER")"
    printf '%s\n' "$SRC_SHA" > "$SMOKE.srcsha"
    echo "    stamped src-sha: $SRC_SHA"
fi

# ── 2. Build the wasi-nn-executorch-component satisfier ──────────────
echo "==> cargo component build (wasi-nn-executorch-component)"
componentize_crate wasi-nn-executorch-component
SATISFIER="$TARGET/wasi_nn_executorch_component.wasm"
if [ ! -f "$SATISFIER" ]; then
    echo "error: satisfier wasm missing: $SATISFIER" >&2
    exit 1
fi

# ── 3. plan-v1: satisfier + runtime component into a PROVIDER stack ──
# task #1164 Category B — was `wac plug`, now cognitionc + wasmos-compose.
PROVIDER="$TARGET/inflect.composed.wasi-nn-executorch-webgpu.wasm"
# shellcheck source=./lib/plan-compose.sh
. "$(dirname "$0")/lib/plan-compose.sh"
plan_compose_pair \
    --package cognition:wasi-nn-executorch-provider@0.1.0 \
    --smoke "$SATISFIER" \
    --plug runtime="$RUNTIME_COMPONENT_WASM" \
    --output "$PROVIDER"
echo "    wrote $PROVIDER ($(du -h "$PROVIDER" | cut -f1))"

# ── 4. Native mode: delegate to compose-runtime.sh's smoke branch ──────
if [ "$MODE" = "native" ]; then
    echo
    echo "==> [native] delegating to scripts/compose-runtime.sh --provider=wasi-nn-executorch-mobilenet-smoke"
    # NOTE: this delegation target does not exist in compose-runtime.sh
    # today. Add a matching `wasi-nn-executorch-mobilenet-smoke` branch
    # there at activation time (mirror the ORT
    # `wasi-nn-ort-mobilenet-smoke` branch at
    # scripts/compose-runtime.sh:80-105 line-for-line).
    bash scripts/compose-runtime.sh --provider=wasi-nn-executorch-mobilenet-smoke
    exit 0
fi

# ── 5. Browser mode prerequisites ────────────────────────────────────
# wasi-rs shim stack must exist (produced by compose-runtime.sh or by
# the local recipe there). Reuse if present.
WASI_STACK="$TARGET/wasi_stack.wasm"
if [ ! -f "$WASI_STACK" ]; then
    echo "error: $WASI_STACK missing — run scripts/compose-runtime.sh once first" >&2
    echo "       (any provider variant is fine; the wasi_stack.wasm is the same)" >&2
    exit 1
fi

# Build the terminal-null-shim on demand — same shape as the ORT lane.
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

# ── 6. Browser mode compose ──────────────────────────────────────────
COMPOSED="$TARGET/wasi-nn-executorch-smoke.wasm"
ADOPT="$TARGET/wasi-nn-executorch-smoke.runtime.wasm"
TRANSPILED="$TARGET/wasi-nn-executorch-smoke.adopt.transpiled.wasm"

echo
# plan-v1 (task #1164): fuse smoke + provider + wasi-rs shim +
# terminal-null-shim into the adopt artifact in one submit-plan.
# Task #1171 version tolerance covers the wasi:*@0.2.3/@0.2.6 skew.
plan_compose_pair \
    --package cognition:wasi-nn-executorch-smoke-adopt@0.1.0 \
    --smoke "$SMOKE" \
    --plug provider="$PROVIDER" \
    --plug wasi-stack="$WASI_STACK" \
    --plug terminal-null="$TERMINAL_SHIM" \
    --output "$ADOPT"
echo "    wrote $ADOPT ($(du -h "$ADOPT" | cut -f1))"
# Preserve the two-stage output filename for callers that consume it
# (the pre-terminal composed artifact was a diagnostic waypoint —
# reproduce by re-composing without terminal-null-shim if needed).
cp -f "$ADOPT" "$COMPOSED"

# Sanity: the composed artifact should only import browser:webgpu/* +
# wasip2:host/primitives. Any other wasi:* import means the shim stack
# didn't cover something and the harness will fail on registerHostProvider.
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

echo
echo "done."
