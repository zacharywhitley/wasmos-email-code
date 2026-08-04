#!/usr/bin/env bash
# Build the std::fs consumer, compose it onto the ZeroFS component, and run the
# composed `wasi:cli/run` command with its filesystem backed by ZeroFS.
#
# Proves: a real Rust `std::fs` program's file I/O goes through wasi:filesystem
# -> ZeroFS -> the host object store. See stdfs-consumer/README-notes at the top
# of src/main.rs and zerofs-cli/src/stdfs.rs.
set -euo pipefail
cd "$(dirname "$0")/.."   # repo root

GUEST=target/wasm32-wasip1/debug/guest.wasm
STD=target/wasm32-wasip2/debug/stdfs-consumer.wasm
COMPOSED=target/composed/stdfs_over_zerofs.wasm

echo "==> building ZeroFS component (guest)"
cargo component build -p guest --target wasm32-wasip2

echo "==> building std::fs consumer"
cargo build -p stdfs-consumer --target wasm32-wasip2

echo "==> composing consumer onto ZeroFS via wac plug"
mkdir -p target/composed
# The ZeroFS component (plug) satisfies the consumer's (socket) wasi:filesystem
# + wasi:io + wasi:cli + wasi:clocks + wasi:random imports. Version skew is fine:
# the consumer imports these at 0.2.6 (rustc std) and the plug exports 0.2.12;
# `wac`/wasmtime match semver-compatibly. The remaining imports on the result are
# host-satisfiable (object-store + host wasi).
wac plug --plug "$GUEST" "$STD" -o "$COMPOSED"

echo "==> building the runner host"
cargo build -p zerofs-cli

echo "==> running: std::fs program backed by ZeroFS"
# --verify-with makes the runner also verify persistence by reading the file
# back through a fresh, independent ZeroFS instance over the same store.
./target/debug/zerofs stdfs --verify-with "$GUEST" "$COMPOSED"
