# Design — Cluster G: bridge-method prelude-signature literals (batch 33)

Two-catalog arc — extends BOTH `sync_invariant_catalog` (batch 27,
merge `3c3d67d`) AND `async_present_catalog` (batch 28, merge
`e6cacaa`) in the same commit, hoisting the three shared literals
through `catalog_common` (batch 30, merge `52e807b`) so the new EQUAL
cross-catalog pairs land as re-export identity — the batch-30 pattern
applied at cluster birth to avoid a dedup-follow-up arc.

## §1 Goal

Lift the three Scheduler class-body method *signatures* asserted by
`p3_c5b_scheduler_bridge_methods_defined_in_prelude_for_fixture_40`
into a shared canonical constant set, mirrored across both per-lane
catalogs. Distinct from Cluster F (batch 31, merge `c41ec69`) which
lifted the async-side CALL-SITE PREFIX form, and from Cluster F′
(batch 32, merge `4e6d568`) which lifted the sync-side BARE
METHOD-NAME absence form:

| cluster | side  | shape           | literal                                    |
|---------|-------|-----------------|--------------------------------------------|
| F       | async | call-site prefix| `_scheduler.futureNewFromPromise(`         |
| F′      | sync  | bare identifier | `futureNewFromPromise`                     |
| **G**   | both  | **prelude sig** | `futureNewFromPromise(promise, elemDesc)`  |

Batch 31 memo §4 first surfaced the G candidate; batch 32 §8 residual
#3 explicitly re-deferred it under "Cluster G if a symmetry argument
emerges". The symmetry argument is now trivial: the prelude signatures
are byte-identical between the two catalogs (both catalogs assert the
same literal — sync-side asserts ABSENCE, async-side asserts
PRESENCE), so a `catalog_common` hoist at cluster birth lands three
EQUAL cross-catalog pairs by re-export identity, not accidental
value-match.

Cross-refs:
- `docs/design-async-phase-c-sync-invariant-meta-witness.md` (batch 27).
- `docs/design-async-phase-c-async-present-catalog.md` (batch 28).
- `docs/design-async-phase-c-cross-catalog-consistency.md` (batch 29).
- `docs/design-async-phase-c-async-present-cluster-f.md` (batch 31).
- `docs/design-async-phase-c-sync-catalog-cluster-f-prime.md` (batch 32).

## §2 Audit findings

Grep against `src/emit/mod.rs`:

```
rg 'futureNewFromPromise\(|streamNewFromAsyncIterable\(|errorContextFromValue\('
```

Surface (post-batch-32):

| needle                                            | side  | witness                                                            | inline site |
|---------------------------------------------------|-------|--------------------------------------------------------------------|-------------|
| `futureNewFromPromise(promise, elemDesc)`         | async | `p3_c5b_scheduler_bridge_methods_defined_in_prelude_for_fixture_40`| mod.rs:2190 |
| `streamNewFromAsyncIterable(iter, elemDesc)`      | async | `p3_c5b_scheduler_bridge_methods_defined_in_prelude_for_fixture_40`| mod.rs:2194 |
| `errorContextFromValue(err)`                      | async | `p3_c5b_scheduler_bridge_methods_defined_in_prelude_for_fixture_40`| mod.rs:2198 |

Broadened grep (`rg '\(promise, elemDesc\)|\(iter, elemDesc\)|\(err\)'`)
surfaces exactly the same three sites — no other prelude-signature
literals in this shape appear as inline needles in `src/emit/mod.rs`.
Scope of this arc: exactly the batch-31/32 candidate triple.

Sync-side: no witness currently asserts absence of the SIGNATURE
form. The batch-32 witness
`p3_c5b_scheduler_bridge_methods_absent_for_fixture_03_shape` asserts
absence of the BARE METHOD NAMES (`futureNewFromPromise`, etc.), which
is a stronger claim — bare-name absence transitively implies
signature absence (superstring). This asymmetry means the sync-side
Cluster G needles land in the catalog but are covered by the existing
Cluster F′ witness's stronger check; no new sync-side witness is
required, and no existing witness needs its rule body loosened.

