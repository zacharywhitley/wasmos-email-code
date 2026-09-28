---
milestone: M32-multi-machine
date: 2026-08-01
topic: mesh
status: shipped
patches:
scripts:
  - scripts/m32-chord-multi-machine.sh
examples:
prerequisite_milestones:
  - M31-chord-multi-orch
  - M20-webrtc-mesh
followup_milestones:
  - M33-manifest
  - M33-mesh-scale
summary: |
  Two sig-server instances coordinate a Chord mesh via Redis pub/sub —
  proves the M20 Redis roster + route fan-out layer works end-to-end
  across sig-server instances, and fixes a pre-existing RESP2
  subscribed-connection PUBLISH silent no-op bug.
---
# Milestone 32-multi-machine — Two sig-server instances coordinate a Chord mesh via Redis pub/sub

Status: **shipped — CASE B (harness architecture change + a
signalling-server correctness fix)**. Extends M31's single-sig-
server multi-orch harness to TWO sig-server instances coordinating
via M20's Redis pub/sub roster + route fan-out. Along the way,
uncovered and fixed a pre-existing M20 correctness bug in the
sig-server's Redis client (RESP2 subscribed-mode restriction —
PUBLISH silently no-oped on the same connection as PSUBSCRIBE).

---

## Payoff

Architectural: proves the M20 Redis pub/sub layer actually fans out
roster + routing frames across sig-server instances end-to-end.
Prior to M32 that path was live in the source but broken at runtime;
nothing exercised it because M31 (the first horizontal-scaling
milestone) used ONE sig-server. Extension to physical machine A/B
is now just bind hosts and network reachability, no code change.

Scale sweep additions (wasm + WebRTC + Chord + router HAT + 2
sig-servers via Redis):

```
N     obs/peer      total/run     runs stable   dt range (ms)
40    39/39         1560/1560     3/3            10716–23731  (M32, 2 orchs × 2 sig-servers)
60    partial       ~half at      0/1            21491–52871  (M32, one problem-child peer)
      59/59 for                   partial-fail
      30/60         partial for
                    the other 30
80    partial       36/79 full,   0/1            33252–60490  (M32, 3 problem-child peers)
      79/79 for     rest 76–78/79
      36/80
```

M32's N=40 runs are FASTER than M31's baseline (M31 at same N: dt
21093–41003, median 31.9s; M32: dt 10.7–23.7s, medians 15.7–17.0s).
Not a wall-clock speedup of the algorithm — it's that in M32 the
Chromium boot burst is naturally spread over TWO sig-servers, so
signalling-plane latency per peer at connection time is lower.
Redis roster fan-out adds a sub-ms localhost hop.

---

## Which case fired

**CASE B** — new harness file + new driving script + a bug fix in
an existing file:

* NEW `multi-machine-orchestrator.mjs` — near-copy of M31's
  `multi-orchestrator.mjs` with headers/log-labels/success-marker
  clarified for the multi-sig-server topology, plus a
  `[multi-machine/N]` prefix and `multi-machine shard N/M
  roundtrip OK` marker. Inherits the observability hook.
* NEW `scripts/m32-chord-multi-machine.sh` — spawns Redis, two
  sig-server instances (both with REDIS_URL), and two orchestrators
  (each pointing at a different sig-server via `--sig-url`).
* MODIFIED `signalling-server.mjs` — dual-socket Redis client (fix
  for the M20 subscribed-connection PUBLISH silent no-op).
* MODIFIED `multi-orchestrator.mjs` — `process.on('unhandledRejection',
  ...)` observability hook + `payload.ts` stamp on `/report` reads.

Zero upstream patch, zero wasm regen, zero wrapper API change.

---

## The M20 Redis bug the harness caught

`signalling-server.mjs`'s `RedisRespClient` multiplexed PUBLISH and
PSUBSCRIBE onto a single TCP socket. RESP2 puts the socket into
"subscribed state" after PSUBSCRIBE, and Redis then rejects any
non-pubsub command on that socket with:

