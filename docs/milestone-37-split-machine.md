---
milestone: M37-split-machine
date: 2026-08-02
topic: mesh
status: design-landed
patches:
scripts:
  - scripts/m37-split-shard.sh
  - scripts/m37-split-n100-e2e.sh
examples:
prerequisite_milestones:
  - M32-multi-machine
  - M34-redis-manifest
  - M35-chord-fragmentation
  - M36-chord-verify
followup_milestones:
summary: |
  Design + infrastructure for the split-machine harness M36-chord-
  verify's followup called for. Two shell scripts land: a
  per-machine one-shard launcher (`m37-split-shard.sh`) that spawns
  its own sig-server + orchestrator against a shared Redis and waits
  on a cross-machine barrier before starting, and a same-machine
  composition (`m37-split-n100-e2e.sh`) that exercises the wiring
  end-to-end without a second host. The signalling-server grew a
  `SIG_ANNOUNCE_HOST` env-var so bind interface (`SIG_HOST`) and
  the address published into the Redis manifest can differ — the
  operational shape a genuine LAN-split deployment needs. **No live
  N-run verification landed** — the physical constraint the task
  authorized as the fallback (single 32 GB M2 Max, no Docker, no
  cgroups on macOS, no second physical machine available) means
  verification is deferred to M38 maintainer runs. This doc
  captures the exact runbook.
---
# Milestone 37 — split-machine: harness design + infrastructure for M38 maintainer verification

Status: **design landed, live verification deferred**. Scripts,
env-var wiring, and Redis-manifest cross-machine coordination all
land here. The N ≥ 60 numbers M36-chord-verify's M37-followup
called for require infrastructure this iteration did not have
(second physical machine, or Linux container/cgroup-based memory
partition). Doc records the exact runbook so an M38 maintainer with
that infrastructure can verify with a single script invocation per
machine.

## Payoff

Closes the gap M36-chord-verify identified explicitly:

> **Split-machine harness for N ≥ 60 verification.** M35's own
> M36-followup already recommended this; M36 supplies the empirical
> evidence that same-machine is the constraint at N ≥ 60 post-M35,
> not at N ≥ 100 as the M35 doc predicted.

With M37's shard-launcher, an operator with two physical machines
on the same LAN can invoke `bash scripts/m37-split-shard.sh` with
matching env-vars on each machine and get a deterministic 0/nonzero
exit + per-peer `distinct=(N-1)/(N-1)` verification. The
`SIG_ANNOUNCE_HOST` addition means the sig-server's manifest entry
in Redis points at the routable LAN IP so the peer machine's
orchestrator can dial it without any pre-agreed host mapping.

## Architecture chosen and why

### Option evaluated: real split-machine (chosen — for M38 runs)

Two physical machines on the same LAN. Machine A hosts Redis and
runs shard 0's sig-server + orchestrator. Machine B connects to A's
Redis and runs shard 1's sig-server + orchestrator. Chromium
subprocess RAM lives entirely in each machine's own address space
(no cross-host paging), which is the point.

**Why:** every other option shares one physical RAM pool with the
same 32 GB ceiling M36 identified — the constraint is not
orchestrator-process count, it is total concurrent Chromium
subprocess memory. Splitting the shard logic across two orchs on
one host does not halve that.

### Option evaluated: Docker containers (rejected on this host)

Docker Desktop was not installed on the M2 Max harness host and is
non-trivial to install remotely. Even with Docker present, Docker
Desktop on macOS runs a Linux VM whose RAM comes out of the host's
32 GB — putting all Chromium subprocesses inside one Linux VM does
not help, and running two Linux VMs each with Chromium adds
Docker's Rosetta 2 emulation overhead on Chromium's Intel-only jco
path or requires arm64 Chromium images with WebRTC support (which
were not immediately available). Retained as an option only for CI
hosts that already have Docker + a Chromium arm64/amd64 image
in-cache.

### Option evaluated: cgroups memory partition (rejected — macOS)

cgroups is Linux-specific. macOS has no equivalent kernel-enforced
memory ceiling for a process group. `launchctl limit` /
`ulimit -m` are advisory and Chromium ignores them. Retained as a
notional option for a Linux CI host, where two `systemd-run
--scope --property MemoryMax=12G` invocations could each run one
shard-launcher.

