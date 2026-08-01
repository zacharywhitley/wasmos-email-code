#!/usr/bin/env bash
#
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# Milestone 33-mesh-scale — N=60 (30 x 2 orchs) Chord multi-machine
# re-run with the HOLD_AFTER_DONE_MS grace period fix.
#
# M32-multi-machine's N=60 stretch failed 0/1 with the classic
# "finish-before-observed" pattern (see docs/milestone-32-multi-
# machine.md §"M32 stretch N=60"). p42 hit distinct=59/59 within its
# 5-sample publish burst then closed its DC/PC while 30 other peers
# were still setting up subscriptions via Chord multi-hop — the
# fast peer's Chord successor traffic vanished mid-formation and the
# slow peers observed distinct=58/59 (missing p42).
#
# M33's fix (driver.js §HOLD_AFTER_DONE_MS): peers that hit
# distinct=EXPECTED keep publishing lightweight keep-alives for
# HOLD_AFTER_DONE_MS (default 30s) before tearing down. This keeps
# the wasm session alive, keeps the pump running, keeps the
# subscriber draining, and — most importantly — keeps the outbound
# Chord face live so successor traffic continues to route through
# the fast peer while slow peers catch up.
#
# Success criterion: 3/3 clean, per-peer distinct=59/59.
#
# ## Environment variables (optional)
#
#   * M19_HOLD_AFTER_DONE_MS — default 30000. Set to 0 to opt out of
#                              the grace and reproduce the M32
#                              pre-fix failure mode. Higher values
#                              (60000, 90000) add per-run wall clock
#                              linearly without changing correctness.
#   * All the m32-chord-multi-machine.sh knobs (M19_TIMEOUT_MS,
#     M32_SIG_A_PORT, M32_SIG_B_PORT, REDIS_PORT, REDIS_URL,
#     NO_REDIS_SPAWN, CHROME_BINARY) pass through unchanged.

set -Eeuo pipefail

export TOTAL_ORCHS=2
export PEERS_PER_ORCH="${PEERS_PER_ORCH:-30}"
# M33 default hold — 30s covers the ~20-30s slowest-observer tail
# M32 measured at N=60 (dt range 21491-52871 ms; median observed
# well under 40s). Verified at HOLD_AFTER_DONE_MS=30000 in the
# M33-mesh-scale landing runs.
export M19_HOLD_AFTER_DONE_MS="${M19_HOLD_AFTER_DONE_MS:-30000}"
# Timeout headroom: N=60 base ~90s + hold 30s + observability slack.
# Bumped from m32 default 900000 → 1200000 (20 min) to leave clear
# air above the hold + any late-observer tail.
export M19_TIMEOUT_MS="${M19_TIMEOUT_MS:-1200000}"

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
exec bash "$REPO_ROOT/scripts/m32-chord-multi-machine.sh" "$@"
