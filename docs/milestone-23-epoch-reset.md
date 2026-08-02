---
milestone: M23-epoch-reset
date: 2026-08-01
topic: observability
status: shipped
patches:
  - patches/0032-put-stats-reset-epoch.patch
scripts:
  - scripts/m23-epoch-reset-e2e.sh
examples:
  - crates/zenoh-wasm-npm-package/examples/epoch-reset-example.mjs
prerequisite_milestones:
  - M21-wrapper-polish
  - M22-observability
followup_milestones:
  - M24-rate-reset
  - M25-regen-canary
summary: |
  Cursor-anchored `resetPutStats` (epoch reset) — patch 0032 + WIT
  extension + wrapper extension. Ops consumers can now stamp an
  application epoch on the reset and correlate `dropped == 42` with the
  reset that started counting.
---
# Milestone 23 — Cursor-anchored `resetPutStats` (epoch reset)

**Status:** Shipped. Upstream patch 0031 + WIT extension + wrapper
extension + end-to-end example.

## Background

M21-wrapper-polish left a punch item — *"Cursor-anchored
`resetPutStats`. Today's contract is best-effort; a cursor-based
'reset everything with seq <= N' variant would let consumers correlate
a reset with an application epoch."* ([`docs/milestone-21-wrapper-polish.md`](milestone-21-wrapper-polish.md)
§"What M22 would need"). M22 shipped the observability polish
(`PutStatsRateReporter`, reset-semantics doc refresh) but did not
close that item.

M22-observability's reset landing ([`wit/session.wit`](../wit/session.wit)
`reset-put-stats`) documented the empirical race semantics: reset is
NOT atomic vs. concurrent puts; deltas can straddle the boundary.
Callers of `putStats()` that see `dropped == 42` have no way to tell
whether "42 drops since app startup", "42 drops since some earlier
`resetPutStats()` call", or "42 drops since a concurrent
diagnostics consumer just reset the counters." Every ops-shaped
consumer ends up wrapping their own epoch bookkeeping around the
plain reset.

M23 closes this by giving the reset an application-supplied cursor
that the same `putStats()` snapshot carries back. The variant is
additive — the plain `resetPutStats()` still works exactly as
before, and mixed use is deliberate: the plain variant leaves the
epoch slot alone so a caller who chose not to anchor a reset does
not accidentally zero out a previous cursor.

## Item 1 — Upstream patch 0031

`patches/0031-put-stats-reset-epoch.patch` — additive Primitives
trait methods plus a per-`Face` cursor slot:

```rust
// zenoh/src/net/primitives/mod.rs — trait defaults
fn reset_put_stats_at_epoch(&self, _epoch: u64) {
    self.reset_put_stats();   // ignore epoch on impls that don't override
}
fn reset_epoch(&self) -> u64 { 0 }
```

```rust
// zenoh/src/net/routing/dispatcher/face.rs — FaceState field
pub(crate) reset_epoch: Arc<AtomicU64>,
```

Only `Face` (source-side face in the local mini-router) overrides.
`Namespace` forwards to its wrapped `Face`. Every other
`Primitives` impl (`DummyPrimitives`, `WeakSession`, `Namespace`
receive-side, test recorders) inherits the trait default that
collapses the epoch-anchored reset back to the plain
`reset_put_stats` — so no other impls needed to change.

The epoch is stamped with `AtomicU64::store(Relaxed)` — same
ordering as the counter atomics — because the epoch is an
observability primitive, not a synchronization barrier. Consumers
that need a stronger happens-before have the same wrapper-side
snapshot-and-diff option they had for the counters.

`Session::reset_put_stats_at_epoch(epoch: u64) -> ZResult<()>` and
`Session::reset_epoch() -> ZResult<u64>` sit alongside the M20
`reset_put_stats` and per-counter accessors — same
`SessionClosedError` return shape and the same read-under-the-
primitives-lock pattern.

`0` is the "unset" sentinel: a caller reading `reset_epoch() == 0`
cannot tell whether "epoch 0 was stamped" or "no epoch stamped."
Callers that need the distinction MUST NOT use `0` as a live epoch
(same convention `putStats.lastPutTimestampNs` uses for `None`).

## Item 2 — WIT surface

`wit/session.wit`:

```wit
put-stats: record {
    ...
    /// Cursor stamped by the most recent reset-put-stats-at-epoch call
    reset-epoch: u64,
}

resource session {
    /// Plain reset — leaves reset-epoch slot alone. When to use vs.
    /// the M23 companion is documented at the WIT method level.
    reset-put-stats: func() -> result<_, session-error>;
    /// Cursor-anchored reset — same clear as plain, plus stamps epoch.
    reset-put-stats-at-epoch: func(epoch: u64) -> result<_, session-error>;
}
```

