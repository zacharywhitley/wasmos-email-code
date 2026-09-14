# Multi-node sessions for `wasmos http gateway`

Status: design investigation, round 15. No code.
Author: design agent.
Scope: how (or whether) to share warm-session state across replicas.

---

## 1. Problem statement

`wasmos http gateway` (see `crates/cli/src/gateway.rs`, `SessionRegistry`
+ `Session` at lines 875–1068) keeps one warm `wasmtime::Store<Ctx>` per
session id, resolved from `Cookie: wasmos-session=<id>` → `X-Session-Id:
<id>` → minted 16-hex fallback. Same-session requests reuse the same
Store → same wasm linear memory → same guest static state (`/counter` in
`crates/app-axum/src/main.rs`). All of that state is **process-local**.
Behind a load balancer with sticky routing (already supported today), a
replica crash/restart/scale-in evicts every warm session it owned; those
sessions cold-start on the destination replica with their guest static
state gone. This document evaluates six ways to make warm-session state
survive a replica boundary — the necessary substrate for zero-downtime
rolling deploys, transparent scale-in, and horizontal scaling without
hard session affinity — and recommends one.

---

## 2. Baseline measurement — how big is a warm store?

A warm `Session` (`gateway.rs:957`) is a `wasmtime::Store<Ctx>` plus a
`Proxy` binding table. The two things that matter for a cross-node
handoff are (a) the wasm linear memory that the guest owns and (b) the
host-side `Ctx` (`crates/cli/src/serve.rs:1786`).

### 2a. Guest linear memory

The compiled `wasm32-wasip2` component declares its initial memory in a
core module inside the component wrapper. Measured via `wasm-tools
print` (no execution required):

| Component (`target/wasm32-wasip2/release/*.wasm`) | Declared initial pages | Bytes (× 64 KiB) |
|--------------------------------------------------|-----------------------:|-----------------:|
| `wasmos-app-axum.wasm`                           | 17                     | 1 114 112        |
| `wasmos-app-kv.wasm`                             | 17                     | 1 114 112        |
| `wasmos-app-static.wasm`                         | 18                     | 1 179 648        |

