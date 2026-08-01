#!/usr/bin/env bash
#
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# Milestone 29-chord-scaling — N=10 Chord + router HAT reproducer.
#
# Thin wrapper around scripts/m26-chord-router-e2e.sh that pins
# MESH_SIZE=10 and inherits the M26 default 10000ms settle window.
# See docs/milestone-29-chord-scaling.md for the settle-vs-N model
# observed in this milestone.
#
# ## Success criterion
#
# `distinct=9/9` per peer. At N=10 Chord's fingertip set is
# ceil(log2(10))=4 outgoing per peer + reciprocal edges (~4–6 DCs per
# peer vs. full-mesh's 9), still sparse enough that multi-hop through
# router HAT's linkstate Network trees is required.
#
# ## Settle window
#
# Empirical M29 measurements (3+ consecutive N=10 runs at 10000ms
# settle, all `distinct=9/9`) show the M28 default holds at N=10
# without adjustment. Boundary probes show N=10 also passes at 3s
# settle and starts breaking at 2s (see the milestone doc for the
# full boundary table). The 10s default keeps consistent headroom
# across all N in [5, 10].
#
# ## Environment variables (optional)
#
#   * MESH_SIZE       — override 10 (this script's whole reason for
#                       existing; overriding defeats its purpose).
#   * M19_SETTLE_MS   — override the M26 script's 10000ms default.
#   * M19_TIMEOUT_MS  — overall orchestrator timeout (default 360000
#                       because 10 browsers take longer to spawn +
#                       converge than 5/7).
#   * M19_COUNT       — samples-per-peer (default 5).
#
# See scripts/m26-chord-router-e2e.sh for the underlying reproducer.

set -Eeuo pipefail

export MESH_SIZE="${MESH_SIZE:-10}"
export M19_TIMEOUT_MS="${M19_TIMEOUT_MS:-360000}"

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
exec bash "$REPO_ROOT/scripts/m26-chord-router-e2e.sh" "$@"
