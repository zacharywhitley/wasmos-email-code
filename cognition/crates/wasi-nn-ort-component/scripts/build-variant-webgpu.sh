#!/usr/bin/env bash
# Milestone 17 — build the wasi:nn-ORT satisfier variant intended to
# compose with the upstream `~/git/onnxruntime-wasm/` runtime component
# (browser-webgpu execution provider variant). Mirrors the shape of
# the sibling `crates/wasi-nn-tvm-component/scripts/build-vits-variant-*.sh`
# scripts but for the ORT-backed adapter layer.
#
# The wasi-nn-ort-component crate is pure Rust adapter logic — it does
# not link any C runtime, accelerator library, or model kernels. Its
# wasm output is byte-identical between any variant tag at THIS crate's
# level; the variant tag lives on the resulting artifact's *filename*
# + provider-manifest custom section so a downstream `wac plug` script
# can pair the satisfier with the correct producer-side ORT-wasm
# variant.
#
# For M17.4-M17.6 the variant tag is a build-time env var
# (`WASI_NN_ORT_VARIANT=webgpu`) that flips a `cfg(wasi_nn_variant_webgpu)`
# rustc gate — no code branches on it today, but the hook is in place
# so a future revision can grow variant-specific behavior additively
# (e.g. a per-variant `enhanced-by: cap:webgpu` manifest tag).
#
# The output artifact lands at
# `target/wasm32-wasip1/release/wasi-nn-ort-webgpu.wasm` and is
# consumed by M17.7's `scripts/compose-runtime.sh --provider=wasi-nn-ort-webgpu`.
#
# ## Usage
#
#   scripts/build-variant-webgpu.sh [--out=PATH]
#
#   --out=PATH   Output .wasm path. Default:
#                target/wasm32-wasip1/release/wasi-nn-ort-webgpu.wasm

set -euo pipefail

OUT_OVERRIDE=""

for arg in "$@"; do
    case "$arg" in
        --out=*)  OUT_OVERRIDE="${arg#*=}" ;;
        --help|-h)
            sed -n '2,30p' "$0" | sed 's/^# //;s/^#//'
            exit 0
            ;;
        *)
            echo "unknown arg: $arg (see --help)" >&2
            exit 2
            ;;
    esac
done

REPO_ROOT="$(cd "$(dirname "$0")/../../.." && pwd)"

OUT="${OUT_OVERRIDE:-$REPO_ROOT/target/wasm32-wasip1/release/wasi-nn-ort-webgpu.wasm}"

echo "==> wasi-nn-ort-variant build (webgpu tag)"
echo "    variant:  webgpu (pairs with ~/git/onnxruntime-wasm build-wasi-sdk/link/onnxruntime-wasi.component.wasm at wac plug)"
echo "    out:      $OUT"

cd "$REPO_ROOT"

# Migrated off `cargo component build` — see the
# `[[cargo-component-migration-recipe]]` memory. Two-step build:
# `cargo build --target wasm32-wasip1` produces the core cdylib,
# then `wasm-tools component new --adapt` wraps it with the caller-
# controlled wasi:preview1 adapter (default: wasi-preview1-component-
# adapter-provider 46.0.1 = wasi @0.2.12).
. "$REPO_ROOT/scripts/lib/componentize.sh"
export WASI_NN_ORT_VARIANT=webgpu
componentize_crate wasi-nn-ort-component

# The componentize helper writes to the standard cargo output path.
# Rename to the variant-specific filename so a future ORT variant
# (e.g. cpu-only) can coexist on disk.
BASE_OUT="$REPO_ROOT/target/wasm32-wasip1/release/wasi_nn_ort_component.wasm"
mkdir -p "$(dirname "$OUT")"
cp "$BASE_OUT" "$OUT"

echo
echo "==> validate"
wasm-tools validate "$OUT"
echo "    OK  $(du -h "$OUT" | cut -f1)  $OUT"
echo
echo "==> interfaces (expect wasi:nn/{tensor,graph,inference,errors} EXPORT + host:onnx-runtime/runtime IMPORT):"
wasm-tools component wit "$OUT" | grep -E "^  (import|export)" | head -20
