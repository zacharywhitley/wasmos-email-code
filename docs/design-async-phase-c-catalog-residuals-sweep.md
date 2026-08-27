# Design — Catalog residuals sweep 1+4+5 (batch 34)

Baseline: main at `3c39329` (merge of batch 33 — Cluster G bridge-method
prelude-signature literals). Batch 33 closed catalog-symmetry residual
3 (Cluster G) and left the batch-32 §8 frontier at 4 residuals.

## §1 Goal

Three-in-one catalog residuals sweep — audit each of the three residuals
below against `src/emit/mod.rs` on main, apply the
`[[catalog-hoist-at-birth]]` memory rule where a landing is fixture- and
witness-grounded, and document the remainder as CLOSED-BY-DESIGN so the
frontier bookkeeping stays truthful.

Residuals in scope (per batch 32 §8 / batch 33 §8):

- **§8 residual 1** — `callAsyncExport` sync-side ABSENCE.
- **§8 residual 4** — `JS_P3_SCHEDULER` async-side lift.
- **§8 residual 5** — `CLASS_SCHEDULER` async-side compound / lift.

Out of scope for this arc:

- **§8 residual 2** — `errorContextFromValue` async-side call-site
  lift. Needs a fresh fixture / call-site audit for a candidate
  `SCHEDULER_ERROR_CONTEXT_FROM_VALUE_PREFIX` needle; not addressed
  here.

Cross-references:

- `docs/design-async-phase-c-sync-catalog-cluster-f-prime.md` §8
  (batch 32 — where the residuals were first enumerated).
- `docs/design-async-phase-c-catalog-cluster-g-signatures.md` §8
  (batch 33 — residual 3 closure + frontier reduced to 4).
- Memory: `[[catalog-hoist-at-birth]]` (governs EQUAL-pair landing
  discipline for this family of arcs).

## §2 Sub-arc A audit — `callAsyncExport` sync-side ABSENCE

### §2a Fixture grounding

`emit_js(world w { export log: func(msg: string); }, "w")` (fixture-03
shape) legitimately does NOT emit `callAsyncExport` — the sync-only
world has no `_schedulers` map, no `Scheduler` class, and no
async-lift wrap site. Transitive: no `_scheduler.callAsyncExport(...)`
can appear.

### §2b Witness audit

`rg 'callAsyncExport' src/emit/mod.rs` surfaces:

- `sync_invariant_catalog` — no `pub const` for `"callAsyncExport"`.
- `async_present_catalog::SCHEDULER_CALL_ASYNC_EXPORT_DO_WORK` (batch 31,
  Cluster F) — contains `callAsyncExport` as a proper substring of the
  fixture-40-specific compound literal
  `_scheduler.callAsyncExport(_instance.exports["do-work"]`.
- Enrolled sync witnesses (7 names in `SYNC_INVARIANT_WITNESS_NAMES`) —
  NONE assert absence of bare `"callAsyncExport"`.
  - `p3_c5b_scheduler_bridge_methods_absent_for_fixture_03_shape`
    (Cluster F′, batch 32) intentionally iterates the three host-bridge
    method names (`futureNewFromPromise`, `streamNewFromAsyncIterable`,
    `errorContextFromValue`) — batch 32 §8a.1 already documented that
    `callAsyncExport` is excluded because transitive coverage suffices.
- Non-enrolled tests use `SCHEDULER_CALL_ASYNC_EXPORT_DO_WORK` as an
  async-PRESENCE needle (`p3_c6a_consumer_scheduler_map_populated_...`,
  `p3_c5a_async_export_wrapper_uses_call_async_export`) — no sync-side
  bare-name absence witness anywhere in the file.

### §2c Verdict

