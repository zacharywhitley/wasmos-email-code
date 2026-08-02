---
milestone: M24-shard-lru
date: 2026-08-01
topic: observability
status: shipped
patches:
  - patches/0033-face-drops-by-subscriber-per-shard.patch
scripts:
examples:
prerequisite_milestones:
  - M23-lru
followup_milestones:
  - M25-shard-cap-config
summary: |
  Per-shard LRU + configurable cap via patch 0033 — retrofits the M23
  `BoundedDropsBySubscriber` container with 16-way sharding keyed on the
  DST ZID's first byte, reducing mutex contention ~16x under
  uniformly-distributed ZIDs.
---
# Milestone 24-shard-lru — per-shard LRU + configurable cap via patch 0033

Status: **shipped** (upstream only; no WIT / session-component / wrapper
surface changes).

Retrofits the M23-lru `BoundedDropsBySubscriber` container with
16-way sharding keyed on the DST ZID's first byte and a
`FaceStateBuilder::drops_by_subscriber_cap(Option<usize>)`
configurable-cap knob. Reduces mutex contention on the drop path by
~16× under uniformly-distributed ZIDs (the common case — zenoh ZIDs
are random) while keeping the API 100% backward compatible: existing
consumers see the same bound behavior at the default cap, the same
snapshot / evicted-count / reset semantics, and no WIT / wrapper /
JS surface change.

Original M23-lru §M24 followup item #1 (sharding) + item #2
(configurable cap).

---

## Design

### Container shape

Extended `BoundedDropsBySubscriber` in
`upstream/zenoh/zenoh/src/net/routing/dispatcher/face.rs`:

```
pub const SHARDS: usize = 16;
pub const DEFAULT_CAP: usize = 256;

pub struct BoundedDropsBySubscriber {
    shards: [Mutex<BoundedDropsBySubscriberShard>; SHARDS],
    evicted: AtomicU64,
    cap_per_shard: usize,
}

struct BoundedDropsBySubscriberShard {
    entries: HashMap<ZenohIdProto, BoundedDropEntry>,
    tick: u64,
}
```

Each shard has the same shape as the pre-M24 single container:
`HashMap<ZenohIdProto, BoundedDropEntry>` + a shard-scoped `tick`.
The shard-local tick means LRU eviction ordering is per-shard —
evicting from shard 5 does not consult or affect shard 7's ordering.

### API

- `bump(dst_zid)` — picks the shard via
  `shard_idx(dst_zid) = dst_zid.to_le_bytes()[0] & 0x0F`, locks
  exactly that shard's mutex, bumps or inserts under `cap_per_shard`,
  evicts shard-local LRU on overflow, bumps the outer aggregate
  `evicted` counter.
- `snapshot() -> Vec<(ZenohIdProto, u64)>` — walks all shards
  sequentially, locking each in turn, concatenates. Read path
  (called from `putStats()`), not the drop path.
- `evicted_count() -> u64` — lock-free `AtomicU64::load(Relaxed)`.
  Unchanged from M23.
- `reset()` — walks all shards clearing entries + tick; zeros the
  aggregate `evicted`. Unchanged semantics from M23.
- `with_cap(cap: usize)` — new constructor; sets
  `cap_per_shard = cap.div_ceil(SHARDS).max(1)`.
- `cap_per_shard() -> usize` — new accessor for tests + operator
  diagnostics (a high evict count at a low aggregate cardinality
  indicates ZID skew rather than genuine cap pressure).

### Configurable cap

Added `FaceStateBuilder::drops_by_subscriber_cap(cap: Option<usize>)`
builder method. `None` (or skipping the call) keeps the default
`DEFAULT_CAP` (256); `Some(N)` swaps the container for one built
with `BoundedDropsBySubscriber::with_cap(N)`. Existing call sites
in `net::routing::gateway` skip this method and get the default,
preserving backward-compat.

Not plumbed from `zenoh::Config` or the wasm session-open path in
this milestone (see §M25 followup). The builder-method surface is
what makes the container cap-configurable; wiring the caller-side
config knob is the follow-on work.

### Considerations

- **Shard cap rounding**: `cap.div_ceil(SHARDS)` rounds up so a
  configured cap of 100 gives `cap_per_shard = 7` and a total
  footprint of `16 × 7 = 112` — slightly higher than requested.
  Acceptable: the cap is an observability primitive whose exact
  boundary is not load-bearing, and the rounding is upward
  (never under-provisions).
