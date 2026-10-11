#!/usr/bin/env bash
# Build webrtc-vad-component for wasm32-wasip2 with the wasi-sdk
# pointed at ~/git/ffmpeg-wasm/ffmpeg-wasm-build/wasi-sdk-29/
# (the bundled SDK the workspace already ships).
#
# libfvad's ~10 small C files cross-compile via cc::Build; we
# just need to tell cc where the wasi-sdk clang + sysroot live.
# Override WASI_SDK_PATH in the environment to point somewhere
# else.
set -euo pipefail

: "${WASI_SDK_PATH:=$HOME/git/ffmpeg-wasm/ffmpeg-wasm-build/wasi-sdk-29}"
if [[ ! -d "$WASI_SDK_PATH" ]]; then
    echo "ERROR: wasi-sdk not found at $WASI_SDK_PATH" >&2
    echo "Set WASI_SDK_PATH to a wasi-sdk installation, or bootstrap the" >&2
    echo "bundled one at ~/git/ffmpeg-wasm/ffmpeg-wasm-build/wasi-sdk-29/" >&2
    exit 1
fi

export CC_wasm32_wasip2="$WASI_SDK_PATH/bin/clang"
export AR_wasm32_wasip2="$WASI_SDK_PATH/bin/llvm-ar"
export CFLAGS_wasm32_wasip2="--sysroot=$WASI_SDK_PATH/share/wasi-sysroot --target=wasm32-wasip2"

cd "$(dirname "$0")/../.."
exec cargo build -p webrtc-vad-component --target wasm32-wasip2 "$@"
