#!/usr/bin/env bash
# Milestone 14.8 — build the hybrid CPU-encoder + GPU-decoder variant
# of the VITS TVM-in-wasm runtime component.
#
# Same shape as `build-vits-variant.sh` (M13.7's CPU-only dual-model
# script) but with two differences:
#
#   1. The decoder tar comes from `test/decoder_webgpu_out/decoder.tar`
#      (the fork's 14.7-proven WebGPU-target Relax bundle), not
#      `test/decoder_out/decoder.tar` (the M13.4 CPU-wasm one). Both are
#      compiled with `system_lib_prefix="dec_"` so the wasm-side
#      SystemLibraryModuleCreateWithPrefix picks the right library_bin.
#
#   2. Passes `TVM_ENABLE_WEBGPU=1` to build.rs so it (a) invokes CMake
#      with `-DUSE_WEBGPU=ON` (adds `tvm-rt-accelerator-webgpu.a` to
#      the build), (b) links that lib into the final wasm, and
#      (c) sets `webgpu_hybrid` cfg gate so src/lib.rs routes the
#      decoder session's Relax VM to a `[webgpu, cpu]` device list
#      while keeping the encoder session on CPU-only.
#
# The output artifact lands at
# `target/wasm32-wasip1/release/tvm-runtime-component-vits-webgpu.wasm`
# and is consumed by `scripts/compose-runtime.sh --provider=tvm-webgpu`
# (M14.9).
#
# Also swaps the crate's target world from `tvm-runtime-component`
# (CPU-only, exports host:tvm-runtime) to
# `tvm-runtime-component-webgpu` (hybrid, exports host:tvm-runtime +
# imports browser:webgpu) via `sed` around the build. The world diff is
# checked into `wit/world.wit`; the Cargo.toml swap is transient. The
# script always restores the original `Cargo.toml` on exit (including
# on failure).
#
# Encoder tar is CPU-wasm (the 13.7 fixture). Decoder tar is WebGPU
# (the 14.7 fixture). Kernel-stub generation uses the same
# `gen_kernel_stub.py` script the CPU-only variant does — WGSL device-
# kernel content lives inside `dec_devc.o`'s library_bin blob, not as
# separate `__tvm_ffi_*` symbols, so the auto-generation shape is
# identical.
#
# ## Usage
#
#   scripts/build-vits-variant-webgpu.sh
#     [--encoder-tar=PATH] [--decoder-tar=PATH] [--out=PATH]
#
#   --encoder-tar=PATH   Override encoder .tar (default: fork's CPU-wasm fixture).
#   --decoder-tar=PATH   Override decoder .tar (default: fork's 14.7 WebGPU fixture).
#   --out=PATH           Output .wasm path. Default:
#                        target/wasm32-wasip1/release/tvm-runtime-component-vits-webgpu.wasm
#
# WASI_SDK_DIR / WASI_SDK_PATH picks the wasi-sdk root (falls back to
# ~/.local/wasi-sdk then ~/.wasi-sdk).

set -euo pipefail

ENC_TAR_OVERRIDE=""
DEC_TAR_OVERRIDE=""
OUT_OVERRIDE=""

for arg in "$@"; do
    case "$arg" in
        --encoder-tar=*) ENC_TAR_OVERRIDE="${arg#*=}" ;;
        --decoder-tar=*) DEC_TAR_OVERRIDE="${arg#*=}" ;;
        --out=*)         OUT_OVERRIDE="${arg#*=}" ;;
        --help|-h)
            sed -n '2,55p' "$0" | sed 's/^# //;s/^#//'
            exit 0
            ;;
        *)
            echo "unknown arg: $arg (see --help)" >&2
            exit 2
            ;;
    esac
done

REPO_ROOT="$(cd "$(dirname "$0")/../../.." && pwd)"
CRATE_ROOT="$REPO_ROOT/crates/tvm-runtime-component"
VENDOR="$CRATE_ROOT/vendor/tvm-rt-wasm"

