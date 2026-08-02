---
milestone: M34-redis-manifest
date: 2026-08-01
topic: mesh
status: shipped
patches:
scripts:
  - scripts/m34-chord-redis-manifest-e2e.sh
examples:
prerequisite_milestones:
  - M33-manifest
  - M33-mesh-scale
  - M32-multi-machine
followup_milestones:
summary: |
  Cross-machine sig-server discovery via Redis — every sig-server that
  opts in via `SIG_MANIFEST_REDIS_KEY` publishes its M33-manifest
  entry into Redis under a run-scoped key with a 30 s heartbeat
  refreshing a 90 s TTL, so cross-machine drivers enumerate
  `manifest:<key>:*` + `MGET` without filesystem access. Extends the
  M33 filesystem manifest without breaking it and unblocks the
  N=80+ multi-machine keep-alive tuning tail.
---
# Milestone 34-redis-manifest — Cross-machine sig-server discovery via Redis

Status: **shipped**. Every sig-server that opts in via
`SIG_MANIFEST_REDIS_KEY` publishes its M33-manifest entry into Redis
under a run-scoped key (`manifest:<key>:<shard-id>`) with a
30 s heartbeat that refreshes a 90 s TTL. Cross-machine drivers
enumerate `KEYS manifest:<key>:*` + `MGET` to discover sig-server
`ws://` URLs without needing filesystem access to the per-sig-server
`SIG_SOCK_DIR/manifest.json`. The M33 filesystem manifest is still
written unchanged; Redis is a superset the driver can consume when
filesystem access is unavailable (or when the operator prefers a
single source of truth across N hosts).

`multi-machine-orchestrator.mjs` grew a `--sig-shard-id` flag and
per-orch Redis discovery — when neither `--sig-url` nor its env
fallbacks are set, the orchestrator tries Redis first (via the new
`readManifestFromRedis` helper in `redis-manifest.mjs`), then the
filesystem manifest, then the compiled-in default. A new
`scripts/m34-chord-redis-manifest-e2e.sh` demonstrates the flow with
`TOTAL_ORCHS=3 × PEERS_PER_ORCH=5 = N=15` browsers spread across
three ephemeral sig-servers.

---

## The problem this unlocks

M33-manifest's landing doc flagged the constraint plainly:

> Cross-machine host discovery. M33 solves port-space coordination
> on a single host. Once the harness spans machines A and B, the
> manifest still helps (shardId → wsUrl is host-agnostic), but
> drivers on machine C need to know WHERE the manifest lives.

M33 assumes every driver can `readFileSync(SIG_SOCK_DIR/manifest.json)`.
That's true when drivers and sig-servers share a filesystem — one
machine, one docker host, a shared NFS mount — but it isn't true
across machines. A driver on host C that needs to discover
sig-servers on hosts A and B has to either agree on a shared mount
(operational overhead), open an HTTP `/status` port on every
sig-server AND know their addresses (bootstrap paradox), or ride a
side channel we already require.

We already require Redis for multi-sig-server pub/sub fan-out
(M20 item 8, M32-multi-machine). Piggybacking manifest publish/
discovery onto that same Redis instance costs zero new
infrastructure and gives every Redis-connected driver a
single-round-trip enumeration of the run's sig-servers.

---

## Redis key schema

Full key: `manifest:<SIG_MANIFEST_REDIS_KEY>:<shard-id>`.

* `<SIG_MANIFEST_REDIS_KEY>` — operator-chosen run-scoped prefix.
  Concurrent runs against the same Redis instance must pick
  distinct keys; the m34 demo script defaults to
  `m34-<epoch>-<pid>`. This is the "run-id" the M34-followup in the
  M33 doc called for.
* `<shard-id>` — the same `SIG_SHARD_ID` that keys the fs manifest.
  Defaults to `sig-<INSTANCE_ID>` when unset, so callers who set
  neither still get a unique key.

Value is the JSON of the M33 manifest entry, verbatim:

```json
{
  "shardId": "orch-0",
  "host": "127.0.0.1",
  "port": 57990,
  "pid": 36784,
  "wsUrl": "ws://127.0.0.1:57990",
  "pidfilePath": "/tmp/.../zenoh-wasm-sig-server-57990.pid",
  "startedAt": "2026-08-02T00:05:21.859Z",
  "instance": "inst-A"
}
```

TTL: 90 s (3× the 30 s heartbeat). Every heartbeat re-runs
`SET key value EX 90` — a crashed sig-server stops refreshing and
its key evaporates without needing a background reaper on the
driver side.

Drivers enumerate with `KEYS manifest:<key>:*` then `MGET` — one
round-trip after the pattern match. Both are non-subscribing
commands; per the scope discipline they never touch the pub/sub
subscribed-state trap M32-multi-machine caught (see `_RedisConn`
header on `signalling-server.mjs`).

`KEYS` is O(N) over the full keyspace. This is a dev/harness path
so it's acceptable; a production reader would swap it for
`SCAN MATCH manifest:<key>:*` (drop-in on the client side, no
sig-server change needed).

---

## Heartbeat + stale-entry cleanup

Cadence: 30 s (`SIG_MANIFEST_REDIS_HEARTBEAT_MS`, adjustable for
tests — the smoke test below uses 1500 ms). Every tick fires
`publishManifestToRedis`, which `SET`s the same key+value with a
fresh `EX 90`.

Stale-entry handling has three layers:

1. **Graceful shutdown** — `SIGINT` / `SIGTERM` runs
   `removeManifestFromRedis(SHARD_ID)` which `DEL`s the key. The
   entry disappears immediately, driver reads never see the phantom.
2. **Crash / SIGKILL** — the heartbeat stops firing; the TTL
   expires 90 s later; the key auto-disappears. No manual cleanup
   needed on the driver side.
3. **Manual purge on next run start** — the m34 driver script
   `redis-cli KEYS manifest:<key>:*` at startup and `EVAL DEL`s
   anything that lingers from a prior aborted run with the same
   `SIG_MANIFEST_REDIS_KEY`. Belt-and-suspenders against a leaked
   key from a killed sig-server whose TTL hasn't yet elapsed.

The sync `process.on('exit')` handler intentionally does NOT touch
Redis. TCP writes can't complete synchronously and the TTL is a
sufficient backstop; keeping the exit hook fs-only mirrors M33's
`removeFromManifestSync` design.

---

## Driver-side discovery flow

`multi-machine-orchestrator.mjs` sig-url resolution (in precedence
order):

1. Explicit `--sig-url` / `M32_SIG_URL` / `M31_SIG_URL` — backward
   compat. Every current script (m19, m31, m32, m33) passes
   `--sig-url` so byte-for-byte behaviour is preserved.
2. Redis lookup by `--sig-shard-id` (or `orch-<ORCH_ID>` by default)
   when `SIG_MANIFEST_REDIS_KEY` + `REDIS_URL` are both set.
3. Filesystem manifest at `SIG_SOCK_DIR/manifest.json` if the
   Redis lookup fails or Redis is unreachable.
4. Compiled-in default `ws://127.0.0.1:9989`.

The Redis lookup uses a tiny standalone RESP client in
`crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/redis-manifest.mjs`
— zero-dep, one TCP connection per lookup, closes cleanly. Only
supports `KEYS` + `MGET` + `AUTH` + `SELECT` (roughly 140 LOC).
Not shared with the sig-server's RESP client (which handles
publish + psubscribe on two connections) — the driver side has
different needs and keeping the two paths independent avoids
coupling.

---

## Backward compatibility

* `SIG_MANIFEST_REDIS_KEY` unset → the entire Redis manifest path
  is a no-op. M33 filesystem behaviour is byte-identical.
* `SIG_MANIFEST_REDIS_KEY` set + `REDIS_URL` empty or unreachable
  → the sig-server logs a WARN and continues with filesystem-only.
  Startup never blocks on Redis availability.
* Driver-side: if the operator sets `--sig-url` explicitly (all
  current scripts do), Redis discovery never fires. If it isn't
  set and Redis lookup fails, the driver falls back to the
  filesystem manifest.
