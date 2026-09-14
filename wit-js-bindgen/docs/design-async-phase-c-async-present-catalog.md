# Async-present catalog + meta-witness — audit + canonical catalog (batch 28)

Baseline: main at `3c3d67d` (merge of batch 27 — sync-invariant meta-witness).
Symmetric follow-up to batch 27; see
`docs/design-async-phase-c-sync-invariant-meta-witness.md`.

## §1 Goal

Batch 27 landed `mod sync_invariant_catalog` — a 19-needle catalog of
substrings that MUST BE ABSENT from sync-only fixture emits. Six sync
witnesses reference the shared catalog and a meta-witness enforces
canonical-drift detection (dedup, `ALL` completeness, no re-inlining,
every listed witness references the module).

Batch 27's report §10 explicitly flagged the symmetric follow-up: the
async-fixture witnesses that assert POSITIVE presence of
`_bridgeEndpoint`, `JS_P3_WAITABLES`, `JS_P3_SCHEDULER`,
`_makeScheduler`, `_lookupScheduler`, `_schedulers`, `_packSubtaskResult`,
`beginHostImportSubtask`, `_registerSchedulers` and their canonical
call-site + prelude-signature compound forms are the SAME identifiers
viewed from the OTHER side, and they carry the same silent-drift
exposure — a witness could quietly assert against a misspelled or
narrowed canonical prefix and continue to pass while an emit regression
slipped by another witness whose subset does not overlap.

This arc extracts a shared `mod async_present_catalog`, rewrites the
identified async-present witnesses to source their needles from it, and
adds a meta-witness that mirrors the batch-27 4-rule discipline.

## §2 Audit findings (before-table)

Search: `rg 'js\.contains|body\.contains|snap\.contains' src/emit/mod.rs`
filtered to positive assertions (excluding `!X.contains(...)`) that name
async-lane identifiers. Explicitly excluded:

- The 6 witnesses already in `sync_invariant_catalog` (batch 27).
- The `p3_sync_only_invariant_catalog_meta_witness` itself (batch 27).
- `p3_c8_runtime_fixup_*_predecessor_arcs_hold` chain-extenders — they
  forward-carry sentinels rather than acting as primary assertions.
- `element_descriptor_pair_for_prim` frozen-string witnesses (batch 26).
- `p3_c6m_q7_instance_wrapped_boundary_resolves_through_wrapped_path`
  (L8070) — its needle
  `_bridgeEndpoint(_schedulers, _instances[0], _retH, _schedulers, _instances[3], "future.readable"`
  contains internal quotes and is highly fixture-specific; the shared
  `BRIDGE_ENDPOINT_CALL_PREFIX` needle captures the drift-sensitive
  substring, so the Q7 witness's remaining literal is fixture data,
  not a canonical form. Documented as a `follow-up` in §5.

