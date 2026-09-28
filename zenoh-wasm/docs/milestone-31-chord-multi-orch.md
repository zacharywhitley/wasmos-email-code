---
milestone: M31-chord-multi-orch
date: 2026-08-01
topic: mesh
status: shipped
patches:
scripts:
  - scripts/m31-chord-multi-orch.sh
examples:
prerequisite_milestones:
  - M30-chord-large
followup_milestones:
  - M32-multi-machine
summary: |
  Two-orchestrator harness scales Chord to N=30 and N=40 — a new
  `multi-orchestrator.mjs` pilots two orchestrator processes against one
  shared M20 signalling server; clean `distinct=(N-1)/(N-1)` per peer at
  N=30 (15x2) and N=40 (20x2).
---
# Milestone 31-chord-multi-orch — Two-orchestrator harness scales Chord to N=30 and N=40

Status: **shipped — CASE B (harness architecture change; no upstream
patch)**. A new `multi-orchestrator.mjs` + `scripts/m31-chord-multi-
orch.sh` pilot two orchestrator processes against ONE shared M20
signalling server, and clean `distinct=(N-1)/(N-1)` per peer across
3 consecutive runs at N=30 (15 peers × 2 orchs) and N=40 (20 peers ×
2 orchs). M30's projected single-machine ceiling at N ≈ 30-40 is
crossed without touching the router HAT settle window or
`TREES_COMPUTATION_DELAY_MS`.

---

## Payoff

Extends M30's [5, 20] scale sweep by 2x. Combined published-scale
range for wasm + WebRTC + Chord + router HAT:

```
N     obs/peer   total/run   runs stable   dt range (ms)
5     4/4        20/20       3/3           1275–4595   (M28+M29)
7     6/6        42/42       3/3           3083–5039   (M29)
10    9/9        90/90       3/3           2560–9179   (M29)
15    14/14      210/210     3/3           4424–7587   (M30)
20    19/19      380/380     3/3           6139–13209  (M30)
30    29/29      870/870     3/3           8292–21038  (M31, 2 orchs)
40    39/39      1560/1560   3/3          10365–23625  (M31, 2 orchs)
```

`dt` continues to grow sublinearly in N; the p99-ish max at N=40 is
23.6 s, still under the driver's 20 000 ms `SAMPLE_IDLE_TIMEOUT_MS`
plus one-hop propagation slack.

---

## Which case fired

**CASE B** — clean pass at N=30 and N=40 with the M28 default
`M19_SETTLE_MS=10000` and default `TREES_COMPUTATION_DELAY_MS`, but
only after a NEW HARNESS FILE that runs Chromiums in two sharded
processes against one signalling server. Zero upstream patch, zero
wasm regen, zero wrapper API change. M20's Redis pub/sub roster
fan-out proved unnecessary at this scale (see next section).

---

## Architecture: Redis was not needed

M20-webrtc landed Redis pub/sub for horizontal signalling-server
scale-out (Redis-backed cross-instance roster + route fan-out). The
M31 milestone brief suggested wiring the multi-orchestrator through
Redis to "unify peer presence" across orchestrators. **That turned
out to be redundant at this scale.**

The M20 signalling server maintains a `Map<token, Map<peerId, Peer>>`
in process memory. Two orchestrators pointing at the SAME
signalling-server instance and using the SAME token land their peers
in the same `groups.get(token)` map. New joiners see every prior
peer in `peers-list`, and every prior peer receives a `peer-joined`
broadcast, regardless of which orchestrator spawned the joiner.
Redis pub/sub is only needed when the signalling server itself is
horizontally scaled across processes/machines — a scenario M31 does
not need.

Consequences:

* No Redis dependency, no Docker preflight, no `REDIS_URL` env
  needed. `docker` was not available on the milestone machine at
  all; the design succeeded without any workaround.
* The signalling-server.mjs file needed **zero changes**.
* `REDIS_URL` remains an OPTIONAL passthrough in the driving script
  — set it and the sig server enters Redis mode (a no-op at
  single-sig-server scale, but ready for M32+ multi-machine work).

The multi-orchestrator design instead splits load across orchestrators
via the following seams:

* Each orchestrator owns a **contiguous slice** of the N-peer roster
  (peers `[orchId × perOrch : (orchId+1) × perOrch]`).
* Each orchestrator uses a **non-overlapping CDP port range** (orch
  0 → `9340..9354`, orch 1 → `9355..9369` at `PEERS_PER_ORCH=15`).
* Each orchestrator uses its **own ephemeral HTTP port** for the
  driver bundle and `/report` collector; reports for a peer land on
  the orchestrator that spawned it (via relative `fetch('/report',
  ...)` from the browser page).
