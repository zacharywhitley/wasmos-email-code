# Design — Cluster K (error-context payload helpers) scout (batch 51)

Baseline: main at `aec49a6` (merge doc for batch 49 CoreType/Gc
canon-option scope; last catalog-touching landing was batch 48
Cluster I waitables-scaffolding). Branch:
`scout/cluster-k-error-context-payload`.

Parallel arc: batch 50 (Cluster J waitable-set methods) is running
simultaneously in a separate worktree. This scout is INDEPENDENT —
its needle audit does not reference any batch-50 artifacts and its
cross-catalog projections are versus baseline `aec49a6` catalog
sizes (36 / 42 / 48).

## §1 Goal

Scope the eventual "error-context payload helpers" catalog cluster
and its enrollment surface: identify the payload-marshaling helper
literals that live in `JS_P3_WAITABLES` (not the accessor stubs at
:1076-1087 that Cluster I already landed), decide the batch-30
hoist-at-birth placement per candidate, and pre-scan for
intra-cluster and cross-cluster substring pairs BEFORE landing
(batch-45 sub-lesson from `[[catalog-hoist-at-birth]]`, applied
cleanly by batches 46/48).

Origin: batch 47 Cluster I scout §2a extras deferred (verbatim
`docs/design-async-phase-c-cluster-i-waitables-scaffolding.md`
L76-80):

> **Error-context payload marshaling** — `_bridgeErrorContext`,
> `_copyListOfErrorContext`, `_liftListOfErrorContext`, etc. Live
> in `JS_P3_WAITABLES` per marshal.rs L1200-1301 but scope is
> error-context-payload marshaling, not waitables scaffolding.
> Would form a Cluster K ("error-context-payload-helpers") if
> promoted.

The "different discipline" clue from the parent task memo maps to
this delineation exactly: Cluster I catalogued the **accessor stub
surface** (bare identifiers referenced by the emit-side scheduler
prelude gate); Cluster K addresses the **payload-marshaling helper
surface** (function declarations + call sites for the cross-scope
bridge / cross-memory list transfer / bridged-endpoint lift lanes).
Both live in `JS_P3_WAITABLES`; both are async-only. They differ in
call-site provenance (emit-side vs elemDesc-closure-in-runtime) and
in downstream enrollment reach.

## §2 Candidate needle audit

`JS_P3_WAITABLES` at baseline `aec49a6` spans
`src/marshal.rs:1060-1327` (verified via
`rg -n 'pub const JS_P3_' src/marshal.rs`). Candidate needles for
Cluster K (payload-marshaling scope — helper declarations + call
sites):

| # | needle                            | src/marshal.rs             | fixture 44 / 49                    | fixture 03 |
|---|-----------------------------------|----------------------------|------------------------------------|------------|
| 1 | `_bridgeErrorContext`             | `:1277` (JS_P3_WAITABLES)  | present (fixture 49 root.mjs, prelude + copyCross closure) | absent |
| 2 | `_copyListOfErrorContext`         | `:1293` (JS_P3_WAITABLES)  | present (fixtures 51/52, prelude)  | absent |
| 3 | `_liftListOfErrorContext`         | `:1318` (JS_P3_WAITABLES)  | present (fixtures 51/52, prelude + fallback deserialize) | absent |

All three appear together in every `JS_P3_WAITABLES`-embedding
fixture (19 files, per
`rg -l '_bridgeErrorContext' tests/expected -g '*.mjs' | wc -l` =
19, matches `_copyListOfErrorContext` and `_liftListOfErrorContext`
per the same grep) and are absent from every sync-only fixture
(`rg 'bridgeErrorContext|copyListOfErrorContext|liftListOfErrorContext' tests/expected/03-string-in/w.mjs`
returns empty).

### §2a Candidates rejected (out of Cluster K scope)