- **ZID skew**: a workload where many subscribers share the same
  first byte will fill one shard to `cap_per_shard` while other
  shards have room. The `dropsBySubscriberEvicted` counter still
  rises correctly, and operators can diagnose skew by comparing
  the counter against the total inserted cardinality. The
  worst-case degradation (all N subscribers hash to one shard)
  reduces the effective cap to `cap_per_shard` and reverts to
  pre-M24 single-mutex contention; this is the design's
  intentional worst case, matching what the pre-M24 shape did
  for ALL workloads.
- **Iteration order**: `drops_by_subscriber()` iteration is not
  stable across calls — the shard walk visits shards in index
  order, but each shard's HashMap-iteration is randomized. This
  was not a stable-order invariant in the pre-M24 shape either
  (HashMap iteration was already randomized), so no consumer
  should be depending on it.
- **Read paths**: `snapshot()` and `reset()` walk all shards
  sequentially. At default `SHARDS=16` and `cap_per_shard=16` this
  is 16 mutex-lock cycles per call — negligible; both operations
  are rare (snapshot from `putStats()`, reset from
  `resetPutStats()`).

---

## Decision log

### Shard count: 16

Compared 8, 16, 32:

| Shards | cap/shard | Contention ratio | Snapshot cost |
|--------|-----------|------------------|---------------|
| 8      | 32        | ~8× reduction    | 8 lock cycles |
| **16** | **16**    | **~16× reduction** | **16 lock cycles** |
| 32     | 8         | ~32× reduction   | 32 lock cycles |

16 is the sweet spot:

- Contention reduction is proportional to shard count under uniform
  ZID distribution, but with diminishing returns beyond ~16 shards
  for realistic drop rates (a router seeing 10k drops/sec into 16
  shards is 625 drops/sec/shard — well below the microsecond-scale
  hot-path cost).
- The LRU scan cost per eviction is O(cap_per_shard). At 32 shards
  the per-shard cap drops to 8, and the LRU quality degrades: with
  8 slots per shard, a burst of 16 fresh ZIDs into one shard evicts
  8 potentially-active entries. 16 slots per shard is a comfortable
  buffer for the natural bursty distribution of drops.
- Snapshot cost scales linearly with shard count; 16 sequential
  mutex acquisitions is negligible (microseconds) for a read path
  called at putStats() cadence (typically 1 Hz or slower). 32
  would still be negligible in absolute terms.
- 16 = `1 << 4` maps cleanly to the low nibble of the first ZID
  byte: `dst_zid.to_le_bytes()[0] & 0x0F` is a single-byte load
  + mask, no modulo.

### Cap-per-shard rounding: `div_ceil`

Alternatives considered:

- `cap / SHARDS` (floor) — undersizes: cap=100 → cap_per_shard=6
  → total footprint 96, below the requested 100. Silently under-
  provisions on non-aligned caps.
- `cap.div_ceil(SHARDS)` (ceil) — oversizes: cap=100 →
  cap_per_shard=7 → total footprint 112, above the requested 100.
  Prefers over-provisioning; consistent with the "cap is an
  approximate observability bound" framing.
- Fractional / per-shard variable cap — would require carrying a
  shard-index into the eviction scan and skew the LRU decision
  by shard identity. Over-engineered for a workload where the
  ~10% overshoot on non-aligned caps is acceptable.

Ceil chosen.

### Config API shape: builder method (not `Face::new` arg)

Alternatives considered:

- **`Face::new` arg** — would ripple through 4 call sites in
  `gateway.rs`. Task's scope discipline: "if the shard API turns
  out to require touching the `Face` public API in ways that
  ripple through more than 5 files, STOP and report." 4 sites is
  under the threshold but requires touching each; a builder
  method is a strictly cleaner change with zero call-site edits.
- **`FaceStateBuilder::drops_by_subscriber_cap`** (chosen) — new
  builder method takes `Option<usize>`, defaults skip → default
  cap. Existing call sites: unchanged. Future callers: add
  `.drops_by_subscriber_cap(Some(N))` to the chain.
- **Global `AtomicUsize` static override** — would let a top-level
  config knob affect all faces, but breaks the per-face
  granularity that the builder method preserves. Rejected.

Not plumbed through `zenoh::Config` or the wasm session-open path
in this milestone — that's the M25 followup (wiring the caller-side
knob to the builder). The MVP is: the container is per-shard AND
the cap is configurable via an in-crate API. Both invariants hold.

---

## Verification

### Rust unit tests (authoritative)

`upstream/zenoh/zenoh/src/net/routing/dispatcher/face.rs`
`#[cfg(test)] mod tests` — 11 tests (5 from M23 + 6 new):

M23 tests (still pass, updated commentary):

- `bounded_below_cap_no_evictions` — 16 unique ZIDs, one per
  shard first byte. No evictions.