Fixture grounding — the three literals appear verbatim in every
async-surface expected snapshot:

```
tests/expected/40-future-scalar/w.mjs:1779:    futureNewFromPromise(promise, elemDesc) {
tests/expected/40-future-scalar/w.mjs:1826:    streamNewFromAsyncIterable(iter, elemDesc) {
tests/expected/40-future-scalar/w.mjs:1871:    errorContextFromValue(err) {
```

(Same offsets in fixtures 41, 46, 47, 48, 4A, 51, … — every async
snapshot renders the Scheduler class-body verbatim.)

## §3 Cluster design decision

**Decision: hoist to `catalog_common` at cluster birth.**

The three literals are byte-identical across sync-absence and
async-presence — the same JS token in both fixtures. Two options
considered:

1. **Parallel `pub const` in both catalogs.** Add 3 rows to each
   catalog, referencing the same literal by hand. Add 3 EQUAL rows to
   `CROSS_CATALOG_PAIRS`. A future dedup arc (batch 30 pattern) would
   fold the parallel consts through `catalog_common`, converting the
   EQUAL rows to STRUCTURAL EQUAL by re-export identity.
2. **Hoist to `catalog_common` at birth.** Add 3 rows to
   `catalog_common`; both catalogs `pub use` under the same name.
   EQUAL rows in `CROSS_CATALOG_PAIRS` are STRUCTURAL from the start —
   the batch-30 outcome without the dedup arc overhead.

Option 2 wins. Rationale from batch 30's own §7 candidate framing:
the batch-29 meta-witness's rule-2 EQUAL check makes any pair of
same-value consts across the two catalogs a candidate for the hoist,
and the hoist is a mechanical, safety-net-covered refactor. When the
pair is EQUAL *from birth*, doing the hoist inline elides the "land
parallel then dedup" two-arc dance. Batch 30's lesson generalises:
prefer `catalog_common` at cluster birth when the literal is provably
identical across both lanes.

Placement mirrored across both catalogs — Cluster G appears after
Cluster F′ in the sync catalog and after Cluster F in the async
catalog. Naming mirrored — both catalogs re-export under the same
`FUTURE_NEW_FROM_PROMISE_SIG` / `STREAM_NEW_FROM_ASYNC_ITERABLE_SIG`
/ `ERROR_CONTEXT_FROM_VALUE_SIG` names (no per-catalog alias — no
alias needed when the identifier is symmetric on both sides). `_SIG`
suffix distinguishes the signature form from the batch-32 bare
identifier form and the batch-31 call-site-prefix form.

## §4 Cross-catalog implications

Three new `CROSS_CATALOG_PAIRS` rows, all EQUAL (structural — via
`catalog_common` re-export identity, mirroring `BRIDGE_ENDPOINT` and
`JS_P3_WAITABLES_TOKEN`):

| identifier                                    | sync const                         | async const                        | relation |
|-----------------------------------------------|------------------------------------|------------------------------------|----------|
| `futureNewFromPromise(promise, elemDesc)`     | `FUTURE_NEW_FROM_PROMISE_SIG`      | `FUTURE_NEW_FROM_PROMISE_SIG`      | Equal    |
| `streamNewFromAsyncIterable(iter, elemDesc)`  | `STREAM_NEW_FROM_ASYNC_ITERABLE_SIG` | `STREAM_NEW_FROM_ASYNC_ITERABLE_SIG` | Equal  |
| `errorContextFromValue(err)`                  | `ERROR_CONTEXT_FROM_VALUE_SIG`     | `ERROR_CONTEXT_FROM_VALUE_SIG`     | Equal    |

`EXPECTED_CROSS_CATALOG_PAIRS` bumps 26 → 29.

Full-scan implications (batch-29 rule 3): each new SIG needle has to
be inspected against every needle in the *other* catalog for
undocumented substring relations. Enumeration:

