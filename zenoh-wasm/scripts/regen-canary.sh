#!/usr/bin/env bash
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# regen-canary.sh — fail loud if `patches/*.patch` or `wit/session.wit`
# changed without a matching `runtime/wasm/session.core3.wasm` bump.
#
# Motivation. M23-epoch-reset (commit daa867d) shipped patches + WIT
# changes but the transpiled `runtime/wasm/session.js` did not include
# the new `resetPutStatsAtEpoch` method. The runtime was silently stale
# for multiple commits until M24-rate-reset's baseline verification
# caught it. See `docs/milestone-24-rate-reset.md` and
# `docs/milestone-25-regen-canary.md` for the retro.
#
# Contract. A single fingerprint over the "trigger set":
#
#   * every applied patch (`patches/*.patch`; `*.designed` variants
#     are NOT applied to the submodule and so do not shape the built
#     wasm — they are excluded).
#   * `wit/session.wit` — the WIT surface that shapes the transpiled
#     `session.js` / `session.d.ts` bindings.
#
# Sibling WIT files (`wit/link-*.wit`, `wit/clock.wit`,
# `wit/random.wit`, `wit/zenoh-runtime.wit`) are intentionally OUT of
# scope for this canary: they are consumed by host-impl / host wasmtime
# harnesses, not by the transpiled runtime the npm package ships. If a
# future milestone starts shipping a runtime that binds another WIT
# file into `runtime/wasm/`, extend `TRIGGER_SET_WIT` below AND the
# matching snippet in `crates/zenoh-wasm-npm-package/scripts/regen-runtime.sh`.
#
# Compared against a stored fingerprint at
# `crates/zenoh-wasm-npm-package/runtime/wasm/.baseline-hash`, which
# `regen-runtime.sh` writes at the end of a successful regen.
#
# M26-canary-cache. `--clean`: on a STALE result, additionally wipe
# the session-component wasm output + `target/npm-package/js-out` so
# a subsequent regen-runtime.sh cannot reuse the pre-patch artifacts
# through cargo's incremental cache (the failure mode M26 fixes; see
# docs/milestone-26-canary-cache.md). Still exits 1 STALE afterward
# — the wipe is a convenience for the operator who runs the canary
# locally as a diagnostic; it does NOT auto-regen (that requires the
# toolchain, which the fast CI job does not install).
#
# Exit codes:
#   0 — baseline is current.
#   1 — baseline is STALE (or the hash file is missing). CI should fail.
#   2 — preflight failure (missing tool, unexpected repo layout).

set -Eeuo pipefail

CLEAN_ON_STALE=0
for arg in "$@"; do
    case "$arg" in
        --clean)
            CLEAN_ON_STALE=1
            ;;
        -h|--help)
            cat <<USAGE
usage: regen-canary.sh [--clean]

  --clean  On a STALE result, additionally wipe the session-component
           wasm output + target/npm-package/js-out so the next
           regen-runtime.sh cannot pick up a stale cargo artifact.
           Still exits 1 on STALE.
USAGE
            exit 0
            ;;
        *)
            echo "[regen-canary] unknown argument: $arg" >&2
            echo "[regen-canary] see: $0 --help" >&2
            exit 2
            ;;
    esac
done

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

HASH_FILE="crates/zenoh-wasm-npm-package/runtime/wasm/.baseline-hash"
TRIGGER_SET_WIT=(wit/session.wit)
SESSION_RELEASE_DIR="crates/zenoh-wasm-session-component/target/wasm32-wasip1/release"
NPM_JS_OUT="target/npm-package/js-out"

# Portable sha256. `sha256sum` is standard on Linux (CI runners); macOS
# ships `shasum` in the base install and `sha256sum` only when coreutils
# is installed via Homebrew. Pick whichever is on PATH; both emit the
# same "<hash>  <path>" shape.
if command -v sha256sum >/dev/null 2>&1; then
    HASHER=(sha256sum)
elif command -v shasum >/dev/null 2>&1; then
    HASHER=(shasum -a 256)