| #  | Witness (`fn` name)                                                                    | Line | Needle(s) referenced from the async-present catalog                                                     | Fixture / substrate                                       |
|----|----------------------------------------------------------------------------------------|------|---------------------------------------------------------------------------------------------------------|-----------------------------------------------------------|
| 1  | `p3_waitables_prelude_emitted_for_fixture_40_shape`                                    | 1480 | `BRIDGE_ENDPOINT_TOKEN`                                                                                 | `emit_js` fixture-40 shape                                |
| 2  | `p3_c5a_scheduler_binding_emitted_for_fixture_40_shape`                                | 1739 | `MAKE_SCHEDULER_INSTANCE_DECL`                                                                          | `emit_js` fixture-40 shape                                |
| 3  | `p3_c6a_lookup_scheduler_helper_emitted_for_fixture_40`                                | 1980 | `LOOKUP_SCHEDULER_FN_DECL`                                                                              | `emit_js` fixture-40 shape                                |
| 4  | `p3_c6a_consumer_scheduler_map_populated_for_fixture_40_shape`                         | 2023 | `SCHEDULERS_MAP_NEW`, `SCHEDULERS_SET_UNDERSCORE_INSTANCE`                                              | `emit_js` fixture-40 shape                                |
| 5  | `p3_c6a_impl_scheduler_map_binding_emitted_for_async_shape`                            | 2053 | `SCHEDULERS_MAP_NEW`, `SCHEDULERS_SET_UNDERSCORE_MP`                                                    | `emit_impl_js` async shape                                |
| 6  | `p3_c6b_transpile_dispatch_shape_uses_lookup_with_fallback`                            | 2212 | `LOOKUP_SCHEDULER_CALL_PREFIX`                                                                          | `emit_async_intrinsic_dispatch_task_return_for_test(3)`   |
| 7  | `p3_c6c_async_lower_wrap_site_uses_sync_arrow_shape_for_fixture_40`                    | 2374 | `SYNC_ARROW_PRODUCE_PACK`, `BEGIN_HOST_IMPORT_ASYNC_ARROW`                                              | `emit_js(P3_C6C_ASYNC_FIXTURE_WIT, "w")`                  |
| 8  | `p3_c6d_bridge_endpoint_body_defined_in_prelude_for_fixture_40`                        | 2448 | `BRIDGE_ENDPOINT_FN_SIG_FULL`                                                                           | `emit_js(P3_C6D_ASYNC_FIXTURE_WIT, "w")`                  |
| 9  | `p3_c8_runtime_fixup_6_inner_trampoline_snapshot_has_write_and_zero_return`            | 4248 | `BRIDGED_CONST_LET`                                                                                     | snapshot `45-composed-async/root.mjs`                     |
| 10 | `p3_c8_defect_9_witness_fixed_at_fixup_7`                                              | 4312 | `LOOKUP_TASK_RETURN_DISPATCH_IDX0`                                                                      | snapshot `45-composed-async/root.mjs`                     |
| 11 | `p3_c8_runtime_fixup_7_ctx_form_emits_outer_task_return_dispatch`                      | 4386 | `LOOKUP_TASK_RETURN_DISPATCH_TEMPLATE`                                                                  | `transpile.rs` source                                     |
| 12 | `p3_c8_runtime_fixup_7_sig_form_emits_outer_task_return_dispatch_defensive`            | 4417 | `LOOKUP_TASK_RETURN_DISPATCH_TEMPLATE`                                                                  | `transpile.rs` source                                     |
| 13 | `p3_c8_runtime_fixup_7_outer_trampoline_snapshot_has_task_return_and_zero`             | 4446 | `BRIDGED_CONST_LET`, `LOOKUP_TASK_RETURN_DISPATCH_IDX0`                                                 | snapshot `45-composed-async/root.mjs`                     |
| 14 | `p3_c8_runtime_fixup_7_inner_trampoline_snapshot_preserves_fixup_6_shape`              | 4491 | `BRIDGED_CONST_LET`                                                                                     | snapshot `45-composed-async/root.mjs`                     |
| 15 | `p3_c8_runtime_fixup_8_snapshot_register_schedulers_present`                           | 4727 | `REGISTER_SCHEDULERS_CALL_INDENT4`                                                                      | snapshot `45-composed-async/root.mjs`                     |
| 16 | `p3_c8_runtime_fixup_8_defect_12_witness_snapshot_call_site_uses_sibling`              | 6101 | `LOOKUP_SCHEDULER_CALL_PREFIX`, `BRIDGE_ENDPOINT_CALL_PREFIX`                                           | snapshot `47-composed-async-record-12-runtime/root.mjs`   |
| 17 | `p3_c6e_composed_async_fixture_45_snapshot_emits_bridge_site`                          | 6747 | `BRIDGE_ENDPOINT_FN_SIG_MINIMAL`, `BRIDGE_ENDPOINT_CALL_PREFIX`, `SCHEDULERS_GET_INSTANCES_PREFIX`, `SCHEDULERS_SET_INSTANCES_PREFIX` | snapshot `45-composed-async/root.mjs`                     |
| 18 | `p3_c7_async_abi_on_ok_when_async_surface_seen`                                        | 6671 | `JS_P3_WAITABLES_TOKEN`, `BRIDGE_ENDPOINT_TOKEN`                                                        | `emit_with_options(..., AsyncAbi::On)` (P3_C7 async WIT)  |
| 19 | `p3_c6g_composed_async_fixture_46_snapshot_emits_record_bridge_site`                   | 6904 | `BRIDGE_ENDPOINT_CALL_PREFIX`, `SCHEDULERS_SET_INSTANCES_PREFIX`                                        | snapshot `46-composed-async-record/root.mjs`              |
| 20 | `p3_c6i_composed_async_fixture_47_snapshot_emits_12byte_bridge_site`                   | 7056 | `BRIDGE_ENDPOINT_CALL_PREFIX`                                                                           | snapshot `47-composed-async-record-12/root.mjs`           |
| 21 | `p3_c8_stacking_a_record_pod_emits_bridge_endpoint`                                    | 7139 | `BRIDGE_ENDPOINT_CALL_PREFIX`                                                                           | snapshot `46-composed-async-record-pod-runtime/root.mjs`  |
| 22 | `p3_c8_stacking_a_record_pod_prelude_shape`                                            | 7192 | `BRIDGE_ENDPOINT_FN_SIG_PREFIX`                                                                         | snapshot `46-composed-async-record-pod-runtime/root.mjs`  |
| 23 | `p3_c8_stacking_b_record_12_emits_bridge_endpoint`                                     | 7267 | `BRIDGE_ENDPOINT_CALL_PREFIX`                                                                           | snapshot `47-composed-async-record-12-runtime/root.mjs`   |
| 24 | `p3_c8_stacking_b_record_12_prelude_shape`                                             | 7336 | `BRIDGE_ENDPOINT_FN_SIG_PREFIX`                                                                         | snapshot `47-composed-async-record-12-runtime/root.mjs`   |
| 25 | `p3_c6j_composed_async_fixture_48_snapshot_emits_string_bridge_site`                   | 7501 | `BRIDGE_ENDPOINT_CALL_PREFIX`                                                                           | snapshot `48-composed-async-string/root.mjs`              |
| 26 | `p3_c6h_composed_async_fixture_49_snapshot_emits_error_context_bridge_site`            | 7599 | `BRIDGE_ENDPOINT_CALL_PREFIX`                                                                           | snapshot `49-composed-async-error-context/root.mjs`       |
| 27 | `p3_c6k_composed_async_fixture_49_snapshot_emits_list_handle_string_bridge_site`       | 7720 | `BRIDGE_ENDPOINT_CALL_PREFIX`                                                                           | snapshot `49-composed-async-list-handle-string/root.mjs`  |

