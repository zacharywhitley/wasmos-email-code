# Phase C C8-runtime-fixup-10 — `_liftFuture` bridged-handle fallback for error-context payloads (ErrorContext + ListOfErrorContext, snapshot-only shape lock)

Cascade link 13 of the C-series runtime-fixup arc. Successor to `docs/design-async-phase-c8-runtime-fixup-9.md`. Fixup-9 landed the `_liftString` + `_liftListOfHandleStringTuple` `JS_RUNTIME` helpers, replaced the String + LOHST `deserialize` throw-stub arms in `element_descriptor_pair_for_prim`, wired the Q4 permanent fallback-activation counter (`globalThis.__liftFutureFallbackCount`) into `_liftFuture`'s bridged-endpoint fallback, and un-ignored `composed_async_string_round_trip` (fixture 48-runtime end-to-end green). Fixup-10 targets the two payload shapes whose emit-side `deserialize` arms currently emit a fail-loud throw stub but which already surface in shipped snapshot fixtures: `WitPrimType::ErrorContext` (fixtures 49-composed-async-error-context + 50-composed-async-stream-error-context) and `WitPrimType::ListOfErrorContext` (fixtures 51-composed-async-list-error-context + 52-composed-async-stream-list-error-context). This arc (a) replaces those two throw-stub arms in `element_descriptor_pair_for_prim` at `src/emit/transpile.rs:6951-6955` (ErrorContext) and `:6966-6971` (ListOfErrorContext) with real per-shape lift closures, (b) adds ONE new `_liftListOfErrorContext(m, ptr)` helper to `JS_RUNTIME` in `src/marshal.rs` (composed over the existing `_liftErrorContext`/`_errCtxRefcountTable` pair), and (c) locks the new shapes via snapshot rebless + Layer-1 witnesses only — NO round-trip driver in-arc because all four fixtures are snapshot-only (no `-runtime` sibling exists). Baseline: `main` at `991c3b7` (post fixup-9 landing + rebless). This arc's implement step spawns `/Users/zacharywhitley/git/wit-js-bindgen/.claude/worktrees/phase-c-c8-runtime-fixup-10/`.

## §1. Goal

**One-sentence statement.** In the composed-async no-callback lift shape, replace the fail-loud `throw new Error("elemDesc.deserialize fallback: unhandled …")` stubs at the `ErrorContext` and `ListOfErrorContext` arms of `element_descriptor_pair_for_prim` with real `deserialize(mem, ptr) -> value` closures so `_liftFuture`'s fixup-8 bridged-endpoint fallback path can lift error-context payloads for fixtures 49/50/51/52 — shape-only lock, mirroring the C6h-follow-{1,2,3} snapshot-only precedent (no round-trip driver in-arc; all four fixtures lack a `-runtime` sibling).

**Defect #13 signature (extrapolated from batch-14 error-context snapshot output; live activation trace is deferred because no `-runtime` sibling exists to un-ignore)**:

```
thread '<none — snapshot-only, no round-trip driver>' would panic at:
ROUNDTRIP_FAIL exception: Error: elemDesc.deserialize fallback: unhandled ErrorContext at fixup-8
    at rec.deserialize (…/49-composed-async-error-context/root.mjs:2204:…)
    at …/marshal.rs:203 (`return rec.deserialize(s.memory, scratch);` inside `_liftFuture`)
```

Fixup-10 lands the deserializers as SHAPE locks (snapshot delta + Layer-1 sentinels); the un-throw is proven in-arc via a temporary DEBUG_LIFT_ERR harness (§8) but no permanent round-trip driver is added — the four fixtures are snapshot-only.

**Live throw-stub text (verified in-tree at baseline `991c3b7`, verbatim)**:

- **ErrorContext stub** (`src/emit/transpile.rs:6955`):
  ```
  deserialize: (m, ptr) => { throw new Error(\"elemDesc.deserialize fallback: unhandled ErrorContext at fixup-8\"); }
  ```
  Emitted verbatim into `tests/expected/49-composed-async-error-context/root.mjs` (2 sites at :2204, :2254) and `tests/expected/50-composed-async-stream-error-context/root.mjs` (2 sites at :2204, :2254).

- **ListOfErrorContext stub** (`src/emit/transpile.rs:6970`):
  ```
  deserialize: (m, ptr) => { throw new Error(\"elemDesc.deserialize fallback: unhandled ListOfErrorContext at fixup-8\"); }
  ```
  Emitted verbatim into `tests/expected/51-composed-async-list-error-context/root.mjs` (2 sites at :2221, :2271) and `tests/expected/52-composed-async-stream-list-error-context/root.mjs` (2 sites at :2221, :2271).

**Total live stub emission sites (grep-verified)**: 4 ErrorContext-arm sites (2 × fixture 49-err-ctx + 2 × fixture 50) + 4 LOEC-arm sites (2 × fixture 51 + 2 × fixture 52) = **8 stub occurrences** across 4 snapshot-only fixtures. Both stubs fire under the fixup-8 `_liftFuture` bridged-endpoint fallback if and only if a JS caller actually awaits the return-position future/stream. Today NO driver exists for any of these four fixtures (verified `ls tests/roundtrip/` — no `run-composed-async-error-context.mjs` / `run-composed-async-stream-error-context.mjs`) — the stubs are latent code paths that appear in emitted `.mjs` but never execute under `cargo test`. Fixup-10 lands the real deserializers so the snapshots stop shipping fail-loud stubs; end-to-end activation defers to a future `-runtime` sibling arc (parallel to how fixup-9 lands LOHST snapshot shape but defers fixture 49-runtime to fixup-N).

## §2. Scope statement

Per §Triage decision framework (task brief): for each deferred arm, does a FIXTURE currently surface it? YES → high-priority for fixup-10. NO → defer per C6b fail-loud discipline until a fixture arrives.

**IN-SCOPE (2 arms, 4 fixtures):**

1. **`WitPrimType::ErrorContext` arm** at `src/emit/transpile.rs:6951-6956` — replace throw stub with `deserialize: (m, ptr) => _liftErrorContext(_readU32(m, ptr))` (inline expression composed over `_liftErrorContext`, already in JS_RUNTIME at `src/marshal.rs:133-137`). Surfaces in fixtures 49-composed-async-error-context + 50-composed-async-stream-error-context.

2. **`WitPrimType::ListOfErrorContext` arm** at `src/emit/transpile.rs:6966-6971` — replace throw stub with `deserialize: (m, ptr) => _liftListOfErrorContext(m, ptr)` where `_liftListOfErrorContext` is a NEW `JS_RUNTIME` helper composed over `_readU32`, per-element `_liftErrorContext`. Surfaces in fixtures 51-composed-async-list-error-context + 52-composed-async-stream-list-error-context.

3. New `JS_RUNTIME` helper `_liftListOfErrorContext(m, ptr)` in `src/marshal.rs` (single new helper; ErrorContext arm reuses existing `_liftErrorContext`).

4. Layer-1 witness family `p3_c8_runtime_fixup_10_*` (§7) locking both emit-arm shapes + the new helper body.

5. Snapshot rebless of the affected fixtures (§6.F-series).

6. Layer-1 `p3_c8_runtime_fixup_10_predecessor_arcs_hold` — extends the widening pattern from fixup-9 (`p3_c8_runtime_fixup_9_predecessor_arcs_hold` at `src/emit/mod.rs:4762`).

**FURTHER-DEFERRED (per fixup-9 §2 explicit deferrals, name-checked so the cascade stays enumerated). Every arm below still has NO surfacing fixture at baseline `991c3b7`:**

- `WitPrimType::ListOfString` at `src/emit/transpile.rs:6902-6907` — no fixture. Throw stub retained. Rationale: `rg -c 'unhandled ListOfString at fixup-8' tests/expected/` → 0. Await first fixture per C6b.
- `WitPrimType::ListPod { elem_size, elem_align }` at `:6894-6900` — no fixture (`rg -c 'unhandled ListPod at fixup-8' tests/expected/` → 0). Throw stub retained.
- `WitPrimType::ListOfStringStringTuple` at `:6930-6935` — no fixture. Throw stub retained.
- `WitPrimType::ResultListErr { … }` at `:6936-6944` — no fixture. Throw stub retained.
- `WitPrimType::RecordAggregate` at `:6848-6854` — no fixture surfacing a bridged-endpoint fallback lift. Throw stub retained.
- `WitPrimType::Variant` at `:6855-6861` — no fixture. Throw stub retained.
- `WitPrimType::Flags` at `:6862-6868` — no fixture. Throw stub retained.
- `WitPrimType::Enum` at `:6869-6875` — no fixture. Throw stub retained.
- Mixed-width `RecordPod` (non-uniform slot widths) at `:6835-6839` — no fixture. Throw stub retained (deferred by fixup-8 §8.5 sub-lesson; re-affirmed here).
- Scalar-fallback (unknown byte_size) at `:6794` — no fixture. Throw stub retained (C6b fail-loud).
- Handle / Aggregate / Endpoint catch-all at `:6976-6977` — no fixture. Throw stub retained (C6b fail-loud).

