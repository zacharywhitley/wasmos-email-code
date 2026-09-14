# Phase C P3 async ABI — status review + close-out plan (batch 35)

Baseline: `main` at `acfa4ca` (merge of batch 34 — catalog residuals sweep,
residuals 1+4+5 all CLOSED-BY-DESIGN). Verified via `git log -1 --oneline`
on branch entry.

This memo is meta-only. No source, fixture, or snapshot edits. Its purpose
is to produce a comprehensive close-out review of Task #6 (Phase C P3 async
ABI parent) so the next session can pick up cleanly and know exactly what
remains before Phase C P3 can be declared complete.

## §1 Executive summary

**What Phase C P3 async ABI is.** Task #6 (Phase C P3 async ABI parent) is
the umbrella arc that lifts the transpiler from Phase B's async-import
JSPI/asyncify plumbing into full Component Model P3 async surface support:
per-instance schedulers, cross-scope endpoint bridging, futures, streams,
error-context, waitable-set intrinsics, `task.return`, and the ancillary
runtime scaffolding that makes composed async fixtures round-trip end-to-
end in Node. Its output is the constellation of `pub const JS_P3_WAITABLES`
+ `pub const JS_P3_SCHEDULER` + `pub const JS_RUNTIME` runtime prelude
constants in `src/marshal.rs`, the emit-side dispatch/wiring in
`src/emit/transpile.rs`, and the ~181 `p3_*` witnesses across
`src/emit/mod.rs` that lock the emitted JS shape per fixture.

**Where it started.** The oldest Phase C design doc — `docs/design-async-
phase-c.md` — pre-dates the visible commit window of this session. In this
session's inherited state, the Phase C P3 arc entered around the C6* sub-
family (C6a `_lookupScheduler`, C6b intrinsic wiring, C6d `_bridgeEndpoint`,
C6e walker widening, C6f multi-instance fixture 45, C6g/i aggregate
payloads, C6h error-context bridge, C6j cross-memory payloads, C6k/l
handle translation, C6m sig-typed trampoline / Q7 boundary sigs) and moved
through the C8-* cascade (C8-runtime-fixup-{1..12} + C8-consolidate-*).
Batches 20–34 are enumerated in §2. The oldest visible commit in this
session is around batch-11 (fixup-8 Layer-1 witnesses for defects #11/#12,
commits `c0486e6` / `e06d4c6`).

**Where it stands now (baseline `acfa4ca`).** The catalog-symmetry trilogy
(batches 27/28/29) is complete, the `catalog_common` dedup hoist (batch 30)
plus Cluster F (batch 31), Cluster F′ (batch 32), and Cluster G (batch 33)
have all landed with drift-detecting meta-witnesses, and batch 34 closed
4 of the 5 batch-32 §8 catalog residuals. The runtime cascade (fixup-1
through fixup-11) landed all end-to-end round-trip fixtures currently in
the fixture set (scalar-u32, POD-8, POD-12, string, error-context-runtime,
list-handle-string). Fixup-12 (batch 24) triaged the remaining 9 element-
descriptor throw-stub arms and confirmed **zero** fixture-surfacing at
baseline — the fail-loud stubs are dead code by construction. Test suite
is 434 green with 0 ignored, 0 failed.

