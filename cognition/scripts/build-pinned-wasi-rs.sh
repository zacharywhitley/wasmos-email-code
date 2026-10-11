#!/usr/bin/env bash
# Build wasm-component artifacts from wasi-rs at the pin cognition's
# compose recipe expects, and place them in `$WASI_RS_DIST` where
# `scripts/compose-runtime.sh` reads them.
#
# ## The problem this solves
#
# Peer's `~/git/wasi-rs` moves forward faster than cognition's compose
# pipeline. Two specific drift modes bite:
#
# 1. **WIT tag bumps**. wasi-rs commit `f3433b8` (2026-08-22) bumped
#    the shim's exported package versions from `@0.2.3` to `@0.2.6`.
#    Cognition's `scripts/wasi-stack.wac` still references `@0.2.3`
#    — a fresh `just build-components` at HEAD produces artifacts
#    that `wac compose` refuses with "unknown export
#    `wasi:io/streams@0.2.3`".
# 2. **Silent semantic changes**. The `descriptor.write → fs-pwrite`
#    routing landed in `c10b4ac` (same day, right before f3433b8).
#    Older builds (pre-c10b4ac) accepted writes but never hit our
#    fs-write primitive — surfaced as `ep_registered=unknown` on the
#    ORT bench BENCH: line rather than any hard failure.
#
# ## The pin
#
# `c10b4ac` — last pre-@0.2.6-bump commit that also carries the
# descriptor.write routing fix.
#
# ## What this script does
#
# 1. `git worktree add ~/git/wasi-rs-<pin> <pin>` (idempotent — reuses
#    existing worktree). Adjacent to peer's tree so cargo dep paths
#    resolve.
# 2. `just build-cores && just build-components` in the worktree.
# 3. Copy each `wasi_p2_${base}_cm.component.wasm` over the peer's
#    `~/git/wasi-rs/dist/wasi_p2_${base}.component.wasm` (the name
#    stripped of `_cm`, matching what cognition's compose reads).
# 4. Verify each byte-exact SHA against the ones baked in below.
#
# Idempotent + fast on re-invocation (cargo cache warm; ~150ms).
#
# ## Usage
#
#   bash scripts/build-pinned-wasi-rs.sh          # rebuild + sync
#   bash scripts/build-pinned-wasi-rs.sh --check  # verify current dist matches pin
#
# ## Env
#
#   WASI_RS_ROOT    — peer's checkout (default $HOME/git/wasi-rs)
#   WORKTREE_ROOT   — worktree location (default $WASI_RS_ROOT-<pin>)

set -euo pipefail

PIN_REF="c10b4ac"

# Byte-exact SHAs of each component from the c10b4ac build. Regenerate
# with `shasum -a 256 $HOME/git/wasi-rs/dist/wasi_p2_*.component.wasm`
# after a fresh build, if a follow-on wasi-rs commit warrants moving
# the pin forward. Do NOT edit these without also updating $PIN_REF
# above.
declare -a EXPECTED=(
    "wasi_p2_cli.component.wasm|c665ee61aeaa97b1ed7f47860f2ae25c632bf5863e62979cdb0766e5800f3408|25407"
    "wasi_p2_clocks.component.wasm|b050496fd2590c16eea5a8960f49cec4174c54d40cddb8b6cfaa5d62d7bf71f7|19229"
    "wasi_p2_filesystem.component.wasm|f931b7c832040b9e3d5f74e7354acfd3d26dd0e7e24f493553ceb5f98e263d92|50736"
    "wasi_p2_io.component.wasm|0362fd7bc3c4a79c8dea418f44de2f8b7415011792695b40fecb01fab94a477c|43498"
    "wasi_p2_random.component.wasm|746489ef885765eb08be3bf46415bd56a915aec442e06482c10eb5b4a85a640f|17872"
)