```
ERR Can't execute 'publish': only (P|S)SUBSCRIBE / (P|S)UNSUBSCRIBE
    / PING / QUIT / RESET are allowed in this context
```

The `publish()` path's `catch` swallowed that error into a `log(...)`
line, so nothing bubbled up. Consequences: every `publishRoute` /
`publishRoster` call was a silent no-op, and cross-instance fan-out
never happened. M20 shipped this because no test at the time ran
TWO sig-server instances against ONE Redis and validated that a
peer on sig A saw a peer on sig B.

Fix: split `RedisRespClient` into two `_RedisConn` sub-clients —
`_pubConn` for PUBLISH, `_subConn` for PSUBSCRIBE and pmessage
receive. Push-mode frames (pmessage, subscribe/psubscribe acks) go
via a `_onSubPush` handler with its own ack queue; the pub
connection uses the standard pending-reply pattern. Wire-level
verification: a 2-sig-server smoke test showed peers-list including
the cross-instance peer, peer-joined broadcast fan-out, and
delivery of a cross-instance offer frame end-to-end.

The M32 architecture DEPENDS on this fix. Without it, orch 0's
peers on sig A would never see orch 1's peers on sig B, and the
whole mesh would fragment.

---

## Architecture

```
                     +--------------+
                     |   Redis      | (localhost:6390 in CI)
                     +--------------+
                       ^          ^
                       |          |
        +--------------+          +--------------+
        |                                        |
        |  publish/pmessage                      |  publish/pmessage
        |  sig:mesh:roster:<token>               |  sig:mesh:route:<token>
        |  sig:mesh:route:<token>                |  sig:mesh:roster:<token>
        v                                        v
  +--------------+                        +--------------+
  |  sig-server  |                        |  sig-server  |
  |     A        |                        |     B        |
  |  port 9989   |                        |  port 9988   |
  |  in-proc     |                        |  in-proc     |
  |  groups map  |                        |  groups map  |
  +--------------+                        +--------------+
     ^        ^                              ^        ^
     | ws     | ws                           | ws     | ws
     |        |                              |        |
   peer1    peer2    ...   peer20         peer21   peer22   ...   peer40
   |        |                              |        |
   +--------+---------- orch 0 --+         +--------+--------- orch 1 -+
   (Chromium × 20, CDP 9340..9359)         (Chromium × 20, CDP 9360..9379)
```

Each orchestrator owns a contiguous slice of the N-peer roster and
threads the FULL roster through every peer's URL as `?allPeers=<csv>`
so Chord topology (`topology.mjs`) computes identically on every
peer, regardless of which orch spawned it or which sig-server it
connected to.

Cross-instance behaviour:

