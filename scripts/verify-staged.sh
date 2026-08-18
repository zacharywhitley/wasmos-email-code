#!/usr/bin/env bash
# scripts/verify-staged.sh
#
# Belt-and-suspenders check before committing when parallel agents
# may be writing to the tree. See docs/adr/ADR-0008-parallel-agent-git-hygiene.md
# and CONTRIBUTING.md §"Working with parallel background agents".
#
# Usage:
#   scripts/verify-staged.sh                # show staged set
#   scripts/verify-staged.sh crates/foo/    # show staged set, warn if
#                                           # any staged path is OUTSIDE
#                                           # the given prefix(es)
#
# The --stat output is printed to stdout. Any foreign-path warnings go
# to stderr. Exit status:
#   0  no staged changes, or all staged paths inside declared prefix(es)
#   1  staged paths exist outside the declared prefix(es) — investigate
#      before committing (this is the concurrent-staging-race signature)
#   2  invocation error
#
# The script never modifies the index. It only inspects.

set -euo pipefail

if ! git rev-parse --is-inside-work-tree >/dev/null 2>&1; then
    echo "verify-staged: not inside a git working tree" >&2
    exit 2
fi

# Collect staged paths (added, modified, deleted, renamed, copied).
# -z + NUL-splitting handles paths with spaces / newlines.
mapfile -d '' staged < <(git diff --cached --name-only -z)

if [ ${#staged[@]} -eq 0 ]; then
    echo "verify-staged: nothing staged."
    exit 0
fi

echo "verify-staged: staged file set:"
git diff --cached --stat

# ---------------------------------------------------------------------
# WIT reserved-keyword scan — delegate to scripts/wit-lint.sh so the
# same implementation runs pre-commit, in the pre-commit hook, and in
# CI. Only fires when at least one .wit file is staged; zero cost for
# Rust-only commits. Blocking (exit 1) on any hit.
# ---------------------------------------------------------------------
wit_staged=()
for path in "${staged[@]}"; do
    case "$path" in
        *.wit) wit_staged+=("$path") ;;
    esac
done

if [ ${#wit_staged[@]} -gt 0 ]; then
    script_dir="$(cd "$(dirname "$0")" && pwd)"
    if ! "$script_dir/wit-lint.sh" "${wit_staged[@]}"; then
        exit 1
    fi
fi

# No prefix arguments — informational mode, no filtering.
if [ $# -eq 0 ]; then
    echo
    echo "verify-staged: no prefixes given; showing staged set only."
    echo "verify-staged: pass one or more path prefixes to check for foreign files, e.g."
    echo "               scripts/verify-staged.sh crates/adapter-wasm-cm/ wit/deps/wasmos-host/"
    exit 0
fi

# Filter mode: warn on any staged path not under one of the given prefixes.
foreign=()
for path in "${staged[@]}"; do
    matched=0
    for prefix in "$@"; do
        case "$path" in
            "$prefix"*) matched=1; break ;;
        esac
    done
    if [ "$matched" -eq 0 ]; then
        foreign+=("$path")
    fi
done

if [ ${#foreign[@]} -ne 0 ]; then
    {
        echo
        echo "verify-staged: WARNING — ${#foreign[@]} staged path(s) outside the declared prefix(es):"
        for path in "${foreign[@]}"; do
            printf '  %s\n' "$path"
        done
        echo
        echo "verify-staged: This is the concurrent-staging-race signature."
        echo "verify-staged: Unstage foreign paths with 'git restore --staged <path>' before committing."
        echo "verify-staged: See docs/adr/ADR-0008-parallel-agent-git-hygiene.md."
    } >&2
    exit 1
fi

echo
echo "verify-staged: all staged paths are inside the declared prefix(es)."
exit 0
