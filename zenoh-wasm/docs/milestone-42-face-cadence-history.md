---
milestone: M42-face-cadence-history
date: 2026-08-02
topic: dropnotice
status: shipped
patches:
  - patches/0062-dropnotice-cadence-history.patch
scripts:
  - scripts/m33-dropnotice-e2e.sh
examples:
prerequisite_milestones:
  - M37-retune-face
  - M38-retune-override
  - M40-cadence-stats-surface
followup_milestones:
summary: |
  Adds a bounded per-face cadence-transition history ring (cap 16)
  surfaced through the new
  `Session::drop_notice_cadence_history(face_id)` accessor. Each
  entry is a `(timestamp_ms, cadence_ms)` tuple stamped on every
  write through the M37 retune funnel. Closes the "current cadence
  only" gap M40 (patch 0061) surfaced — an operator can now see
  cadence flap between two `drop-notice-gate-stats` snapshots.
  Additive WIT surface (new record + new method), no ABI break.
---
# Milestone 42 — face-cadence-history: bounded ring buffer of per-face cadence transitions

## Origin

M40-cadence-stats-surface (patch 0061) widened
`Session::drop_notice_gate_stats()` from a 2-tuple
`(face_id, outcome)` to a 3-tuple `(face_id, outcome, cadence_ms)`
so operators could observe the CURRENT per-face wire-flush cadence
alongside the M39 four-way gate outcome. That closed the "IS this
face's wire-flush task on and at what cadence?" question.

The M40 accessor stopped at the CURRENT value. An operator polling
`drop_notice_gate_stats` between two consecutive `update_config`
retunes saw only the LAST cadence value — a face whose cadence
flapped between values inside a debug window (say `250 → 500 → 250`
inside a 60 s interval) looked identical to a face that never
moved. Post-hoc reconstruction of the flap sequence needed a
higher polling rate than most metrics scrapers run at.

M42 closes that gap with a small bounded ring buffer of past
transitions per face.

## Deliverable

`Session::drop_notice_cadence_history(face_id: u64) -> Vec<(u64, u64)>`
— a new per-face accessor returning up to 16 past cadence
transitions, oldest first, each stamped with a wall-clock
timestamp (ms since Unix epoch) and the cadence value that was
written into the atomic at that transition.

The WIT surface is additive:

- New `cadence-history-entry { timestamp-ms: u64, cadence-ms: u64 }`
  record.
- New `session.drop-notice-cadence-history(face-id: u64) ->
  list<cadence-history-entry>` method.
- The existing `drop-notice-gate-stat` record shape is unchanged
  from patch 0061 — no ABI break.

## Design

### Storage: bounded VecDeque per face

`Arc<Mutex<VecDeque<(u64, u64)>>>` on `FaceState`, preallocated at
`FACE_CADENCE_HISTORY_CAP` (16). Rationale:

- **Bounded**: memory cost is `16 * (8 + 8) = 256 B/face` regardless
  of retune churn. On a 1000-face router that's ~256 KB — a
  rounding error against the per-face aggregator + push-drop-map
  footprint already in place.
- **VecDeque, not Vec**: FIFO is the natural pattern — new entries
  push to the back, oldest entries drop off the front when the
  ring is at cap.
- **Mutex, not lock-free ring**: write cadence is negligible (one
  push per retune, retunes are operator-scale events). The mutex
  hold-time is a `push_back` + optional `pop_front`; contention is
  essentially zero on this slot. Chosen over a lock-free ring for
  implementation simplicity, not for performance.
- **Arc<Mutex<...>>**: symmetric with the sibling
  `drop_notice_wire_flush_cadence_ms: Arc<AtomicU64>` field so
  future accessors that need to hand the ring to a background
  task can `Arc::clone` without copying.

### Write hook: single funnel through the M37 retune method

The M37 patch (0055) already established
`FaceState::retune_drop_notice_wire_flush_cadence_ms` as the
single method both write sites go through:

- `Gateway::new_transport_unicast` — the initial spawn via
  `Face::spawn_drop_notice_wire_flush(cadence)` calls straight
  into the retune method.
