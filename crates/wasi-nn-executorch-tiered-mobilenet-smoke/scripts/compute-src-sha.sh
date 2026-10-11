#!/usr/bin/env bash
# Shared helper — compute a deterministic sha256 over the current
# working-tree contents of `crates/wasi-nn-executorch-tiered-mobilenet-smoke/`.
# Prints the hex digest on stdout; nothing on stderr on success.
#
# Sibling of `crates/wasi-nn-executorch-mobilenet-smoke/scripts/compute-src-sha.sh`
# — same discipline: the tiered bench script refuses to run when the
# on-disk stamp doesn't match the current source sha (protects against
# the stale-variant fingerprint problem, extra-important on the tiered
# lane where a silent decoder drift bug would surface as a false-pass
# argmax).

set -euo pipefail

CRATE_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
REPO_ROOT="$(cd "$CRATE_ROOT/../.." && pwd)"
CRATE_REL="crates/wasi-nn-executorch-tiered-mobilenet-smoke"

cd "$REPO_ROOT"

if command -v git >/dev/null 2>&1 && git rev-parse --git-dir >/dev/null 2>&1; then
    FILES="$(git ls-files -s "$CRATE_REL" \
        | awk -F'\t' '{
              split($1, meta, " ")
              mode = meta[1]
              if (mode == "100644" || mode == "100755") print $2
          }' \
        | LC_ALL=C sort \
        | grep -v -E '^'"$CRATE_REL"'/src/bindings\.rs$' || true)"
    if [ -n "$FILES" ]; then
        HASH_LINE="$(printf '%s\n' "$FILES" | git hash-object --stdin-paths | shasum -a 256 | awk '{print $1}')"
        printf '%s\n' "$HASH_LINE"
        exit 0
    fi
    # Fall through to `find` — the crate exists but isn't tracked yet.
fi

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
