#!/usr/bin/env bash
#
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# Milestone 33-mesh-scale — N=100 (50 x 2 orchs) Chord multi-machine
# scaling push with the M33 HOLD_AFTER_DONE_MS grace fix.
#
# Once N=60 and N=80 clear cleanly with the M33 fix, this run pushes
# to N=100 to identify the NEXT ceiling. Likely suspects on this
# hardware:
#   * Chrome-per-process RAM (~55-100 MB × 100 ≈ 5.5-10 GB).
#   * Chord successor + reciprocal edge count growth (log2(100) = 7
#     outgoing + reciprocals ≈ ~10-14 DCs per peer, up from ~8-11 at
#     N=80).
#   * Signalling-fan-out cost across Redis at 100 peer-joined events
#     per sig-server.
#
# Success criterion: per-peer distinct=99/99, both shards emit their
# roundtrip-OK marker. If the run FAILS the numbers still land in the
# M33 doc as the identified ceiling.
#
# ## Environment variables (optional) — see m33-chord-n60-e2e.sh.
#
# CDP port range at N=100: 9340..9439 (orch 0: 9340..9389, orch 1:
# 9390..9439). Well under the 9999 ceiling.

set -Eeuo pipefail

export TOTAL_ORCHS=2
export PEERS_PER_ORCH="${PEERS_PER_ORCH:-50}"
# N=100: dt spread projected ~40-55s (extrapolated from N=80) plus
# ~15s tail for last-booting peer to reach session-open + subscribe.
# 90s covers the fastest-close vs. slowest-subscribe window with
# safety margin (see m33-chord-n80-e2e.sh for the rationale).
export M19_HOLD_AFTER_DONE_MS="${M19_HOLD_AFTER_DONE_MS:-90000}"
# Timeout headroom for the larger boot burst + longer Chord tail +
# hold.
export M19_TIMEOUT_MS="${M19_TIMEOUT_MS:-1800000}"
# Bump the M19 SETTLE window slightly at N=100 to give the tree
# computation more room after Chrome-boot contention pushes late
# peers back in the boot-burst tail. Preserved as an env-tunable
# so the M34 follow-up can characterise whether the SETTLE ceiling
# or the RAM ceiling comes first.
export M19_SETTLE_MS="${M19_SETTLE_MS:-15000}"

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
exec bash "$REPO_ROOT/scripts/m32-chord-multi-machine.sh" "$@"