- `TablesLock::update_config` — the M37 per-face walk (extended
  in M38 patch 0057 for override composition) calls the retune
  method directly.

M42's ring push sits BEFORE the M37 `ms == 0 || old != 0` early
return inside `retune_...`, so history captures the full
transition set including:

- Initial spawns on ON_CAPABLE faces (1 entry per face at
  creation).
- Every `update_config` walk that actually changes the target
  cadence on this face. The tables.rs walk short-circuits
  `old == face_target` walks BEFORE calling into the retune
  method, so no-op walks don't push duplicate entries.

Faces resolving to any OFF variant at creation time
(`OFF_NON_CAPABLE`, `OFF_CADENCE_ZERO`,
`OFF_PER_FACE_OVERRIDE_ZERO`) skip the initial retune call —
there's no task to spawn. Their history stays empty until the
first `update_config` walk that changes their target cadence.
That's honest: an empty history means "no transitions ever
happened on this face" — the truth for an always-off face.

### Timestamp anchor: wall-clock ms since Unix epoch

```rust
std::time::SystemTime::now()
    .duration_since(std::time::UNIX_EPOCH)
    .unwrap_or_default()
    .as_millis() as u64
```

- Same wall-clock anchor
  `Session::put-stats.last-put-timestamp-ns` uses one layer up
  (nanoseconds there vs milliseconds here — ms is fine for
  cadence-transition granularity; retunes are operator-scale
  events, not sub-ms events).
- Operators correlating cadence transitions against zenohd logs
  / metrics scrapers read both series on the same time axis.
- `unwrap_or_default()` handles pathological pre-1970 clocks —
  the ring entry reads `0` and the read side surfaces `0`
  verbatim. No panic, no wrap.

Alternative considered + rejected: a `LazyLock<Instant>` boot
epoch. Boot-relative timestamps are useful for correlation
between events on the SAME process, but poor for
cross-process correlation with logs and metrics scrapers that
use wall-clock. For an operator debug tool the wall-clock
anchor wins.

## Wired surface

- **`upstream/zenoh/zenoh/src/net/routing/dispatcher/face.rs`** —
  new `FaceState.drop_notice_cadence_history:
  Arc<Mutex<VecDeque<(u64, u64)>>>` field; new
  `FACE_CADENCE_HISTORY_CAP: usize = 16` constant; the write hook
  inside `retune_drop_notice_wire_flush_cadence_ms`.
- **`upstream/zenoh/zenoh/src/api/session.rs`** — new
  `Session::drop_notice_cadence_history(face_id: u64) ->
  Vec<(u64, u64)>` accessor. Same closed-session /
  non-static-runtime / poisoned-lock fallbacks (empty `Vec`)
  patch 0056/0061 established. Additional "unknown face id →
  empty Vec" branch.
- **`upstream/zenoh/zenoh/src/net/tests/regions/dropnotice.rs`** —
  two new integration tests:
  - `m42_cadence_history_captures_initial_spawn` — ON_CAPABLE
    face immediately post-creation has exactly one history entry
    with cadence=250 (M34 default). Asserts both the router-side
    `Mutex<VecDeque>` directly AND the Session accessor's
    `Vec<(u64, u64)>` projection.
  - `m42_cadence_history_captures_retune` — baseline ON_CAPABLE
    face at 250 → live `update_config` to 500 → history grows
    from 1 to 2 entries, oldest carrying 250 and newest carrying
    500; the accessor's newest-timestamp ≥ oldest arm nails the
    oldest-first iteration order.
- **`wit/session.wit`** — new `cadence-history-entry` record + new
  `session.drop-notice-cadence-history(face-id: u64) ->
  list<cadence-history-entry>` method. Additive to the existing
  session interface — no widening of any pre-M42 record shape.
- **`crates/zenoh-wasm-session-component/src/lib.rs`** — new
  `GuestSession::drop_notice_cadence_history` delegates to the
  upstream Session accessor and projects the `Vec<(u64, u64)>`
  into `Vec<WitCadenceHistoryEntry>`.