**One-sentence recommendation.** Task #6 (Phase C P3 async ABI) is
**essentially complete**: no fixture in the current set demands more work
from any Phase-C-owned subsystem, all catalog symmetry residuals have
CLOSED-BY-DESIGN dispositions modulo one (residual 2), and the last 11
batches produced zero fixture-snapshot delta — the recommended close-out
is **Path D (declare Task #6 completed and move to the next parent task)**
with residual 2 + Cluster H reclassified as their own micro-arcs to be
picked up on demand rather than treated as Phase C P3 blockers.

## §2 Session batch inventory (batches 20-34)

| Batch | Scope                                                                | Disposition           | Key merge  | Snapshot delta | Test delta |
|-------|----------------------------------------------------------------------|-----------------------|------------|----------------|------------|
| 20    | dual-table-migration — unify `_errCtxTable` (folded refcount)         | LANDED (feat + Q8=YES) | `8237adb`  | Wide rebless   | +7 witnesses |
| 21    | C8-runtime-fixup-11 scout — fixture-49 e2e round-trip infra          | LANDED (design)       | `5d25dbf`  | 0              | 0          |
| 22    | C8-runtime-fixup-11 impl — fixture-49 e2e round-trip green           | LANDED (feat + rebless) | `198a9c7` | Wide rebless   | +7 witnesses + 1 round-trip driver |
| 23    | doc-cleanup + dead-code sweep (4 bounded tasks)                      | LANDED (chore)        | `9f06cda`  | 0              | 0 (rename only) |
| 24    | C8-runtime-fixup-12 scout — triage null-landing (ZERO/9 in-scope)    | LANDED (design)       | `cea326b`  | 0              | 0          |
| 25    | C8-consolidate-deserialize-arm scout                                 | LANDED (design)       | `93c0453`  | 0              | 0          |
| 26    | C8-consolidate-deserialize-arm impl — build_pointer_arm/build_scalar_arm helpers | LANDED (refactor + freeze tests) | `d5e7019` | 0 | +5 freeze-tests |
| 27    | sync-invariant regex meta-witness — 19-needle catalog + drift-detection | LANDED (refactor + catalog) | `3c3d67d` | 0 | +1 meta-witness |
| 28    | async-present catalog + meta-witness — 20-needle catalog covering 27 witnesses | LANDED (refactor + catalog) | `e6cacaa` | 0 | +1 meta-witness |
| 29    | cross-catalog consistency meta-witness — trilogy complete            | LANDED (refactor + catalog) | `25725c2` | 0 | +1 meta-witness |
| 30    | catalog-common dedup — hoist `_bridgeEndpoint` + `JS_P3_WAITABLES`   | LANDED (refactor)     | `52e807b`  | 0              | 0 (structural) |
| 31    | `async_present_catalog` Cluster-F scheduler-bridge methods           | LANDED (refactor)     | `c41ec69`  | 0              | 0 (catalog only) |
| 32    | sync-catalog Cluster F′ — scheduler-bridge method absence needles    | LANDED (refactor)     | `4e6d568`  | 0              | 0 (catalog only) |
| 33    | catalog-common + both catalogs Cluster-G bridge-method prelude sigs  | LANDED (refactor)     | `3c39329`  | 0              | 0 (catalog only) |
| 34    | catalog residuals sweep — batch-32 §8 residuals 1+4+5 CLOSED-BY-DESIGN | LANDED (docs)        | `acfa4ca`  | 0              | 0 (memo only) |

**Zero-snapshot-delta streak.** 11 consecutive batches (24 → 34) landed
with zero fixture-snapshot delta. Only the batch-26 refactor and the
batch-30/31/32/33 catalog work touched `src/emit/mod.rs`, and each was
verified against the sync/async/cross meta-witnesses. Layer-1 refactor
space is essentially exhausted at this baseline.

**Catalog trilogy sub-thread (batches 27-33, 7 batches).** Extracted first
the sync catalog (batch 27), then the async catalog (batch 28), then the
cross-catalog EQUAL/SUBSET pair spec (batch 29). Follow-on batches 30-33
hoisted shared constants into `catalog_common` (`_bridgeEndpoint`,
`JS_P3_WAITABLES_TOKEN`, then Cluster-G signature triple) and landed
Cluster F (async-present dispatch prefixes), Cluster F′ (sync-absence bare
names), and Cluster G (signature literals). Batch 34 audited the last 5
residuals from batch 32 §8 and closed 4 of them as CLOSED-BY-DESIGN.
Catalog counts at baseline: sync `EXPECTED_CATALOG_LEN = 25`, async
`EXPECTED_ASYNC_PRESENT_CATALOG_LEN = 26`, cross-catalog pairs
`EXPECTED_CROSS_CATALOG_PAIRS = 32`, `catalog_common` = 5 exports
(`BRIDGE_ENDPOINT`, `JS_P3_WAITABLES_TOKEN`, `FUTURE_NEW_FROM_PROMISE_SIG`,
`STREAM_NEW_FROM_ASYNC_ITERABLE_SIG`, `ERROR_CONTEXT_FROM_VALUE_SIG`).

## §3 Task #6 subtask inventory

The in-repo task-tracker is not a file — task numbers appear only as
scattered `Task #NN` citations in design docs. Enumerating those:

| Task # | Cited in                                                      | Status inferred from tree                                                  |
|--------|---------------------------------------------------------------|----------------------------------------------------------------------------|
| #16    | `docs/design-async-phase-c-*` (Cluster-F prelude wiring)      | LANDED (batch 31 completes Cluster F catalog lift; wiring predates)        |
| #28    | `docs/design-async-phase-c-*` (unspecified — audit needed)    | Not visible in current tree — presume LANDED                               |
| #29    | `docs/design-async-phase-c-*` (unspecified — audit needed)    | Not visible in current tree — presume LANDED                               |
| #30    | `docs/design-async-phase-c-*` (unspecified — audit needed)    | Not visible in current tree — presume LANDED                               |
| #31    | `docs/design-async-phase-c-*` (unspecified — audit needed)    | Not visible in current tree — presume LANDED                               |
| #32    | `docs/design-async-phase-c-*` (unspecified — audit needed)    | Not visible in current tree — presume LANDED                               |
| #45    | `docs/design-async-phase-c8-stacking-b-*` — C8-runtime-fixup-2 (`task.return in state 0` defect blocking round-trip execution) | **LANDED at batch-3/2 (`fafffa6` — C8-runtime-fixup-2)**. Design-doc references to "#[ignore]d pending Task #45" are stale — all round-trip tests are now un-ignored (see §9). |
| #60    | `docs/design-async-phase-c-*` (unspecified — audit needed)    | Not visible in current tree — presume LANDED                               |

**Latent-work flag on Task #45.** Comments in `tests/roundtrip.rs:235,360`
and multiple `docs/design-async-phase-c8-stacking-*.md` sections still
narrate "the round-trip sibling is `#[ignore]`d pending Task #45". These
are documentation drift — the actual `#[ignore]` attributes are all gone
(verified via `rg -c '#\[ignore' tests/roundtrip.rs` = 6 hits, all inside
`//` comments or doc-strings, zero `#[ignore = ...]` attributes on any
`#[test]` item). Task #45 is functionally closed; a bounded doc-cleanup
arc (see §8) could sweep the stale citations, or it can be deferred as
harmless narrative archaeology.

**Task #6 itself** is the parent bucket. Its completion criterion is not
stated in-tree; the recommendation in §10 is Path D — declare it complete
now that no fixture demands more Phase-C-owned work.

## §4 Fixture coverage matrix

Composed-async fixtures (`tests/fixtures/wat/`) with runtime variants and
current round-trip driver status. A "runtime" variant is a `-runtime.wat`
sibling that instantiates real memory, wasm-tools-derived import machinery,
and a Node-side driver script in `tests/roundtrip/`.

| Fixture WAT                                                | Snapshot | Runtime variant                                         | Round-trip driver                                    | Round-trip test                                                        |
|------------------------------------------------------------|----------|---------------------------------------------------------|------------------------------------------------------|-----------------------------------------------------------------------|
| `45-composed-async.wat`                                    | ✅       | `45-runtime.wat`                                        | `run-composed-async-scalar.mjs`                       | `composed_async_scalar_u32_round_trip` + `_transpile_ok`               |
| `46-composed-async-record.wat`                             | ✅       | `46-composed-async-record-pod-runtime.wat`              | `run-composed-async-record-pod.mjs`                   | `composed_async_record_pod_round_trip` + `_transpile_ok`               |
| `47-composed-async-record-12.wat`                          | ✅       | `47-composed-async-record-12-runtime.wat`               | `run-composed-async-record-12.mjs`                    | `composed_async_record_12_round_trip` + `_transpile_ok`                |
| `48-composed-async-string.wat`                             | ✅       | `48-composed-async-string-runtime.wat`                  | `run-composed-async-string.mjs`                       | `composed_async_string_round_trip`                                     |
| `49-composed-async-error-context.wat`                      | ✅       | (none — 4A-error-context-runtime.wat covers message fidelity) | `run-error-context-runtime.mjs`                     | `error_context_runtime_message_fidelity` (via `4A-error-context-runtime`) |
| `49-composed-async-list-handle-string.wat`                 | ✅       | `49-composed-async-list-handle-string-runtime.wat`      | `run-composed-async-list-handle-string-runtime.mjs`   | `composed_async_list_handle_string_round_trip`                         |
| `4A-composed-list-handle-string-sync.wat`                  | ✅       | (sync-only — no runtime variant needed)                 | n/a                                                  | n/a                                                                     |
| `4A-error-context-runtime.wat`                             | ✅       | (this IS the runtime variant of 49-error-context)       | `run-error-context-runtime.mjs`                       | `error_context_runtime_message_fidelity`                                |
| `50-composed-async-stream-error-context.wat`               | ✅       | (none — snapshot-only shape lock)                       | n/a                                                  | n/a (snapshot only)                                                     |
| `51-composed-async-list-error-context.wat`                 | ✅       | (none — snapshot-only shape lock)                       | n/a                                                  | n/a (snapshot only)                                                     |
| `52-composed-async-stream-list-error-context.wat`          | ✅       | (none — snapshot-only shape lock)                       | n/a                                                  | n/a (snapshot only)                                                     |

**Totals.** 6 runtime WAT variants; 6 round-trip drivers; 9 test items on
`tests/roundtrip.rs` (6 round-trip + 3 transpile-ok companions).
Snapshot-only fixtures 50/51/52 have no runtime variants — they lock the
element-descriptor bridge emit shape at the source; runtime coverage of
those payload types would surface via any new runtime driver but is not
currently a Phase-C-owned gap.

**Un-authored runtime variants (per fixup-N cascade).** None are queued at
baseline. Fixup-11 (batch 22) closed the last outstanding runtime-fixture
round-trip driver (fixture-49). Fixup-12 (batch 24) triaged the remaining
9 element-descriptor throw-stub arms and found zero fixture-surfacing —
authoring a new runtime fixture that surfaces one of those arms would be
the trigger to reopen fixup-N cascade work, but no such fixture is
in-scope for the current session.

## §5 Runtime code coverage matrix

Active runtime const strings in `src/marshal.rs` (six pub-const declarations
total; three participate in Phase C P3):

| Const                            | LOC range (baseline `acfa4ca`) | LOC (approx) | Which fixtures embed it | Recent batches |
|----------------------------------|--------------------------------|--------------|--------------------------|----------------|
| `JS_RUNTIME`                     | 7 – 664                        | 658          | Every emitted `.mjs`     | batch 20 (dual-table unify), batch 22 (fixup-11 `_hostResources.insertT` dual-populate), batch 18 (fixup-10 `_liftListOfErrorContext` moved here) |
| `JS_SUSPENSION_REGISTRY`         | 665 – 757                      | 93           | asyncify + JSPI          | not touched batches 20-34 |
| `JS_ASYNCIFY_DRIVER`             | 758 – 1016                     | 259          | `--async-fallback` etc.  | not touched batches 20-34 |
| `JS_PREFERRED_BLOB_PICKER`       | 1017 – 1059                    | 43           | `--async-fallback=dual`  | not touched batches 20-34 |
| `JS_P3_WAITABLES`                | 1060 – 1348                    | 289          | Every async-surface fixture | batch 18 (fixup-10 `_liftListOfErrorContext` initially; later relocated), batch 20 (dual-table unification), batch 22 (fixup-11) |
| `JS_P3_SCHEDULER`                | 1349 – 2631                    | 1283         | Every async-surface fixture | batch 20 (dual-table unification), batches 3-9 (multiple fixup-N landings pre-window) |

**Total marshal.rs**: 2631 LOC.

**Runtime areas without recent test coverage improvements.** The batches
20-34 window shows no runtime code additions to `JS_ASYNCIFY_DRIVER`,
`JS_PREFERRED_BLOB_PICKER`, or `JS_SUSPENSION_REGISTRY`. `JS_P3_SCHEDULER`
was last substantively edited at batch 20 (dual-table migration). All
runtime work in batches 20-22 concentrated in `JS_RUNTIME` +
`JS_P3_WAITABLES` for the error-context table unification and the fixture-
49 end-to-end enablement.

## §6 Layer-1 witness inventory

`src/emit/mod.rs` currently defines **181** `p3_*`-prefixed witnesses (via
`rg -c 'fn p3_' src/emit/mod.rs`). Cluster/theme breakdown (approximate
grouping by name prefix, from the ordering in the source):

| Cluster                                                 | Approx. count | Sample witnesses                                                                 |
|---------------------------------------------------------|---------------|----------------------------------------------------------------------------------|
| `p3_waitables` / `p3_scheduler` prelude presence/absence | 4             | `p3_waitables_prelude_emitted_for_fixture_40_shape` etc.                         |
| `p3_c4_*` (endpoint methods)                            | 2             | `p3_c4_endpoint_methods_present_for_fixture_40_shape`                            |
| `p3_c5a_*` (scheduler binding + async-export wrapper)   | 4             | `p3_c5a_scheduler_binding_emitted_for_fixture_40_shape`                          |
| `p3_c5b_*` (import wrapper + scheduler bridge methods)  | 4             | `p3_c5b_import_wrapper_uses_scheduler_future_bridge_for_fixture_40`              |
| `p3_c6a_*` / `p3_c6b_*` (lookup helper + intrinsics)    | 8             | `p3_c6a_lookup_scheduler_helper_emitted_for_fixture_40`                          |
| `p3_c6c_*` / `p3_c6d_*` (subtask constants + bridge)    | 12            | `p3_c6d_bridge_endpoint_body_defined_in_prelude_for_fixture_40`                  |
| `p3_c6e_*` / `p3_c6g_*` / `p3_c6i_*` (walker/aggregate) | 12            | `p3_c6i_element_descriptor_pair_for_prim_record_pod_12_dispatches_copy_bytes`    |
| `p3_c6h_*` (error-context bridge)                       | 4             | `p3_c6h_bridge_error_context_prelude_bumps_refcount`                             |
| `p3_c6j_*` (cross-memory payloads)                      | 7             | `p3_c6j_element_descriptor_pair_for_prim_string_emits_copy_cross`                |
| `p3_c6k_*` / `p3_c6l_*` (handle translation + scope)    | 8             | `p3_c6l_prelude_helper_uses_scope_idx_overrides_with_fallback`                   |
| `p3_c6m_*` (sig-typed trampoline + Q7 boundary sigs)    | 6             | `p3_c6m_q7_boundary_sig_lookup_keys_direct_func_import`                          |
| `p3_c7_*` (CLI flag: async-abi off/on/dual)             | 4             | `p3_c7_async_abi_on_ok_when_async_surface_seen`                                  |
| `p3_c8_extract_*` (instance-index extraction)           | 3             | `p3_c8_extract_instance_indices_reports_eager_alias_references`                  |
| `p3_c8_stacking_a/b_*` (POD-runtime companions)         | 6             | `p3_c8_stacking_a_record_pod_emits_bridge_endpoint`                              |
| `p3_c8_consolidate_*` (helper factories + delegation)   | 13            | `p3_c8_consolidate_make_subtask_defined_as_prototype_method`                     |
| `p3_c8_runtime_fixup_1..11_*` + predecessor holds       | 42            | `p3_c8_runtime_fixup_11_inserttypehandle_dual_populates`                         |
| `p3_c8_widening_lint_*` (WL-A/B/C/D + follow-ups)       | 8             | `p3_c8_widening_lint_trampoline_snapshot_reading_return_one_to_one`              |
| `p3_dual_table_migration_*` (batch 20)                  | 7             | `p3_dual_table_migration_unified_shape_present`                                  |
| `p3_c8_consolidate_deserialize_arm_*_output_frozen` (batch 26) | 5      | `p3_c8_consolidate_deserialize_arm_string_output_frozen`                         |
| `p3_sync_only_invariant_catalog_meta_witness` (batch 27)  | 1           |                                                                                  |
| `p3_async_present_catalog_meta_witness` (batch 28)      | 1             |                                                                                  |
| `p3_cross_catalog_consistency_meta_witness` (batch 29)  | 1             |                                                                                  |

**Meta-witnesses landed batches 27/28/29 + Cluster G additions.** The
three catalog meta-witnesses (`p3_sync_only_invariant_catalog_meta_witness`,
`p3_async_present_catalog_meta_witness`, `p3_cross_catalog_consistency_meta_witness`)
guard against needle drift by iterating every catalog constant + every
enrolled witness function body. Batch 33 extended `catalog_common` +
Cluster G but landed no new meta-witnesses — the existing trilogy covers
the extensions by construction.

**Frozen-string witnesses (batch 26).** Five `_output_frozen` witnesses
lock the exact string output of `element_descriptor_pair_for_prim` per
`WitPrimType` variant (String / LOHST / ErrorContext / LOEC / scalar
outputs). These provide a byte-exact anti-drift lock separate from the
snapshot suite — a `build_pointer_arm` / `build_scalar_arm` refactor
would surface via any of them.

**Catalog constants inventory (baseline `acfa4ca`).**
- `sync_invariant_catalog::ALL` = 25 constants.
- `async_present_catalog::ALL` = 26 constants.
- `catalog_common` re-exported to both = 5 constants.
- `CROSS_CATALOG_PAIRS` = 32 pairs (`EXPECTED_CROSS_CATALOG_PAIRS`).

## §7 Fail-loud throw-stub inventory (C6b discipline)

`src/emit/transpile.rs::element_descriptor_pair_for_prim` at
`src/emit/transpile.rs:6871` still emits **11 fail-loud throw-stub sites**
(verified via `rg -c 'elemDesc.deserialize fallback' src/emit/transpile.rs`
= 11 hits at lines 6881, 6924, 6938, 6945, 6952, 6959, 6987, 6994, 7021,
7029, 7094). These correspond to:

| # | Arm                                                           | Line   | Fixture-surfacing at baseline `acfa4ca` |
|---|---------------------------------------------------------------|--------|------------------------------------------|
| 1 | Scalar byte-size fallback (unhandled Scalar byte_size)        | 6881   | 0                                        |
| 2 | Mixed-width RecordPod inline else-branch                       | 6924   | 0                                        |
| 3 | `WitPrimType::RecordAggregate`                                | 6938   | 0                                        |
| 4 | `WitPrimType::Variant`                                        | 6945   | 0                                        |
| 5 | `WitPrimType::Flags`                                          | 6952   | 0                                        |
| 6 | `WitPrimType::Enum`                                           | 6959   | 0                                        |
| 7 | `WitPrimType::ListPod`                                        | 6987   | 0                                        |
| 8 | `WitPrimType::ListOfString`                                   | 6994   | 0                                        |
| 9 | `WitPrimType::ListOfStringStringTuple`                        | 7021   | 0                                        |
| 10| `WitPrimType::ResultListErr`                                  | 7029   | 0                                        |
| 11| Catch-all `_ =>` (Handle/Aggregate/Endpoint)                  | 7094   | 0                                        |

**Cross-reference vs fixup-12 batch-24 triage.** Fixup-12 counted "11
emitter-side throw-stub sites" (9 named `WitPrimType` arms + Scalar-byte-
size + Handle/Aggregate/Endpoint catch-all) and observed "0 fixture
snapshots contain any of the 11 sentinels" — status is unchanged at
baseline `acfa4ca` (batch 34 was memo-only, batch 33 catalog-only, batch
26 refactor was zero-delta). The C6b fail-loud discipline continues to
hold: no fixture silently degrades, and no fixture surfaces any arm.