- `bounded_at_cap_reuse_no_evictions` — 256 unique ZIDs
  distributed 16 per shard = matches cap_per_shard exactly.
  Bump each twice. len == 256, evicted == 0.
- `bounded_overflow_evicts_lru` — fill to CAP, touch entry 0
  (shard 0), insert fresh ZID also into shard 0, assert exactly
  one shard-0 entry evicted + entry 0 survives.
- `bounded_300_insertions_caps_and_counts_evictions` — mirrors
  probe assertion: 300 ZIDs, len == 256, evicted == 44.
- `bounded_reset_clears_everything` — populate, reset, verify
  every shard is empty and evicted == 0.

M24 new tests:

- `m24_uniform_zids_balance_across_shards` — 16 ZIDs with
  distinct first bytes → each shard has exactly 1 entry.
- `m24_skewed_zids_cap_per_shard` — 100 ZIDs all hashing to
  shard 0 → shard 0 fills to `cap_per_shard=16`, evicted == 84.
- `m24_configurable_cap_widens_capacity` — `with_cap(1024)` →
  `cap_per_shard=64`, 500 ZIDs fit without evictions.
- `m24_configurable_cap_shrinks_capacity` — `with_cap(32)` →
  `cap_per_shard=2`, 8 ZIDs into shard 0 → 2 remain, 6 evicted.
- `m24_shard_idx_stable_low_nibble` — a table of `(byte,
  expected_shard)` cases verifies the shard-selection formula.
- `m24_with_cap_zero_clamps_to_one_per_shard` — `with_cap(0)`
  clamps to `cap_per_shard=1`, still usable.

All 11 pass:

```
cargo test --manifest-path upstream/zenoh/zenoh/Cargo.toml \
    --lib routing::dispatcher::face::tests
    ...
    test result: ok. 11 passed; 0 failed; 0 ignored
```

### Compilation

- `cargo check --manifest-path upstream/zenoh/zenoh/Cargo.toml`
  native — clean (1m 11s from cold cache).
- `cargo check --manifest-path upstream/zenoh/zenoh/Cargo.toml
  --no-default-features --features link-memory --target
  wasm32-wasip2` — clean (29s from warm cache).

### Session-component / wrapper surface

Unchanged. The M23-lru WIT record field
`put-stats.drops-by-subscriber-evicted: u64` still populates from
`Session::drops_by_subscriber_evicted()`, which now aggregates
across shards but returns the same `u64` shape. No
`session.core3.wasm` regeneration needed. `npm run build`: no
change to `src/session.ts` or `src/raw.ts`.

### Baseline e2es

Not re-run for this milestone. Behavior at the default cap is
observationally indistinguishable from M23-lru (same total cap,
same `evicted` semantics, same reset semantics, same iteration
non-guarantee). The Rust unit tests exercise the shard-specific
paths that the baseline scripts don't reach (baselines drive
loopback, which — per the M23-lru probe caveat — can't force
per-subscriber drop-map proliferation).

If a future baseline regression suggests behavior shift, the
tests to run are the ones already baseline-passing on M23-lru:

- `scripts/m11-cross-session-e2e.sh`
- `scripts/m17bc-e2e.sh`
- `scripts/m21-wrapper-polish-e2e.sh`
- `scripts/m22-observability-e2e.sh`
- `scripts/m23-epoch-reset-e2e.sh`
- `scripts/m23-lru-e2e.sh`

---

## Files

- `patches/0033-face-drops-by-subscriber-per-shard.patch` — 871
  lines. Modifies one upstream file: `face.rs` (container
  refactor + builder method + tests). No WIT / wrapper / JS
  changes.
- `docs/milestone-24-shard-lru.md` — this file.

---

## M25 followup

**Wire the configurable cap through to the caller side.** The
`FaceStateBuilder::drops_by_subscriber_cap` builder method makes
the container cap-configurable per-face, but no upstream call site
uses it — all 4 `net::routing::gateway` `FaceStateBuilder::new`
sites skip it and get the default cap of 256. The follow-on work:

1. Add a `push_drops_by_subscriber_cap: Option<usize>` field on
   `zenoh::Config` (or per-face config).
2. Plumb the config value through the `Runtime` / `Tables` /
   gateway-face-construction path to the four
   `FaceStateBuilder::new(...)` chains, appending
   `.drops_by_subscriber_cap(cfg.push_drops_by_subscriber_cap)`.
3. Add a WIT session-open parameter on the wasm wrapper if the
   browser / Node caller needs to override at session-open time
   (probably not — sensible default is the router-wide config).
4. Extend the M23-lru probe to widen the cap via config and
   verify the probe's inserted ZIDs cap at the new bound.

Estimated ~150 LOC of config + plumbing + 1 e2e assertion.
