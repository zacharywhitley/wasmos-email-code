#!/usr/bin/env bash
#
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# Milestone 30-chord-large — N=20 Chord + router HAT reproducer.
#
# Thin wrapper around scripts/m26-chord-router-e2e.sh that pins
# MESH_SIZE=20 and inherits the M26/M28 10000ms settle window. This
# probes the browser-side ceiling; see docs/milestone-30-chord-
# large.md for the observed outcomes.
#
# ## Success criterion
#
# `distinct=19/19` per peer. At N=20 Chord's fingertip set is
# ceil(log2(20))=5 outgoing per peer + reciprocal edges (~5-10 DCs
# per peer vs. full-mesh's 19), sparse enough that router HAT's
# linkstate trees do most of the multi-hop lifting.
#
# ## Settle window
#
# We inherit the M28/M29 default of 10000ms; case (4) of the M30
# predictions (tree-recompute cost dominating) is the most likely
# thing to force this higher at N=20. If per-peer `distinct<19`
# on the first run, the diagnostic is:
#   - If dt values cluster near the settle window, bump M19_SETTLE_MS.
#   - If dt values cluster low but distinct plateaus below N-1, the
#     router HAT tree recompute is starving; the fix is to reduce
#     TREES_COMPUTATION_DELAY_MS via a zenoh config override in the
#     driver.
#
# ## Timeout budget
#
# 540000ms (9 min). N=20 wall clock breakdown:
#   - Chromium spawn stagger (M30 orchestrator: 200ms/peer): ~4s.
#   - CDP attach + navigate (parallel): ~6s.
#   - Mesh formation + tree convergence: ~15s.
#   - M19_SETTLE_MS: 10s.
#   - Publish loop + propagation: ~15s.
#   - Slack.
#
# ## Environment variables (optional)
#
#   * MESH_SIZE       — override 20.
#   * M19_SETTLE_MS   — override the M26 script's 10000ms default.
#   * M19_TIMEOUT_MS  — overall orchestrator timeout (default 540000).
#   * M19_COUNT       — samples-per-peer (default 5).
#   * M19_CDP_PORT_BASE — override CDP port base (default 9340).
#                       Range needed: BASE..BASE+19 (20 ports).
#
# See scripts/m26-chord-router-e2e.sh for the underlying reproducer.

set -Eeuo pipefail

export MESH_SIZE="${MESH_SIZE:-20}"
export M19_TIMEOUT_MS="${M19_TIMEOUT_MS:-540000}"

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
exec bash "$REPO_ROOT/scripts/m26-chord-router-e2e.sh" "$@"
