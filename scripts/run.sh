#!/usr/bin/env bash
# Convenience wrapper around `wasmtime run` for the v86 component.
# Forwards V86_* environment variables and exposes the workspace as
# the guest's root preopen so the component can read kernel / disk /
# busybox / BIOS files at runtime.
#
# Usage:
#   scripts/run.sh                       # default mode: seabios
#   V86_MODE=test     scripts/run.sh
#   V86_MODE=pcitest  scripts/run.sh
#   V86_MODE=linux    scripts/run.sh
#   V86_MODE=linux    scripts/run.sh < commands.txt
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
WASM="$REPO_ROOT/target/wasm32-wasip2/release/v86.wasm"

if [[ ! -f "$WASM" ]]; then
    echo "build the component first: cargo build --package v86-component --target wasm32-wasip2 --release" >&2
    exit 1
fi

# Forward all V86_* env vars wasmtime would otherwise drop.
env_args=()
while IFS='=' read -r k v; do
    [[ $k == V86_* ]] || continue
    env_args+=(--env "$k=$v")
done < <(env)

# -S http enables wasi:http/outgoing-handler so V86_MODE=netboot can
# fetch iPXE-referenced artifacts from real URLs on cache miss.
# -S inherit-network enables wasi:sockets/udp so
# V86_NE2K_BRIDGE=gateway can NAT-forward the guest's DNS / UDP
# traffic to the real internet.  Both flags are harmless for modes
# that don't use the corresponding APIs.
exec wasmtime run \
    -S http \
    -S inherit-network \
    --dir="$REPO_ROOT::/" \
    "${env_args[@]}" \
    "$WASM" \
    "$@"
