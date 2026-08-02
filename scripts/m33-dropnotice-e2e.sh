#!/usr/bin/env bash
#
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# Milestone 33 — DropNotice observability e2e reproducer.
#
# Two phases:
#
#   A. Rust integration tests — the `net::tests::regions::dropnotice`
#      test suite exercises the M33 per-face aggregator, the
#      callback-based emit path, the Weak handler upgrade contract,
#      and the Session-level receiver end-to-end. These do NOT need
#      a live router (they use the region-mock harness).
#
#   B. m33-remote-drop-probe.mjs — wasm session against a live
#      zenohd router; asserts the M33 wrapper surface is present and
#      that `remoteDropped` stays `0n` on the M33 MVP (the on-wire
#      DropNotice delivery is M34-scope). See the probe header for
#      the full "what is / isn't verified" story.
#
# Exit codes:
#   0 — all phases passed
#   1 — a phase failed
#   2 — preflight failure
#   3 — patch state incorrect
#   4 — zenohd not ready in time

set -Eeuo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

: "${ZENOH_WS_PORT:=7455}"
: "${LOG_DIR:=$(mktemp -d -t m33-dropnotice-e2e-XXXXXX)}"
: "${RUST_LOG:=info,zenoh_transport=warn}"

# Phase toggles.
: "${M33_RUN_RUST:=1}"
: "${M33_RUN_PROBE:=1}"

ZENOH_WS_URL="ws://127.0.0.1:${ZENOH_WS_PORT}/"
export ZENOH_WS_URL

PKG_DIR="crates/zenoh-wasm-npm-package"

echo "[m33-e2e] repo root:          $REPO_ROOT"
echo "[m33-e2e] package dir:        $PKG_DIR"
echo "[m33-e2e] zenoh ws url:       $ZENOH_WS_URL"
echo "[m33-e2e] log dir:            $LOG_DIR"
echo "[m33-e2e] phases: rust=$M33_RUN_RUST probe=$M33_RUN_PROBE"

# ---- (1) preflight ----
echo "[m33-e2e] step 1: preflight"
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
# Two-step check: (a) M33 DropNotice type present, (b) M34 OAM id
# reservation present.
if [[ "${M33_SKIP_PATCH_CANARY:-0}" == "1" ]]; then
    echo "  patch canary skipped (M33_SKIP_PATCH_CANARY=1)"
