# Residual 2 fixture-scoping — `errorContextFromValue` async call-site lift (batch 42)

Baseline: `main` at `ce01a92` (verified via `git log -1 --oneline` on
branch entry). Task prompt cited `89e9834` (batch 41 close-out merge);
two intervening commits (`c5953a5`, `ce01a92`) touch `runtime-guest/`
example scaffolding and are orthogonal to Phase-C emit-side / catalog
trilogy. No scope impact.

## §1 Goal

Scope residual 2 from batch 32 §8 (`errorContextFromValue` async-side
CALL-SITE lift) by grepping the emit-side surface to determine whether
a witness-and-catalog landing is fixture-authorable, void, or a third
case requiring extra scaffolding.

Cross-refs: batch 32 §8 residual 2 origin
(`design-async-phase-c-sync-catalog-cluster-f-prime.md:377-381`); batch
33 §8 restatement (`design-async-phase-c-catalog-cluster-g-signatures.
md:322-330`); batch 34 §9 out-of-scope + micro-arc registration
(`design-async-phase-c-catalog-residuals-sweep.md:22-27,238-247`);
batch 35 §8 item 1 reclassification (`design-async-phase-c-status-
review-batch-35.md:283-289`); batch 36 §12 formal reclassification
(same file `:501-506`); batch 41 close-out §8.1 (`session-close-out-
batches-20-40.md:357-367`). Memo-only arc. No source, fixture, snapshot,
or witness edits.

## §2 Current `errorContextFromValue` surface

**§2a `src/marshal.rs:2312`** — Scheduler class-body bridge method
(one match, exclusive):

```
2312:    errorContextFromValue(err) {
2313:        const msg = String((err && err.message) ?? err ?? "");
2314:        return this.errorContextNew(msg);
2315:    }
```

Load-bearing finding: `errorContextFromValue` IS a first-class
Scheduler bridge (not an internal helper), symmetric with
`futureNewFromPromise` / `streamNewFromAsyncIterable`, converting an
arbitrary JS value (Error, string, or `.message`-bearing object) into
a fresh P3 error-context handle via `errorContextNew`. Genuine
host-import surface.

**§2b `src/emit/js.rs:1938`** — the missing dispatch call site (one
match, exclusive), inside `lower_flat_scalar_return`:

```rust
Type::ErrorContext => {
    if ctx.async_surface_seen {
        format!("_scheduler.errorContextFromValue({expr})")
    } else {
        format!("_lowerErrorContext({expr})")
    }
}
```

Byte-for-byte symmetric with the `TypeDefKind::Future` /
`TypeDefKind::Stream` arms directly below at `js.rs:1943-1967` (which
emit `_scheduler.futureNewFromPromise` / `_scheduler.streamNewFromAsync
Iterable` respectively). Same gate (`async_surface_seen`), same
wrapper (`emit_import_body_mem`), same dispatch
(`lower_flat_scalar_return`).

Call chain: `emit_import_body` (`js.rs:2284`) → `emit_import_body_mem`
(`js.rs:2314-2381`), used for every JS-host-implemented `import` at
the world level (`js.rs:888`) and interface level (`js.rs:907`);
`flat_slots(Type::ErrorContext) == 1` so the `indirect_result` branch
is FALSE and the `lower_flat_scalar_return` arm at `js.rs:2376` runs.

**§2c `src/emit/mod.rs`** — sync-side needle and catalog participation.

- `sync_invariant_catalog::ERROR_CONTEXT_FROM_VALUE` (`mod.rs:1145`) —
  bare `"errorContextFromValue"`, batch 32 Cluster F′.
- `sync_invariant_catalog::ERROR_CONTEXT_FROM_VALUE_SIG` /
  `async_present_catalog::ERROR_CONTEXT_FROM_VALUE_SIG` via
  `catalog_common` (`mod.rs:1103,1156,1322`) — batch 33 Cluster G
  class-body signature `"errorContextFromValue(err)"`.
- Sync witness `p3_c5b_scheduler_bridge_methods_absent_for_fixture_03_
  shape` (`mod.rs:2197`) — asserts absence of the three bare-name
  needles under sync-only WIT.
- Async witness `p3_c5b_scheduler_bridge_methods_defined_in_prelude_
  for_fixture_40` (`mod.rs:2229`) — asserts presence of the three SIG
  forms in class-body prelude.

**Gap.** `async_present_catalog` has no `SCHEDULER_ERROR_CONTEXT_FROM_
VALUE_PREFIX` — Cluster F is two-thirds populated (future + stream, no
error-context). The dispatch-call-site prefix has no catalog needle,
no enrolled witness, and no `CROSS_CATALOG_PAIRS` row.