WASI_SDK="${WASI_SDK_DIR:-${WASI_SDK_PATH:-}}"
if [ -z "$WASI_SDK" ]; then
    for candidate in "$HOME/.local/wasi-sdk" "$HOME/.wasi-sdk"; do
        if [ -f "$candidate/share/cmake/wasi-sdk-p1.cmake" ]; then
            WASI_SDK="$candidate"
            break
        fi
    done
fi
if [ ! -f "$WASI_SDK/share/cmake/wasi-sdk-p1.cmake" ]; then
    echo "error: wasi-sdk not found; set WASI_SDK_DIR (looked for wasi-sdk-p1.cmake)" >&2
    exit 1
fi

# Encoder: M13.7's CPU-wasm fixture (bit-exact vs LLVM oracle per
# encoder_verify.py — untouched by M14.6b's patch_encoder Pass 2
# int64→int32 rewrite because the M13 fixture predates it).
ENC_TAR="${ENC_TAR_OVERRIDE:-$VENDOR/test/encoder_out/encoder.tar}"
# Decoder: M14.7's WebGPU fixture (bit-tolerance-passing vs LLVM
# oracle per decoder-webgpu.test.mjs — max_abs_diff = 2.38e-6).
DEC_TAR="${DEC_TAR_OVERRIDE:-$VENDOR/test/decoder_webgpu_out/decoder.tar}"
for tar in "$ENC_TAR" "$DEC_TAR"; do
    if [ ! -f "$tar" ]; then
        echo "error: model tar missing: $tar" >&2
        echo "       encoder: run $VENDOR/test/compile_encoder_wasm.py" >&2
        echo "       decoder: run $VENDOR/test/compile_decoder_webgpu.py" >&2
        exit 1
    fi
done

OUT="${OUT_OVERRIDE:-$REPO_ROOT/target/wasm32-wasip1/release/tvm-runtime-component-vits-webgpu.wasm}"

echo "==> vits-webgpu-variant build (CPU encoder + WebGPU decoder)"
echo "    encoder (CPU): $ENC_TAR"
echo "    decoder (GPU): $DEC_TAR"
echo "    wasi-sdk:      $WASI_SDK"
echo "    out:           $OUT"

STAGE="$REPO_ROOT/target/tvm-variant-webgpu"
rm -rf "$STAGE"
mkdir -p "$STAGE/enc" "$STAGE/dec"

# 1. Extract devc.o + lib0.o from each tar.
tar -xf "$ENC_TAR" -C "$STAGE/enc"
tar -xf "$DEC_TAR" -C "$STAGE/dec"
mv "$STAGE/enc/enc_devc.o" "$STAGE/enc/devc.o" 2>/dev/null || true
mv "$STAGE/dec/dec_devc.o" "$STAGE/dec/devc.o" 2>/dev/null || true
for half in enc dec; do
    if [ ! -f "$STAGE/$half/devc.o" ] || [ ! -f "$STAGE/$half/lib0.o" ]; then
        echo "error: $half tar did not contain devc.o + lib0.o" >&2
        ls -la "$STAGE/$half" >&2
        exit 1
    fi
done

# 2. Generate kernel-registration stubs. Encoder stub registers the
#    ~100 CPU-wasm TIR kernels; decoder stub registers the ~200
#    WebGPU-dispatch host kernels (each just calls into the WebGPU
#    accelerator with the pre-baked WGSL blob). Both call the same
#    fork-side gen_kernel_stub.py.
python3 "$VENDOR/test/gen_kernel_stub.py" \
    "$STAGE/enc/lib0.o" "$STAGE/enc/kernels_stub.c" "$WASI_SDK/bin/llvm-nm" \
    --sys-lib-prefix=enc_ --register-fn=tvm_variant_register_encoder_kernels
