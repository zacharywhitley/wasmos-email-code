#!/usr/bin/env bash
# Build wasm-cm's `wasmcm_runtime_guest.wasm` at the SHA pinned in
# `web/scripts/vendored-binaries.json` and deploy it to
# `web/public/runtime/`. Reproducible on any machine.
#
# The problem this solves: `~/git/wasm-cm` peer HEAD moves faster
# than cognition's runtime-guest pin. When they diverge, running
# `compose-*.sh` picks up the drifted HEAD build, which is
# incompatible with cognition's wit-js-bindgen loader shape → adopt
# benches trap in `wasmcm_call_export_v2`. See
# `docs/upstream/ort-xnnpack-wasi-build-blocker.md` for the trace.
#
# The compose script's built-in drift check would catch this, but
# only if you know to invoke it BEFORE bench; if you set
# `RUNTIME_GUEST_ACCEPT_DRIFT=1` (as many adopt lanes did during
# late-M17 bring-up) the check is bypassed and the trap surfaces
# only at bench time. This script provides the sanctioned "rebuild
# from pin" path so bench artifacts are always ABI-compatible.
#
# Approach: git-worktree at the pinned commit alongside peer's HEAD
# tree (so `../wit-bindgen-rt-0.44-jspi/` sibling dep resolves),
# cargo build --release + wasm-opt post-process, verify the byte-
# exact SHA matches the manifest, copy into
# `web/public/runtime/wasmcm_runtime_guest.wasm`.
#
# Usage:
#   bash scripts/build-pinned-runtime-guest.sh          # rebuild + deploy
#   bash scripts/build-pinned-runtime-guest.sh --check  # verify already-deployed matches pin
#
# Env:
#   WASM_CM_ROOT   — peer's checkout (default $HOME/git/wasm-cm).
#   WORKTREE_ROOT  — where to place the pinned worktree
#                    (default $WASM_CM_ROOT-<sha>).

set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"

CHECK_ONLY=0
for arg in "$@"; do
    case "$arg" in
        --check|-n) CHECK_ONLY=1 ;;
        *) echo "unknown arg: $arg (expected --check)" >&2; exit 2 ;;
    esac
done

MANIFEST="$ROOT/web/scripts/vendored-binaries.json"
if [ ! -f "$MANIFEST" ]; then
    echo "error: manifest missing: $MANIFEST" >&2
    exit 1
fi

# Extract pinned SHA + ref + size from the manifest via node
# (bash JSON parsing is fragile against the multiline `notes` field).
# Manifest parse — jq preferred (faster + reliably present on
# every dev workstation with brew), falls back to node when jq
# isn't available.  The prior all-node path stalled indefinitely
# on some workstations where node's --eval mode hangs; jq is
# immune to whatever background init that hit.
if command -v jq >/dev/null 2>&1; then
    ENTRY_FILTER='.entries[] | select(.path | endswith("wasmcm_runtime_guest.wasm"))'
    PIN_SHA=$(jq -r "$ENTRY_FILTER | .sha256" "$MANIFEST")
    PIN_SIZE=$(jq -r "$ENTRY_FILTER | .size" "$MANIFEST")
    PIN_REF=$(jq -r "$ENTRY_FILTER | .source.ref" "$MANIFEST")
    PIN_BUILD_CMD=$(jq -r "$ENTRY_FILTER | .source.build_cmd" "$MANIFEST")
    if [ -z "$PIN_SHA" ] || [ "$PIN_SHA" = "null" ]; then
        echo "error: no wasmcm_runtime_guest.wasm entry in $MANIFEST" >&2
        exit 1
    fi