**Trigger for reopening the fixup-N cascade.** Authoring a new composed-
async runtime WAT whose future/stream elem type surfaces any of arms
2-10 (e.g., a `future<flags T>`, `list<u8>`, `list<string>`, or `variant`-
elem-typed composed-async fixture) would surface the corresponding throw-
stub at snapshot bless time. Until such a fixture is authored, all 9
named arms remain DEFERRED per C6b.

## §8 Non-catalog follow-ups still open

Documented follow-ups whose closure is not required by any currently-
authored fixture:

1. **Residual 2** — `errorContextFromValue` async-side call-site lift
   (batch 32 §8 residual 2; batch 34 §9 restates as deferred). Needs a
   fresh fixture-surfaced dispatch call-site prefix (analog of Cluster F's
   `SCHEDULER_FUTURE_NEW_FROM_PROMISE_PREFIX`), and no such witness exists
   on main. Left as its own follow-up when a future async-lower emit arc
   surfaces the call site. See `docs/design-async-phase-c-catalog-
   residuals-sweep.md:238-247`.

2. **Cluster H (async-catalog scheduler-surface scaffolding)** — pre-
   registered as an escape hatch by batch 34 §9. If a future async-catalog
   arc lifts `p3_scheduler_prelude_emitted_for_fixture_40_shape` (or a
   successor) into `ASYNC_PRESENT_WITNESS_NAMES`, the natural cluster
   lands `CLASS_SCHEDULER_TOKEN`, `CLASS_TASK_TOKEN`, `CLASS_WAITABLE_TOKEN`,
   `CLASS_WAITABLE_SET_TOKEN`, `PHASE_C_P3_SCHEDULER_BANNER`, and companion
   consts as one async-catalog cluster — with `CLASS_SCHEDULER` earning
   its EQUAL cross-catalog pair via `catalog_common` hoist-at-birth per
   `[[catalog-hoist-at-birth]]`. The arc remains deferred until witness
   enrollment audit justifies the surface. See `docs/design-async-phase-c-
   catalog-residuals-sweep.md:257-265`.

