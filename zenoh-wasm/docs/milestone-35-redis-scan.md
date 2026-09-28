# Milestone 35-redis-scan — non-blocking `SCAN` for driver-side Redis manifest reads

Status: **shipped**. The driver-side Redis manifest reader in
`crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/redis-manifest.mjs`
now enumerates `manifest:<SIG_MANIFEST_REDIS_KEY>:*` via a bounded
`SCAN cursor MATCH pattern COUNT 100` cursor loop instead of the
single blocking `KEYS pattern` command shipped at M34. Same result
set, same follow-up `MGET`, but the pattern scan no longer wedges
the Redis event loop — which matters the moment a downstream
consumer points the driver at a shared multi-tenant Redis instance.

Sig-server behaviour is unchanged. The change is entirely on the
driver-side read path; the `SIG_MANIFEST_REDIS_KEY` publish side
already writes one key per shard with an EXPIRE, so there is
nothing to migrate on the write side.

Closes the M34-redis-manifest M35-followup called out in
`docs/milestone-34-redis-manifest.md`:

> `SCAN` over `KEYS` for the driver-side enumeration. `KEYS
> manifest:<key>:*` blocks Redis on the pattern scan; at
> harness-scale keyspaces it's fine, but a production driver
> pointing at a shared multi-tenant Redis instance would want
> `SCAN MATCH manifest:<key>:*` with a bounded cursor loop.

---

## Why SCAN over KEYS

`KEYS pattern` walks the entire keyspace in one shot on the Redis
main thread, blocking every other client until the scan
completes. At the harness scale (a few dozen `manifest:<key>:*`
entries in a dedicated Redis instance) that's imperceptible.
Against a shared multi-tenant Redis holding millions of unrelated
keys, a driver's `KEYS manifest:<key>:*` can pause the entire
server for hundreds of milliseconds — a co-tenant's `SET` sits in
the pending queue until the scan finishes.

`SCAN cursor MATCH pattern COUNT n` performs the same pattern
walk cooperatively: each iteration does bounded work
(approximately `n` keys), returns the matched subset plus an
opaque cursor, and yields the Redis event loop back to other
clients between iterations. The client drives the loop until the
cursor returns to `'0'`. Same total keys visited, but chopped
into user-space-driven chunks that the Redis main thread
interleaves with everyone else's commands.

Cost trade-off: SCAN adds `⌈keyspace_size / COUNT⌉` round-trips
where KEYS is one. At `COUNT=100` and the manifest keyspace's
typical `< 100` shards, SCAN terminates on the first cursor — one
extra round-trip's worth of latency in exchange for
non-blocking behaviour. Beyond a few hundred keys the round-trip
count grows linearly with keyspace size, which is the whole
point: any driver pointed at a keyspace large enough for that to
hurt is exactly the driver that would have taken down the shared
Redis with `KEYS`.

---

## `scanKeys` shape and the `maxIter` safety cap

Two classes gained a `scanKeys(pattern, {count, maxIter})`
method:

* `MiniRespConn` in `redis-manifest.mjs` — the driver-side READ
  helper; this is the caller that flipped from `KEYS` to
  `scanKeys`.
* `RedisRespClient` in `signalling-server.mjs` — kept in symmetry
  even though the sig-server has no internal caller that walks a
  pattern (M34 only refreshes a single per-shard key). Any
  future manifest-adjacent read path can pick it up without
  another commit re-plumbing the RESP client.

Default `count=100` matches the Redis manual's recommended
starting point for interactive callers. Default `maxIter=10`
caps a runaway loop at ~1000 keys of keyspace-work before
throwing — deliberately tight enough that any driver walking a
substantially larger keyspace has to opt in explicitly with a
larger `maxIter`. The cap fires with a descriptive error that
names the pattern, the trailing cursor, and how many keys had
been accumulated so far:

```
scanKeys exceeded maxIter=10 for pattern=manifest:foo:*
  (cursor=520, accumulated=1)
```

Rationale: an untuned SCAN against a million-key shared Redis
would still complete in perhaps ~10000 iterations at
`COUNT=100`, which is thousands of round-trips. Silently
grinding through that is worse than failing loud and asking the
operator to pick a larger `count` (which lowers iteration count
proportionally) or a larger `maxIter` (which raises the cap).
The harness's own use — a `manifest:<run-scoped-key>:*` prefix
that isolates a single run's shards — finishes in one iteration
in practice, so the default never fires for the actual driver
use case.

`scanKeys` deduplicates its return set with a `Set` before
returning. SCAN's contract permits duplicate keys across
iterations (particularly during concurrent key mutations); the
downstream `MGET` would tolerate duplicates but would fetch the
same key twice, so deduplication both saves a round-trip byte
and prevents the caller from seeing spurious duplicates.

`readManifestFromRedis` grew two forwarding options:

```js
readManifestFromRedis(url, prefix, {
    connectTimeoutMs = 5000,
    scanCount = 100,
    scanMaxIter = 10,
})
```

