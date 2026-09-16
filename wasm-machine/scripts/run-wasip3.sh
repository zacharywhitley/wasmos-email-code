#!/usr/bin/env bash
# Convenience wrapper around `wasmtime run` for the experimental
# wasip3 component produced by `scripts/build-wasip3.sh`.
#
# Compared to `scripts/run.sh` this adds:
#   * target/wasm32-wasip3/... path instead of wasip2
#   * `-S p3` to enable wasi:sockets@0.3 host APIs
#   * `-W component-model-async` to enable the async lifting/
#     lowering that wasip3's async `send` / `receive` / `wait_for`
#     need — without this wasmtime refuses to even parse the
#     component ("async component functions require the component
#     model async feature").
#
# Usage is otherwise identical to `scripts/run.sh`:
#
#   V86_MODE=test            scripts/run-wasip3.sh
#   V86_MODE=linux           scripts/run-wasip3.sh
#   V86_NE2K_BRIDGE=gateway \
#   V86_UDP_BACKEND=p3       scripts/run-wasip3.sh

set -euo pipefail

REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
WASM="$REPO_ROOT/target/wasm32-wasip3/release/v86.wasm"

if [[ ! -f "$WASM" ]]; then
    echo "build the component first: scripts/build-wasip3.sh" >&2
    exit 1
fi

env_args=()
while IFS='=' read -r k v; do
    [[ $k == V86_* ]] || continue
    env_args+=(--env "$k=$v")
done < <(env)

exec wasmtime run \
    -S http \
    -S inherit-network \
    -S p3 \
    -W component-model-async \
    --dir="$REPO_ROOT::/" \
    "${env_args[@]}" \
    "$WASM" \
    "$@"
