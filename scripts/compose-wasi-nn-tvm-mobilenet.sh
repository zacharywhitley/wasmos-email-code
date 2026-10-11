#!/usr/bin/env bash
# Compose the wasi:nn-tvm-mobilenet smoke artifact — MobileNetV2 through
# cognition's wasi:nn-TVM satisfier stack. Sibling of
# scripts/compose-wasi-nn-ort-smoke.sh (browser mode); flips the
# `tvm-wasi-nn-mobilenet` aggregator row from SKIP to live.
#
# ## Stack (4 pieces, all landed)
#
# 1. (a) `scripts/tvm-compile-mobilenet-wasm.py` produced
#    `~/git/cognition-models/mobilenet-v2-tvm/mobilenet_v2_wasm.tar`
#    (llvm-CPU target, wasm32-wasi host, `system_lib_prefix="mob_"`).
#    Commit `606ba27`.
#
# 2. (b) `crates/tvm-runtime-component/scripts/build-mobilenet-variant.sh`
#    extracts `mob_devc.o + lib0.o` from (a)'s .tar, generates the
#    `mob_` kernel-registration stub via `gen_kernel_stub.py`, and
#    invokes `cargo component build -p tvm-runtime-component` with
#    `TVM_MODEL_VARIANT=mobilenet TVM_MODEL_KERNELS_LIB=<mob_.a>`.
#    Produces `target/wasm32-wasip1/release/tvm-runtime-component-mobilenet.wasm`.
#
# 3. (c) `crates/tvm-runtime-component/build.rs` + `src/lib.rs` grew
#    `mobilenet_variant` cfg gate + `TVM_MODEL_VARIANT` env var
#    dispatch (single-arm `mob_` prefix table, cap=1 load). Commit
#    `1b362bf`.
#
# 4. (d) `crates/wasi-nn-tvm-mobilenet-smoke/` — this compose's smoke
#    consumer. Mirror of `crates/wasi-nn-ort-mobilenet-smoke/` but
#    calling `graph::load` with `GraphEncoding::Autodetect` (satisfier
#    peeks POSIX ustar magic) and using positional input name
#    `"input_0"` (raw-tar loads have no metadata sidecar).
#
# ## Compose shape (browser mode, matches ORT sibling)
#
#     wasi-nn-tvm-mobilenet-smoke.wasm  (imports wasi:nn/*, exports tester + wasi:cli/run)
#       ⇕  wasmos-compose — wasi:nn/* crossed here
#     wasi_nn_tvm_component.wasm        (imports host:tvm-runtime/*, exports wasi:nn/*)
#       ⇕  wasmos-compose — host:tvm-runtime crossed here
#     tvm-runtime-component-mobilenet.wasm  (mob_-prefixed kernels linked)
#       ⇕  wasmos-compose — wasi:cli/*, wasi:io/*, wasi:clocks/*, etc.
#     wasi_stack.wasm                   (wasi-rs shims)
#       ⇕
#     wasi-nn-tvm-mobilenet.runtime.wasm  ← bench harness loads this
#
# Remaining outer imports: none for the CPU target. No browser:webgpu
# either — the mobilenet variant uses the llvm-CPU target.

set -euo pipefail

# Migrated off cargo-component to `wit-bindgen` macro + `wasm-tools component new`.
# See [[cargo-component-migration-recipe]].
. "$(dirname "$0")/lib/componentize.sh"

cd "$(dirname "$0")/.."

TARGET=target/wasm32-wasip1/release
SMOKE_WASM="$TARGET/wasi_nn_tvm_mobilenet_smoke.wasm"
SATISFIER_WASM="$TARGET/wasi_nn_tvm_component.wasm"
TVM_RT_MOBILENET_WASM="$TARGET/tvm-runtime-component-mobilenet.wasm"
WASI_STACK="$TARGET/wasi_stack.wasm"
TERMINAL_SHIM="$TARGET/terminal_null_shim.wasm"

skip() {
    echo "SKIP compose-wasi-nn-tvm-mobilenet: $1" >&2
    exit 0
}

# Auto-build the smoke consumer if missing.
if [ ! -f "$SMOKE_WASM" ]; then
    echo "==> cargo component build (wasi-nn-tvm-mobilenet-smoke)" >&2
    componentize_crate wasi-nn-tvm-mobilenet-smoke
fi
[ -f "$SMOKE_WASM" ] || skip "smoke wasm missing: $SMOKE_WASM"

# Auto-build the satisfier if missing.
if [ ! -f "$SATISFIER_WASM" ]; then
    echo "==> cargo component build (wasi-nn-tvm-component)" >&2
    componentize_crate wasi-nn-tvm-component
fi
[ -f "$SATISFIER_WASM" ] || skip "satisfier missing: $SATISFIER_WASM"

# Mobilenet variant of tvm-runtime-component. This one is NOT auto-built
# — it needs the compiled .tar from piece (a); direct user (or piece b
# script) invocation.
[ -f "$TVM_RT_MOBILENET_WASM" ] || skip "mobilenet variant missing: $TVM_RT_MOBILENET_WASM (run crates/tvm-runtime-component/scripts/build-mobilenet-variant.sh)"

# wasi_stack.wasm from the wasi-rs shim stack.
[ -f "$WASI_STACK" ] || skip "wasi_stack.wasm missing: $WASI_STACK (run scripts/compose-adopt.sh once, or plan_compose_wasi_stack from scripts/lib/plan-compose.sh)"

# terminal-null-shim — same as ORT sibling. Auto-build if missing.
if [ ! -f "$TERMINAL_SHIM" ]; then
    echo "==> cargo component build (terminal-null-shim)" >&2
    componentize_crate terminal-null-shim
fi
[ -f "$TERMINAL_SHIM" ] || skip "terminal-null-shim missing: $TERMINAL_SHIM"

# plan-v1 compose (tasks #1164 + #1171 + #1172) — replaces the
# four-step wac plug chain with a single submit-plan through
# wasmos-compose. The plug↔plug wiring pass (task #1172)
# transitively fills each plug's own wasi:* imports from
# wasi_stack's exports.
ADOPT="$TARGET/wasi-nn-tvm-mobilenet.runtime.wasm"
# shellcheck source=./lib/plan-compose.sh
. "$(dirname "$0")/lib/plan-compose.sh"
plan_compose_pair \
    --package cognition:wasi-nn-tvm-mobilenet@0.1.0 \
    --smoke "$SMOKE_WASM" \
    --plug satisfier="$SATISFIER_WASM" \
    --plug tvm-rt="$TVM_RT_MOBILENET_WASM" \
    --plug wasi-stack="$WASI_STACK" \
    --plug terminal-null="$TERMINAL_SHIM" \
    --output "$ADOPT"

echo "==> outer imports:" >&2
wasm-tools component wit "$ADOPT" | grep -E "^\s*import" >&2 || true

echo "    published $ADOPT ($(du -h "$ADOPT" | cut -f1))" >&2
echo "done." >&2