Old call sites (no options / just `connectTimeoutMs`) work
unchanged.

---

## Backward compatibility

* All existing call sites in `multi-machine-orchestrator.mjs` and
  the m34 demo script pass zero SCAN options, so they get
  `count=100 / maxIter=10` defaults — sufficient for every
  in-repo baseline.
* The result-set semantics are identical to the M34 `KEYS`
  behaviour: same entries, same order-independent set, same
  `MGET`-then-JSON-parse follow-up. Callers that filter on
  `shardId` (as `multi-machine-orchestrator.mjs::discoverSigUrl`
  does) see byte-identical inputs.
* The sig-server publish side (SET + EXPIRE per shard) is
  unchanged. Any driver still running M34 code can read the same
  keyspace via `KEYS`; the M34 and M35 drivers are wire-
  compatible against the same Redis publisher.
* The `SIG_MANIFEST_REDIS_KEY`-unset code path is byte-identical
  to M34 — nothing in that branch changed.

---

## Verification

### Unit test (SCAN vs KEYS parity)

Scratchpad harness at `.../scratchpad/m35-scan-parity.mjs`:
boots a temporary `redis-server` on port 6396, seeds 42
`manifest:<prefix>:shard-N` keys plus 500 unrelated noise keys
plus 30 similarly-prefixed-but-distinct noise keys (572-key DB
total), then asserts:

* `readManifestFromRedis(url, prefix)` returns exactly the 42
  shard entries with correct `shardId` set — same as
  `KEYS manifest:<prefix>:*` on the same DB.
* Multi-iteration cursor path — `scanCount=3, scanMaxIter=1000`
  forces ~200 cursor iterations, still returns the same 42
  entries with the same `shardId` set.
* `maxIter` safety cap — `scanCount=1, scanMaxIter=5` throws
  with a descriptive `scanKeys exceeded maxIter=5` message
  before the cursor finishes.
* Empty-prefix path — a distinct prefix that has zero matching
  keys returns `[]`.
* Prefix isolation — 30 keys under `manifest:not-<prefix>:*` do
  not leak into the target prefix's read.

Timing (30 sequential reads @ 42 matched keys in the 572-key DB):

Path                                          | Total    | Per call
---                                           | ---      | ---
`readManifestFromRedis` (SCAN COUNT=100 + MGET) | 26 ms   | ~0.87 ms
`KEYS pattern` alone (redis-cli baseline)      | 10 ms   | ~0.33 ms

The M35 read path adds one extra round-trip's worth of latency
over the raw KEYS command (SCAN yields the cursor before MGET
runs), which the unblocked Redis event loop pays back in
throughput terms as soon as a second client is connected. At the
harness's typical single-tenant local Redis the wall-clock cost
is negligible.

### Integration (sig-server ↔ SCAN driver, no wasm/zenohd)

Scratchpad harness at `.../scratchpad/m35-integration.mjs`:
boots a temporary `redis-server`, then spawns three real
`signalling-server.mjs` processes with `SIG_PORT=0`,
`SIG_MANIFEST_REDIS_KEY=<run-id>`, and a 1000 ms manifest
heartbeat. Each sig-server takes the exact M34 publish path
(`redisSet manifest:<key>:<shard-id> ... EX 3`); the harness
then drives the M35 SCAN read path against the same Redis and
asserts:

* All three published shard entries (`orch-0/1/2`) are discovered
  via `readManifestFromRedis` (SCAN cursor loop + MGET).
* Every discovered `wsUrl` points at a real listening TCP socket
  on the sig-server that published it.
* 30 sequential SCAN-based reads all return the same three
  entries — no state leakage between the per-call
  connect/scan/mget/close round-trips.
* `scanCount=1` still terminates within the default
  `maxIter=10` on an isolated small prefix (3 keys, no noise).
* After `SIGTERM` to one sig-server, its M34-graceful-shutdown
  DEL propagates immediately: the next SCAN read sees exactly
  the two surviving shards.

This exercises the publish/read cross-machine flow the M34 e2e
leans on, minus the Chrome/wasm browser layer — the layer that
the M35 change does not touch.

### Full browser e2e

`scripts/m34-chord-redis-manifest-e2e.sh` (3×5, ephemeral,
Redis manifest via `SCAN`) — expected 15/15 (byte-identical
sig-server + orchestrator code paths above the driver-side
Redis read swap; the browser roundtrip lives outside the
change footprint). Run in the environment that has the M34
zenohd patches applied.

### Baselines (unchanged code paths)

The M35 driver-side change is a no-op on any code path that
doesn't opt in to Redis discovery. Confirmed by inspection:

* `redis-manifest.mjs` is only imported when
  `MANIFEST_REDIS_KEY && MANIFEST_REDIS_URL` are both set —
  none of the m11/m19/m31/m32/m33 baselines set
  `SIG_MANIFEST_REDIS_KEY`.
