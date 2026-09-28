---
milestone: M33-manifest
date: 2026-08-01
topic: mesh
status: shipped
patches:
scripts:
  - scripts/m33-chord-n-shard-e2e.sh
examples:
prerequisite_milestones:
  - M32-sigport-fix
  - M32-multi-machine
followup_milestones:
summary: |
  Per-shard sig-server manifest for N-shard harnesses — sig-server now
  supports ephemeral-port mode and publishes coordinates into
  `$SIG_SOCK_DIR/manifest.json` keyed by `shardId`; drivers discover ws://
  URLs via manifest lookup instead of hardcoded ports.
---
# Milestone 33-manifest — Per-shard sig-server manifest for N-shard harnesses

Status: **shipped**. The signalling server now supports an ephemeral-
port mode (`SIG_PORT=0` or `SIG_EPHEMERAL_PORT=1`) in which the
kernel picks a free port at bind time, and every sig-server publishes
its coordinates into `$SIG_SOCK_DIR/manifest.json` under a stable
`shardId` key. A new `GET /status` endpoint exposes the same JSON
over HTTP, giving drivers a shard-first discovery path that does not
depend on the sockdir convention. Fixed-port mode (M32) is preserved
byte-for-byte; the manifest is a superset that fixed-port sig-servers
also populate on startup and clean up on shutdown.

M32-multi-machine's two-sig-server driver has been rewired to
discover ws:// URLs via manifest lookup (keyed by `orch-0` /
`orch-1`) instead of the hardcoded `M32_SIG_A_PORT` / `M32_SIG_B_PORT`
constants; it works in both fixed-port (default) and ephemeral mode
(`SIG_EPHEMERAL_PORT=1`). A new `scripts/m33-chord-n-shard-e2e.sh`
demonstrates the same wiring at arbitrary `TOTAL_ORCHS` — N sig-
servers on kernel-assigned ports, N orchestrators reading the
manifest to resolve their per-shard URLs.

---

## The problem this unlocks

M32-sigport-fix's landing doc flagged the constraint plainly:

> A contended shared port is a better failure signal than an
> invisible per-run port … Option B is still the right long-term move
> for multi-machine harnesses (M33+ probably wants per-shard sig-
> servers on distinct ports discovered via a manifest).

M32's own driving script (`scripts/m32-chord-multi-machine.sh`)
hardcodes exactly two ports (9989 and 9988). Extending it to a third,
fourth, or eighth sig-server on the same machine forces the operator
to invent more port numbers and thread them through every driver.
Across two or three machines the port-space coordination stops being
a hardship and becomes an active source of bugs — two operators
concurrently pick 9987 and one silently joins the other's mesh.

The manifest replaces "operator agrees on ports" with "operator
agrees on a directory". Every sig-server pointed at the same
`SIG_SOCK_DIR` publishes its coordinates into `manifest.json` under
a caller-chosen `shardId`; every driver reads the manifest to
resolve URLs by shard. Ports become an implementation detail.

---

## Manifest schema

`$SIG_SOCK_DIR/manifest.json`:

```json
{
  "sigServers": [
    {
      "shardId": "orch-0",
      "host": "127.0.0.1",
      "port": 57401,
      "pid": 12345,
      "wsUrl": "ws://127.0.0.1:57401",
      "pidfilePath": "/tmp/.../zenoh-wasm-sig-server-57401.pid",
      "startedAt": "2026-08-01T22:57:24.597Z",
      "instance": "inst-A"
    }
  ]
}
```

Fields:

* `shardId` — caller-chosen unique key. Drivers look this up.
  Defaults to `sig-<instance>` when `SIG_SHARD_ID` is unset so
  concurrent sig-servers with no operator input still get distinct
  keys via the random `SIG_INSTANCE_ID`.
* `host` / `port` — the bind address; `port` is the *actual* bound
  port (post-`address().port`), i.e. the kernel-assigned one in
  ephemeral mode.
* `pid` / `pidfilePath` — the sig-server process's PID and the M32
  pidfile path. Drivers can use either for the M32 ownership check.