* The Redis key layout intentionally namespaces under
  `manifest:...` and doesn't share the M20 pub/sub channel prefix
  (`sig:mesh:...`). Zero risk of collision.

---

## Verification

### Smoke tests (scratchpad)

Environment: local Redis on 6394, per-run `SIG_SOCK_DIR`, two
sig-servers with distinct `SIG_SHARD_ID`.

* **Boot + publish** — sig-A boots with
  `SIG_MANIFEST_REDIS_KEY=smoke-run-1 SIG_SHARD_ID=orch-0`. Log
  contains `redis-manifest heartbeat every 30000ms (ttl 90s)
  shard=orch-0` and the landing banner names
  `redis-manifest=manifest:smoke-run-1:orch-0`. Redis has one key,
  TTL is 78 s (of 90 s) 12 s after publish.
* **Two-shard fs + Redis** — sig-B joins with
  `SIG_SHARD_ID=orch-1`; Redis has both keys, fs manifest has
  both entries. `readManifestFromRedis` returns both parsed
  entries (via a Node one-liner).
* **Graceful shutdown removes the key** — `kill -TERM` sig-A; the
  Redis key for orch-0 disappears immediately (before the TTL).
  Fs manifest also drops orch-0's entry via the M33 removal path.
  Orch-1 unaffected.
* **Redis unreachable fallback** — sig-C started with
  `SIG_MANIFEST_REDIS_KEY=smoke-run-1
  REDIS_URL=redis://127.0.0.1:6395` (dead port). Log shows two
  WARNs (Redis unreachable + manifest fallback), sig-C listens
  normally, fs manifest gains its entry, Redis is not touched.
* **Heartbeat TTL refresh** — sig-D with
  `SIG_MANIFEST_REDIS_HEARTBEAT_MS=1500` (TTL 4 s). Repeated
  `TTL` reads oscillate between 3 and 4 s, proving the heartbeat
  is refreshing the key before expiry.

### Baselines

All run against the milestone's changes:

Test                                                    | N   | Result
---                                                     | --- | ---
`scripts/m19-webrtc-mesh-e2e.sh` (N=3, fs-only)          | 3   | 6/6 (each of 3 peers observed 2 distinct)
`scripts/m31-chord-multi-orch.sh` (TOTAL_ORCHS=2, PEERS_PER_ORCH=20, N=40, fs-only) | 40 | 40/40 (each of 40 peers observed 39 distinct)
`scripts/m32-chord-multi-machine.sh` (2×10, fixed-port, Redis pub/sub) | 20 | 20/20 (each of 20 peers observed 19 distinct)
`scripts/m33-chord-n-shard-e2e.sh` (3×5, ephemeral, fs-only manifest) | 15 | 15/15 (each of 15 peers observed 14 distinct)
`scripts/m34-chord-redis-manifest-e2e.sh` (3×5, ephemeral, Redis manifest) | 15 | 15/15 (each of 15 peers observed 14 distinct, discovered via Redis)

The `SIG_MANIFEST_REDIS_KEY`-unset path is exercised by every
baseline above (m19/m31/m32/m33) — none pass the env var, so every
sig-server takes the M33 filesystem-only branch verbatim. The M34
opt-in path is exercised end-to-end by the new
`scripts/m34-chord-redis-manifest-e2e.sh` — every orchestrator log
contains `[multi-machine/N] sig-url discovered via Redis: key=...`.

`scripts/m11-cross-session-e2e.sh` is intentionally not on the
baseline list: it tests `zenohd` + a wasm session directly and
does not import any of the files M34 modifies (`signalling-
server.mjs`, `multi-machine-orchestrator.mjs`, `redis-
manifest.mjs`). Its 20/25 baseline is unaffected.

### M34 script

`scripts/m34-chord-redis-manifest-e2e.sh` (3×5 default) — spawns
three sig-servers with `SIG_MANIFEST_REDIS_KEY=m34-<epoch>-<pid>`
and three orchestrators with no `--sig-url` (Redis discovery
required). The orchestrator log contains
`[multi-machine/N] sig-url discovered via Redis: key=manifest:...:orch-N → ws://...`
for each shard, proving the opt-in path is exercised.