Tangential positive-assertion witnesses NOT in scope for this arc:

| # | Witness                                                             | Why excluded                                                                                     |
|---|---------------------------------------------------------------------|--------------------------------------------------------------------------------------------------|
| A | `p3_scheduler_prelude_emitted_for_fixture_40_shape` (L1546)         | Asserts C4 endpoint methods (`class Scheduler`, `_packSubtaskResult`, `_unpackCallback`, …) via a needle-array loop that overlaps sync-catalog Cluster C+D — a separate cross-catalog symmetry pass (deferred, §5). |
| B | `p3_c4_endpoint_methods_present_for_fixture_40_shape` (L1633)       | Same rationale — asserts `futureNew(elemDesc)`, `errorContextNew(msg)`, …; overlaps sync-catalog Cluster E; deferred. |
| C | `p3_c5a_async_export_wrapper_uses_call_async_export` (L1784)        | Asserts on the emitted wrapper call `_scheduler.callAsyncExport(_instance.exports[...])` — a per-fixture compound literal without cross-witness reuse; would over-formalize.                    |
| D | `p3_c5b_import_wrapper_uses_scheduler_future_bridge_for_fixture_40` (L1840) & `p3_c5b_import_wrapper_uses_scheduler_stream_bridge` (L1870) | Bridge-method identifiers (`_scheduler.futureNewFromPromise(`, `_scheduler.streamNewFromAsyncIterable(`) — used in one witness each; single-site anchors, low drift risk, may be lifted in a future cluster-F pass. |