**CLOSED-BY-DESIGN.** No enrolled sync witness asserts absence of the
bare `"callAsyncExport"` identifier. The transitive absence rationale
(sync fixtures have no `_schedulers`, therefore no
`_scheduler.callAsyncExport(...)`) is the current design decision —
already documented in batch 31 §4 and batch 32 §8a.1. Landing a
`CALL_ASYNC_EXPORT` const in `sync_invariant_catalog` without an
enrolled witness consumer would be an orphan needle, violating the
catalog discipline ("catalog entries must have witness consumers, and
witnesses must source needles from the catalog"). The task's own
constraint is explicit: "DO NOT invent needles that no witness or
fixture currently justifies."

## §3 Sub-arc B audit — `JS_P3_SCHEDULER` async-side lift

### §3a Emit-side grounding

The literal string `"JS_P3_SCHEDULER"` DOES appear in emitted async JS
— but only as JS comment text inside the `JS_P3_WAITABLES` runtime
template (`src/marshal.rs:1234-1268`, "and consumed by the scheduler
methods in JS_P3_SCHEDULER"). No first-class JS identifier bearing
that spelling appears in emitted output; the Rust runtime const name
happens to leak through in a design-context comment.

Sync-only emits omit both `JS_P3_WAITABLES` and `JS_P3_SCHEDULER`
runtime blocks, so the sync-side witness
`p3_c7_async_abi_off_default_matches_pre_c6d_behavior` legitimately
asserts absence of `"JS_P3_SCHEDULER"` (via
`sync_invariant_catalog::JS_P3_SCHEDULER_TOKEN`).

### §3b Witness audit

`rg 'JS_P3_SCHEDULER' src/emit/mod.rs` surfaces:

- `sync_invariant_catalog::JS_P3_SCHEDULER_TOKEN = "JS_P3_SCHEDULER"`
  (Cluster B, batch 27). Cross-referenced from
  `p3_c7_async_abi_off_default_matches_pre_c6d_behavior` (enrolled).
- Rust identifier `crate::marshal::JS_P3_SCHEDULER` — used by dozens of
  unit tests that inspect the runtime const body directly (fixup
  regression suite). None assert PRESENCE of the literal string
  `"JS_P3_SCHEDULER"` in emit output.
- Async-side witnesses that inspect `emit_js(...)` for scheduler
  surface markers (e.g. `p3_scheduler_prelude_emitted_for_fixture_40_shape`,
  L1837 — non-enrolled) test for `"class Scheduler"`, `"class Task"`,
  `"Phase C P3 scheduler"` etc. — never `"JS_P3_SCHEDULER"`.

No enrolled async-catalog witness in `ASYNC_PRESENT_WITNESS_NAMES`
asserts presence of `"JS_P3_SCHEDULER"` in emitted JS.

### §3c Verdict

**CLOSED-BY-DESIGN.** Adding `JS_P3_SCHEDULER_TOKEN` to
`async_present_catalog` (whether via `catalog_common` re-export or as a
standalone const) requires an enrolled async-catalog witness that
asserts its presence. None exists. The sync-side needle remains
meaningful as an early-warning gate — if the async prelude ever leaks
into a sync-only emit path, the sync witness fires — but the async-side
dual would be an orphan without a consumer. Batch 32 §8a.4 flagged this
as "not this arc"; that judgement carries forward. The needle stays
sync-catalog-only until a future async witness materialises that would
genuinely benefit from a catalog-mediated `JS_P3_SCHEDULER_TOKEN`
reference.

## §4 Sub-arc C audit — `CLASS_SCHEDULER` async-side lift

### §4a Emit-side grounding

`"class Scheduler"` is emitted in every async-surface fixture as the
scheduler class-declaration header (part of the `JS_P3_SCHEDULER`
runtime template, `src/marshal.rs:1349-...`). It is absent from every
sync-only fixture (gated on `async_surface_seen`).

### §4b Witness audit

`rg 'class Scheduler' src/emit/mod.rs` surfaces:

- `sync_invariant_catalog::CLASS_SCHEDULER = "class Scheduler"` (Cluster
  C, batch 27). Referenced from `p3_c6c_sync_only_import_wrap_sites_
  unchanged` (enrolled) as an absence gate.
- Non-enrolled `p3_scheduler_prelude_emitted_for_fixture_40_shape`
  (L1837) — asserts presence of `"class Scheduler"` (plus `class Task`,
  `class Waitable`, `class WaitableSet`, `Phase C P3 scheduler`,
  `const CALLBACK_EXIT`, `const WK_WAITABLE_SET`, `_unpackCallback`,
  `_packSubtaskResult`). Not currently in `ASYNC_PRESENT_WITNESS_NAMES`.
- Non-enrolled `p3_scheduler_prelude_absent_for_fixture_03_shape`
  (L1886) — sync-side mirror of the above; asserts absence of the same
  needle set.
- Non-enrolled `p3_scheduler_snapshots_contain_full_scheduler_surface_
  after_fixup_11` variant (L4179) — iterates on-disk snapshots and
  requires `body.contains("class Scheduler {")` (with brace) for each
  async-surface snapshot.
- Runtime-inspection unit tests on `crate::marshal::JS_P3_SCHEDULER`
  (L3110, L3188, L3219) — `find("class Scheduler {")` inside the Rust
  runtime const, not against emit output.

No enrolled async-catalog witness in `ASYNC_PRESENT_WITNESS_NAMES`
asserts presence of `"class Scheduler"` as a catalog needle. The
non-enrolled `..._emitted_for_fixture_40_shape` witness is
fixture-grounded and would be enrollable, but its enrollment is a
separate arc-shape (requires refactoring the witness to reference the
catalog + gate rule (4) forbids the raw `"class Scheduler"` literal
once the const is in the catalog — plus the witness carries eight
adjacent non-catalog literals that also enrollment-audit).

### §4c Verdict

**CLOSED-BY-DESIGN.** No enrolled async-catalog witness currently
sources `"class Scheduler"` as a needle. The bare literal has legitimate
async-side presence and is emitted verbatim in every async-surface
fixture, but the enrollment of the fixture-40-shape witness is
scope-orthogonal (and would batch naturally with lifting `class Task`,
`class Waitable`, `class WaitableSet`, `const CALLBACK_EXIT`,
`const WK_WAITABLE_SET`, `_unpackCallback` — a "scheduler-surface
scaffolding" async-catalog cluster in its own right). Adding
`CLASS_SCHEDULER_TOKEN` to `async_present_catalog` in isolation would
land an orphan needle that the current enrolled witness set does not
consume. Batch 32 §8a.5 flagged this as "if a future async needle
mentions the class-declaration form, a new cross-catalog row would
land" — that trigger has NOT fired; the residual stays deferred as a
follow-up-shape (scheduler-surface async cluster), not a needle-shape.

## §5 Cluster + catalog changes

None. All three sub-arcs land as CLOSED-BY-DESIGN. This is a memo-only
arc — no `pub const` additions, no `pub use` additions, no
`CROSS_CATALOG_PAIRS` additions, no `EXPECTED_*` bumps, no
`SYNC_INVARIANT_WITNESS_NAMES` / `ASYNC_PRESENT_WITNESS_NAMES`
enrollment changes.

## §6 Cross-catalog implications

None. `EXPECTED_CROSS_CATALOG_PAIRS` stays at 32 (post batch 33). No
new EQUAL pairs, no new SYNC_IN_ASYNC pairs, no new ASYNC_IN_SYNC pairs.

The `[[catalog-hoist-at-birth]]` memory rule was consulted for each
sub-arc — its precondition ("landing a new needle where the audit
surfaces byte-identical EQUAL cross-catalog values") is NOT met for
any of the three sub-arcs, because the landing itself is not
justified.

## §7 Zero-snapshot-delta expectation

Memo-only arc. `cargo test --test snapshots` must pass without
`BLESS=1` at HEAD.

## §8 Acceptance criteria

1. `refactor/catalog-residuals-sweep` branch created off `3c39329`,
   not pushed, not merged to main.
2. Memo (this file) added under `docs/`.
3. Zero code changes to `src/emit/mod.rs` (no catalog / cross-catalog
   changes), `src/marshal.rs` (out of scope per constraints), or any
   witness bodies.
4. All batch-27 / 28 / 29 / 30 / 31 / 32 / 33 meta-witnesses still pass.
5. Snapshot suite green without `BLESS=1`.
6. Full `cargo test` green.

## §9 Frontier assessment

After this arc, batch-32 §8's 5 residuals reduce to 1:

| # | residual                                              | status pre-batch-34 | status post-batch-34 |
|---|-------------------------------------------------------|---------------------|----------------------|
| 1 | `callAsyncExport` sync-side ABSENCE                   | deferred            | **CLOSED-BY-DESIGN** |
| 2 | `errorContextFromValue` async-side CALL-SITE lift     | deferred            | deferred (out of scope this arc; needs fresh call-site audit) |
| 3 | Bridge-method prelude-signature needles (Cluster G)   | CLOSED (batch 33)   | CLOSED (unchanged)   |
| 4 | `JS_P3_SCHEDULER` async-side lift                     | deferred            | **CLOSED-BY-DESIGN** |
| 5 | `CLASS_SCHEDULER` async-side compound needle          | deferred            | **CLOSED-BY-DESIGN** |

Post-batch-34 frontier: **1 residual remains** (residual 2 —
`errorContextFromValue` async-side call-site lift). Its shape is
distinct from this arc's audits — it needs a fixture-surfaced dispatch
call-site prefix (analog of Cluster F's
`SCHEDULER_FUTURE_NEW_FROM_PROMISE_PREFIX`), and no such witness exists
on main. Left as its own follow-up when a future async-lower emit arc
surfaces the call site.

**Lesson for the memory files.** The catalog-symmetry frontier can
close on residuals via CLOSED-BY-DESIGN dispositions when the audit
finds no fixture-and-witness grounding for a landing. The three-in-one
sweep pattern (this arc) works cleanly for that mode — each sub-arc's
audit is independent, so combining them incurs no coordination
overhead. If a future sweep-shape arc surfaces mixed dispositions (some
LAND, some CLOSED-BY-DESIGN), splitting on landing boundary would
recover per-sub-arc commit granularity; a fully-CLOSED sweep needs no
such split.

**Residual 5 escape hatch.** If a future async-catalog arc lifts the
`p3_scheduler_prelude_emitted_for_fixture_40_shape` witness (or a
successor) into `ASYNC_PRESENT_WITNESS_NAMES`, the natural cluster
lands `CLASS_SCHEDULER_TOKEN`, `CLASS_TASK_TOKEN`,
`CLASS_WAITABLE_TOKEN`, `CLASS_WAITABLE_SET_TOKEN`, `PHASE_C_P3_
SCHEDULER_BANNER`, and companion consts as one async-catalog Cluster H
("scheduler-surface scaffolding") — with `CLASS_SCHEDULER` earning its
EQUAL cross-catalog pair via `catalog_common` hoist-at-birth per the
memory rule. This memo pre-registers the shape; the arc itself remains
deferred until a witness enrollment audit justifies the surface.