**§2d Empirical confirmation** — `rg '_scheduler\.errorContextFromValue'
tests/expected/` returns zero matches (only class-body definition site
appears in every async snapshot). Confirms residual 2's premise: the
emit path is live in the emitter but unexercised.

**§2e WIT canonical-ABI legitimacy** — `import make-error: async
func() -> error-context` is well-formed WIT; matches the arm at
`js.rs:1931-1942`. Currently-authored `error-context` fixtures (44,
49, 4A, 50, 51, 52) all use error-context via EXPORT or wasm↔wasm
BRIDGE, never IMPORT from JS host. That is the missing shape.

## §3 Fixture-authoring requirement

Minimal WIT that triggers the emit:

```wit
package local:demo;
world w {
    import make-error: async func() -> error-context;
}
```

Chain: (1) `async func` triggers `async_surface_seen == true` via
classifier `mod.rs:448-453`; (2) `flat_slots(Type::ErrorContext) == 1`
routes through `lower_flat_scalar_return`; (3) the `Type::ErrorContext
+ async_surface_seen` arm emits `_scheduler.errorContextFromValue({expr})`.

Expected emit (structurally identical to fixture 40's
`_wasmImports["$root"]["produce"]` at `tests/expected/40-future-
scalar/w.mjs:2212-2217`, with the bridge-method swap):

```js
_wasmImports["$root"]["make-error"] = (...args) => _packSubtaskResult(
    SUBTASK_STARTING,
    _scheduler.beginHostImportSubtask(async () => {
        return _scheduler.errorContextFromValue(((imports["make-error"]) ?? (() => { throw new Error("missing import: make-error"); }))());
    }, args[args.length - 1])
);
```

**Fixture topology decision — synthetic-WIT witness (batch 31
precedent) is sufficient; NO WAT fixture required.** The batch-31
Cluster-F witnesses `p3_c5b_import_wrapper_uses_scheduler_future_
bridge_for_fixture_40` (`mod.rs:2137-2166`) and
`p3_c5b_import_wrapper_uses_scheduler_stream_bridge` (`mod.rs:2168-
2194`) both invoke `emit_js(r#"…WIT…"#, "w")` on a synthetic in-source
WIT string, then assert `js.contains(NEEDLE)`. No `.wat`, no
`.mjs` snapshot, no round-trip driver — the witness IS the fixture.
This arc's implement counterpart can follow the same skeleton
verbatim. The task prompt's "needs a fixture" framing overspecified
the delivery shape; see §8 Question 1 for the resulting third
interpretation.

## §4 Comparison with existing error-context fixtures

| Fixture           | Direction        | error-context position                 | Emit path                      | Surfaces missing call site? |
|-------------------|------------------|----------------------------------------|--------------------------------|-----------------------------|
| 44 (WIT-only)     | Export           | `result<u32, error-context>` err       | `_liftErrorContext` in walker  | NO — export lift            |
| 49 composed-async | Wasm→wasm        | `future<error-context>` element        | `_bridgeErrorContext` C6h pump | NO — inter-wasm bridge      |
| 4A runtime        | Export           | direct return                          | `_liftErrorContext(values[0])` | NO — export lift            |
| 50 stream-ec      | Wasm→wasm        | `stream<error-context>` element        | `_bridgeErrorContext` codec    | NO — inter-wasm             |
| 51 list-ec        | Wasm→wasm        | `list<error-context>` element          | `_bridgeErrorContext` codec    | NO — inter-wasm             |
| 52 stream-list-ec | Wasm→wasm        | nested                                 | `_bridgeErrorContext` codec    | NO — inter-wasm             |
| **[missing]**     | **Import**       | **direct return from JS host**         | **`_scheduler.errorContextFromValue(...)`** | **YES — the gap** |

Emit-side difference — three existing shapes (export-LIFT, wasm↔wasm
BRIDGE) cover LIFT and BRIDGE arms of the error-context state machine.
Missing shape is the LOWER-FROM-HOST arm: JS host returns an
arbitrary JS value; emitter wraps with `_scheduler.errorContextFromValue`
which calls `String((err.message ?? err))` → `errorContextNew(msg)` to
mint a fresh handle. Residual 2 is the catalog needle for that arm's
dispatch call site.

## §5 Cluster expansion plan

**New needle**: `SCHEDULER_ERROR_CONTEXT_FROM_VALUE_PREFIX = "_scheduler.errorContextFromValue("`

