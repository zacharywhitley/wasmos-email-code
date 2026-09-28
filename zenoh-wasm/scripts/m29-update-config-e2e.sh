#!/usr/bin/env bash
#
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# Milestone 29-wrapper-update-config e2e reproducer.
#
# Verifies the wrapper's `Session.updateConfig(...)` method end-to-end
# by running `examples/m29-update-config-probe.mjs` against a live
# zenohd. See the probe's header for exactly what it asserts; the
# short version:
#
#   * `SessionConfigUpdate.observability.dropsBySubscriberCap` is
#     typed on the wrapper surface (compile-time proof in the probe).
#   * `serializeConfigUpdate` re-keys camelCase → snake_case and
#     round-trips `{}` for empty updates.
#   * Two successive live-cap updates on a router-mode wasm session
#     both succeed — patch 0043's observability allow-list widening
#     is live in the running runtime.
#   * A non-allow-listed prefix (`connect/endpoints`) still bails at
#     upstream's `Notifier::insert_json5` and surfaces as
#     `ZenohSessionError('other', ...)` in JS.
#   * A benign publish+subscribe workload after the updates still
#     works and eviction stays at zero.
#
# Runs against zenohd (M27 shape — router listening on ws/) so the
# wasm router-mode probe can dial an `ext/` locator through the
# ws-browser link factory. Rust-side observation of `TablesData::
# push_drops_by_subscriber_cap` after the flip is out of scope here;
# that's covered by the M28 integration test
# (`cargo test -p zenoh --features "internal,unstable" --lib \
#    tests::live_config`).
#
# Exit codes:
#   0 — probe passed
#   1 — probe failed
#   2 — preflight failure
#   3 — patch state incorrect
#   4 — zenohd not ready in time

set -Eeuo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

: "${ZENOH_WS_PORT:=7461}"
: "${LOG_DIR:=$(mktemp -d -t m29-update-config-e2e-XXXXXX)}"
: "${RUST_LOG:=info,zenoh_transport=warn}"
: "${M29_PROBE_TIMEOUT_S:=60}"
: "${M29_PROBE_CAP_1:=512}"
: "${M29_PROBE_CAP_2:=1024}"

ZENOH_WS_URL="ws://127.0.0.1:${ZENOH_WS_PORT}/"
export ZENOH_WS_URL
export M29_PROBE_CAP_1
export M29_PROBE_CAP_2

PKG_DIR="crates/zenoh-wasm-npm-package"

echo "[m29-e2e] repo root:          $REPO_ROOT"
echo "[m29-e2e] package dir:        $PKG_DIR"
echo "[m29-e2e] zenoh ws url:       $ZENOH_WS_URL"
echo "[m29-e2e] probe caps:         [$M29_PROBE_CAP_1, $M29_PROBE_CAP_2]"
echo "[m29-e2e] log dir:            $LOG_DIR"

# ---- (1) preflight ----
echo "[m29-e2e] step 1: preflight"
for tool in cargo node npm; do
    command -v "$tool" >/dev/null 2>&1 || { echo "  MISSING: $tool" >&2; exit 2; }
    echo "  ok: $tool"
done
NODE_VER="$(node --version | sed 's/^v//')"
NODE_MAJOR="${NODE_VER%%.*}"
echo "  ok: node v${NODE_VER}"
if [[ "$NODE_MAJOR" -lt 22 ]]; then
    echo "  Node >= 22 required" >&2
    exit 2
fi

# ---- (2) patch canary ----
# Fingerprint: patch 0044 (M28-live-config-hook) MUST be applied
# — that's the router-side plumbing that turns an `observability/*`
# notification into a `TablesLock::update_config` call. Without it,
# the wasm wrapper's `updateConfig` still round-trips at the ABI
# level but the router-side cap doesn't move, and the probe's
# workload just happens to pass (0 evictions on a benign publish
# either way). Fail loud so a stale worktree gets a clear signal.
#
# Skippable so the harness can run against a pre-built zenohd from
# a worktree that hasn't initialized the upstream submodule.
if [[ "${M29_SKIP_PATCH_CANARY:-0}" == "1" ]]; then
    echo "  patch canary skipped (M29_SKIP_PATCH_CANARY=1)"
