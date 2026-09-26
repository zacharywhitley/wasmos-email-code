#!/usr/bin/env bash
# Environment for building WAMR-dependent wasmos crates (runtime/wamr,
# runtime/wamr-cm) on macOS Apple Silicon.
#
# Purpose: wamrx-sys's build.rs invokes bindgen, which finds libclang
# through LIBCLANG_PATH + defaults to whatever `clang` is on PATH for
# system-header discovery. This project's `wsvm` tooling puts a
# WASI-SDK clang wrapper first on PATH (`$HOME/.tegmentum/wsvm/34/bin`);
# libclang then autodetects wasi-sysroot headers and fails with
# `<wasi/version.h> is only supported on WASI platforms`. Separately,
# without an explicit LIBCLANG_PATH bindgen falls back to a libclang
# that returns wrong pointer size for arm64-apple-darwin
# (`bindgen-0.72.1/lib.rs:917` debug_assert trips 4 vs 8).
#
# Fix: (1) point LIBCLANG_PATH at Homebrew LLVM's libclang (arm64
# native, correct pointer size). (2) strip the wsvm/*/bin prefix from
# PATH so bindgen's system-header search misses WASI-SDK.
#
# Usage:
#     source scripts/wamr-env.sh
#     cargo check -p wasmos-runtime-wamr --features wamr-sdk
#     cargo check -p wasmos-runtime-wamr-cm --features wamr-cm-sdk
#
# Second-adapter arc landing (docs/design/runtime-abstraction/
# second-adapter-arc.md): this script closes the wamrx-sys toolchain
# gate the arc's Slice 2 originally surfaced. Slices 3-6 can now
# proceed on Apple Silicon.

if [ ! -f /opt/homebrew/opt/llvm/lib/libclang.dylib ]; then
    echo "wamr-env: Homebrew LLVM not found at /opt/homebrew/opt/llvm/" >&2
    echo "wamr-env: install with 'brew install llvm' and retry" >&2
    return 1 2>/dev/null || exit 1
fi

export LIBCLANG_PATH=/opt/homebrew/opt/llvm/lib

# Strip $HOME/.tegmentum/wsvm/*/bin from PATH (the WASI-SDK clang
# wrapper). Every other entry preserved. Leaves the outer shell's
# `wsvm` machinery intact for future WASI-SDK builds — this env is
# scoped to the wamr build only.
PATH=$(echo "$PATH" | tr ':' '\n' | grep -v '\.tegmentum/wsvm' | paste -sd: -)
export PATH

# wasmcm-cm-host-wamr's wamr-rust-sdk pulls a WAMR C source tree
# whose top-level CMakeLists.txt targets `cmake_minimum_required(3.0)`.
# Modern cmake (4.x on Homebrew) rejects that as a policy without
# an explicit opt-in; setting CMAKE_POLICY_VERSION_MINIMUM=3.5
# accepts the older minimum so the wamr build finishes. Discovered
# during second-adapter arc Slice 3 landing (fea8ea748).
export CMAKE_POLICY_VERSION_MINIMUM=3.5

echo "wamr-env: LIBCLANG_PATH=$LIBCLANG_PATH"
echo "wamr-env: PATH cleaned of .tegmentum/wsvm/*/bin"
echo "wamr-env: CMAKE_POLICY_VERSION_MINIMUM=$CMAKE_POLICY_VERSION_MINIMUM"
