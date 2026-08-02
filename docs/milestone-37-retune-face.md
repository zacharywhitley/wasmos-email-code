---
milestone: M37-retune-face
date: 2026-08-02
topic: dropnotice
status: shipped
patches:
  - patches/0055-dropnotice-per-task-retune.patch
scripts:
  - scripts/m33-dropnotice-e2e.sh
examples:
prerequisite_milestones:
  - M35-dropnotice-capability
  - M36-initsyn-bit
followup_milestones:
summary: |
  Per-task live retune of already-spawned per-face DropNotice
  wire-flush tasks. Adds `FaceState::drop_notice_wire_flush_cadence_ms`
  as an `Arc<AtomicU64>` slot read by the flush task on every tick;
  `TablesLock::update_config` swaps the slot value and the task
  observes it on the next iteration without abort/respawn. Sentinel
  0 = "no task should run". `FaceState::peer_supports_drop_notice`
  caches the M36 capability bit at face-creation so the M36 gate is
  preserved across retunes. Ships as patch 0055 (renumbered from
  0054 at merge because parallel M37-gate-audit landed 0054 first).
---
# Milestone 37 — Per-task retune of DropNotice wire-flush cadence

Status: **shipped** (patch 0055 — renumbered from 0054 at merge because parallel M37-gate-audit landed patch 0054 first). Closes the M35 landing doc
§M36-followup for live retune of already-spawned per-face
DropNotice flush tasks. The M35 patch (0052) plumbed
`observability.drop_notice_cadence_ms` through
`TablesLock::update_config` — but only faces constructed AFTER the
call picked up the new cadence. Already-spawned per-face tasks
kept their spawn-time cadence indefinitely. M36 (patch 0053)
picked up the InitSyn `SupportsDropNotice` capability bit
instead, deferring the per-task retune to M37 per user-scoped
agent-cap decision.

## Design

### Sentinel choice — `0` as "no task"

The M37 core mechanism is a live-mutable cadence carrier on
`FaceState`:

```rust
pub(crate) drop_notice_wire_flush_cadence_ms: Arc<AtomicU64>,
```

Chose a single `u64` with a `0` sentinel over the more
"correct" `Option<u64>` embedded in a `Mutex<Option<u64>>` for
three reasons:

1. **The flush task's hot path is a bare load.** The task's loop
   reads this value on every iteration to decide whether to sleep,
   retune, or exit. A relaxed atomic load is one ~1ns instruction; a
   `Mutex<Option<u64>>` would cost a full lock acquisition on every
   tick (cheap but not free) and would risk a deadlock if the
   handler ever reached back into the face.

2. **Value overloading is safe here.** A cadence of `0ms` would be a
   busy-spin — no operator would ever want it as a real cadence
   value. The resolver in `net::routing::dispatcher::tables`
   (`resolve_drop_notice_cadence`) already treats `Some(0)` as the
   disable path and produces `None` at the config layer; the
   Duration-to-u64 conversion in the M37 retune path clamps sub-1ms
   values to 1ms so a "sneak" 0 from a Duration source is
   impossible. `0` therefore unambiguously means "the task should
   not run".

3. **The four transitions collapse to one atomic swap.** The
   `swap` return value gives us the old value, and the branch on
   `old == 0 && new != 0` is the ONLY spawn trigger — the other
   three transitions (`n → m`, `n → 0`, `0 → 0`) share the "no
   spawn" path. A single atomic op decides both the state change
   AND the side effect.

Sentinel semantics summary:

| Old value | New value | Behaviour |
| ---: | ---: | :--- |
| `0` | `n > 0` | **Spawn** — no task was running, create one. |
| `n > 0` | `m > 0` | **Retune in place** — task reads `m` on next tick. |
| `n > 0` | `0` | **Signal exit** — task reads `0` on next tick, `break`s. |
| `0` | `0` | **No-op** — no task, no change. |

### FaceState carrier — `Arc<AtomicU64>` (not `AtomicU64`)

The atomic is wrapped in `Arc<>` so the spawned flush task can hold
its own clone of the same underlying storage — independent of the
`Arc<FaceState>`. The task uses `Weak<FaceState>` for the "face
alive?" check on each iteration, so its cadence-slot clone is the
only live reference to the atomic if the FaceState itself is
dropped. The task then reads `0`, breaks, and the Arc<AtomicU64>
is freed.

This lets the flush task avoid one Arc bump per tick (upgrading
`Weak<FaceState>` twice, once for the cadence load and once for
`emit_drop_notice`). A single upgrade suffices — the
`Arc<AtomicU64>` clone lives independently.

