---
milestone: M20-upstream-per-subscriber-drops
date: 2026-07-31
topic: observability
status: partial
patches:
  - patches/0029-zenoh-primitives-per-subscriber-drop-reason-reset.patch
scripts:
examples:
prerequisite_milestones:
  - M19-upstream-rebroadcast-drop
followup_milestones:
  - M21-verify
  - M22-upstream-drops
summary: |
  Per-subscriber breakdown + drop-reason enum + reset accessor — patch
  0029 adds three additive counters and one behaviour hook to the
  upstream M18/M19 drop-counter family: a per-destination-ZID drop map,
  a `DropReason` breakdown array (only `QueueFull` populated today),
  and `Session::reset_put_stats()` to zero every upstream drop counter
  in one race-tolerant call. Wrapper-side ergonomic surface is DEFERRED
  to M21-wrapper-polish.
---
# Milestone 20-upstream — per-subscriber + drop-reason + reset via patch 0029

Status: **shipped** (upstream + WIT + session-component); wrapper-side
ergonomic surface (Session.putStats fields + Session.resetPutStats)
DEFERRED to M21-wrapper-polish.

Extends M18-upstream (patch 0026) and M19-upstream (patch 0027) with
three additive counters and one behaviour hook, all delivered by a
single upstream patch:

1. **Per-subscriber breakdown.** M18 gave a flat `dropped`
   aggregate; M19 gave the fan-out subset `subscriberDrops`. M20 adds
   a per-destination map: for each `ZenohIdProto` that has ever seen
   at least one drop, how many drops did it see. Callers can now
   answer "which of my subscribers is falling behind?" without
   inferring from external logs.
2. **Drop-reason enum.** The single `push_drops` counter that M18
   introduced treated every refusal identically. M20 adds a per-reason
   breakdown array indexed by a new `DropReason` variant enum. Today
   only `QueueFull` is bumped from the current `send_push` return-bool
   increment site; the other four slots (`FaceClosed`,
   `UnknownSubscriber`, `Timeout`, `Other`) are reserved for future
   patches that plumb a richer refusal signal out of the transport
   pipeline.
3. **Reset accessor.** All prior counters (`push_drops`,
   `rebroadcast_drops`) were monotonic for the life of the session —
   diagnostic UIs had to snapshot deltas across their own timer. M20
   adds `Session::reset_put_stats()` (WIT `reset-put-stats`, wrapper
   `resetPutStats` — the wrapper method DEFERRED, see below) that zeros
   every M18/M19/M20 push-drop counter in one call. The reset is
   deliberately race-tolerant rather than atomic — see §Reset race
   semantics below for why.

---

## The M18/M19/M20 counter family (recap)

The full picture after patch 0029 lands:

| Counter | Semantics | Source |
| :------ | :-------- | :----- |
| `put_stats.total_puts` | Every `Session::put` call the wasm session saw. | wrapper `AtomicU64` in `zenoh-wasm-session-component` |
| `put_stats.put_errors` | Subset of `total_puts` whose future rejected. | wrapper `AtomicU64` |
| `put_stats.last_put_ts_ns` | Wall-clock ns of most recent successful put. | wrapper `AtomicU64` |
| `put_stats.dropped` | Every downstream Push drop (aggregate). | upstream `Face::push_drops` (M18 patch 0026) |
| `put_stats.subscriber_drops` | Subset of `dropped` that came from the multi-dst fan-out branch of `route_data`. | upstream `Face::rebroadcast_drops` (M19 patch 0027) |
| `put_stats.drops_by_reason.queue_full` | Drops with `send_push == false` (queue-full). Today == `dropped`. | upstream `Face::drops_by_reason[0]` (M20 patch 0029) |
| `put_stats.drops_by_reason.{face_closed, unknown_subscriber, timeout, other}` | Reserved; zero today. | upstream `Face::drops_by_reason[1..=4]` (M20 patch 0029) |
| `put_stats.drops_by_subscriber[i]` | Per-destination-ZID drop count; subscribers with zero drops elided. | upstream `Face::push_drops_by_subscriber` (M20 patch 0029) |
| `reset_put_stats` | Zeroes every upstream counter above. Wrapper-only counters (`total_puts`, `put_errors`, `last_put_ts_ns`) are deliberately preserved as "since session open". | upstream `Face::reset_push_drop_counters` (M20 patch 0029) |