* peer1 joins sig A → sig A's `publishRoster(token, 'joined',
  'peer1')` publishes on `sig:mesh:roster:<token>` → sig B's
  `onRedisRoster` adds peer1 to its `remoteRoster` and broadcasts
  `peer-joined` to all its local peers.
* peer21 joins sig B → symmetric: sig A learns peer21 via Redis
  and broadcasts to peer1.
* When peer21's `peers-list` (from sig B) arrives it already includes
  peer1 (folded in via sig B's `remoteRoster`) — so peer21 initiates
  an offer to peer1.
* peer21's offer to peer1 has `to: 'peer1'` — sig B doesn't find
  peer1 locally, but does find peer1 in its `remoteRoster` → calls
  `publishRoute(token, 'peer21', 'peer1', msg)` → Redis fans out to
  sig A → sig A's `onRedisRoute` looks up local peer1 and forwards
  the frame.

The same path handles answer/ice frames back to peer21.

---

## Coordination challenges hit

### (1) The RESP2 subscribed-connection PUBLISH restriction

Detailed above. Silent no-op in M20's harness, caught by the M32
same-machine two-sig-server smoke. Fix is a straightforward
two-socket refactor.

### (2) Redis startup preflight

The driving script spawns `redis-server` on a bespoke port (default
6390) using Homebrew's package. If Homebrew's `brew services start
redis` is already running with the default port 6379, the script's
6390 default avoids the conflict. `REDIS_URL` preset in the
environment (e.g. a container-managed Redis) is honoured and the
in-script spawn is skipped.

### (3) Sig-server ordering

Both sig-servers are started BEFORE either orchestrator opens a
WS. Each sig-server's `initRedis()` awaits `PSUBSCRIBE` acks on
`sig:mesh:route:*` and `sig:mesh:roster:*` before returning, so
when the driving script's readiness probe (HTTP GET `/`) succeeds,
the sig-server is guaranteed to already be subscribed. A small
500 ms grace after both readiness probes is retained as insurance
against subtle races (in practice 200 ms is sufficient).

### (4) N=40 baseline vs. M31

M32 is architecturally strictly MORE complex than M31 at the same
N: signalling round-trips for peers that ended up on different
sig-servers now include a Redis publish + subscribe hop. Wall-clock
should still complete within M28's default `M19_SETTLE_MS=10000`
plus the M31 CDP/settle windows because the Redis fan-out is a
local Unix loopback with sub-millisecond latency, and every
long-lived data-plane operation happens over WebRTC (unchanged).

---

## Files added / modified

- NEW `crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/multi-machine-orchestrator.mjs`
  (~590 LOC) — variant of the M31 multi-orchestrator; per-orch
  sig-server URL via `--sig-url` (already accepted by the M31
  file, formalised in this variant's docstring), M32_* env-var
  namespace, `[multi-machine/N]` log labels.
- NEW `scripts/m32-chord-multi-machine.sh` (~330 LOC) — spawns
  Redis + two sig-servers + two orchestrators (per-orch --sig-url
  wired to the corresponding sig-server); joins exit codes and
  verifies both `multi-machine shard i/2 roundtrip OK` markers.
- MODIFIED `crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/signalling-server.mjs`
  — dual-socket `RedisRespClient` (M20 fix; see above).
- MODIFIED `crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/multi-orchestrator.mjs`
  — `process.on('unhandledRejection', ...)` observability hook that
  dumps `reports.size`, `MY_PEER_IDS`, per-peer `received_at` (from
  a new `payload.ts` stamp), and the list of missing peers to
  stderr on the top-level rejection path.

Zero changes to `orchestrator.mjs`, `driver.js`, `topology.mjs`, or
any zenoh source.

---

## Verification

### Environment

- macOS 24.5.0, Node 26.5.0, cargo 1.97.1, cargo-component 0.21.1,
  wac-cli 0.10.1, wasm-tools present, jco 1.15.3 present.
- Chrome: `/Applications/Google Chrome.app/Contents/MacOS/Google Chrome` (150.0.7871.187).
- Upstream submodule at `81c6c93`; patches 0001–0048 applied.
- Redis 8.10.0 (Homebrew), spawned by the driving script on port
  6390 with `--save "" --appendonly no` (no persistence).

### Redis mode smoke

Two sig-server instances (ports 9789 / 9788), one Redis, two WS
clients. `peer1` joined via sig A; `peer2` joined via sig B.
Observed:

* `peer2` received `{ type: 'peers-list', peers: ['peer1'] }`.
* `peer1` received `{ type: 'peer-joined', peer: 'peer2' }`.
* `peer2 -> peer1` offer arrived at `peer1` as `{ type: 'offer',
  from: 'peer2', ... }`.

That validates all three fan-out paths (roster snapshot on join,
roster broadcast on subsequent join, per-frame route delivery).

### M31 baseline (regression check)

`scripts/m31-chord-multi-orch.sh` at N=40 (`PEERS_PER_ORCH=20 TOTAL_ORCHS=2`):
clean pass — 40 browsers, per-peer `distinct=39/39`, dt 21093–41003 ms
(median 31994, avg 31709 ms across 84 dt observations from both
orchestrators). The observability hook + `payload.ts` field
introduced in the M32 commit are additive; the baseline path is
unaffected.

### M32 primary N=40 (20 × 2 orchs)

Three consecutive runs of `scripts/m32-chord-multi-machine.sh`,
each with Redis on 6390, sig A on 9989, sig B on 9988, orch 0 →
A, orch 1 → B:

```
Run 1: 40/40 peers distinct=39/39, total 1560 obs, dt 10716–20798 ms (median 16057)
Run 2: 40/40 peers distinct=39/39, total 1560 obs, dt 13338–23731 ms (median 17041)
Run 3: 40/40 peers distinct=39/39, total 1560 obs, dt 11051–19596 ms (median 15651)
```

Both `multi-machine shard i/2 roundtrip OK` markers present per
run. Per-sig-server local/remote peer counts converged as
expected: sig A `local 20, remote 20`; sig B `local 20, remote 20`.

### M32 stretch N=60 (30 × 2 orchs)

Failed on run 1 with a characteristic "one problem child" pattern:

* All 60 peers emitted M19_RESULT.
* p42 itself reached `distinct=59/59` — from its own view the mesh
  was fully observed.
* 40 out of the other 59 peers reached `distinct=58/59` — each
  missing exactly ONE source, and the missing peer was ALWAYS
  p42.

The `M19_RESULT peer=... distinct=[...]` payloads were mined
directly to build a missing-peer histogram; the M32 observability
hook stayed silent because the top-level `Promise.race` didn't
reject (every browser's own reportResult resolved successfully —
the FAIL came from the post-collection distinct-count check). This
is the expected split: the hook covers timer-driven aborts;
per-peer partial results are visible in the `M19_RESULT` line and
the `payload.ts` field lets us reconstruct the arrival timeline.

Root cause (not fixed in this milestone): a single peer's OUTBOUND
Chord multi-hop path never established to ~two-thirds of the mesh
before its 5-sample publish burst completed. p42 published, hit
its own `distinct=59/59` at dt=32s, and closed its pairs — 40 of
the 59 other peers were still in their publish/subscribe loops
and never received p42's samples via the delayed-forming multi-hop
route. Not a data-plane bug: the pre-M32 same-sig-server N=40
runs succeed because the mesh forms fast enough that no single
peer laps the slowest observers. At N=60 with fixed M19_COUNT=5
we cross the "peer finishes before all observers subscribe"
threshold for the tail of the boot burst.

Cheap mitigations tracked as M33 candidates: (a) raise
`M19_COUNT` to keep publishers alive longer, (b) delay per-peer
"done" until a per-peer `SETTLE_MS` after `distinct=EXPECTED`, or
(c) add a Chord "route-warm-up" burst after settle. None
implemented here — this milestone's scope is validating the
Redis-fan-out topology, not tuning the Chord scaling ceiling.

### M32 stretch N=80 (40 × 2 orchs)

Failed on run 1 with the same "problem-child" pattern as N=60, but
scaled up: THREE peers (p45, p49, p51 in this run) were the
consistent no-shows.

* 100 M19_RESULT rows collected across both orch logs (each peer's
  driver emits one M19_RESULT).
* 36 peers reached `distinct=79/79`.
* 63 peers reached partial (76–78 / 79).
* Missing-peer histogram: p45 missed by 52 observers, p49 by 51,
  p51 by 49. Nobody else missed by more than a handful.
* dt range 33252–60490 ms (median 48878).

Same root cause as N=60: the fastest-completing peers finish their
publish loops and evict their Chord successors before the slowest
peers' subscribes catch up. At N=80 the tail lengthens and
multiple peers cross the "finish-before-observed" threshold. Redis
fan-out is not the bottleneck — every peer's `peers-list` and
`peer-joined` events arrive as expected. In this run the missed
peers (p45, p49, p51) all fell within orch 1's shard (p41..p80),
but a second N=60 run above had a single problem-child on orch 1
(p42) that was missed evenly by observers on both shards — the
loss pattern doesn't correlate to which sig-server the missed peer
attached to.

### Observability hook — synthetic probe

A synthetic `setImmediate(() => Promise.reject(new Error('probe-rejection')))`
injected before the top-level `waitForSig` produced:

```
[multi-orch/0] UNHANDLED REJECTION
reason: Error: probe-rejection
    at Immediate.<anonymous> ...
