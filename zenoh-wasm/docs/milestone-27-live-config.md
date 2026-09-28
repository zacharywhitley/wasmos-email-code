---
milestone: M27-live-config
date: 2026-08-01
topic: observability
status: partial
patches:
  - patches/0040-face-drops-by-subscriber-live-resize.patch
scripts:
examples:
prerequisite_milestones:
  - M25-shard-cap-config
followup_milestones:
  - M28-live-config-hook
summary: |
  Live-update `drops_by_subscriber_cap` on running faces — patch 0040
  lands the `BoundedDropsBySubscriber::resize_cap` container primitive + a
  `TablesLock::update_config` walk; auto-invocation from a public
  config-change API is an M28 followup.
---
# Milestone 27-live-config — live-update `drops_by_subscriber_cap` on running faces

Status: **shipped** (upstream `BoundedDropsBySubscriber::resize_cap`
primitive + `TablesLock::update_config` wire-through; auto-invocation
from a public config-change API is an M28 followup — see §Followup
below for the reason).

Closes the M25-shard-cap-config §M26 followup gap: patch 0037 wired
`zenoh::Config::observability.drops_by_subscriber_cap` into
face-construction, but pre-existing faces kept their old cap after an
operator `update_config`. This milestone adds the container-level
`resize_cap` primitive + a `TablesLock::update_config` walk so any
call into that entry point resizes every live face's container in
place.

---

## Design

### Question 1: rebuild vs resize in place

**Chose resize in place.** Rationale:

- The M25 wire says `push_drops_by_subscriber: Arc<BoundedDropsBySubscriber>`
  on each `FaceState`. A rebuild would swap the whole `Arc`, which:
  1. Requires either a `Mutex<Arc<...>>` or an `ArcSwap<...>` on the
     field (a schema churn on the hot `bump()` path — every drop event
     would take one extra load + swap round-trip vs. today's direct
     `Arc::deref` + shard-mutex acquire).
  2. Loses every in-flight per-ZID counter — observability continuity
     for the operator's `dropsBySubscriber` map dies at each config
     flip.
- Resize in place keeps the `Arc` stable and preserves entries that
  fit under the new cap. In the common case (operator sees a rising
  `dropsBySubscriberEvicted` and widens the cap) it's a metadata-only
  update with zero eviction — every existing per-ZID count survives
  and the map keeps accumulating.
- Container internals cooperate: `cap_per_shard` was already a
  per-container scalar; promoting it to `AtomicUsize` gives `bump()`
  a lock-free read and `resize_cap` a lock-free publish. The shard
  eviction sweep on shrink reuses the same `min_by_key(last_tick)`
  scan as `bump()`'s overflow path, so eviction semantics match the
  natural drop-storm eviction path exactly.

Storing `cap_per_shard` as `AtomicUsize` costs one `Ordering::Relaxed`
load per `bump` call. In the pre-M27 shape it was a plain `usize`
field read — the atomic load compiles to the same single-instruction
load on every target we care about (x86_64, arm64, wasm32). No
measurable throughput impact.

### Question 2: which faces to update

**Skip faces whose per-shard cap is unchanged.** The compare key is
`div_ceil(cap, SHARDS).max(1)`, not the raw `cap` — two different
total caps can round to the same per-shard cap (e.g. `cap=64` and
`cap=32` both map to `cap_per_shard=2` and `cap_per_shard=2`
respectively — different caps, different per-shard bounds — but
`cap=256` and `cap=257` both round to `cap_per_shard=16` so a resize
between them is a no-op).

The check sits on the `TablesLock::update_config` side rather than
inside `resize_cap` itself: `resize_cap` unconditionally publishes
the new `cap_per_shard` (idempotent — `swap` on the atomic is safe)
and only skips the eviction sweep when `new >= old`. Doing the
compare at the caller lets us skip the atomic swap AND the eviction
loop entirely for the noop case, and keeps the primitive's contract
simple ("this is the new cap, enforce it").

---

## Config-update flow findings

The wire from `Config` → running face's cap goes through
`TablesLock::update_config(config: &Config) -> ZResult<()>` on
`zenoh/src/net/routing/dispatcher/tables.rs`. Pre-M27 the function:

1. Re-computed the interceptor-factory list from the new config.
2. Walked `tables.data.faces` and reinstalled interceptors per face.

Patch 0040 extends it to also:

3. Read `config.observability().drops_by_subscriber_cap()`, compare
   against `tables.data.push_drops_by_subscriber_cap`, and — if it
   changed — publish the new value and walk faces again to call
   `resize_cap` on each face whose per-shard cap would move.

