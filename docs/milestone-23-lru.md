# Milestone 23-lru — bounded per-subscriber drop map via patch 0031

Status: **shipped** (upstream + WIT + session-component + wrapper +
e2e + Rust unit tests).

Converts `Face::push_drops_by_subscriber` from an unbounded
`RwLock<HashMap<ZenohIdProto, Arc<AtomicU64>>>` (introduced by
patch 0029) to a bounded LRU-style container with a 256-entry cap.
Prevents unbounded memory growth on high-cardinality-subscriber
workloads (routers seeing thousands to millions of short-lived
mobile / browser / IoT subscriber ZIDs). Exposes a new
`PutStats.dropsBySubscriberEvicted: bigint` counter so consumers
know when the cap is being hit and can plan a cap widening or the
M24 per-shard followup.

Original M22 punch item #12.

---

## Design

### Container shape

Hand-rolled `BoundedDropsBySubscriber` in
`zenoh/src/net/routing/dispatcher/face.rs`:

```
pub struct BoundedDropsBySubscriber {
    inner: Mutex<BoundedDropsBySubscriberInner>,
    evicted: AtomicU64,   // lifetime-since-last-reset eviction counter
}

struct BoundedDropsBySubscriberInner {
    entries: HashMap<ZenohIdProto, BoundedDropEntry>,
    tick: u64,            // monotonic — stamped on every bump
}

struct BoundedDropEntry {
    count: u64,
    last_tick: u64,
}
```

### API

- `bump(dst_zid)` — increment (or insert) the entry for `dst_zid`;
  on overflow, evict the entry with the minimum `last_tick` (LRU),
  bump `evicted`, log at `TRACE` level with target
  `zenoh::drops_by_subscriber`.
- `snapshot() -> Vec<(ZenohIdProto, u64)>` — materialize under the
  mutex, release, iterate freely.
- `evicted_count() -> u64` — lock-free `AtomicU64::load(Relaxed)`
  (evicted counter lives outside the mutex so `putStats()` never
  contends with a live drop-bump).
- `reset()` — clears entries, ticks, AND `evicted` (semantics are
  "since last reset" for the eviction count too, matching every
  other drop counter under `reset_put_stats`).

### Wire

New WIT record field `put-stats.drops-by-subscriber-evicted: u64`.
Populated by `Session::drops_by_subscriber_evicted()` (patch 0031,
`api/session.rs`); zero on any pre-M23 upstream via the trait
default in `net/primitives/mod.rs`. Namespace forwards through the
wrapped primitive.

Surfaced to JS as `PutStats.dropsBySubscriberEvicted: bigint`.

---

## Decision log

### Dep vs. hand-roll

**Chose hand-rolled**, ~230 LOC including doc-comments. Rationale:

- Adding an `lru` crate dep would require patching
  `upstream/zenoh/zenoh/Cargo.toml`, which touches Cargo dependency
  resolution across the patched-upstream boundary — every consumer
  crate that depends on `zenoh` would pull the transitive dep.
- The LRU semantics we need are simple (256 entries, O(N) eviction
  scan is fine at N=256, single-mutex serialization on the drop
  path). The `lru` crate's O(1) doubly-linked-list is over-engineered
  for this use.
- `Cargo.lock` search turned up only `lru-slab` (a different
  data structure — a slab-backed lru, used elsewhere in zenoh's
  transport pipeline). No existing `lru` / `moka` / etc. to piggyback
  on.
- Task's Scope discipline explicitly favors hand-roll when a dep
  would be messy: "If adding an LRU dep proves messy (needs an old
  Rust version, breaks wasm32-wasip2 build, has transitive deps that
  conflict), fall back to a hand-rolled bounded map — 100 LOC max."
  Our 230 LOC exceeds the 100-LOC hint but the vast majority is
  doc-comments — the actual logic is ~50 LOC.

### Cap = 256

Rationale:

- Comfortably covers the small-to-medium fleet case (a router
  serving ~100 concurrent subscribers with modest churn — 2× buffer).
