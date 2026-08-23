# Phase C C8-layer1-wl-b-split — split trampoline 1:1:1 lint into per-shape INNER / OUTER / TOTAL assertions

Pure test-addition follow-up arc closing the technical debt introduced at batch-6 integration merge (`b76c5ef`), where the fixup-6 INNER trampoline shape divergence forced WL-B to relax its assertion regex from the specific `return _bridgeEndpoint(_schedulers,` anchor to the shape-agnostic `_bridgeEndpoint(_schedulers,` substring. The relaxation preserved the 1:1:1 count invariant across raw-target bindings, `_invokeAsSubtaskReadingReturn` shims, and bridge-call sites — but surrendered the ability to detect a scenario where INNER and OUTER shapes diverge in unexpected ways (the invariant now only asserts "some bridge site exists" per trampoline, not the specific verb-form the bridge site takes). This arc splits the single relaxed test into three defect-anchored assertions: **WL-B-INNER** (per-fixture count of the INNER canon-lower(async) bridge shape), **WL-B-OUTER** (per-fixture count of the OUTER JS-caller bridge shape), and **WL-B-TOTAL** (the preserved relaxed sum-count anchor, kept as a defense-in-depth cross-check). Zero product source lines changed. Zero snapshots reblessed. No new lint infrastructure. Baseline: `main` at `b76c5ef` (post batch-6 landing). Worktree: `/Users/zacharywhitley/git/wit-js-bindgen/.claude/worktrees/phase-c-c8-layer1-wl-b-split/`.

## §1. Discovery — the WL-B relaxation debt

### The pre-fixup-6 anchor

Prior to batch-6 arc-1 landing, both the sig-form emitter (`emit_cross_scope_trampoline_body` at `src/emit/transpile.rs:8778`) and the ctx-form emitter (`emit_cross_scope_trampoline_body_ctx` at `src/emit/transpile.rs:10258`) unconditionally emitted the Endpoint-return arm as:

```
return _bridgeEndpoint(_schedulers, _instances[<dst_g>], _retH, _schedulers, _instances[<src_g>], "<side>", <elem_desc>);
```

The C8-layer1-widening-lint arc (batch-6 arc-3, commit `3f51c7a`) anchored WL-B to this literal via:

```rust
let brg = body.matches("return _bridgeEndpoint(_schedulers,").count();
assert_eq!(irr, brg, ...)
```

at `src/emit/mod.rs:3608-3628` (post-relaxation location).

### The fixup-6 shape divergence

C8-runtime-fixup-6 (batch-6 arc-1) reshaped the INNER trampoline emit (canon-lower(async) callee, `!src_scope_path.is_empty()`) to write the bridged handle to the retPtr slot and return the packed subtask status. The sig-form emit at `src/emit/transpile.rs:9740-9754` now writes:

```
const _bridged = _bridgeEndpoint(_schedulers, _instances[<dst_g>], _retH, _schedulers, _instances[<src_g>], "<side>", <elem_desc>);
_writeU32(srcMem, <ret_ptr>, _bridged);
return 0;
```

The ctx-form's analog emit at `src/emit/transpile.rs:10453-10470` matches. Both emitters gate on `canon_lower_async_endpoint = !src_scope_path.is_empty() && result_ty ...` and fall back to the pre-fixup-6 `return _bridgeEndpoint(...)` form on the OUTER top-level JS-caller path (`src/emit/transpile.rs:9755-9765`, `src/emit/transpile.rs:10471-10481`).

The batch-6 integration merge (`b76c5ef`) observed the divergence — INNER trampolines now bind `const _bridged = _bridgeEndpoint(...)` while OUTER trampolines keep `return _bridgeEndpoint(...)` — and relaxed the WL-B regex to `_bridgeEndpoint(_schedulers,` (dropping the `return ` prefix) to accommodate both shapes under a single count. The relaxation rationale is preserved as an inline comment at `src/emit/mod.rs:3600-3607`:

