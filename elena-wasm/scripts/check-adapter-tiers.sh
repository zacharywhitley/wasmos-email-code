#!/usr/bin/env bash
# check-adapter-tiers.sh
#
# Enforces D-007's "shim-tier packages MUST document their tier in the
# package README.md" clause (docs/decisions.md#d-007-...). The pragmatic
# generalisation this script actually enforces: any packages/<name>/
# whose package.json describes it as an "adapter for WasmOS" must, if it
# has a README.md, declare its D-007 fit tier there. If a peer-adapter
# package has no README at all, that is flagged too — a new adapter
# landing without any orientation is exactly the case this check exists
# to catch (see CONTRIBUTING.md for the process).
#
# Runs from the repo root; safe to invoke locally (`just check-adapter-tiers`)
# or from CI (.github/workflows/adapter-tier-check.yml). Zero deps beyond
# bash + coreutils.

set -euo pipefail

repo_root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$repo_root"

failed=0
checked=0

# Adapter packages are identified by the "adapter for WasmOS" phrase in
# their package.json description. Every current adapter uses it; new
# adapters are expected to follow the same convention.
mapfile -t adapter_pkgs < <(
    for pj in packages/*/package.json; do
        if grep -q "adapter for WasmOS" "$pj"; then
            dirname "$pj"
        fi
    done
)

if [ "${#adapter_pkgs[@]}" -eq 0 ]; then
    echo "check-adapter-tiers: no adapter packages found — nothing to check." >&2
    exit 0
fi

# The Tier declaration is: "**Tier N — <fit> fit**" (see
# packages/angular/README.md and packages/htmx/README.md for the shape).
# The regex accepts an em dash OR a hyphen so a lint doesn't fight
# consumers who prefer one over the other.
tier_regex='\*\*Tier [0-9]+ [—-] '

for pkg in "${adapter_pkgs[@]}"; do
    name="$(basename "$pkg")"
    readme="$pkg/README.md"
    checked=$((checked + 1))
    if [ ! -f "$readme" ]; then
        echo "ERROR: $pkg is a WasmOS adapter but has no README.md."
        echo "  D-007 requires the adapter to document its fit tier."
        echo "  Add: **Tier N — <clean|contested|shim> fit** (per D-007)."
        failed=1
        continue
    fi
    if ! grep -qE "$tier_regex" "$readme"; then
        echo "ERROR: $readme does not declare its D-007 fit tier."
        echo "  Expected a line like: **Tier N — <clean|contested|shim> fit** (per [D-007](../../docs/decisions.md#d-007-...))."
        failed=1
    fi
done

if [ "$failed" -eq 0 ]; then
    echo "check-adapter-tiers: OK — $checked adapter package(s) declare a D-007 fit tier."
fi

exit "$failed"
