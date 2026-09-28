#!/usr/bin/env bash
#
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# Milestone 26-wasm-router — Chord topology + wasm `WhatAmI::Router`
# end-to-end reproducer.
#
# Runs the M19 mesh orchestrator with MESH_SIZE=5, MESH_TOPOLOGY=chord,
# and MESH_ZENOH_MODE=router. The Chord topology gives each browser
# only its O(log N) Chord successors + reciprocal edges — a sparse
# graph where multi-hop forwarding is REQUIRED to reach non-adjacent
# peers.
#
# ## Why router mode is expected to unblock this
#
# M25's `docs/milestone-25-chord-multihop.md` documented the failure
# signature the peer HAT hit here: every peer's `distinct` set was
# EXACTLY its two direct Chord neighbours, i.e. `distinct=2/4` per
# peer at N=5. Patch 0036 traced this to two architectural gates in
# `upstream/zenoh/zenoh/src/net/routing/hat/peer/pubsub.rs`:
#   - `compute_data_route`: `self.region() != *src_region` skips
#     intra-region forwarding.
#   - `propagate_subscriber`: early-returns on `other_info=None`, so
#     DeclareSubscriber from a neighbour never re-floods to other
#     neighbours.
#
# Peer HAT is single-hop by construction; upstream zenoh#2224 tracks
# the same gap on the native side.
#
# Patch 0038 (M26) added wasm `start_router` in the runtime
# orchestrator, enabling `WhatAmI::Router` on wasm. Router HAT
# (`hat/router/`) uses linkstate `Network` trees for path selection
# and handles multi-hop forwarding by design. The expected outcome:
# `distinct=4/4` per peer at N=5 chord (up from peer HAT's 2/4).
#
# ## Success criterion
#
# `distinct=4/4` per peer, i.e. every browser observes samples from
# every OTHER browser regardless of Chord-direct adjacency.
#
# Environment variables (optional):
#   * CHROME_BINARY   — path to Chrome (default macOS Google Chrome).
#   * MESH_SIZE       — override 5 (must be >=5 for Chord to kick in;
#                       at N<5 the topology helper falls back to
#                       full-mesh via `minN=5` in topology.mjs).
#   * M19_TIMEOUT_MS  — overall orchestrator timeout (default 240000).
#   * M19_COUNT       — samples-per-peer (default 5).
#
# ## Regression comparisons
#
# * `scripts/m19-webrtc-mesh-e2e.sh` (N=3 full-mesh, peer mode default)
#   — remains 6/6 (M25 baseline).
# * `scripts/m23-mesh-n5-e2e.sh` (N=5 full-mesh, peer mode default) —
#   remains 20/20 (M25 baseline).
# * `scripts/m23-mesh-chord-e2e.sh` (N=5 chord, peer mode) — remains
#   `distinct=2/4` (M25 baseline; unchanged by patch 0038 because it
#   defaults to `MESH_ZENOH_MODE=peer`).
# * This script (N=5 chord, router mode) — target `distinct=4/4`.

set -Eeuo pipefail

export MESH_SIZE="${MESH_SIZE:-5}"
export MESH_MULTI_LINK=1
export MESH_TOPOLOGY=chord
export MESH_ZENOH_MODE=router
# M28 — router HAT's `TreesComputationWorker` runs on a 100ms delay +
# one-tick queue, and under Chord's sparse graph the linkstate trees
# take noticeably longer to converge than peer HAT's single-hop
# declaration propagation. The M19 default 2000ms settle window
# consistently races the publish loop against tree convergence,
# producing intermittent 1-3/4 results per peer. 10000ms is the
# smallest value that gives clean 4/4 across 3+ consecutive N=5
# runs on this hardware; consumers can override the env var to
# tune for their infra.
export M19_SETTLE_MS="${M19_SETTLE_MS:-10000}"

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
exec bash "$REPO_ROOT/scripts/m19-webrtc-mesh-e2e.sh" "$@"