elif command -v node >/dev/null 2>&1; then
    PIN_JSON=$(node -e "
const m = JSON.parse(require('fs').readFileSync('$MANIFEST', 'utf8'));
const entry = m.entries.find(f => f.path && f.path.endsWith('wasmcm_runtime_guest.wasm'));
if (!entry) { console.error('no wasmcm_runtime_guest.wasm entry in manifest'); process.exit(1); }
console.log(JSON.stringify({
    sha256: entry.sha256,
    size: entry.size,
    ref: entry.source && entry.source.ref,
    build_cmd: entry.source && entry.source.build_cmd,
}));
")
    PIN_SHA=$(echo "$PIN_JSON" | node -e "console.log(JSON.parse(require('fs').readFileSync(0,'utf8')).sha256)")
    PIN_SIZE=$(echo "$PIN_JSON" | node -e "console.log(JSON.parse(require('fs').readFileSync(0,'utf8')).size)")
    PIN_REF=$(echo "$PIN_JSON" | node -e "console.log(JSON.parse(require('fs').readFileSync(0,'utf8')).ref)")
    PIN_BUILD_CMD=$(echo "$PIN_JSON" | node -e "console.log(JSON.parse(require('fs').readFileSync(0,'utf8')).build_cmd)")
else
    echo "error: neither jq nor node available to parse $MANIFEST" >&2
    exit 1
fi

DEPLOYED="$ROOT/web/public/runtime/wasmcm_runtime_guest.wasm"

verify_sha() {
    local path="$1"
    if [ ! -f "$path" ]; then
        echo "no-file"
        return
    fi
    if command -v shasum >/dev/null 2>&1; then
        shasum -a 256 "$path" | awk '{print $1}'
    elif command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$path" | awk '{print $1}'
    else
        echo "error: neither shasum nor sha256sum available" >&2
        exit 1
    fi
}

if [ "$CHECK_ONLY" = "1" ]; then
    ACTUAL=$(verify_sha "$DEPLOYED")
    if [ "$ACTUAL" = "$PIN_SHA" ]; then
        echo "OK   $DEPLOYED matches pin sha256=$PIN_SHA"
        exit 0
    fi
    echo "FAIL $DEPLOYED sha256=$ACTUAL != pin=$PIN_SHA" >&2
    echo "     run without --check to rebuild + redeploy" >&2
    exit 1
fi

WASM_CM_ROOT="${WASM_CM_ROOT:-$HOME/git/wasm-cm}"
if [ ! -d "$WASM_CM_ROOT/.git" ] && [ ! -f "$WASM_CM_ROOT/.git" ]; then
    echo "error: wasm-cm checkout missing at $WASM_CM_ROOT" >&2
    echo "       set WASM_CM_ROOT if peer's tree is elsewhere" >&2
    exit 1
fi

# Short-circuit: if peer's HEAD is at the pinned ref, use it directly.
HEAD_SHA=$(cd "$WASM_CM_ROOT" && git rev-parse --short=7 HEAD)
if [ "$HEAD_SHA" = "$PIN_REF" ] || [ "${HEAD_SHA:0:7}" = "${PIN_REF:0:7}" ]; then
    BUILD_ROOT="$WASM_CM_ROOT"
    echo "==> wasm-cm HEAD ($HEAD_SHA) matches pin ($PIN_REF); building in place"
else
    WORKTREE_ROOT="${WORKTREE_ROOT:-${WASM_CM_ROOT}-${PIN_REF}}"
    if [ ! -d "$WORKTREE_ROOT" ]; then
        echo "==> git worktree add $WORKTREE_ROOT $PIN_REF"
        (cd "$WASM_CM_ROOT" && git worktree add "$WORKTREE_ROOT" "$PIN_REF")
    else
        echo "==> reusing worktree $WORKTREE_ROOT"
    fi
    BUILD_ROOT="$WORKTREE_ROOT"
fi

# The build_cmd in the manifest is a single string with a `&&` chain;
# run it verbatim (in a subshell) so we produce exactly what the
# manifest expects.
BUILD_CMD="$PIN_BUILD_CMD"
echo "==> cd $BUILD_ROOT && $BUILD_CMD"
(cd "$BUILD_ROOT" && eval "$BUILD_CMD")

BUILD_OUT="$BUILD_ROOT/target/wasm32-unknown-unknown/release/wasmcm_runtime_guest.wasm"
if [ ! -f "$BUILD_OUT" ]; then
    echo "error: build output missing: $BUILD_OUT" >&2
    exit 1
fi

ACTUAL=$(verify_sha "$BUILD_OUT")
if [ "$ACTUAL" != "$PIN_SHA" ]; then
    echo "error: build output sha=$ACTUAL != pin=$PIN_SHA" >&2
    echo "       expected size $PIN_SIZE bytes; got $(stat -f '%z' "$BUILD_OUT" 2>/dev/null || stat -c '%s' "$BUILD_OUT")" >&2
    echo "       upstream ref $PIN_REF may have shifted content-wise, or the build_cmd changed" >&2
    exit 1
fi
echo "==> built $BUILD_OUT sha256=$ACTUAL ($(stat -f '%z' "$BUILD_OUT" 2>/dev/null || stat -c '%s' "$BUILD_OUT") bytes) — matches pin"

cp -f "$BUILD_OUT" "$DEPLOYED"
echo "==> deployed to $DEPLOYED"
