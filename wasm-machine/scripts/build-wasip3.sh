#!/usr/bin/env bash
# Build v86-component for the experimental wasm32-wasip3 target.
#
# Prerequisites (one-time, done on the `wasip3` branch):
#
#   * rust nightly with rust-src component installed
#     (rust-toolchain.toml in the repo root pins this)
#
#   * wasip3 self-contained wasi-libc borrowed from wasip2:
#       mkdir -p ~/.rustup/toolchains/nightly-aarch64-apple-darwin/\
#         lib/rustlib/wasm32-wasip3/lib
#       ln -sf ../../wasm32-wasip2/lib/self-contained \
#         ~/.rustup/toolchains/nightly-aarch64-apple-darwin/\
#         lib/rustlib/wasm32-wasip3/lib/self-contained
#
# rustc on nightly knows about the `wasm32-wasip3` target triple
# but ships no prebuilt `rust-std` for it, so we rebuild std from
# source via `-Z build-std`.  Expect a ~30-second first-build
# penalty while std compiles; subsequent builds are incremental.

set -euo pipefail

REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$REPO_ROOT"

exec cargo build \
    --release \
    --target wasm32-wasip3 \
    -Z build-std=std,panic_abort \
    -p v86-component \
    "$@"