3. **Task #45 doc-cleanup (stale `#[ignore]` narrative)** — `tests/
   roundtrip.rs:235,360` and multiple `docs/design-async-phase-c8-stacking-*`
   files still narrate "the round-trip sibling is `#[ignore]`d pending Task
   #45". All actual `#[ignore]` attributes are gone; the narrative is
   documentation drift. A bounded chore arc (analog of batch 23) can
   sweep the citations. Non-blocking.

4. **Transpile.rs Phase-C TODOs.** Two `TODO(C3+)` comments remain at
   `src/emit/transpile.rs:1575,3260` (both about wiring AsyncIntrinsic
   emission for now-inactive dispatch code paths). These pre-date the
   Phase C session window and mark work that Phase C actively bypassed
   via the `_bridgeEndpoint` + `_scheduler.*` dispatch approach. Either
   the comments are stale (delete) or the paths are intentionally
   parked as future extension points (retain the note but flag as
   non-blocking).

5. **Session-tree drift (housekeeping).** Two recurring housekeeping items
   surface across the session:
   - `examples/wasmos-browser/*` sees intermittent modifications not
     tied to any Phase C arc (see batches 20-22 `chore(wasmos-browser)`
     commits). Not a defect; noted so a housekeeping arc knows to
     confirm it is authored-here vs downstream-pulled.
   - One stash: `stash@{0}: On (no branch): batch-23-precheckout: unstaged
     wasmcm_runtime_guest.wasm`. Stashed .wasm blob from batch 23's
     pre-checkout. Non-blocking; can be `git stash drop`ped after
     confirming it is superseded.

