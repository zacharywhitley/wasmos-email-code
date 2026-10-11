#!/usr/bin/env bash
# Milestone 16 — build the wasi:nn-tvm satisfier variant intended to
# compose with the M14/M15 full-WebGPU `tvm-runtime-component` (both
# encoder and decoder dispatch through the WebGPU accelerator).
# Mirrors the shape of the sibling
# `crates/tvm-runtime-component/scripts/build-vits-variant-webgpu-full.sh`
# but for the wasi:nn adapter layer above it.
#
# The wasi-nn-tvm-component crate is pure Rust adapter logic — it does
# not link any C runtime, accelerator library, or model kernels. Its
# wasm output is byte-identical between the "hybrid" and "full"
# variants at THIS crate's level; the variant tag lives on the
# resulting artifact's *filename* + provider-manifest custom section so
# a downstream `wac plug` script can pair the satisfier with the
# correct composed `tvm-runtime-component` variant.
#
# For M16.3-M16.6 the variant tag is a build-time env var
# (`WASI_NN_TVM_VARIANT=full`) that flips a `cfg(wasi_nn_variant_full)`
# rustc gate — no code branches on it today, but the hook is in place
# so a future revision can grow variant-specific behavior additively
# (e.g. a per-variant `enhanced-by: cap:webgpu-full` manifest tag).
#
# The output artifact lands at
# `target/wasm32-wasip1/release/wasi-nn-tvm-full.wasm` and is
# consumed by M16.7's `scripts/compose-runtime.sh --provider=wasi-nn-tvm-webgpu-full`.
#
# ## Usage
#
#   scripts/build-vits-variant-full.sh [--out=PATH]
#
#   --out=PATH   Output .wasm path. Default:
#                target/wasm32-wasip1/release/wasi-nn-tvm-full.wasm
#
# WASI_SDK_DIR / WASI_SDK_PATH picks the wasi-sdk root (falls back to
# ~/.local/wasi-sdk then ~/.wasi-sdk) — same discipline as the sibling
# tvm-runtime-component scripts.

set -euo pipefail

OUT_OVERRIDE=""

for arg in "$@"; do
    case "$arg" in
        --out=*)  OUT_OVERRIDE="${arg#*=}" ;;
        --help|-h)
            sed -n '2,35p' "$0" | sed 's/^# //;s/^#//'
            exit 0
            ;;
        *)
            echo "unknown arg: $arg (see --help)" >&2
            exit 2
            ;;
    esac
done

REPO_ROOT="$(cd "$(dirname "$0")/../../.." && pwd)"

WASI_SDK="${WASI_SDK_DIR:-${WASI_SDK_PATH:-}}"
if [ -z "$WASI_SDK" ]; then
    for candidate in "$HOME/.local/wasi-sdk" "$HOME/.wasi-sdk"; do
        if [ -f "$candidate/share/cmake/wasi-sdk-p1.cmake" ]; then
            WASI_SDK="$candidate"
            break
        fi
    done
fi
# See build-vits-variant-hybrid.sh for the rationale on exporting
# WASI_SDK_DIR even when THIS crate has no C build step.
if [ -n "$WASI_SDK" ]; then
    export WASI_SDK_DIR="$WASI_SDK"
fi

OUT="${OUT_OVERRIDE:-$REPO_ROOT/target/wasm32-wasip1/release/wasi-nn-tvm-full.wasm}"

echo "==> wasi-nn-tvm-variant build (full tag)"
echo "    variant:  full (pairs with tvm-runtime-component-vits-webgpu-full.wasm at wac plug)"
echo "    out:      $OUT"

cd "$REPO_ROOT"

# Migrated off `cargo component build` 2026-09-27 — see the
# sibling build-vits-variant-hybrid.sh commentary for the
# WIT-package-resolution rationale.
. "$REPO_ROOT/scripts/lib/componentize.sh"
export WASI_NN_TVM_VARIANT=full
componentize_crate wasi-nn-tvm-component

BASE_OUT="$REPO_ROOT/target/wasm32-wasip1/release/wasi_nn_tvm_component.wasm"
mkdir -p "$(dirname "$OUT")"
cp "$BASE_OUT" "$OUT"

# See build-vits-variant-hybrid.sh for the rationale on the src-sha
# stamp file; downstream bench scripts consume it to refuse benching a
# stale variant.
SRC_SHA_HELPER="$REPO_ROOT/crates/wasi-nn-tvm-component/scripts/compute-src-sha.sh"
if [ -x "$SRC_SHA_HELPER" ] || [ -f "$SRC_SHA_HELPER" ]; then
    SRC_SHA="$(bash "$SRC_SHA_HELPER")"
    printf '%s\n' "$SRC_SHA" > "$OUT.srcsha"
    echo "    stamp: $OUT.srcsha ($SRC_SHA)"
else
    echo "warn: $SRC_SHA_HELPER missing; skipping src-sha stamp." >&2
fi

echo
echo "==> validate"
wasm-tools validate "$OUT"
echo "    OK  $(du -h "$OUT" | cut -f1)  $OUT"
echo
echo "==> interfaces (expect wasi:nn/{tensor,graph,inference,errors} EXPORT + host:tvm-runtime IMPORT):"
wasm-tools component wit "$OUT" | grep -E "^  (import|export)" | head -20
