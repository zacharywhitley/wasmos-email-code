#!/usr/bin/env bash
#
# SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
#
# Milestone 31-chord-n30 — single-machine N=30 Chord ceiling probe.
#
# Thin wrapper around scripts/m26-chord-router-e2e.sh that pins
# MESH_SIZE=30. The DELIVERABLE of this run is the characterisation of
# where single-machine Chromium boot contention becomes hard-blocking,
# not necessarily a green pass. See docs/milestone-31-chord-n30.md for
# baseline results, tuning iterations, and the ceiling analysis.
#
# ## Why N=30 is the interesting probe
#
# M30 verified Chord + router HAT scales cleanly through N=20 after
# harness fixes for Chromium boot contention (50ms inter-spawn stagger
# + N-scaled CDP wait timeout). The M30 retro predicted the next
# obstacle above N=20 is the same class (1b) bottleneck: 30 Chromium
# processes booting simultaneously on the same machine exceeds even
# the M30 tuning defaults.
#
# On this hardware (Apple M-series, macOS 24.5, 12-core M2/M3 Pro
# class, 32 GB RAM), the estimated boot-contention floor is ~30-40
# Chromiums with ~200 MB/process (~6 GB steady-state at N=30). Beyond
# that the escape hatch is the M31-chord-multi-orch harness (split
# across two orchestrator processes with a shared signalling server).
#
# ## Success criterion
#
# `distinct=29/29` per peer. At N=30 Chord's fingertip set is
# ceil(log2(30))=5 outgoing per peer + reciprocal edges (~5-10 DCs per
# peer vs. full-mesh's 29), still well-connected multi-hop territory
# for router HAT's linkstate Network trees.
#
# ## Settle window
#
# M30 held at 10000ms up to N=20 with dt max 13.2s (p99-ish). The
# convergence-vs-N model is roughly O(log N); at N=30 the projected dt
# max is ~15-17s, still under the driver's 20000ms
# SAMPLE_IDLE_TIMEOUT_MS. We inherit M28's 10000ms default; consumers
# should bump this if they see dt values clustering near the settle
# window.
#
# ## Timeout budget
#
# Default 720000ms (12 min). N=30 wall clock breakdown:
#   - Chromium spawn stagger (M30 default 50ms/peer × 30): ~1.5s.
#   - CDP wait timeout (N-scaled default 15s + 500ms × 20 = 25s
#     worst-case per peer, but they run in parallel).
#   - Navigate stagger (200ms/peer × 30): ~6s.
#   - Mesh formation + tree convergence: ~20s.
#   - M19_SETTLE_MS: 10s.
#   - Publish loop + propagation: ~20s.
#   - Slack for Chromium cold-cache saturation + occasional CDP retry.
#
# If N=30 hard-blocks on Chromium boot contention (the expected
# outcome), the run will surface either:
#   * `Chrome CDP did not come up on port <N> in Xms` — CPU/disk
#     starvation during boot. Tune M19_CHROME_SPAWN_STAGGER_MS higher
#     (200–500ms) and M19_CDP_WAIT_TIMEOUT_MS higher (40000–60000ms).
#   * `dc did not open` reports from a subset of peers — signalling
#     server backpressure or WebRTC negotiation timeouts. Tune
#     M19_NAV_STAGGER_MS higher (500ms+) to slow join rate.
#   * OOM or process-limit errors — `ulimit -u` (default 5333 on this
#     macOS) or memory pressure. Nothing the harness can do; escape
#     hatch is the multi-orchestrator path.
#
# ## Recommended M31 tuning recipe (verified 2× at N=30, spot at N=40)
#
# Setting the following env vars before invoking this script gives
# the observed clean-pass profile. The script itself pins MESH_SIZE
# and the overall timeout but leaves the tuning to the caller so
# they can dial it up for slower hardware without editing this file:
#
#   M19_CDP_ATTACH_STAGGER_MS=100       # NEW in M31 — throttles the
#                                       # Target.createTarget /
#                                       # Runtime.enable / Page.enable
#                                       # bursts that pin Chrome's CDP
#                                       # dispatcher under load-avg 60+.
#                                       # Without this, single-machine
#                                       # N>=30 hangs indefinitely inside
#                                       # Promise.all(attachNewPage).
#   M19_CHROME_SPAWN_STAGGER_MS=200     # M30 default 50ms works but 200
#                                       # gives 4s of extra headroom at
#                                       # spawn-time thundering-herd
#                                       # cost for negligible wall
#                                       # clock.
#   M19_CDP_WAIT_TIMEOUT_MS=45000       # N-scaled default is 25s at N=30;
#                                       # 45s gives comfortable head
#                                       # room for slow boots.
#   M19_CDP_ATTACH_TIMEOUT_MS=60000     # NEW in M31 — bounds the per-
#                                       # attach hang so a wedged peer
#                                       # surfaces as "cdp[pN] attach
#                                       # timed out" instead of an
#                                       # infinite orchestrator wait.
#
# ## Environment variables (optional)
#
#   * MESH_SIZE       — override 30.
#   * M19_SETTLE_MS   — override the M26 script's 10000ms default.
#   * M19_TIMEOUT_MS  — overall orchestrator timeout (default 720000).
#   * M19_COUNT       — samples-per-peer (default 5).
#   * M19_CDP_PORT_BASE — override CDP port base (default 9340).
#                       Range needed: BASE..BASE+29 (30 ports).
#   * M19_SIG_PORT    — override sig server port (default 9989).
#                       Change this if another test run is holding 9989
#                       on the same host (see docs/milestone-31-chord-
#                       n30.md for the multi-orch collision note).
#   * M19_CDP_ATTACH_STAGGER_MS (NEW in M31) — 100 ms recommended at
#                       N>=25; without this N=30 deterministically hangs
#                       inside `Promise.all(attachNewPage)`.
#   * M19_CDP_ATTACH_TIMEOUT_MS (NEW in M31) — bounded per-attach
#                       timeout; default 30 000 + 1 000 × max(0, N-20).
#   * M19_CHROME_SPAWN_STAGGER_MS — bump this (100-500ms) if seeing
#                       CDP wait timeouts.
#   * M19_CDP_WAIT_TIMEOUT_MS — override the N-scaled default if
#                       Chromium boot on this hardware is slower than
#                       the default 15s + 500ms × (N-10) formula.
#   * M19_NAV_STAGGER_MS — bump this (500ms+) if seeing signalling
#                       backpressure or DC-open failures.
#
# See scripts/m26-chord-router-e2e.sh for the underlying reproducer.

set -Eeuo pipefail

export MESH_SIZE="${MESH_SIZE:-30}"
export M19_TIMEOUT_MS="${M19_TIMEOUT_MS:-720000}"
# M31 defaults for the new attach-stagger + attach-timeout knobs.
# `:-` preserves any user override; unset environments get the
# verified M31 tuning that gives 2/2 clean N=30 runs on Apple M2
# Max hardware. The orchestrator's own env parsing gates through
# these values.
export M19_CDP_ATTACH_STAGGER_MS="${M19_CDP_ATTACH_STAGGER_MS:-100}"
export M19_CDP_ATTACH_TIMEOUT_MS="${M19_CDP_ATTACH_TIMEOUT_MS:-60000}"
export M19_CHROME_SPAWN_STAGGER_MS="${M19_CHROME_SPAWN_STAGGER_MS:-200}"
export M19_CDP_WAIT_TIMEOUT_MS="${M19_CDP_WAIT_TIMEOUT_MS:-45000}"

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
exec bash "$REPO_ROOT/scripts/m26-chord-router-e2e.sh" "$@"
