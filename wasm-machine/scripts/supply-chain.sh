#!/usr/bin/env bash
# scripts/supply-chain.sh — workspace supply-chain freeze gate.
#
# Runs the two supply-chain tools we ship policy for and exits non-zero
# on any finding not already documented in `.cargo/audit.toml` +
# `deny.toml`.  See `docs/wasmtime-supply-chain.md` for the full
# 30-day-SLO policy this script enforces.
#
# Layout of the run
#   1. cargo-deny check advisories bans sources   (primary — blocking)
#   2. cargo-audit                                (secondary — blocking,
#                                                 lockfile-level cross-check)
#   3. cargo-deny check licenses                  (informational — non-blocking
#                                                 until the license-hygiene
#                                                 follow-up lands)
#
# Both blocking passes must succeed for the script to exit 0.  If
# either tool is not installed, the script points at
# `cargo install cargo-{audit,deny}` and fails hard rather than
# silently skipping.
#
# Usage
#   scripts/supply-chain.sh                 # default: full run
#   scripts/supply-chain.sh --stale         # skip advisory-db fetch
#   scripts/supply-chain.sh --with-licenses # promote licenses to blocking
#   scripts/supply-chain.sh --tool audit    # cargo-audit only
#   scripts/supply-chain.sh --tool deny     # cargo-deny only
#
# CI should invoke this on every PR that touches Cargo.lock and once a
# week on `main` regardless.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$REPO_ROOT"

STALE=""
WITH_LICENSES=0
TOOL="both"

usage() {
    cat <<'USAGE' >&2
usage: scripts/supply-chain.sh [--stale] [--with-licenses] [--tool audit|deny|both]

Flags
  --stale           pass --stale / offline to the advisory-db fetch
  --with-licenses   promote `cargo deny check licenses` to blocking
  --tool <name>     restrict to a single tool (default: both)
  -h, --help        this message
USAGE
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --stale)          STALE="--stale"; shift ;;
        --with-licenses)  WITH_LICENSES=1; shift ;;
        --tool)           TOOL="${2:?--tool requires a name}"; shift 2 ;;
        -h|--help)        usage; exit 0 ;;
        *)                echo "unknown flag: $1" >&2; usage; exit 2 ;;
    esac
done

log() { printf '\n=== %s ===\n' "$*"; }

require() {
    local bin="$1" install="$2"
    if ! command -v "$bin" >/dev/null 2>&1; then
        cat <<EOF >&2
error: '$bin' not on PATH.  Install with:
    $install
EOF
        exit 3
    fi
}

run_audit() {
    log "cargo audit (.cargo/audit.toml policy)"
    require cargo-audit "cargo install cargo-audit --locked"
    # --deny=warnings escalates unmaintained / unsound / notice to
    # errors unless ignored in .cargo/audit.toml.
    cargo audit $STALE
}

run_deny_blocking() {
    log "cargo deny check advisories bans sources (deny.toml policy)"
    require cargo-deny "cargo install cargo-deny --locked"
    cargo deny check advisories bans sources
}

run_deny_licenses() {
    log "cargo deny check licenses (informational — see deny.toml [licenses])"
    require cargo-deny "cargo install cargo-deny --locked"
    if (( WITH_LICENSES )); then
        cargo deny check licenses
    else
        # Never let this pass fail the script — we know the workspace
        # has license-hygiene TODOs on internal crates.  Surface the
        # output so the follow-up is visible.
        cargo deny check licenses || {
            echo "note: licenses check reported findings — non-blocking (see docs/wasmtime-supply-chain.md § license hygiene)" >&2
        }
    fi
}

case "$TOOL" in
    audit) run_audit ;;
    deny)  run_deny_blocking; run_deny_licenses ;;
    both)  run_deny_blocking; run_audit; run_deny_licenses ;;
    *)     echo "unknown --tool value: $TOOL" >&2; usage; exit 2 ;;
esac

log "supply-chain gate PASSED"