- `"futureNewFromPromise(promise, elemDesc)"` (sync SIG) vs. async:
  - Contains `SCHEDULER_FUTURE_NEW_FROM_PROMISE_PREFIX` =
    `"_scheduler.futureNewFromPromise("`? NO — the SIG lacks the
    `_scheduler.` prefix and the trailing `(`.
  - Contained by any async needle? Only by the async-side
    `FUTURE_NEW_FROM_PROMISE_SIG` (EQUAL — the documented row).
  - EQUAL with any other async needle? NO.
- `"streamNewFromAsyncIterable(iter, elemDesc)"` (sync SIG) vs. async:
  - Contains `SCHEDULER_STREAM_NEW_FROM_ASYNC_ITERABLE_PREFIX` =
    `"_scheduler.streamNewFromAsyncIterable("`? NO — same reasoning.
  - Contained by any async needle? Only by its `catalog_common`
    partner (EQUAL).
  - EQUAL with any other async needle? NO.
- `"errorContextFromValue(err)"` (sync SIG) vs. async:
  - Contains any async needle? NO — no async needle is a substring.
  - Contained by any async needle other than the SIG partner? NO —
    the nearest lexical neighbour is Cluster D's
    `INTRINSIC_ERROR_CONTEXT_NEW_FROM_MEMORY` (sync-only) which
    shares only the `errorContext` prefix.
  - EQUAL with any other async needle? NO.

Reverse direction (async SIG vs. sync catalog): by symmetry (same
literal on both sides) the async SIG cross-scans against the sync
catalog reduce to:

- Contains `FUTURE_NEW_FROM_PROMISE` = `"futureNewFromPromise"` (sync
  bare, batch 32)? YES — SYNC_IN_ASYNC when the async-side SIG is
  scanned against the sync-side bare. Same conclusion for
  `streamNewFromAsyncIterable`. This yields 2 additional documented
  rows (batch-33 SYNC_IN_ASYNC), not EQUAL:

  | identifier                   | sync const                       | async const                          | relation      |
  |------------------------------|----------------------------------|--------------------------------------|---------------|
  | `futureNewFromPromise`       | `FUTURE_NEW_FROM_PROMISE`        | `FUTURE_NEW_FROM_PROMISE_SIG`        | SYNC_IN_ASYNC |
  | `streamNewFromAsyncIterable` | `STREAM_NEW_FROM_ASYNC_ITERABLE` | `STREAM_NEW_FROM_ASYNC_ITERABLE_SIG` | SYNC_IN_ASYNC |
  | `errorContextFromValue`      | `ERROR_CONTEXT_FROM_VALUE`       | `ERROR_CONTEXT_FROM_VALUE_SIG`       | SYNC_IN_ASYNC |

  All three: the bare sync identifier IS a proper substring of the
  new async SIG needle. Documented as SYNC_IN_ASYNC. Similarly, the
  sync-side bare vs. sync-side SIG is intra-catalog (no cross-catalog
  row).

- Also: `FUTURE_NEW_FROM_PROMISE` (sync bare) vs. `FUTURE_NEW_FROM
  _PROMISE_SIG` (async SIG re-export): the sync bare is a proper
  substring of the async SIG. Same as above — already covered by the
  three SYNC_IN_ASYNC rows.

Total new rows: **3 EQUAL + 3 SYNC_IN_ASYNC = 6.**
`EXPECTED_CROSS_CATALOG_PAIRS` bumps 26 → 32.

Intra-catalog overlap check: within a single catalog, the SIG needle
is a superstring of the bare needle (sync side) and a superstring of
nothing (async side). The batch-27 rule-1 dedup check is a set-based
duplicate check, not a substring check — both catalogs already contain
substring-related pairs (e.g., `_bridgeEndpoint` bare vs. compound
sigs on the async side), so intra-catalog substring overlaps are
tolerated by design. No dedup collision.

## §5 Migration touch points

Precise diff outline:

