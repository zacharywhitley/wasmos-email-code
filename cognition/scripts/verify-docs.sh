#!/usr/bin/env bash
# Run every wire-contract schema-doc drift-guard test in one
# invocation.
#
# Each test parses a docs/*.md schema's Field reference table
# and cross-checks it against real CLI output. A field
# renamed in Rust without a doc update — or removed from the
# doc while still in the type — fails one of these tests.
#
# Sibling of xet-wasm/scripts/verify-docs.sh, which runs the
# cognitionc-side drift guards. Add new tests here as more
# crates land JSON schemas.
#
# Usage:
#   scripts/verify-docs.sh                # run every drift test
#   scripts/verify-docs.sh --list         # print the list, exit
#
# Exit codes:
#   0  every drift-guard test passed
#   1  at least one drift-guard test failed
#   2  unknown flag / usage error

set -euo pipefail

TESTS=(
    "cognition-continuity-cli:ack_schema_doc"
    "cognition-continuity-cli:json_schema_drift"
)

if [[ "${1:-}" == "--list" ]]; then
    printf '%s\n' "${TESTS[@]}"
    exit 0
elif [[ "${1:-}" == "-h" || "${1:-}" == "--help" ]]; then
    sed -n '2,20p' "$0"
    exit 0
elif [[ $# -gt 0 ]]; then
    echo "unknown argument: $1" >&2
    exit 2
fi

overall=0
for entry in "${TESTS[@]}"; do
    IFS=: read -r crate test_name <<<"$entry"
    printf '=== %s :: tests/%s.rs ===\n' "$crate" "$test_name"
    if ! cargo test -p "$crate" --test "$test_name" -- --nocapture; then
        overall=1
    fi
done

# docs/index.html is a bundled Markdown → HTML render of every
# wire-contract doc. Someone editing a .md file without
# regenerating leaves the HTML stale; this guard fails CI in
# that case.
printf '=== docs/index.html :: build-docs-html.sh --check ===\n'
if ! bash "$(dirname "$0")/build-docs-html.sh" --check; then
    overall=1
fi

# docs/README.md indexes the per-crate wire-contract READMEs.
# Someone adding a new crates/<name>/docs/README.md without
# linking it from the workspace index leaves consumers unable
# to find it. Guard: every crate README that exists on disk
# must appear (by path fragment) in the workspace README.
printf '=== docs/README.md :: per-crate link check ===\n'
repo_root="$(cd "$(dirname "$0")/.." && pwd)"
index="$repo_root/docs/README.md"
missing=0
if [[ -f "$index" ]]; then
    while IFS= read -r readme; do
        rel="${readme#$repo_root/}"
        if ! grep -Fq "$rel" "$index"; then
            echo "docs/README.md does not link $rel" >&2
            missing=1
        fi
    done < <(find "$repo_root/crates" -maxdepth 3 -name README.md -path '*/docs/*')
else
    echo "no docs/README.md at $index — skipping index check" >&2
fi
if (( missing )); then
    overall=1
else
    echo "every crates/*/docs/README.md is linked from docs/README.md"
fi

exit "$overall"
