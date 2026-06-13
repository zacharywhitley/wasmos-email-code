#!/usr/bin/env bash
# Run .github/workflows/ci.yml *locally* via `act` (https://github.com/nektos/act).
# Until tegmentum/girder goes public (A1) and the GitHub-hosted runner is free,
# this is the most faithful local mirror of the real CI gate — same workflow
# YAML, same Linux runner image (ubuntu-22.04, amd64 under QEMU on M-series).
#
# Two-script story:
# - scripts/ci-local.sh : the gates run directly in your shell against your
#                         host toolchain (fastest; macOS-native).
# - scripts/ci-act.sh   : the same workflow YAML executed inside a containerized
#                         Linux runner. Catches Linux-only / runner-only deltas
#                         before pushing.
#
# Requirements:
# - act installed (`brew install act` or `gh extension install nektos/gh-act`)
# - Docker daemon reachable at /var/run/docker.sock (Docker Desktop running,
#   or colima/OrbStack with the standard symlink in place)
# - Sibling `../tvm-wasm` checkout (same as ci-local.sh — T1 / spike S5)
#
# Notes:
# - Defaults live in .actrc (image, --container-architecture linux/arm64,
#   --container-daemon-socket -, --secret-file). Pattern mirrors the in-org
#   sibling repo ~/git/sqlite-wasm/.actrc.
# - The workflow's cross-repo tvm-wasm checkout is guarded by `if: ${{ !env.ACT }}`;
#   we bind-mount the local sibling at /tvm-wasm-local instead and the workflow
#   symlinks it into place. No TVM_WASM_PAT needed locally.
# - First run installs the Rust toolchain + cargo-component + builds wasmtime
#   from source inside the container — minutes, not tens of minutes (arm64
#   native, no QEMU). Subsequent runs reuse the build cache.
set -euo pipefail
cd "$(dirname "$0")/.."

if ! command -v act >/dev/null 2>&1; then
  echo "ERROR: act not installed. Install via 'brew install act' or 'gh extension install nektos/gh-act'." >&2
  exit 1
fi

if [ ! -d "../tvm-wasm/crates/tvm-wasmtime" ]; then
  echo "ERROR: sibling tvm-wasm checkout not found at ../tvm-wasm" >&2
  echo "  girder-wasmtime depends on ../../../tvm-wasm/crates/tvm-wasmtime." >&2
  echo "  Clone tegmentum/tvm-wasm next to this repo (../tvm-wasm)." >&2
  exit 1
fi

TVM_WASM_ABS="$(cd ../tvm-wasm && pwd)"

# Touch an empty .secrets file so --secret-file in .actrc doesn't error
# when the user hasn't populated TVM_WASM_PAT (the cross-repo checkout is
# ACT-skipped by the workflow's `if: ${{ !env.ACT }}` guard).
[ -f .secrets ] || : > .secrets

echo "==> running ci.yml via act"
echo "    image          : catthehacker/ubuntu:act-latest (linux/arm64 native)"
echo "    tvm-wasm bind  : $TVM_WASM_ABS -> /tvm-wasm-local (ro)"

# `--container-options "-v ...:ro"` bind-mounts the local sibling tvm-wasm into
# the runner container; the workflow's ACT-conditional step symlinks it to
# $GITHUB_WORKSPACE/tvm-wasm so the tvm-wasmtime path dep resolves.
exec act push \
  --container-options "-v ${TVM_WASM_ABS}:/tvm-wasm-local:ro" \
  "$@"
