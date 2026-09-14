#!/usr/bin/env bash
# Reproduces the .github/workflows/ci.yml gate locally, in the same order,
# with the same strict flags. "Green here" ⇒ "green on a runner" (modulo the
# runner itself starting). Assumes the toolchain, wasm targets, and
# cargo-component are already installed (CI installs them; a dev box has them).
#
# Usage: scripts/ci-local.sh
set -euo pipefail
cd "$(dirname "$0")/.."

# girder-wasmtime has a path dep on a sibling `tvm-wasm` checkout (T1 /
# spike S5; cadence coupling accepted, DESIGN v0.9 §11). Fail early with a
# clear message instead of a cryptic cargo path error on a girder-only
# checkout. CI replicates this layout via a dual checkout (ci.yml).
if [ ! -d "../tvm-wasm/crates/tvm-wasmtime" ]; then
  echo "ERROR: sibling tvm-wasm checkout not found at ../tvm-wasm" >&2
  echo "  girder-wasmtime depends on ../../../tvm-wasm/crates/tvm-wasmtime." >&2
  echo "  Clone tegmentum/tvm-wasm next to this repo (../tvm-wasm)." >&2
  exit 1
fi

echo "==> fmt --check"
# `--all` recurses into the tvm-wasm path dep (T1 / spike S5); tvm-wasm is
# kept rustfmt-clean in its own repo so this mirrors ci.yml exactly.
cargo fmt --all -- --check

echo "==> clippy (warnings = errors)"
cargo clippy --workspace --all-targets -- -D warnings

echo "==> build fixtures (wasm32-unknown-unknown; no wasi:* — DESIGN.md §11)"
for f in echo-actor compute-actor faulty-actor reduce-actor caller-actor caps-actor loop-echo tvm-actor control-actor; do
  cargo component build --manifest-path "fixtures/$f/Cargo.toml" --target wasm32-unknown-unknown
done

echo "==> test suite (authoritative gate)"
cargo test --workspace

# C1 phase 3 / spike S7: QUIC is an OFF-BY-DEFAULT feature. The default
# gate above proves the leaf-crate default path is unchanged; this leg
# proves the opt-in QUIC path (deps + QuicEnd + PeerLink::Quic + the
# c1_two_nodes_request_reply_over_quic gate). Scoped to the two crates
# that define `quic` (girder-transport forwards into girder-runtime).
echo "==> QUIC leg (spike S7, phase 3 — off-by-default feature)"
cargo clippy -p girder-transport -p girder-runtime --all-targets --features quic -- -D warnings
cargo test -p girder-transport -p girder-runtime --features quic

echo "==> demos (defence-in-depth; self-assert on failure)"
cargo run -q -p girder-cli
for ex in parallel_mapreduce fairness supervision sir_zerocopy tvm_zerocopy managed_caps full_caps scale; do
  cargo run -q -p girder-runtime --example "$ex"
done

echo "==> ci-local: ALL GREEN"