elif [[ -f upstream/zenoh/zenoh/src/api/config.rs ]]; then
    if ! grep -q "observability/" upstream/zenoh/zenoh/src/api/config.rs; then
        echo "  patch 0044 not applied (observability/ allow-list canary missing)" >&2
        exit 3
    fi
    echo "  ok: patch 0044 canary present"
else
    echo "  patch canary skipped (upstream/zenoh not initialized; assuming M29_ZENOHD_BIN carries the patch stack)"
fi

# ---- (3) build package ----
echo "[m29-e2e] step 3: build the npm package"
(cd "$PKG_DIR" && npm install --no-audit --no-fund >/dev/null 2>&1 && npm run build) 2>&1 | tail -3

for f in dist/index.js dist/session.js dist/config.js \
         examples/m29-update-config-probe.mjs; do
    if [[ ! -f "$PKG_DIR/$f" ]]; then
        echo "  MISSING: $PKG_DIR/$f" >&2
        exit 1
    fi
done
echo "  ok: package built + M29 artifacts present"

# ---- (4) zenohd ----
ZENOHD_BIN="${M29_ZENOHD_BIN:-upstream/zenoh/target/release/zenohd}"
if [[ ! -x "$ZENOHD_BIN" ]]; then
    echo "[m29-e2e] step 4: build zenohd (release)"
    cargo build --release --package zenohd \
        --manifest-path upstream/zenoh/Cargo.toml >&2
else
    echo "[m29-e2e] step 4: zenohd already built ($ZENOHD_BIN)"
fi
ZENOHD_LOG="$LOG_DIR/zenohd.log"
echo "[m29-e2e] step 5: start zenohd (listen ws/127.0.0.1:${ZENOH_WS_PORT})"
RUST_LOG="$RUST_LOG" "$ZENOHD_BIN" \
    --no-multicast-scouting \
    -l "ws/127.0.0.1:${ZENOH_WS_PORT}" \
    > "$ZENOHD_LOG" 2>&1 &
ZENOHD_PID=$!
echo "[m29-e2e]   zenohd pid=$ZENOHD_PID log=$ZENOHD_LOG"

cleanup() {
    local rc=$?
    if [[ -n "${ZENOHD_PID:-}" ]] && kill -0 "$ZENOHD_PID" 2>/dev/null; then
        echo "[m29-e2e] stopping zenohd pid=$ZENOHD_PID"
        kill "$ZENOHD_PID" 2>/dev/null || true
        wait "$ZENOHD_PID" 2>/dev/null || true
    fi
    echo "[m29-e2e] logs preserved: $LOG_DIR"
    exit "$rc"
}
trap cleanup EXIT INT TERM

for _ in $(seq 1 100); do
    if grep -q "Zenoh can be reached at" "$ZENOHD_LOG" 2>/dev/null; then break; fi
    sleep 0.1
done
if ! grep -q "Zenoh can be reached at" "$ZENOHD_LOG"; then
    echo "[m29-e2e] zenohd did not report readiness within 10s"
    tail -30 "$ZENOHD_LOG" || true
    exit 4
fi
echo "[m29-e2e]   zenohd ready"

# ---- probe ----
echo
echo "[m29-e2e] running M29 probe"
PROBE_LOG="$LOG_DIR/probe.log"
set +e
timeout "${M29_PROBE_TIMEOUT_S}" \
    node "$PKG_DIR/examples/m29-update-config-probe.mjs" \
    > "$PROBE_LOG" 2>&1
PROBE_RC=$?
set -e
echo "[m29-e2e]   --- probe log ---"
tail -35 "$PROBE_LOG"
if [[ $PROBE_RC -ne 0 ]] || ! grep -q "m29-update-config-probe OK:" "$PROBE_LOG"; then
    echo "FAIL: probe rc=$PROBE_RC (see $PROBE_LOG)"
    exit 1
fi
echo "[m29-e2e]   probe OK"

echo
echo "m29-update-config e2e OK"
