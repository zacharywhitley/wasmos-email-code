#!/usr/bin/env bash
# Build the two wasm-component fixtures the ZeroFS composition
# example + live integration test consume.
#
# Both live in the sibling `~/git/zerofs-wasm/` repo (kept
# outside wasmos so the workspace doesn't inherit its rustc-1.93
# ambient pin). This script materialises them via
# cargo-component and prints the paths the callers set on
# WASMOS_ZEROFS_GUEST_WASM + WASMOS_FS_CONSUMER_WASM.
#
# Prerequisites:
#   * cargo-component installed (`cargo install cargo-component`).
#   * ~/git/zerofs-wasm/ checked out at a compatible revision.
#
# Usage:
#   scripts/build-zerofs-fixtures.sh            # build both
#   scripts/build-zerofs-fixtures.sh --print    # print env exports for
#                                                 an already-built pair
#
# On success the last two lines print:
#   export WASMOS_ZEROFS_GUEST_WASM=<path>
#   export WASMOS_FS_CONSUMER_WASM=<path>
#
# The `examples/v86-with-zerofs/tests/live_compose.rs` integration
# test picks them up automatically:
#
#   eval "$(scripts/build-zerofs-fixtures.sh --print)"
#   cargo test -p v86-with-zerofs --features live --test live_compose

set -euo pipefail

ZEROFS_ROOT="${ZEROFS_WASM_ROOT:-$HOME/git/zerofs-wasm}"
GUEST_OUT="$ZEROFS_ROOT/target/wasm32-wasip2/release/guest.wasm"
CONSUMER_OUT="$ZEROFS_ROOT/target/wasm32-wasip2/release/fshost_consumer.wasm"

case "${1:-build}" in
    --print|print)
        # Just print the env exports, don't rebuild.
        ;;
    build|--build)
        if [ ! -d "$ZEROFS_ROOT" ]; then
            echo "error: $ZEROFS_ROOT not found." >&2
            echo "       Set ZEROFS_WASM_ROOT to point at the checkout, or" >&2
            echo "       clone github.com/tegmentum/zerofs-wasm to that path." >&2
            exit 1
        fi
        if ! command -v cargo-component >/dev/null 2>&1; then
            echo "error: cargo-component not found on PATH." >&2
            echo "       Install with: cargo install cargo-component" >&2
            exit 1
        fi
        echo "[build-zerofs-fixtures] building guest + fshost-consumer (wasm32-wasip2)..."
        ( cd "$ZEROFS_ROOT" && \
            cargo component build -p guest -p fshost-consumer \
                --release --target wasm32-wasip2 )
        ;;
    *)
        echo "usage: $0 [build|--print]" >&2
        exit 2
        ;;
esac

for f in "$GUEST_OUT" "$CONSUMER_OUT"; do
    if [ ! -f "$f" ]; then
        echo "error: $f not built (rerun without --print)." >&2
        exit 1
    fi
done

echo "export WASMOS_ZEROFS_GUEST_WASM=$GUEST_OUT"
echo "export WASMOS_FS_CONSUMER_WASM=$CONSUMER_OUT"
