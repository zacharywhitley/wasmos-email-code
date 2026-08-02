#!/usr/bin/env bash
#
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# Milestone 33-mesh-scale — N=120 (60 x 2 orchs) Chord multi-machine
# scaling push with the M33 HOLD_AFTER_DONE_MS grace fix.
#
# If N=100 clears, this run pushes to the next power-of-two-ish
# ceiling. Chrome-per-process RAM at N=120 is 6.6-12 GB, which
# begins pressuring the 32 GB Apple M-series baseline the M30/M31/
# M32 runs used; expect the ceiling to be hardware not algorithm.
#
# Success criterion: per-peer distinct=119/119. FAIL numbers land
# in the M33 doc as the identified ceiling.
#
# ## Environment variables (optional) — see m33-chord-n60-e2e.sh.
#
# CDP port range at N=120: 9340..9459 (orch 0: 9340..9399, orch 1:
# 9400..9459). Well under the 9999 ceiling.

set -Eeuo pipefail

export TOTAL_ORCHS=2
export PEERS_PER_ORCH="${PEERS_PER_ORCH:-60}"
# N=120: dt spread projected ~45-65s + ~20s tail for the last-booting
# peer. 120s is generous but the run's total wall clock is dominated
# by mesh formation, not the hold. Better to over-shoot than to
# have a boundary peer miss samples.
export M19_HOLD_AFTER_DONE_MS="${M19_HOLD_AFTER_DONE_MS:-120000}"
# Timeout headroom: Chrome boot at N=120 is where CDP wait timeout
# needs to exceed the N-scaled default. m32's default formula gives
# 15000 + 110*500 = 70s per Chrome; parallel boot needs a bit more.
export M19_TIMEOUT_MS="${M19_TIMEOUT_MS:-2100000}"
export M19_SETTLE_MS="${M19_SETTLE_MS:-15000}"

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
exec bash "$REPO_ROOT/scripts/m32-chord-multi-machine.sh" "$@"