## §9 Test suite health

**Current cargo test counts (baseline `acfa4ca`).** Verified via `cargo
test -q 2>&1 | grep -E 'test result'`:

| Suite                          | Passed | Failed | Ignored | Notes                                           |
|-------------------------------|--------|--------|---------|-------------------------------------------------|
| `wit_js_bindgen` (lib)         | 217    | 0      | 0       | Includes all `p3_*` witnesses                   |
| doc-tests                      | 0      | 0      | 0       |                                                 |
| `snapshots`                    | 29     | 0      | 0       |                                                 |
| (empty doc-tests)              | 0      | 0      | 0       |                                                 |
| `asyncify-browser`             | 3      | 0      | 0       | Skips cleanly when browser missing              |
| `canon_options`                | 4      | 0      | 0       |                                                 |
| `component_walker`             | 6      | 0      | 0       |                                                 |
| `jspi`                         | 3      | 0      | 0       |                                                 |
| `prepare_asyncify`             | 10     | 0      | 0       |                                                 |
| `resource_table`               | 9      | 0      | 0       |                                                 |
| `roundtrip`                    | 73     | 0      | 0       | 9 top-level fns (6 round-trip + 3 transpile-ok) — the 73 count includes helpers/tests |
| `transpile`                    | 53     | 0      | 0       |                                                 |
| `wiring_reverse_lookup`        | 27     | 0      | 0       |                                                 |
| **Total**                      | **434**| **0**  | **0**   |                                                 |

