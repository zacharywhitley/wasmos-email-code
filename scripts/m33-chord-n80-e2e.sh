#!/usr/bin/env bash
#
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# Milestone 33-mesh-scale — N=80 (40 x 2 orchs) Chord multi-machine
# re-run with the HOLD_AFTER_DONE_MS grace period fix.
#
# M32-multi-machine's N=80 stretch failed 0/1 with the same
# "finish-before-observed" pattern as N=60, scaled up: three
# consistent "problem-child" peers (p45, p49, p51) missed by 49-52
# observers each. See docs/milestone-32-multi-machine.md §"M32
# stretch N=80" for the missing-peer histogram.
#
# Success criterion: 3/3 clean, per-peer distinct=79/79.
#
# ## Environment variables (optional) — see m33-chord-n60-e2e.sh.

set -Eeuo pipefail

export TOTAL_ORCHS=2
export PEERS_PER_ORCH="${PEERS_PER_ORCH:-40}"
# M33 verification learned: N=80 needs a longer hold than N=60.
# Observed dt spread at N=80 is 27-60s (fastest peer to slowest);
# plus a ~10-15s boot latency for the last-booting peer to reach
# session-open + subscribe. Fastest peer needs to keep its hold
# alive until the slowest peer has fully subscribed. 60s hold
# comfortably brackets that (fastest-close at T+~90s, slowest-
# subscribe by T+~75s). 45s was on the boundary and one of three
# runs failed with a boundary peer (p40 or p80) observing 9/79.
export M19_HOLD_AFTER_DONE_MS="${M19_HOLD_AFTER_DONE_MS:-60000}"
# Timeout headroom: N=80 dt range M32 measured 33252-60490 ms;
# add hold + slack.
export M19_TIMEOUT_MS="${M19_TIMEOUT_MS:-1500000}"

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
exec bash "$REPO_ROOT/scripts/m32-chord-multi-machine.sh" "$@"
