#!/usr/bin/env bash
# scripts/verify-staged.sh
#
# Belt-and-suspenders check before committing when parallel agents
# may be writing to the tree. See docs/adr/0008-parallel-agent-git-hygiene.md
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
# WIT reserved-keyword scan
#
# Catches bare reserved-word field / param names (e.g. `from:`
# unescaped, per the c4f5872 regression that made every `bindgen!`
# in root src/lib.rs fail to parse). WIT reserves these names; using
# one as an identifier requires a %-prefix (`%from: node-id`).
#
# Runs in both informational and filter modes, so a rust-only commit
# with `verify-staged.sh` (no args) still gets checked when a sibling
# WIT file is staged. Zero cost for Rust-only commits — only .wit
# paths are scanned. Blocking (exit 1) on any hit — this is a bug
# pattern, not a style preference.
# ---------------------------------------------------------------------
wit_staged=()
for path in "${staged[@]}"; do
    case "$path" in
        *.wit) wit_staged+=("$path") ;;
    esac
done

if [ ${#wit_staged[@]} -gt 0 ]; then
    # WIT reserved-word list per the Component Model spec
    # (github.com/WebAssembly/component-model design/mvp/WIT.md).
    # `to` is NOT reserved — deliberately excluded to avoid false
    # positives on the `graph-edge { from: ..., to: ... }` shape.
    wit_reserved='use|type|resource|func|record|enum|flags|variant|static|interface|world|import|export|package|include|as|with|stream|future|list|option|result|tuple|own|borrow|constructor|from|u8|u16|u32|u64|s8|s16|s32|s64|f32|f64|char|bool|string|error-context'
    wit_findings=()
    for wf in "${wit_staged[@]}"; do
        [ -f "$wf" ] || continue
        while IFS= read -r hit; do
            wit_findings+=("$hit")
        done < <(awk -v RESERVED="$wit_reserved" '
            BEGIN {
                n = split(RESERVED, kws, "|")
                for (i = 1; i <= n; i++) resv[kws[i]] = 1
            }
            {
                # Strip trailing line-comments before matching.
                sub(/\/\/.*$/, "")
                if (match($0, /^[[:space:]]*[A-Za-z_][A-Za-z0-9_-]*[[:space:]]*:/)) {
                    ident = substr($0, RSTART, RLENGTH)
                    gsub(/[[:space:]:]/, "", ident)
                    if (ident in resv) {
                        printf "%s:%d: %s\n", FILENAME, NR, $0
                    }
                }
            }
        ' "$wf")
    done
    if [ ${#wit_findings[@]} -gt 0 ]; then
        {
            echo
            echo "verify-staged: WIT reserved-keyword scan found ${#wit_findings[@]} bare identifier(s):"
            for f in "${wit_findings[@]}"; do
                printf '  %s\n' "$f"
            done
            echo
            echo "verify-staged: WIT reserves these names; using one as a field / param"
            echo "verify-staged: name requires a %-prefix (e.g. '%from: node-id')."
            echo "verify-staged: See commit c4f5872 for the regression this catches."
        } >&2
        exit 1
    fi
    echo "verify-staged: WIT reserved-keyword scan clean (${#wit_staged[@]} .wit file(s) checked)."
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
        echo "verify-staged: See docs/adr/0008-parallel-agent-git-hygiene.md."
    } >&2
    exit 1
fi

echo
echo "verify-staged: all staged paths are inside the declared prefix(es)."
exit 0