**Verdict — DIVERGE.** As with sync-side, each async-present witness
asserts a narrower deliverable-specific subset (C5a scheduler-binding,
C6a lookup-helper, C6d bridge-endpoint prelude, C6e-k composed-async
snapshots, fixup-6/7 trampoline shapes, …). Forcing every witness to
iterate the full canonical set would dilute each into a nonspecific
scaffold check. The right refactor keeps every subset intact and
requires each needle to be drawn from the shared catalog.

## §3 Canonical pattern + rationale

Introduce `pub(super) mod async_present_catalog` inside `mod tests`
adjacent to `sync_invariant_catalog` (~line 1108). Structure mirrors
batch 27's:

- One `pub const` per canonical present-in-async-emit needle, grouped
  by cluster.
- `pub const ALL: &[&str]` — the complete catalog.
- Sibling `pub(super) const ASYNC_PRESENT_WITNESS_NAMES: &[&str]` names
  every witness in §2's table.

**Clusters (5, ~20 needles):**

- **A — Cross-scope `_bridgeEndpoint` (definition + call sites)** (6):
  `BRIDGE_ENDPOINT_TOKEN`, `BRIDGE_ENDPOINT_FN_SIG_MINIMAL`,
  `BRIDGE_ENDPOINT_FN_SIG_PREFIX`, `BRIDGE_ENDPOINT_FN_SIG_FULL`,
  `BRIDGE_ENDPOINT_CALL_PREFIX`, `BRIDGED_CONST_LET`.

- **B — Scheduler-map plumbing (make / register / populate)** (7):
  `SCHEDULERS_MAP_NEW`, `SCHEDULERS_SET_INSTANCES_PREFIX`,
  `SCHEDULERS_GET_INSTANCES_PREFIX`, `SCHEDULERS_SET_UNDERSCORE_INSTANCE`,
  `SCHEDULERS_SET_UNDERSCORE_MP`, `MAKE_SCHEDULER_INSTANCE_DECL`,
  `REGISTER_SCHEDULERS_CALL_INDENT4`.

- **C — `_lookupScheduler` helper + late-bound task-return dispatch** (4):
  `LOOKUP_SCHEDULER_FN_DECL`, `LOOKUP_SCHEDULER_CALL_PREFIX`,
  `LOOKUP_TASK_RETURN_DISPATCH_TEMPLATE`, `LOOKUP_TASK_RETURN_DISPATCH_IDX0`.

- **D — Sync-arrow subtask wire (C6c async-lower)** (2):
  `SYNC_ARROW_PRODUCE_PACK` (raw-string constant; contains internal
  double-quotes), `BEGIN_HOST_IMPORT_ASYNC_ARROW`.

- **E — `JS_P3_*` prelude gates (positive)** (1):
  `JS_P3_WAITABLES_TOKEN`.

`SCHEDULERS_SET_UNDERSCORE_INSTANCE` vs `SCHEDULERS_SET_INSTANCES_PREFIX`
are DELIBERATELY distinct — the former is the fixture-40 consumer-shape
wire (`_schedulers.set(_instance, _scheduler);`, single underscore-
qualified alias); the latter is the composed-async compound
(`_schedulers.set(_instances[`, indexed array). Collapsing them would
mask a rename in either direction.

Each of the 27 witnesses in §2 is rewritten to `use
async_present_catalog::{...}` and reference the constants rather than
inline the literal. Subsets stay intact. Zero snapshot delta expected.

**Cross-catalog note.** Both catalogs describe (from opposite angles)
the same set of canonical async-only identifiers. Where the async-
present catalog re-encodes a bare identifier already living in
`sync_invariant_catalog` (e.g. `_bridgeEndpoint`, `JS_P3_WAITABLES`),
the constants are deliberately DUPLICATED rather than re-exported: the
sync catalog is the batch-27 artifact and this arc's mandate excludes
touching it. A future cross-catalog consistency meta-witness could
lock the two lists to a common source of truth; that is out of scope
here and noted in §5 as follow-up.

## §4 Meta-witness design

`p3_async_present_catalog_meta_witness` (Layer-1 test in `mod tests`)
asserts four things in one arc — the direct mirror of batch 27's
`p3_sync_only_invariant_catalog_meta_witness`:

1. **Catalog non-empty and deduplicated.** `ALL.len()` matches the
   expected count (`EXPECTED_ASYNC_PRESENT_CATALOG_LEN`) and every
   entry is unique.