- **`crates/zenoh-wasm-session-component/src/bindings.rs`** —
  regenerated by `cargo component build` (via
  `scripts/regen-runtime.sh`). Adds the `CadenceHistoryEntry`
  `#[repr(C)]` struct and threads the cabi export shims for the
  new accessor.
- **`crates/zenoh-wasm-npm-package/src/raw.ts`** — new
  `RawCadenceHistoryEntry` interface + new optional
  `dropNoticeCadenceHistory?(faceId: bigint):
  RawCadenceHistoryEntry[]` method on `RawSession`.
- **`crates/zenoh-wasm-npm-package/src/session.ts`** — new
  `CadenceHistoryEntry` public interface + new
  `Session.dropNoticeCadenceHistory(faceId: bigint):
  Promise<CadenceHistoryEntry[]>` wrapper with feature-detect
  warn-once for pre-M42 raw runtimes.
- **`crates/zenoh-wasm-npm-package/runtime/wasm/**`** —
  regenerated: `session.core3.wasm` + `.baseline-hash` + the
  auto-generated `interfaces/zenoh-runtime-session.d.ts`.

## Correlation contract

An operator can safely correlate `drop-notice-gate-stats` and
`drop-notice-cadence-history`:

- The `cadence-ms` in the LAST entry of
  `drop-notice-cadence-history(face_id)` equals the
  `cadence-ms` in the corresponding `drop-notice-gate-stat`
  entry (both read the same M37 atomic slot at the write site).
- If `drop-notice-gate-stats` reports `cadence-ms > 0` for a
  face, `drop-notice-cadence-history(face_id)` MUST have at
  least one entry (the initial spawn).
- The converse is NOT guaranteed — a face reporting
  `cadence-ms == 0` may still have history entries (e.g., a
  face that started ON_CAPABLE at 250, then an `update_config`
  disabled it, records both transitions in the ring even
  though the current cadence is 0).

## Verification

- `cargo test -p zenoh --features "test unstable" --lib -- net::tests::regions::dropnotice --test-threads=1`
  — 37/37 passing (35 baseline + 2 new M42).
- `cargo test -p zenoh --features "test unstable" --lib`
  — 146/146 passing (144 baseline + 2 new M42).
- `cargo check -p zenoh` native + wasm32-wasip2 clean.
- `npm run build` in `crates/zenoh-wasm-npm-package` clean.
- `scripts/regen-runtime.sh` — wasm baseline regenerated (new
  `.baseline-hash`); `interfaces/zenoh-runtime-session.d.ts`
  includes the new `CadenceHistoryEntry` record + the new
  `dropNoticeCadenceHistory` method.

## ABI additivity

Unlike M40 (patch 0061), which widened an existing WIT record
with a required field (a hard ABI break on the record shape),
M42 is ABI-additive:

- New record type (does not conflict with anything).
- New method on the session resource (pre-M42 transpiled
  artifacts don't expose it; the wrapper feature-detects with
  a warn-once and returns an empty array).

No pre-M42 wrapper or transpiled artifact breaks. The wasm
baseline is still regenerated in the same commit so consumers
using the shipped baseline get the new accessor immediately;
downstream consumers wrapping the WIT independently can pick
up the additive change at their own pace.

## Followups

Not in scope for M42 (each is its own future milestone):

- Configurable ring cap via `observability.face_cadence_history_cap`
  — deferred; 16 is a sensible default for the "post-hoc flap
  reconstruction" use-case, and a live-mutable cap adds
  `TablesLock::update_config` complexity that hasn't been
  justified by a real workload yet.
- Per-face cadence-history clearing accessor — deferred; the
  ring is small enough that a diagnostic loop can just diff
  successive snapshots without needing a reset.
- Ring push semantics for the OFF-at-creation paths in
  `Gateway::new_transport_unicast` — deferred; the honest
  "empty ring means no transitions" semantics is preferred over
  a synthetic "cadence=0 at t=0" entry. If a real operator
  need surfaces later this can be added as an additive push
  at the gateway.rs OFF branches.
