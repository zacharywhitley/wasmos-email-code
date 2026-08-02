#!/usr/bin/env bash
#
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# Milestone 36-chord-verify — N=150 (75 x 2 orchs) Chord multi-machine
# scaling push. Runs only meaningful AFTER m33-chord-n100-e2e.sh and
# m33-chord-n120-e2e.sh clear cleanly with M36's env-tunable pair-open
# and mesh-setup timeouts.
#
# Chrome-per-process RAM at N=150 lands in the 8.2-15 GB band on a
# 32 GB M2 Max — inside the fixed-memory ceiling but the same peer
# density that first pushed the CDP+ICE fan-out ceiling M31 flagged.
# The primary purpose of this run is to characterise which ceiling
# fires first: (a) Chromium boot contention (marker: many browsers
# still on `about:blank` when the mesh-setup deadline fires), (b)
# CDP attach concurrency (marker: `waitForCdp` timeouts on the
# late-order peers), (c) sig-server fan-out cost (marker: offer/
# answer/ICE latency in the sig-server-A/B logs), or (d) HAT tree
# recompute cost at high N (marker: sub.nextSample() distribution
# leaning long-tail).
#
# ## Environment variables (optional) — see m33-chord-n60-e2e.sh
#   and M36 doc for the pair-open + mesh-setup tunables.
#
# CDP port range at N=150: 9340..9489 (orch 0: 9340..9414, orch 1:
# 9415..9489). Well under the 9999 ceiling.

set -Eeuo pipefail

export TOTAL_ORCHS=2
export PEERS_PER_ORCH="${PEERS_PER_ORCH:-75}"
# N=150: dt spread projected ~60-90s + ~30s tail for last-booting
# peer. 180s hold gives comfortable overlap for boundary peers.
export M19_HOLD_AFTER_DONE_MS="${M19_HOLD_AFTER_DONE_MS:-180000}"
# Wall-clock budget: cold-boot 150 Chromes at 300 ms stagger = 45 s
# per shard; mesh formation across ~15-avg links at 150 peers under
# boot burst pushes past 4-5 min; session.open budget alone can be
# 3-4 min; hold 3 min; drain 30 s. Total steady-state ~15 min per
# run. 60-min overall gives 4x headroom for the slowest tail.
export M19_TIMEOUT_MS="${M19_TIMEOUT_MS:-3600000}"
export M19_SETTLE_MS="${M19_SETTLE_MS:-20000}"
# M36 pair-open + mesh-setup deadlines — raised for the 150-peer
# concurrent session.open burst. See M36 doc §"The M36 tuning".
export M19_PAIR_OPEN_TIMEOUT_MS="${M19_PAIR_OPEN_TIMEOUT_MS:-300000}"
export M19_MESH_SETUP_TIMEOUT_MS="${M19_MESH_SETUP_TIMEOUT_MS:-360000}"
# Wider stagger cuts the peak CPU contention window that the M36
# N=100 pre-tuning run showed was the primary ceiling driver.
export M19_CHROME_SPAWN_STAGGER_MS="${M19_CHROME_SPAWN_STAGGER_MS:-300}"
export M19_NAV_STAGGER_MS="${M19_NAV_STAGGER_MS:-500}"

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
exec bash "$REPO_ROOT/scripts/m32-chord-multi-machine.sh" "$@"