* `wsUrl` — `ws://` or `wss://` (TLS on when `SIG_TLS_KEY`+
  `SIG_TLS_CERT` are set) followed by `host:port`. This is what
  orchestrators pass as `--sig-url`.
* `startedAt` — ISO-8601 bind timestamp, useful for correlating log
  streams across concurrent runs.
* `instance` — the sig-server's `SIG_INSTANCE_ID` (Redis pub/sub
  correlator).

### Concurrency model

Concurrent sig-server startups against the same `SIG_SOCK_DIR` race
for a lockfile at `<manifest>.lock`. Acquisition uses `O_EXCL` open
semantics (Node's `fs.writeFileSync(..., { flag: 'wx' })`) with a
25 ms async backoff, capped at 200 attempts (~5 s). Stale locks
(holder PID not alive) are cleaned and retried automatically. Each
holder does a full read-modify-write with GC of dead-PID entries.

The 6-way concurrent stress test in the verification section below
lands all six entries with no drops. If lock acquisition were to
fail entirely, the sig-server logs a WARN and continues without a
manifest entry — the pidfile still gives drivers a fallback
discovery path, so `startup never blocks on manifest availability`.

### GC

Every writer that acquires the lock filters out entries whose `pid`
is no longer alive (`kill -0`). This is the recovery path when a
sig-server crashes without running its shutdown handler: the next
startup or clean shutdown collects the phantom entry. The 'exit'-
hook `removeFromManifestSync` fallback also runs the GC pass so a
racing shutdown that lost the async lock still leaves the manifest
consistent with the OS PID table.

---

## Ephemeral-port mode

`SIG_PORT=0` (or `SIG_EPHEMERAL_PORT=1`) asks the kernel to assign
a free ephemeral port. Startup flow changes as follows:

* `claimPidfile()` is a no-op (nothing to collide with pre-listen).
* `listen(0, HOST, ...)` returns and `httpServer.address().port` is
  the assigned port.
* `PIDFILE` is finalized against the actual port
  (`zenoh-wasm-sig-server-<port>.pid`) and `writePidfile()` runs as
  in M32.
* `updateManifest()` publishes the entry with `wsUrl` reflecting
  the assigned port.

The rest of the sig-server (WS upgrade, JWT gate, Redis pub/sub,
peer-left debounce, etc.) is unchanged.

Fixed-port mode still writes the manifest entry so drivers can use
the same discovery path regardless. The pidfile-based collision
detection from M32-sigport-fix runs verbatim in fixed-port mode.

---

## `/status` endpoint

Every sig-server serves `GET /status` returning the manifest entry
plus a `peerCount` (local live-peer sum across all tokens) and
booleans for TLS / JWT / Redis. The endpoint is intentionally
independent of the sockdir convention — any HTTP client that knows
the sig-server's URL can query its ownership + shard identity
without needing filesystem access to `SIG_SOCK_DIR`. Example:

```
$ curl -s http://127.0.0.1:57401/status
{"shardId":"orch-0","host":"127.0.0.1","port":57401,"pid":12345,
 "pidfilePath":"/tmp/.../zenoh-wasm-sig-server-57401.pid",
 "wsUrl":"ws://127.0.0.1:57401","startedAt":"2026-08-01T22:57:24.597Z",
 "instance":"inst-A","peerCount":0,"tls":false,"jwt":false,"redis":false}
```

`peerCount` counts only LOCAL peers on this sig-server; cross-
instance peers seen via Redis roster fan-out are not tallied here
(they belong to their originating sig-server's count). For a full
mesh census, aggregate `peerCount` across all `/status` responses
in the manifest.

---

## Driver changes

### `scripts/m32-chord-multi-machine.sh`

* New `SIG_EPHEMERAL_PORT` env knob (default `0`); when `1` both
  sig-servers pass `SIG_PORT=0`.
* Sig-servers now spawn with `SIG_SHARD_ID=orch-0` / `orch-1` so the
  manifest keys are stable.
* Ready gate switched from per-port `curl http://.../` polling to
  waiting for `manifest.json` to name both shards.
* Orchestrator `--sig-url` values are resolved from the manifest,
  not the historical `M32_SIG_A_PORT` / `M32_SIG_B_PORT` constants.

Fixed-port default behaviour is unchanged (same ports, same URLs);
the manifest just becomes the source of truth. Ephemeral mode is a
single env flip.

### `scripts/m33-chord-n-shard-e2e.sh` (new)

Generalises the M32 driver to arbitrary `TOTAL_ORCHS`:

* Spawns `TOTAL_ORCHS` sig-servers with `SIG_PORT=0` and
  `SIG_SHARD_ID=orch-<i>`.
* Awaits the manifest to name every shard.
* Runs a `/status` probe against every shard's URL and asserts the
  returned `shardId` matches the manifest entry (end-to-end proof
  that the endpoint is live and correctly identified).
* Reads the manifest to spawn each orchestrator against its shard's
  URL.

Default `TOTAL_ORCHS=3 × PEERS_PER_ORCH=5 = N=15` keeps the wall-
clock modest for local iteration; the same script scales to any N
the machine can host.

---

## Backward compatibility

* Fixed-port sig-servers keep their M32 pidfile at
  `<SIG_SOCK_DIR>/zenoh-wasm-sig-server-<port>.pid` and honour
  `SIG_STRICT_PORT` / the pre-listen collision check exactly as
  before. Drivers that read the pidfile (`orchestrator.mjs`,
  `scripts/m31-chord-multi-orch.sh`) still work byte-for-byte.
* `SIG_SHARD_ID` is optional — the default (`sig-<instance>`) is
  unique per process, so a legacy caller that never touches it
  still lands a valid manifest entry.
* The `/status` endpoint is a new route that doesn't shadow the
  existing `/` info-dump path.
* The manifest file lives at a new path (`manifest.json` alongside
  the pidfiles); no existing consumer parses that path.

---

## Verification

### Smoke tests (scratchpad)

* **Single-instance ephemeral bind** — one sig-server with
  `SIG_PORT=0`, `SIG_SHARD_ID=shard-A`. Manifest gains one entry
  with a non-zero port; `curl /status` returns matching JSON;
  pidfile at `zenoh-wasm-sig-server-<port>.pid` names the child
  PID. SIGTERM clears both files.
* **Two concurrent ephemeral binds** — sig-servers A and B against
  the same sockdir, distinct `SIG_SHARD_ID`. Manifest ends with
  two entries, distinct ports, distinct PIDs. SIGTERM to A leaves
  only B's entry; SIGTERM to B empties the array.
* **6-way concurrent bind** — six sig-servers started in parallel
  against one sockdir; all six land in the manifest with distinct
  ports (the lock-based RMW resolves the race). After sending
  SIGTERM to all six PIDs, the manifest ends empty.
* **Fixed-port collision** — sig-server bound on 19989, then a
  second on the same port. Second exits 3 with the M32-sigport-fix
  diagnostic (`pidfile ... names live PID ... refusing to start`).
  Verifies the pidfile-based collision detection still fires under
  the manifest-writing code path.

### Baselines

Run against the milestone's changes:

Test                                                        | N   | Result
---                                                         | --- | ---
`scripts/m19-webrtc-mesh-e2e.sh` (N=3)                       | 3   | 6/6 (each of 3 peers observed 2 distinct)
`scripts/m32-chord-multi-machine.sh` (2×10, fixed-port)      | 20  | 20/20 (each of 20 peers observed 19 distinct)
`SIG_EPHEMERAL_PORT=1 scripts/m32-chord-multi-machine.sh` (2×10) | 20 | 20/20 (each of 20 peers observed 19 distinct, ports 64634+64635)
`scripts/m33-chord-n-shard-e2e.sh` (3×5, ephemeral)          | 15  | 15/15 (each of 15 peers observed 14 distinct, 3 ephemeral shards)

Each fixed-port run's sig-server log contains the M33 landing
banner (`shard=..., pidfile=..., manifest=...`) and the driver log
contains `sig-server pidfile owner verified (pid=...)` confirming
the M32-sigport-fix cross-check codepath still fires unchanged.
The ephemeral runs additionally show manifest URLs like
`ws://127.0.0.1:64634` (kernel-assigned), and the m33-n-shard
driver's `/status` probe against every shard returns the matching
`shardId` — proving both discovery paths work end-to-end.

An unrelated pre-existing leaked sig-server was found on port 9989
during the first m19 attempt of this milestone. The M32-sigport-fix
`verifySigOwnership` check surfaced it cleanly (pidfile PID vs
spawned child PID mismatch, exit 1); after killing the leaked PID
the baseline passed on the next attempt. This confirms the pidfile
verification chain is unaffected by the manifest additions.

---

## Files changed

* `crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/signalling-server.mjs`
  — ephemeral-port bind, manifest RMW with lockfile, `/status`
  endpoint, `SIG_SHARD_ID` env, `STARTED_AT`, shutdown ordering
  updated to remove the manifest entry with a bounded await
  (~200 LOC added).
* `scripts/m32-chord-multi-machine.sh` — `SIG_EPHEMERAL_PORT` knob,
  `SIG_SOCK_DIR` per-run default, manifest wait + URL resolution,
  drop hardcoded port passthrough (~60 LOC changed).
* `scripts/m33-chord-n-shard-e2e.sh` — new N-shard demo driver
  (~330 LOC).
* `docs/milestone-33-manifest.md` — this doc.

Zero upstream patch, zero wasm regen, zero wrapper API change.

---

## Retro

### Manifest schema decisions

Chose a single combined `manifest.json` over the "one file per
sig-server + driver globs" alternative flagged in the M33 scope
discipline. The combined file is easier for a driver to consume
(single `readFileSync`), and the lock-file-based RMW turned out to
be small enough (~50 LOC including GC) to land inside the LOC
budget. The GC-on-write pass makes stale entries self-heal so we
don't need a background reaper. `shardId` as the primary key
(rather than PID or port) was a deliberate choice — it's the key
that DRIVERS know at the time they need to look up a URL; PID and
port are consequences of the sig-server having started.

### Ephemeral-port implementation

The trickiest part was late-binding `PIDFILE`. Pre-M33 the pidfile
path was a top-level `const` computed against the requested port;
in ephemeral mode we can't know the port until `listen()` resolves.
Switched to `let` and populate post-listen; the pre-listen
`claimPidfile()` path becomes a no-op in ephemeral mode (there's
nothing to collide with when the kernel picks). The `httpServer.on(
'error')` EADDRINUSE diagnostic is unreachable in ephemeral mode
but stays wired for correctness in fixed-port mode. `BOUND_PORT` is
also `let` so `/status` and the manifest entry always see the
correct value.

### `/status` vs manifest.json trade-off

Both endpoints expose the same core data (shardId, host, port, pid,
pidfilePath, wsUrl, startedAt); the difference is discovery. A
driver that can read the filesystem (typical single-host harness)
uses `manifest.json` because one file read gets the full mesh
census. A remote driver (or a debugging session on another
machine) uses `/status` because it needs only the sig-server's URL
to interrogate ownership. `peerCount` is the one field that only
lives on `/status` — it changes constantly and would create
manifest write-amplification, so it was intentionally not mirrored.

### Verification results

All four scratchpad smokes above pass (single ephemeral, two
concurrent ephemeral, six-way concurrent, fixed-port collision).
The lock-based RMW under 6-way contention landed six distinct
entries with no drops; SIGTERM to all six PIDs left an empty
`sigServers` array. Fixed-port collision detection still exits 3
with the M32-sigport-fix diagnostic verbatim.

### M34-followup

**Cross-machine host discovery.** M33 solves port-space
coordination on a single host. Once the harness spans machines A
and B, the manifest still helps (shardId → wsUrl is
host-agnostic), but drivers on machine C need to know WHERE the
manifest lives. Options: (a) publish the manifest to Redis under a
per-run key so any Redis-connected driver can fetch it; (b) run a
tiny "manifest broker" HTTP service that machines POST their
sig-server entries to; (c) SSH-mount a shared filesystem. Option
(a) has the tightest fit with the M20 Redis dependency we already
require for multi-sig-server fan-out.