### M36 gate preservation — `peer_supports_drop_notice: bool`

The M36 patch (0053) added a `SupportsDropNotice` capability bit
that gates spawning at face-creation time: a face whose peer never
advertised the bit is skipped. M37 must preserve this across live
retunes — an operator who flips cadence from 0 to 250 mid-run must
NOT unmask wasted OAM frames at pre-M34 peers.

Solution: cache the M36 bit on `FaceState` at construction time:

```rust
pub(crate) peer_supports_drop_notice: bool,
```

Plain `bool` (not `AtomicBool`) — the value is set once at
`FaceStateBuilder::peer_supports_drop_notice(v)` and never mutated
after the `Arc::new(builder.build())` seal. `TablesLock::update_config`
reads it via `Arc<FaceState>` — read-only through the Arc, which
is fine for a `bool`.

The per-face walk in `update_config` composes the AND-gate:

```rust
let face_target = if face_state.peer_supports_drop_notice {
    target_ms
} else {
    0
};
```

A face with `peer_supports_drop_notice = false` stays clamped to 0
regardless of the operator's live cadence. The M36 gate composition
rule ("spawn ⇔ peer_supports AND cadence > 0") is preserved
byte-for-byte across the M35 config-side retune AND the M37
task-side retune.

### `TablesLock::update_config` walk

The walk runs unconditionally on every `update_config` call — NOT
gated on `cadence_changed`. Rationale: a face may have been
constructed with atomic=0 AFTER a previous `update_config(0)` but
BEFORE this call, while the intervening `TablesData` slot was
`None`. A subsequent `update_config(500)` where
`cadence_changed=false` (because the new cadence equals the
`TablesData` slot value that was overwritten by a *different*
observability update) would then leave that face silent forever.

