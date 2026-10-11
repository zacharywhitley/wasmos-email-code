# litert-wasm — CMake integration.
#
# This directory hosts the CMake shim(s) needed to build LiteRT's
# C++ runtime under wasi-sdk (wasm32-wasip2).
#
# * `wasi-sdk-toolchain.cmake` — toolchain-file wrapper over wasi-sdk's
#   shipped `share/cmake/wasi-sdk-p2.cmake`, adds LiteRT/TFLite-specific
#   flag posture (`-fno-exceptions`, `-fno-rtti`, opt-in wasi
#   emulation shims). Consumed by `scripts/build-wasi-sdk.sh` via
#   `-DCMAKE_TOOLCHAIN_FILE=...`.
#
# This top-level list file itself is a placeholder — `scripts/build-*.sh`
# invoke CMake against `~/git/LiteRT/tflite/c` directly. Kept in git so
# downstream tooling that expects a CMakeLists.txt at the root of a
# cmake/ integration tree has a landing spot.

cmake_minimum_required(VERSION 3.20)

message(STATUS
    "litert-wasm/cmake — see wasi-sdk-toolchain.cmake for the wasi-sdk "
    "toolchain wrapper; scripts/build-wasi-sdk.sh is the driver.")