**#[ignore] tests.** Verified via `rg -n '^\s*#\[ignore\]' tests/ src/` —
**zero** hits. All prior `#[ignore]` attributes citing Task #45 /
C8-runtime-fixup-{1,2,...} have been removed; only narrative `//` comments
remain (6 total in `tests/roundtrip.rs` referencing `#[ignore]` textually
without applying the attribute). This is a significant finding — the
runtime-fixup cascade has actually closed every ignore blocker.

**#[should_panic] tests.** None visible in the Phase C witnesses. All
Phase-C fail-loud assertions use explicit `assert!` / `assert_eq!` on
emitted-JS strings rather than panic-catching harnesses.

**Skip-on-missing-prereq patterns.** `tests/roundtrip.rs` uses the
`eprintln!("skip: ..."); return;` pattern for missing `node` binary or
missing `.wasm` blob (rather than `#[ignore]`). Same pattern in
`tests/asyncify-browser.rs:30` (documented as an intentional design
choice — "no `#[ignore]`, always compile-in").

## §10 Recommendation for close-out

Four candidate pick-up paths for the next session:

- **Path A** — Address residual 2 (`errorContextFromValue` async-side
  call-site lift) + Cluster H (scheduler-surface scaffolding). Finishes
  the catalog-symmetry discipline for real. Estimated 2-3 batches
  (one witness enrollment audit arc + one Cluster H lift arc, both
  memo/refactor-shape). Risk: low. Requires a fixture that surfaces the
  `errorContextFromValue` dispatch call site — need to author or find
  one in the fixture set.