CHECK_ONLY=0
for arg in "$@"; do
    case "$arg" in
        --check|-n) CHECK_ONLY=1 ;;
        *) echo "unknown arg: $arg (expected --check)" >&2; exit 2 ;;
    esac
done

WASI_RS_ROOT="${WASI_RS_ROOT:-$HOME/git/wasi-rs}"
DIST_DIR="$WASI_RS_ROOT/dist"

sha_of() {
    if command -v shasum >/dev/null 2>&1; then
        shasum -a 256 "$1" | awk '{print $1}'
    elif command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$1" | awk '{print $1}'
    else
        echo "error: neither shasum nor sha256sum available" >&2
        exit 1
    fi
}

verify_dist() {
    local all_ok=1
    for entry in "${EXPECTED[@]}"; do
        IFS='|' read -r name expected_sha expected_size <<< "$entry"
        local path="$DIST_DIR/$name"
        if [ ! -f "$path" ]; then
            echo "  MISS $name" >&2
            all_ok=0
            continue
        fi
        local actual_sha
        actual_sha=$(sha_of "$path")
        local actual_size
        actual_size=$(stat -f "%z" "$path" 2>/dev/null || stat -c "%s" "$path")
        if [ "$actual_sha" != "$expected_sha" ]; then
            echo "  DRIFT $name sha=${actual_sha:0:12}… (pin=${expected_sha:0:12}…)" >&2
            all_ok=0
        elif [ "$actual_size" != "$expected_size" ]; then
            echo "  DRIFT $name size=$actual_size (pin=$expected_size)" >&2
            all_ok=0
        else
            echo "  OK    $name"
        fi
    done
    return $((1 - all_ok))
}

if [ "$CHECK_ONLY" = "1" ]; then
    if verify_dist; then
        echo "wasi-rs dist matches pin $PIN_REF"
        exit 0
    fi
    echo "wasi-rs dist DRIFTED from pin $PIN_REF" >&2
    echo "  run: bash scripts/build-pinned-wasi-rs.sh   # rebuild + sync" >&2
    exit 1
fi

if [ ! -d "$WASI_RS_ROOT/.git" ]; then
    echo "error: wasi-rs checkout missing at $WASI_RS_ROOT" >&2
    echo "       set WASI_RS_ROOT if peer's tree is elsewhere" >&2
    exit 1
fi

WORKTREE_ROOT="${WORKTREE_ROOT:-${WASI_RS_ROOT}-${PIN_REF}}"
if [ ! -d "$WORKTREE_ROOT" ]; then
    echo "==> git worktree add $WORKTREE_ROOT $PIN_REF"
    (cd "$WASI_RS_ROOT" && git worktree add "$WORKTREE_ROOT" "$PIN_REF")
else
    echo "==> reusing worktree $WORKTREE_ROOT"
fi

echo "==> cd $WORKTREE_ROOT && just build-cores && just build-components"
(cd "$WORKTREE_ROOT" && just build-cores >/dev/null && just build-components >/dev/null)

echo "==> sync pin build → $DIST_DIR (strip _cm suffix)"
mkdir -p "$DIST_DIR"
for entry in "${EXPECTED[@]}"; do
    IFS='|' read -r name _sha _size <<< "$entry"
    # Strip .component.wasm to get base (e.g. wasi_p2_io), then insert _cm.
    base="${name%.component.wasm}"
    src="$WORKTREE_ROOT/dist/${base}_cm.component.wasm"
    if [ ! -f "$src" ]; then
        echo "error: worktree build produced no $src" >&2
        exit 1
    fi
    cp -f "$src" "$DIST_DIR/$name"
done

echo "==> verify SHAs against pin"
if verify_dist; then
    echo "wasi-rs dist synced to pin $PIN_REF (build @ worktree $WORKTREE_ROOT)"
else
    echo "error: post-sync verify FAILED — pin SHAs need refresh or build is non-reproducible" >&2
    exit 1
fi