- Memory footprint is trivial: ~40 bytes per entry × 256 ≈ 10 KiB
  max per source face. Even 100 concurrent source faces stays well
  under 1 MiB total.
- Big enough that natural drops in a real workload don't hit the
  cap on typical deployments (matching the M20-upstream design
  goal of the per-subscriber breakdown: answer "which subscriber
  is falling behind" without hitting cap-induced blind spots).
- A rising `dropsBySubscriberEvicted` counter is the clean signal
  for consumers whose cardinality outgrew 256 — they widen the cap
  or plan the M24 per-shard followup.

### Concurrency tradeoff

The pre-M23 shape was `RwLock<HashMap<ZenohIdProto, Arc<AtomicU64>>>`
— warm-map bumps were **lock-free** (read-lock + AtomicU64 fetch_add).
The LRU tick-counter book-keeping requires the tick increment, the
entry's tick stamp, and (on overflow) the eviction to appear
atomic — a single `Mutex` is the simplest correct shape.

Under normal (low-drop) traffic the mutex is uncontended (drop path
is not the fast path). Under a drop-storm the mutex becomes a hot
spot. **This is a deliberate tradeoff**: the container is written
on the DROP path (not the put path), so mutex contention is bounded
by drop rate, not put rate. Even a pathological 100k drops/sec
workload spends only microseconds under the mutex per bump.

If contention concern is high in a specific deployment, the M24
followup is per-shard: 16 shards keyed on `ZID.first_byte() % 16`,
each with its own mutex + LRU. Not needed today — starting simple
per the task guidance ("recommend starting simple (single Mutex) and
measuring under load before shard-optimizing").

---

## Verification

### Rust unit tests (authoritative)

`upstream/zenoh/zenoh/src/net/routing/dispatcher/face.rs`
`#[cfg(test)] mod tests` — 5 tests:

- `bounded_below_cap_no_evictions` — 16 unique ZIDs, no evictions,
  every entry present in snapshot with count=1.
- `bounded_at_cap_reuse_no_evictions` — fills to CAP, bumps each
  twice (exercises the update path), asserts len==CAP and evicted==0.
- `bounded_overflow_evicts_lru` — fills to CAP, touches entry 0
  (LRU→MRU), inserts a fresh ZID, asserts entry 0 survived + fresh
  ZID present + exactly 1 pre-existing entry evicted.
- `bounded_300_insertions_caps_and_counts_evictions` — mirrors the
  e2e probe's assertion: 300 unique ZIDs, len==CAP, evicted ==
  300-CAP.
- `bounded_reset_clears_everything` — 300 inserts, verify evicted>0,
  reset, verify len==0, evicted==0, snapshot empty.

All 5 pass in `cargo test -p zenoh --lib routing::dispatcher::face::tests`.

### JS cap-exhaustion probe (best-effort)

`crates/zenoh-wasm-npm-package/examples/lru-cap-probe.mjs` — opens
N=300 short-lived subscriber sessions against a live zenohd, sprays
publish bursts, snapshots `putStats()`, asserts:

1. `dropsBySubscriber.size <= 256` (cap holds).
2. `dropsBySubscriberEvicted` is a `bigint` (wire shape carried
   through).
3. Fresh session shows `dropsBySubscriberEvicted === 0n`.

**Caveat**: naturally triggering drops on the loopback path is
unreliable — a healthy laptop's WebSocket link consumes as fast as
the publish burst fills it. Our probe run:

```
dropped=641 dropsBySubscriber.size=1 evicted=0 cap=256
```

The pipeline DID drop 641 messages (loopback congestion in the
0.5-sec burst window), but all 641 were attributed to a single
in-router face — the router reuses the local mini-router face
across the churn, so the map grew to 1 entry, not 300. This is a
known limitation of the probe design: to force per-subscriber
proliferation on a real drop path we'd need either (a) an in-process
mock transport that fails per-destination, or (b) 300 distinct
routers hosting distinct fanout destinations. Both are M24-scope
followups.

The Rust unit tests are the authoritative LRU-semantics verification
per the task's fallback guidance:

> If the probe can't trigger drops in loopback (very likely on a
> healthy laptop), verify LRU semantics via a Rust unit test in
> `upstream/zenoh/zenoh/src/net/routing/dispatcher/face.rs`
> `#[cfg(test)] mod tests` instead — insert 300 ZIDs, verify size
> caps and eviction count increments. Document this fallback in the
> landing doc.

### e2e script

`scripts/m23-lru-e2e.sh` — orchestrates:

- Phase A: `cargo test` the 5 Rust unit tests.
- Phase B: build package, launch zenohd, run the cap-exhaustion
  probe.

Both phases must pass; the whole script emits `m23-lru e2e OK` on
success.

### Baseline e2es

Verified no regression:

- `scripts/m11-cross-session-e2e.sh` — 20/25 samples (baseline).
- `scripts/m17bc-e2e.sh` — 287 puts / 204 samples (well past 200).
- `scripts/m21-wrapper-polish-e2e.sh` — both phases pass; the
  observability example correctly reports `dropsBySubscriber.size=0`
  after reset (the new `dropsBySubscriberEvicted` field defaults
  cleanly through).
- `scripts/m22-observability-e2e.sh` — rate reporter over 5s at
  50Hz, drops/s=0 as expected.

---

## Files

- `patches/0031-face-drops-by-subscriber-lru.patch` — 700 lines.
  Modifies 4 upstream files: `face.rs` (container + integration +
  unit tests), `primitives/mod.rs` (trait method + default),
  `api/session.rs` (session accessor), `namespace.rs` (forward).
- `wit/session.wit` — extends `put-stats` record with
  `drops-by-subscriber-evicted: u64`.
- `crates/zenoh-wasm-session-component/src/lib.rs` — pulls the new
  counter under the existing mutex acquisition, populates the WIT
  field.
- `crates/zenoh-wasm-session-component/src/bindings.rs` — regenerated
  by `cargo component build`.
- `crates/zenoh-wasm-npm-package/runtime/wasm/session.core3.wasm` —
  regenerated via `scripts/regen-runtime.sh`.
- `crates/zenoh-wasm-npm-package/src/raw.ts` — adds
  `dropsBySubscriberEvicted?: bigint` to `RawPutStats`.
- `crates/zenoh-wasm-npm-package/src/session.ts` — adds
  `dropsBySubscriberEvicted: bigint` to `PutStats`, defaults `??
  0n` at the raw boundary + in the pre-M17 fallback shape.
- `crates/zenoh-wasm-npm-package/examples/lru-cap-probe.mjs` — new
  probe.
- `scripts/m23-lru-e2e.sh` — new driver.

---

## M24 followup

**Per-shard LRU + configurable cap.** Under a sustained drop-storm
against a router with >256 unique subscriber-with-drops ZIDs the
single mutex becomes a serialization point AND the LRU thrashes
(each fresh drop evicts a still-active subscriber). Two orthogonal
mitigations:

1. **Shard by ZID first byte** — 16 shards, each with its own
   `Mutex<BoundedDropsBySubscriberInner>` and CAP/16 entries. The
   evicted counter becomes a per-shard array, snapshotted with
   `.iter().sum()`. Reduces mutex contention 16× under drop-storm;
   preserves the total footprint (~10 KiB/face).
2. **Configurable cap** — expose `BoundedDropsBySubscriber::CAP`
   as a `Face::new` parameter, plumbed from a config knob (add to
   `zenoh::Config`? or a session-open parameter on the wasm
   wrapper?). Operators whose workload naturally hits the cap
   widen it rather than eating the LRU thrash.

Both are cleanly additive — the shape change here (add a container
type behind a trait method + WIT field) already carries the
extensibility needed. Neither is urgent: the M23 shape covers the
"prevent unbounded growth" goal for realistic workloads, and the
eviction counter surfaces the "you need M24" signal for consumers
who don't.