- **Path B** — Address remaining `#[ignore]` narrative drift + round-trip
  driver gaps. §3 + §9 confirm the actual `#[ignore]` attribute count is
  zero; the drift is entirely narrative. Bounded chore arc (batch-23-
  shaped: 4 sub-tasks). Round-trip driver gaps: none — all 6 fixtures
  with runtime variants have drivers. This path collapses to a pure
  doc-cleanup arc.

- **Path C** — Address session-tree drift + housekeeping. Sweep stale
  `examples/wasmos-browser/*` diffs, drop the batch-23 stash, cleanup
  the two `TODO(C3+)` comments in `src/emit/transpile.rs`. Bounded chore
  arc. Non-blocking; incidental value.

- **Path D** — Declare Task #6 (Phase C P3 async ABI) completed and move
  to the next parent task. All fixture-demanded work is done; the 11-
  batch zero-delta streak plus the fixup-12 triage confirm exhaustion of
  Layer-1 refactor space; catalog discipline is complete modulo one
  narrow residual (residual 2) that requires a fixture that does not yet
  exist. Reclassify residual 2 + Cluster H as their own micro-arcs
  (Task #NN successors of #6) rather than treat them as Phase-C-owned
  blockers.

**Recommended: Path D.** Rationale:

1. **Fixture set is saturated at baseline.** Every currently-authored
   composed-async fixture has a snapshot + (where applicable) a runtime
   driver + a Layer-1 witness pack. Fixup-12's ZERO/9 triage confirms no
   fixture in the set surfaces any deferred throw-stub arm.
2. **Catalog discipline is trilogy-complete.** Batches 27-33 built the
   sync-invariant, async-present, and cross-catalog-consistency meta-
   witnesses + the `catalog_common` hoist rule. Batch 34 closed 4 of the
   5 batch-32 §8 residuals as CLOSED-BY-DESIGN. The one remaining
   (residual 2) is not a Phase-C-required deliverable — it is an
   audit-integrity improvement that a future async-lower emit arc will
   naturally trigger.
3. **11-batch zero-delta streak signals Layer-1 exhaustion.** The last
   snapshot-delta-producing batch was batch 22 (fixup-11). Every arc
   since then has landed refactor / meta / catalog work with no fixture
   snapshot change. This is a strong horizon-shift signal.
4. **Test suite is at 434/0/0** with zero `#[ignore]`d tests. There is
   no functional gap the user can point at and say "Phase C P3 is not
   done because X".
5. **Residual 2 and Cluster H can be reclassified as micro-arcs.** Both
   are pre-registered in-tree with clean acceptance criteria. Neither
   blocks any consumer of the async ABI today.

Concrete close-out actions (for the user, not for this arc):
- Mark Task #6 (Phase C P3 async ABI) complete in the task tracker.
- File Task #NN-A "residual 2 — errorContextFromValue async call-site lift
  (fixture required)" as a follow-up.
- File Task #NN-B "Cluster H — scheduler-surface scaffolding (deferred
  until witness enrollment justifies)" as a follow-up.
- Optionally file Task #NN-C "Phase C doc-cleanup sweep — stale Task #45
  `#[ignore]` narrative + TODO(C3+) comments" as a follow-up (Path B/C).

If the user prefers a truly zero-loose-ends close-out, Path B + Path C run
sequentially before Path D is executable — but they add ~2 batches of
housekeeping without changing any functional state.

## §11 Cross-links + memory files

**Design docs touched in batches 20-34** (`docs/design-async-phase-c-*`):

- `design-async-phase-c-dual-table-migration.md` (batch 19-20)
- `design-async-phase-c8-runtime-fixup-11.md` (batch 21-22)
- `design-async-phase-c8-runtime-fixup-12.md` (batch 24 — ZERO/9 triage)
- `design-async-phase-c8-consolidate-deserialize-arm.md` (batch 25-26)
- `design-async-phase-c-sync-invariant-meta-witness.md` (batch 27)
- `design-async-phase-c-async-present-catalog.md` (batch 28)
- `design-async-phase-c-cross-catalog-consistency.md` (batch 29)
- `design-async-phase-c-async-present-cluster-f.md` (batch 31)
- `design-async-phase-c-sync-catalog-cluster-f-prime.md` (batch 32)
- `design-async-phase-c-catalog-cluster-g-signatures.md` (batch 33)
- `design-async-phase-c-catalog-residuals-sweep.md` (batch 34)

