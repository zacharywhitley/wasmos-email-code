#!/usr/bin/env bash
# publish-metadata-scan.sh — verify a Cargo.toml has the
# publish-ready metadata fields the ADR-0029 §6.3 wasmos-runtime
# crates require, without needing crates.io connectivity.
#
# The `cargo package` / `cargo publish --dry-run` path needs
# upstream path-deps to already be on crates.io; before that lands
# (Phase 6.3 open item — waiting on operator credentials + namespace
# ownership), we can't cargo-verify downstream wasmos crates. This
# scan is what catches metadata regressions at dev time on every PR.
#
# Called from `just publish-check` for each of the 5 non-leaf
# publish-candidate crates. Fails-fast on the first bad manifest.
#
# Required fields (matched by anchored `^field` at line start so
# workspace-inherited settings via `field.workspace = true` also
# count as present):
#   * license
#   * repository
#   * description
#   * keywords
#   * categories
#
# Forbidden field:
#   * publish = false  (would silently skip the crate from
#     `cargo publish -p …` — MUST be absent for a publish-candidate)

set -eu

if [[ $# -eq 0 ]]; then
    echo "usage: publish-metadata-scan.sh <cargo-toml-path> [more...]" >&2
    exit 2
fi

required=(license repository description keywords categories)
fail=0

for manifest in "$@"; do
    if [[ ! -f "$manifest" ]]; then
        echo "!! $manifest: file not found" >&2
        fail=1
        continue
    fi
    # Restrict the search to the [package] section only — a
    # `[dependencies]` table may include `description =` from a
    # workspace-alias which would false-positive a top-level check.
    section=$(awk '/^\[package\]/{f=1;next} /^\[/{f=0} f' "$manifest")
    missing=()
    for field in "${required[@]}"; do
        if ! printf '%s\n' "$section" | grep -qE "^${field}[[:space:]]*=" ; then
            missing+=("$field")
        fi
    done
    if printf '%s\n' "$section" | grep -qE '^publish[[:space:]]*=[[:space:]]*false' ; then
        missing+=("MUST-NOT-be:publish=false")
    fi
    if [[ ${#missing[@]} -eq 0 ]]; then
        echo "OK $manifest"
    else
        echo "!! $manifest: missing required publish fields: ${missing[*]}" >&2
        fail=1
    fi
done

exit "$fail"