- **`_liftErrorContext`** (JS_RUNTIME:155) and **`_lowerErrorContext`**
  (JS_RUNTIME:159). Both live in JS_RUNTIME — always emitted, present
  in ALL 52 JS_RUNTIME-embedder fixtures INCLUDING the sync-only
  fixture 03 (grep-verified:
  `rg -l '_liftErrorContext' tests/expected -g '*.mjs' | wc -l` =
  52; and the string appears in fixture 03's `w.mjs`). They are not
  sync-forbidden and their async-present assertion would be
  trivially true on every fixture. They belong to the pre-async
  runtime surface (touched by batch 20 dual-table-migration but
  never sync/async-gated). Consequently they cannot yield an EQUAL
  (or any) cross-catalog row and do NOT belong in Cluster K.
  Rejected — architecturally not a sync/async cluster candidate.

- **`_copyErrorContext`** — grep returns zero hits
  (`rg '_copyErrorContext' src/marshal.rs`). No standalone
  cross-scope single-element copy helper exists at baseline; the
  cross-scope pump for a single error-context uses
  `_bridgeErrorContext` directly (candidate #1). Rejected — needle
  does not exist.

- **`_errCtxRefcountTable*`** — the pre-migration name. Batch 20
  dual-table-migration DELETED this table; the sync-invariant
  catalog Cluster E still lists two absence-only sentinels
  (`ERR_CTX_REFCOUNT_TABLE_DECL` / `ERR_CTX_REFCOUNT_TABLE_GET` at
  `src/emit/mod.rs:1233-1234`) as regression-guards against a
  re-split. Those are ALREADY catalog-mediated; they do NOT belong
  in Cluster K (they are sync-only negatives, no async-side
  counterpart). Leave untouched.

- **`errorContext*` scheduler-owned canon-ABI methods**
  (`errorContextNew`, `errorContextDebugMessage`, `errorContextDrop`,
  `errorContextIncRef`, `errorContextNewFromMemory`,
  `errorContextFromValue`). All live in `JS_P3_SCHEDULER`
  (:1349-end), not `JS_P3_WAITABLES`, AND all six are ALREADY
  catalogued: batch 27 landed the sync-side absence needles
  (`ERROR_CONTEXT_NEW_MSG` / `_DEBUG_MESSAGE` / `_DROP` / `_INC_REF`
  / `INTRINSIC_ERROR_CONTEXT_NEW_FROM_MEMORY`), batch 32 landed the
  bare-name `ERROR_CONTEXT_FROM_VALUE` (Cluster F′), batch 33
  landed the SIG form `ERROR_CONTEXT_FROM_VALUE_SIG` (Cluster G),
  batch 31 landed the async-side `SCHEDULER_ERROR_CONTEXT_FROM_VALUE_PREFIX`
  (Cluster F). See §5 cross-catalog reconciliation.

- **`_p3` shape sentinels / banners inside function bodies** — the
  three JS_P3_WAITABLES payload helpers each carry a preceding
  archaeology banner ("Phase C C6h — cross-scope error-context
  bridge…" at :1269, "Phase C C6h-follow-2 — cross-memory
  list<error-context> transfer…" at :1286, "Phase C
  C8-runtime-fixup-10 — lift a `list<error-context>` canonical-ABI
  value…" at :1303). No witness asserts any of these banners as
  presence/absence needles. Elective — do not add speculatively.

### §2b Broad-grep sweeps to bound the scope

- `rg '[A-Z][a-z]*ErrorContext' src/marshal.rs --line-number`
  surfaces `WitPrimType::ListOfErrorContext` (in a Rust doc comment
  at :1315), plus the three Cluster K candidate function bodies
  (:1293 `_copyListOfErrorContext`, :1312 `_copyListOfErrorContext`
  comment reference, :1318 `_liftListOfErrorContext`). No
  additional `*ErrorContext*` payload helper exists in the
  JS_P3_WAITABLES const body beyond the three candidates.

- `rg 'errCtx[A-Z]|_errCtx[A-Z]' src/marshal.rs --line-number`
  surfaces only `_errCtxTable` (JS_RUNTIME:131 — always emitted;
  not a Cluster K candidate) and comment archaeology mentioning
  the deleted `_errCtxRefcountTable`. No new needle.

- `rg 'ErrorContext' src/marshal.rs --line-number | wc -l` returns
  ~50 hits, all of which resolve to (a) the always-emitted JS_RUNTIME
  class + wrapper helpers, (b) the three Cluster K candidates, (c)
  the batch-27 scheduler-owned canon-ABI methods (all catalogued),
  or (d) design archaeology comments. No new payload-helper
  candidate emerges from the broad sweep.

## §3 Witness enrollment candidates

Witnesses that currently inline any §2 needle as a raw literal (via
`rg 'ErrorContext' src/emit/mod.rs --line-number`, filtered to the
payload-helper set, excluding batch-27 canon-ABI method literals and
Cluster F/F′/G call-site prefixes which are already catalogued):

**A. `p3_c6h_composed_async_fixture_49_snapshot_emits_error_context_bridge_site`**
(`src/emit/mod.rs:8362-8380`) — ALREADY enrolled in
`ASYNC_PRESENT_WITNESS_NAMES` (L1659). Inlines the following raw
literals against the fixture 49 snapshot: `_bridgeErrorContext` (as
part of a copyCross closure literal at L8372, and as the prelude
signature `function _bridgeErrorContext(srcMem, srcOff, dstMem, dstOff)`
at L8374). Rule-4-legal today (`_bridgeErrorContext` not yet a
catalog needle); landing Cluster K forces the swap-for-constant
refactor on this witness.

**B. `p3_c6h_element_descriptor_pair_for_prim_error_context_emits_bridge`**
(`src/emit/mod.rs:8315-8331`) — NOT enrolled in either name array.
Inlines `_bridgeErrorContext(srcMem, srcOff, dstMem, dstOff)` (L8321)
against a function-output assertion. Enrollment-eligible per
batch-28 discipline (Layer-1 emit-side lint, function-output test).
If enrolled in `ASYNC_PRESENT_WITNESS_NAMES`, it becomes the second
positive-presence witness anchoring `_bridgeErrorContext` (Test A
covers snapshot; Test B covers the arm-factory output). Rule 4 would
then require the needle to flow through a catalog constant.

**C. `p3_c6h_bridge_error_context_prelude_bumps_refcount`**
(`src/emit/mod.rs:8394-8424`) — NOT enrolled. Inlines
`function _bridgeErrorContext(srcMem, srcOff, dstMem, dstOff)` (L8401)
against fixture 49's snapshot. Enrollment-eligible; would give the
prelude-body-shape assertion a rule-4-forced catalog binding.

**D. `p3_c8_runtime_fixup_10_marshal_has_lift_loec_helper`**
(`src/emit/mod.rs:5854-5864`) — NOT enrolled. Inlines
`function _liftListOfErrorContext(m, ptr) {` (L8857) AND
`out[i] = _liftErrorContext(_readU32(m, listPtr + i * 4));` (L8861)
against the raw JS_P3_WAITABLES const. Enrollment-eligible; a
catalog-mediated version could lock the const-boundary invariant
that `_liftListOfErrorContext` lives in JS_P3_WAITABLES and NOT in
JS_RUNTIME (Q3 recommendation to defer — see §10).

**E. `p3_c8_runtime_fixup_10_elem_desc_loec_deserialize_replaces_stub`**
(`src/emit/mod.rs:5821-5834`) — NOT enrolled. Inlines
`deserialize: (m, ptr) => _liftListOfErrorContext(m, ptr)` (L8826)
as an arm-factory output assertion. Enrollment-eligible; batch-26
already rewrote this witness to a function-output form (see witness
docstring L5816-5819 acknowledging the batch-26 rewrite).

**F. `p3_c8_consolidate_deserialize_arm_error_context_output_frozen`**
(`src/emit/mod.rs:6312-6325`) and
**G. `p3_c8_consolidate_deserialize_arm_loec_output_frozen`**
(`src/emit/mod.rs:6330-6343`) — batch 26 frozen-string witnesses
(different discipline — the byte-identity discipline that locks the
character-for-character output of `element_descriptor_pair_for_prim`
for the ErrorContext and LOEC arms). BOTH inline Cluster K needles
verbatim (`_bridgeErrorContext(srcMem, srcOff, dstMem, dstOff)` at
L6316; `_copyListOfErrorContext(srcMem, srcOff, dstMem, dstOff, dstRealloc)`
at L6334; `_liftErrorContext(_readU32(m, ptr))` at L6318;
`_liftListOfErrorContext(m, ptr)` at L6336).

Per the parent task explicit constraint ("DO NOT touch batch-26
frozen-string witnesses — different discipline"), these are marked
CARVED-OUT: byte-identity discipline requires the full character
sequence to appear as a raw literal (a catalog constant would break
the expected-string assertion). See §10 Q1 for the disposition
strand.

### §3a Enrollment-eligibility summary

Per batch-28 discipline (a witness is enrollment-eligible if it
asserts a positive/negative invariant that could regress from a
canonical needle drift):

| witness | current enrollment | body needles                                                | discipline                | recommended action |
|---------|--------------------|-------------------------------------------------------------|---------------------------|--------------------|
| A (:8362) | async-enrolled   | `_bridgeErrorContext` (2 sites — closure + prelude sig)     | snapshot-shape            | Rule-4 refactor forced; catalog-mediate under Cluster K needles |
| B (:8315) | unenrolled       | `_bridgeErrorContext(srcMem,srcOff,dstMem,dstOff)`          | factory-output            | Enroll in `ASYNC_PRESENT_WITNESS_NAMES`; catalog-mediate |
| C (:8394) | unenrolled       | `function _bridgeErrorContext(srcMem,srcOff,dstMem,dstOff)` | snapshot-body             | Enroll (optional; see §10 Q4); catalog-mediate           |
| D (:5854) | unenrolled       | `function _liftListOfErrorContext(m, ptr) {`                 | runtime-const-shape       | Enroll (optional; see §10 Q4); catalog-mediate           |
| E (:5821) | unenrolled       | `deserialize: (m, ptr) => _liftListOfErrorContext(m, ptr)`   | factory-output            | Enroll; catalog-mediate                                  |
| F (:6312) | CARVED-OUT       | Cluster K needles + `_liftErrorContext`                      | frozen-string byte-ident. | LEAVE INLINE — batch-26 different discipline             |
| G (:6330) | CARVED-OUT       | Cluster K needles + `_liftListOfErrorContext`               | frozen-string byte-ident. | LEAVE INLINE — batch-26 different discipline             |

Sync-side witness for absence coverage: currently no witness
asserts the absence of `_bridgeErrorContext` / `_copyListOfErrorContext`
/ `_liftListOfErrorContext` on the sync-only fixture-03 shape.
Cluster I landed `p3_waitables_prelude_absent_for_fixture_03_shape`
(enrolled in `SYNC_INVARIANT_WITNESS_NAMES` L1378) which asserts
the accessor-stub absence; the payload helpers were left out of
that witness's needle list per the Cluster I scout §2 scope. See
§6 Group C for the disposition strand.

## §4 Cluster shape decision

**All-in vs incremental**: **all-in** for the three payload helpers
(`_bridgeErrorContext`, `_copyListOfErrorContext`,
`_liftListOfErrorContext`).

Rationale (mirrors batch-45 Cluster H Q1 and batch-47 Cluster I §4):
- Enrolled witness A (fixture 49 snapshot) inlines
  `_bridgeErrorContext` as raw literal; unenrolled witnesses B/C/D/E
  each inline at least one payload-helper needle. Landing a single
  needle (e.g. only `_bridgeErrorContext`) would leave the other
  two payload helpers still inline in the fixup-10 and consolidate-
  arm witness families, forcing a follow-up mechanical arc.
- The three needles have parallel discipline (all three are
  JS_P3_WAITABLES-gated helper declarations with matching sync/async
  presence patterns), so they land as one coherent batch of EQUAL
  cross-catalog rows (see §5).

Regarding the batch-26 frozen-string witnesses (F/G in §3): per the
parent task explicit constraint, they are CARVED OUT of Cluster K's
enrollment perimeter. Their body literals are byte-identity anchors,
not "presence needles" in the batch-27/28 sense. Landing Cluster K
does NOT require touching them; they will continue to inline the
raw payload-helper text as part of the whole-arm-output frozen
string. This is analogous to how batch 45 left snapshot-contains
snippets (witness D at :7852/:8002 in the Cluster I scout §3)
unenrolled — different discipline, different enforcement.

**Naming pattern**: bare identifier form per batch-33 Cluster G /
batch-45 Cluster H / batch-48 Cluster I precedents. Proposed
constants (all destined for `catalog_common` per §5):

- `BRIDGE_ERROR_CONTEXT = "_bridgeErrorContext"`
- `COPY_LIST_OF_ERROR_CONTEXT = "_copyListOfErrorContext"`
- `LIFT_LIST_OF_ERROR_CONTEXT = "_liftListOfErrorContext"`

Names deliberately avoid the `_ERR_CTX_` prefix used by the
sync-only refcount-table sentinels (`ERR_CTX_REFCOUNT_TABLE_DECL` /
`ERR_CTX_REFCOUNT_TABLE_GET`) to keep the two families visually
distinguishable — those are pre-migration artefact absence needles;
these are live payload-helper presence needles.

## §5 Cross-catalog implications

### EQUAL / SYNC⊂ASYNC / ASYNC-only per candidate

All three §2 candidates have SYMMETRIC absence/presence coverage
after the §3 witness enrollment fold-in (assuming §6 Group C adds
the payload-helper needles to the fixture-03-shape absence witness):

| needle                        | sync-absent asserted? | async-present asserted? | relation |
|-------------------------------|-----------------------|-------------------------|----------|
| `BRIDGE_ERROR_CONTEXT`        | yes (Group C add)     | yes (witness A enrolled today + B/C enrollment adds) | **EQUAL** |
| `COPY_LIST_OF_ERROR_CONTEXT`  | yes (Group C add)     | yes (needs new witness — see Q2) | **EQUAL** (post-Q2) |
| `LIFT_LIST_OF_ERROR_CONTEXT`  | yes (Group C add)     | yes (witness E enrollment adds; D optional) | **EQUAL** |

All three candidates land in `catalog_common` per the batch-30
hoist-at-birth rule; both `sync_invariant_catalog` and
`async_present_catalog` `pub use` from there. Each yields one
STRUCTURAL EQUAL row by re-export identity (mechanically identical
to the six Cluster H rows, the one Cluster H′ WK_WAITABLE_SET_DECL
row, and the five Cluster I rows).

### Batch-45 sub-lesson pre-scan (intra-cluster)

Apply the `A.contains(B)` / `B.contains(A)` intra-cluster substring
check per `[[catalog-hoist-at-birth]]` sub-lesson (batch 45
undercounted; batches 46 / 48 applied cleanly).

**Intra-cluster (3 new × 3 new = 3 unordered pairs)**:

Explicit `A.contains(B)` per Python-string semantics:

- `_bridgeErrorContext` vs `_copyListOfErrorContext`:
  - `_bridgeErrorContext.contains("_copyListOfErrorContext")` = FALSE (shorter).
  - `_copyListOfErrorContext.contains("_bridgeErrorContext")` = FALSE (different prefix / no shared substring beyond `Error` and `Context`).
- `_bridgeErrorContext` vs `_liftListOfErrorContext`: analogous — FALSE / FALSE.
- `_copyListOfErrorContext` vs `_liftListOfErrorContext`:
  - `_copyListOfErrorContext.contains("_liftListOfErrorContext")` = FALSE.
  - `_liftListOfErrorContext.contains("_copyListOfErrorContext")` = FALSE.
  - The two share the 17-char suffix `ListOfErrorContext` but their prefixes (`_copy` vs `_lift`) are distinct 5-char strings; neither is a substring of the other.

**Intra-cluster substring pairs: 0 rows.**

The task-brief sub-hint ("`_copyErrorContext` vs `_copyListOfErrorContext`
— SUBSTRING! [...] wait, actually no: `_copyListOfErrorContext` contains
`ErrorContext` but not `_copyErrorContext` as a whole. Verify precisely.")
is CONFIRMED. There is no `_copyErrorContext` needle at baseline
(§2a rejection). Even hypothetically, `_copyListOfErrorContext`
does NOT contain `_copyErrorContext` as a substring: the sequence
would need `_copy` directly followed by `ErrorContext`, but the
actual name interposes `ListOf` between them (`_copy`|`ListOf`|`ErrorContext`).
So the hypothetical pair also yields 0 rows.

### Batch-45 sub-lesson pre-scan (cross-cluster)

New-needle × EXISTING-catalog scan: scanned each of the 3 new
needles against every constant in the current 36-entry sync
catalog and 42-entry async catalog (baseline `aec49a6`).

**Substring hits (any existing needle contains a new needle, OR
any new needle contains an existing needle):**

- Cluster E (sync-side): `ERR_CTX_REFCOUNT_TABLE_DECL = "_errCtxRefcountTable = _makeHandleTable"` — no substring overlap (different prefix; `_errCtx` vs `_bridge`/`_copy`/`_lift`).
- Cluster F′ (sync-side): `ERROR_CONTEXT_FROM_VALUE = "errorContextFromValue"` — no `_` prefix; distinct token shape. No substring overlap.
- Cluster G: `ERROR_CONTEXT_FROM_VALUE_SIG = "errorContextFromValue(err)"` — no substring overlap (same reason).
- Cluster D (sync-side): `INTRINSIC_ERROR_CONTEXT_NEW_FROM_MEMORY = "errorContextNewFromMemory"` — no substring overlap.
- Cluster E remaining: `ERROR_CONTEXT_NEW_MSG = "errorContextNew(msg)"`, `ERROR_CONTEXT_DEBUG_MESSAGE = "errorContextDebugMessage(handle)"`, `ERROR_CONTEXT_DROP = "errorContextDrop(handle)"`, `ERROR_CONTEXT_INC_REF = "errorContextIncRef(handle)"` — all camelCase without `_` prefix; no substring overlap with any Cluster K candidate.
- Async Cluster F prefix: `SCHEDULER_ERROR_CONTEXT_FROM_VALUE_PREFIX` — long compound; no substring overlap.
- Cluster A: `BRIDGE_ENDPOINT = "_bridgeEndpoint"` — the 7-char prefix `_bridge` is shared with `_bridgeErrorContext` but neither is a substring of the other (`_bridgeEndpoint` ⊄ `_bridgeErrorContext` — different 12-char tails; `_bridgeErrorContext` ⊄ `_bridgeEndpoint` — different length and tail).
- Cluster I: `MAKE_READABLE_FUTURE` / `MAKE_WRITABLE_FUTURE` / `MAKE_READABLE_STREAM` / `MAKE_WRITABLE_STREAM` / `WAITABLES_BANNER_TEXT` — all start with `_make` or "Phase"; no substring overlap.

**Cross-cluster substring pairs: 0 rows.** No existing catalog
needle contains any Cluster K candidate, and no Cluster K candidate
contains any existing catalog needle.

### Cross-catalog table delta

**Net cross-cat delta: +3.** `EXPECTED_CROSS_CATALOG_PAIRS` 48 → 51
(all EQUAL by re-export identity, mechanically identical to the
Cluster H / H′ / I rows). No new SYNC_IN_ASYNC compound rows
required (the payload helpers do not embed as substrings of any
existing async-only compound signature).

## §6 Migration touch points

All edits under `#[cfg(test)]` in `src/emit/mod.rs` (Layer-1 only
per `[[snapshot-delta-projection-flaw]]` const-boundary discipline).
Zero runtime-const mutation.

**Group A — `catalog_common` additions (three `pub const`)**:
- `BRIDGE_ERROR_CONTEXT`, `COPY_LIST_OF_ERROR_CONTEXT`,
  `LIFT_LIST_OF_ERROR_CONTEXT`.
- Insertion site: after the Cluster I block (currently ending at
  `src/emit/mod.rs:1188` — the `WAITABLES_BANNER_TEXT` line).

**Group B — witness body refactors**:
- Witness A (`p3_c6h_composed_async_fixture_49_snapshot_emits_error_context_bridge_site`,
  ALREADY enrolled): swap two inline `_bridgeErrorContext` sites at
  L8372 and L8374 for `catalog_common::BRIDGE_ERROR_CONTEXT`
  (concatenated with the closure/signature surroundings via
  `format!` or `&str` concat in the assertion string).
- Witness B (`p3_c6h_element_descriptor_pair_for_prim_error_context_emits_bridge`,
  candidate for enrollment): swap the inline
  `_bridgeErrorContext(srcMem, srcOff, dstMem, dstOff)` at L8321
  for a catalog-mediated form.
- Witness C (`p3_c6h_bridge_error_context_prelude_bumps_refcount`,
  candidate for enrollment): swap the inline
  `function _bridgeErrorContext(srcMem, srcOff, dstMem, dstOff)` at
  L8401 similarly (or use `catalog_common::BRIDGE_ERROR_CONTEXT`
  and lint only the bare identifier presence).
- Witness D (`p3_c8_runtime_fixup_10_marshal_has_lift_loec_helper`):
  swap `function _liftListOfErrorContext(m, ptr) {` for
  `LIFT_LIST_OF_ERROR_CONTEXT`-mediated shape.
- Witness E (`p3_c8_runtime_fixup_10_elem_desc_loec_deserialize_replaces_stub`):
  swap `deserialize: (m, ptr) => _liftListOfErrorContext(m, ptr)`
  for `LIFT_LIST_OF_ERROR_CONTEXT`-mediated shape.
- Witnesses F/G (batch-26 frozen-string): **DO NOT MODIFY** —
  carved out per §4 disposition.

**Group C — sync-side absence witness extension**:
- `p3_waitables_prelude_absent_for_fixture_03_shape` (batch-48
  Cluster I sync-side witness, enrolled at
  `SYNC_INVARIANT_WITNESS_NAMES:1378`): extend the absence needle
  list to include the three Cluster K constants. This adds three
  absence-assertions on the sync-only fixture-03 shape, matching
  the Cluster I discipline (which today asserts the five accessor
  stubs + banner text). Alternative (§10 Q3): author a new
  dedicated witness `p3_error_context_payload_helpers_absent_for_fixture_03_shape`;
  recommended default is EXTEND rather than SPLIT.
- No async-side additions strictly required: witness A is already
  enrolled, and adding witness B or E to `ASYNC_PRESENT_WITNESS_NAMES`
  is optional (see §10 Q4).

**Group D — witness enrollment array extensions**:
- `SYNC_INVARIANT_WITNESS_NAMES`: no additions if Group C EXTENDs
  the Cluster I sync-side witness in place. If §10 Q3 chooses the
  SPLIT variant, append one new witness name.
- `ASYNC_PRESENT_WITNESS_NAMES`: append witness B
  (`p3_c6h_element_descriptor_pair_for_prim_error_context_emits_bridge`)
  as the canonical positive-presence assertion; optionally also
  witnesses C, D, E per §10 Q4. Recommended minimum: enroll B (one
  new async-witness).

**Group E — `CROSS_CATALOG_PAIRS` + reverse-map extensions**:
- Add 3 EQUAL rows to `CROSS_CATALOG_PAIRS` (§5 table).
- Extend `sync_named` slice (+3) and `async_named` slice (+3).

**Group F — `EXPECTED_*_LEN` constant bumps**:
- `EXPECTED_CATALOG_LEN` 36 → 39 (+3).
- `EXPECTED_ASYNC_PRESENT_CATALOG_LEN` 42 → 45 (+3).
- `EXPECTED_CROSS_CATALOG_PAIRS` 48 → 51 (+3).

## §7 Snapshot-delta projection

Per `[[snapshot-delta-projection-flaw]]` sub-lessons:

1. Const-boundary: all edits under `#[cfg(test)]` in
   `src/emit/mod.rs`. Zero `JS_RUNTIME`, `JS_P3_WAITABLES`, or
   `JS_P3_SCHEDULER` const-body mutation. Byte-identity of every
   snapshot fixture is preserved by construction (no runtime const
   changes; no emit-side sourcing changes; the arm-factory output
   is unchanged because Cluster K catalogs POST-EMIT identifier
   spellings, not pre-emit factory inputs).
2. Fixture reach per-const: N/A (no runtime const touched).
3. Per-file line delta: N/A (no snapshot files touched).
4. Migration-archaeology banner risk: N/A (no code deletion from a
   runtime const).
5. WAT-regen cascade risk: N/A (no WAT fixture touched).

**Expected snapshot delta: 0 files / 0 lines.** Identical Layer-1
profile to batches 27, 33, 45, 46, 48. Confidence: **HIGH**.

Acceptance: `cargo test --test snapshots` green WITHOUT `BLESS=1`.

Correction discipline per `[[snapshot-delta-projection-flaw]]`:
this scout memo does NOT project any JS_RUNTIME reach because
Cluster K catalogs a JS_P3_WAITABLES-scoped surface AND all edits
are Layer-1-only. Prior projection failures (batches 22 and 34,
per memory) both confused "JS_RUNTIME-embedding fixture count" for
"reach when only Layer-1 witnesses change"; this scout applies the
lesson.

## §8 Acceptance criteria

Standard batch-30-family acceptance:
1. `cargo build` clean.
2. `cargo test` green. **Test count prediction: 435 → 435**
   (unchanged; the arc adds three `pub const` + zero-to-one witness
   enrollment (B minimum; C/D/E optional) + witness-body swaps +
   cross-cat table rows — no new `#[test]` fns unless §10 Q3 chooses
   the SPLIT sync-witness variant, in which case +1 test).
3. `cargo test --test snapshots` green WITHOUT `BLESS=1` (0 files
   changed, per §7).
4. `catalog_common` grows 18 → 21 (+3).
5. `EXPECTED_CATALOG_LEN` 36 → 39, `EXPECTED_ASYNC_PRESENT_CATALOG_LEN`
   42 → 45, `EXPECTED_CROSS_CATALOG_PAIRS` 48 → 51.
6. All 4 meta-witnesses (batches 27, 28, 29, 30-hoist tautology)
   pass with additive-only changes. Rule 4 now enforces that all
   `_bridgeErrorContext` / `_copyListOfErrorContext` /
   `_liftListOfErrorContext` references in the enrolled witnesses
   flow through catalog constants. Batch-26 frozen-string witnesses
   (F/G) remain unenrolled and continue to carry the raw literal
   text as intentional byte-identity anchors.
7. Branch `refactor/cluster-k-error-context-payload` not pushed,
   not merged to main.

## §9 Trigger assessment

Cluster K is **ELECTIVE** — no fixture or witness added between
batches 48 and 51 forces its landing. Grep-verified at baseline
`aec49a6`:

- Batches 40-49 landing survey (checked
  `docs/design-async-phase-c-cluster-i-waitables-scaffolding.md`
  history, `docs/design-async-phase-c-cluster-h-prime-extras.md`,
  and the four fixup-related design memos batch 20 / 26 /
  fixup-10 / etc.). Every batch that touched the error-context
  payload surface (batch 20 dual-table-migration, batch 26
  consolidate-deserialize-arm, batch 10-family fixup-10 for LOEC)
  landed WITHOUT enrolling any of its inline literals in the sync
  or async witness name arrays, so the current inline literals in
  witnesses B/C/D/E are all rule-4-legal by non-enrollment. The
  ONE enrolled witness (A, at ASYNC_PRESENT_WITNESS_NAMES:1659) is
  a batch-6h witness predating the catalog-mediated discipline; it
  has stayed rule-4-legal because `_bridgeErrorContext` is not a
  catalog needle.
- Cluster I landing (batch 48) explicitly deferred Cluster K per
  its scout §2a (verbatim in §1 above). No batch since has revisited
  the deferral.
- Batch-20 dual-table-migration enrolled ONE witness
  (`p3_dual_table_migration_sync_only_invariant_holds` at
  SYNC_INVARIANT_WITNESS_NAMES:1371) — that witness sources its
  needles from `sync_invariant_catalog::ERROR_CONTEXT_*` (already
  catalogued Cluster E family). It does NOT inline any Cluster K
  candidate, so it is fully rule-4-clean today.

Precedent (Clusters G / H / H′ / I) all landed elective from
documented scout memos. Cluster K is the natural closure of the
batch-48 Cluster I §2a defer (mirror of how batch 46 Cluster H′
closed the batch-45 Cluster H §2a defer).

## §10 Open questions

**Q1: Batch-26 frozen-string witnesses (F/G) — refactor or leave alone?**
The batch-26 witnesses inline all four Cluster K + batch-20 needles
as part of a character-for-character byte-identity assertion on the
whole `element_descriptor_pair_for_prim(&WitPrimType::ErrorContext)`
and `...ListOfErrorContext` outputs. Rewriting them to use catalog
constants would either (a) break byte-identity (constants concatenated
back into the expected string cannot preserve the exact template
whitespace character-for-character without re-implementing the
`format!` template — and even if that succeeded, the assertion's
identity as a "frozen-baseline snapshot" is lost) or (b) split each
witness into a "byte-identity" half and a "catalog-mediated" half,
doubling the witness count.
**Recommended: LEAVE ALONE (carved out).** Rationale: batch-26
frozen-string is a distinct discipline (byte-identity of the
factory's output), not a canonical-drift discipline (catalog-
mediated presence assertion). The parent task explicit constraint
("DO NOT touch batch-26 frozen-string witnesses") aligns; this
scout preserves the discipline separation.

**Q2: Should `_copyListOfErrorContext` gain a dedicated positive-
presence witness in the async catalog?**
Today no witness asserts `_copyListOfErrorContext` presence in an
async snapshot (only the negative "sync-only absence" assertion
would exist post-Group C). This is asymmetric versus
`_bridgeErrorContext` (witness A snapshot-asserts) and
`_liftListOfErrorContext` (witness E arm-factory-asserts).
**Recommended: defer.** The Cluster I precedent (batch 48 §5) shows
five EQUAL rows landed as `catalog_common` re-exports even where
individual positive-presence witnesses were thin; the meta-witness
enforcement scans catalog membership, not per-needle witness count.
Author a positive `p3_copy_list_of_error_context_present_for_fixture_51_shape`
witness only if a follow-up arc surfaces evidence of drift risk.

**Q3: Sync-side absence witness — EXTEND Cluster I's or SPLIT?**
EXTEND: append the three payload-helper needles to
`p3_waitables_prelude_absent_for_fixture_03_shape` (already enrolled
per Cluster I). SPLIT: author a dedicated
`p3_error_context_payload_helpers_absent_for_fixture_03_shape`
witness and enroll it separately.
**Recommended: EXTEND.** Rationale: both witnesses would assert the
same negative-presence over the same fixture-03 shape; a dedicated
witness offers no independent regression signal (both would fail
together on a mis-emit). Extending keeps the meta-witness enrollment
count minimal. Alternative accepted: SPLIT is legitimate if a future
arc argues that the two clusters (accessor stubs vs payload helpers)
warrant independent regression audit trails.

**Q4: Enroll witnesses C / D / E in `ASYNC_PRESENT_WITNESS_NAMES`?**
Witness B (arm-factory output) is the natural async-side canonical
positive-presence anchor; witnesses C (snapshot body) and D
(runtime-const shape) and E (LOEC arm-factory output) each cover a
distinct angle.
**Recommended: enroll B (minimum) + E (LOEC parity).** C and D
provide additional angles but at the cost of one extra name each
in the enrollment array. B covers `_bridgeErrorContext` from the
factory side; E covers `_liftListOfErrorContext` from the factory
side; A (already enrolled) covers `_bridgeErrorContext` from the
snapshot side. `_copyListOfErrorContext` has no positive-presence
witness even after B/E enrollment (see Q2) — accept the asymmetry
per catalog-membership-is-sufficient reasoning.

**Q5: Cluster K name conflict with any existing cluster?**
Grep verified: no `Cluster K` string exists in `docs/` at baseline.
The Cluster I scout §2a coined "Cluster K" as the placeholder for
this scope. No collision.
**Recommended: confirm the name at implement-arc time; no scout
action.**

**Q6: `_liftErrorContext` / `_lowerErrorContext` — catalog them
after all?**
Per §2a rejection, both live in JS_RUNTIME and are always emitted
(52/52 fixtures). Cataloguing them would:
- Yield no cross-catalog EQUAL row (they cannot be sync-forbidden).
- Force rule-4 refactors on witnesses D (still unenrolled), F, G
  (batch-26 carved-out), and `p3_dual_table_migration_lift_no_synthetic_message`
  (unenrolled) — the last two would break byte-identity discipline.
- Confer no regression-detection benefit (an always-present needle
  has no drift lane).
**Recommended: reject.** These are pre-async runtime infrastructure,
not a sync/async discipline. If a future arc introduces "always-
present-runtime-catalog", they belong THERE, not in the async-
discipline catalogs.

## §11 Cross-links

- Batch 47 §2a origin
  (`docs/design-async-phase-c-cluster-i-waitables-scaffolding.md`
  L76-80): identified `_bridgeErrorContext`, `_copyListOfErrorContext`,
  `_liftListOfErrorContext` as the Cluster K promotion target.
- Batch 20 `docs/design-async-phase-c-dual-table-migration.md`:
  landed the `_errCtxTable` consolidation. Introduced the sync-side
  `ERROR_CONTEXT_*` catalog family (Cluster E) that Cluster K
  parallels for the payload helpers. Its post-implement enrollment
  discipline (batch 27 Cluster E hoist) is the direct precedent.
- Batch 26 `docs/design-async-phase-c8-consolidate-deserialize-arm.md`:
  landed the byte-identity frozen-string witnesses (F/G in §3) that
  Cluster K explicitly carves out.
- Batch 31 Cluster F `SCHEDULER_ERROR_CONTEXT_FROM_VALUE_PREFIX`
  (`src/emit/mod.rs:1482`) — async-side call-site prefix for the
  scheduler-owned canon-ABI method. Distinct from Cluster K
  (which targets the module-scope payload helpers, not the
  Scheduler class-body method wrappers).
- Batch 32 Cluster F′ `ERROR_CONTEXT_FROM_VALUE`
  (`src/emit/mod.rs:1244`) — sync-side bare-name absence needle
  for the same Scheduler method. Distinct from Cluster K.
- Batch 33 Cluster G `ERROR_CONTEXT_FROM_VALUE_SIG`
  (`src/emit/mod.rs:1103`) — catalog_common SIG-form for the same
  Scheduler method (EQUAL both catalogs via re-export). Distinct
  from Cluster K.
- Batch 43 residual 2 landing (`p3_c5b_import_wrapper_uses_scheduler_error_context_bridge`
  enrolled at ASYNC_PRESENT_WITNESS_NAMES:1669) — Cluster F closure.
- Batch 45 Cluster H `docs/design-async-phase-c-cluster-h-scaffolding.md`
  — established the intra-cluster substring pre-scan sub-lesson
  applied in §5.
- Batch 48 Cluster I `docs/design-async-phase-c-cluster-i-waitables-scaffolding.md`
  — direct sibling scout; §2a defer identifies Cluster K.
- Memory: `[[catalog-hoist-at-birth]]` (EQUAL landing + batch-45
  intra-cluster substring pre-scan applied in §5);
  `[[consolidate-arc-witness-blast-radius]]` (NOT triggered — no
  `predecessor_arcs_hold` chain extension; Cluster K adds only
  catalog constants + cross-cat rows);
  `[[snapshot-delta-projection-flaw]]` (§7 — 0/0 HIGH via
  const-boundary discipline; no runtime const mutation);
  `[[batch-9-scope-drift-latent-defect-cascade]]` (NOT triggered
  — no Touch-point B fallback path activated; Cluster K adds no
  code paths).
