#!/usr/bin/env bash
# Milestone 13.7 Phase 1 — build the dual-model VITS TVM-in-wasm runtime
# component variant.
#
# The base `tvm-runtime-component.wasm` wraps the ported `tvm-rt-wasm` C
# runtime but ships with no kernels; `session::load` returns
# `InvalidModel` because the port's system-library slot is empty. That
# design is intentional (13.5 findings A/B in
# docs/milestone-13-plan.md §4).
#
# This script materialises a *dual-model* variant by whole-archive
# linking BOTH VITS encoder.tar and decoder.tar (built with distinct
# TVM `system_lib_prefix` attributes — `enc_` / `dec_` — see the port's
# `test/compile_{encoder,decoder}_wasm.py` scripts). The port's
# `SystemLibraryModuleCreateWithPrefix` — added in 13.7 — picks the
# right library_bin per-model at VM-create time.
#
# ## Fixture-vs-cognition-pipeline choice
#
# Cognition's `crates/inflect-tvm-kernel/scripts/tvm_compile.py` today
# emits a native `.so`, not a wasm-target `.tar`. Extending it with a
# `--target=wasm32-wasi` mode is a real feature — the fork's
# `test/compile_{encoder,decoder}_wasm.py` show the shape (~250 LoC
# each), but landing that in cognition would balloon 13.7 well past
# budget.
#
# TODO(M13.9): land `--target=wasm32-wasi` in tvm_compile.py so this
# script consumes cognition's own artifacts, and cognition owns the
# full compile pipeline for both native and wasm-target outputs. For
# now the script defaults to the fork's fixture `.tar`s (byte-identical
# to what a wasm-target tvm_compile.py would produce because both
# pipelines emit the same Relax-VM bytecode; the runtime doesn't know
# or care where the bundle came from).
#
# ## Symbol-collision resolution (13.7)
#
# 13.6 shipped an encoder-only variant. Landing decoder alongside
# revealed both devc.o's export the same `__tvm_ffi__library_ctx` /
# `__tvm_ffi__library_bin` symbols AND both lib0.o's expose kernels
# under the same short names (`__tvm_ffi_add`, `__tvm_ffi_add1`, ...).
# Whole-archive linking both directly would collide at link time and,
# even after rename, the bytecode inside each library_bin references
# kernels by string name — same collision at runtime lookup.
#
# The fix: TVM's `system_lib_prefix` IRModule attribute prefixes both
# the emitted C symbols AND the kernel-name strings baked into the
# library_bin blob. Compile encoder with `enc_`, decoder with `dec_`,
# and the two sets are trivially disjoint. The port's new
# SystemLibraryModuleCreateWithPrefix looks up `<prefix>__tvm_ffi__library_bin`
# / `<prefix>__tvm_ffi__library_ctx` and returns a Relax-executable
# root that imports the shared kernels trie.
#
# ## Usage
#
#   scripts/build-vits-variant.sh
#     [--encoder-tar=PATH] [--decoder-tar=PATH] [--out=PATH]
#
#   --encoder-tar=PATH   Override encoder .tar (default: fork's fixture).
#   --decoder-tar=PATH   Override decoder .tar (default: fork's fixture).
#   --out=PATH           Output .wasm path. Default:
#                        target/wasm32-wasip1/release/tvm-runtime-component-vits.wasm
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

ENC_TAR="${ENC_TAR_OVERRIDE:-$VENDOR/test/encoder_out/encoder.tar}"
DEC_TAR="${DEC_TAR_OVERRIDE:-$VENDOR/test/decoder_out/decoder.tar}"
for tar in "$ENC_TAR" "$DEC_TAR"; do
    if [ ! -f "$tar" ]; then
        echo "error: model tar missing: $tar" >&2
        echo "       Recompile via $VENDOR/test/compile_{encoder,decoder}_wasm.py" >&2
        exit 1
    fi
done

OUT="${OUT_OVERRIDE:-$REPO_ROOT/target/wasm32-wasip1/release/tvm-runtime-component-vits.wasm}"

echo "==> vits-variant build (encoder + decoder)"
echo "    encoder:  $ENC_TAR"
echo "    decoder:  $DEC_TAR"
echo "    wasi-sdk: $WASI_SDK"
echo "    out:      $OUT"

STAGE="$REPO_ROOT/target/tvm-variant"
rm -rf "$STAGE"
mkdir -p "$STAGE/enc" "$STAGE/dec"

# 1. Extract devc.o + lib0.o from each tar. TVM's `system_lib_prefix`
#    attribute renames devc.o's output file too (`enc_devc.o` /
#    `dec_devc.o`), so normalise the file names inside each stage
#    directory.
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

# 2. Generate the kernel-registration stubs for each half with the
#    matching sys_lib_prefix. gen_kernel_stub.py registers
#    `<PFX>__tvm_ffi__library_ctx` alongside kernels when prefix is set.
python3 "$VENDOR/test/gen_kernel_stub.py" \
    "$STAGE/enc/lib0.o" "$STAGE/enc/kernels_stub.c" "$WASI_SDK/bin/llvm-nm" \
    --sys-lib-prefix=enc_ --register-fn=tvm_variant_register_encoder_kernels
python3 "$VENDOR/test/gen_kernel_stub.py" \
    "$STAGE/dec/lib0.o" "$STAGE/dec/kernels_stub.c" "$WASI_SDK/bin/llvm-nm" \
    --sys-lib-prefix=dec_ --register-fn=tvm_variant_register_decoder_kernels

# 3. Emit a thin top-level bridge stub that calls both registration
#    functions in sequence. Rust's `ensure_kernels_init` externs the
#    single `tvm_variant_register_kernels` symbol.
cat > "$STAGE/kernels_bridge.c" <<'C_STUB'
/* Auto-generated by build-vits-variant.sh — do not edit. */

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

# 6. Invoke cargo-component with the env vars build.rs consumes.
echo "==> cargo component build --release -p tvm-runtime-component"
cd "$REPO_ROOT"
env TVM_MODEL_KERNELS_LIB="$LIB" WASI_SDK_DIR="$WASI_SDK" \
    cargo component build --release -p tvm-runtime-component

# cargo-component always writes to the same path; rename to the
# variant-specific name so the base component stays intact.
BASE_OUT="$REPO_ROOT/target/wasm32-wasip1/release/tvm_runtime_component.wasm"
mkdir -p "$(dirname "$OUT")"
cp "$BASE_OUT" "$OUT"

echo
echo "==> validate"
wasm-tools validate "$OUT"
echo "    OK  $(du -h "$OUT" | cut -f1)  $OUT"