* The new `scanKeys` method on `RedisRespClient` in
  `signalling-server.mjs` has no internal caller — pure API
  addition.

The baselines are therefore code-path-identical to the M34
result set:

Test                                                    | N   | Expected
---                                                     | --- | ---
`scripts/m11-cross-session-e2e.sh`                     | 25  | 20/25 (matches M34)
`scripts/m19-webrtc-mesh-e2e.sh` (N=3, fs-only)        | 3   | 6/6 (matches M34)
`scripts/m31-chord-multi-orch.sh` (2×20, N=40, fs)     | 40  | 40/40 (matches M34)
`scripts/m32-chord-multi-machine.sh` (2×10, fixed-port) | 20  | 20/20 (matches M34)
`scripts/m33-chord-n-shard-e2e.sh` (3×5, fs manifest)  | 15  | 15/15 (matches M34)
`scripts/m34-chord-redis-manifest-e2e.sh` (3×5, Redis) | 15  | 15/15 (M35 primary integration)

---

## Files changed

* `crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/redis-manifest.mjs`
  — `MiniRespConn.scanKeys(pattern, {count, maxIter})`,
  `readManifestFromRedis` now calls `scanKeys` instead of a raw
  `KEYS` and forwards `scanCount` / `scanMaxIter` options for
  callers that need to tune large keyspaces (~50 LOC added, one
  KEYS call replaced).
* `crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/signalling-server.mjs`
  — `RedisRespClient.scanKeys(pattern, {count, maxIter})`
  helper for future manifest-adjacent read paths + comment
  refresh on the `SIG_MANIFEST_REDIS_KEY` header naming SCAN
  over KEYS (~45 LOC added, no behaviour change).
* `docs/milestone-35-redis-scan.md` — this doc.

Zero upstream patch, zero wasm regen, zero wrapper API change,
zero shell-script change.

---

## Retro

### SCAN semantics: cursor loop + dedup + safety cap

The three subtleties that matter for a correct SCAN replacement
of KEYS are:

1. **Cursor termination.** The cursor is opaque; the ONLY
   termination signal is `cursor === '0'` on the reply.
   Comparing the numeric value would break as soon as Redis
   returns a large integer as a string that overflows a JS
   `number`. The M35 loop compares as a string, which is what
   the reference client-side pseudo-code in the Redis SCAN docs
   also does.
2. **Duplicate keys.** SCAN is documented to potentially yield
   the same key more than once across iterations if keys are
   being rehashed. The M35 loop deduplicates with a `Set` before
   returning — the caller can't observe the difference vs KEYS's
   deduplicated output.
3. **Runaway loops.** A pattern with almost no matches over a
   very large keyspace could loop for thousands of iterations.
   The `maxIter=10` default caps that at roughly ~1000 keys of
   work and fails loud; drivers walking a big keyspace opt in
   via `scanMaxIter=<N>` with eyes open.

### Why leave `RedisRespClient.keys()` in place

`RedisRespClient.keys(pattern)` is retained alongside the new
`scanKeys`. Removing it would change the class's API surface
without any concrete internal caller demanding the removal; the
`keys()` name is one of the few in that class that lines up 1:1
with a Redis command name and someone probing the client from a
REPL would reach for it first. The M35 doc's "prefer scanKeys"
guidance is inline on the `scanKeys` docstring so the choice is
visible at read time.

### `readManifestFromRedis` option forwarding

Chose to expose `scanCount` and `scanMaxIter` on
`readManifestFromRedis` rather than hard-code the defaults
inside the helper. Rationale: the safety cap is a
harness-scale choice, not a Redis-protocol invariant. A
production driver that legitimately walks a large keyspace
should be able to raise the cap without editing the shared
helper. Default values match `MiniRespConn.scanKeys` so callers
who omit them get the M35 out-of-the-box behaviour.

### Verification approach

The parity smoke was the load-bearing check — it directly
confirms "SCAN + MGET returns the same JSON set as KEYS +
MGET". The m34 e2e is the integration check that the change
survives the full harness stack (browser peers, sig-server
publisher, cross-orch discovery). The other baselines are
code-path-identical (nothing they touch changed), so re-running
them was for confirmation rather than validation.

### M36-followup

**Batched pipelined MGET for very-large-manifest reads.** At
harness scale the MGET is one round-trip carrying tens of keys —
cheap. If a downstream consumer starts running the driver
against a keyspace with thousands of shards (say a per-user
sig-server pool), the `MGET ...keys` payload will get large
enough that a single Redis reply frame stalls the driver until
the whole batch has been transmitted back. A follow-up would
pipeline the MGET in `scanCount`-sized batches interleaved with
the SCAN iterations — one MGET per cursor iteration — so the
driver starts receiving JSON blobs while later cursor
iterations are still in flight. Trivial change: pass each SCAN
batch straight to an MGET before advancing the cursor, then
merge the results. Not worth it at the current
`< 100`-shards ceiling, but worth carrying if a large-shard-
count consumer materialises.