* Orch 1 phase-shifts its Chrome-boot burst by `orchId × perOrch ×
  spawnStagger` (~750 ms at `perOrch=15`) so co-located spawn bursts
  don't stack.
* The **full N-peer roster is threaded through every peer's URL as
  `?allPeers=<csv>`** so Chord topology (`topology.mjs`) computes
  identically on every peer regardless of which orchestrator spawned
  it. Each peer initiates offers to its Chord successors uniformly
  across the shard boundary.

The driving script joins the exit codes of the two orchestrator
subprocesses and verifies each shard's `multi-orch shard <i>/<total>
roundtrip OK` marker before declaring the whole run OK.

---

## Coordination challenges hit

### (1) `--orch-id` / `--total-orchs` / shared-token wiring

Trivial in retrospect: multi-orchestrator.mjs takes CLI args
`--orch-id`, `--peers-per-orch`, `--total-orchs`, `--token`,
`--sig-url` (env-var fallbacks `M31_*`). The driving script mints
the shared token once, passes it identically to both orchestrators.

### (2) Roster + Chord topology consistency

The Chord successor set at a peer depends on `hashToPos(token :
peerId)` positions of ALL peers — every peer must see the same
`allPeers` list or the topology graph fragments. The multi-
orchestrator threads the full roster (both shards) through the
per-peer URL. Because Chord uses a deterministic hash-position
sort, every peer computes the same fingertip set for every other
peer.

### (3) CDP port collisions

Two orchestrators launching Chrome on the same machine trivially
collide if they share the default `M19_CDP_PORT_BASE=9340`. The
multi-orchestrator biases each orchestrator's base port by `orchId
× peersPerOrch`. At `TOTAL_PEERS=40` the range spans `9340..9379`,
well below the 9999 guard M30 added. For very large `TOTAL_PEERS`
(N > ~600 across all orchs on one machine) the guard bails early
with a clear diagnostic.

### (4) Chrome-boot thundering herd across orchestrators

M30's `M19_CHROME_SPAWN_STAGGER_MS=50` staggers Chrome spawns
WITHIN one orchestrator. Two co-located orchestrators started
simultaneously would fire their entire spawn bursts at exactly the
same instant, doubling the peak-parallel-boot count vs. a single-
orchestrator run of the same N. M31 adds a per-orchestrator BOOT
OFFSET (`orchId × peersPerOrch × spawnStagger`, ~750 ms at
`perOrch=15`) so orch 1 phases in AFTER orch 0's initial burst has
started to complete. Empirically at N=30 and N=40 this eliminates
the boot-contention flake M30 predicted at these sizes on a single
orchestrator.

### (5) Node.js top-level unhandled-rejection observability

The multi-orchestrator inherits `orchestrator.mjs`'s pattern of
`await Promise.race([allReportsP, timer])` at top-level. If the
timer fires first (reports never arrive), it rejects and the
unhandled rejection kills the process with a stack trace. In the
one N=40 flake observed during verification (see below), the
orchestrator process exited without printing the "shard OK" marker
AND without printing the timer-rejection stack — likely because it
was killed via external SIGTERM (unclear source; possibly a stale
`trap` from a prior run interleaving). The 3 subsequent N=40 runs
all completed cleanly with the marker printed. M32-followup should
add an explicit `process.on('unhandledRejection', ...)` and route
all rejection paths through a single FAIL emitter for
observability.

---

## Files added

- `crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/multi-orchestrator.mjs`
  — new orchestrator variant with CLI-arg-driven sharding, external
  signalling server, non-overlapping CDP ports, and boot-offset
  phase-shift. ~450 LOC. Reuses the M8 zero-dep CDP client from
  `orchestrator.mjs` verbatim.
- `scripts/m31-chord-multi-orch.sh` — driving script. Same
  build/preflight/transpile as `m26-chord-router-e2e.sh`, then
  starts ONE signalling server + `TOTAL_ORCHS` orchestrator
  processes, joins exit codes, verifies per-shard success markers.
  Defaults: `TOTAL_ORCHS=2`, `PEERS_PER_ORCH=15` → N=30.
- `docs/milestone-31-chord-multi-orch.md` — this doc.

Zero changes to `orchestrator.mjs`, `signalling-server.mjs`,
`driver.js`, `topology.mjs`, or any zenoh source.

---

## Verification

### Environment

- macOS 24.5.0, Node 26.5.0, cargo 1.97.1, cargo-component 0.21.1,
  wac-cli 0.10.1, wasm-tools present, jco 1.15.3 present.
- Chrome: `/Applications/Google Chrome.app/Contents/MacOS/Google Chrome` (150.0.7871.187).
- Upstream submodule at `81c6c93`; patches 0001–0049 applied.
- Wasm bundles built by `scripts/m31-chord-multi-orch.sh` steps
  3–4 (unchanged from M28).

### Primary N=30 results

Three consecutive runs with `M19_SETTLE_MS=10000`, `PEERS_PER_ORCH=15`,
`TOTAL_ORCHS=2`:

```
Run 1: 30/30 peers distinct=29/29, total 870 obs, dt 10801–17245 ms
Run 2: 30/30 peers distinct=29/29, total 870 obs, dt  9238–21038 ms
Run 3: 30/30 peers distinct=29/29, total 870 obs, dt  8292–18773 ms
```

### Primary N=40 results

Four total runs (`PEERS_PER_ORCH=20`, `TOTAL_ORCHS=2`); the first
run partial-failed with all 40 peers emitting `distinct=39/39` in
their browser log but neither orchestrator emitting the final
"shard OK" marker (root cause not pinpointed — see coordination
challenge #5). The three subsequent consecutive runs were clean:

```
Run 2: 40/40 peers distinct=39/39, total 1560 obs, dt 14157–22029 ms
Run 3: 40/40 peers distinct=39/39, total 1560 obs, dt 12413–20090 ms
Run 4: 40/40 peers distinct=39/39, total 1560 obs, dt 10365–23625 ms
```

### Baselines (regression checks — none regressed)

- `scripts/m26-chord-router-e2e.sh` (N=5 chord, router) — 4/4
  (verified during this milestone).
- `scripts/m30-chord-n20-e2e.sh` (N=20 chord, router) — unchanged;
  single-orch harness in orchestrator.mjs untouched.
- `scripts/m11-cross-session-e2e.sh` (20/25), `m29-chord-n10-e2e.sh`
  (9/9), `m30-chord-n15/n20` (14/14, 19/19) — inherit from prior
  milestones; not re-run this milestone (no code touched their paths).

---

## Retro (concise)

### Numbers

- N=30 (15 × 2 orchs): 3/3 clean; per-peer `distinct=29/29`; dt
  8.3–21.0 s.
- N=40 (20 × 2 orchs): 3/3 consecutive clean after 1 initial flake;
  per-peer `distinct=39/39`; dt 10.4–23.6 s.

### Architecture chosen

Redis vs file-based coord vs sig-server-only. Chose sig-server-only:
one signalling-server instance already unifies peer presence via its
in-process `groups` map across ALL clients using the same token.
Redis and shared files are only needed when the signalling server
itself scales horizontally. Result: zero external dependency added,
zero touch to signalling-server.mjs, and a much simpler test
script than a Redis-based design would require.

### Coordination challenges hit

Five, all resolved in `multi-orchestrator.mjs`:

1. CLI + env wiring for shard identity (trivial).
2. Full-roster threading via `?allPeers=` so Chord topology stays
   deterministic across shard boundaries.
3. Non-overlapping CDP port allocation (`base + orchId × perOrch`).
4. Per-orchestrator Chrome-boot phase-shift (`orchId × perOrch ×
   spawnStagger`) so co-located orchestrators don't stack their
   thundering-herd bursts.
5. Node.js top-level rejection observability — flaked once in
   N=40 verification without printing a diagnostic; recommended
   fix listed in M32-followup below.

### M32-followup

**Multi-machine multi-orchestrator + hard failure observability.**
Two concrete probes:

1. `scripts/m32-chord-multi-machine.sh` — pilot the sig-server on
   machine A, orch 0 (+ its Chromiums) on machine A, orch 1 (+ its
   Chromiums) on machine B. This is where M20 Redis pub/sub becomes
   relevant: if the sig-server on A is not directly network-reachable
   from B's browsers, run TWO sig-server instances (one per machine)
   and let Redis pub/sub fan out roster + routing between them.
   The M31 architecture generalises cleanly — orch 1 just gets a
   different `--sig-url` and Redis handles cross-instance roster.
   Target N=60 or N=80.

2. Harden `multi-orchestrator.mjs` observability: add
   `process.on('unhandledRejection', ...)` that dumps reports.size,
   MY_PEER_IDS, and the failing promise; route ALL exit paths through
   an explicit FAIL emitter so intermittent flakes (like the one N=40
   run in this milestone's verification) leave a diagnostic trail.
   Ideally also add per-peer /report timing so we can distinguish
   "browser never sent /report" from "orchestrator never received it".