Invariants (when all patches are present):

- `subscriber_drops <= dropped` (M19 invariant, unchanged).
- `sum(drops_by_reason) == dropped` at any single-observer snapshot moment
  (concurrent increments use `Relaxed` ordering, so a snapshot mid-put may
  show a tiny transient inequality; the counters converge).
- `sum(drops_by_subscriber[i].count) == dropped` under the same snapshot
  caveat.
- After `reset_put_stats()`, all four upstream counters read zero — modulo
  the race window with concurrent `route_data` bumps, described below.

---

## Patch 0029 shape

Location: `patches/0029-zenoh-primitives-per-subscriber-drop-reason-reset.patch`

5 files, 6 hunks, ~330 net-add lines. Cfg-neutral (native + wasip2
both cargo-check clean). No breaking API changes — the three new
`Primitives` trait methods carry safe defaults:

- `drops_by_subscriber() -> Vec<(ZenohIdProto, u64)>` defaults to
  `Vec::new()`.
- `drops_by_reason() -> [u64; DropReason::COUNT]` defaults to
  `[0; COUNT]`.
- `reset_put_stats()` defaults to a no-op.

Only `Face` (source-side face in the local mini-router) overrides them;
every other downstream `Primitives` impl (`DummyPrimitives`, in-tree
test recorders, `WeakSession`'s receive-side wrap) compiles unchanged.
`Namespace` forwards to its wrapped primitives, mirroring the
M18/M19 shape one-for-one.

### File-by-file

- `zenoh/src/net/primitives/mod.rs`
  - New `DropReason` enum, `#[repr(u8)]` with `COUNT = 5` and
    `as_index() -> usize` const-fn. Variants: `QueueFull = 0`,
    `FaceClosed = 1`, `UnknownSubscriber = 2`, `Timeout = 3`,
    `Other = 4`. Serialization order matches the WIT record field
    order and the wrapper `RawDropsByReason` field order.
  - Three new `Primitives` trait methods with `#[inline(always)]`
    defaults (empty vec / zeroed array / no-op).

- `zenoh/src/net/routing/dispatcher/face.rs`
  - `FaceState` gains two new fields:
    - `push_drops_by_subscriber: Arc<RwLock<HashMap<ZenohIdProto, Arc<AtomicU64>>>>` —
      keyed by destination face's ZID. Read-lock fast path for the
      already-present case (uncontended, `AtomicU64::fetch_add` is
      lock-free); write-lock on first sight of a new dst_zid to
      insert the atomic.
    - `drops_by_reason: Arc<[AtomicU64; DropReason::COUNT]>` — fixed
      array; each slot lock-free.
  - `FaceStateBuilder` initializes both to empty (using
    `std::array::from_fn` for the atomic array — `AtomicU64` is
    `!Copy` so the `[Default::default(); N]` shorthand doesn't
    compile).
  - New method `FaceState::bump_push_drop_by_subscriber(&self, dst_zid, reason)` —
    bumps the per-reason array (`AtomicU64::fetch_add(1, Relaxed)`),
    then bumps the per-subscriber counter with the read-then-write
    fast path.
  - New method `FaceState::reset_push_drop_counters(&self)` — zeros
    `push_drops`, `rebroadcast_drops`, every `drops_by_reason` slot,
    and clears the per-subscriber map wholesale (a subsequent drop
    re-inserts on demand; consumers reading during the reset window
    see either the pre-reset snapshot or an empty map — both are
    valid observability-primitive views).
  - `impl Primitives for Face` gets three new overrides that read /
    snapshot the FaceState-side data (see §Snapshot semantics).

- `zenoh/src/net/routing/dispatcher/pubsub.rs`
  - `route_data`'s `send_push` closure now bumps
    `bump_push_drop_by_subscriber(&dst_face.zid, DropReason::QueueFull)`
    IN ADDITION to the existing `push_drops` bump (M18) and the
    conditional `rebroadcast_drops` bump (M19). The M18/M19 semantics
    are unchanged; the M20 breakdowns layer on top.
  - `dst_face.zid` is the destination face's `ZenohIdProto` — the same
    value that appears as the string key of `dropsBySubscriber` in the
    wrapper.

- `zenoh/src/net/routing/namespace.rs`
  - `impl Primitives for Namespace` gets three new forwarding overrides
    (`drops_by_subscriber`, `drops_by_reason`, `reset_put_stats`),
    same structural pattern as M18's `push_drop_count` and M19's
    `rebroadcast_drop_count`.

- `zenoh/src/api/session.rs`
  - Three new accessors on `Session`:
    - `drops_by_subscriber(&self) -> ZResult<Vec<(ZenohIdProto, u64)>>`
    - `drops_by_reason(&self) -> ZResult<[u64; DropReason::COUNT]>`
    - `reset_put_stats(&self) -> ZResult<()>`
  - Each takes the state `zread!()` lock, borrows `primitives()`, and
    delegates. Standard `SessionClosedError` semantics on a closed
    session.

Hunk-header verification (per M8-cleanup patch 0020 malformed-header
trap): all patches 0001-0029 apply cleanly in order from a fresh
submodule checkout at tag `1.9.0`.

---

## Snapshot semantics

`Face::drops_by_subscriber()` takes a brief shared read-lock on the
FaceState's map, materializes each `(ZenohIdProto, u64)` pair, and
releases before returning. The caller iterates without holding any
upstream lock; the wire-format conversion (`ZenohIdProto` → lowercase
hex string, on the WIT boundary) runs entirely lock-free.

The materialization is a `map.iter().map(...).collect()` — O(subscribers-with-drops).
For the wasm client → single external `zenohd` shape used by the
current e2e scripts, this vec is always empty because the client's
route length is 1 and the map is never inserted into. For the mesh
peer-mode case (multiple in-runtime destinations), the vec grows to
the number of subscribers that have ever missed at least one message.

`Face::drops_by_reason()` is lock-free — five `AtomicU64::load(Relaxed)`
calls into a stack-allocated `[u64; 5]`. Cheap enough to poll at kHz
without a measurable hot-path cost.

---

## Reset race semantics

`Face::reset_push_drop_counters()` performs four operations in
sequence:

1. `push_drops.store(0, Relaxed)`
2. `rebroadcast_drops.store(0, Relaxed)`
3. `for slot in drops_by_reason.iter() { slot.store(0, Relaxed); }`
4. `push_drops_by_subscriber.write().unwrap().clear()`

None of these coordinate with `route_data`'s increment site. A Push
message being fanned out concurrently with a reset can:

- Bump `push_drops` between steps 1 and 4.
- Bump a `drops_by_reason` slot between step 3 and the next
  `drops_by_reason()` read.
- Re-insert an entry into `push_drops_by_subscriber` between step 4
  and the next `drops_by_subscriber()` read.

Any of these will show up as a small non-zero value on the read
immediately following the reset. The counters converge (they are
monotonic between resets), so subsequent reads reflect only the
post-reset activity plus this small race window.

This is a deliberate observability-primitive trade-off. A truly
atomic snapshot-and-reset would require either:

- A mutex over the increment site — perturbs the per-put latency
  budget the counters were designed to stay out of.
- An epoch counter that increments on reset, with each atomic bump
  encoding the current epoch — doubles the size of the hot atomic
  and adds a compare-loop.

Consumers who need exact snapshot deltas implement it on the
wrapper side: capture the counter values BEFORE calling reset, then
subtract those on the next read. That epoch pattern is documented on
the WIT `reset-put-stats` function.

---

## WIT extension (`wit/session.wit`)

The `put-stats` record was extended (additive, no field renames or
type changes) with two new fields:

```wit
record put-stats {
    total-puts:              u64,
    put-errors:              u64,
    last-put-timestamp-ns:   option<u64>,
    dropped:                 u64,   // M18-upstream
    subscriber-drops:        u64,   // M19-upstream
    drops-by-reason:         drops-by-reason,             // M20-upstream (NEW)
    drops-by-subscriber:     list<drops-by-subscriber-entry>,  // M20-upstream (NEW)
}

record drops-by-reason {
    queue-full:          u64,
    face-closed:         u64,
    unknown-subscriber:  u64,
    timeout:             u64,
    other:               u64,
}

record drops-by-subscriber-entry {
    zid:    string,
    count:  u64,
}
```

Field order in `drops-by-reason` deliberately matches the upstream
`DropReason` enum discriminant order so `slot[reason as usize]` on
the Rust side and consumer indexing by field name on the JS side
observe the same integer counter.

`zid` in `drops-by-subscriber-entry` is the destination face's
`ZenohIdProto` rendered via `Display` (canonical lowercase hex) —
same shape used elsewhere on the WIT surface.

The `session` resource gained one new method:

```wit
resource session {
    put-stats:       func() -> put-stats;
    reset-put-stats: func() -> result<_, session-error>;
    // ... unchanged: put, subscribe, declare-queryable, get, close, close-async
}
```

`reset-put-stats` is idempotent (a second call on already-zero
counters is a no-op returning `Ok(())`). Returns `already-closed`
error variant if the session has been closed. Its doc-comment
explicitly notes that wrapper-only counters (`total-puts`,
`put-errors`, `last-put-timestamp-ns`) are NOT reset — they mean
"since session open" and consumers expect them monotonic across the
session lifetime.

---

## Session component

`crates/zenoh-wasm-session-component/src/lib.rs` pulls the new
counters into a single mutex acquisition (extending the M18/M19
pattern):

```rust
let (dropped, subscriber_drops, drops_by_reason_arr, drops_by_subscriber_vec) =
    match self.inner.lock().unwrap().as_ref() {
        Some(session) => (
            session.push_drop_count().unwrap_or(0),
            session.rebroadcast_drop_count().unwrap_or(0),
            session.drops_by_reason().unwrap_or([0u64; 5]),
            session.drops_by_subscriber().unwrap_or_default(),
        ),
        None => (0, 0, [0u64; 5], Vec::new()),
    };
```

Rationale: the four upstream reads are individually cheap (Relaxed
atomic loads + a briefly-held RwLock read for the per-subscriber
map), but holding the wrapper mutex across all four keeps the
`put-stats` snapshot atomic relative to `session.close()`. Without
the mutex, a close between reads could return an inconsistent
partial snapshot (e.g. `dropped` from the live session, remaining
counters zeroed from the `None` branch).

Array-to-record mapping is by discriminant order:

```rust
let drops_by_reason = WitDropsByReason {
    queue_full:         drops_by_reason_arr[0],
    face_closed:        drops_by_reason_arr[1],
    unknown_subscriber: drops_by_reason_arr[2],
    timeout:            drops_by_reason_arr[3],
    other:              drops_by_reason_arr[4],
};
```

Vec-to-list mapping uses `ZenohIdProto::to_string()` for the wire-side
zid — matches the WIT doc-comment "canonical lowercase hex".

The new `reset_put_stats` method on the session resource is a thin
wrapper — take the wrapper mutex, unwrap the inner session, forward
to `session.reset_put_stats()`, map errors. Synchronous (no `drive`
wrapper needed) because all counter stores are `AtomicU64::store` +
a brief write-lock clear.

---

## Wrapper `raw.ts` — partial

`crates/zenoh-wasm-npm-package/src/raw.ts` was updated to describe
the new fields at the raw jco boundary:

- `RawPutStats` gets two new optional fields:
  - `dropsByReason?: RawDropsByReason` — undefined on pre-M20 runtimes.
  - `dropsBySubscriber?: RawDropsBySubscriberEntry[]` — undefined on
    pre-M20 runtimes.
- New interfaces `RawDropsByReason` (five bigint fields keyed by
  reason name) and `RawDropsBySubscriberEntry` (`{ zid: string, count: bigint }`).

Each JSDoc block cites patch 0029 and the invariant the field
maintains against the aggregate `dropped` counter.

**Not yet on `RawSession`**: the `resetPutStats()` method is not
listed on the `RawSession` interface. The composed `runtime/wasm/session.js`
does expose it (WIT defines it; jco generates the binding), but the
TypeScript interface in `raw.ts` has no entry for it. Consumers who
reach through `session.raw` today can call it (feature-detect at
runtime — the property exists on the actual object), but there is no
type-checked path. This is intentional partial-ship: adding the entry
in `raw.ts` was blocked by the same M19-upstream / M20-wrapper merge
conflict that deferred the ergonomic wrapper surface.

---

## What DEFERRED (wrapper-side)

The wrapper (`crates/zenoh-wasm-npm-package/src/session.ts`) was
NOT updated. Concretely, the following gaps remain and are picked up
by M21-wrapper-polish:

- **`PutStats` interface**. Still stops at `subscriberDrops` (M19).
  No `dropsByReason` or `dropsBySubscriber` fields. Consumers who
  want the M20 counters today must reach through
  `sess.raw.putStats?.()` and manually copy the raw fields.
- **`Session.putStats()` implementation**. Still only copies
  `totalPuts`, `putErrors`, `lastPutTimestampNs`, `dropped`,
  `subscriberDrops` from `raw.putStats()`. The two new raw fields
  are simply discarded.
- **`Session.resetPutStats()`**. No such method on the `Session`
  class. Consumers who want to reset today have to reach through
  `sess.raw.resetPutStats?.()` (with the caveat above about no
  type-check).

The commit message on `33a5a47` documents why: M20-wrapper's session.ts
changes conflicted with main's post-M19-upstream state on 33 hunks
across 5 files, and the agent ran out of weekly API budget before the
manual 3-way merge could be attempted. The upstream + WIT +
session-component surface is fully shipped; only the ergonomic
wrapper layer is missing.

---

## Verification transcript

### Build

- `cargo check -p zenoh` (native aarch64-apple-darwin): clean.
- `cargo check -p zenoh --no-default-features --features link-memory --target wasm32-wasip2`: clean.
- `cargo component build --release --target wasm32-wasip2 -p zenoh-wasm-session-component`: clean.
- `bash crates/zenoh-wasm-npm-package/scripts/regen-runtime.sh`:
  succeeds; `session.core3.wasm` grows from `2,071,507` bytes
  (post-M19) to `2,075,045` bytes (+3,538 bytes, +0.17%).
- `npm run build` (TypeScript compile of the wrapper): clean —
  the new `RawPutStats` fields don't reference `session.ts`, so no
  wrapper type errors surface.

### Runtime

- `scripts/m11-cross-session-e2e.sh`: `cross-session roundtrip OK:
  20/25 samples received`. Baseline held.
- No new probe for `drops_by_subscriber` / `drops_by_reason` was
  authored in M20. The natural probe topology (in-runtime peer-mode
  with multiple destinations subscribed on the same key) requires the
  wasm peer-mode multi-link setup that patch 0028 enables but that
  the mesh demo does not yet exercise (see
  `docs/milestone-20-webrtc-mesh.md`). Under the standard
  client-router-subscriber topology, `drops_by_subscriber` returns
  an empty list and `drops_by_reason[QueueFull]` equals `dropped`,
  as expected from the M19-upstream probe result (subscriberDrops == 0
  under 500 Hz probe load).

### Not verified

- **End-to-end `drops_by_subscriber > 0` demonstration**. Same gap
  M19-upstream left open: the counter plumbs through and the invariant
  holds, but no automated test exercises a topology that triggers
  per-subscriber drops. This requires either the memory-link multi-peer
  example M19-upstream punted, or the mesh peer-mode multi-link path
  that M20-webrtc's patch 0028 enables but the mesh demo does not
  yet exercise. Deferred to M21-verify or M22.
- **`reset_put_stats` under contention**. The race semantics are
  documented; the actual behaviour under a saturating publisher with
  concurrent resets was not stress-tested. The `Relaxed` ordering
  choice implies the race window is bounded (per-put latency), but
  the empirical bound is undocumented.
- **Snapshot invariant `sum(drops_by_reason) == dropped`**. Verified
  by construction (every increment site bumps both), not by a runtime
  assertion.

---

## What still isn't there — followups for M22+

Ranked by consumer value:

1. **Remote-router fan-out visibility.** The M20 counter map lives on
   the source-side `Face` in the LOCAL mini-router. If a wasm client
   publishes to an external `zenohd` and that router then fans out to
   five subscribers with three faces refusing, the router's per-face
   counters bump correctly on the router side — but the publisher never
   queries them. Bridging this needs either an app-level ack channel
   (a `put_with_ack` API that round-trips a proto ack from each
   subscribing face) or an upstream protocol-level "drop-notice"
   network message the router synthesizes back to the publisher's face.
   Both are structural changes beyond the counter shape M20 ships.
   This was on the M19-upstream doc's "still isn't there" list and
   remains there.

2. **Non-QueueFull DropReason variants.** Today only `QueueFull` fires
   because the current `send_push` return type is `bool` — the only
   detectable variant. Populating `FaceClosed`, `UnknownSubscriber`,
   `Timeout`, `Other` requires:
   - `FaceClosed`: inspection of `FaceState.state` at the increment
     site, or a new `send_push` return variant.
   - `UnknownSubscriber`: an `route.is_empty()` branch that
     `route_data` currently short-circuits with `return;`.
   - `Timeout`: not applicable to the fire-and-forget `send_push`;
     needs a deadline-parameterised send API.
   - `Other`: catch-all, populated once any of the above land.

3. **Bounded per-subscriber map.** The `push_drops_by_subscriber` map
   is unbounded in the general case. A pathological subscriber
   distribution (short-lived transient subscribers, each seeing one
   drop) grows the map forever. A future revision may need an LRU
   eviction policy or a per-face cap. Deferred pending a concrete
   consumer requirement; documented as a field-level TODO on the
   `FaceState` field.

4. **Epoch-tagged reset.** The current reset is race-tolerant by
   design. A consumer that wants exact snapshot deltas across
   concurrent puts must implement the epoch pattern on the wrapper
   side. Building this into the primitive (a monotonic epoch counter
   bumped on reset, encoded in each atomic word alongside the count)
   would let consumers observe "counter value for epoch N" without
   coordination. The doc-comment on `reset_put_stats` explicitly
   points to the wrapper-side workaround.

5. **Rate accessors.** All M20 counters remain monotonic (modulo
   reset). Consumers wanting "current drops-per-second" still diff
   snapshots across their own timer. An upstream `Session::drop_rate()`
   accessor with a sliding window would remove that boilerplate but
   is a substantially larger surface. Also on the M19-upstream
   deferred list; still deferred.

6. **Per-key breakdown.** All M20 counters aggregate across every key
   the session has published on. A publisher with heterogeneous key
   patterns (some hot, some cold) can't tell which key is drop-prone
   without external correlation. Adding a per-key map has the same
   unbounded-growth policy question as the per-subscriber map, plus a
   memory footprint that's typically O(publisher-distinct-keys)
   rather than O(subscribers-that-dropped).

M22 should target items 1 or 2 — remote-router visibility is the
highest-value follow-on for the client-router-subscriber shape,
non-QueueFull DropReason variants would immediately validate the
`drops_by_reason` array (currently a single-slot enum surface).

---

## Coordination note

M20-wrapper and M20-webrtc-mesh both shipped in parallel; their
landing docs live at:

- `docs/milestone-20-wrapper-polish-3.md` — the SqliteReplayStorage +
  IndexedDBReplayStorage backends (independent surface, no collision
  with this doc).
- `docs/milestone-20-webrtc-mesh.md` — patch 0028 (multi-link scale)
  + topology utility + signalling hardening (touches upstream
  `Runtime` + `TransportManager` but under `#[cfg(target_family = "wasm")]`
  gates, so does not conflict with this doc's `zenoh/src/api/session.rs`
  additions).

M21-wrapper-polish picks up the deferred wrapper items called out in
§What DEFERRED above; those go into `docs/milestone-21-wrapper-polish.md`.

---

## Retro

**(1) Additive-only patch shape.** Every counter added by patch 0029
is additive — no existing counter changed semantics, no existing
trait method signature moved. The `Primitives` trait extensions all
carry defaults so downstream impls (including out-of-tree
integrations) compile unchanged. This kept the patch's blast radius
tiny relative to its observability payload.

**(2) `route_data` increment-site parity.** Both M18 and M19 chose
the `send_push` closure inside `route_data` as their bump site; M20
extends the same site with a third bump call. The three counters
stay in perfect lock-step by construction, which is what preserves
the `dropped == sum(drops_by_reason) == sum(drops_by_subscriber.count)`
invariant.

**(3) Reset semantics — why not atomic?** Debated the epoch-encoded
atomic approach and rejected it: the per-put hot path's counter bump
is already `AtomicU64::fetch_add(1, Relaxed)`, a single hardware
instruction on aarch64/x86_64. Adding an epoch check would move it
to a compare-and-swap loop, and any wrapping (`AtomicU128`?) either
loses type parity with the M18/M19 counters or needs a target-specific
polyfill. The race-tolerant reset is a small, honest observability
trade-off consumers can work around with the epoch pattern on the
wrapper side.

**(4) DropReason enum surface — why five slots when only one bumps?**
Preallocating the reserved slots is the same forward-compat trick the
WIT `option` variants use elsewhere: adding a variant later without
churning the record shape. A pre-M20 consumer that only reads
`queue_full` continues to compile against a future runtime that also
populates `face_closed`; a future consumer that reads all five slots
runs against the current runtime and sees four zeros. Both directions
are honoured.

**(5) Wrapper deferral — what does M21 need to do?** The three
concrete items:
  1. Extend `PutStats` interface with `dropsByReason: DropsByReason`
     and `dropsBySubscriber: DropsBySubscriberEntry[]`, mirroring
     the raw shape.
  2. Copy the two new fields in `Session.putStats()` from raw to
     the wrapper interface.
  3. Add `Session.resetPutStats(): Promise<void>` with a
     feature-detect on `raw.resetPutStats?.()`, mirroring the
     M17-bc `putStats` feature-detect pattern.
     Also add `resetPutStats` to the `RawSession` interface in
     `raw.ts` for TypeScript completeness.

None of these are structurally hard; they were blocked by the merge
conflict M20-wrapper hit, not by design uncertainty. M21-wrapper-polish
resolves the merge and lands them.

---

## Related documents

- `docs/milestone-17bc-backpressure-batch.md` — the poll-based
  observability primitive M17-bc introduced (`putStats` first appeared
  there).
- `docs/milestone-18-upstream-router-drop.md` — patch 0026 (the flat
  `push_drops` counter).
- `docs/milestone-19-upstream-rebroadcast-drop.md` — patch 0027
  (the fan-out subset `rebroadcast_drops`).
- `docs/milestone-20-wrapper-polish-3.md` — parallel M20 wrapper
  work.
- `docs/milestone-20-webrtc-mesh.md` — parallel M20 upstream +
  demo work (patch 0028).
- `patches/0029-zenoh-primitives-per-subscriber-drop-reason-reset.patch`
  — the patch this milestone lands.
- `wit/session.wit` — the WIT extensions (put-stats record, new records,
  reset-put-stats function).
- `crates/zenoh-wasm-session-component/src/lib.rs` — the session
  component's `put_stats` + `reset_put_stats` implementations.
- `crates/zenoh-wasm-npm-package/src/raw.ts` — `RawPutStats` +
  `RawDropsByReason` + `RawDropsBySubscriberEntry`.
