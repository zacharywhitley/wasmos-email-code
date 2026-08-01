#!/usr/bin/env bash
#
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# Milestone 29-chord-scaling — N=7 Chord + router HAT reproducer.
#
# Thin wrapper around scripts/m26-chord-router-e2e.sh that pins
# MESH_SIZE=7 and preserves the M28-established 10000ms settle
# window (see M28's `M19_SETTLE_MS` inheritance from the m26 script).
# See docs/milestone-29-chord-scaling.md for the settle-vs-N model
# observed in this milestone.
#
# ## Success criterion
#
# `distinct=6/6` per peer (every browser observes samples from every
# OTHER browser). Chord's fingertip set at N=7 is ceil(log2(7))=3
# outgoing per peer + reciprocal edges, so the graph is still sparse
# and non-adjacent peers rely on router HAT's linkstate Network trees
# for multi-hop delivery.
#
# ## Settle window
#
# M28 established `M19_SETTLE_MS=10000` (in `scripts/m26-chord-router-
# e2e.sh`) as safe headroom for router HAT tree convergence under
# Chord at N=5. Empirical M29 measurements show the same 10s window
# also holds at N=7 with no adjustment (see the milestone doc for the
# full table). This script therefore inherits the M26 default without
# overriding; consumers can set `M19_SETTLE_MS=<ms>` to explore the
# boundary.
#
# ## Environment variables (optional)
#
#   * MESH_SIZE       — override 7 (this script's whole reason for
#                       existing; overriding defeats its purpose).
#   * M19_SETTLE_MS   — override the M26 script's 10000ms default.
#   * M19_TIMEOUT_MS  — overall orchestrator timeout (default 300000
#                       because 7 browsers take longer to spawn +
#                       converge than 5).
#   * M19_COUNT       — samples-per-peer (default 5).
#
# See scripts/m26-chord-router-e2e.sh for the underlying reproducer.

set -Eeuo pipefail

export MESH_SIZE="${MESH_SIZE:-7}"
export M19_TIMEOUT_MS="${M19_TIMEOUT_MS:-300000}"

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
exec bash "$REPO_ROOT/scripts/m26-chord-router-e2e.sh" "$@"
