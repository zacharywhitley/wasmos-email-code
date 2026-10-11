#!/usr/bin/env bash
# Milestone 14 follow-on — build the full-WebGPU variant of the VITS
# TVM-in-wasm runtime component (both encoder and decoder dispatch
# their kernels through the WebGPU accelerator library).
#
# Same shape as `build-vits-variant-webgpu.sh` (the hybrid CPU-encoder
# + GPU-decoder variant M14.8 shipped) with two differences:
#
#   1. The encoder tar comes from `test/encoder_webgpu_out/encoder.tar`
#      (the fork's M14.6f WebGPU-target Relax bundle emitted after
#      `patch_encoder.py` Pass 2 eliminated the WGSL v1 blockers —
#      int64→int32 rewrite plus array<i8>/i16 codegen removal), not
#      `test/encoder_out/encoder.tar` (the M13.7 CPU-wasm one). Both
#      are compiled with `system_lib_prefix="enc_"` so the wasm-side
#      SystemLibraryModuleCreateWithPrefix picks the right library_bin.
#      Decoder tar is unchanged from the hybrid script — the M14.7
#      WebGPU fixture.
#
#   2. Passes `TVM_ENABLE_WEBGPU_FULL=1` (in addition to the hybrid's
#      `TVM_ENABLE_WEBGPU=1`) to build.rs so it sets a `webgpu_full`
#      cfg gate on top of the hybrid `webgpu_hybrid` gate. `src/lib.rs`
#      then routes BOTH `enc_` and `dec_` sessions to a `[webgpu, cpu]`
#      device list.
#
# Runtime requirement: this variant depends on fork commit `1623a29`
# (shadow-buffer aliased-in-place cumsum dispatch fix) — the encoder's
# TIR cumsum kernel writes to the same buffer it reads from, which the
# pre-`1623a29` WebGPU accelerator rejected as a dispatch violation.
# The submodule bump for cognition tracks this at
# `crates/tvm-runtime-component/vendor/tvm-rt-wasm` = `1623a29` (or
# later on `port/tvm-0.25`).
#
# The output artifact lands at
# `target/wasm32-wasip1/release/tvm-runtime-component-vits-webgpu-full.wasm`
# and is what M14.10 perf bench compares against the hybrid variant.
#
# Also swaps the crate's target world to `tvm-runtime-component-webgpu`
# (the same world the hybrid script uses — export host:tvm-runtime +
# import browser:webgpu is the same shape either way) via `sed` around
# the build. The world diff is checked into `wit/world.wit`; the
# Cargo.toml swap is transient. Always restored on EXIT (including on
# failure).
#
# Encoder tar is WebGPU-target (fork's M14.6f fixture). Decoder tar is
# WebGPU-target (fork's M14.7 fixture). Kernel-stub generation uses
# the same `gen_kernel_stub.py` script; WGSL device-kernel content
# lives inside `enc_devc.o`'s / `dec_devc.o`'s library_bin blob, not
# as separate `__tvm_ffi_*` symbols, so the auto-generation shape is
# identical to the CPU-only and hybrid variants.
#
# ## Usage
#
#   scripts/build-vits-variant-webgpu-full.sh
#     [--encoder-tar=PATH] [--decoder-tar=PATH] [--out=PATH]
#
#   --encoder-tar=PATH   Override encoder .tar (default: fork's WebGPU fixture).
#   --decoder-tar=PATH   Override decoder .tar (default: fork's M14.7 WebGPU fixture).
#   --out=PATH           Output .wasm path. Default:
#                        target/wasm32-wasip1/release/tvm-runtime-component-vits-webgpu-full.wasm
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
            sed -n '2,60p' "$0" | sed 's/^# //;s/^#//'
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