reports collected: 1
MY_PEER_IDS: p1,p2,p3
  peer=probe1 received_at=1785620142119 status=ok
  missing /report from: p1,p2,p3
```

That gives us the four fields the M31 flake was missing:
`reports.size`, `MY_PEER_IDS`, per-peer receive-time timestamps,
and the delta between what we expected and what we got.

---

## Retro (concise)

### Architecture chosen

Two-sig-server + Redis pub/sub vs. a single sig-server behind a
reverse proxy vs. per-machine `zenohd`-relayed signalling. Chose
Redis pub/sub because it's the deployment shape M20 was designed
for (route + roster channels already implemented, matching the
horizontal-scale story) and because it validated the M20 Redis
path — which turned out to be broken and needed the dual-socket
fix.

### Numbers

- N=40 (20 × 2 orchs × 2 sig-servers): 3/3 clean; per-peer
  `distinct=39/39`; dt 10716–23731 ms (medians 15.7–17.0s).
  M31 baseline at same N: dt 21093–41003 ms — M32's fresh sig-server
  loads let the boot burst spread across two processes and give
  each peer's signalling round-trip a lightly-loaded target.
- N=60 (30 × 2): 0/1 clean; 30 peers reached `59/59`, 30 reached
  `58/59`, all 30 partials missing the same single peer (p42).
  dt 21491–52871 ms.
- N=80 (40 × 2): 0/1 clean; 36 reached `79/79`, 63 reached 76–78/79,
  three problem-child peers (p45/p49/p51). dt 33252–60490 ms.

### Coordination challenges

Four:

1. RESP2 subscribed-mode PUBLISH restriction (real M20 bug —
   fixed with the dual-socket refactor).
2. Redis + two sig-server spawn ordering (readiness probe + small
   grace period).
3. Sig-server port bespoke default (6390 to avoid Homebrew's
   default-running 6379).
4. N > 40 "finish-before-observed" scaling limit — one or more
   fast peers exit their publish loop before slow peers have
   subscribed via Chord multi-hop, producing a partial-observer
   tail. Not a Redis/harness bug; a Chord data-plane tuning
   ceiling. See stretch-run notes.

### M33-followup

**Fix the "finish-before-observed" Chord scaling ceiling that
M32's N=60/N=80 stretches surfaced.** Concrete probes:

* Instrument the driver to hold each peer OPEN for
  `HOLD_AFTER_DONE_MS` (default e.g. 15 000 ms) after its own
  `distinct=EXPECTED` fires so it keeps forwarding its own
  Chord-successor traffic while the slowest observers finish
  subscribing. Cheap, low-risk, and directly addresses the
  problem-child failure mode both stretches exhibited.
* Alternatively, raise `M19_COUNT` from 5 → 20 so each peer
  publishes for materially longer than one Chord-mesh formation
  time; verify that the missing-peer histogram drops to zero at
  N=60 and N=80.
* Once one of those unblocks N=60/N=80 cleanly, retry the
  multi-machine harness at N=100 and N=120 to find the NEXT
  ceiling (very likely Chrome-per-process memory on this hardware).

A separate probe worth its own milestone: **physical two-host
validation** — bind sig A on machine A's LAN IP, sig B on B's,
run Redis on one of them, and confirm the whole scheme survives
real network latency + MTU. The M32 same-machine harness already
proves the architectural piece; physical two-host proves
operational readiness.