python3 "$VENDOR/test/gen_kernel_stub.py" \
    "$STAGE/dec/lib0.o" "$STAGE/dec/kernels_stub.c" "$WASI_SDK/bin/llvm-nm" \
    --sys-lib-prefix=dec_ --register-fn=tvm_variant_register_decoder_kernels

# 3. Bridge stub that fires both registrations in sequence — Rust
#    side externs the single `tvm_variant_register_kernels` symbol.
cat > "$STAGE/kernels_bridge.c" <<'C_STUB'
/* Auto-generated by build-vits-variant-webgpu.sh — do not edit. */

extern int tvm_variant_register_encoder_kernels(void);
extern int tvm_variant_register_decoder_kernels(void);

int tvm_variant_register_kernels(void) {
    int s = tvm_variant_register_encoder_kernels();
    if (s != 0) return s;
    return tvm_variant_register_decoder_kernels();
}
C_STUB

# 4. Compile all three stubs with wasi-sdk clang.
CLANG_FLAGS="--target=wasm32-wasip1 -O3 -fno-exceptions -ffunction-sections -fdata-sections -fvisibility=hidden"
for src in enc/kernels_stub.c dec/kernels_stub.c kernels_bridge.c; do
    obj="${src%.c}.o"
    "$WASI_SDK/bin/clang" $CLANG_FLAGS -c "$STAGE/$src" -o "$STAGE/$obj"
done

# 5. Archive all inputs into one static library.
LIB="$STAGE/libtvm_model_kernels.a"
rm -f "$LIB"
"$WASI_SDK/bin/llvm-ar" rcs "$LIB" \
    "$STAGE/enc/devc.o"       "$STAGE/enc/lib0.o"       "$STAGE/enc/kernels_stub.o" \
    "$STAGE/dec/devc.o"       "$STAGE/dec/lib0.o"       "$STAGE/dec/kernels_stub.o" \
    "$STAGE/kernels_bridge.o"

# 6. Swap the crate's target world to the WebGPU variant. Restore on
#    EXIT (also on failure). Uses sed rather than a permanent
#    Cargo.toml split because cargo-component doesn't natively support
#    feature-gated target worlds — see wit/world.wit's second world
#    doc-comment for the rationale.
#
# 2026-09-27 migration: the crate moved to a two-step build (plain
# `cargo build` + `wasm-tools component new --adapt` via
# `scripts/lib/componentize.sh::componentize_crate`) and the world
# is now selected by a `webgpu` cargo feature in Cargo.toml + a
# `#[cfg(feature = "webgpu")]` gate on the two `wit_bindgen::generate!`
# blocks in `src/lib.rs`.  No Cargo.toml sed-swap needed.

# 7. Invoke cargo build with the env vars build.rs consumes:
#    - `TVM_MODEL_KERNELS_LIB` — the archive we just built
#    - `TVM_ENABLE_WEBGPU=1`   — 14.8 gate for the accelerator lib
echo "==> cargo build --release --features webgpu -p tvm-runtime-component"
cd "$REPO_ROOT"
. "$REPO_ROOT/scripts/lib/componentize.sh"
export TVM_MODEL_KERNELS_LIB="$LIB"
export TVM_ENABLE_WEBGPU=1
export WASI_SDK_DIR="$WASI_SDK"
componentize_crate tvm-runtime-component --build-args --features webgpu

# The componentize helper writes to the standard cargo output path;
# rename to the variant-specific name so both variants coexist on disk.
BASE_OUT="$REPO_ROOT/target/wasm32-wasip1/release/tvm_runtime_component.wasm"
mkdir -p "$(dirname "$OUT")"
cp "$BASE_OUT" "$OUT"

echo
echo "==> validate"
wasm-tools validate "$OUT"
echo "    OK  $(du -h "$OUT" | cut -f1)  $OUT"
echo
echo "==> imports (expect host:tvm-runtime EXPORT + browser:webgpu IMPORT):"
wasm-tools component wit "$OUT" | grep -E "^  (import|export)" | head -20