**Cluster placement**: `async_present_catalog` Cluster F (batch 31 —
scheduler-bridge call-site prefixes). Fills the third-and-last
bridge-method Cluster F triple; closes the sync-Cluster-F′ /
async-Cluster-F asymmetry documented at batch 32 §4 deferred
follow-ups.

**Naming**: `SCHEDULER_ERROR_CONTEXT_FROM_VALUE_PREFIX` — mirrors
`SCHEDULER_FUTURE_NEW_FROM_PROMISE_PREFIX` /
`SCHEDULER_STREAM_NEW_FROM_ASYNC_ITERABLE_PREFIX` verbatim.

**No `catalog_common` hoist.** Per `[[catalog-hoist-at-birth]]`,
hoist-at-birth applies only when the audit surfaces EQUAL
cross-catalog values. Here sync partner is bare
`"errorContextFromValue"` and async partner is compound
`"_scheduler.errorContextFromValue("` — SYNC_IN_ASYNC (substring, not
equal). Land as parallel `pub const` in `async_present_catalog` only.

**Cross-catalog row added** (the missing symmetric SYNC_IN_ASYNC row
the task prompt named):

| identifier              | sync const                 | async const                                    | relation      |
|-------------------------|----------------------------|------------------------------------------------|---------------|
| `errorContextFromValue` | `ERROR_CONTEXT_FROM_VALUE` | `SCHEDULER_ERROR_CONTEXT_FROM_VALUE_PREFIX`    | SYNC_IN_ASYNC |

Mirrors the two batch-32 §5a rows for `futureNewFromPromise` and
`streamNewFromAsyncIterable`.

**Batch-29 full-scan enumeration** (before landing): new needle
`"_scheduler.errorContextFromValue("` (a) contains `ERROR_CONTEXT_
FROM_VALUE = "errorContextFromValue"` → SYNC_IN_ASYNC (documented
row); (b) does NOT contain `ERROR_CONTEXT_FROM_VALUE_SIG =
"errorContextFromValue(err)"` — prefix truncates at `(`; (c) shares
only `errorContext` prefix with Cluster-D `INTRINSIC_ERROR_CONTEXT_
NEW_FROM_MEMORY` and Cluster-E parenthesized helpers — no substring
in either direction. Reverse: no SYNC needle contains the new async
needle.

**Deltas**: `EXPECTED_ASYNC_PRESENT_CATALOG_LEN` 26 → 27;
`EXPECTED_CROSS_CATALOG_PAIRS` 32 → 33. `sync_invariant_catalog` and
`catalog_common` unchanged.

**Meta-witness disposition** (all additive per batch 28/29/33
precedent): batch 27 untouched; batch 28 rule-2 enumeration extended
by 1 const + 1 new witness enrolled in `ASYNC_PRESENT_WITNESS_NAMES`;
batch 29 rule-1 count bumped, rule-2 documented rows extended by 1
SYNC_IN_ASYNC row (satisfies `av.contains(sv) && sv != av` by
construction), rule-3 `async_named` reverse-map slice extended by 1
row. No rule body loosened.

## §6 Effort estimate

Two delivery paths per §3 topology decision.

**Path A — synthetic-WIT witness (batch-31 precedent) — RECOMMENDED**

| Artifact                                                                          | Lines           |
|-----------------------------------------------------------------------------------|-----------------|
| `pub const SCHEDULER_ERROR_CONTEXT_FROM_VALUE_PREFIX` + `ALL` slice entry         | ~4              |
| New witness `p3_c5b_import_wrapper_uses_scheduler_error_context_bridge`           | ~25-30          |
| `ASYNC_PRESENT_WITNESS_NAMES` enrollment                                          | ~1              |
| `EXPECTED_ASYNC_PRESENT_CATALOG_LEN` + `EXPECTED_CROSS_CATALOG_PAIRS` bumps       | ~2              |
| Batch-28 meta-witness rule-2 enumeration extension                                | ~1              |
| Batch-29 meta-witness rule-2 `CROSS_CATALOG_PAIRS` + rule-3 reverse-map extension | ~8-10           |
| **Total (`src/emit/mod.rs` only, all under `#[cfg(test)]`)**                     | **~40-50 lines**|
| WAT / snapshot / roundtrip driver                                                 | **0**           |
| **Snapshot delta** (per `[[snapshot-delta-projection-flaw]]` const-boundary rule) | **0 files / 0 lines** — no runtime code touched; new witness inspects an ephemeral in-memory `emit_js` result |

