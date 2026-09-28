#!/usr/bin/env bash
# Regenerate the per-crate `wit/` trees for the wasm components
# in this workspace from the vendored WIT source at
# `wasmos/ducklink/wit/`.
#
# Each crate's Cargo.toml `[package.metadata.component.target]`
# points at its own `wit/` dir; those dirs are `.gitignore`d
# because they're derived from the vendored source. Run this
# script on a fresh checkout (or after updating the vendored
# source) so `cargo component build` finds what it needs.
#
# The vendored source lives at `../wit/` relative to this
# script's parent (i.e. `wasmos/ducklink/wit/`). It's a copy
# of the source WIT tree that used to live at
# `~/git/ducklink/wit/` before the 2026-09-24 subtree
# migration; ducklink is the native workspace now and the
# WITs travel with the wasm crates that consume them.
#
# Ported from `~/git/ducklink/scripts/sync-cli-wit.sh`
# (SLICE-INT-followup-3 hygiene, 2026-09-28).
#
# Usage:
#   scripts/sync-crate-wits.sh

set -euo pipefail

REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
WIT_ROOT="$REPO_ROOT/wit"

if [ ! -d "$WIT_ROOT" ]; then
    echo "vendored WIT source missing at $WIT_ROOT" >&2
    exit 1
fi

# Populate a single crate's wit/ tree from WIT_ROOT.
# $1: crate dir (e.g. "$REPO_ROOT/crates/ducklink-cli")
# $2: target-world WIT filename under $WIT_ROOT/standalone/
#     (e.g. "duckdb-cli.wit" or "loader-stub.wit")
sync_one() {
    local crate_dir="$1"
    local target_wit_name="$2"
    local crate_wit="$crate_dir/wit"

    if [ ! -f "$WIT_ROOT/standalone/$target_wit_name" ]; then
        echo "target WIT missing: $WIT_ROOT/standalone/$target_wit_name" >&2
        exit 1
    fi

    rm -rf "$crate_wit"
    mkdir -p "$crate_wit/deps/duckdb/deps"

    cp "$WIT_ROOT/standalone/$target_wit_name" "$crate_wit/$target_wit_name"
    cp "$WIT_ROOT/core/duckdb-core.wit" "$crate_wit/deps/duckdb/component.wit"
    cp "$WIT_ROOT/core/deps.toml" "$crate_wit/deps/duckdb/deps.toml"

    rm -rf "$crate_wit/deps/duckdb-extension"
    cp -R "$WIT_ROOT/duckdb-extension" "$crate_wit/deps/duckdb-extension"
    rm -rf "$crate_wit/deps/duckdb/deps/duckdb-extension"
    cp -R "$WIT_ROOT/duckdb-extension" "$crate_wit/deps/duckdb/deps/duckdb-extension"

    for dep in "$WIT_ROOT"/deps/*; do
        name="$(basename "$dep")"
        rm -rf "$crate_wit/deps/$name"
        cp -R "$dep" "$crate_wit/deps/$name"
        # Nested copy under the vendored duckdb package's own deps/
        # so its deps.toml resolves without falling off the edge.
        rm -rf "$crate_wit/deps/duckdb/deps/$name"
        cp -R "$dep" "$crate_wit/deps/duckdb/deps/$name"
    done

    echo "  -> $crate_wit"
}

echo "[sync-crate-wits] source: $WIT_ROOT"
sync_one "$REPO_ROOT/crates/ducklink-cli" "duckdb-cli.wit"
sync_one "$REPO_ROOT/crates/ducklink-loader" "loader-stub.wit"
echo "[sync-crate-wits] done"