else
    echo "[regen-canary] MISSING: neither sha256sum nor shasum on PATH" >&2
    exit 2
fi

# Preflight — the trigger set must be present. A missing file here is
# a repo-layout bug, not a stale baseline.
shopt -s nullglob
PATCH_FILES=(patches/*.patch)
shopt -u nullglob
if [[ ${#PATCH_FILES[@]} -eq 0 ]]; then
    echo "[regen-canary] preflight: no patches/*.patch files found" >&2
    exit 2
fi
for f in "${TRIGGER_SET_WIT[@]}"; do
    if [[ ! -f "$f" ]]; then
        echo "[regen-canary] preflight: missing $f" >&2
        exit 2
    fi
done

# Hash-of-hashes. Each file contributes `<sha256>  <path>` (so a
# rename with byte-identical content is still detected) and the outer
# hash collapses the manifest to a single 64-char fingerprint. Sort by
# path so the result is order-independent across shells / filesystems.
compute_hash() {
    {
        for p in "${PATCH_FILES[@]}"; do
            "${HASHER[@]}" "$p"
        done
        for w in "${TRIGGER_SET_WIT[@]}"; do
            "${HASHER[@]}" "$w"
        done
    } | LC_ALL=C sort | "${HASHER[@]}" | awk '{print $1}'
}

CURRENT_HASH="$(compute_hash)"

# M26-canary-cache — on STALE, if --clean was passed, wipe the
# session-component wasm output + composed js-out so the next
# regen-runtime.sh cannot silently reuse a pre-drift cargo artifact.
# Scoped to the session component: ws-browser has no upstream/zenoh
# deps and so is not affected by the incremental-cache failure mode
# this guards against.
wipe_stale_artifacts() {
    local wiped=0
    if compgen -G "$SESSION_RELEASE_DIR/*.wasm" >/dev/null; then
        rm -f "$SESSION_RELEASE_DIR"/*.wasm
        echo "[regen-canary] wiped: $SESSION_RELEASE_DIR/*.wasm" >&2
        wiped=1
    fi
    if [[ -d "$NPM_JS_OUT" ]]; then
        rm -rf "$NPM_JS_OUT"
        echo "[regen-canary] wiped: $NPM_JS_OUT" >&2
        wiped=1
    fi
    if [[ "$wiped" -eq 0 ]]; then
        echo "[regen-canary] --clean: no stale wasm/js-out artifacts to wipe" >&2
    fi
}

if [[ ! -f "$HASH_FILE" ]]; then
    echo "STALE: runtime/wasm baseline hash file missing at $HASH_FILE" >&2
    echo "       bootstrap with: crates/zenoh-wasm-npm-package/scripts/regen-runtime.sh" >&2
    echo "       (current fingerprint: $CURRENT_HASH)" >&2
    if [[ "$CLEAN_ON_STALE" -eq 1 ]]; then
        wipe_stale_artifacts
    fi
    exit 1
fi

STORED_HASH="$(awk 'NF{print $1; exit}' "$HASH_FILE")"

if [[ "$CURRENT_HASH" == "$STORED_HASH" ]]; then
    echo "OK: runtime/wasm baseline is current (sha256=$CURRENT_HASH)"
    exit 0
fi

cat >&2 <<EOF
STALE: runtime/wasm/ needs regeneration via crates/zenoh-wasm-npm-package/scripts/regen-runtime.sh
  trigger set: ${#PATCH_FILES[@]} patch(es) + ${#TRIGGER_SET_WIT[@]} WIT file(s)
  expected:    $STORED_HASH
  current:     $CURRENT_HASH
The transpiled runtime (runtime/wasm/session.js + session.core*.wasm)
is out of sync with the patch chain and/or wit/session.wit. Re-run
regen-runtime.sh on a machine with the wasm toolchain installed, then
commit runtime/wasm/ (including the refreshed .baseline-hash).
EOF
if [[ "$CLEAN_ON_STALE" -eq 1 ]]; then
    wipe_stale_artifacts
fi
exit 1
