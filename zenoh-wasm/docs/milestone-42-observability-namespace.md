---
milestone: M42-observability-namespace
date: 2026-08-02
topic: dropnotice
status: design-landed
patches:
scripts:
examples:
prerequisite_milestones:
  - M22-observability
  - M28-live-config-hook
  - M38-gate-audit-wit
  - M40-cadence-stats-surface
followup_milestones:
  - M43-observability-namespace-impl
summary: |
  Design-only landing for the `observability` WIT sub-interface reorg.
  The M22-family accessors (`put-stats`, `reset-put-stats`,
  `reset-put-stats-at-epoch`, `update-config`, `drop-notice-gate-stats`)
  grew organically on the `session` interface across M22..M40; grouping
  them under a dedicated `observability` sub-interface improves
  discoverability and gives future observability accessors a clean home.
  Deferred to M43 for merge-window reasons: parallel M42 agents
  (face-cadence-history, node-integration-test) land against the current
  WIT shape, and the reorg requires a novel WIT idiom (a sub-resource
  returned by `session.observability()`) plus a full bindings regen that
  would need to be redone if it lands after the parallel M42s. This doc
  fixes the M43 API shape so downstream milestones can plan against it.
---
# Milestone 42 — observability-namespace: WIT sub-interface reorg (design landed, M43 impl)

Status: **design landed, implementation deferred to M43**. Rationale
below (§Scope & merge-window analysis). This doc fixes the target
API shape so the M43 implementation slot can execute mechanically
without re-litigating the design.

## Motivation

Since M22-observability, a family of accessor methods on the
`session` WIT resource has grown organically:

| Milestone | Accessor                                                    | Purpose                                                       |
|-----------|-------------------------------------------------------------|---------------------------------------------------------------|
| M17-bc    | `put-stats() -> put-stats`                                  | Snapshot publisher-side put counters.                         |
| M20       | `reset-put-stats() -> result<_, session-error>`             | Zero every M18/M19/M20 drop counter.                          |
| M23       | `reset-put-stats-at-epoch(epoch: u64) -> result<_>`         | Same as above + stamp an application epoch.                   |
| M28       | `update-config(config-json5: string) -> result<_>`          | Live `observability/**` config knob updates.                  |
| M38       | `drop-notice-gate-stats() -> list<drop-notice-gate-stat>`   | Snapshot per-face wire-flush gate state.                      |

The M38 landing doc (`docs/milestone-38-gate-audit-wit.md` §Design)
already flagged the intent:

> New method on the `session` resource, conceptually member of the
> `observability.*` family alongside `put-stats` and `update-config`

Every accessor is:
- Read-only (or read-write on config only, via a single stringly-typed
  entry point), non-mutating on session lifecycle
- Synchronous at the WIT ABI (no `.await`, no `drive(...)` on the guest)
- Callable at Prometheus-scrape cadence without perturbing put-side latency
- Cross-referenced in wrapper docs as "the observability accessors"

Grouping them under a dedicated sub-interface:
- Makes the "what does this session expose besides pub/sub/query"
  question answerable from the WIT file alone (currently a reader
  has to visually filter ~200 lines of accessor doc-comments from
  the `resource session` block).
- Gives future observability accessors (per-face put-stats,
  per-subscription buffer-depth, per-queryable reply-rate) a home
  that doesn't further crowd the `session` resource.
- Sets a precedent for other logical groupings that have been mooted
  in prior milestone retros (e.g. `admin` for config, `diagnostics`
  for schedule/pump introspection).

## Target WIT shape

### New interface