### Option evaluated: QEMU VM (rejected — same-host RAM)

`qemu-system-aarch64` is present but a QEMU-hosted Chromium adds
significant overhead (virtual-device translation, no host-GPU
acceleration for the wasm+webrtc path) AND its guest RAM comes out
of host RAM. Net: worse than same-machine, not better.

**Conclusion:** on this M2 Max 32 GB host with only same-machine
tools available, none of the options M36's followup enumerated can
demonstrate N ≥ 60. The task explicitly authorized landing design
+ infrastructure + documenting the setup requirements as the
fallback ("If real split-machine + Docker + cgroups all prove
impractical, land the design + infrastructure + document the
specific setup requirements for M38 maintainer runs"). This
milestone takes that fallback.

## What landed

### `scripts/m37-split-shard.sh` — per-machine one-shard launcher

Composable unit for a real split-machine deployment. Takes six
required env-vars (`SHARD_INDEX`, `TOTAL_SHARDS`, `PEERS_PER_SHARD`,
`SHARED_TOKEN`, `SIG_MANIFEST_REDIS_KEY`, and one of `REDIS_URL` or
`SPAWN_REDIS=1`), plus every M19/M36 tunable as an optional
override.

Six steps: preflight → Redis (host or connect) → patch canary →
wasm build (SKIP_BUILD=1 for warm targets) → sig-server spawn with
Redis-manifest publish → cross-shard barrier → orchestrator spawn.
Exits 0 iff its local orchestrator emits
`multi-machine shard <i>/<N> roundtrip OK` and its browsers each
observe `distinct=(N-1)/(N-1)`.

The barrier is the crucial primitive: after each shard's
sig-server registers its Redis-manifest entry, the launcher polls
`redis-cli --scan --pattern manifest:<key>:*` until it sees all
`TOTAL_SHARDS` entries. Only then does the local orchestrator
start. That guarantees no shard's browsers try to reach a peer
shard whose sig-server has not published its ws:// URL yet — the
race M32-multi-machine's `sleep 0.5` compensated for on
same-machine and would be silent on cross-machine.

### `scripts/m37-split-n100-e2e.sh` — same-machine sanity harness

Invokes `m37-split-shard.sh` twice on the local host against one
shared local Redis. Shard 0 spawns Redis (`SPAWN_REDIS=1`), shard 1
joins via `REDIS_URL=redis://127.0.0.1:6390`. Both bind on
127.0.0.1.

This is a **wiring test only**. Same-machine N=100 will fail past
the M36 RAM ceiling regardless of shard-launcher split — this
script's value is exercising the Redis-manifest barrier +
cross-launcher shard-URL discovery + shard-slot CDP-port math on
one host. Small-N smoke via `M37_SANITY_N=<N>` env-var override.

### `crates/.../signalling-server.mjs` — `SIG_ANNOUNCE_HOST`

New env-var (default: `SIG_HOST`). Controls the host baked into
the wsUrl the sig-server publishes to (a) the `/status` JSON,
(b) the filesystem manifest (M33), and (c) the Redis manifest
(M34). Bind host stays governed by `SIG_HOST`. The `bindHost` key
in the manifest entry preserves the underlying bind interface for
debugging.

For a real cross-machine deployment:

```
# machine A (10.0.0.5):
SIG_HOST=0.0.0.0          # accept from B's interface too
SIG_ANNOUNCE_HOST=10.0.0.5 # what B's driver receives via Redis

# machine B (10.0.0.6):
SIG_HOST=0.0.0.0
SIG_ANNOUNCE_HOST=10.0.0.6
```

Unset `SIG_ANNOUNCE_HOST` = byte-identical M32/M33/M34/M36
behaviour.

## Runbook for M38 maintainer verification

### Prerequisites (both machines)

* macOS or Linux with `cargo` / `cargo-component` / `wasm-tools` /
  `wac-cli` / `jco` / `node >= 22` / `redis-cli` + `redis-server` /
  Chromium at `$CHROME_BINARY`.
* Repo checkout with `upstream/zenoh` submodule initialised and
  patches 0001..0049 applied (M36-chord-verify's env-tunables and
  the M35 fingertip fix are load-bearing here).
* Same LAN, direct IP reachability (no NAT between them). ICE
  needs `default_public_interface_only` (already the Chromium
  arg in `multi-machine-orchestrator.mjs`).

### Machine A (Redis host + shard 0)

```
env SHARD_INDEX=0 \
    TOTAL_SHARDS=2 \
    PEERS_PER_SHARD=50 \
    SHARED_TOKEN=$(uuidgen) \
    SIG_MANIFEST_REDIS_KEY="m37-n100-$(date +%s)" \
    SPAWN_REDIS=1 \
    REDIS_BIND=0.0.0.0 \
    REDIS_PORT=6390 \
    SIG_HOST=0.0.0.0 \
    SIG_ANNOUNCE_HOST=<A's LAN IP, e.g. 10.0.0.5> \
    bash scripts/m37-split-shard.sh
```

Note the shared values (SHARED_TOKEN, SIG_MANIFEST_REDIS_KEY) —
share them with machine B out-of-band (paste, ansible, whatever).

### Machine B (shard 1)

```
env SHARD_INDEX=1 \
    TOTAL_SHARDS=2 \
    PEERS_PER_SHARD=50 \
    SHARED_TOKEN=<same as A> \
    SIG_MANIFEST_REDIS_KEY=<same as A> \
    REDIS_URL=redis://<A's LAN IP>:6390 \
    SIG_HOST=0.0.0.0 \
    SIG_ANNOUNCE_HOST=<B's LAN IP, e.g. 10.0.0.6> \
    bash scripts/m37-split-shard.sh
```

Both processes should exit 0 within the 60-min budget.
`multi-machine shard 0/2 roundtrip OK` (or `1/2`) on the tail of
each log is the success marker.

### N ladder for M38

Same env-vars as above with `PEERS_PER_SHARD` varied:

| N     | PEERS_PER_SHARD | Notes                                            |
| ----- | --------------- | ------------------------------------------------ |
| 60    | 30              | M36 same-machine partial confirmed; split should |
|       |                 | clear 3/3. Baseline sanity.                      |
| 100   | 50              | The M36 same-machine failure mode. Should clear  |
|       |                 | cleanly under split.                             |
| 120   | 60              | Bracket the next ceiling.                        |
| 150   | 75              | M36's pre-baked script (m36-chord-n150-e2e.sh)   |
|       |                 | can also be run per shard by exporting its       |
|       |                 | timeout knobs and calling m37-split-shard.sh.    |
| 200   | 100             | Predicted next ceiling: sig-server pmessage rate |
|       |                 | or the wasm session.open budget under sustained  |
|       |                 | ~14-DC-per-peer boot burst.                      |

Target `distinct=(N-1)/(N-1)` per peer, per M36's N=60
partial-run data-point (10 of 60 peers that completed each
observed 59/59 with dt 8-18 s).

### Diagnostic tells to watch during a real run

Cribbed from M32/M36 experience — these are the failure signatures
to distinguish "algorithm bug" from "hardware constraint":

* **Redis manifest barrier stall** — one machine sits at
  `barrier: 1/2` indefinitely. Root cause: the peer machine's
  sig-server did not register. Check the peer's
  `signalling-server-orch-<i>.log` for bind/listen errors and
  confirm `SIG_ANNOUNCE_HOST` is the machine's LAN-visible IP.
* **`session.open timed out after Nms`** — pair-open budget too
  tight. Raise `M19_PAIR_OPEN_TIMEOUT_MS` (M36 tunable). Default
  is 300s at N=100+.
* **`Network service crashed or was terminated`** on Chromium
  stderr — RAM ceiling was hit despite split. Reduce
  `PEERS_PER_SHARD` on that host or move to a bigger host.
* **`M19_RESULT ... distinct=Y/EXPECTED` with Y < EXPECTED** — the
  algorithmic-fragmentation signature. Would be a genuine M35/M37
  regression. NOT observed in any post-M35 run to date; the M36
  N=60 partial-run had 10/10 completing peers at `Y = EXPECTED`.

## Verification numbers

### Landed this milestone

* Both scripts pass `bash -n` syntax check.
* `signalling-server.mjs` passes `node --check`.
* Redis URL parsing (Node URL class) validated against
  `redis://:pw@10.0.0.5:6390`, `redis://10.0.0.5`,
  `redis://localhost:6379/2` — all resolve to `<host>:<port|6379>`.
* Env-var precedence matches M32/M33/M34/M36: unset
  `SIG_ANNOUNCE_HOST` yields the M32-identical manifest entry.

### NOT landed this milestone (deferred to M38)

* N=60 split-machine live run (target: 3/3 clean).
* N=100 split-machine live run (target: 3/3 clean).
* N=120 / N=150 / N=200 split-machine live runs (bracket the
  next ceiling).

### Baselines not touched

* `scripts/m19-webrtc-mesh-e2e.sh` (N=3) — unaffected; single-
  sig-server code path.
* `scripts/m11-cross-session-e2e.sh` (N=25) — unaffected.
* `scripts/m32-chord-multi-machine.sh` — unaffected; M37 adds a
  parallel launcher rather than replacing M32.
* `scripts/m34-chord-redis-manifest-e2e.sh` — unaffected; the
  M34 script wires N sig-servers + orchestrators inside one shell
  script, which M37's per-machine launcher decomposes.

## Files added / modified

* NEW `scripts/m37-split-shard.sh` — per-machine one-shard launcher.
* NEW `scripts/m37-split-n100-e2e.sh` — same-machine wiring sanity.
* NEW `docs/milestone-37-split-machine.md` — this file.
* MODIFIED
  `crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/signalling-server.mjs`
  — added `SIG_ANNOUNCE_HOST` env-var + `bindHost` manifest field;
  unset value preserves prior behaviour.

Zero upstream Zenoh diff. Zero wasm regen. Zero wrapper API
change. Zero orchestrator or driver-side change (the orchestrator
already discovers via Redis by shard-id — that path landed at
M34).

## Coordination challenges hit (design phase)

1. **Same-machine simulation vs. real split-machine.** The natural
   temptation is to build a same-machine harness that "just works"
   at N=100 — but M36's finding was that same-machine RAM is the
   ceiling irrespective of shard count. The M37 sanity script
   documents this loudly in its docstring and refuses to advertise
   itself as verification. The composable primitive
   (`m37-split-shard.sh`) is the one that matters; the sanity
   script exercises it.

2. **Bind host vs. announce host asymmetry.** A cross-machine
   deployment bound on 127.0.0.1 is useless — the peer machine
   can't reach it. Bound on 0.0.0.0 with the manifest wsUrl
   published as `ws://0.0.0.0:<port>` is worse — the driver on
   the peer machine will `new WebSocket("ws://0.0.0.0:...")`
   which resolves to loopback on the peer machine. The
   `SIG_ANNOUNCE_HOST` split makes the bind interface flexible
   without breaking the announced URL.

3. **Barrier semantics vs. M32's fixed `sleep 0.5`.** M32
   sidestepped the cross-shard-startup race with a 500 ms sleep
   before spawning orchestrators. On same-machine that is fine —
   both sig-servers are up in a few tens of ms. On cross-machine
   the far-side sig-server can be tens of seconds late (network
   latency + build cost differences). M37's barrier polls the
   Redis manifest key-count until it sees `TOTAL_SHARDS` entries
   or the `BARRIER_TIMEOUT_S` deadline (default 15 min) fires.

## M38-followup

**Live split-machine N-ladder verification.** Take the runbook
above to two physical machines, work the N=60 → N=100 → N=120 →
N=150 → N=200 ladder, and record per-peer `distinct=(N-1)/(N-1)`
+ dt distributions. Expected next ceiling at N ≈ 200 is sig-server
pmessage rate (Redis pub/sub fan-out cost climbs with
`N × routes_per_second`); if it lands there, M38's own followup
would be sig-server side sharding or Redis Cluster.

Concrete next steps for M38:

1. Identify a maintainer with two hosts on the same LAN (or a
   Linux host with `systemd-run --property MemoryMax=` available
   for cgroup partitioning as a cheaper alternative).
2. Run the N=60 rung first (both hosts, `PEERS_PER_SHARD=30`).
   Confirm 3/3 clean before progressing.
3. Push to N=100, N=120, N=150, N=200 rungs, recording per-run
   RSS + Chromium subprocess counts on each host.
4. If N=200 fails at either host's local RAM ceiling, add a third
   machine + set `TOTAL_SHARDS=3` (the launcher already supports
   this).
5. If N=200 fails at sig-server Redis fan-out, land a followup
   that either shards the `sig:mesh:route:<token>` channel by
   shard-id or moves to Redis Cluster.