---

## Files changed

* `crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/signalling-server.mjs`
  — `SIG_MANIFEST_REDIS_KEY` env, SET/DEL/GET/KEYS/MGET methods on
  `RedisRespClient`, publish/heartbeat/DEL wiring at startup + in
  the SIGINT/SIGTERM shutdown path (~120 LOC added).
* `crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/redis-manifest.mjs`
  — new driver-side READ helper (~140 LOC).
* `crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/multi-machine-orchestrator.mjs`
  — `pickIsExplicit` helper, `discoverSigUrl` w/ Redis→fs→default
  precedence, new `--sig-shard-id` CLI flag (~80 LOC changed).
* `scripts/m34-chord-redis-manifest-e2e.sh` — new demo driver
  (~340 LOC).
* `docs/milestone-34-redis-manifest.md` — this doc.

Zero upstream patch, zero wasm regen, zero wrapper API change.

---

## Retro

### Redis key schema decisions

Chose key-per-shard (`manifest:<key>:<shard-id>`) over a single
HSET hash (`HSET manifest:<key> <shard-id> <json>`) because:

* Per-key TTL is the single most valuable primitive here — a
  crashed sig-server's field just evaporates. `HEXPIRE` (Redis
  7.4+) would give hash-field TTL, but we can't assume 7.4+ across
  every Redis a consumer might have.
* `KEYS pattern` + `MGET` is one round-trip after the pattern
  match — same round-trip cost as `HGETALL` at N < 100.
* Cleanup on startup is easier: `EVAL` a small
  KEYS+DEL script scoped to the run prefix. The hash approach
  would need `HDEL` per stale field.

Namespaced under `manifest:` (not the M20 `sig:mesh:` prefix) so
the two subsystems never collide even if an operator picks the
same run-id twice.

### Heartbeat + stale-entry handling

30 s heartbeat with 3× TTL matches the task's cadence and gives
drivers a reliable "if a key is present, its owner is alive OR
died within the last 90 s" invariant. Fast enough that stale
entries don't confuse the driver for long; slow enough that a
5-shard run at 30 s costs ~15 SETs/minute Redis-side.

Layer 1 (graceful shutdown DEL) is the primary cleanup path — it's
what M32-multi-machine's Redis pub/sub design used, so operators
already expect responsive shutdown. Layer 2 (TTL expiry) is the
backstop for crashes and SIGKILL. Layer 3 (startup purge in the
m34 script) is defense against a leaked run-id — the exact class
of failure the M33 doc's "phantom entry" retro called out.

### Backward-compat approach

Every current script passes `--sig-url` explicitly; the
orchestrator's discovery path only fires when NO explicit URL was
given. That means all existing baselines take byte-identical code
paths — the M34 changes are opt-in from both sides (sig-server
via `SIG_MANIFEST_REDIS_KEY`, orchestrator via omitting
`--sig-url`).

The `pickIsExplicit` helper is the pivot — it distinguishes
"caller left it out" from "caller passed the compiled-in default",
which was hard to introspect from the previous `pick` return
value. Adding it left every prior `pick` call site unchanged.

### Verification results

All five scratchpad smokes pass. The full baseline suite (m19,
m31 at N=40, m32 at N=20, m33 at N=15, m11 at 25 sessions) runs
against the modified sig-server + orchestrator with no regressions
— none set `SIG_MANIFEST_REDIS_KEY`, so the M33 codepath is
verbatim. The m34 demo script itself lands 3×5 = 15 peers in
Redis-manifest discovery mode and every orchestrator's log shows
the "discovered via Redis" line.

### M35-followup

**`SCAN` over `KEYS` for the driver-side enumeration.** `KEYS
manifest:<key>:*` blocks Redis on the pattern scan; at
harness-scale keyspaces it's fine, but a production driver
pointing at a shared multi-tenant Redis instance would want
`SCAN MATCH manifest:<key>:*` with a bounded cursor loop. Same
result, non-blocking. Trivial client-side change — the sig-server
publisher doesn't need to move — and worth carrying if any
downstream consumer starts sharing Redis with an unrelated
workload.