Cheap either way: one atomic load per face (to check "already at
target"), one atomic swap per face when needed. Realistic router
face counts are dozens; this is O(n) with a tiny constant.

### `Face::emit_drop_notice` refactor — Face → FaceState delegation

The M37 flush task uses `Weak<FaceState>` (not `WeakFace`). That
means the emit logic — snapshot + callback + wire schedule — must
be callable via just `&FaceState`, without needing
`Arc<TablesLock>`.

Solution: moved `emit_drop_notice` and `try_schedule_drop_notice_oam`
from `Face` to `FaceState`. The Face variants now delegate. External
callers (tests using `face.emit_drop_notice()`) keep working
unchanged — the delegate is a thin one-liner.

The delegation reason: `TablesLock::update_config` walks
`Arc<FaceState>` values from `tables.data.faces`; it does NOT have
`Arc<TablesLock>` in scope (that lives on `Gateway`, and
`update_config` receives `&TablesLock` not `Arc<TablesLock>`).
Adding a `Weak<TablesLock>` cache to FaceState would work but is
strictly more state; delegating `emit_drop_notice` to FaceState is
smaller AND cleaner (the emit path never actually needed
`tables`).

### The flush task loop

```rust
loop {
    let current = cadence_slot.load(Ordering::Relaxed);
    if current == 0 {
        break;
    }
    tokio::time::sleep(Duration::from_millis(current.max(1))).await;
    let Some(state) = weak_state.upgrade() else {
        break;
    };
    let _ = state.emit_drop_notice();
}
```

Load-check-sleep-emit ordering:

* **Load before sleep.** A retune to 0 that lands DURING the sleep
  is picked up at the NEXT iteration's load. Worst-case latency
  for disable = current cadence (250-500ms typical). Acceptable.
* **Weak upgrade AFTER sleep.** The Face may have closed
  mid-sleep; the upgrade fails, we break. The TaskController's
  abort path (`state.task_controller.terminate_all` in
  `Face::send_close`) also fires — belt + suspenders.
* **`current.max(1)`.** Second-line defence against a sub-1ms
  cadence storing into the atomic (the resolver clamps at the
  config layer; the Duration → u64 conversion clamps too; this
  is the third clamp).
* **`emit_drop_notice` idempotent on empty aggregator.** Returns
  `None` and no-ops when nothing to flush; tick is cheap.

## Verification

### Rust integration tests

```
cargo test --manifest-path upstream/zenoh/zenoh/Cargo.toml \
    --lib --features "test unstable" \
    -- --test-threads=1 net::tests::regions::dropnotice
```

Output: **21 passed** (5 M33 + 4 M34 + 5 M35 + 3 M36 + **4 M37 new**).

M37 new tests:

* `m37_live_retune_existing_task_cadence` — spawn with 250ms →
  `update_config(500)` → next tick uses 500ms. Asserts atomic
  value AND continued OAM emission at the new cadence within a
  900ms window (> one 500ms tick).
* `m37_live_disable_existing_task_exits` — spawn with 250ms →
  `update_config(0)` → task exits within one tick. Asserts atomic
  value AND absence of new OAMs post-disable AND that the M18
  counter still bumped (disable silences wire only, not
  accounting).
* `m37_live_enable_from_disabled_spawns_task` — face constructed
  with `cadence_ms=0` → `update_config(250)` → task spawns.
  Asserts atomic value AND presence of OAMs after enable.
* `m37_live_enable_respects_m36_peer_gate` — face constructed
  with `drop_notice_supported=false` + `cadence_ms=0` →
  `update_config(250)` → atomic stays 0, no task spawns.
  Asserts the M36 gate is enforced by the per-face walk, not
  bypassed on live retune.

### Full `cargo test -p zenoh --features "test unstable" --lib`

**130 passed; 0 failed; 0 ignored** — M36 baseline was 126; the
4 new M37 tests are the entire delta.

### `cargo check` matrix

* Native (`aarch64-apple-darwin`) — clean, no new warnings.
* `wasm32-wasip2` (`--no-default-features --features
  link-memory`) — clean; the new field is a plain `Arc<AtomicU64>`
  which compiles on wasm without hostility (no thread APIs,
  no thread-local state).

### Wasm regen

`bash crates/zenoh-wasm-npm-package/scripts/regen-runtime.sh`
regenerated as follows:

* `session.core3.wasm`: 2 106 409 → 2 106 467 bytes (+58 bytes)
  — the per-face walk + retune method plus the FaceState field
  additions are behind wasm-opt but the code paths survive.
* `.baseline-hash` refreshed
  (`65566d812ace2239364d0f40c794dbdfa7f32775155aa4fcd6f693e12e15e33b`).
* Other core wasm modules (`.core.wasm`, `.core2.wasm`,
  `.core4.wasm`) unchanged.

WIT unchanged — no new config field or method crosses the
component boundary; M37 is entirely internal to the router.

### Baseline preservation

All baselines pass unchanged:

* `scripts/m11-cross-session-e2e.sh` — 20/25 samples received.
* `scripts/m33-dropnotice-e2e.sh` — 21 dropnotice tests
  (5 M33 + 4 M34 + 5 M35 + 3 M36 + 4 M37 new); test-count
  assertion updated from 17 → 21.

## Backward compatibility

* M34 wire protocol unchanged. Zero on-wire delta.
* M35 `TablesData::drop_notice_wire_flush_cadence` behaviour is a
  strict superset — the value is still consulted by
  `Gateway::new_transport_unicast` for new faces (as it did in
  M35). The M37 addition is the per-face walk that ALSO retunes
  existing faces.
* M36 gate is preserved — a face whose peer never advertised
  `SupportsDropNotice` stays silent through a live retune. The
  gate composition ("spawn ⇔ peer_supports AND cadence > 0") is
  enforced identically at face-creation time AND at every
  `update_config`.
* All 126 pre-existing lib tests pass unchanged; the 4 new M37
  tests are additive.
* `Face::emit_drop_notice` public API preserved as a delegate to
  `FaceState::emit_drop_notice` — no test-caller disruption.
* `Face::spawn_drop_notice_wire_flush(cadence: Duration)` public
  API preserved — the internal shape now retunes an existing
  task in place rather than spawning a duplicate. Callers who
  called it twice in quick succession used to get two racing
  tasks; they now get one task that reads the new cadence on its
  next tick. Semantics tighten (fewer redundant emits) but no
  observable regression on any known caller.

## M38-followup

Two loose ends surface as M38-scope work:

1. **Per-face cadence override.** The M37 walk applies the
   runtime-scoped cadence uniformly to every face. A large
   deployment may want to tune specific high-fanout faces (which
   contribute more drops) to a smaller cadence than default
   low-traffic faces. Would need:
   * a `HashMap<ZenohIdProto, u64>` override table on `TablesData`,
     mirroring the M20 `push_drops_by_subscriber` per-subscriber
     LRU shape.
   * an `observability.drop_notice_cadence_ms_overrides` config key
     (map from zid → ms), with the same M28-live-config-hook
     allow-list treatment.
   * `TablesLock::update_config` walk consults the override map
     before falling back to the runtime default.

2. **Snapshot the live cadence for observability.** An operator
   inspecting `admin/@/local/router/*` may want to see the
   per-face cadence in effect. The atomic is already there; a
   read-only accessor + an admin-space property + a Prometheus
   gauge would close the loop. Nice-to-have; not blocking any
   known caller.