```wit
/// M42-observability-namespace — observability accessors grouped
/// under a dedicated sub-interface. Every method is read-only
/// (with the single exception of `update-config`, which mutates
/// `observability/**` config knobs), synchronous at the WIT ABI,
/// and Prometheus-scrape safe.
///
/// Access pattern: obtain an `observability` handle via
/// `session.observability()`; the handle borrows the underlying
/// session for the duration of the call chain. Dropping the
/// handle does NOT close the session — the handle is a pure
/// projection.
interface observability {
    use session.{session-error};

    /// M17-bc — put-stats record (docs identical to the current
    /// `session.put-stats` record).
    record put-stats { ... }

    /// M20 — drops-by-reason breakdown.
    record drops-by-reason { ... }

    /// M20 — per-subscriber drop entry.
    record drops-by-subscriber-entry { ... }

    /// M38+M40 — per-face gate-stat entry.
    record drop-notice-gate-stat { ... }

    /// The observability handle. One live handle per session at a
    /// time is idiomatic but not enforced — calling
    /// `session.observability()` twice returns two independent
    /// handles onto the same underlying atomics. All methods are
    /// pure snapshots or lock-guarded config-notifier writes; no
    /// mutation of session lifecycle state.
    resource observability {
        put-stats: func() -> put-stats;
        reset-put-stats: func() -> result<_, session-error>;
        reset-put-stats-at-epoch: func(epoch: u64) -> result<_, session-error>;
        update-config: func(config-json5: string) -> result<_, session-error>;
        drop-notice-gate-stats: func() -> list<drop-notice-gate-stat>;
    }
}
```

### Session interface delta

The `session` interface keeps the session-lifecycle methods (`put`,
`put-with-options`, `subscribe`, `declare-queryable`, `get`,
`close`, `close-async`, `pump`) and gains ONE method:

```wit
/// M42-observability-namespace — obtain a handle onto this
/// session's observability accessors. Zero-cost projection;
/// dropping the handle is a no-op with respect to session
/// lifecycle. See `interface observability` for the accessor
/// surface.
observability: func() -> observability;
```

The five current accessor methods (`put-stats`, `reset-put-stats`,
`reset-put-stats-at-epoch`, `update-config`,
`drop-notice-gate-stats`) MOVE OFF the `session` resource and land
on the new `observability` resource. The four record types
(`put-stats`, `drops-by-reason`, `drops-by-subscriber-entry`,
`drop-notice-gate-stat`) MOVE OFF the `session` interface and land
in the `observability` interface.

### WIT idiom notes

WIT (Component Model 0.2, wasm-tools 1.254) does NOT support:
- Splitting a single resource's methods across two interfaces —
  a `resource X` declaration owns all of its methods.
- "Inheritance" or "re-export" of methods from one resource onto
  another.

The sub-resource pattern (a new `resource observability` returned
by a `session.observability()` accessor) is the only WIT-native
way to move method members off the session resource while keeping
them logically scoped to a session instance. Trade-off analysis:

| Option                                       | Method site         | ABI cost                                | Verdict     |
|----------------------------------------------|---------------------|-----------------------------------------|-------------|
| A. Move records only, keep methods on session | `session.putStats()` | Zero method-level break                 | Half-reorg  |
| B. New `observability` sub-resource          | `session.observability().putStats()` | Full method-level break + one resource handle | **Chosen** |
| C. Free functions taking `borrow<session>`   | `observability::put-stats(sess)` | Resource-borrow across interfaces (unsupported in WIT 0.2) | Not viable |

Option B is the only one that delivers the discoverability payoff
the reorg is motivated by. Option A leaves the method names on
`session` and defeats the purpose. Option C is a Component Model
future that WIT 0.2 does not support (a `borrow<session>` param
across interface boundaries is not currently expressible in a way
wasmtime + jco handle uniformly).

## Rust binding shape (M43)

`crates/zenoh-wasm-session-component/src/bindings.rs` regenerated
via `cargo component build` yields:

- `exports::zenoh::runtime::observability::Guest` trait with
  `type Observability: GuestObservability;`
- `GuestObservability` trait with the five accessor methods.
- `exports::zenoh::runtime::session::Guest::Session::observability
  (&self) -> ObservabilityRep<T::Observability>` method
  (bindings-side glue for constructing the sub-resource handle).

`crates/zenoh-wasm-session-component/src/lib.rs` gains:

- A new `SessionObservability` struct (or a thin `&Session` newtype;
  either works since observability is a pure projection) that
  implements `GuestObservability`.
- The `GuestSession::observability(&self) -> Observability` method
  constructs the handle from `Arc<Mutex<InnerSession>>` (or clones
  a lightweight `Arc<Session>`; no extra allocation needed since
  every accessor already goes through the shared atomics).
- Removal of the five current accessor impl-blocks from
  `impl GuestSession`.
- New `impl GuestObservability for SessionObservability { ... }`
  that delegates to the same private helper functions the current
  `impl GuestSession` uses (`session.put_stats()`,
  `session.reset_put_stats()`, etc. — the upstream `Session`
  accessor API doesn't change).

Estimated Rust source diff: ~250 lines (source), ~1000 lines
(regenerated `bindings.rs`, both grown and reshuffled).

## JS/TS wrapper shape (M43)

### Contract — Session class API is preserved

The npm-package consumer-facing `Session` class in
`crates/zenoh-wasm-npm-package/src/session.ts` KEEPS its current
method surface unchanged:

- `Session.putStats()` — unchanged signature.
- `Session.resetPutStats()` — unchanged signature.
- `Session.resetPutStatsAtEpoch(epoch)` — unchanged signature.
- `Session.updateConfig(update)` — unchanged signature.
- `Session.dropNoticeGateStats()` — unchanged signature.

The wrapper internally routes each call through
`this.raw.observability()` and forwards to the corresponding
observability handle method. This keeps the ~20 example files and
~10 e2e shell scripts that call `sess.putStats()` etc. working
without modification.

### Raw layer changes

`crates/zenoh-wasm-npm-package/src/raw.ts` gains a new interface:

```ts
export interface RawObservability {
    putStats(): RawPutStats;
    resetPutStats(): void;
    resetPutStatsAtEpoch(epoch: bigint): void;
    updateConfig(configJson5: string): void;
    dropNoticeGateStats(): RawDropNoticeGateStat[];
    [Symbol.dispose]?(): void;  // jco-emitted for resource cleanup
}
```

and `RawSession` loses the five accessor fields (currently marked
optional for pre-M17..pre-M38 compatibility) and gains one:

```ts
export interface RawSession {
    // ... unchanged lifecycle methods ...
    observability?(): RawObservability;  // Optional at runtime — see below
}
```

`observability` stays `optional?` on `RawSession` so wrappers that
run against an old (pre-M42) transpiled artifact can feature-detect
and either surface the raw-layer accessors directly OR degrade to
warn-once no-ops. The wrapper `Session` class implements the
feature-detection at construction time (probe `raw.observability`
once, cache a helper closure that dispatches through the sub-
resource or falls back to legacy raw-layer accessors).

### Alternative TS reorg (evaluated, rejected)

A parallel `Observability` wrapper class exposed as
`Session.observability` (property, not method) was considered:

```ts
sess.observability.putStats()
sess.observability.updateConfig(...)
```

Rejected for M43 because:
- Every consumer of `Session.putStats()` (docs, examples, shell
  scripts, downstream apps) would need updating — the exact
  churn the "Session class API preserved" contract exists to avoid.
- The `Session.observability` property could be added additively
  in a future milestone (M44+) if the JS-side namespace grouping
  ever earns its keep independently of the WIT reorg.

The M43 wrapper stays flat at the caller boundary; the WIT-side
reorg is invisible to npm-package consumers.

Estimated TS source diff: ~250 lines net (150 lines routing
changes in `session.ts`, 100 lines new interface + reshape in
`raw.ts`). The auto-regenerated
`runtime/wasm/interfaces/zenoh-runtime-session.d.ts` grows by
~300 lines (new observability interface types + reshaped session
interface types).

## Wasm baseline delta (M43)

Regenerating `session.core3.wasm` + `.baseline-hash` via
`crates/zenoh-wasm-npm-package/scripts/regen-runtime.sh` executes:

- `cargo component build` on `zenoh-wasm-session-component`
  (~5 min cold, ~1 min warm on M2 Max).
- `wac plug` compose against `zenoh-wasm-link-ws-browser`.
- `jco transpile --async-mode jspi` split.
- `wasm-strip` + `wasm-opt -Oz` per core module (M8 size pass).

Expected baseline size delta: negligible (< 1% growth). The
observability resource adds one method-table entry per accessor
plus one constructor path; no new async paths, no new data
structures on the guest side. The bindings-side glue for the
sub-resource pattern is ~200 bytes per method after wasm-opt.

## ABI-break note (for M43 landing)

This IS a hard break at the WIT record shape AND method site:

- **Method sites**: `session.put-stats()` becomes
  `session.observability().put-stats()`. Every raw-layer caller
  (guest bindings, jco-side `RawSession.putStats?()`, wrapper
  layer) must be updated in lockstep.
- **Record locations**: `put-stats`, `drops-by-reason`,
  `drops-by-subscriber-entry`, `drop-notice-gate-stat` move from
  `session` interface to `observability` interface. Any consumer
  that imports them via `use zenoh:runtime/session.{put-stats}`
  must update the import path.
- **No compatibility shims**: per user guidance in prior
  milestones (M40 retro), no shim methods are added; call sites
  update, artifacts regenerate, and pre-M43 baselines are
  incompatible at the WIT ABI.

Since the wasm baseline is a single artifact shipped inside the
npm package (`runtime/wasm/session.core3.wasm` + companions), and
the JS wrapper preserves the `Session` class API, npm consumers
see zero user-visible change. Consumers who import the WIT files
directly (rare — the wasm-only distribution model means most
consumers never touch WIT) need to update their `use` statements
and bindings-regen tooling.

### JS/TS import migration guide (M43)

For npm-package consumers who use only the `Session` wrapper class:
**no changes required**.

For consumers who reach into `raw` (rare — mostly downstream
projects with custom polling loops):

```diff
- const stats = raw.putStats?.();
+ const obs = raw.observability?.();
+ const stats = obs?.putStats();
```

The optional-chaining pattern (`raw.observability?.()`) preserves
the pre-M43 fallback path: if the raw runtime is pre-M42, the call
returns `undefined` and the caller can drop through to the legacy
`raw.putStats?.()` accessor for one release cycle. The
`raw.putStats?.()` fallback should be removed in M44+ once the
M43 baseline has been in production for a bounded window.

## Scope & merge-window analysis (why this iteration defers)

Three factors compounded to justify design-only landing:

### 1. Parallel M42 agents against the current WIT shape

Two sibling M42 agents run concurrently:

- **M42-face-cadence-history** — extends the
  `drop-notice-gate-stat` record with a new field, in place on the
  `session` interface.
- **M42-node-integration-test** — writes integration tests
  against the current wasm-side accessor names
  (`sess.putStats()`, `sess.dropNoticeGateStats()`, ...).

If this milestone had shipped a full reorg landing, both siblings
would have merged into a shape that no longer exists (record
moved to a new interface; methods moved to a new resource). The
merge coordinator would be resolving:
- WIT-level conflict on where `drop-notice-gate-stat` lives.
- `bindings.rs` — reshuffled around the new sub-resource.
- `lib.rs` — the M42-face-cadence-history field-addition would
  land on the wrong resource impl-block.
- `raw.ts`, `session.ts` — routing changes overlapping with
  M42-face-cadence-history's field additions.

Deferring the reorg to M43 lets the two parallel M42s land first
against the stable current shape, then M43 executes the reorg
mechanically against a settled tree.

### 2. Full toolchain regen would be redone

The full landing requires `regen-runtime.sh` (~5 min cold build,
requires cargo-component + wasm-tools + wac + jco + wasm-strip
+ wasm-opt). If this iteration ran the regen and then
M42-face-cadence-history landed a WIT-record field extension, the
baseline would need re-generating a second time to absorb the
field addition. The M43 slot regens once against a settled tree.

### 3. Threshold guidance from task

The task authorized a design-only outcome if the surgery grew
larger than expected. The exact quote:

> If after reading the WIT file you conclude the reorg is a much
> larger surgery than expected (e.g., >500 lines of TS churn),
> STOP and ship a design doc only

Handwritten TS churn is ~250 lines — under the threshold — but
auto-regenerated TS (jco `interfaces/*.d.ts`) grows by ~300 lines
and committed `bindings.rs` grows by ~1000 lines. Combined
diff-size crosses 1500 lines. Coupled with the merge-window
hazard (§1) and the toolchain re-work (§2), the design-only
landing is the lower-risk path.

## M43-observability-namespace-impl runbook

The M43 implementation slot executes mechanically against this
design:

1. **WIT edit** (`wit/session.wit`):
   - Add the new `interface observability { ... }` block per §Target
     WIT shape.
   - Move the four record definitions off `interface session` into
     `interface observability`.
   - Add `use session.{session-error}` at the top of
     `interface observability`.
   - Add `observability: func() -> observability;` to `resource
     session`.
   - Remove the five accessor method declarations from
     `resource session`.
   - Update the `world session-component` block to `export
     observability;` alongside the existing `export session;`.

2. **Rust bindings + impl**:
   - Run `regen-runtime.sh` to regen `bindings.rs`.
   - Introduce `SessionObservability { session: Arc<Session> }` in
     `lib.rs`.
   - Implement `GuestObservability` on it, delegating to the same
     upstream `session.*()` helpers the current `impl GuestSession`
     methods use.
   - Remove the five accessor impl-blocks from `impl GuestSession`.
   - Add `fn observability(&self) -> Observability { ... }` to
     `impl GuestSession`.
   - Verify `cargo check -p zenoh` clean on native + wasm32-wasip2.

3. **TS wrapper**:
   - Reshape `RawSession` and add `RawObservability` in `raw.ts`.
   - In `session.ts`, at `Session` construction time, cache a
     memoized `getObservabilityHandle()` closure that either
     (a) calls `this.raw.observability()` on M42+ raw runtimes, or
     (b) falls back to the legacy `raw.putStats?.()` path on
     pre-M42 runtimes for one release cycle.
   - Route the five `Session` methods through the helper.
   - Verify `tsc -p tsconfig.json` clean.

4. **Wasm baseline**:
   - Run `regen-runtime.sh` (~5 min).
   - Commit the regenerated `runtime/wasm/session.core3.wasm`,
     `.baseline-hash`, and `interfaces/zenoh-runtime-session.d.ts`.

5. **Verification** (identical to this milestone's contract):
   - `cargo check -p zenoh` native + wasm32-wasip2 — clean.
   - `cd crates/zenoh-wasm-npm-package && npm run build` — clean.
   - `cargo test -p zenoh --features "test unstable" --lib` —
     144/144 unchanged.
   - `scripts/m33-dropnotice-e2e.sh` phase A — 35/35 unchanged.

6. **Docs**:
   - `docs/milestone-43-observability-namespace-impl.md` with
     `status: shipped` front-matter and prerequisite
     `M42-observability-namespace` (this doc).
   - `docs/MILESTONES.md` regenerated via
     `scripts/regen-milestones-index.mjs`.

## Backward compatibility (post-M43)

- **npm-package consumers using the `Session` class**: zero code
  change (the wrapper preserves method names + signatures).
- **npm-package consumers reaching into `raw`**: one-line diff per
  call site per the migration guide above; fallback path via
  optional-chaining stays viable for one release cycle.
- **Non-npm consumers loading `session.core3.wasm` directly and
  regenerating bindings**: MUST regen against the M43 WIT surface;
  no backwards compatibility on the raw ABI.
- **Downstream projects that hand-crafted the WIT record types**:
  update `use` imports from `zenoh:runtime/session.{put-stats, ...}`
  to `zenoh:runtime/observability.{put-stats, ...}`.

## Coordination note

Parallel M42 agents (`M42-face-cadence-history`,
`M42-node-integration-test`) target the current WIT shape and
land in parallel with this design doc. This deferral eliminates
the cross-agent WIT/bindings/lib.rs/raw.ts/session.ts collision
those agents would have created if this milestone had shipped
the full reorg. M43 executes the reorg against a settled tree
after both siblings have merged.
