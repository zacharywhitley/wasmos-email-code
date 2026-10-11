#!/usr/bin/env bash
# Shared helper — compute a deterministic sha256 over the current
# working-tree contents of `crates/wasi-nn-tvm-component/`. Prints
# the hex digest on stdout; nothing on stderr on success.
#
# Used by:
#   * scripts/build-vits-variant-hybrid.sh, build-vits-variant-full.sh
#     — stamps `<variant>.wasm.srcsha` at build time.
#   * scripts/bench-wasi-nn-tvm-webgpu.sh, bench-wasi-nn-tvm-webgpu-full.sh
#     — refuses to run when the on-disk stamp doesn't match the
#     current source sha (the exact stale-variant fingerprint the
#     M16.10 bench pass tripped over; see docs/perf-mitigation-plan.md).
#
# Uses git as the enumerator so uncommitted edits are hashed via the
# working-tree copy (git hash-object on tracked paths). Missing git or
# a detached tarball checkout falls back to `find`; if BOTH fail the
# script exits non-zero (a stale-variant check that silently passes
# because the sha helper broke would defeat the entire fix).

set -euo pipefail

CRATE_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
REPO_ROOT="$(cd "$CRATE_ROOT/../.." && pwd)"
CRATE_REL="crates/wasi-nn-tvm-component"

cd "$REPO_ROOT"

# Skip cargo-component-regenerated bindings.rs (path in the gitignore;
# git ls-files would already omit it, but the `find` fallback might not).
GITIGNORE_EXCLUDES=(
    "-e" "src/bindings.rs"
)

if command -v git >/dev/null 2>&1 && git rev-parse --git-dir >/dev/null 2>&1; then
    # Filter tracked entries to regular files (modes 100644 / 100755).
    # `wit/deps/*` are symlinks (mode 120000) into the shared repo-root
    # wit/ tree; git hash-object can't hash a symlink-to-directory via
    # --stdin-paths, and following the link into the shared tree would
    # blow the "source sha for THIS crate" scope. Also skip
    # `src/bindings.rs` — cargo-component regenerates it on every
    # build, so hashing it produces a spurious stale-variant signal
    # every time cargo-component reruns.
    FILES="$(git ls-files -s "$CRATE_REL" \
        | awk -F'\t' '{
              split($1, meta, " ")
              mode = meta[1]
              if (mode == "100644" || mode == "100755") print $2
          }' \
        | LC_ALL=C sort \
        | grep -v -E '^'"$CRATE_REL"'/src/bindings\.rs$' || true)"
    if [ -z "$FILES" ]; then
        echo "compute-src-sha: git ls-files found no regular files under $CRATE_REL" >&2
        exit 1
    fi
    # `git hash-object --stdin-paths` hashes the WORKING TREE copy
    # (respects uncommitted edits); concat + shasum256 the per-file
    # hashes for a deterministic whole-crate digest.
    HASH_LINE="$(printf '%s\n' "$FILES" | git hash-object --stdin-paths | shasum -a 256 | awk '{print $1}')"
    printf '%s\n' "$HASH_LINE"
    exit 0
fi

# Fallback: no git available. Use `find` + shasum. Slower but works on
# a tarball checkout.
if ! command -v shasum >/dev/null 2>&1; then
    echo "compute-src-sha: neither git nor shasum available; cannot stamp source sha." >&2
    exit 1
fi

FILES="$(cd "$CRATE_REL" && find . -type f \
    -not -path './src/bindings.rs' \
    -not -path './target/*' \
    | LC_ALL=C sort)"
if [ -z "$FILES" ]; then
    echo "compute-src-sha: find turned up no files under $CRATE_REL" >&2
    exit 1
fi
HASH_LINE="$(cd "$CRATE_REL" && printf '%s\n' "$FILES" | xargs shasum -a 256 | shasum -a 256 | awk '{print $1}')"
printf '%s\n' "$HASH_LINE"