1. `catalog_common` (add Cluster G below existing 2 consts):
   ```rust
   /// Scheduler bridge-method prelude signatures. Sync catalog
   /// asserts ABSENCE (transitively via the batch-32 bare-name
   /// witness — signature form is a superstring of the bare form);
   /// async catalog asserts PRESENCE (Scheduler class-body
   /// method-definition site in the prelude of every async-surface
   /// fixture).
   pub const FUTURE_NEW_FROM_PROMISE_SIG: &str =
       "futureNewFromPromise(promise, elemDesc)";
   pub const STREAM_NEW_FROM_ASYNC_ITERABLE_SIG: &str =
       "streamNewFromAsyncIterable(iter, elemDesc)";
   pub const ERROR_CONTEXT_FROM_VALUE_SIG: &str =
       "errorContextFromValue(err)";
   ```

2. `sync_invariant_catalog` — new Cluster G block:
   ```rust
   // ── Cluster G: Scheduler bridge-method prelude-signature
   //    absence (batch 33 — hoisted via catalog_common). See
   //    docs/design-async-phase-c-catalog-cluster-g-signatures.md.
   pub use super::catalog_common::{
       ERROR_CONTEXT_FROM_VALUE_SIG, FUTURE_NEW_FROM_PROMISE_SIG,
       STREAM_NEW_FROM_ASYNC_ITERABLE_SIG,
   };
   ```
   Extend `ALL` with the three new needles.

3. `async_present_catalog` — new Cluster G block:
   ```rust
   // ── Cluster G: Scheduler bridge-method prelude-signature
   //    presence (batch 33 — hoisted via catalog_common).
   pub use super::catalog_common::{
       ERROR_CONTEXT_FROM_VALUE_SIG, FUTURE_NEW_FROM_PROMISE_SIG,
       STREAM_NEW_FROM_ASYNC_ITERABLE_SIG,
   };
   ```
   Extend `ALL` with the three new needles.

4. Refactor `p3_c5b_scheduler_bridge_methods_defined_in_prelude_for_fixture_40`
   to `use async_present_catalog::{...}` and reference the constants
   rather than inline literals. (No behavior change — still three
   `js.contains(NEEDLE)` asserts.)

5. Bump `EXPECTED_CATALOG_LEN` 22 → 25.
   Bump `EXPECTED_ASYNC_PRESENT_CATALOG_LEN` 23 → 26.
   Bump `EXPECTED_CROSS_CATALOG_PAIRS` 26 → 32.

6. Extend `p3_sync_only_invariant_catalog_meta_witness` rule-2
   enumeration (the manual `for c in [...]` list) with the 3 new
   consts. This is a clean additive change — the rule body is
   unchanged; only the enumeration list grows.

7. Extend `p3_async_present_catalog_meta_witness` rule-2 enumeration
   with the 3 new consts. Same clean addition.

8. Extend `p3_cross_catalog_consistency_meta_witness` `sync_named` and
   `async_named` reverse-map slices with the 3 new consts each. Add 6
   new `CROSS_CATALOG_PAIRS` rows (3 EQUAL + 3 SYNC_IN_ASYNC).

Sync witness `p3_c5b_scheduler_bridge_methods_absent_for_fixture_03_shape`
NOT touched — the batch-32 bare-name assertion transitively covers
the signature form. No new sync-side witness added. `SYNC_INVARIANT
_WITNESS_NAMES` unchanged. `ASYNC_PRESENT_WITNESS_NAMES` unchanged
(the async-side witness `p3_c5b_scheduler_bridge_methods_defined_in
_prelude_for_fixture_40` was NEVER listed in that array — it inlines
literals which the batch-28 meta-witness would flag if the witness
were listed; the refactor to `use` the constants makes it eligible
for listing, and we DO list it now to complete the async-catalog
coverage).

Wait — verify: is the async-side witness listed in
`ASYNC_PRESENT_WITNESS_NAMES` today? Grep shows it is NOT
(mod.rs:1320-1353). Adding it to that list is a clean addition; the
refactor to use catalog constants is exactly what makes it eligible.

## §6 Zero-snapshot-delta expectation

