#!/usr/bin/env bash
#
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# Milestone 23-mesh — N=5 mesh end-to-end reproducer (Item A verification).
#
# Runs the M19 mesh orchestrator with MESH_SIZE=5 and forces the
# single-session-multi-link session shape landed in M23 (patch 0028
# consumer). Each browser opens ONE Zenoh session that consumes N-1
# ext/ RTCDataChannel links; peer-mode routing fans samples out across
# every link. Success criterion: every browser observes samples from
# every OTHER peer (4 distinct sources) via its single session.
#
# Composes:
#   * M7 link-webrtc + session component (unchanged)
#   * patch 0028 (upstream) — required (multi-link connect + parallel
#     accept). See patches/0028-*.patch.
#   * M23 driver.js — single-link path (?multiLink=1).
#
# Prints on success:
#   `mesh session roundtrip OK: 5 browsers, each received samples from 4 peers`
#
# Environment variables (optional):
#   * CHROME_BINARY   — path to Chrome (default macOS Google Chrome).
#   * M19_TIMEOUT_MS  — overall orchestrator timeout (default 240000).
#   * M19_COUNT       — samples-per-peer (default 5).
#   * ICE_SERVERS_JSON — RTCIceServer JSON array (default = []).

set -Eeuo pipefail

# Delegate to the M19 script with N=5 pinned. All build + preflight +
# transpile steps are reused; the only knob we set is MESH_SIZE.
export MESH_SIZE=5
export MESH_MULTI_LINK=1
export MESH_TOPOLOGY=full

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
exec bash "$REPO_ROOT/scripts/m19-webrtc-mesh-e2e.sh" "$@"