# Encoder: M14.6f's WebGPU-target fixture (post-patch_encoder.py Pass 2,
# no WGSL v1 blockers).
ENC_TAR="${ENC_TAR_OVERRIDE:-$VENDOR/test/encoder_webgpu_out/encoder.tar}"
# Decoder: M14.7's WebGPU fixture (bit-tolerance-passing vs LLVM
# oracle per decoder-webgpu.test.mjs — max_abs_diff = 2.38e-6).
DEC_TAR="${DEC_TAR_OVERRIDE:-$VENDOR/test/decoder_webgpu_out/decoder.tar}"
for tar in "$ENC_TAR" "$DEC_TAR"; do
    if [ ! -f "$tar" ]; then
        echo "error: model tar missing: $tar" >&2
        echo "       encoder: run $VENDOR/test/compile_encoder_webgpu.py" >&2
        echo "       decoder: run $VENDOR/test/compile_decoder_webgpu.py" >&2
        exit 1
    fi
done

OUT="${OUT_OVERRIDE:-$REPO_ROOT/target/wasm32-wasip1/release/tvm-runtime-component-vits-webgpu-full.wasm}"

echo "==> vits-webgpu-full-variant build (WebGPU encoder + WebGPU decoder)"
echo "    encoder (GPU): $ENC_TAR"
echo "    decoder (GPU): $DEC_TAR"
echo "    wasi-sdk:      $WASI_SDK"
echo "    out:           $OUT"

STAGE="$REPO_ROOT/target/tvm-variant-webgpu-full"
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

# 2. Generate kernel-registration stubs. Both encoder and decoder ship
#    the ~200-kernel WebGPU-dispatch host-side stubs (each just fires
#    the WebGPU accelerator with the pre-baked WGSL blob). Both call
#    the same fork-side gen_kernel_stub.py.
python3 "$VENDOR/test/gen_kernel_stub.py" \
    "$STAGE/enc/lib0.o" "$STAGE/enc/kernels_stub.c" "$WASI_SDK/bin/llvm-nm" \
    --sys-lib-prefix=enc_ --register-fn=tvm_variant_register_encoder_kernels
python3 "$VENDOR/test/gen_kernel_stub.py" \
    "$STAGE/dec/lib0.o" "$STAGE/dec/kernels_stub.c" "$WASI_SDK/bin/llvm-nm" \
    --sys-lib-prefix=dec_ --register-fn=tvm_variant_register_decoder_kernels

# 3. Bridge stub that fires both registrations in sequence — Rust
#    side externs the single `tvm_variant_register_kernels` symbol.
cat > "$STAGE/kernels_bridge.c" <<'C_STUB'
/* Auto-generated by build-vits-variant-webgpu-full.sh — do not edit. */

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
#    doc-comment for the rationale. The full variant reuses the same
#    `tvm-runtime-component-webgpu` world the hybrid uses: both have
#    identical import/export shape (export host:tvm-runtime + import
#    browser:webgpu); only device-selection differs, and that's a
#    Rust-side cfg.
CARGO_TOML="$CRATE_ROOT/Cargo.toml"
CARGO_TOML_BAK="$STAGE/Cargo.toml.original"
cp "$CARGO_TOML" "$CARGO_TOML_BAK"
trap 'cp "$CARGO_TOML_BAK" "$CARGO_TOML"' EXIT
sed -i.bak 's|world = "tvm-runtime-component"|world = "tvm-runtime-component-webgpu"|' "$CARGO_TOML"
rm -f "$CARGO_TOML.bak"
if ! grep -q 'world = "tvm-runtime-component-webgpu"' "$CARGO_TOML"; then
    echo "error: sed swap of target world did not take" >&2
    exit 1
fi

# 7. Invoke cargo-component with the env vars build.rs consumes:
#    - `TVM_MODEL_KERNELS_LIB`      — the archive we just built
#    - `TVM_ENABLE_WEBGPU=1`        — accelerator lib link + hybrid cfg
#    - `TVM_ENABLE_WEBGPU_FULL=1`   — full-variant cfg (both prefixes on GPU)
echo "==> cargo component build --release -p tvm-runtime-component (webgpu-full)"
cd "$REPO_ROOT"
env TVM_MODEL_KERNELS_LIB="$LIB" \
    TVM_ENABLE_WEBGPU=1 \
    TVM_ENABLE_WEBGPU_FULL=1 \
    WASI_SDK_DIR="$WASI_SDK" \
    cargo component build --release -p tvm-runtime-component

# cargo-component always writes to the same path; rename to the
# variant-specific name so all three variants (CPU-only, hybrid,
# full) coexist on disk.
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
