# wasi-p2-rs top-level recipes.
#
# `just` is optional; every recipe here is a thin wrapper around cargo
# or mvn that you can also invoke directly. Install just from
# https://github.com/casey/just.

set shell := ["bash", "-cu"]

WASM_TARGET := "wasm32-unknown-unknown"
WASM_CRATES := "wasi-p2-common wasi-p2-cli wasi-p2-clocks wasi-p2-random wasi-p2-io wasi-p2-filesystem"

# Default: fast host-side smoke.
default: check

# `cargo check` on host for every workspace member.
check:
    cargo check --workspace --all-targets

# `cargo test` on host for every workspace member.
test:
    cargo test --workspace --all-features

# Cross-compile every wasi-p2-* crate + the example to wasm32-unknown-unknown.
build-wasm:
    cargo build --workspace --target {{WASM_TARGET}} --release
    @echo "wasm artifacts:"
    @find target/{{WASM_TARGET}}/release -maxdepth 1 -name '*.wasm' -print

# Clippy pedantic across the workspace, warnings-as-errors.
lint:
    cargo clippy --workspace --all-targets -- -D warnings
    cargo clippy --workspace --target {{WASM_TARGET}} -- -D warnings

# Format everything (Rust).
fmt:
    cargo fmt --all

fmt-check:
    cargo fmt --all -- --check

# Java module: compile + test. Requires Maven and Java 11+.
mvn-compile:
    cd adapters/endive && mvn -q compile

mvn-test:
    cd adapters/endive && mvn -q test

# End-to-end: wasm build then Java tests (which pick up the freshly
# built wasi-p2-clocks.wasm and run the shape-proof smoke test).
e2e: build-wasm mvn-test

# Housekeeping.
clean:
    cargo clean
    cd adapters/endive && mvn -q clean
