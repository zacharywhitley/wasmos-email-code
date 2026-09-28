#!/usr/bin/env bash
#
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# Milestone 23-mesh — Chord topology end-to-end reproducer (Item B).
#
# Runs the M19 mesh orchestrator with MESH_SIZE=5 and MESH_TOPOLOGY=chord.
# Each browser connects only to its Chord successors (~log2(N) = ~3
# per peer at N=5) plus reciprocal edges, instead of the full N-1
# peers full-mesh gives. Samples reach non-adjacent peers via Zenoh
# peer-mode routing over the Chord graph.
#
# STATUS (M23): the driver-side + topology-side wiring is COMPLETE
# (the Chord graph computed from `topology.mjs` is symmetric, the
# per-peer bidirectional successor sets are computed identically on
# every browser, and peer offers are filtered accordingly). The
# END-TO-END sample delivery is BLOCKED on a residual issue: patch
# 0028's parallel accept path in `TransportManager::accept_external_
# endpoints` hangs when a browser has BOTH `connect` and `listen`
# entries for the same ext/ endpoint set (i.e. every non-pure-offerer
# peer under Chord's asymmetric role assignment). Full-mesh at N=5
# does NOT hit this — every peer's connect and listen keys align 1:1
# with the pair boundaries — but Chord's mixed offerer/answerer per
# peer exposes the wasm accept-side race. See docs/milestone-23-mesh.md
# §"M24 followup" for the analysis and the deferred upstream fix.
#
# This script is included so a future M24 fix has a ready-made
# reproducer; today it will consistently fail the connectivity
# assertion on the non-adjacent hops.
#
# Environment variables (optional):
#   * CHROME_BINARY   — path to Chrome (default macOS Google Chrome).
#   * MESH_SIZE       — override 5 (must be >=5 for Chord to kick in;
#                       at N<5 the topology helper falls back to
#                       full-mesh via `minN=5` in topology.mjs).
#   * M19_TIMEOUT_MS  — overall orchestrator timeout (default 240000).
#   * M19_COUNT       — samples-per-peer (default 5).

set -Eeuo pipefail

export MESH_SIZE="${MESH_SIZE:-5}"
export MESH_MULTI_LINK=1
export MESH_TOPOLOGY=chord

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
exec bash "$REPO_ROOT/scripts/m19-webrtc-mesh-e2e.sh" "$@"