elif [[ -f upstream/zenoh/commons/zenoh-protocol/src/network/mod.rs ]]; then
    if ! grep -q "drop_notice" upstream/zenoh/commons/zenoh-protocol/src/network/mod.rs; then
        echo "  patch 0050 (M33-dropnotice) not applied (drop_notice module canary missing)" >&2
        exit 3
    fi
    echo "  ok: patch 0050 canary present"
    if ! grep -q "OAM_DROP_NOTICE" upstream/zenoh/commons/zenoh-protocol/src/network/oam.rs; then
        echo "  patch 0051 (M34-dropnotice-wire) not applied (OAM_DROP_NOTICE canary missing)" >&2
        exit 3
    fi
    echo "  ok: patch 0051 canary present"
    if ! grep -q "drop_notice_cadence_ms" upstream/zenoh/commons/zenoh-config/src/lib.rs; then
        echo "  patch 0052 (M35-dropnotice-capability) not applied (drop_notice_cadence_ms canary missing)" >&2
        exit 3
    fi
    echo "  ok: patch 0052 canary present"
    if ! grep -q "SupportsDropNotice" upstream/zenoh/commons/zenoh-protocol/src/transport/init.rs; then
        echo "  patch 0053 (M36-initsyn-supports-drop-notice) not applied (SupportsDropNotice canary missing)" >&2
        exit 3
    fi
    echo "  ok: patch 0053 canary present"
    if ! grep -q "drop_notice_gate_outcome" upstream/zenoh/zenoh/src/net/routing/dispatcher/face.rs; then
        echo "  patch 0054 (M37-gate-audit) not applied (drop_notice_gate_outcome canary missing)" >&2
        exit 3
    fi
    echo "  ok: patch 0054 canary present"
    if ! grep -q "drop_notice_wire_flush_cadence_ms" upstream/zenoh/zenoh/src/net/routing/dispatcher/face.rs; then
        echo "  patch 0055 (M37-retune-face) not applied (drop_notice_wire_flush_cadence_ms canary missing)" >&2
        exit 3
    fi
    echo "  ok: patch 0055 canary present"
    if ! grep -q "drop_notice_face_cadence_overrides" upstream/zenoh/commons/zenoh-config/src/lib.rs; then
        echo "  patch 0057 (M38-retune-override) not applied (drop_notice_face_cadence_overrides canary missing)" >&2
        exit 3
    fi
    echo "  ok: patch 0057 canary present"
    # Patch 0058 (M39-dead-code-audit) inserts four `#[allow(dead_code)]`
    # blocks on Face-side DropNotice methods, each tagged with the
    # `M39-dead-code-audit` literal in the accompanying retention
    # comment. A grep count of at least 4 in face.rs is a robust
    # apply-detected signal that is stable across future minor edits
    # to the comment text.
    if [[ "$(grep -c 'M39-dead-code-audit' upstream/zenoh/zenoh/src/net/routing/dispatcher/face.rs)" -lt 4 ]]; then
        echo "  patch 0058 (M39-dead-code-audit) not applied (fewer than 4 M39-dead-code-audit tags in face.rs)" >&2
        exit 3
    fi
    echo "  ok: patch 0058 canary present"
    if ! grep -q "m39_gate_stats_correlates_router_truth" upstream/zenoh/zenoh/src/net/tests/regions/dropnotice.rs; then
        echo "  patch 0059 (M39-gate-audit-integration) not applied (m39_gate_stats_correlates_router_truth canary missing)" >&2
        exit 3
    fi
    echo "  ok: patch 0059 canary present"
    if ! grep -q "OFF_PER_FACE_OVERRIDE_ZERO" upstream/zenoh/zenoh/src/net/routing/dispatcher/face.rs; then
        echo "  patch 0060 (M39-gate-outcome-widen) not applied (OFF_PER_FACE_OVERRIDE_ZERO canary missing)" >&2
        exit 3
    fi
    echo "  ok: patch 0060 canary present"
    # Patch 0061 (M40-cadence-stats-surface) widens
    # Session::drop_notice_gate_stats() from a 2-tuple to a 3-tuple
    # (adds cadence_ms). The canary greps the accessor's new
    # signature comment in session.rs where the M40 doc block
    # references the M37 wire-flush-cadence atomic — that reference
    # is unique to patch 0061 and stable across future minor edits
    # to the doc text.
    if ! grep -q "drop_notice_wire_flush_cadence_ms" upstream/zenoh/zenoh/src/api/session.rs; then
        echo "  patch 0061 (M40-cadence-stats-surface) not applied (drop_notice_wire_flush_cadence_ms reference missing from session.rs)" >&2
        exit 3
    fi
    echo "  ok: patch 0061 canary present"
    # Patch 0062 (M42-face-cadence-history) adds a per-face history
    # ring surfaced through `Session::drop_notice_cadence_history()`.
    # The canary greps the accessor method name in session.rs; the
    # `drop_notice_cadence_history` identifier is unique to patch
    # 0062 and stable across future minor edits to the doc text.
    if ! grep -q "drop_notice_cadence_history" upstream/zenoh/zenoh/src/api/session.rs; then
        echo "  patch 0062 (M42-face-cadence-history) not applied (drop_notice_cadence_history accessor missing from session.rs)" >&2
        exit 3
    fi
    echo "  ok: patch 0062 canary present"
else
    echo "  patch canary skipped (upstream/zenoh not initialized; assuming M33_ZENOHD_BIN carries the patch stack)"
fi

# ---- (3) build package ----
echo "[m33-e2e] step 3: build the npm package"
(cd "$PKG_DIR" && npm install --no-audit --no-fund >/dev/null 2>&1 && npm run build) 2>&1 | tail -3

for f in dist/index.js dist/session.js examples/m33-remote-drop-probe.mjs; do
    if [[ ! -f "$PKG_DIR/$f" ]]; then
        echo "  MISSING: $PKG_DIR/$f" >&2
        exit 1
    fi
done
echo "  ok: package built + M33 artifacts present"