No emit-side runtime code touched — every change lives under
`#[cfg(test)]`. `catalog_common` additions are `pub const &str`
literals only. `pub use` re-exports are compile-time renamings. The
witness refactor swaps inline literals for imported constants of
identical value. Snapshot delta MUST be 0 files / 0 lines.

Acceptance: `cargo test --test snapshots` green WITHOUT `BLESS=1`.

## §7 Acceptance criteria

1. `cargo build` green.
2. `cargo test` green; total pass count ≥ baseline plus 1 (the
   async-side witness gains listing coverage — no new witness added,
   just an existing one entering the meta-witness's enforcement
   orbit).
3. `cargo test --test snapshots` green WITHOUT `BLESS=1`.
4. `p3_c5b_scheduler_bridge_methods_defined_in_prelude_for_fixture_40`
   still passes — assertions preserved except the literal → constant
   swap.
5. `p3_c5b_scheduler_bridge_methods_absent_for_fixture_03_shape` still
   passes unchanged (Cluster F′ batch-32 semantics preserved
   verbatim).
6. All three meta-witnesses (batch 27 / 28 / 29) still pass; batch 27
   witnesses the enlarged 25-needle sync catalog; batch 28 witnesses
   the enlarged 26-needle async catalog and the newly-listed async
   witness; batch 29 witnesses the enlarged 32-pair table against the
   enlarged scan slices on both sides.
7. `catalog_common` grows from 2 to 5 consts.
8. Branch `refactor/catalog-cluster-g-signatures` not pushed, not
   merged to main.

## §8 Frontier assessment

After Cluster G lands, batch-32 §8's 5 residuals reduce to 4:

| # | residual                                              | status pre-batch-33 | status post-batch-33 |
|---|-------------------------------------------------------|---------------------|----------------------|
| 1 | `callAsyncExport` sync-side ABSENCE                   | deferred            | deferred (unchanged) |
| 2 | `errorContextFromValue` async-side CALL-SITE lift     | deferred            | deferred (Cluster G's async-side SIG landing is orthogonal — SIG covers the class-body definition, not a dispatch call site) |
| 3 | Bridge-method prelude-signature needles (Cluster G)   | deferred            | **CLOSED (this arc)**|
| 4 | `JS_P3_SCHEDULER` async-side lift                     | deferred            | deferred (unchanged) |
| 5 | `CLASS_SCHEDULER` async-side compound needle          | deferred            | deferred (unchanged) |

Residual #2 has a new context: after Cluster G, the async catalog
contains `ERROR_CONTEXT_FROM_VALUE_SIG` (the class-body definition
site). The residual #2 candidate is a `SCHEDULER_ERROR_CONTEXT_FROM
_VALUE_PREFIX` needle for a dispatch call-site (analogous to
Cluster F's `SCHEDULER_FUTURE_NEW_FROM_PROMISE_PREFIX`) — still an
open follow-up if a future arc surfaces such a call-site witness.
No dispatch-site witness for `errorContextFromValue` currently
exists in `src/emit/mod.rs`, so residual #2 remains squarely on the
async frontier.

Residual #1 (`callAsyncExport` sync-side) — Cluster G does not touch
`callAsyncExport`. Batch 31 §4 rationale (transitive absence via
missing `_schedulers` map) still holds; residual unchanged.

Residuals #4 / #5 — orthogonal to Cluster G. No dependencies gained.

Post-batch-33 frontier: 4 residuals remain. Each is arc-sized in the
same batch-N rhythm.

**Lesson for the memory files.** Cluster G is the first arc to
introduce a new cluster and hoist to `catalog_common` in the same
commit — the batch-30 pattern applied at cluster birth rather than as
a follow-up dedup. This elides the "land parallel then dedup" two-arc
overhead when the pair is provably EQUAL from the audit. Future
clusters where the audit surfaces byte-identical literals on both
sides should default to hoist-at-birth. Recorded here for
propagation; suggest a MEMORY.md note titled "hoist-at-birth for
EQUAL cross-catalog pairs".