**FIXTURE-49 END-TO-END ROUND-TRIP DECISION (per task brief §Triage decision framework)**: Fixup-9 §2 deferred fixture-49-runtime end-to-end because it needs (a) live host-side T resource insertion via `_hostResources.insertT` and (b) bridge-pump list-of-handle-tuple cross-mint path to survive. The WAT header at `tests/fixtures/wat/49-composed-async-list-handle-string-runtime.wat:41-47` is authoritative and states verbatim: *"the 'runtime' suffix denotes intrinsic-dispatch wiring for snapshot fidelity, NOT that this WAT round-trips end-to-end under Node. Actual round-trip execution requires (a) a live host-side T resource insertion via `_hostResources.insertT` and (b) the bridge pump's list-of-handle-tuple cross-mint path to survive; neither is exercised by `cargo test --lib`."*

**Scout recommendation: DEFER to fixup-11 (or later).** Rationale:

- Landing `_hostResources.insertT` + bridge-pump cross-mint is novel infra work orthogonal to the deserialize-arm cascade. Fixup-10's scope stays tight: only the two error-context deserialize arms + one new JS_RUNTIME helper.
- Fixup-10 already lands 8 stub replacements across 4 fixtures + 51 JS_RUNTIME-embedding fixture reblesses (§11). Adding the host-resource infra pushes the arc past atomicity discipline (batch-9 sub-lesson #3: "in-arc fixes are correct-by-design; new topology gates a new arc").
- The C6h-follow-{1,2,3} precedent (`docs/design-async-phase-c6h-follow-{1,2,3}-*.md`) explicitly demonstrates the snapshot-only shape-lock landing pattern. Fixup-10 is a natural fit: SHAPE-lock the ErrorContext + LOEC deserialize arms without a runtime driver, exactly as C6h-follow-1 shape-locked `stream<error-context>` without a driver.
- Fixup-11 (or its follow-up) becomes the "host-resource + LOHST round-trip" arc, cleanly separated.

## §3. Anchor lines (function-START, per batch-7 lesson #4)

Baseline `991c3b7`:

- `src/emit/transpile.rs:6766` — `pub(crate) fn element_descriptor_pair_for_prim(prim: &WitPrimType) -> String` — the SINGLE widening site for BOTH deserialize arms this arc replaces. Body ~212 lines.
- `src/emit/transpile.rs:6945-6956` — `WitPrimType::ErrorContext` arm (with preceding comment banner at :6945-6950 documenting the C6h `_bridgeErrorContext` copyCross plumbing). Emit-anchor for Touch-point A1.
- `src/emit/transpile.rs:6957-6971` — `WitPrimType::ListOfErrorContext` arm (with preceding comment banner at :6957-6965 documenting the C6h-follow-2 `_copyListOfErrorContext` plumbing). Emit-anchor for Touch-point A2.
- `src/marshal.rs:118` — `const _errCtxTable = _makeHandleTable();` — reference-only. The single-scope error-context table `_liftErrorContext` reads from.
- `src/marshal.rs:128-131` — `class ErrorContext extends Error { … }` — reference-only. The JS value class the lifts return.
- `src/marshal.rs:133-137` — `function _liftErrorContext(handle) { … }` — reference-only. Used inline by the ErrorContext deserialize arm; also composed into `_liftListOfErrorContext`.
- `src/marshal.rs:144` — `function _liftFuture(handle) { … }` — reference-only. Post-fixup-9 body at :159-206 invokes `rec.deserialize(s.memory, scratch)` at :203. Fixup-10's replacement deserializers satisfy the `(m, ptr) -> value` contract this call site enforces.
- `src/marshal.rs:1242` — `const _errCtxRefcountTable = _makeHandleTable();` — reference-only. Bridge-side refcounted table (`_bridgeErrorContext` bumps refcount here). The `_liftErrorContext` in JS_RUNTIME reads from `_errCtxTable` (module-scope, NOT refcounted); a bridged handle deposited in `_errCtxRefcountTable` would MISS the lookup. §10 Q3 covers this dual-table question with a recommended default.
- `src/marshal.rs:1252-1259` — `function _bridgeErrorContext(srcMem, srcOff, dstMem, dstOff) { … }` — reference-only. Bridge helper the copyCross path already invokes; parallel design cousin of the new `_liftListOfErrorContext`.
- `src/marshal.rs:1268-1276` — `function _copyListOfErrorContext(srcMem, srcOff, dstMem, dstOff, dstRealloc) { … }` — reference-only. The design cousin of `_liftListOfErrorContext`: the copy walks per-element handles via `_bridgeErrorContext`; the lift walks per-element handles via `_liftErrorContext`. Anchor for Touch-point B's insertion location (immediately AFTER `_copyListOfErrorContext`).
- `src/emit/mod.rs:4762` — `fn p3_c8_runtime_fixup_9_predecessor_arcs_hold()` — insertion anchor for the fixup-10 Layer-1 test block (contiguous with fixup-9's test group; the fixup-10 block lands immediately after `p3_c8_runtime_fixup_9_predecessor_arcs_hold` — line to be resolved at implement-time via `rg -n "fn p3_c8_runtime_fixup_9_predecessor_arcs_hold" src/emit/mod.rs`).
- `tests/expected/49-composed-async-error-context/root.mjs:2204, 2254` — the two ErrorContext-arm bridged-endpoint sites.
- `tests/expected/50-composed-async-stream-error-context/root.mjs:2204, 2254` — same, stream-side.
- `tests/expected/51-composed-async-list-error-context/root.mjs:2221, 2271` — the two LOEC-arm bridged-endpoint sites.
- `tests/expected/52-composed-async-stream-list-error-context/root.mjs:2221, 2271` — same, stream-side.
- `tests/snapshots.rs` — snapshot invocation lines (already present for all four fixtures per C6h-follow-{1,2,3} landings). UNCHANGED by fixup-10 (only reblesses the .mjs output).

## §4. Branch matrix

### BRANCH-A (INTENDED — ErrorContext + LOEC deserialize both land; snapshot-only shape lock, no round-trip driver)

Both throw-stub arms in `element_descriptor_pair_for_prim` gain real deserialize closures. `_liftListOfErrorContext` helper lands in `JS_RUNTIME`. The ErrorContext arm reuses existing `_liftErrorContext`. Snapshot reblesses across 4 arm-carrying fixtures + 47 helper-only reblesses (51 JS_RUNTIME-embedding fixtures total; see §11). No round-trip driver is authored; the `#[ignore]` count stays at fixup-9's post-landing baseline (`rg '^#\[ignore' tests/roundtrip.rs | wc -l` unchanged).

**Acceptance:**

- `rg '^#\[ignore' tests/roundtrip.rs | wc -l` == unchanged from fixup-9 baseline.
- `cargo test --test snapshots 2>&1 | rg 'test result: ok'` all pass (snapshot rebless is complete).
- `cargo test --test roundtrip 2>&1 | rg 'test result: ok\. 4 passed'` — the fixup-9 fixture 48 round-trip continues green.
- All fixup-{1..9} witnesses continue to pass (`p3_c8_runtime_fixup_10_predecessor_arcs_hold`).
- Grep discipline: `rg -c "elemDesc.deserialize fallback: unhandled ErrorContext at fixup-8" tests/expected/` returns 0; `rg -c "elemDesc.deserialize fallback: unhandled ListOfErrorContext at fixup-8" tests/expected/` returns 0 (both stubs replaced).
- Grep discipline (sentinel-fallback preservation): `rg -c "elemDesc.deserialize fallback: unhandled" tests/expected/` returns 0 (all 4 remaining stub-carrying fixture families now clean); however the emitter still emits the sentinel substring in `src/emit/transpile.rs` for the un-surfacing arms — verified via `rg -c 'elemDesc.deserialize fallback' src/emit/transpile.rs` >= 10.

### BRANCH-B (partial — ErrorContext lands, LOEC deferred)

If the `_liftListOfErrorContext` helper composition tripped on the dual-table `_errCtxTable` vs `_errCtxRefcountTable` question (§10 Q3), split the arc: land ErrorContext arm's replacement (uses existing `_liftErrorContext`, low risk) and defer the LOEC arm to fixup-10.5 pending the dual-table resolution. Snapshot delta shrinks to ~4 fixtures' arm-body change only (no new JS_RUNTIME helper); the LOEC stub stays until follow-up.

**Sub-branch BRANCH-B.dual-table-fallback**: If §10 Q3 resolves to "widen `_liftErrorContext` to also probe `_errCtxRefcountTable`", the widening lands as a piggyback in-arc. Preferred if the widening is bounded to +3 lines and doesn't disturb the JS_RUNTIME sync-invariant tests. See BRANCH-D2.

### BRANCH-C (fallback-path activation surfaces a new defect — batch-9 rule applied at design)

Following batch-9 sub-lesson #2: any new fallback path must probe activation. For fixup-10 the activation path is *identical* to fixup-9's (both go through `_liftFuture`'s bridged-endpoint fallback at `src/marshal.rs:159-206`) — the only NEW thing exercised is the specific `deserialize` closure body. Since the four fixtures are snapshot-only, activation is NOT exercised via `cargo test`. Two mitigations:

**BRANCH-C.temp-harness**: During implement, author a temporary Node driver `/tmp/fixup10-lift-err-ctx-probe.mjs` that instantiates fixture 49-composed-async-error-context, awaits `do-work()`, and asserts the resolved value `instanceof ErrorContext`. Run once during implement to prove the deserialize closure actually returns an `ErrorContext` instance (not a raw handle number, not a thrown error, not `undefined`). Delete post-verification; do NOT commit. **RECOMMENDED — the batch-9 activation probe applied at implement time when the fixture is snapshot-only.**

**BRANCH-C.defect-13**: If the temp-harness probe surfaces a real defect (dual-table miss per §10 Q3, or ErrorContext instance vs handle-number mismatch), fix in-arc under cascade-shakeout discipline per fixup-8 sub-lesson #3. Update this doc's §14 POST-VERIFY OUTCOME with the trace. Prime fixup-11's TL;DR.

### BRANCH-D (piggyback — Layer-1 witness family completeness)

Two piggyback cleanups worth landing atomically with fixup-10:

- **D1 (name-check)**: fixup-9's `p3_c8_runtime_fixup_9_predecessor_arcs_hold` at `src/emit/mod.rs:4762` extends the fixup-1..8 assertion chain with fixup-9's `_liftString` / `_liftListOfHandleStringTuple` sentinels. Fixup-10's `p3_c8_runtime_fixup_10_predecessor_arcs_hold` adds `_liftListOfErrorContext` sentinel (JS_RUNTIME) + both arm-replacement sentinels (transpile.rs) atop the fixup-9 chain. No content shrinkage — the chain grows monotonically.

- **D2 (dual-table fallback in `_liftErrorContext`)**: If Q3 resolves YES, widen `_liftErrorContext` at `src/marshal.rs:133-137` to fall back to `_errCtxRefcountTable.get(handle)` when `_errCtxTable.get(handle)` throws. Bounded to +3 lines. Piggyback candidate — recommended if the temp-harness probe (BRANCH-C.temp-harness) surfaces a dual-table miss.

- **D3 (snapshot no-stub lints)**: `p3_c8_runtime_fixup_10_snapshot_no_error_context_stub` — grep `tests/expected/49-composed-async-error-context/root.mjs` + `50-composed-async-stream-error-context/root.mjs` for the specific stub substring `"unhandled ErrorContext at fixup-8"` and assert count == 0 after landing. Symmetric `p3_c8_runtime_fixup_10_snapshot_no_loec_stub` for `51-composed-async-list-error-context/root.mjs` + `52-composed-async-stream-list-error-context/root.mjs`. Refutes future walker-classification regressions that re-classify error-context payloads onto the throw-stub fallback arm.

All BRANCH-D witnesses are OPTIONAL; D1 + D3 recommended landing atomically; D2 conditional on Q3 outcome.

### BRANCH-E (new defect surfaces on temp-harness attempt — cascade continues)

Pattern shared with fixup-{6,7,8,9}'s BRANCH-E discipline. If a NEW un-anticipated defect surfaces on the BRANCH-C.temp-harness probe (i.e., not a design-time-known dual-table miss):

- Document defect #14 signature in a new §14 POST-VERIFY OUTCOME section at the bottom of this doc.
- If the defect is a pre-existing latent shape (fixup-8 defect-#11/#12 pattern), fix in-arc under cascade-shakeout discipline.
- If it's a design-shape shift (needs new WitPrimType variant, new emit-side plumbing), defer to fixup-11 and land BRANCH-A + BRANCH-D unchanged. Do NOT block the shape-lock landing on a downstream infra concern.

### BRANCH-F (helper factory consolidation — deferred piggyback slot, same as fixup-9)

Fixup-9's Q6 flagged consolidation via a `deserialize_expr_for_prim(&WitPrimType) -> String` helper (fixup-8 §4 "deferred alternative shape"). Fixup-9 deferred; fixup-10 also defers for the same reason (arc scope is 2-arm + 1-helper + 1-witness-family + 1-snapshot-rebless; consolidation touches every arm and expands the fence surface). See §10 Q6 for the trigger criteria.

## §4.5. elemDesc field enumeration (GUARD RAIL, per batch-7 lesson #1 — updated for post-fixup-9 baseline)

Every callable/field the emitter actually produces via `element_descriptor_pair_for_prim` at `src/emit/transpile.rs:6766` (function start; body ~212 lines), updated to show the current baseline + fixup-10's two new deserialize arms.

### Post-fixup-9 state — deserialize field per prim (VERBATIM verified in tree at baseline `991c3b7`)

| WitPrimType arm | Current `deserialize` closure | Fixup-10 disposition |
|-----------------|------------------------------|---------------------|
| `Scalar { 1, false }` | `(m, ptr) => _readU8(m, ptr)` | UNCHANGED |
| `Scalar { 2, _ }` | `(m, ptr) => _readU16(m, ptr)` | UNCHANGED |
| `Scalar { 4, false }` | `(m, ptr) => _readU32(m, ptr)` | UNCHANGED |
| `Scalar { 4, true }` | `(m, ptr) => _readF32(m, ptr)` | UNCHANGED |
| `Scalar { 8, false }` | `(m, ptr) => _readU64(m, ptr)` | UNCHANGED |
| `Scalar { 8, true }` | `(m, ptr) => _readF64(m, ptr)` | UNCHANGED |
| `Scalar { other, _ }` | fail-loud throw stub | UNCHANGED (no fixture) |
| `RecordPod` uniform-u32 | `(m, ptr) => ({ 0: _readU32(m, ptr + 0), 1: …, })` inline per-field | UNCHANGED |
| `RecordPod` uniform-u64 | `(m, ptr) => ({ 0: _readU64(m, ptr + 0), 1: …, })` inline per-field | UNCHANGED |
| `RecordPod` mixed-width | fail-loud throw stub | UNCHANGED (deferred per fixup-8 §8.5) |
| `RecordAggregate { size, align }` | fail-loud throw stub | UNCHANGED (no fixture) |
| `Variant { size, align, .. }` | fail-loud throw stub | UNCHANGED (no fixture) |
| `Flags { size, align }` | fail-loud throw stub | UNCHANGED (no fixture) |
| `Enum { size, align, .. }` | fail-loud throw stub | UNCHANGED (no fixture) |
| `String` | `(m, ptr) => _liftString(m, ptr)` (fixup-9 landed) | UNCHANGED |
| `ListPod { elem_size, elem_align }` | fail-loud throw stub | UNCHANGED (deferred — no fixture) |
| `ListOfString` | fail-loud throw stub | UNCHANGED (deferred — no fixture) |
| `ListOfHandleStringTuple { … }` | `(m, ptr) => _liftListOfHandleStringTuple(m, ptr, {…})` (fixup-9 landed) | UNCHANGED |
| `ListOfStringStringTuple` | fail-loud throw stub | UNCHANGED (deferred — no fixture) |
| `ResultListErr { … }` | fail-loud throw stub | UNCHANGED (deferred — no fixture) |
| **`ErrorContext`** | **`throw new Error("... unhandled ErrorContext at fixup-8")`** | **REPLACED (§5 Touch-point A1)** |
| **`ListOfErrorContext`** | **`throw new Error("... unhandled ListOfErrorContext at fixup-8")`** | **REPLACED (§5 Touch-point A2)** |
| Fallback (`Handle` / `Aggregate` / `Endpoint`) | fail-loud throw stub | UNCHANGED (C6b fail-loud discipline) |

**Field count invariant (WL-B-related)**: Fixup-10 adds ZERO new fields to the elemDesc object literal. The `deserialize` field itself was added at fixup-8; fixup-10 only replaces two arm expressions with new bodies. WL-B-INNER / WL-B-OUTER / WL-B-TOTAL lints at `src/emit/mod.rs:3838-3920` remain unperturbed. Widening-lint witness on landing: `cargo test --lib p3_c8_widening_lint_trampoline_snapshot_reading_return_` — expected PASS.

### Fallback-path activation guard-rail (batch-9 memory, applied at design time)

Per `batch-9-scope-drift-latent-defect-cascade.md` rule: any scout arc greenlighting a new runtime fallback path must probe for (a) missing helpers the fallback would call, (b) ambiguity in fallback resolution, (c) aliasing gaps.

**Applied to fixup-10 (§6.B-series risk table below covers the details)**:

1. **Missing helpers the fallback would call**: ErrorContext arm needs `_readU32` (present in JS_RUNTIME) + `_liftErrorContext` (present at `src/marshal.rs:133`). LOEC arm needs `_readU32` (present) + `_liftErrorContext` (present) + the new `_liftListOfErrorContext` helper (introduced this arc). No missing dependencies.
2. **Ambiguity in fallback resolution**: `_liftErrorContext` in JS_RUNTIME reads `_errCtxTable`, but bridge deposits refcount entries in module-scope `_errCtxRefcountTable`. If the bridged handle number appears in `_errCtxTable` (because the emitter also lowered a JS ErrorContext via `_lowerErrorContext` in-band), lookup succeeds. If not, `_liftErrorContext` catches and returns `new ErrorContext("errctx#" + handle)` — this is a soft fallback, NOT a fail-loud, so the deserialize returns SOMETHING but potentially the wrong instance. **MEDIUM RISK** — §10 Q3 resolves this: recommendation is to widen `_liftErrorContext` to probe both tables (BRANCH-D2).
3. **Aliasing gaps**: fixup-8's `_liveSchedulerMaps` + sibling-instance alias emission (`_schedulers` Map deduping) remain unperturbed. Error-context handles are module-scope (both `_errCtxTable` and `_errCtxRefcountTable` are module-globals), NOT per-scheduler — so the scheduler-side aliasing concern is orthogonal. LOW RISK.

Any residual latent defect surfaces on the BRANCH-C.temp-harness probe at implement time.

## §5. Touch points

### Touch-point A1 — `WitPrimType::ErrorContext` arm at `src/emit/transpile.rs:6951-6956`

**Kind**: Emitter-source per-arm expression replacement.

**Approximate line-count delta**: 0 lines net (1-line arm body replaces 1-line arm body). Arm-body character count SHORTER post-replacement (the inline expression is compact).

**Current text (verbatim in-tree)**:

```rust
WitPrimType::ErrorContext => "{ copy: (m, src, dst) => _writeU32(m, dst, _readU32(m, src)), \
                                copyCross: (srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc) => \
                                    _bridgeErrorContext(srcMem, srcOff, dstMem, dstOff), \
                                serialize: () => {}, \
                                deserialize: (m, ptr) => { throw new Error(\"elemDesc.deserialize fallback: unhandled ErrorContext at fixup-8\"); }, \
                                size: 4, align: 4 }".to_string(),
```

**Proposed text**:

```rust
// Phase C C8-runtime-fixup-10 — ErrorContext deserialize lifts to a
// JS `ErrorContext` instance via `_liftErrorContext` (JS_RUNTIME
// prelude, marshal.rs:133-137). The 4-byte handle at `ptr` was
// written verbatim by the cross-scope pump's `_bridgeErrorContext`
// closure at fixup-8; the refcount bumped on `_errCtxRefcountTable`
// keeps the ErrorContext live until dropped. Under the wac-plug
// same-module lane the handle also resolves via `_errCtxTable`;
// under the cross-scope bridge lane the fallback to
// `_errCtxRefcountTable` (§10 Q3 BRANCH-D2 widening) or the
// `new ErrorContext("errctx#" + handle)` soft-fallback branch of
// `_liftErrorContext` at marshal.rs:135-136 handles the miss. See
// design docs/design-async-phase-c8-runtime-fixup-10.md §5 Touch-
// point A1.
WitPrimType::ErrorContext => "{ copy: (m, src, dst) => _writeU32(m, dst, _readU32(m, src)), \
                                copyCross: (srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc) => \
                                    _bridgeErrorContext(srcMem, srcOff, dstMem, dstOff), \
                                serialize: () => {}, \
                                deserialize: (m, ptr) => _liftErrorContext(_readU32(m, ptr)), \
                                size: 4, align: 4 }".to_string(),
```

**Dependencies**: `_liftErrorContext` at `src/marshal.rs:133` (present) + `_readU32` at `:17` (present).

### Touch-point A2 — `WitPrimType::ListOfErrorContext` arm at `src/emit/transpile.rs:6966-6971`

**Kind**: Emitter-source per-arm expression replacement.

**Approximate line-count delta**: 0 lines net (1-line arm body replaces 1-line arm body; expression complexity migrates to the new helper).

**Current text (verbatim in-tree)**:

```rust
WitPrimType::ListOfErrorContext => "{ copy: (m, src, dst) => _copyBytes(m, src, m, dst, 8), \
                                      copyCross: (srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc) => \
                                          _copyListOfErrorContext(srcMem, srcOff, dstMem, dstOff, dstRealloc), \
                                      serialize: () => {}, \
                                      deserialize: (m, ptr) => { throw new Error(\"elemDesc.deserialize fallback: unhandled ListOfErrorContext at fixup-8\"); }, \
                                      size: 8, align: 4 }".to_string(),
```

**Proposed text**:

```rust
// Phase C C8-runtime-fixup-10 — ListOfErrorContext deserialize lifts
// to an Array<ErrorContext> via `_liftListOfErrorContext` (marshal.rs
// prelude, new this arc). Outer 8-byte header at `ptr` is
// `(list_ptr:u32, list_len:u32)`; body is `list_len` per-element
// 4-byte error-context handles at align 4. Per-element lift delegates
// to `_liftErrorContext` (marshal.rs:133-137) which returns an
// `ErrorContext` instance. Symmetric with `_copyListOfErrorContext`
// (marshal.rs:1268) both in header layout and per-element walk. See
// design docs/design-async-phase-c8-runtime-fixup-10.md §5 Touch-
// point A2.
WitPrimType::ListOfErrorContext => "{ copy: (m, src, dst) => _copyBytes(m, src, m, dst, 8), \
                                      copyCross: (srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc) => \
                                          _copyListOfErrorContext(srcMem, srcOff, dstMem, dstOff, dstRealloc), \
                                      serialize: () => {}, \
                                      deserialize: (m, ptr) => _liftListOfErrorContext(m, ptr), \
                                      size: 8, align: 4 }".to_string(),
```

**Dependencies**: new `_liftListOfErrorContext` helper (Touch-point B); `_readU32`, `_liftErrorContext`, `Array` (present).

### Touch-point B — `_liftListOfErrorContext` helper in `JS_RUNTIME` at `src/marshal.rs:~368` (immediately after `_liftString`) OR at `:~1277` (immediately after `_copyListOfErrorContext`)

**Kind**: Runtime helper additive.

**Approximate line-count delta**: +12 lines net additive in `src/marshal.rs` (helper body ~9 lines + comment banner ~3-4 lines).

**Insertion location decision**: two candidate insertion points. Preferred: `src/marshal.rs:~368` (immediately after `_liftString` at :362, cohabiting the fixup-9 lift-helper cluster). Alternative: `:~1277` (immediately after `_copyListOfErrorContext` at :1268, cohabiting the copyCross-cluster for symmetry with `_liftListOfHandleStringTuple` which lives near `_copyListOfHandleStringTuple`). Recommendation: **preferred (`:~368`)** for consistency with the "lift helpers cluster together" pattern fixup-9 established (`_liftString` at :362, `_liftListOfHandleStringTuple` at :461 both near the `_copy*` helpers they mirror — but the mirror is loose).

Actually re-verifying — fixup-9's `_liftString` is at :362 (near `_copyString` at :341) and `_liftListOfHandleStringTuple` is at :461 (near `_copyListOfHandleStringTuple` at :427). So the pattern IS "lift adjacent to copy-cousin". For symmetry, fixup-10's `_liftListOfErrorContext` should land at `:~1277` (immediately after `_copyListOfErrorContext` at :1268-1276). **Corrected recommendation: insert at `:~1277`.**

**Code sketch**:

```javascript
// Phase C C8-runtime-fixup-10 — lift a `list<error-context>`
// canonical-ABI value at `ptr` (`(list_ptr:u32, list_len:u32)` inside
// `m`) into a JS `Array<ErrorContext>`. Per-element 4-byte layout: a
// bare `handle:u32` (no per-element ptr/len wrapper — error-context
// handles are opaque). Per-element lift delegates to
// `_liftErrorContext` (marshal.rs:133-137) which resolves via
// `_errCtxTable` (module-scope, refcount-less) with a soft fallback
// to `new ErrorContext("errctx#" + handle)` when the handle isn't
// registered. Symmetric with `_copyListOfErrorContext` above (both
// walk the same 4-byte-per-element body layout). Invoked from
// `_liftFuture`'s bridged-endpoint fallback (marshal.rs:203) via the
// elemDesc `deserialize` closure emitted for
// `WitPrimType::ListOfErrorContext`. See design
// docs/design-async-phase-c8-runtime-fixup-10.md §5 Touch-point B.
function _liftListOfErrorContext(m, ptr) {
    const listPtr = _readU32(m, ptr);
    const listLen = _readU32(m, ptr + 4);
    const out = new Array(listLen);
    for (let i = 0; i < listLen; i++) {
        out[i] = _liftErrorContext(_readU32(m, listPtr + i * 4));
    }
    return out;
}
```

**Note on `_liftErrorContext` insertion order**: `_liftListOfErrorContext` at `:~1277` calls `_liftErrorContext` which lives at `:133` in the same const-string — JS_RUNTIME const-string function declarations are all hoisted at parse time (`function` declarations), so ordering doesn't matter for JS. Rust compile-time ordering also doesn't matter — the whole string is one const.

### Touch-point B' (conditional — BRANCH-D2 dual-table widening of `_liftErrorContext`)

**Kind**: Runtime helper widening (in-place edit).

**Approximate line-count delta**: +2 lines net at `src/marshal.rs:133-137`.

**Current text**:

```javascript
function _liftErrorContext(handle) {
    if (handle === 0) return new ErrorContext("");
    try { return _errCtxTable.get(handle); }
    catch { return new ErrorContext("errctx#" + handle); }
}
```

**Proposed text (conditional on §10 Q3 = YES)**:

```javascript
function _liftErrorContext(handle) {
    if (handle === 0) return new ErrorContext("");
    try { return _errCtxTable.get(handle); }
    catch { /* fallthrough to refcount-table probe */ }
    // Phase C C8-runtime-fixup-10 — dual-table fallback. Bridged
    // error-context handles register in `_errCtxRefcountTable` (see
    // `_bridgeErrorContext` at marshal.rs:1252); the JS-caller lift
    // path must probe both tables so bridged payloads resolve to
    // their live `ErrorContext` instance rather than the
    // `errctx#<n>` soft placeholder. See design §10 Q3.
    try { const e = _errCtxRefcountTable.get(handle); if (e) return e.errctx ?? e; } catch {}
    return new ErrorContext("errctx#" + handle);
}
```

**Dependencies**: `_errCtxRefcountTable` — lives at `src/marshal.rs:1242`, in `JS_P3_WAITABLES` NOT `JS_RUNTIME`. **This is the blocker**: `_liftErrorContext` is in `JS_RUNTIME` (`:133`), so it cannot reference `_errCtxRefcountTable` (which is in the JS_P3_WAITABLES const emitted AFTER JS_RUNTIME). Verify at implement time via `rg -n 'const _errCtxRefcountTable' src/marshal.rs` — the reference from JS_RUNTIME would be a ReferenceError at load if JS_P3_WAITABLES isn't emitted (sync fixtures don't emit it). Two escape hatches: (a) migrate `_errCtxRefcountTable` up into JS_RUNTIME (breaks the async-gate discipline; NOT recommended), or (b) leave `_liftErrorContext` as-is and rely on the wac-plug shared-table pattern where bridged handles register in `_errCtxTable` too (verify at implement time via BRANCH-C.temp-harness). **RECOMMENDATION**: DEFER BRANCH-D2 to a separate arc if the temp-harness surfaces the dual-table miss; do NOT block fixup-10 landing on it. See §10 Q3.

### Touch-point C — Layer-1 witness block in `src/emit/mod.rs:~4816` (immediately after `p3_c8_runtime_fixup_9_predecessor_arcs_hold` at :4762-4814)

**Kind**: New Layer-1 test group.

**Approximate line-count delta**: +80 lines (mirrors fixup-9's ~180-line witness block at :4631-4814 but smaller; only 2 arms + 1 helper + 1 predecessor-chain extension).

Details covered in §7 Test plan.

## §6. Risk table

### G-series (WL-B interaction)

- **G1**: Does replacing two `deserialize:` arm bodies trip WL-B lints? **Answer: NO** — the field remains, only its expression body changes. WL-B lints at `src/emit/mod.rs:3838-3920` anchor on `const _bridged = _bridgeEndpoint(_schedulers,` prefix and `taskReturn(_bridged);` / `, _bridged);` follow-ups, none of which reference `deserialize`. Same rationale as fixup-9 §5.G1.

- **G2**: Does the fixup-8 sentinel `src.contains("elemDesc.deserialize fallback: unhandled")` at `src/emit/mod.rs:~4479` still hold after fixup-10's replacements? **Answer: YES** — retained throw stubs on ListPod, ListOfString, ListOfStringStringTuple, ResultListErr, RecordAggregate, Variant, Flags, Enum, mixed-width RecordPod, Scalar-fallback, and the Handle/Aggregate/Endpoint fallback all still emit the substring. Verified at design time: 11 remaining throw-stub arms after fixup-10 (13 pre-arc − 2 replaced = 11).

- **G3**: The 4 arm-carrying fixtures pick up ~2 arm-body line changes each (one per site × 2 sites) + JS_RUNTIME prelude widening. The 47 helper-only-affected fixtures pick up ONLY the JS_RUNTIME widening. Verify at implement time.

### F-series (fixture parity + snapshot delta — batch-9 corollary applied per `[[snapshot-delta-projection-flaw]]`)

- **F1 (per-arm snapshot delta — ErrorContext)**: 4 emission sites replaced across 2 fixture snapshots (49-composed-async-error-context/root.mjs: 2 sites at :2204 + :2254; 50-composed-async-stream-error-context/root.mjs: 2 sites at :2204 + :2254). Per-line delta: 1 line/site. Snapshot reblesses: 2 files.

- **F2 (per-arm snapshot delta — LOEC)**: 4 emission sites replaced across 2 fixture snapshots (51-composed-async-list-error-context/root.mjs: 2 sites at :2221 + :2271; 52-composed-async-stream-list-error-context/root.mjs: 2 sites at :2221 + :2271). Snapshot reblesses: 2 files.

- **F3 (JS_RUNTIME widening reach — corrected per `[[snapshot-delta-projection-flaw]]`)**: Adding `_liftListOfErrorContext` to `JS_RUNTIME` embeds it verbatim in every JS_RUNTIME-embedding `.mjs`. Grep-count: `rg -l 'function _translateHandle' tests/expected -g '*.mjs' | wc -l` = **51 files** (verified at baseline `991c3b7`). This is DISTINCT from total `.mjs` count (71) — 20 files use a byte-frame codec (`w.runtime-guest.mjs` variants) that does NOT embed JS_RUNTIME. Per-file line delta: helper body ~9 lines + comment banner ~13 lines (fixup-10's banner is content-heavy per Touch-point B) ≈ 22 lines naïve, apply 2.5x multiplier per the memory's ceiling rule → **~55 lines per file worst-case**. **RECOMMENDED SIZING**: 51 files × ~40 lines average = ~2000 net snapshot lines. Confidence: file count HIGH (grep-verified); per-file line delta MEDIUM (banner formatting varies, and this arc's helper is smaller than fixup-9's `_liftListOfHandleStringTuple` at ~18 lines so the actual per-file may skew low).

- **F4 (per-fixture rebless verification)**: 4 fixtures pick up BOTH the JS_RUNTIME widening AND the arm-body change (49-err-ctx, 50, 51, 52). 47 fixtures pick up ONLY the JS_RUNTIME widening. Total: 51 fixtures rebless. Verify at implement-time via `git diff main..HEAD -- tests/expected/ --stat | tail -1`.

- **F5 (sync fixtures byte-identical)**: FALSE per fixup-8 §8.5 Fence F3 partial pass + fixup-9 §6.F5 — sync fixtures pick up JS_RUNTIME prelude widening. The `deserialize` field remains gated on `async_surface_seen`, so per-arm sync fixtures are not disturbed. Sync-invariant tests may need loosening if the new helper name trips substring-match witness assertions.

- **F6 (line-length lint)**: No line-length lint exists. Both replacement expressions are SHORTER than the throw stubs they replace (compare `_liftErrorContext(_readU32(m, ptr))` at ~28 chars vs the throw stub at ~110 chars; `_liftListOfErrorContext(m, ptr)` at ~30 chars vs ~120 chars). Net per-arm-body chars: SHORTER. Cosmetic-only.

### B-series (batch-9 fallback-path activation probe applied at design time)

- **B1 (missing helpers)**: ErrorContext arm needs `_readU32` (present at `src/marshal.rs:17`) + `_liftErrorContext` (present at `:133`). LOEC arm needs `_readU32`, `_liftErrorContext`, and the new `_liftListOfErrorContext` (introduced this arc). **VERIFIED all helpers are in scope at the JS_RUNTIME const's evaluation point** (JS `function` declarations are hoisted regardless of source order).

- **B2 (ambiguity in fallback resolution — DUAL-TABLE)**: This is fixup-10's PRIMARY design-time concern. `_liftErrorContext` at `src/marshal.rs:133` reads `_errCtxTable` (module-scope, refcount-less, JS_RUNTIME). `_bridgeErrorContext` at `:1252` bumps refcount on `_errCtxRefcountTable` (module-scope, refcounted, JS_P3_WAITABLES). Under the wac-plug shared-table pattern, if the JS caller ALSO lowered a `ErrorContext` via `_lowerErrorContext` at `:138-142` (which inserts into `_errCtxTable`), the handle number resolves in BOTH tables. Under the pure-guest-produced error-context pattern (fixture 49 shape: producer `error-context.new` → propagates handle number without JS caller involvement), the handle is only in `_errCtxRefcountTable` — `_liftErrorContext`'s `_errCtxTable.get(handle)` throws, control flows to the `catch { return new ErrorContext("errctx#" + handle); }` soft fallback, returning a synthetic `ErrorContext` instance whose message is `"errctx#N"` rather than the producer-supplied message string. **MEDIUM RISK for message fidelity, LOW RISK for shape (still returns an ErrorContext)**. §10 Q3 resolves with a recommended DEFAULT ("accept the soft-fallback message-loss for fixup-10; defer dual-table widening to a follow-up arc that first migrates `_errCtxRefcountTable` semantics").

- **B3 (aliasing gaps)**: error-context handles are module-scope (not per-scheduler), so fixup-8's sibling-instance alias emission is orthogonal. No new aliasing concern.

- **B4 (Q3 dual-table follow-up — batch-9 sub-lesson #2 explicit application)**: The BRANCH-C.temp-harness probe MUST verify what `_liftErrorContext` returns for a bridged handle. If it returns `new ErrorContext("errctx#" + handle)` (soft fallback), that's LEGAL but MESSAGE-LOSSY. If a downstream consumer inspects `.message`, fidelity is lost. Fixup-10 lands the shape and accepts the message-loss; fixup-11 or a dedicated dual-table-migration arc widens `_liftErrorContext` to probe `_errCtxRefcountTable`.

### C-series (arm-body soundness)

- **C1**: What if the error-context handle number was never registered in either table (e.g., a producer that emitted `error-context.new` but the runtime hasn't seen a `_bridgeErrorContext` call yet — timing edge case)? **Answer**: `_liftErrorContext`'s soft fallback returns `new ErrorContext("errctx#" + handle)`. Non-fatal. The consumer gets an ErrorContext instance whose message is the handle number as a string. Downstream code that does `err instanceof ErrorContext` still works.

- **C2**: What if `listLen === 0` (empty list<error-context>)? **Answer**: `_liftListOfErrorContext` returns `new Array(0)` (empty array). Loop body doesn't execute. Symmetric with `_copyListOfErrorContext`'s `if (l === 0)` early-return semantics (empty array on the source side maps to empty array on the destination side).

- **C3**: What if `listPtr === 0 && listLen > 0` (malformed header)? **Answer**: `_readU32(m, 0 + i * 4)` reads from memory offset 0 — legal but returns whatever's at the low-memory bytes. Not a memory-safety issue (WebAssembly linear-memory bounds check). Semantic garbage — but this is a producer bug, not a lift-side concern. No mitigation in-arc.

- **C4**: What if the ErrorContext arm's deserialize is invoked outside a `_liftFuture` context (e.g., a direct JS caller of the emitted `elemDesc.deserialize`)? **Answer**: `_liftErrorContext(_readU32(m, ptr))` is memory-safe and self-contained. Works standalone. Same soundness as any inline arm body.

### D-series (JS_RUNTIME propagation — batch-9 corollary, cited from `[[snapshot-delta-projection-flaw]]`)

- **D1 (fixture-count reach)**: 51 fixtures rebless on the JS_RUNTIME widening (per `rg -l 'function _translateHandle' tests/expected -g '*.mjs' | wc -l` at baseline `991c3b7`). 20 fixtures do NOT rebless (byte-frame codec variants that omit JS_RUNTIME). This is the CORRECTED count per `[[snapshot-delta-projection-flaw]]` — fixup-9 scout's projection of 71 was 40% over; the actual was 51. Fixup-10 sizes against 51 directly.

- **D2 (per-file line delta)**: Naïve estimate: helper body 9 lines + comment banner 13 lines ≈ 22 lines. Applying the 2.5x multiplier from `[[snapshot-delta-projection-flaw]]` → ~55 lines/file worst-case ceiling. Realistic average: ~35-40 lines/file (banner is content-heavy but no permanent instrumentation to add this arc — fixup-9's Q4 counter is already landed at `src/marshal.rs:197`). Cite `[[snapshot-delta-projection-flaw]]` in the implement commit body per the memory's rule #4.

- **D3 (sync-invariant test collision on new helper name)**: `_liftListOfErrorContext` is a distinctive identifier (unlikely substring collision with existing witness assertions). Verify at implement time via `cargo test --lib` post-widening; loosen witness assertions where necessary (fixup-8 / fixup-9 precedent at `p3_c4_endpoint_methods_absent_for_fixture_03_shape` and `p3_c6b_element_descriptor_pair_uses_copy_serialize_naming`).

## §7. Test plan

### Layer 1 (`cargo test --lib`) — new fixup-10 tests in `src/emit/mod.rs`

Insert after `p3_c8_runtime_fixup_9_predecessor_arcs_hold` (line to be resolved at implement-time; current baseline `991c3b7` places it at `:4762-4814`).

1. **`p3_c8_runtime_fixup_10_elem_desc_error_context_deserialize_replaces_stub`** — Layer-1 emitter-source test. Locks: `element_descriptor_pair_for_prim` in `src/emit/transpile.rs` (via `include_str!("transpile.rs")`) contains `deserialize: (m, ptr) => _liftErrorContext(_readU32(m, ptr))` AND does NOT contain `"unhandled ErrorContext at fixup-8"`. Refutes: ErrorContext arm regression to throw stub.

2. **`p3_c8_runtime_fixup_10_elem_desc_loec_deserialize_replaces_stub`** — Layer-1 emitter-source test. Locks: `element_descriptor_pair_for_prim` source contains `deserialize: (m, ptr) => _liftListOfErrorContext(m, ptr)` AND does NOT contain `"unhandled ListOfErrorContext at fixup-8"`. Refutes: LOEC arm regression.

3. **`p3_c8_runtime_fixup_10_marshal_has_lift_loec_helper`** — Layer-1 runtime-helper test. Locks: `crate::marshal::JS_RUNTIME` contains `function _liftListOfErrorContext(m, ptr) {` AND `out[i] = _liftErrorContext(_readU32(m, listPtr + i * 4));` (per-element walk shape). Refutes: helper dropped or per-element walk restructured.

4. **`p3_c8_runtime_fixup_10_marshal_lift_error_context_still_present`** — Layer-1 runtime-helper test. Locks: `crate::marshal::JS_RUNTIME` still contains `function _liftErrorContext(handle) {` (the pre-existing helper the ErrorContext arm now calls). Refutes: accidental deletion or rename of `_liftErrorContext`.

5. **`p3_c8_runtime_fixup_10_snapshot_no_error_context_stub`** — BRANCH-D3. Snapshot-shape lint on `tests/expected/49-composed-async-error-context/root.mjs` and `50-composed-async-stream-error-context/root.mjs`: assert `!body.contains("unhandled ErrorContext at fixup-8")`. Refutes: emit-arm regression that re-introduces throw stub.

6. **`p3_c8_runtime_fixup_10_snapshot_no_loec_stub`** — BRANCH-D3. Snapshot-shape lint on `tests/expected/51-composed-async-list-error-context/root.mjs` and `52-composed-async-stream-list-error-context/root.mjs`: assert `!body.contains("unhandled ListOfErrorContext at fixup-8")`.

7. **`p3_c8_runtime_fixup_10_predecessor_arcs_hold`** — Extends the widening pattern from fixup-9. Re-asserts every fixup-{1..9} witness lives + adds fixup-10 sentinels (`_liftListOfErrorContext` in `JS_RUNTIME`, both stubs gone in emit-arm sentinels, both arm replacements present in emit-arm sentinels). Same idiom as `p3_c8_runtime_fixup_9_predecessor_arcs_hold` at `src/emit/mod.rs:4762-4814`.

### Layer 2 (`cargo test --test roundtrip`) — no new round-trip

Suite stays at 4 passing (fixup-9 baseline: `composed_async_scalar_u32_round_trip`, `composed_async_record_pod_round_trip`, `composed_async_record_12_round_trip`, `composed_async_string_round_trip`). Fixup-10 adds no round-trip driver because no `-runtime` sibling exists for the four affected fixtures. Snapshot-only shape lock only.

**Escape hatch (BRANCH-C.temp-harness — implement-time verification, NOT committed)**: implement author writes `/tmp/fixup10-lift-err-ctx-probe.mjs`, runs once, verifies the deserialize closure returns an `ErrorContext` instance rather than throwing. Delete post-verification. This is the batch-9 sub-lesson #2 activation probe applied at implement time when the fixture is snapshot-only.

### Layer 3 (widening-lint witness — OPTIONAL)

- Fixup-9's `p3_c8_runtime_fixup_9_activation_counter_wired` at `src/emit/mod.rs:4750` locks the `globalThis.__liftFutureFallbackCount` sentinel in JS_RUNTIME. No change needed for fixup-10 — the counter fires regardless of which deserialize arm executes.

- No new widening-lint witness required for fixup-10; the arm-shape witnesses (§7 tests 1-2) provide sufficient regression coverage.

### `--features asyncify` cold-build cost mitigation (batch-7 lesson #5)

Same pre-warm strategy as fixup-9: Step 0 of implement runs `cargo build --features asyncify --test roundtrip --release` in the background before any code edits. Fixup-10's asyncify parity fence: no NEW `--features asyncify` scoped tests are added; existing fixup-9 asyncify test `composed_async_string_round_trip` under asyncify feature continues to pass unperturbed.

## §8. Fixture activation plan (per task brief §Fixture activation plan)

### Which fixtures first execute the un-thrown deserialize path?

**Fixtures 49-composed-async-error-context, 50-composed-async-stream-error-context, 51-composed-async-list-error-context, 52-composed-async-stream-list-error-context**: SNAPSHOT-ONLY. None have a `-runtime` sibling. None have a round-trip driver in `tests/roundtrip/`. Snapshot-shape lock only.

Under `cargo test --test snapshots`, only the `.mjs` emit is verified (byte-identical against `tests/expected/**/root.mjs`). The deserialize closure body is inspected as a substring but NOT executed. Consequently the fixup-10 landing does NOT prove that `_liftErrorContext(_readU32(m, ptr))` returns a correct value on real input — it proves only that the emit pattern is correctly wired.

**End-to-end activation deferral rationale**: Same as fixup-9 §2's fixture-49-runtime deferral. Producing a `-runtime` sibling for the error-context fixtures requires (a) a `[future.write]` / `[stream.write]` intrinsic that supplies a real error-context handle (either via `error-context.new` in producer WAT, or via `_hostResources.insertErrorContext`), and (b) a JS-side driver that awaits the return-position future/stream and asserts the resulting `ErrorContext` instance. Both are novel infra — defer to a `C6h-follow-4-error-context-runtime` arc parallel to C6h-follow-{1,2,3}'s shape-lock precedents.

### How do you verify the ErrorContext / LOEC deserialize closure actually returns a valid ErrorContext instance rather than throwing OR returning garbage?

Two verification paths, both required:

1. **Snapshot-shape witness (LANDED IN-ARC)**: `p3_c8_runtime_fixup_10_snapshot_no_error_context_stub` + `p3_c8_runtime_fixup_10_snapshot_no_loec_stub` (§7 tests 5-6) prove the throw stubs are gone. `p3_c8_runtime_fixup_10_elem_desc_error_context_deserialize_replaces_stub` + `p3_c8_runtime_fixup_10_elem_desc_loec_deserialize_replaces_stub` prove the replacement expressions are present.

2. **Temp-harness activation probe (IMPLEMENT-TIME, NOT COMMITTED — BRANCH-C.temp-harness)**: implement author writes a scratchpad Node driver that instantiates fixture 49-composed-async-error-context, awaits `do-work()`, and asserts:
   ```js
   const result = await exports["do-work"]();
   const value = await result;  // future<error-context> resolves
   if (!(value instanceof ErrorContext)) throw new Error("expected ErrorContext instance, got " + typeof value);
   console.log("PROBE_OK errctx.message = " + JSON.stringify(value.message));
   ```
   Run once locally, capture output, then delete the driver. This is the batch-9 sub-lesson #2 activation probe: **the design-time analysis of §6.B2 (dual-table concern) must be verified against real execution before landing**.

   If the probe surfaces `PROBE_OK errctx.message = "errctx#1"` (soft fallback), that CONFIRMS the dual-table miss described in §6.B2 — fixup-10 lands the shape as-designed, and §10 Q3's recommended default ("accept message-loss") applies. Prime fixup-11 or dedicated arc for the dual-table widening.

   If the probe surfaces `PROBE_OK errctx.message = "<producer-supplied message>"`, the dual-table concern was speculative — `_errCtxTable` and `_errCtxRefcountTable` DO cooperate under this fixture's topology (e.g., via a wac-plug shared-table pattern for error-contexts too). §10 Q3's default becomes "no further action needed".

## §9. Cascade projection (batch-9 rule — speculative defects primed for implement to probe)

**Speculative defect #14 candidate — "dual-table miss on bridged error-context handles"**: See §6.B2 + §8 BRANCH-C.temp-harness. `_liftErrorContext` reads `_errCtxTable` but bridge deposits in `_errCtxRefcountTable`. Under fixture 49-composed-async-error-context's topology, the producer's `error-context.new` handle propagates via `_bridgeErrorContext` (refcount bump on `_errCtxRefcountTable`), and the consumer's JS-side lift path may miss the entry. Soft fallback returns `new ErrorContext("errctx#" + handle)` — legal, but message-lossy.

Investigate at implement-time via BRANCH-C.temp-harness. If confirmed, defer the dual-table widening (`_liftErrorContext` probes both tables) to a dedicated arc — do NOT fix in-arc under scope-legitimate cascade shakeout because the fix touches JS_RUNTIME reference-boundary (`_errCtxRefcountTable` lives in JS_P3_WAITABLES, NOT in JS_RUNTIME — the reference from JS_RUNTIME would ReferenceError under sync-only fixtures).

**Speculative defect #15 candidate — "listPtr misalignment under producer alloc-with-align-8 pattern"**: `_liftListOfErrorContext` assumes 4-byte per-element alignment (matches `_copyListOfErrorContext`'s `dstRealloc(0, 0, 4, l * 4)` at `src/marshal.rs:1272`). If a producer somehow allocs the list body at align 8 (padding waste but structurally fine), the lift path still works — `_readU32(m, listPtr + i * 4)` is a byte-offset read, not an alignment-dependent operation. LOW RISK — no mitigation needed.

**Speculative defect #16 candidate — "sync-invariant test collision on `_liftListOfErrorContext` identifier"**: symmetric with fixup-9 §9 speculative defect #15. `_liftListOfErrorContext` is a distinctive-enough substring that collision with existing witness assertions is unlikely. Verify at implement-time via `cargo test --lib` post-widening.

## §9.5. Live-bug findings (flagged during scout, in-scope for implement to probe)

**Finding-1 (design-time discovery, MEDIUM confidence)**: The dual-table split between `_errCtxTable` (JS_RUNTIME, `:118`) and `_errCtxRefcountTable` (JS_P3_WAITABLES, `:1242`) predates fixup-10 and is a pre-existing latent inconsistency. The comment at `src/marshal.rs:1238-1240` acknowledges it: *"Distinct from _errCtxTable in JS_RUNTIME (which is refcount-less; C5a-b will migrate wrapper sites to this refcounted table)."* — the C5a-b migration has NOT happened. Fixup-10's lift arm surfaces this pre-existing inconsistency; the implement arc should verify via BRANCH-C.temp-harness whether the migration is now urgent.

**Finding-2 (potential in-tree bug, LOW confidence)**: `_liftErrorContext`'s soft fallback returns `new ErrorContext("errctx#" + handle)` — this synthesizes an ErrorContext with the handle number as message. A caller who inspects `err.message` and expects the producer-supplied string will see `"errctx#3"` instead. NOT flagged in existing test coverage. Fixup-10 does NOT fix this — it's an interaction between the pre-existing soft fallback and the new lift-path invocation, and fixing it belongs in the dedicated dual-table-migration arc. Flag surfaced here per task brief §Non-negotiables ("If your reading turns up any live bug in current emission that's germane to the doc: flag in 'Open Questions' or new '§9.5 Live-bug findings' section; do not fix in-arc").

## §10. Open questions (5-7 that unlock implement)

1. **Q1 — Inline arm body vs `JS_RUNTIME` helper for ErrorContext**: Should the ErrorContext arm emit `deserialize: (m, ptr) => _liftErrorContext(_readU32(m, ptr))` (inline expression composed over existing `_liftErrorContext`) or `deserialize: (m, ptr) => _liftErrorContextAt(m, ptr)` (calling a NEW single-purpose helper)? Design recommends INLINE — the composition is trivial (one `_readU32` + one call to existing helper) and adding a wrapper helper doubles JS_RUNTIME growth for no reuse gain. Answer: **DEFAULT inline** (`_liftErrorContext(_readU32(m, ptr))`).

2. **Q2 — Insertion location for `_liftListOfErrorContext` helper**: Insert immediately after `_liftString` at `:~368` (cohabits with fixup-9's lift-cluster) OR immediately after `_copyListOfErrorContext` at `:~1277` (mirrors the "lift adjacent to copy-cousin" pattern fixup-9 established for `_liftListOfHandleStringTuple`)? Answer: **DEFAULT `:~1277`** (adjacent to copy-cousin) — matches fixup-9's precedent for `_liftListOfHandleStringTuple` at `:461` living immediately after `_copyListOfHandleStringTuple` at `:427`.

3. **Q3 — Dual-table lift semantics for ErrorContext**: `_liftErrorContext` reads `_errCtxTable` (JS_RUNTIME, refcount-less) but `_bridgeErrorContext` deposits refcount entries in `_errCtxRefcountTable` (JS_P3_WAITABLES). Under fixture 49-composed-async-error-context's cross-scope pump topology, a bridged handle may miss `_errCtxTable` → soft fallback returns `new ErrorContext("errctx#" + handle)` (message-lossy). Should fixup-10 widen `_liftErrorContext` to also probe `_errCtxRefcountTable`? **PROBLEM**: `_liftErrorContext` is in JS_RUNTIME, `_errCtxRefcountTable` is in JS_P3_WAITABLES — sync fixtures don't emit the latter, so a cross-const reference would ReferenceError. Answer: **DEFAULT: DO NOT widen in-arc**. Land fixup-10 with the inline arm as designed (message-loss accepted); defer dual-table migration to a dedicated arc that first hoists `_errCtxRefcountTable` semantics OR gates the widening on `typeof _errCtxRefcountTable !== "undefined"` (which is legal JS but ugly). BRANCH-C.temp-harness verifies whether message-loss actually occurs under fixture 49 — if it does NOT occur (the two tables cooperate via a shared-table pattern we haven't traced), this Q resolves as "no further action needed" and closes.

4. **Q4 — Should fixup-10 add a permanent activation counter for the ErrorContext / LOEC deserialize paths (parallel to fixup-9's `__liftFutureFallbackCount`)?** Since NO round-trip driver activates these arms in-arc, a counter would never fire under `cargo test`. Answer: **DEFAULT: NO**. Fixup-9's `__liftFutureFallbackCount` at `src/marshal.rs:197` already fires ≥1 time whenever ANY bridged-endpoint lift executes — the counter is not per-arm. Adding a per-arm counter (`__liftErrorContextInvocationCount`) is speculative until a `-runtime` sibling exists to activate it. Defer to the C6h-follow-4 arc that authors the error-context runtime fixture.

5. **Q5 — Snapshot delta projection: is 51 files correct?** Per `[[snapshot-delta-projection-flaw]]` corrected method: `rg -l 'function _translateHandle' tests/expected -g '*.mjs' | wc -l` = **51 files** (verified at baseline `991c3b7`). Fixup-10 adds one JS_RUNTIME helper (~22 lines naïve estimate); applying the 2.5x ceiling multiplier → ~55 lines/file worst-case; realistic average ~35-40 lines/file. Total projected: **51 files, ~1800-2000 net snapshot lines added** (helper insertion) + ~8 lines net (arm-body replacements at 4 fixtures × 2 sites × ~1-line delta). Answer: **51 files, ~1800-2050 net snapshot lines**. Confidence: file count HIGH (grep-verified against `[[snapshot-delta-projection-flaw]]`'s method); per-file line delta MEDIUM (banner formatting varies). Verify at implement-time via `git diff main..HEAD -- tests/expected/ --stat | tail -1` and LOG the actual vs projection in the implement commit body per `[[snapshot-delta-projection-flaw]]` rule #4.

6. **Q6 — Piggyback consolidation (`deserialize_expr_for_prim` factory)**: same rationale as fixup-9 Q6. After fixup-10 lands, `element_descriptor_pair_for_prim` has 10 non-throw-stub `deserialize` arm expressions (6 scalar + 2 RecordPod-uniform + 2 fixup-9-added + 2 fixup-10-added) and ~11 throw-stub arms. Consolidation via a helper is now feasible with meaningful reuse. Answer: **DEFAULT: DEFER to a separate `C8-consolidate-deserialize-arm` arc**. Reason: fixup-10 scope is already 2-arm-body + 1-helper + 7-witness. Adding an arm-body factor pattern touches every arm and expands the fence surface. Consolidation is a Layer-1-only refactor with zero snapshot delta — perfect for a small standalone arc.

7. **Q7 — Should the `_liftListOfErrorContext` helper handle `listLen === 0` specially?** Current design: `new Array(0)` is legal and returns an empty array — the loop body doesn't execute. Symmetric with `_liftListOfHandleStringTuple` (fixup-9) which does NOT have a `listLen === 0` guard. Adding a guard is defensive-only, +2 lines. Answer: **DEFAULT: NO explicit guard**. Empty-list handling is correct-by-construction (`new Array(0)` + for-loop with `i < 0` fails immediately). Consistency with fixup-9 wins.

## §11. Snapshot delta projection (summary — batch-9 corollary applied; `[[snapshot-delta-projection-flaw]]` cited)

**Corrected sizing method per `[[snapshot-delta-projection-flaw]]`**:

- **JS_RUNTIME-embedding fixture count (HIGH confidence)**: `rg -l 'function _translateHandle' tests/expected -g '*.mjs' | wc -l` = **51 files** at baseline `991c3b7`. This is DISTINCT from total `.mjs` count (71) — 20 files use a byte-frame codec that does not embed JS_RUNTIME.

- **Per-file line delta (MEDIUM confidence)**: helper body ~9 lines + comment banner ~13 lines = ~22 lines naïve. Applying the 2.5x multiplier from `[[snapshot-delta-projection-flaw]]` ceiling rule → ~55 lines/file worst-case. Realistic average: ~35-40 lines/file (no permanent instrumentation to add this arc; fixup-9's Q4 counter already landed at `src/marshal.rs:197`, so no counter delta).

- **Emit-arm delta reach**: 4 fixtures (49-composed-async-error-context, 50-composed-async-stream-error-context, 51-composed-async-list-error-context, 52-composed-async-stream-list-error-context) pick up per-arm body replacements at their existing emit sites (2 sites × 4 fixtures = 8 arm-body 1-line replacements). Combined with JS_RUNTIME delta, these 4 fixtures are the "large delta" fixtures (~38-45 lines net each). The other 47 fixtures are "small delta" (~35-40 lines net — JS_RUNTIME widening only).

- **Total projected snapshot rebless**: **51 files, ~1800-2050 net snapshot lines added**. Confidence: file count HIGH (grep-verified); per-file line delta MEDIUM (banner formatting variability).

- **Post-implement verification (per `[[snapshot-delta-projection-flaw]]` rule #4)**: implement commit body MUST log actual vs projection so the projection method improves over time. Command: `git diff main..HEAD -- tests/expected/ --stat | tail -1` and record file count + line delta.

- **Cite in commit body**: reference `[[snapshot-delta-projection-flaw]]` explicitly per the memory's rule #4.

## §12. Acceptance

Every fixup-10 fence is landing-gate:

1. **BRANCH-A landing acceptance**:
   - `tests/expected/49-composed-async-error-context/root.mjs:~2204` and `:~2254` emit `deserialize: (m, ptr) => _liftErrorContext(_readU32(m, ptr))` (replaces stub).
   - `tests/expected/50-composed-async-stream-error-context/root.mjs:~2204` and `:~2254` emit the same.
   - `tests/expected/51-composed-async-list-error-context/root.mjs:~2221` and `:~2271` emit `deserialize: (m, ptr) => _liftListOfErrorContext(m, ptr)` (replaces stub).
   - `tests/expected/52-composed-async-stream-list-error-context/root.mjs:~2221` and `:~2271` emit the same.
   - Both stubs gone from ALL 4 affected fixture snapshots: `rg -c "unhandled ErrorContext at fixup-8" tests/expected/ == 0` AND `rg -c "unhandled ListOfErrorContext at fixup-8" tests/expected/ == 0`.
   - `crate::marshal::JS_RUNTIME` contains `function _liftListOfErrorContext(m, ptr) {`.
   - Every fixup-{1..9} witness continues to pass (`p3_c8_runtime_fixup_10_predecessor_arcs_hold`).
   - `cargo test --test roundtrip 2>&1 | rg 'test result: ok\. 4 passed'` — fixup-9 fixture-48 round-trip continues green.

2. **Cascade-hold acceptance**:
   - `cargo test --lib p3_c8_runtime_fixup_1_ p3_c8_runtime_fixup_2_ p3_c8_runtime_fixup_3_ p3_c8_runtime_fixup_4_ p3_c8_runtime_fixup_5_ p3_c8_runtime_fixup_6_ p3_c8_runtime_fixup_7_ p3_c8_runtime_fixup_8_ p3_c8_runtime_fixup_9_ p3_c8_runtime_fixup_10_ 2>&1 | rg 'test result: ok\.'` count matches or exceeds pre-arc baseline.

3. **Snapshot rebless acceptance**:
   - `git diff main..HEAD -- tests/expected/ --stat | tail -1` shows ~51 files changed, ~1800-2050 lines net insertion (log actual for memory-system feedback per `[[snapshot-delta-projection-flaw]]` rule #4).
   - `find tests/expected -name '*.mjs' | xargs rg -l '_liftListOfErrorContext'` returns exactly 51 files (matches JS_RUNTIME-embedder count).

4. **Fixup-9-invariant acceptance**:
   - `__liftFutureFallbackCount` sentinel at `src/marshal.rs:197` unchanged.
   - `_liftString` / `_liftListOfHandleStringTuple` bodies unchanged.
   - `composed_async_string_round_trip` still passes (`ROUNDTRIP_OK hello`).

## §13. Piggyback / atomicity discipline

Land BRANCH-A + BRANCH-D1 (predecessor-chain extension) + BRANCH-D3 (snapshot no-stub lints) atomically per commit. BRANCH-D2 (dual-table widening of `_liftErrorContext`) DEFER — its blocker is the `_errCtxRefcountTable` cross-const reference (JS_RUNTIME can't see JS_P3_WAITABLES). BRANCH-F (consolidation) DEFER to a separate arc. If BRANCH-C.temp-harness surfaces a NEW defect (defect #14 signature), fix in-arc under cascade-shakeout discipline per fixup-8 sub-lesson #3 IF the fix is bounded; else defer to fixup-11 and land BRANCH-A + BRANCH-D unchanged (do NOT block the shape-lock landing on a downstream infra concern).

## §14. Reference cross-links

- `docs/design-async-phase-c8-runtime-fixup-9.md` — immediate precedent. Fixup-10 inherits fixup-9's Touch-point B pattern (add `_lift*` helper to JS_RUNTIME + replace throw-stub arm with call to helper) and adds one more helper + two more arm replacements.
- `docs/design-async-phase-c8-runtime-fixup-8.md` — cascade parent (introduced the fallback path fixup-9/10 populate).
- `docs/design-async-phase-c6h-error-context-bridge.md` — precedent for `_bridgeErrorContext` + `_errCtxRefcountTable` + `_liftErrorContext` semantics. Fixup-10's ErrorContext arm consumes the `_liftErrorContext` helper this arc introduced.
- `docs/design-async-phase-c6h-follow-1-stream-error-context.md` — precedent for the snapshot-only landing pattern (fixture 50 shape-lock without runtime driver). Fixup-10 lands 4 more snapshot-only shape locks via the same discipline.
- `docs/design-async-phase-c6h-follow-2-list-error-context.md` — precedent for `_copyListOfErrorContext` (fixup-10's design cousin `_liftListOfErrorContext` mirrors this helper's per-element walk).
- `docs/design-async-phase-c6h-follow-3-stream-list-error-context.md` — precedent for stream-endpoint variant landing snapshot-only. Fixup-10 covers the same fixture family (52-composed-async-stream-list-error-context).
- `~/.claude/projects/-Users-zacharywhitley-git-wit-js-bindgen/memory/batch-9-scope-drift-latent-defect-cascade.md` — batch-9 fallback-path activation probe rule applied at §5.B-series (design-time B-series analysis) and §8 (BRANCH-C.temp-harness implement-time probe when fixture is snapshot-only).
- `~/.claude/projects/-Users-zacharywhitley-git-wit-js-bindgen/memory/snapshot-delta-projection-flaw.md` — corrected snapshot-delta projection method applied throughout §6.F3, §10 Q5, and §11. File count via `_translateHandle` grep = 51; per-file line delta multiplied by 2.5x ceiling per the memory's rule.
- `~/.claude/projects/-Users-zacharywhitley-git-wit-js-bindgen/memory/batch-7-design-oversights.md` — batch-7 elemDesc field enumeration + WL-B prefix-overlap lessons applied at §4.5 (verified in-tree enumeration) and §6.G-series (WL-B interaction verification).
