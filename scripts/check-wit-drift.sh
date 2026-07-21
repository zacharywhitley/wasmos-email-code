#!/usr/bin/env bash
#
# check-wit-drift.sh — verify that wasmos/wit/deps/<pkg> is bit-identical
# with wasmos-runtime's canonical wit/deps/<pkg> at a specific rev.
#
# Rationale: crates/compose-dynlink-adapter and crates/controller-allow-all
# reference their WIT deps via [package.metadata.component.target.dependencies]
# path = "../../wit/deps/<pkg>" — the packages must therefore live in this
# repo. But they're OWNED by wasmos-runtime and any drift is a silent
# correctness bug once the two repos have separate PR flows. This script
# is the diff.
#
# Usage:
#   scripts/check-wit-drift.sh                       # check against upstream main
#   scripts/check-wit-drift.sh <rev>                 # check against a specific rev
#   WASMOS_RUNTIME_LOCAL=/path scripts/check-wit-drift.sh   # use local checkout
#
# Environment:
#   WASMOS_RUNTIME_LOCAL   — path to a local wasmos-runtime checkout. When
#                            set, this script uses it (no git fetch). Useful
#                            for offline dev.
#   WASMOS_RUNTIME_REMOTE  — git URL to fetch from (default:
#                            https://github.com/tegmentum/wasmos-runtime.git)
#
# Exit codes:
#   0 — all vendored packages match upstream.
#   1 — one or more packages differ. Diff printed to stdout.
#   2 — script or environment error.

set -euo pipefail

REMOTE="${WASMOS_RUNTIME_REMOTE:-https://github.com/tegmentum/wasmos-runtime.git}"
REV="${1:-main}"

# Packages vendored under wit/deps/ that must track upstream. Keep this
# list in sync with wit/README.md § Vendored packages.
PACKAGES=(
    "bootstrap"
    "compose-dynlink"
    "sys-compose"
    "wasmos-admission"
    "wasmos-manifest"
    "wasmos-runtime"
)

repo_root="$(cd "$(dirname "$0")/.." && pwd)"
local_deps_root="$repo_root/wit/deps"

if [[ ! -d "$local_deps_root" ]]; then
    echo "error: $local_deps_root does not exist — run from the wasmos repo root" >&2
    exit 2
fi

# Resolve upstream checkout: local override wins over remote fetch.
if [[ -n "${WASMOS_RUNTIME_LOCAL:-}" ]]; then
    upstream_root="$WASMOS_RUNTIME_LOCAL"
    if [[ ! -d "$upstream_root/wit/deps" ]]; then
        echo "error: WASMOS_RUNTIME_LOCAL=$upstream_root does not look like a wasmos-runtime checkout (no wit/deps/)" >&2
        exit 2
    fi
    echo "Using local upstream checkout: $upstream_root"
    echo "(WASMOS_RUNTIME_LOCAL bypasses the rev arg; upstream files are read verbatim from your working tree)"
else
    # Shallow-clone upstream at the requested rev into a scratch dir.
    scratch="$(mktemp -d -t wasmos-runtime-drift-XXXXXX)"
    trap 'rm -rf "$scratch"' EXIT
    echo "Cloning $REMOTE at $REV into $scratch (shallow, sparse)..."
    git -C "$scratch" init -q
    git -C "$scratch" remote add origin "$REMOTE"
    git -C "$scratch" config core.sparseCheckout true
    printf 'wit/deps/\n' > "$scratch/.git/info/sparse-checkout"
    git -C "$scratch" fetch --depth=1 origin "$REV" -q
    git -C "$scratch" checkout -q FETCH_HEAD -- wit/deps/
    upstream_root="$scratch"
fi

fail=0
for pkg in "${PACKAGES[@]}"; do
    local_pkg="$local_deps_root/$pkg"
    upstream_pkg="$upstream_root/wit/deps/$pkg"

    if [[ ! -d "$local_pkg" ]]; then
        echo "MISSING (vendored): wit/deps/$pkg (declared in PACKAGES but not on disk)" >&2
        fail=1
        continue
    fi
    if [[ ! -d "$upstream_pkg" ]]; then
        echo "MISSING (upstream): wit/deps/$pkg (vendored here but not in upstream)" >&2
        fail=1
        continue
    fi

    # Compare recursively. --brief exits non-zero on any diff; -r recurses;
    # -q keeps the output brisk.
    if diff -rq "$local_pkg" "$upstream_pkg" > /dev/null 2>&1; then
        echo "  OK  wit/deps/$pkg"
    else
        echo "DRIFT wit/deps/$pkg"
        diff -ru "$local_pkg" "$upstream_pkg" | sed 's/^/    /'
        fail=1
    fi
done

if [[ $fail -ne 0 ]]; then
    echo
    echo "WIT drift detected. Options:"
    echo "  1. Sync wasmos to upstream: re-vendor from wasmos-runtime and commit."
    echo "  2. Push the wasmos change upstream first, then re-vendor."
    echo "Do NOT edit wit/deps/<pkg>/*.wit in wasmos directly — the source of"
    echo "truth is wasmos-runtime."
    exit 1
fi

echo
echo "All vendored WIT packages match upstream ($REV)."