Scout+implement estimate: 1 scout + 1 implement = 2 batches, matching
the batches 31/32/33 rhythm.

**Path B — full WAT round-trip fixture (task-prompt's assumed shape)**

Everything in Path A plus: (1) `4B-import-error-context-runtime.wat`
~100-140 lines (imported-memory topology per C8-wat-fixup §Q2);
(2) rebuilt `.wasm` ~4-8 lines base64; (3) new expected snapshot
`tests/expected/4B-*/w.mjs` ~2500-2700 lines (async-surface
`JS_P3_SCHEDULER` + `JS_P3_WAITABLES` + `JS_RUNTIME` embed per
fixture-40 ceiling); (4) snapshot entry + roundtrip driver + non-
`#[ignore]` `tests/roundtrip.rs` entry ~100-155 lines. **Total
~2750-3050 lines; +1 snapshot file / +2500-2700 snapshot lines.**
Scout+implement ~3-5 batches with cascade-shakeout risk per
`[[batch-9-scope-drift-latent-defect-cascade]]` + `[[snapshot-delta-
projection-flaw]]` sub-lesson 5 (+5 lines regen'd wasm contingency).

Snapshot delta projection audit (per `[[snapshot-delta-projection-
flaw]]`): Path A projection HIGH-confidence floor-accurate (0/0 —
zero fixture reach by const-boundary); Path B projection MEDIUM
confidence with +5-25 lines contingency (regen'd wasm blob + potential
fallback-path activation on newly-exercised import-arm at C5b —
fixture 40's `future<u32>` import was the last analog surface but
error-context has narrower branching, LOW residual risk).

## §7 Acceptance criteria (for the future implement arc, if user greenlights)

**Path A (RECOMMENDED)**:

1. New `pub const SCHEDULER_ERROR_CONTEXT_FROM_VALUE_PREFIX = "_scheduler.errorContextFromValue("`
   in `mod async_present_catalog` Cluster F block adjacent to the two
   batch-31 siblings; listed in `ALL`.
2. New witness `p3_c5b_import_wrapper_uses_scheduler_error_context_bridge`
   invoking `emit_js(r#"…world w { import make-error: async func() ->
   error-context; }…"#, "w")` and asserting
   `js.contains(SCHEDULER_ERROR_CONTEXT_FROM_VALUE_PREFIX)`. Secondary
   assert: `!js.contains("return _lowerErrorContext(")` at the
   top-level wrapper (guards the C5b async gate).
3. Witness enrolled in `ASYNC_PRESENT_WITNESS_NAMES`.
4. `EXPECTED_ASYNC_PRESENT_CATALOG_LEN` 26 → 27;
   `EXPECTED_CROSS_CATALOG_PAIRS` 32 → 33.
5. Batch-28 rule-2 enumeration extended (1 const); batch-29 rule-2
   `CROSS_CATALOG_PAIRS` extended (1 new SYNC_IN_ASYNC row); batch-29
   rule-3 `async_named` reverse-map extended (1 row).
6. All 4 meta-witnesses (batch 27 / 28 / 29 + the Cluster G witness
   the meta-witness transitively enforces) pass unchanged.
7. `cargo test --test snapshots` green WITHOUT `BLESS=1`.
8. `cargo build` + `cargo test -q` green; pass count ≥ baseline + 1.
9. Branch NOT pushed, NOT merged to main by the implement arc — user
   gates the merge.

**Path B (only if user wants runtime coverage)**: everything in Path A
plus new WAT fixture, `.wasm` rebuild, blessed snapshot, roundtrip
driver, and non-`#[ignore]` roundtrip entry per batch-22 fixup-11
precedent.

## §8 Blockers / open questions

**Question 1 — third interpretation surfaced by the audit (FLAG FOR
PARENT REVIEW).** The task prompt framed residual 2 as "needs a
fixture" (WAT + snapshot + driver + witness). Audit at §2b/§3 surfaces
a third interpretation the prompt did NOT enumerate:

- **Interpretation A (task-assumed / "needs a fixture")**: full WAT
  round-trip. Path B. ~2750-3050 lines.
- **Interpretation B (batch-31 precedent / synthetic-WIT witness)**:
  in-source WIT string in the witness body; no WAT / snapshot /
  driver. Path A. ~40-50 lines.
- **Interpretation C (VOID-BY-NATURE)**: not applicable per §2b — the
  emit path is live and legitimate.

Interpretation B is the batch-31 precedent verified at `mod.rs:2137-
2194`. Discipline actually requires only enrolled witness sourcing
input via `emit_js(r#"…"#, "w")`. Path A honors discipline; Path B
adds runtime coverage but is not required for the SYNC_IN_ASYNC row
to land. **Recommendation**: default to Path A (~2 batches, ~50 lines,
zero snapshot delta); reserve Path B for a subsequent runtime-coverage
arc IF user wants end-to-end round-trip proof of the JS-error →
P3-handle bridge (which WOULD be genuine coverage improvement — no
roundtrip driver currently exercises the bridge method under real
Node execution — but is orthogonal to closing the catalog-symmetry
residual 2 the prompt named).

**Question 2 — is `errorContextFromValue` a live host-import surface,
or purely-internal?** Answered YES at §2a + §2b. Method is genuinely a
Scheduler bridge with well-defined JS-value → error-context-handle
contract at `marshal.rs:2308-2315`, and emitter has live gated arm at
`js.rs:1931-1942` for any imported error-context-returning function
under `async_surface_seen == true`. Not purely-internal.

**Question 3 — fixture-authorable or VOID-BY-NATURE?**
**FIXTURE-AUTHORABLE.** §2b/§2c/§2d/§2e all corroborate. Gap is
narrow, well-scoped, matches batch-31 witness shape byte-for-byte.

**Question 4 — WIT spec extension required?** NO. `import make-error:
async func() -> error-context;` is well-formed WIT mapping to a
canonical-ABI-legal shape the emitter already handles.

**Question 5 — fallback-path activation risk?** LOW per `[[batch-9-
scope-drift-latent-defect-cascade]]` scout probe. The `Type::ErrorContext`
arm is symmetric with the fixture-40-exercised `TypeDefKind::Future`
arm directly below; the class-body method body is minimal (2 lines,
no branching). Batch-31 landing of future/stream call-site prefixes
was a clean zero-delta arc. Residual risk confined to Path B (WAT
authoring cascade-shakeout).

**Question 6 — classifier impact?** NO. The `async func` boundary
triggers `async_surface_seen` via the classifier's async-fn arm
(`mod.rs:448-452`); no new classifier arm needed.

## §9 Cross-links

**Origin chain**: batch 32 §8 residual 2
(`design-async-phase-c-sync-catalog-cluster-f-prime.md:377-381`); batch
33 §8 restatement (`design-async-phase-c-catalog-cluster-g-signatures.
md:322-330`); batch 34 §9 out-of-scope + micro-arc registration
(`design-async-phase-c-catalog-residuals-sweep.md:22-27,238-247`);
batch 35 §8 item 1 reclassification (`design-async-phase-c-status-
review-batch-35.md:283-289`); batch 36 §12 formal reclassification
(same file `:501-506`); batch 41 close-out §8.1 (`session-close-out-
batches-20-40.md:357-367`).

**Symmetric reference (batch 31 precedent)**: witnesses `p3_c5b_import_
wrapper_uses_scheduler_future_bridge_for_fixture_40` (`mod.rs:2137-
2166`) and `p3_c5b_import_wrapper_uses_scheduler_stream_bridge`
(`mod.rs:2168-2194`); constants `SCHEDULER_FUTURE_NEW_FROM_PROMISE_
PREFIX` / `SCHEDULER_STREAM_NEW_FROM_ASYNC_ITERABLE_PREFIX`
(`mod.rs:1308,1310`); sync-side SYNC_IN_ASYNC partner
`ERROR_CONTEXT_FROM_VALUE` (`mod.rs:1145`).

**Sibling batch 33 Cluster G**: `ERROR_CONTEXT_FROM_VALUE_SIG` via
`catalog_common` (`mod.rs:1103,1156,1322`) — class-body definition
side, symmetric with what this arc scopes for the dispatch call-site
side. Cluster F prefixes + Cluster G sigs together fully triangulate
the three Scheduler bridge methods on both sides.

**Memory files consulted**: `[[snapshot-delta-projection-flaw]]` (5
sub-lessons applied at §6; Path A 0/0 by const-boundary; Path B MEDIUM
+ sub-lesson 5 +5-line wasm-blob contingency); `[[catalog-hoist-at-
birth]]` (categorization at §5: SYNC_IN_ASYNC not EQUAL → no hoist);
`[[batch-9-scope-drift-latent-defect-cascade]]` (fallback-path probe
at §8 Question 5 — LOW risk under Path A).

**Session close-out §8.1** — "single scout+implement batch when
fixture lands" matches Path A's 2-batch projection; the gating trigger
reduces to "when a witness lands (fixture optional per batch-31
precedent)".