## Item 3 — Wrapper surface

`crates/zenoh-wasm-npm-package/src/session.ts`:

```ts
interface PutStats {
    ...
    resetEpoch: bigint;   // 0n = unset sentinel
}

class Session {
    resetPutStats(): Promise<void>;
    resetPutStatsAtEpoch(epoch: bigint | number): Promise<void>;
}
```

- The `number | bigint` union on the wrapper accepts millisecond
  timestamps from `Date.now()` without forcing every caller to
  spell `BigInt(Date.now())`. Coercion happens at the wrapper
  boundary via `BigInt(Math.trunc(...))`; values above
  `Number.MAX_SAFE_INTEGER` MUST be passed as `bigint`.
- Feature-detects the raw side and falls back to warn-once no-op on
  pre-M23 transpiled artifacts, mirroring the M21 pattern.
- Independent `warnedNoResetPutStatsAtEpoch` flag from the M21
  `warnedNoResetPutStats` so the two fallbacks warn independently
  (a pre-M23 raw runtime may still have `resetPutStats` from M20).

`crates/zenoh-wasm-npm-package/src/raw.ts` — `RawPutStats.resetEpoch?:
bigint` and `RawSession.resetPutStatsAtEpoch?(epoch: bigint): void`,
both optional so the wrapper feature-detects at the boundary.

## Item 4 — Example + e2e harness

`examples/epoch-reset-example.mjs` — five-phase demo:

1. Baseline snapshot of a fresh session must have `resetEpoch === 0n`.
2. Publish 100 samples, stamp epoch1 (`1000`), publish 50 more,
   verify the snapshot's `resetEpoch === 1000n` and `totalPuts`
   is monotonic across the reset (M22 contract preserved).
3. Re-stamp with epoch2 (`2000`), verify snapshot updates.
4. Idempotency — call `resetPutStatsAtEpoch(2000)` a second time,
   verify no error and snapshot still reads `2000n`.
5. Plain `resetPutStats()` must NOT clear the cursor slot (that
   variant is deliberately epoch-agnostic).

`scripts/m23-epoch-reset-e2e.sh` — canonical harness that spins a
zenohd on `ws://127.0.0.1:7455/` and runs the example against it.
Same shape as `m22-observability-e2e.sh` — patch canary, package
build, zenohd startup, example run, log capture.

## Design decisions

- **Two methods, not a snapshot record.** Considered
  `put_stats_snapshot()` returning `(counters, epoch)` atomically.
  Rejected because a `put_stats` call already returns everything in
  one record; adding an epoch slot to that record and a separate
  reset-with-epoch method preserves the reader/writer split (all
  counter READS go through one accessor, all counter WRITES go
  through the reset variants).
- **Opaque `u64` epoch.** Considered a typed `Epoch(u64)` wrapper
  or a `chrono::DateTime<Utc>`. Rejected because the trait is
  agnostic to what the caller uses the value for — a wall-clock
  ms, a logical clock tick, a workload phase index all work
  identically. Enforcing a shape at the trait would only push the
  cast to the caller.
- **No monotonicity enforcement.** Considered rejecting a decreasing
  epoch. Rejected: a caller with a lower-precision clock (seconds
  rather than milliseconds after a restart) needs to still make
  progress. Consumers that care about monotonicity can enforce it
  wrapper-side by keeping their previous epoch.
- **`Relaxed` ordering on the store.** Matches the counter stores;
  the epoch is not a synchronization primitive. Under a real
  atomic-snapshot need, the caller can serialize their reset
  against their own put loop.

## Verification

- Patch 0031 applies clean on top of 0001–0030 (verified by
  `bash scratchpad/apply-patches.sh` after `git reset --hard`).
- `cargo check -p zenoh` — clean on native.
- `cargo component build --release --target wasm32-wasip2
  --manifest-path crates/zenoh-wasm-session-component/Cargo.toml` —
  clean; bindings.rs regenerated with the new method + record slot.
- `regen-runtime.sh` — clean; `session.core3.wasm` regenerated
  (2 083 733 bytes, +5 KB vs. the M22 baseline; well under budget).
- `npm run build` in wrapper — clean.
- `scripts/m23-epoch-reset-e2e.sh` — passes end-to-end (all five
  phases green).
- Baseline e2es unchanged:
  - `scripts/m11-cross-session-e2e.sh`
  - `scripts/m21-wrapper-polish-e2e.sh`
  - `scripts/m22-observability-e2e.sh`

## Follow-up for M24

- **Wrapper helper: `PutStatsRateReporter` epoch-aware reset.** The
  M22 reporter's `reset()` method calls plain `resetPutStats()`. A
  companion `resetAtEpoch(epoch)` would let a metrics pipeline
  correlate exported deltas with a workload-phase tag.