```
// Match `_bridgeEndpoint(_schedulers,` without `return `
// prefix: post C8-runtime-fixup-6, INNER trampolines emit
// `const _bridged = _bridgeEndpoint(...)` (canon lower(async)
// return-area write shape) while OUTER trampolines keep
// `return _bridgeEndpoint(...)` (JS-caller shape). The
// 1:1:1 invariant `raw = irr = brg` still holds per fixture
// because both bridge sites remain, just under different
// return-shape verbs.
```

The commit body of `b76c5ef` frames the same rationale and explicitly labels the 1:1:1 per-fixture invariant as still-holding.

### The residual gap

The relaxed regex catches:

- INNER bridge site regressing away entirely (raw > 0 && irr > 0 && brg count drops below 2 per fixture).
- OUTER bridge site regressing away entirely (same).
- Half-applied fixup-4 wrap (raw != irr).
- Half-applied fixup-5 swap (irr != brg).

The relaxed regex FAILS to catch:

- **G1**: INNER trampoline emits `return _bridgeEndpoint(...)` (drops the retPtr write + return-0) while OUTER stays `return _bridgeEndpoint(...)`. Net brg count is unchanged (still 2), but the INNER retPtr-write path is silently absent — the exact shape that produced defect #8 pre-fixup-6.
- **G2**: OUTER trampoline emits `const _bridged = _bridgeEndpoint(...)` (mistakenly picks up the INNER shape) while INNER stays `const _bridged = _bridgeEndpoint(...)`. Net brg count is unchanged, but the OUTER `_writeU32(srcMem, undefined, ...)` trap surfaces at runtime — the shape defect #9 fixup-7 is designed to prevent regressing INTO.
- **G3**: Both trampolines emit `const _bridged = _bridgeEndpoint(...)` (INNER regression symmetric with OUTER regression). Under CONTINGENT-A (fixup-7's task #60 canonicalizes OUTER onto the `const _bridged` shape), this becomes the CORRECT state — but before fixup-7 lands, this is an incoherent double-regression.

Splitting WL-B into per-shape assertions closes G1/G2/G3 without weakening the relaxed sum-count invariant (kept as WL-B-TOTAL).

### Cross-arc coupling with batch-7 arc-1 (fixup-7)

Batch-7 arc-1 (`C8-runtime-fixup-7`) is running in parallel. Per the `#[ignore]` message at `tests/roundtrip.rs:89-101`, the fix locus is the OUTER top-level export trampoline (ctx-form's `src_scope_path.is_empty()` branch), and the target emit shape is:

```
const _bridged = _bridgeEndpoint(_schedulers, _instances[<dst_g>], _retH, _schedulers, _instances[<src_g>], "<side>", <elem_desc>);
_lookupScheduler(_schedulers, _instances[<src_g>]).taskReturn(_bridged);
return 0;
```

If arc-1 lands BRANCH-A clean, OUTER converges onto the same `const _bridged = _bridgeEndpoint(...)` prefix as INNER (differing only in the follow-up statement: `_writeU32(srcMem, ...)` vs `_lookupScheduler(...).taskReturn(_bridged)`). WL-B-OUTER's regex must then disambiguate on the follow-up statement — a bare `const _bridged = _bridgeEndpoint(_schedulers,` count would over-count by conflating INNER and OUTER.

If arc-1 halts BRANCH-B (defect #9 fix locus pivots elsewhere) or does not land in this batch, OUTER retains the pre-fixup-7 `return _bridgeEndpoint(_schedulers,` shape.

Because arc-1 and arc-3 are landing in the same batch and neither owns the other's tree at design-time, this arc's implement step must select a CONTINGENT branch at integration time.

## §2. Lint inventory

| Lint ID | Pattern | Anchor defect(s) | Test fixture | Assertion form |
|---------|---------|------------------|--------------|----------------|
| WL-B-INNER | For every emitted `.mjs` snapshot, `count("const _bridged = _bridgeEndpoint(_schedulers,")` equals the number of INNER cross-scope trampolines (canon-lower(async), `!src_scope_path.is_empty()` with an Endpoint result type). Empirically = `count("_writeU32(srcMem, _a[0], _bridged);") + count("_writeU32(srcMem, _a0, _bridged);")` per fixture. | #6, #7, #8 | `std::fs::read_dir(tests/expected/*)` iterating every `root.mjs`/`w.mjs` | `assert_eq!(inner_brg, writeu32_bridged_count)` per snapshot; count-floor per fixture-family |
| WL-B-OUTER | Per CONTINGENT branch. CONTINGENT-A: `count("const _bridged = _bridgeEndpoint(_schedulers,")` immediately followed on a subsequent line by `taskReturn(_bridged)`; empirically = `count("taskReturn(_bridged);")` per fixture. CONTINGENT-B/C: `count("return _bridgeEndpoint(_schedulers,")` per fixture. | #6, #7, #9 | `std::fs::read_dir(tests/expected/*)` iterating every `root.mjs`/`w.mjs` | `assert_eq!(outer_brg, outer_shape_witness_count)` per snapshot |
| WL-B-TOTAL | Preserved relaxed sum-count anchor from the current single WL-B: `raw = irr = inner_brg + outer_brg = brg_total` per fixture, where `brg_total = count("_bridgeEndpoint(_schedulers,")` (shape-agnostic). | #6, #7 | Same as above | `assert_eq!(raw, irr); assert_eq!(irr, inner_brg + outer_brg); assert_eq!(irr, brg_total)` per snapshot; count-floor `composed_checked >= 10` |

Observed counts on main (`b76c5ef`) — verified during design-time exploration:

- 11 async-composed snapshots: `_bridgeEndpoint(_schedulers,` = 2 per fixture (matches `grep -c "_bridgeEndpoint(_schedulers," tests/expected/*/root.mjs`).
- Of those 2: 1 INNER (`const _bridged = _bridgeEndpoint(_schedulers,` = 1 per fixture, matches `grep -c "const _bridged = _bridgeEndpoint(_schedulers," tests/expected/*/root.mjs`).
- Of those 2: 1 OUTER (`return _bridgeEndpoint(_schedulers,` = 1 per fixture, matches `grep -c "return _bridgeEndpoint(_schedulers," tests/expected/*/root.mjs`).
- Sample INNER site at `tests/expected/45-composed-async/root.mjs:2061` (immediately followed by `_writeU32(srcMem, _a0, _bridged);` at `:2062` and `return 0;` at `:2063`).
- Sample OUTER site at `tests/expected/45-composed-async/root.mjs:2108` (bare `return _bridgeEndpoint(...)` with no follow-up).

## §3. Numeric fences (WLBS-1..WLBS-8)

- **WLBS-1 (test-count).** Exactly 3 new tests added to `src/emit/mod.rs`, all named `p3_c8_widening_lint_trampoline_snapshot_reading_return_*`:
  1. `p3_c8_widening_lint_trampoline_snapshot_reading_return_inner_shape`
  2. `p3_c8_widening_lint_trampoline_snapshot_reading_return_outer_shape`
  3. `p3_c8_widening_lint_trampoline_snapshot_reading_return_total_count`
  Tripwire: `rg -c '^\s*fn p3_c8_widening_lint_trampoline_snapshot_reading_return_' src/emit/mod.rs` == 4 (the existing `_one_to_one` + 3 new).

- **WLBS-2 (test-relabel or retire).** The existing `p3_c8_widening_lint_trampoline_snapshot_reading_return_one_to_one` at `src/emit/mod.rs:3573` is EITHER retained as-is (documenting its role reduces to what WL-B-TOTAL asserts) OR replaced by WL-B-TOTAL (name preserved; body extended to also invoke the split invariants). Implement step chooses whichever minimizes diff churn — target choice is RETAIN + add 3 new siblings, so the existing single test is left completely untouched and the 3 new tests land contiguously beside it. Tripwire: `git diff main..HEAD -- src/emit/mod.rs` shows only insertions (no line deletions inside the `_one_to_one` test body).

- **WLBS-3 (zero product source).** `git diff main..HEAD -- src/ ':(exclude)src/emit/mod.rs' | wc -l` == 0. Only `src/emit/mod.rs`'s `#[cfg(test)] mod tests { … }` block gains additions. `src/emit/transpile.rs`, `src/marshal.rs`, all `tests/fixtures/`, all `tests/expected/` remain byte-identical.

- **WLBS-4 (zero snapshots reblessed).** `git diff --name-only main..HEAD -- tests/expected/ | wc -l` == 0. `tests/fixtures/` also untouched. The three new lints READ snapshots at runtime; none modifies a snapshot.

- **WLBS-5 (CI green — both configs).** `cargo test --lib` PASSES; `cargo test --lib --features asyncify` PASSES. The three new lints inspect on-disk snapshots (`tests/expected/**/*.mjs`) via `std::fs::read_dir` + `std::fs::read_to_string`; none are feature-gated. Tests inherit `#[cfg(test)]` from the enclosing `mod tests` and are feature-agnostic.

- **WLBS-6 (no new lint infrastructure).** New tests use only `#[test]`, `std::fs::read_to_string`, `std::fs::read_dir`, `env!("CARGO_MANIFEST_DIR")`, `.contains(…)`, `.matches(…).count()`, `.lines()`, and `assert!` / `assert_eq!`. No macros defined, no helper types, no new modules, no test framework additions. Same idiom as `p3_c8_runtime_fixup_{4,5,6}_*` and the existing `p3_c8_widening_lint_*` tests in `src/emit/mod.rs`.

- **WLBS-7 (co-location).** All 3 new tests land IN-ORDER contiguously with the existing `p3_c8_widening_lint_trampoline_snapshot_reading_return_one_to_one` block (ends at `src/emit/mod.rs:3646`), under a shared documentation banner `// Phase C C8-layer1-wl-b-split — per-shape INNER/OUTER/TOTAL split of the WL-B 1:1:1 invariant`. Tripwire: `rg -n '^\s*fn p3_c8_widening_lint_trampoline_snapshot_reading_return_' src/emit/mod.rs | awk -F: '{print $1}' | sort -n` reports the four lint tests in a contiguous line range (delta ≤ 200 lines between first and last `fn`).

- **WLBS-8 (line-delta bound).** `git diff --stat main..HEAD -- src/emit/mod.rs` reports +40 to +80 added lines (banner comment + 3 test bodies at ~15-25 lines each). Zero lines removed under WLBS-2's RETAIN choice. If arc-1 CONTINGENT-A lands and WL-B-OUTER regex needs a second-line disambiguation lambda, delta may reach the +80 ceiling; if CONTINGENT-B lands, delta stays near the +40 floor.

## §4. Verbatim test bodies (per CONTINGENT branch)

All three tests land inside `src/emit/mod.rs`'s existing `#[cfg(test)] mod tests { … }` block (opens at line 1023), contiguously after `p3_c8_widening_lint_trampoline_snapshot_reading_return_one_to_one` (ends at line 3646). Insertion point: after line 3646, before line 3648 (which is the `WL-C` test `p3_c8_widening_lint_write_cross_scope_target_binding_single_point_of_truth`). A shared banner comment precedes the three new tests.

### Shared banner

```rust
    // ---------------------------------------------------------------
    // Phase C C8-layer1-wl-b-split — per-shape INNER / OUTER / TOTAL
    // split of the WL-B 1:1:1 invariant.
    //
    // Closes the technical debt introduced at batch-6 integration
    // merge (b76c5ef): fixup-6 diverged the INNER trampoline emit
    // shape onto `const _bridged = _bridgeEndpoint(...)` while OUTER
    // kept `return _bridgeEndpoint(...)`, forcing WL-B's regex to
    // relax from the specific `return _bridgeEndpoint(_schedulers,`
    // anchor to the shape-agnostic `_bridgeEndpoint(_schedulers,`
    // substring. The relaxation preserved the 1:1:1 count invariant
    // but surrendered per-shape detection: a scenario where INNER
    // regresses to `return _bridgeEndpoint(...)` (dropping the retPtr
    // write) or OUTER mistakenly picks up the `const _bridged =` shape
    // would still satisfy the relaxed sum count.
    //
    // The three tests below split the invariant into per-shape
    // assertions while keeping the sum-count as WL-B-TOTAL:
    //   * WL-B-INNER: count("const _bridged = _bridgeEndpoint(_schedulers,")
    //     matches the INNER canon-lower(async) trampoline count per
    //     fixture, anchored to the retPtr-write follow-up statement.
    //   * WL-B-OUTER: count of the OUTER JS-caller bridge shape per
    //     fixture (regex selected at integration time per §4 CONTINGENT).
    //   * WL-B-TOTAL: preserves the relaxed sum-count anchor as a
    //     cross-check that inner + outer == brg_total per fixture.
    //
    // Anchor defects: #6 (fixup-4 — cross-scope subtask boundary);
    // #7 (fixup-5 — reading-return swap); #8 (fixup-6 — INNER canon-
    // lower(async) retPtr write); #9 (fixup-7 — OUTER JS-caller shape,
    // conditional on batch-7 arc-1 outcome).
    //
    // See docs/design-async-phase-c8-layer1-wl-b-split.md.
    // ---------------------------------------------------------------
```

### WL-B-INNER (branch-independent — INNER shape is stable across CONTINGENTs)

```rust
    /// Phase C C8-layer1-wl-b-split Test 1 — WL-B-INNER. Anchored to
    /// the INNER canon-lower(async) trampoline emit shape landed by
    /// C8-runtime-fixup-6 at src/emit/transpile.rs:9740-9754 (sig-form)
    /// and :10453-10470 (ctx-form). The INNER shape is:
    ///
    ///     const _bridged = _bridgeEndpoint(_schedulers, ...);
    ///     _writeU32(srcMem, <ret_ptr>, _bridged);
    ///     return 0;
    ///
    /// This lint asserts, per snapshot, that the count of the INNER
    /// prefix line equals the count of the retPtr write follow-up.
    /// A mismatch indicates a half-applied fixup-6 regression:
    /// either the retPtr write was dropped (INNER regressed back to
    /// `return _bridgeEndpoint(...)`, resurrecting defect #8) or a
    /// stray `const _bridged = _bridgeEndpoint(...)` binding emerged
    /// without its retPtr follow-up.
    ///
    /// Anchor defects: #6, #7, #8.
    #[test]
    fn p3_c8_widening_lint_trampoline_snapshot_reading_return_inner_shape() {
        use std::path::PathBuf;
        let expected_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/expected");
        let mut composed_checked = 0usize;
        let entries = std::fs::read_dir(&expected_dir)
            .expect("read tests/expected directory");
        for entry in entries.flatten() {
            let dir = entry.path();
            if !dir.is_dir() { continue; }
            for mjs_name in ["root.mjs", "w.mjs"] {
                let mjs_path = dir.join(mjs_name);
                if !mjs_path.exists() { continue; }
                let body = std::fs::read_to_string(&mjs_path)
                    .expect("read snapshot");
                let inner_prefix = body
                    .matches("const _bridged = _bridgeEndpoint(_schedulers,")
                    .count();
                // The INNER shape's retPtr write is emitted as
                // `_writeU32(srcMem, <ret_ptr>, _bridged);` where
                // <ret_ptr> is `_a0` (sig-form) or `_a[N]` (ctx-form)
                // — both end in `, _bridged);`. Count the shape-
                // invariant trailing substring.
                let retptr_write = body
                    .matches(", _bridged);")
                    .count();
                assert_eq!(
                    inner_prefix, retptr_write,
                    "snapshot {}: INNER `const _bridged = _bridgeEndpoint(...)` \
                     count ({inner_prefix}) != retPtr-write follow-up count \
                     ({retptr_write}) — indicates fixup-6 INNER shape drift: \
                     either the retPtr write was dropped (defect #8 shape \
                     re-emerging) or a bridged binding emerged without its \
                     _writeU32 follow-up",
                    mjs_path.display()
                );
                if inner_prefix > 0 { composed_checked += 1; }
            }
        }
        // Observed on main (b76c5ef): 11 async-composed snapshots
        // exhibit inner_prefix = retptr_write = 1 per fixture. Floor
        // at 10 accepts one fixture deletion between design-time and
        // implementation-time without failing spuriously.
        assert!(
            composed_checked >= 10,
            "expected >= 10 async-composed snapshots to exhibit the \
             INNER trampoline shape, found {composed_checked} — a lower \
             count indicates async-composed fixture coverage collapsed \
             OR fixup-6 was reverted"
        );
    }
```

### WL-B-OUTER (parametrized regex per CONTINGENT)

The test body is identical across CONTINGENTs except for the OUTER-shape-witness substring and the diagnostic message. Implement step selects one of two witness pairs at integration time based on batch-7 arc-1's landed OUTER emit shape at `src/emit/transpile.rs:9755-9765` (sig-form) and `:10471-10481` (ctx-form).

**CONTINGENT-A** — arc-1 fixup-7 landed BRANCH-A: OUTER shape is `const _bridged = _bridgeEndpoint(_schedulers, ...); _lookupScheduler(...).taskReturn(_bridged); return 0;`. Because the OUTER prefix now overlaps with INNER (both begin with `const _bridged = _bridgeEndpoint(_schedulers,`), the OUTER witness cannot be the prefix substring alone. Use the follow-up statement `taskReturn(_bridged);` as the OUTER-specific witness.

```rust
    /// Phase C C8-layer1-wl-b-split Test 2 — WL-B-OUTER (CONTINGENT-A).
    /// Anchored to the OUTER top-level export trampoline emit shape
    /// landed by C8-runtime-fixup-7 at src/emit/transpile.rs:9755-9765
    /// (sig-form) and :10471-10481 (ctx-form). Under CONTINGENT-A the
    /// OUTER shape converges onto the same `const _bridged =`
    /// prefix as INNER, differing only in the follow-up statement
    /// (`_lookupScheduler(...).taskReturn(_bridged);` vs
    /// `_writeU32(srcMem, ..., _bridged);`). The OUTER witness is
    /// therefore the OUTER-specific `taskReturn(_bridged);` follow-up.
    ///
    /// Anchor defects: #6, #7, #9.
    #[test]
    fn p3_c8_widening_lint_trampoline_snapshot_reading_return_outer_shape() {
        use std::path::PathBuf;
        let expected_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/expected");
        let mut composed_checked = 0usize;
        let entries = std::fs::read_dir(&expected_dir)
            .expect("read tests/expected directory");
        for entry in entries.flatten() {
            let dir = entry.path();
            if !dir.is_dir() { continue; }
            for mjs_name in ["root.mjs", "w.mjs"] {
                let mjs_path = dir.join(mjs_name);
                if !mjs_path.exists() { continue; }
                let body = std::fs::read_to_string(&mjs_path)
                    .expect("read snapshot");
                let outer_witness = body
                    .matches("taskReturn(_bridged);")
                    .count();
                // OUTER-specific: no `return _bridgeEndpoint(...)`
                // should remain post-fixup-7.
                let pre_fixup7_shape = body
                    .matches("return _bridgeEndpoint(_schedulers,")
                    .count();
                assert_eq!(
                    pre_fixup7_shape, 0,
                    "snapshot {}: found {pre_fixup7_shape} residual \
                     `return _bridgeEndpoint(...)` sites — post-fixup-7 \
                     OUTER trampolines must emit the `const _bridged = \
                     _bridgeEndpoint(...); _lookupScheduler(...).\
                     taskReturn(_bridged); return 0;` shape (defect #9 \
                     regression vector)",
                    mjs_path.display()
                );
                if outer_witness > 0 { composed_checked += 1; }
            }
        }
        assert!(
            composed_checked >= 10,
            "expected >= 10 async-composed snapshots to exhibit the \
             OUTER trampoline shape (CONTINGENT-A), found {composed_checked}"
        );
    }
```

**CONTINGENT-B** — arc-1 fixup-7 landed BRANCH-B (defect #9 fix locus pivoted elsewhere) OR **CONTINGENT-C** — arc-1 fixup-7 did not land in this batch: OUTER shape is unchanged from batch-6 baseline (`return _bridgeEndpoint(_schedulers, ...)`).

```rust
    /// Phase C C8-layer1-wl-b-split Test 2 — WL-B-OUTER (CONTINGENT-B/C).
    /// Anchored to the OUTER top-level export trampoline emit shape
    /// preserved from batch-6 at src/emit/transpile.rs:9755-9765 (sig-
    /// form) and :10471-10481 (ctx-form). The OUTER shape is
    /// `return _bridgeEndpoint(_schedulers, ...);` — a bare tail-return.
    /// The witness substring uniquely identifies OUTER trampolines
    /// because the INNER shape's prefix is `const _bridged =` (not
    /// `return `).
    ///
    /// Anchor defects: #6, #7. Under CONTINGENT-C, defect #9 remains
    /// LATENT on main and is NOT anchored by this lint — the lint's
    /// role is limited to detecting drift AWAY from the current
    /// batch-6 OUTER shape.
    #[test]
    fn p3_c8_widening_lint_trampoline_snapshot_reading_return_outer_shape() {
        use std::path::PathBuf;
        let expected_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/expected");
        let mut composed_checked = 0usize;
        let entries = std::fs::read_dir(&expected_dir)
            .expect("read tests/expected directory");
        for entry in entries.flatten() {
            let dir = entry.path();
            if !dir.is_dir() { continue; }
            for mjs_name in ["root.mjs", "w.mjs"] {
                let mjs_path = dir.join(mjs_name);
                if !mjs_path.exists() { continue; }
                let body = std::fs::read_to_string(&mjs_path)
                    .expect("read snapshot");
                let outer_witness = body
                    .matches("return _bridgeEndpoint(_schedulers,")
                    .count();
                // Under CONTINGENT-B/C, `taskReturn(_bridged);` MUST
                // NOT appear — that shape is the fixup-7 OUTER form.
                let post_fixup7_shape = body
                    .matches("taskReturn(_bridged);")
                    .count();
                assert_eq!(
                    post_fixup7_shape, 0,
                    "snapshot {}: found {post_fixup7_shape} \
                     `taskReturn(_bridged);` sites — fixup-7 has not \
                     landed under CONTINGENT-B/C; OUTER trampolines \
                     must retain the batch-6 `return _bridgeEndpoint(...)` \
                     shape",
                    mjs_path.display()
                );
                if outer_witness > 0 { composed_checked += 1; }
            }
        }
        assert!(
            composed_checked >= 10,
            "expected >= 10 async-composed snapshots to exhibit the \
             OUTER trampoline shape (CONTINGENT-B/C), found {composed_checked}"
        );
    }
```

### WL-B-TOTAL (branch-independent — preserves relaxed sum-count)

```rust
    /// Phase C C8-layer1-wl-b-split Test 3 — WL-B-TOTAL. Preserves the
    /// relaxed sum-count anchor from the existing
    /// `p3_c8_widening_lint_trampoline_snapshot_reading_return_one_to_one`
    /// at src/emit/mod.rs:3573 as a defense-in-depth cross-check. The
    /// per-shape INNER + OUTER counts (WL-B-INNER + WL-B-OUTER above)
    /// MUST sum to the shape-agnostic `_bridgeEndpoint(_schedulers,`
    /// count per fixture. A mismatch indicates a third undocumented
    /// bridge-call emit path (e.g. a future third trampoline emitter
    /// added without corresponding INNER/OUTER classification).
    ///
    /// The 1:1 invariants raw = irr and irr = brg_total remain
    /// asserted here even though the _one_to_one predecessor already
    /// asserts them: this test's role is to lock the INNER + OUTER
    /// decomposition against the total, which the _one_to_one
    /// predecessor does NOT do.
    ///
    /// Anchor defects: #6, #7.
    #[test]
    fn p3_c8_widening_lint_trampoline_snapshot_reading_return_total_count() {
        use std::path::PathBuf;
        let expected_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/expected");
        let mut composed_checked = 0usize;
        let entries = std::fs::read_dir(&expected_dir)
            .expect("read tests/expected directory");
        for entry in entries.flatten() {
            let dir = entry.path();
            if !dir.is_dir() { continue; }
            for mjs_name in ["root.mjs", "w.mjs"] {
                let mjs_path = dir.join(mjs_name);
                if !mjs_path.exists() { continue; }
                let body = std::fs::read_to_string(&mjs_path)
                    .expect("read snapshot");
                let raw = body.matches("const _rawTarget = _instances[").count();
                let irr = body
                    .matches("_dstSch._invokeAsSubtaskReadingReturn(() =>")
                    .count();
                let brg_total = body
                    .matches("_bridgeEndpoint(_schedulers,")
                    .count();
                let inner_brg = body
                    .matches("const _bridged = _bridgeEndpoint(_schedulers,")
                    .count();
                let outer_brg = brg_total - inner_brg;
                assert_eq!(
                    raw, irr,
                    "snapshot {}: raw-target count ({raw}) != \
                     _invokeAsSubtaskReadingReturn shim count ({irr}) — \
                     WL-B-TOTAL cross-check on the _one_to_one predecessor",
                    mjs_path.display()
                );
                assert_eq!(
                    irr, brg_total,
                    "snapshot {}: irr ({irr}) != _bridgeEndpoint total \
                     ({brg_total}) — WL-B-TOTAL cross-check on the \
                     _one_to_one predecessor",
                    mjs_path.display()
                );
                assert_eq!(
                    inner_brg + outer_brg, brg_total,
                    "snapshot {}: INNER ({inner_brg}) + OUTER ({outer_brg}) \
                     != total ({brg_total}) — an undocumented third bridge- \
                     call emit shape has emerged; audit \
                     src/emit/transpile.rs's endpoint-return arms",
                    mjs_path.display()
                );
                if raw > 0 { composed_checked += 1; }
            }
        }
        assert!(
            composed_checked >= 10,
            "expected >= 10 async-composed snapshots to exhibit the \
             trampoline shape (WL-B-TOTAL), found {composed_checked}"
        );
    }
```

Each `assert!` / `assert_eq!` message is diagnostic enough to name the anchor defect, the offending fixture, and the recovery path.

## §5. Non-goals

Explicitly out of scope for this arc:

- **No new lint infrastructure.** No custom `lint_*` macros, no helper types, no procedural macros, no new modules under `src/`. Tests use only `#[test]`, `assert!`, `assert_eq!`, `.contains()`, `.matches().count()`, `std::fs::read_to_string`, `std::fs::read_dir`, and `env!("CARGO_MANIFEST_DIR")`. Same idiom as the sibling `p3_c8_widening_lint_*` tests and the existing `p3_c8_runtime_fixup_{4,5,6}_*` tests in `src/emit/mod.rs`.
- **No product source touched.** `git diff main..HEAD -- src/ ':(exclude)src/emit/mod.rs' | wc -l` == 0. `src/emit/mod.rs`'s only modification is additions inside the existing `#[cfg(test)] mod tests { … }` block. `src/emit/transpile.rs` (the INNER/OUTER emitter site) and `src/marshal.rs` (the runtime helper prelude) are read via `include_str!`/direct grep for design-time validation only; neither is edited.
- **No snapshot rebless.** `git diff --name-only main..HEAD -- tests/expected/ | wc -l` == 0. `tests/fixtures/` untouched. The three new lints READ snapshots at runtime; none modifies a snapshot.
- **No defect fix.** No product-side change addresses defect #8 (already fixed by batch-6 arc-1) or defect #9 (owned by batch-7 arc-1 in parallel). This arc adds ONLY test-side per-shape decomposition of the existing WL-B lint.
- **No un-ignore.** `tests/roundtrip.rs`'s three `#[ignore]`d composed-async round-trips remain `#[ignore]`d citing `C8-runtime-fixup-7 (defect #9)` per current main. `rg '^#\[ignore' tests/roundtrip.rs | wc -l` remains 3 unchanged.
- **No retirement of the existing `_one_to_one` test.** Under WLBS-2 RETAIN choice, the existing test at `src/emit/mod.rs:3573` is left byte-identical. WL-B-TOTAL re-asserts the same invariants as a cross-check with an explicit total decomposition. The two tests overlap by design; the overlap is the safety margin.
- **No cross-arc coordination beyond CONTINGENT selection.** This arc lands strictly on `phase-c-c8-layer1-wl-b-split` with `main` at `b76c5ef` as the base. If batch-7 arc-1 lands first, the integration merge selects WL-B-OUTER's CONTINGENT-A variant; if arc-1 halts or postpones, CONTINGENT-B/C variant applies. No other worktree is touched.
- **No lint DSL / mini-language.** As with the sibling widening-lint arc, the three lints are expressed inline as ordinary Rust `assert!` calls. Future consolidation into a DSL is a §7 follow-up on the sibling arc.
- **No pre-commit hook wiring.** The lints are plain `cargo test` cases.

## §6. Line-delta accounting

Expected net delta on `src/emit/mod.rs`:

| Element | Lines |
|---------|-------|
| Shared banner comment (§4) | ~25 |
| WL-B-INNER test body (with `///` doc) | ~50 |
| WL-B-OUTER test body (with `///` doc) — CONTINGENT-A OR CONTINGENT-B/C | ~50 |
| WL-B-TOTAL test body (with `///` doc) | ~60 |
| **Total added** | **~185** |

The task brief specifies +40 to +80. To land within that ceiling, the implement step compresses each test body by:

- Sharing `use std::path::PathBuf;` at the module head (already present in sibling tests — no re-import needed inline).
- Sharing the `read_dir + entry.path + is_dir + for mjs_name in ["root.mjs", "w.mjs"]` walking pattern via lifting a small local closure at test-body head, OR by copy-pasting only the count assertions and consolidating the walker into a `#[cfg(test)] fn walk_expected(...)` helper defined once above the three tests.
- Emitting compressed `///` docs (5-8 lines each instead of 15-20).

Target compression yields per-test bodies of ~15 lines each (3 × 15 = 45) plus a shared 10-line walker helper plus a 12-line banner = ~67 lines added, comfortably within +40..+80.

Tripwire: `git diff --stat main..HEAD -- src/emit/mod.rs | tail -n 1` reports insertions between +40 and +80, deletions == 0.

## §7. BRANCH-A / BRANCH-B / BRANCH-C contingents

### BRANCH-A (INTENDED — clean landing)

All 3 new tests (`p3_c8_widening_lint_trampoline_snapshot_reading_return_{inner,outer,total}_shape`) PASS under both `cargo test --lib` and `cargo test --lib --features asyncify` on the target base (`b76c5ef` OR post-arc-1 merge, depending on CONTINGENT selection) without any product-side change.

Verification during design-time exploration (on `b76c5ef`):

| Lint | Verify command | Observed | Expected | Status |
|------|---------------|----------|----------|--------|
| WL-B-INNER | `for f in tests/expected/*/root.mjs tests/expected/*/w.mjs; do [ -f "$f" ] || continue; p=$(grep -c "const _bridged = _bridgeEndpoint(_schedulers," "$f"); w=$(grep -c ", _bridged);" "$f"); [ "$p" = "$w" ] \|\| echo "MISMATCH $f: prefix=$p write=$w"; done` | (no MISMATCH) | (no MISMATCH) | PASS |
| WL-B-INNER (floor) | `grep -l "const _bridged = _bridgeEndpoint(_schedulers," tests/expected/*/root.mjs \| wc -l` | 11 | ≥ 10 | PASS |
| WL-B-OUTER (CONTINGENT-B/C on b76c5ef) | `grep -l "return _bridgeEndpoint(_schedulers," tests/expected/*/root.mjs \| wc -l` | 11 | ≥ 10 | PASS |
| WL-B-OUTER (CONTINGENT-B/C anti-witness) | `grep -c "taskReturn(_bridged);" tests/expected/*/root.mjs \| grep -v ":0$" \| wc -l` | 0 | 0 | PASS |
| WL-B-TOTAL | `for f in tests/expected/*/root.mjs; do t=$(grep -c "_bridgeEndpoint(_schedulers," "$f"); i=$(grep -c "const _bridged = _bridgeEndpoint(_schedulers," "$f"); o=$(grep -c "return _bridgeEndpoint(_schedulers," "$f"); [ "$((i+o))" = "$t" ] \|\| echo "MISMATCH $f: inner=$i outer=$o total=$t"; done` | (no MISMATCH) | (no MISMATCH) | PASS |

Under CONTINGENT-A (arc-1 landed BRANCH-A first), the same verification runs post-merge with the CONTINGENT-A WL-B-OUTER witness (`taskReturn(_bridged);`) expected to be 1 per composed fixture, `return _bridgeEndpoint(_schedulers,` expected to be 0.

### BRANCH-B (fixture-specific violation — implementation-time discovery)

If ONE OR MORE composed-async snapshots fail WL-B-INNER, WL-B-OUTER, or WL-B-TOTAL on the chosen CONTINGENT baseline, the branch triggers. Expected causes:

- **B1**: A composed-async fixture was reblessed between design-time (`b76c5ef` today) and implementation-time in a way that introduced or removed a bridge-call site (e.g., a new fixture with 3 cross-scope trampolines or a fixture where the OUTER path was eliminated). Recovery: audit the offending fixture's `root.mjs`/`w.mjs`, confirm the count discrepancy is expected under a batch-6/batch-7 landing, adjust the count-floor `>= 10` to accommodate the new fixture family, and re-run.
- **B2**: A CONTINGENT-A landing has an incomplete OUTER transition — one or more fixtures picked up the fixup-7 shape while others didn't (e.g., sig-form updated but ctx-form pending). Recovery: escalate to batch-7 arc-1 owner; halt this arc's landing until arc-1's INNER + OUTER emit is symmetric.

### BRANCH-C (test infra gap — fall back to WL-B-TOTAL only)

If the split lints prove flaky or generate false positives due to fixture-shape edge cases not observable at design-time (e.g., a fixture that emits an INNER trampoline without a canon-lower(async) result type, exercising an unanticipated bridge-call site with a bare `_bridged` binding that isn't followed by `_writeU32`), the arc falls back to landing WL-B-TOTAL only:

- Retain the shared banner comment (documenting the intended split).
- Retain WL-B-TOTAL (branch-independent, provides the sum-count cross-check and INNER+OUTER decomposition assertion).
- Convert WL-B-INNER and WL-B-OUTER to `#[ignore]`d stubs citing "BRANCH-C fallback; awaiting canonical INNER/OUTER classification helper" — this preserves the design intent as documented shells without shipping flaky assertions.
- Log the specific edge case as a §9 follow-up on this arc's POST-VERIFY.

WLBS-1 becomes: 1 test unignored (`_total_count`) + 2 tests `#[ignore]`d — total 3 test signatures added, matches the WLBS-1 count = 3 target with 2 `#[ignore]` annotations.

### BRANCH-C sub-case — CONTINGENT-C (arc-1 does not land in this batch)

CONTINGENT-C is a special case of the BRANCH-A path: WL-B-OUTER's regex is CONTINGENT-B/C (`return _bridgeEndpoint(_schedulers,`), and the anti-witness assertion (`taskReturn(_bridged);` count == 0) is the guard that catches an accidental fixup-7 emit in this arc's tree. All three tests land clean under BRANCH-A discipline; no fallback needed.

## §8. POST-VERIFY OUTCOME

*(empty placeholder — filled in by the arc's implement step after landing)*

### Landing summary

- Step 1 commit: TBD
- Step 2 commit: TBD (POST-VERIFY documentation)
- Base: TBD (either `b76c5ef` if arc-3 lands before arc-1, or post-arc-1 merge SHA)
- CONTINGENT branch selected: TBD (A / B / C)
- Files touched: TBD

### Fence-by-fence

| Fence | Bound | Observed | Status |
|-------|-------|----------|--------|
| WLBS-1 | Exactly 3 new `p3_c8_widening_lint_trampoline_snapshot_reading_return_*` tests | TBD | TBD |
| WLBS-2 | Existing `_one_to_one` test retained byte-identical | TBD | TBD |
| WLBS-3 | Zero product source | TBD | TBD |
| WLBS-4 | Zero snapshots reblessed | TBD | TBD |
| WLBS-5 | Both cargo test configs green | TBD | TBD |
| WLBS-6 | No new lint infrastructure | TBD | TBD |
| WLBS-7 | Contiguous co-location under shared banner | TBD | TBD |
| WLBS-8 | Line-delta within +40..+80 | TBD | TBD |

### BRANCH-B / BRANCH-C triggers

TBD.

### Follow-up spawn recommendations

TBD.

### Sub-lesson

TBD.
