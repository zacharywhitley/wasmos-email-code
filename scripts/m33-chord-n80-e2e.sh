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
export M19_HOLD_AFTER_DONE_MS="${M19_HOLD_AFTER_DONE_MS:-30000}"
# Timeout headroom: N=80 dt range M32 measured 33252-60490 ms;
# add hold + slack.
export M19_TIMEOUT_MS="${M19_TIMEOUT_MS:-1500000}"

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
exec bash "$REPO_ROOT/scripts/m32-chord-multi-machine.sh" "$@"