# ---- Phase A: Rust integration tests ----
if [[ "$M33_RUN_RUST" == "1" ]]; then
    echo
    echo "[m33-e2e] phase A: Rust dropnotice integration tests"
    A_LOG="$LOG_DIR/rust-tests.log"
    set +e
    cargo test --manifest-path upstream/zenoh/zenoh/Cargo.toml \
        --lib --features "test unstable" \
        -- --test-threads=1 net::tests::regions::dropnotice \
        > "$A_LOG" 2>&1
    A_RC=$?
    set -e
    echo "[m33-e2e]   --- rust-tests tail ---"
    tail -20 "$A_LOG"
    # Patch 0050 (M33) contributes 5 tests; patch 0051 (M34 wire
    # delivery) contributes 4 more; patch 0052 (M35-dropnotice-capability)
    # contributes 5 more (resolver-table sanity, harness-default,
    # custom-cadence, disable-cadence end-to-end, live-update via
    # TablesLock::update_config). Patch 0053 (M36-initsyn-supports-drop-
    # notice) contributes 3 more (capable-peer positive path, non-
    # capable-peer suppresses spawn, capable + cadence=0 still no
    # spawn — AND composition sanity). Patch 0054 (M37-gate-audit)
    # contributes 3 more (ON_CAPABLE, OFF_NON_CAPABLE, OFF_CADENCE_ZERO
    # arms of the tri-state gate-outcome counter on FaceState). Patch
    # 0055 (M37-retune-face) contributes 4 more (live retune 250→500
    # keeps task alive, live disable Some→0 makes task exit, live
    # enable 0→Some spawns fresh task, live enable respects the M36
    # peer gate). Patch 0057 (M38-retune-override) contributes 4 more
    # (override applied at face creation, live override retunes existing
    # task, live override removed falls back to default, override
    # respects the M36 peer gate). Patch 0059 (M39-gate-audit-
    # integration) contributes 3 more (correlate router-side truth
    # against wasm-side Session::drop_notice_gate_stats snapshot,
    # sort-by-face-id contract, closed-session empty-Vec fallback).
    # Patch 0060 (M39-gate-outcome-widen) contributes 2 more
    # (per-face override zero reports the new OFF_PER_FACE_OVERRIDE_ZERO=3
    # arm of the widened four-way encoding; non-capable peer still wins
    # over per-face override zero — the M39 precedence rule sanity).
    # Patch 0061 (M40-cadence-stats-surface) contributes 2 more
    # (the widened `Session::drop_notice_gate_stats()` accessor surfaces
    # cadence_ms=250 on a capable face with default cadence; cadence_ms=0
    # on both off variants — non-capable and cadence-zero-config).
    # Patch 0062 (M42-face-cadence-history) contributes 2 more
    # (bounded per-face ring captures the initial spawn cadence for
    # ON_CAPABLE faces; a live `update_config` retune appends a
    # second history entry with the new cadence). Total: 37.
    if [[ $A_RC -ne 0 ]] || ! grep -qE "test result: ok\. 37 passed" "$A_LOG"; then
        echo "FAIL: phase A rc=$A_RC (expected 37 passing tests; see $A_LOG)"
        exit 1
    fi
    echo "[m33-e2e]   phase A OK (37/37 dropnotice tests passed — 5 M33 + 4 M34 + 5 M35 + 3 M36 + 3+4 M37 + 4 M38 + 3+2 M39 + 2 M40 + 2 M42)"
fi

# ---- (4) zenohd (probe phase only) ----
if [[ "$M33_RUN_PROBE" == "1" ]]; then
    ZENOHD_BIN="${M33_ZENOHD_BIN:-upstream/zenoh/target/release/zenohd}"
    if [[ ! -x "$ZENOHD_BIN" ]]; then
        echo "[m33-e2e] step 4: build zenohd (release)"
        cargo build --release --package zenohd \
            --manifest-path upstream/zenoh/Cargo.toml >&2
    else
        echo "[m33-e2e] step 4: zenohd already built ($ZENOHD_BIN)"
    fi
    ZENOHD_LOG="$LOG_DIR/zenohd.log"
    echo "[m33-e2e] step 5: start zenohd (listen ws/127.0.0.1:${ZENOH_WS_PORT})"
    RUST_LOG="$RUST_LOG" "$ZENOHD_BIN" \
        --no-multicast-scouting \
        -l "ws/127.0.0.1:${ZENOH_WS_PORT}" \
        > "$ZENOHD_LOG" 2>&1 &
    ZENOHD_PID=$!
    echo "[m33-e2e]   zenohd pid=$ZENOHD_PID log=$ZENOHD_LOG"

    cleanup() {
        local rc=$?
        if [[ -n "${ZENOHD_PID:-}" ]] && kill -0 "$ZENOHD_PID" 2>/dev/null; then
            echo "[m33-e2e] stopping zenohd pid=$ZENOHD_PID"
            kill "$ZENOHD_PID" 2>/dev/null || true
            wait "$ZENOHD_PID" 2>/dev/null || true
        fi
        echo "[m33-e2e] logs preserved: $LOG_DIR"
        exit "$rc"
    }
    trap cleanup EXIT INT TERM

    for _ in $(seq 1 100); do
        if grep -q "Zenoh can be reached at" "$ZENOHD_LOG" 2>/dev/null; then break; fi
        sleep 0.1
    done
    if ! grep -q "Zenoh can be reached at" "$ZENOHD_LOG"; then
        echo "[m33-e2e] zenohd did not report readiness within 10s"
        tail -30 "$ZENOHD_LOG" || true
        exit 4
    fi
    echo "[m33-e2e]   zenohd ready"

    # ---- Phase B: probe ----
    echo
    echo "[m33-e2e] phase B: m33-remote-drop-probe against live zenohd"
    B_LOG="$LOG_DIR/probe.log"
    set +e
    node "$PKG_DIR/examples/m33-remote-drop-probe.mjs" > "$B_LOG" 2>&1
    B_RC=$?
    set -e
    echo "[m33-e2e]   --- probe log ---"
    tail -25 "$B_LOG"
    if [[ $B_RC -ne 0 ]] || ! grep -q "m33-remote-drop-probe OK:" "$B_LOG"; then
        echo "FAIL: phase B rc=$B_RC (see $B_LOG)"
        exit 1
    fi
    echo "[m33-e2e]   phase B OK"
fi

echo
echo "m33-dropnotice e2e OK"