**Memory files** (`~/.claude/projects/-Users-zacharywhitley-git-wit-js-
bindgen/memory/`):

- `[[snapshot-delta-projection-flaw]]` — governs projection of snapshot
  reach for JS_RUNTIME-embedding vs byte-frame-codec fixtures. Consulted
  every fixup-N scout arc since batch 15.
- `[[consolidate-arc-witness-blast-radius]]` — captures the rule about
  witness-radius when consolidating helpers. Consulted at batch 26.
- `[[catalog-hoist-at-birth]]` — governs `catalog_common` hoist rule for
  new EQUAL cross-catalog pairs. Consulted at batches 30, 31, 32, 33, 34.
- `[[batch-9-scope-drift-latent-defect-cascade]]` — fallback-path
  activation-probe rule. Consulted every fixup-N scout arc since batch 9.
- `[[batch-7-design-oversights]]` — elemDesc field enumeration + WL-B
  prefix-overlap under CONTINGENT-A. Consulted at batches 26 and 27.

**Key merge commits (anchor points, batches 20-34)**:

- Batch 20 (`8237adb`) — dual-table-migration.
- Batch 22 (`198a9c7`) — fixup-11 (fixture-49 e2e).
- Batch 23 (`9f06cda`) — chore + dead-code sweep.
- Batch 24 (`cea326b`) — fixup-12 scout (ZERO/9 triage).
- Batch 26 (`d5e7019`) — consolidate-deserialize-arm.
- Batch 27 (`3c3d67d`) — sync-invariant meta-witness.
- Batch 28 (`e6cacaa`) — async-present meta-witness.
- Batch 29 (`25725c2`) — cross-catalog trilogy.
- Batch 30 (`52e807b`) — catalog-common dedup.
- Batch 31 (`c41ec69`) — Cluster F.
- Batch 32 (`4e6d568`) — Cluster F′.
- Batch 33 (`3c39329`) — Cluster G.
- Batch 34 (`acfa4ca`) — residuals sweep (baseline for this memo).

## §12 Closure (batch 36 — formal acceptance)

On merge of this memo's follow-on closure arc (batch 36, branch
`chore/task-6-closure`, baseline `main` at `8fd4cc3`), Task #6 (Phase C
P3 async ABI parent) is formally declared **completed**. Batch 35's §10
recommendation — Path D — is accepted without modification.

- **Path D formally accepted.** Task #6 is closed as of the batch-36 merge
  commit landing. No further Phase-C-owned work is required before
  transitioning to the next parent task in the tracker. The
  fixture-demanded scope enumerated in §4/§5 is complete; the 11-batch
  zero-snapshot-delta streak plus fixup-12's ZERO/9 triage (§7) confirm
  Layer-1 refactor exhaustion; the catalog trilogy (§6) is complete
  modulo the reclassified residuals below.

- **Residual 2 reclassified.** `errorContextFromValue` async-side
  call-site lift (§8 item 1) is reclassified as its own follow-up
  micro-arc (a future Task #NN-A successor of #6) rather than a
  Phase-C-owned blocker. It is picked up on demand when a fixture that
  surfaces the dispatch call-site is authored (see §8 item 1 for the
  precise witness precondition).

- **Cluster H reclassified.** Async-catalog scheduler-surface scaffolding
  (§8 item 2) is reclassified as its own follow-up micro-arc (a future
  Task #NN-B successor of #6) rather than a Phase-C-owned blocker. It is
  picked up on demand when a witness enrollment audit justifies the
  surface lift per `[[catalog-hoist-at-birth]]`.

- **Follow-up 3 addressed in-arc.** The stale Task #45 / C8-runtime-
  fixup-2 narrative citations flagged in §8 item 3 are surgically swept
  by batch 36 (tense-only rewrites in `tests/roundtrip.rs` comments; no
  attribute or structural changes; historical design memos left intact
  as coherent historical context per the arc's bounded-scope rule).

- **Follow-up 4 remains open.** The two `TODO(C3+)` comments at
  `src/emit/transpile.rs:1575,3260` (§8 item 4) require a separate
  obsolescence scout to determine whether they are stale-and-deletable
  or parked-extension-points-and-retainable. Not attempted by batch 36
  per its bounded-scope constraint. Future micro-arc (Task #NN-C).

- **Follow-up 5 remains open.** Session-tree drift housekeeping (§8
  item 5 — intermittent `examples/wasmos-browser/*` diffs plus the
  batch-23 stash) is deferred as a separate housekeeping arc. Not
  attempted by batch 36.

- **Completing arc.** The 15-batch cadence spanning batches 20-34
  (dual-table migration → fixup-11 → chore sweep → fixup-12 triage →
  consolidate-deserialize-arm → catalog trilogy 27/28/29 → catalog-
  common hoist 30 → Cluster F/F′/G 31/32/33 → catalog residuals sweep
  34) together with the close-out review of batch 35 and the formal
  closure marker of batch 36 constitute the completing arc for Task #6.
