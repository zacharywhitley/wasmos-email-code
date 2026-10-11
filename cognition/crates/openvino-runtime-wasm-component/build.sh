#!/usr/bin/env bash
# Build the openvino-runtime-wasm-component.
#
# Compiles wrapper.cpp + wit-bindgen-generated glue with wasi-sdk +
# -fwasm-exceptions, links against every libopenvino_*.a produced by
# the wasi-sdk OpenVINO build (see docs/spec/openvino-wasi-sdk-patches/),
# then wraps the resulting wasm module as a Component with wasm-tools.

set -euo pipefail

OV_SPIKE="${OV_SPIKE:-$HOME/git/openvino-wasi-spike/openvino}"
OV_LIB="$OV_SPIKE/bin/ia32/Release"
# wasi-sdk 34 for phase-4 wasm-eh support (see the -mllvm flag below).
# wasi-sdk 33 also works but emits phase-3 (rejected by wasmtime 47).
WASI_SDK="${WASI_SDK_PREFIX:-$HOME/.tegmentum/wsvm/34}"

CRATE_DIR="$(cd "$(dirname "$0")" && pwd)"
SRC_DIR="$CRATE_DIR/src"
OUT_DIR="$CRATE_DIR/build"

mkdir -p "$OUT_DIR"

echo "== Compile + Link =="

# All the archives from the wasi-sdk OpenVINO build.  Order matters
# for wasm-ld; the --start-group / --end-group brackets resolve any
# cycles between the OpenVINO libs.
# NB: no --start-group / --end-group needed — wasm-ld resolves
# archive cycles natively (unlike GNU ld).  wasm-component-ld
# rejects those flags outright.
LIBS=(
    -lopenvino_c
    -lopenvino
    -lopenvino_runtime_s
    -lopenvino_template_plugin
    -lopenvino_template_plugin_version
    -lopenvino_interpreter_backend
    -lopenvino_reference
    -lopenvino_onednn_cpu
    -lopenvino_ir_frontend
    -lopenvino_common_translators
    -lopenvino_offline_transformations
    -lopenvino_xml_util
    -lopenvino_util
    -lopenvino_shape_inference
    -lopenvino_shutdown
    -lopenvino_itt
    -lpugixml
    # ittnotify removed: -DENABLE_PROFILING_ITT=OFF means the
    # openvino libs don't reference its symbols; keeping it in
    # the link list would drag in dlerror (which wasi-libc
    # doesn't provide) via its own ittnotify_static.c.
)

# Point at wasi-sdk's eh sysroot subdirectory explicitly.
# -fwasm-exceptions selects the eh libc++/libc++abi at compile
# time (via include-path selection under noeh/ vs eh/), but the
# link step doesn't auto-add the eh lib search path — the driver
# picks the default (noeh) sysroot for link.  --sysroot works to
# override.  Also link libc++abi + libunwind explicitly so the
# wasm-eh helper symbols (__cpp_exception, __wasm_lpad_context,
# _Unwind_CallPersonality) get pulled in.
EH_SYSROOT="$WASI_SDK/share/wasi-sysroot"
EH_LIB="$EH_SYSROOT/lib/wasm32-wasip2/eh"

"$WASI_SDK/bin/clang++" \
    --target=wasm32-wasip2 \
    --sysroot="$EH_SYSROOT" \
    -fwasm-exceptions -mllvm -wasm-use-legacy-eh=false \
    -std=c++23 \
    -O2 \
    -I "$SRC_DIR" \
    -I "$EH_SYSROOT/include/wasm32-wasip2/eh/c++/v1" \
    -I "$EH_SYSROOT/include/wasm32-wasip2" \
    -I "$OV_SPIKE/src/inference/include" \
    -I "$OV_SPIKE/src/core/include" \
    -I "$OV_SPIKE/src/bindings/c/include" \
    "$SRC_DIR/wrapper.cpp" \
    "$SRC_DIR/openvino_runtime_component.cpp" \
    "$SRC_DIR/openvino_runtime_component_component_type.o" \
    -L "$OV_LIB" \
    -L "$EH_LIB" \
    "${LIBS[@]}" \
    -lc++ -lc++abi -lunwind \
    -lwasi-emulated-mman -lwasi-emulated-getpid \
    -Wl,--strip-debug \
    -o "$OUT_DIR/openvino_runtime_component.core.wasm"

echo "== Verify =="
# wasm-component-ld produces a WebAssembly Component directly
# (magic 0d 00 01 00), not a raw module — no wasm-tools
# component new wrap needed.  Rename to the friendly filename.
mv "$OUT_DIR/openvino_runtime_component.core.wasm" \
   "$OUT_DIR/openvino_runtime_component.wasm"

echo ""
echo "== Result =="
ls -lh "$OUT_DIR/"
echo ""
echo "== Component WIT surface =="
wasm-tools component wit "$OUT_DIR/openvino_runtime_component.wasm" | head -25