**Gap surfaced during the investigation** (M28 followup): the
`TablesLock::update_config` entry point is `pub(crate)`, and the only
call site in the shipped tree is `zenoh/src/tests/interceptor_cache.rs`
(3 uses). There is no public `Session` / `Runtime` API that funnels
into it. The wasm session-open path (`crates/zenoh-wasm-session-component/src/open.rs`)
uses `Config::insert_json5` at construction only; the `Notifier<ExpandedConfig>`
`insert_json5` path is restricted to `plugins/` keys
(`upstream/zenoh/zenoh/src/api/config.rs:270-282`), so an operator
cannot flip a top-level `observability.drops_by_subscriber_cap`
through the notifier at runtime. Wiring an M27-callable public API
(e.g. a `Session::update_observability_config(...)` method or a
router-side JSON5 filter that recognizes non-`plugins/` keys) is out
of scope for M27 — the primitive is landed and hooked, and consumers
that want to trigger it programmatically today can do so through
`TablesLock::update_config` from a `#[cfg(feature = "internal")]`
context (matching the interceptor-cache tests' pattern).

---

## Implementation

### `BoundedDropsBySubscriber::resize_cap`

```rust
pub fn resize_cap(&self, new_cap: usize) {
    let new_cap_per_shard = new_cap.div_ceil(SHARDS).max(1);
    let old_cap_per_shard = self
        .cap_per_shard
        .swap(new_cap_per_shard, Ordering::Relaxed);
    if new_cap_per_shard >= old_cap_per_shard {
        // Growing / noop: no eviction; future bumps see the wider cap.
        return;
    }
    // Shrinking: walk shards, evict shard-local LRU until at cap.
    for (idx, shard_mutex) in self.shards.iter().enumerate() {
        let mut shard = shard_mutex.lock().expect("...");
        while shard.entries.len() > new_cap_per_shard {
            let victim = shard.entries.iter()
                .min_by_key(|(_, e)| e.last_tick)
                .map(|(zid, _)| *zid);
            if let Some(v) = victim {
                shard.entries.remove(&v);
                self.evicted.fetch_add(1, Ordering::Relaxed);
            } else { break; }
        }
    }
}
```

Behaviors:

- **grow / noop** (`new_cap_per_shard >= old`): metadata-only —
  atomic swap publishes the new cap; no shard mutexes touched, no
  entries lost, `evicted_count()` unchanged.
- **shrink** (`new_cap_per_shard < old`): each shard is locked
  briefly and its LRU entries dropped until it fits under the new
  bound. `evicted_count()` is bumped per victim, so the
  operator-visible `dropsBySubscriberEvicted` accounts for
  resize-induced evictions the same way natural drop-storm evictions
  do.
- **zero** (`new_cap == 0`): clamped to 1 per shard, matching the
  `with_cap(0)` degenerate case (documented on that constructor).

### `TablesLock::update_config` hook

Threaded after the interceptor-factory rebuild and face walk:

```rust
let new_cap = *config.observability().drops_by_subscriber_cap();
let cap_changed = tables.data.push_drops_by_subscriber_cap != new_cap;
if cap_changed {
    tables.data.push_drops_by_subscriber_cap = new_cap;
}
// ... interceptor walk on `tables` (read-lock) ...
if cap_changed {
    let effective_cap = new_cap.unwrap_or(DEFAULT_CAP);
    tables.data.faces.values().for_each(|face| {
        let target = effective_cap.div_ceil(SHARDS).max(1);
        if face.push_drops_by_subscriber.cap_per_shard() != target {
            face.push_drops_by_subscriber.resize_cap(effective_cap);
        }
    });
}
```

`None` → `DEFAULT_CAP` resolution matters: a face created before an
operator's first `update_config` call was built with
`BoundedDropsBySubscriber::new()` (== `with_cap(DEFAULT_CAP)`). If the
operator then flips `drops_by_subscriber_cap: None` → `Some(1024)`
via config, the `None`→`DEFAULT_CAP` resolution means the "before"
value we compare against is 256 (its actual cap), not `None`, so the
resize triggers. Symmetrically, resetting from `Some(N)` back to
`None` shrinks live faces back to `DEFAULT_CAP`.

---

## Verification

### Rust unit tests (authoritative)

5 new tests in `upstream/zenoh/zenoh/src/net/routing/dispatcher/face.rs`'s
`#[cfg(test)] mod tests`:

- `m27_resize_cap_shrink_evicts_lru_and_preserves_recent` —
  populate shard 0 with 15 entries under `with_cap(256)`
  (`cap_per_shard=16`), `resize_cap(64)` (`cap_per_shard=4`), assert
  `shard_len(0)==4`, `evicted_count()==11`, and the surviving
  entries are the 4 most-recently-inserted (LRU victims from the
  first 11 inserts, matching `bump`'s eviction ordering).
- `m27_resize_cap_grow_updates_cap_no_eviction` — verify grow-path
  is metadata-only (no eviction, `cap_per_shard` updates).
- `m27_resize_cap_noop_same_cap` — verify `resize_cap(same)` is a
  no-op (no eviction, cap unchanged).
- `m27_resize_cap_zero_clamps_to_one_per_shard` — verify `resize_cap(0)`
  clamps to 1 per shard, matching `with_cap(0)`.
- `m27_resize_cap_multi_shard_shrink` — populate every shard to
  its default cap, resize down, verify every shard shrinks to the
  new per-shard bound and evicted count matches 16 × 14 = 224.

Full suite (14 M23/M24/M25 + 5 M27 = 19):

```
cargo test --manifest-path upstream/zenoh/zenoh/Cargo.toml \
    --lib routing::dispatcher::face::tests
...
test result: ok. 19 passed; 0 failed; 0 ignored
```

The end-to-end `TablesLock::update_config` path is exercised by the
existing `zenoh/src/tests/interceptor_cache.rs` tests (which drive
`update_config` for the interceptor rebuild). The M27 hook runs on
that same path — an interceptor-flip test call now also walks the
observability-cap comparison (which is a no-op unless the test's
config contains an observability block; none do, so behavior is
byte-identical for those tests).

### Compilation

- `cargo check --manifest-path upstream/zenoh/zenoh/Cargo.toml` —
  clean.
- `cargo check --manifest-path upstream/zenoh/zenoh/Cargo.toml
  --no-default-features --features link-memory --target
  wasm32-wasip2` — clean.

### Baseline e2es

- `scripts/m11-cross-session-e2e.sh` — 20/25 samples (passing).
- `scripts/m22-observability-e2e.sh` — passing.
- `scripts/m23-lru-e2e.sh` — passing (script updated to accept the
  new 19-test count alongside the pre-M27 5/11/14 counts, so it
  stays portable across the M23/M24/M25/M27 patch stacks).
- `scripts/m25-shard-cap-config-e2e.sh` — passing.

---

## Files

- `patches/0040-face-drops-by-subscriber-live-resize.patch` — ~430
  diff lines. Modifies two upstream files:
  `zenoh/src/net/routing/dispatcher/face.rs` (promotes `cap_per_shard`
  to `AtomicUsize`, adds `resize_cap` method + 5 unit tests) and
  `zenoh/src/net/routing/dispatcher/tables.rs` (extends
  `TablesLock::update_config` to detect + apply cap changes).
- `scripts/m23-lru-e2e.sh` — extended the accepted-test-count check
  to include 19 (M23+M24+M25+M27).
- `docs/milestone-27-live-config.md` — this file.

---

## M28 followup

**Wire a public config-change API to `TablesLock::update_config`.**
The M27 primitive + hook is landed, but no public `Session` or
`Runtime` method funnels into `TablesLock::update_config` today
(`insert_json5` on the notifier rejects non-`plugins/` keys). An
operator who wants to widen `drops_by_subscriber_cap` on a running
router has to build against `#[cfg(feature = "internal")]` and call
`TablesLock::update_config` directly, matching the pattern that
`zenoh/src/tests/interceptor_cache.rs` uses.

Two reasonable M28 shapes:

1. **Add a public API on `Session` / `Runtime`** — e.g.
   `Session::update_config(cfg: &Config)` that funnels to
   `TablesLock::update_config`. Simplest, but semantics of arbitrary
   config replacement mid-flight are fraught (transport reconfigure,
   scouting mode change, etc.) — most fields are load-once and
   ignoring them silently is a UX trap. A safer shape is a narrower
   `Session::update_observability(...)` that only touches the
   observability block.
2. **Extend the `Notifier::insert_json5` allow-list** — recognize
   `observability/**` alongside `plugins/**` as a live-mutable
   prefix, and hook the notifier's `flume::Receiver<Notification>`
   subscribers to trigger `TablesLock::update_config` when they see
   an `observability/*` key. Fits Zenoh's existing config-change
   pattern (the plugin re-load path in adminspace.rs already
   subscribes to the notifier), and lets an operator flip the cap
   via the admin-space PUT that already exists.

Recommend option 2 — it reuses the flume-receiver pattern that
adminspace.rs already uses for plugin reloads, so the wiring is
mostly copy-paste, and it makes the knob operator-tunable from the
admin space without a new public API surface.
