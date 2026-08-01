#!/usr/bin/env bash
#
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# Milestone 30-chord-large — N=15 Chord + router HAT reproducer.
#
# Thin wrapper around scripts/m26-chord-router-e2e.sh that pins
# MESH_SIZE=15 and inherits the M26/M28 10000ms settle window. This
# is the first step past the M29-verified [5, 10] range towards the
# browser-side ceiling.
#
# ## Success criterion
#
# `distinct=14/14` per peer. At N=15 Chord's fingertip set is
# ceil(log2(15))=4 outgoing per peer + reciprocal edges (~4-8 DCs per
# peer vs. full-mesh's 14), still sparse enough that router HAT's
# linkstate Network trees are required for multi-hop delivery to
# non-adjacent peers.
#
# ## Settle window
#
# M29's boundary probes at N=10 held to <=3s convergence; the M28
# default of 10s remains generous headroom. We inherit it. If the
# router HAT tree-recompute cost dominates at N=15 (case (4) in the
# M30 predictions), symptoms will be per-peer `distinct<14` on the
# first pass; the fix is to bump M19_SETTLE_MS or set the upstream
# `TREES_COMPUTATION_DELAY_MS` via zenoh config.
#
# ## Timeout budget
#
# The default 420000ms (7 min) accounts for:
#   - Chromium spawn stagger: 15 * 500ms = 7.5s (M30 lowered stagger
#     from 500ms to 200ms — see orchestrator.mjs — cutting this to
#     ~3s).
#   - CDP attach + navigate: ~5s wall clock for N=15 in parallel.
#   - Zenoh mesh formation: ~10s.
#   - M19_SETTLE_MS: 10s pre-publish settle.
#   - Publish-loop + sample propagation: ~10s.
#   - Slack for slow first-run cold cache.
#
# ## Environment variables (optional)
#
#   * MESH_SIZE       — override 15 (this script's whole reason for
#                       existing; overriding defeats its purpose).
#   * M19_SETTLE_MS   — override the M26 script's 10000ms default.
#   * M19_TIMEOUT_MS  — overall orchestrator timeout (default 420000).
#   * M19_COUNT       — samples-per-peer (default 5).
#   * M19_CDP_PORT_BASE — override CDP port base (default 9340).
#                       Range needed: BASE..BASE+14 (15 ports).
#
# See scripts/m26-chord-router-e2e.sh for the underlying reproducer.

set -Eeuo pipefail

export MESH_SIZE="${MESH_SIZE:-15}"
export M19_TIMEOUT_MS="${M19_TIMEOUT_MS:-420000}"

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
exec bash "$REPO_ROOT/scripts/m26-chord-router-e2e.sh" "$@"
