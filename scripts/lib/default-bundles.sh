# Shared helper — resolve the canonical HF repo for a substrate
# capability from `benches/default-bundles.toml`.
#
# Consumed by the substrate bench harness scripts to surface a
# concrete "try this bundle" hint in their SKIP path, and by
# `scripts/compose-substrate.sh` when a `--bundle` isn't passed
# explicitly.
#
# Usage:
#
#   . "$(dirname "$0")/lib/default-bundles.sh"
#   default_bundle_repo <capability>       # prints repo or empty
#   default_bundle_license <capability>    # prints SPDX or empty
#   default_bundle_notes <capability>      # prints notes or empty
#   default_bundles_list                    # prints one capability per line
#
# The parser is intentionally minimal — no TOML library dep, just
# awk over the ini-style [section] blocks + `key = "value"` lines
# the toml file uses.  If we grow to a shape that needs arrays or
# nested tables, swap in a real parser.

_default_bundles_root() {
    # Prefer the workspace root when invoked from a script inside
    # cognition; fall back to the current dir otherwise.
    local here
    here="$(pwd)"
    if [ -f "$here/benches/default-bundles.toml" ]; then
        echo "$here"
        return 0
    fi
    if [ -n "${COGNITION_ROOT:-}" ] && [ -f "$COGNITION_ROOT/benches/default-bundles.toml" ]; then
        echo "$COGNITION_ROOT"
        return 0
    fi
    # Walk up.
    local cur
    cur="$here"
    while [ "$cur" != "/" ]; do
        if [ -f "$cur/benches/default-bundles.toml" ]; then
            echo "$cur"
            return 0
        fi
        cur="$(dirname "$cur")"
    done
    return 1
}

_default_bundles_lookup() {
    local capability="$1" key="$2"
    local root
    root="$(_default_bundles_root)" || {
        echo "default-bundles.sh: cannot locate benches/default-bundles.toml" >&2
        return 1
    }
    awk -v want="[$capability]" -v key="$key" '
        BEGIN { in_section = 0 }
        /^\[/ {
            in_section = ($0 == want)
            next
        }
        in_section && $1 == key {
            # Strip everything up to first `"` after `=`.
            match($0, /"[^"]*"/)
            if (RSTART > 0) {
                print substr($0, RSTART + 1, RLENGTH - 2)
                exit 0
            }
        }
    ' "$root/benches/default-bundles.toml"
}

default_bundle_repo() {
    _default_bundles_lookup "$1" repo
}

default_bundle_license() {
    _default_bundles_lookup "$1" license
}

default_bundle_notes() {
    _default_bundles_lookup "$1" notes
}

default_bundles_list() {
    local root
    root="$(_default_bundles_root)" || return 1
    awk -F'[][]' '/^\[[a-z0-9-]+\]$/ { print $2 }' "$root/benches/default-bundles.toml"
}