`(memory ... 17)` = 17 × 64 KiB = **~1.09 MiB** at t=0. This is the
lower bound: `memory.grow` calls during a session (Rust dlmalloc
requesting new heap arenas as axum routes allocate) push the actual
`Memory::data_size(&store)` up. Empirically, a Rust wasm target after a
warm-up request typically settles at 2–4 MiB (dlmalloc chunk size + a
few `Router` clones + wstd's async slab). No in-tree benchmark exists
yet to pin the number — a follow-up `wasmtime::Memory::data_size`
readout after 10 mixed requests would sharpen it, and it is the single
most important measurement gate for any option below.

**Working number for this document: 4 MiB per session, worst case
10 MiB.** That is orders of magnitude too big for etcd (see §4) and
uncomfortable for Redis (see §4).

### 2b. Host-side `Ctx`

`Ctx` (`serve.rs:1786`) holds:

- `wasi::ResourceTable` — a slab of host handles. Between requests
  (which is when a session is a candidate for handoff), the table
  contains only host-immortal entries: no in-flight request/response
  bodies, no live sockets. Rough size: kilobytes.
- `WasiCtx` — preopens + env, both derived from CLI flags at startup
  and identical across replicas that share the same command line. Not
  worth serializing; reconstruct from flags.
- `WasiHttpCtx` — has no persistent state between requests.
- `KvStore` — an `Arc<RwLock<HashMap<String, Arc<RwLock<HashMap<String,
  Vec<u8>>>>>>>` (`crates/cli/src/kv.rs:26`). **Shared across every
  session on the same process** — this is already a candidate for
  cross-replica sharing, and (spoiler) is where §5 recommends we spend
  the round-N effort.

The `Ctx` portion is not the driver. The 4-MiB guest linear memory is.

---

## 3. wasmtime 47 serialization feasibility

### 3a. What Wasmtime exposes today

Public API surface for reading a live `Store`'s guest state
(`wasmtime-47.0.3` on crates.io — the pin in `crates/cli/Cargo.toml:45`):

| Purpose | API | Public? |
|---------|-----|--------|
| Byte-slice of a linear memory | `Memory::data(&store) -> &[u8]` | Yes (`memory.rs:408`) |
| Byte length | `Memory::data_size(&store) -> usize` | Yes (`memory.rs:506`) |
| Read a global | `Global::get(&mut store) -> Val` | Yes |
| Enumerate all memories in a store | `StoreOpaque::all_memories()` | **Reachable via `Deref`** (`store.rs:1730`) but `StoreOpaque` is not re-exported at the crate root (`runtime.rs:103`) — treat as unstable |
| Iterate all globals | `StoreOpaque::for_each_global` | Same caveat |
| Full store→wasm-encoded snapshot | `WasmCoreDump::serialize(store, name) -> Vec<u8>` | Yes (`coredump.rs:106`), constructor is `pub(crate)` and only fires on trap via `Config::coredump_on_trap` |

`WasmCoreDump` is exactly the machinery a session-handoff feature
needs — it walks `all_memories()`, chunks each memory into 4 KiB
segments, trims zero runs, and emits a `wasm_encoder::Module` with data
+ globals sections (`coredump.rs:120–200`). But **there is no public
constructor**; the only way to obtain one is via a trap. Depending on
this from outside Wasmtime is depending on internals that could change
in any minor release.

**Component-model twist.** The wasi:http/proxy component
(`gateway.rs:1020`, `Proxy::instantiate_async`) does not export its
core memory to the host. `wasmtime::component::Instance` has no
`get_memory("...")`. To reach the guest's linear memory from outside
Wasmtime you would (a) walk the component's inner core instances via
`StoreOpaque::all_memories()` (see caveat above) or (b) require the
guest to be adapted to explicitly export `memory` — a guest-visible
change and a WIT change we do not want to force on component authors.

### 3b. What Wasmtime does not expose

- No `Store::snapshot()`, no `Instance::snapshot()`, no
  `Component::instantiate_from_snapshot()`. Reconstitution requires
  writing the memory bytes into a fresh Store's memory via
  `Memory::data_mut` and re-setting globals — non-trivial (globals
  include the `__stack_pointer`, which is guest-runtime-owned) but
  mechanically possible.
- No API to serialize the host-side `ResourceTable`. If a session ever
  held a live host resource (open file, in-flight body stream) across a
  request boundary — which the current gateway does not, but a future
  guest that uses `wasi:filesystem` writes on a long-lived handle
  would — that resource cannot be moved. It has to be closed on the
  source and re-opened on the destination, and the guest needs to
  cooperate.
- No support for capturing async wasm continuations mid-execution.
  Sessions can only be handed off **between** requests, when the async
  future stack is empty. This matches the existing eviction rule
  (`gateway.rs:913`, `evict_idle`) which already only touches sessions
  the `AsyncMutex` isn't holding, so it is not a new constraint.

**Verdict.** Wasmtime 47 does not offer a supported, stable API for
what "session move" needs. The internal machinery exists (WasmCoreDump
+ Memory read/write) and could be lifted into a private wasmos
`snapshot` module, at the cost of pinning to a specific `wasmtime-47`
patch release and re-verifying on every bump. This is the load-bearing
finding of the investigation and shapes the recommendation below.

---

## 4. Options matrix

Six options against the six criteria the brief asks for. `Handoff
latency` is the round-trip on a single session move, assuming a 4-MiB
snapshot; `Baseline latency` is the extra per-request cost the option
imposes on the steady-state warm-hit path.

| # | Option | External deps | Handoff latency (4 MiB) | Baseline latency | Consistency under partition | Ops burden | Backing-store-down failure mode | Recommended? |
|---|--------|--------------|-------------------------:|------------------|-----------------------------|------------|---------------------------------|--------------|
| 1 | **Redis** SET/GET blob + `SETNX` lease | Redis 6+ (HA = Sentinel or Cluster) | 8–30 ms | +0 (only on move) | Two replicas can both take the lease if Sentinel fails over during a partition; last-writer-wins clobbers state | Medium — most ops teams already run Redis; MB-sized values are a known Redis anti-pattern (blocks the single-threaded event loop) | Fall back to per-node warm store; new sessions cold-start on the local replica; **degrades cleanly** | No — bad fit for 4 MiB values |
| 2 | **etcd** put/get + lease | etcd cluster | **N/A — hits 1.5 MiB Raft entry ceiling** | +0 | Strict CP; leader partition = writes stall | High — etcd ops non-trivial and not what most teams run | Handoff fails outright once value > 1.5 MiB | **No — disqualified on size** |
| 3 | **Postgres bytea** + `LISTEN/NOTIFY` + `pg_advisory_lock` | PG 12+ (if already deployed) | 20–60 ms | +0 | SERIALIZABLE + advisory lock = correct; LISTEN dedup on notification storm | Low if PG already there; otherwise medium | Fall back to per-node; PG connection pool exhaustion is the risk | Second-place if PG already in the deployment |
| 4 | **NATS JetStream KV** watch + get/put | NATS cluster (self-clustering, single binary) | 3–12 ms | +0 (or ~1 ms per request if we mirror-invalidate) | RAFT-backed KV with configurable strictness; value size caps configurable per bucket (default 1 MiB, safe up to 64 MiB) | Low — single-binary NATS is simpler than Sentinel-fronted Redis | Fall back to per-node | Yes, if we ship handoff |
| 5 | **In-repo gossip** — a private port between replicas | None | 3–10 ms (mesh RTT) | +~50 µs (heartbeat) | Gossip = eventually consistent; split-brain resolution needs a tiebreaker (peer id, generation counter) | High — peer discovery (DNS SRV / K8s headless service / static list), auth on the gossip port, split-brain handling, backpressure. Realistic: 1500–2500 LoC + one new port on the ops surface | Cluster degrades to per-node stores (no handoff possible) but individual replicas still serve | No — the LoC-per-benefit ratio is bad for a v1 |
| 6 | **Event-log replay** — every mutating request appended to Kafka/PG WAL, replay on cache miss | Append-only log | Handoff is O(session-history) — seconds+ for a busy session | +2–5 ms per request (extra append) | Perfect **if guests are deterministic** — which axum handlers doing random / timestamps / outbound HTTP are **not** | High — log ops + retention + guest determinism enforcement | Every request fails on log outage | **No — determinism assumption is false for real guests** |

### Row-level notes

- **Redis at 4 MiB values.** Redis is single-threaded on command
  dispatch; a `SET` of a 4 MiB value blocks the event loop for
  ~4–8 ms on modern hardware, ~15 ms on cross-AZ NVMe-backed Redis
  Enterprise. That is per-command wall-time all other Redis clients
  eat, not just wasmos. In a deployment where Redis also serves the
  guest (application-level caching, sessions, rate limits), a hot
  wasmos node handing off 10 sessions/sec puts 40–100 ms/sec of
  event-loop blocking on the shared Redis. Fixable by dedicating an
  instance to wasmos, at which point you have two Redises to run.
- **etcd 1.5 MiB ceiling.** `--max-request-bytes` defaults to
  1 572 864 bytes; raising it destabilizes Raft because entries have
  to fit in leader→follower AppendEntries messages. This is not a
  parameter to tune around 4 MiB values; it disqualifies etcd for the
  guest-memory blob use case. etcd would only fit if the payload we
  serialize is a short **pointer** (session id → replica hint), not
  the state itself — which is a different option (row 4 with etcd as
  the coordinator only).
- **NATS JetStream value sizes.** JetStream KV inherits its
  `max_msg_size` from the underlying stream; the default is
  effectively unbounded (`-1`) and the operational cap on Synadia
  Cloud is 64 MiB. This is the only option that treats MB-sized values
  as a first-class shape.
- **Gossip and split-brain.** Two replicas that both believe they own
  session `abc` will both mutate their local warm store on incoming
  requests. Without a global version counter (which reintroduces an
  external dependency), reconciliation on partition-heal has to pick
  one and drop the other's writes. This is the correct behavior for
  session state — user visibility is the tiebreaker (only one replica
  was actually serving them for the partition window because sticky
  routing on the LB is single-owner) — but implementing it right
  requires care.
- **Event-log determinism.** wstd-axum handlers routinely call
  `wasi:clocks/wall-clock`, `wasi:random`, and `wasi:http/outgoing-
  handler`. Replaying `POST /echo` at t=T2 does not reproduce the
  state that a handler that stamped `X-Received-At` at t=T1 produced.
  Requiring guests to be deterministic breaks the value proposition
  ("bring any wasi:http/proxy component").

---

## 5. Recommendation

**Do not ship cross-node warm-store handoff. Ship guest-state
externalization instead — a `--kv-backend <redis|nats|pg>://…` flag
that swaps the in-process `KvStore` (`crates/cli/src/kv.rs:26`) for a
remote-backed implementation of the same trait, exposed to guests via
the same `wasi:keyvalue/store,atomics,batch` interface they already
consume.**

### Why not the other five options?

1. **Redis (row 1)**: MB-sized values are a Redis anti-pattern. If we
   go with Redis it is for **externalized guest state at KV granularity
   (small values)**, not for whole-store snapshots.
2. **etcd (row 2)**: disqualified by the 1.5 MiB Raft entry ceiling.
3. **Postgres (row 3)**: second-place technically, but only interesting
   in a deployment that already runs PG for something else. Fallback
   pick if the operator surface must include a "you already have a
   database, use that" option.
4. **NATS JetStream (row 4)**: the technically best fit **for the
   whole-store snapshot problem**. But the whole-store snapshot problem
   depends on Wasmtime internals (§3b) that are not stable API. Ship
   the guest-state-externalization option first; revisit JetStream if
   a future Wasmtime cuts a public `Store::snapshot()` API.
5. **In-repo gossip (row 5)**: 1500+ LoC to solve a problem that
   externalizing state removes entirely.
6. **Event-log replay (row 6)**: requires guest determinism, which no
   real wasi:http guest satisfies.

### Why guest-state externalization is the right layer

- `kv.rs:32` already documents the direction: *"Persistence is
  deliberately out of scope; process restart drops every bucket.
  Deferred to a later round alongside TTL and cluster replication."*
  This work is the "later round".
- Warm stores become a pure **performance optimization** rather than a
  correctness surface. A replica crash cold-starts sessions on the
  destination replica; the guest re-reads its state from the shared
  KV; from the user's viewpoint the latency of the first request after
  failover goes up by one KV round-trip + one instantiate (~10–30 ms
  total), which is well under the sub-100 ms budget the brief asks for.
- No dependency on unstable Wasmtime internals. The `Store` never
  leaves the process it was born in.
- The backing store handles all the hard problems — leader election,
  quorum, replication, TTL — instead of us re-implementing them for
  our specific data shape.
- Matches how every peer platform in this design space works: CF
  Workers + Durable Objects, Fastly Compute@Edge + KV Store, AWS
  Lambda + DynamoDB. State lives in the store, not in the runtime.

### Explicit second-place: `--kv-backend postgres://…`

If we cannot pick "one backing store" and must ship two adapters, the
second-place pick is **Postgres**, because (a) many wasmos deployments
already have a PG dependency for their own reasons, (b) `LISTEN/NOTIFY`
gives us free cross-node invalidation, and (c) `bytea` + advisory
locks handle the write-serialization we need without extra ops. NATS
JetStream is the third-place — better performance and value-size story,
but adds a new dependency class ("we run a NATS cluster now") that
operators do not always want.

---

## 6. Sketch of the round-N build

Scope: introduce a `KvBackend` trait, keep the in-memory implementation
as the default, ship one remote implementation (**Redis**, because
per-key values are ≤ tens-of-kilobytes and Redis is the least
surprising choice for the shape wasmos exposes to guests today).

### 6a. New surface

**Flag** (added to both `serve.rs` and `gateway.rs`'s `Args`):

```
--kv-backend <URL>
    In-memory (default when unset): `mem://` — current behavior,
    process-local.
    Redis: `redis://[user:pass@]host:port/[db]`
```

**Health/observability**: extend `crates/cli/src/metrics.rs` with
`wasmos_kv_backend_up` (gauge, 1/0), `wasmos_kv_ops_total{op,status}`
(counter), `wasmos_kv_op_seconds` (histogram). Existing session
counters unchanged.

**Failure semantics**: when the KV backend is unreachable, guest
`store.get/set` calls return `wasi:keyvalue/store.error.other("kv
backend unavailable")`. The gateway itself keeps serving; only guests
that depend on KV degrade. This is the same shape as the guest failing
to reach any external API today.

### 6b. Code touch surface

Estimated ~600–900 LoC across:

| File | Change | LoC est. |
|------|--------|---------:|
| `crates/cli/src/kv.rs` | Introduce `trait KvBackend { async fn get / set / delete / list_keys / increment / batch }`. Rename existing `Arc<RwLock<HashMap<…>>>` implementation to `MemKvBackend`. Bucket resource holds `Arc<dyn KvBackend>` instead of a concrete inner map. | 200 |
| `crates/cli/src/kv_redis.rs` (new) | `RedisKvBackend` using `redis-rs` async pipeline. One connection pool per gateway process. Bucket name → Redis key prefix (`wasmos:{bucket}:{key}`). Atomics via `INCRBY`. Batch via `MSET`/`MGET`. | 300 |
| `crates/cli/src/kv.rs` (URL parse) | `parse_kv_backend(&str) -> Result<Arc<dyn KvBackend>>` — one match arm per scheme. Startup validation: `PING` against Redis, fail fast. | 80 |
| `crates/cli/src/serve.rs` and `crates/cli/src/gateway.rs` | Wire the new flag through `Ctx::new_with_caps_rw`. `KvStore` becomes a thin `Arc<dyn KvBackend>` handle. | 100 |
| `Cargo.toml` (workspace) | Add `redis = { version = "0.27", default-features = false, features = ["tokio-comp", "connection-manager"] }` behind a `redis-backend` cargo feature so the default build stays dependency-free. | 5 |
| `crates/cli/src/metrics.rs` | New KV metrics per §6a. | 60 |
| Tests | Round-trip through the Redis backend using a `redis-server --port 0` spawned by the test, wrapped in a `#[cfg(feature = "redis-backend")]`. Round-trip through the in-memory backend already covered by existing `kv.rs` tests. | 120 |

### 6c. Non-goals for this round

- Cross-node warm-store handoff itself. Warm stores stay process-local;
  this round only makes session state externalizable at the guest KV
  layer.
- TTL support in `MemKvBackend`. Redis backend inherits Redis TTL for
  free; in-memory backend keeps its "process-lifetime" contract.
- A NATS or Postgres implementation. The trait is designed to accept
  them later; only Redis ships in this round to keep review surface
  small.

### 6d. Round after this one (out of scope for the deliverable, sketched only)

If cross-node warm-store handoff is still wanted after operators live
with externalized guest state for a while, revisit under two
preconditions:

1. Wasmtime exposes `Store::snapshot() -> Vec<u8>` and
   `Component::instantiate_from_snapshot(&store, &[u8])` as public,
   stable API. Until then, any implementation depends on lifting
   `WasmCoreDump`-style traversal out of `pub(crate)` scope.
2. A real production incident is traceable to "session moved cold" (as
   opposed to "session state was lost because the guest didn't write
   to KV before the replica died"). If the answer to that is
   "operators are asking guests to write to KV more aggressively",
   handoff was never the right fix.