2. **Every `pub const` appears in `ALL`.** Manual list of every named
   constant — the compiler's `#[allow(dead_code)]` discipline cannot
   enforce membership; this check does.
3. **Every listed witness references `async_present_catalog::`.**
   Extract each function body from `include_str!("mod.rs")` (same
   trick as batch 27's meta-witness) and assert its text contains
   `async_present_catalog::`.
4. **No listed witness inlines any catalog needle as a raw quoted
   literal.** For each needle, scan the body for BOTH the plain-form
   `"…"` (with escaped internal quotes and backslashes) AND the raw-
   string form `r#"…"#`. Cluster D's `SYNC_ARROW_PRODUCE_PACK` contains
   internal double-quotes; the plain-form encoding handles those
   correctly and the raw-form encoding covers the alternative-inline
   escape hatch.

The plain-form escaping is:
```rust
let escaped = needle.replace('\\', "\\\\").replace('"', "\\\"");
let plain_form = format!("\"{escaped}\"");
```
Rule (4)'s check is `!body.contains(&plain_form) && !body.contains(&raw_form)`.

## §5 Migration touch points

Source touches (all within `mod tests` in `src/emit/mod.rs`):

- New: `mod async_present_catalog { ... }` block (~50 lines) adjacent
  to `sync_invariant_catalog` at ~line 1108.
- New: `ASYNC_PRESENT_WITNESS_NAMES: &[&str]` (27 entries).
- New: `fn p3_async_present_catalog_meta_witness()` (~90 lines).
- Rewrite: 27 witnesses listed in §2 (each switches inline `"..."`
  literals to `async_present_catalog::CONST_NAME` references).

No snapshot touches. No `src/marshal.rs` touches. No changes to
`sync_invariant_catalog`. No changes to the batch-27 meta-witness.
No changes to `_predecessor_arcs_hold` chain-extenders. No changes to
batch-26 frozen-string witnesses.

**Deferred follow-ups (noted, not fixed in-arc):**

- `p3_c6m_q7_instance_wrapped_boundary_resolves_through_wrapped_path`
  (L8070) contains an internal-quote compound needle
  (`… _instances[3], "future.readable" …`). Its call-site prefix is
  covered by the shared `BRIDGE_ENDPOINT_CALL_PREFIX`; the fixture-
  specific tail (indices, side-string) is data, not a canonical
  form, so refactoring it under this arc would add noise without
  drift value.
- `p3_scheduler_prelude_emitted_for_fixture_40_shape` and
  `p3_c4_endpoint_methods_present_for_fixture_40_shape` iterate
  needle-arrays that overlap the sync catalog's Cluster C–E — a
  cross-catalog symmetry pass could lift shared constants (e.g.
  `_packSubtaskResult`, `errorContextNew(msg)`) into a single source
  of truth. Deferred so this arc stays symmetric with batch 27.
- Cluster-F candidate: single-site scheduler-bridge method needles
  (`_scheduler.futureNewFromPromise(`,
  `_scheduler.streamNewFromAsyncIterable(`, `_scheduler.callAsyncExport(`)
  — deferred to keep the catalog tight.
- A cross-catalog consistency meta-witness that guarantees every bare
  identifier duplicated between `sync_invariant_catalog` and
  `async_present_catalog` has the same string value.

## §6 Zero-snapshot-delta expectation

No emit-side runtime code changes. All edits live under `#[cfg(test)]`.
Snapshot delta MUST be zero files / zero lines. Acceptance:
`cargo test --test snapshots` green WITHOUT `BLESS=1`.

## §7 Acceptance criteria

1. `cargo build` green.
2. `cargo test` green — pass count `>=` baseline + 1 (the new
   meta-witness).
3. `cargo test --test snapshots` green WITHOUT `BLESS=1`.
4. All 27 pre-existing witnesses in §2 still pass with unchanged
   semantics (each subset intact — no assertion added or dropped
   except the pure literal → constant swap).
5. Meta-witness fires and passes.
6. Branch `refactor/async-present-catalog` not pushed, not merged to
   main.
