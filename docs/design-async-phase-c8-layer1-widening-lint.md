# Phase C C8-layer1-widening-lint — cross-fixture defensive shape guards anchored to the runtime-fixup cascade (#3-#7)

Pure test-addition arc. Adds four Layer-1 lint tests to `src/emit/mod.rs` that WIDEN the per-defect regression coverage currently anchored to the JS_P3_SCHEDULER prelude and to fixture 45-composed-async's snapshot into cross-fixture / cross-emitter shape guards. Every lint is anchored to a NAMED defect from the C8 runtime-fixup cascade (#3-#7) whose fix has LANDED. The two shape patterns suggested by the task brief (A: "helper call at cross-scope trampoline site includes the endpoint-handle write"; B: "canon lower(async) callee arm returns 0 packed as subtask status, not bare 0") both trace to defect #8, which is CURRENTLY LATENT AND UNFIXED on main (three composed-async round-trips remain `#[ignore]`d citing `C8-runtime-fixup-6 (defect #8)`). Per the task brief's BRANCH-B halt discipline, patterns A and B are EXCLUDED from this arc and handed off to C8-runtime-fixup-6's design. Zero product source lines changed. Zero snapshots reblessed. No new lint infrastructure. Baseline: `main` at `b778ef4` (post batch-5 landing). Worktree: `/Users/zacharywhitley/git/wit-js-bindgen/.claude/worktrees/phase-c-c8-layer1-widening-lint/`.

## §1. Discovery — defect-to-lint traceability

The C-series runtime-fixup cascade has surfaced 8 defects (docs at `docs/design-async-phase-c8-{emit-fixup,wat-fixup,runtime-fixup-{1,2,3,4,5}}.md`, umbrella at `docs/design-async-phase-c.md`). Defects #1-#7 have LANDED. Defect #8 is CURRENTLY LATENT — surfaced by C8-runtime-fixup-5's §11 POST-VERIFY OUTCOME (BRANCH-B), still `#[ignore]`d in `tests/roundtrip.rs:89-98`, `:255-262`, `:390-397` citing `C8-runtime-fixup-6 (defect #8, surfaced during C8-runtime-fixup-5's un-ignore attempt)`.

Each lint below is anchored to a specific LANDED defect and its fix commit(s). If a proposed lint could not be tied to a named defect, it was omitted per the task brief's ground-in-real-defects discipline.

| Lint | Anchor defect | Fix commit(s) | Fix design doc | Existing narrow guard | Widening delta |
|------|--------------|--------------|----------------|----------------------|----------------|
| WL-A | #5 (cross-scheduler ambient task), #6 (cross-scope subtask boundary), #7 (endpoint-handle plumbing), Consolidate arcs | fixup-3 (Steps 1+2 as `faf957f`, `bb76bbc`; batch `646a8af`, `e6b5ca3`); fixup-4 (Steps 1+2+3 as `8296e73`, `86c85d8`, `d63b700`; batch `b0f6b80`); fixup-5 (Steps 1+2+3 as `cec2c8b`, `fab5c9b`, `bf13643`); consolidate-current-or-ambient; consolidate-make-subtask (`502bff6b`, `7933629`); fixture-52 rebless `88108ea`; predecessor-hold widening `92bdf0f` | `docs/design-async-phase-c8-runtime-fixup-{3,4,5}.md`; `docs/design-async-phase-c8-consolidate-{current-or-ambient,make-subtask}.md` | JS_P3_SCHEDULER-only assertions at `src/emit/mod.rs:2612-2703` (fixup-3 markers), `2985-3060` (fixup-4 markers), `3193-3260` (fixup-5 markers), `2666-2703` (consolidate markers) | Widens JS_P3_SCHEDULER-only assertions to EVERY snapshot in `tests/expected/**/*.mjs` that embeds `class Scheduler {` (16 snapshots on main), catching a hypothetical drift where the snapshot-embed path forks from the JS_P3_SCHEDULER constant path |
| WL-B | #6 (cross-scope subtask boundary), #7 (endpoint-handle plumbing) | fixup-4 (`8296e73`); fixup-5 (`cec2c8b`) | `docs/design-async-phase-c8-runtime-fixup-{4,5}.md` | Fixture-45-only assertions at `src/emit/mod.rs:3077-3108` (fixup-4 wrap) and `3271-3300` (fixup-5 swap) | Widens fixture-45-only 1:1 counts to a 1:1:1 count invariant across ALL 11 async-composed snapshots (`_rawTarget` bindings == `_invokeAsSubtaskReadingReturn` shims == `return _bridgeEndpoint(_schedulers,` returns) |
| WL-C | #6 (cross-scope subtask boundary) — introduces the shared `write_cross_scope_target_binding` helper (fixup-4 §8 Deviation-A) | fixup-4 (`8296e73`); helper's async-lifted arm subsequently updated by fixup-5 (`cec2c8b`) | `docs/design-async-phase-c8-runtime-fixup-4.md` §8; `docs/design-async-phase-c8-runtime-fixup-5.md` §4 | None — existing guards check only the emitted shape at fixture 45; no test asserts the source-level single-point-of-truth structure of the shared helper | Source-level: asserts `write_cross_scope_target_binding` is DEFINED once and CALLED from EXACTLY two sites in `src/emit/transpile.rs` (sig-form `emit_cross_scope_trampoline_body` and ctx-form `emit_cross_scope_trampoline_body_ctx`), catching a future refactor that inlines one call and silently reintroduces defect #6 in the un-refactored path |
| WL-D | #5 (cross-scheduler ambient task) — the bare-`_scheduler.` reference in a bag arrow is EXACTLY the shape that misdispatched | fixup-3 (`faf957f`); consolidate-current-or-ambient (`502bff6b`) | `docs/design-async-phase-c8-runtime-fixup-3.md`; `docs/design-async-phase-c8-consolidate-current-or-ambient.md` | Existing tests check individual arms (`p3_c8_runtime_fixup_3_scheduler_declares_ambient_task_module_scope`, `p3_c8_consolidate_dispatchers_use_helper`); none cross-cuts the emit factory's arm list | Source-level: asserts the body of `emit_async_intrinsic_dispatch` (`src/emit/transpile.rs:6913-7011`, all 27+ AsyncIntrinsicKind arms) contains ZERO bare `_scheduler.` references — every arm routes through the shared `{sched}` local (which embeds `(_lookupScheduler(_schedulers, _instances[{g}]) ?? _scheduler)`). Catches a new arm added without the safe-lookup shape — the exact regression vector for defect #5 |

Every proposed lint was verified to PASS on current main (`b778ef4`) via direct grep before inclusion; the verification commands and observed counts are in §4 alongside each test body.

## §2. Lint inventory

| Lint ID | Pattern | Anchor defect(s) | Test fixture | Assertion form |
|---------|---------|------------------|--------------|----------------|
| WL-A | Every emitted `.mjs` snapshot embedding `class Scheduler {` MUST contain all six cascade-defect fix markers: `let _ambientTask = null;` (#5), `_invokeAsSubtask(fn) {` (#6), `_invokeAsSubtaskReadingReturn(fn) {` (#7), `this._returnValues = values` (#7), `_makeSubtask(purpose, fn) {` (consolidate), `_currentOrAmbient()` (consolidate) | #5, #6, #7 + consolidate arcs | `std::fs::read_dir(tests/expected/*)` iterating every `root.mjs`/`w.mjs` | `assert!(body.contains(needle))` for each of 6 needles across each of 16 snapshots; count-floor `checked >= 15` |
| WL-B | For every emitted `.mjs` snapshot, `count("const _rawTarget = _instances[")` == `count("_dstSch._invokeAsSubtaskReadingReturn(() =>")` == `count("return _bridgeEndpoint(_schedulers,")` | #6, #7 | `std::fs::read_dir(tests/expected/*)` iterating every `root.mjs`/`w.mjs` | `assert_eq!(raw, irr); assert_eq!(irr, brg)` per snapshot; count-floor `composed_checked >= 10` |
| WL-C | `include_str!("transpile.rs")` contains EXACTLY ONE `fn write_cross_scope_target_binding(` definition AND EXACTLY TWO `write_cross_scope_target_binding(&mut out, dst_global_ci, boundary_name, callee_is_async_lifted)?;` call sites | #6 | `include_str!("transpile.rs")` | `assert_eq!(defs, 1); assert_eq!(call_sites, 2)` |
| WL-D | The textual body of `fn emit_async_intrinsic_dispatch(…) { … }` in `src/emit/transpile.rs` contains ZERO `_scheduler.` substrings (bare scheduler reference); AND the `{sched}` template variable is used by ≥ 20 arms | #5 | `include_str!("transpile.rs")` sliced from `fn emit_async_intrinsic_dispatch(` to the next `\nfn ` boundary | `assert!(!body.contains("_scheduler."))`; `assert!(body.matches("{sched}.").count() >= 20)` |

Observed counts on main (`b778ef4`) — verified during design-time exploration:

- WL-A: 16 snapshots embed `class Scheduler {`; every one contains all 6 markers.
- WL-B: 11 async-composed snapshots exhibit raw=irr=brg=2 (both trampolines); 5 non-composed async-surface snapshots + all sync-only snapshots exhibit raw=irr=brg=0 (vacuously satisfies invariant).
- WL-C: 1 definition + 2 call sites in `src/emit/transpile.rs:9773`, `:9793`, `:10455`.
- WL-D: 0 `_scheduler.` bare references; 29 `{sched}.` uses across 27 AsyncIntrinsicKind arms.

## §3. Numeric fences (WL-1..WL-7)

- **WL-1 (test-count).** Exactly 4 new tests added to `src/emit/mod.rs`, all named `p3_c8_widening_lint_*`:
  1. `p3_c8_widening_lint_scheduler_snapshot_embeds_full_cascade`
  2. `p3_c8_widening_lint_trampoline_snapshot_reading_return_one_to_one`
  3. `p3_c8_widening_lint_write_cross_scope_target_binding_single_point_of_truth`
  4. `p3_c8_widening_lint_async_intrinsic_dispatch_no_bare_scheduler`
  Tripwire: `rg -c '^\s*fn p3_c8_widening_lint_' src/emit/mod.rs` == 4.

- **WL-2 (zero product source).** `git diff main..HEAD -- src/ ':(exclude)src/emit/mod.rs' | wc -l` == 0. Only `src/emit/mod.rs`'s `#[cfg(test)] mod tests { … }` block gains additions.

- **WL-3 (zero snapshots reblessed).** `git diff --name-only main..HEAD -- tests/expected/ | wc -l` == 0. `tests/fixtures/` also untouched.

- **WL-4 (CI green — both configs).** `cargo test` PASSES; `cargo test --features asyncify` PASSES. The 4 new lints inspect module-scope constants (`crate::marshal::JS_P3_SCHEDULER`), embedded source (`include_str!("transpile.rs")`), and on-disk snapshots — none of which are feature-gated. Tests inherit `#[cfg(test)]` via the enclosing `mod tests` and are feature-agnostic.

- **WL-5 (no new lint infrastructure).** New tests use only `#[test]`, `std::fs::read_to_string`, `std::fs::read_dir`, `include_str!`, `env!("CARGO_MANIFEST_DIR")`, `.contains(…)`, `.matches(…).count()`, and `assert!` / `assert_eq!`. No macros defined, no helper types, no new modules, no test framework additions. Same idiom as `p3_c8_runtime_fixup_{4,5}_*` in `src/emit/mod.rs`.

- **WL-6 (co-location).** All 4 new tests land IN-ORDER adjacent to the existing `p3_c8_runtime_fixup_5_predecessor_arcs_hold` block (ends at `src/emit/mod.rs:3357`), under a single documentation banner `// Phase C C8-layer1-widening-lint — cross-fixture defensive shape guards`. Tripwire: `rg -n '^\s*fn p3_c8_widening_lint_' src/emit/mod.rs | awk -F: '{print $2}' | sort -n | tail -n 1 - head -n 1` reports the four lint tests in a contiguous line range (delta ≤ 250 lines).

- **WL-7 (no defect fix, no un-ignore, no defect-#8 lint).** `rg 'C8-runtime-fixup-6' tests/roundtrip.rs | wc -l` remains 3 (unchanged). `rg '^#\[ignore' tests/roundtrip.rs | wc -l` remains 3 (unchanged). No lint anchored to defect #8 is included (both suggested patterns A and B halted BRANCH-B — see §6).

## §4. Verbatim test bodies

All four tests land inside `src/emit/mod.rs`'s existing `#[cfg(test)] mod tests { … }` block (opens at line 1023), adjacent to `p3_c8_runtime_fixup_5_predecessor_arcs_hold` (ends at line 3357). Insertion point: after line 3357, before line 3359 (which is `p3_c6e_future_new_dispatch_fail_louds_when_walker_misses`). The banner comment is placed once above the four tests.

```rust
    // ---------------------------------------------------------------
    // Phase C C8-layer1-widening-lint — cross-fixture defensive
    // shape guards anchored to the runtime-fixup cascade (#3-#7).
    //
    // Widens the per-defect regression coverage currently anchored
    // to `crate::marshal::JS_P3_SCHEDULER` (fixup-{2,3,4,5} tests
    // above) and to `tests/expected/45-composed-async/root.mjs`
    // (fixup-4/-5 fixture-45 tests above) into cross-fixture and
    // cross-emitter shape assertions. Every lint is grounded in a
    // NAMED landed defect from the cascade and would have caught
    // a regression that DUPLICATED the defect's shape earlier —
    // pre-snapshot-rebless or pre-round-trip.
    //
    // No lint is anchored to defect #8 (currently LATENT on main;
    // three composed-async round-trips at `tests/roundtrip.rs:88`
    // remain `#[ignore]`d citing `C8-runtime-fixup-6 (defect #8)`).
    // Per this arc's design §6, defect-#8 shape lints are handed off
    // to the C8-runtime-fixup-6 arc.
    //
    // See docs/design-async-phase-c8-layer1-widening-lint.md.
    // ---------------------------------------------------------------

    /// Phase C C8-layer1-widening-lint Test 1 — cross-fixture snapshot
    /// embed integrity. Every emitted snapshot (`root.mjs` or `w.mjs`)
    /// that embeds `class Scheduler {` MUST contain all six cascade-
    /// defect fix markers spanning defects #5-#7 and the two consolidate
    /// arcs. Existing per-defect regression guards
    /// (`p3_c8_runtime_fixup_{3,4,5}_*` and `p3_c8_consolidate_*`)
    /// check the module-scope `crate::marshal::JS_P3_SCHEDULER`
    /// constant only. This lint widens coverage to the EMBEDDED
    /// snapshot path — a hypothetical regression that forks the
    /// embed pipeline from the JS_P3_SCHEDULER constant (e.g. a
    /// second scheduler-prelude template introduced by a future
    /// multi-runtime shape) would surface here BEFORE any un-ignore
    /// attempt.
    ///
    /// Anchor defects: #5 (fixup-3 — module-scope `_ambientTask`);
    /// #6 (fixup-4 — `_invokeAsSubtask` subtask boundary helper);
    /// #7 (fixup-5 — `_invokeAsSubtaskReadingReturn` + Task
    /// `_returnValues` capture); C8-consolidate-current-or-ambient +
    /// C8-consolidate-make-subtask (shared helpers).
    #[test]
    fn p3_c8_widening_lint_scheduler_snapshot_embeds_full_cascade() {
        use std::path::PathBuf;
        let expected_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/expected");
        // Six markers, one per landed cascade fix. Each marker's
        // presence in JS_P3_SCHEDULER is independently locked by the
        // existing p3_c8_runtime_fixup_{3,4,5}_* / p3_c8_consolidate_*
        // tests above; this cross-cut asserts embed parity.
        let markers: &[(&str, &str)] = &[
            (
                "let _ambientTask = null;",
                "defect #5 (fixup-3): module-scope ambient task binding",
            ),
            (
                "_invokeAsSubtask(fn) {",
                "defect #6 (fixup-4): subtask boundary helper method",
            ),
            (
                "_invokeAsSubtaskReadingReturn(fn) {",
                "defect #7 (fixup-5): reading-return helper method",
            ),
            (
                "this._returnValues = values",
                "defect #7 (fixup-5): Task synchronous value capture",
            ),
            (
                "_makeSubtask(purpose, fn) {",
                "consolidate-make-subtask: shared subtask factory",
            ),
            (
                "_currentOrAmbient()",
                "consolidate-current-or-ambient: shared dispatcher helper",
            ),
        ];
        let mut checked = 0usize;
        let entries = std::fs::read_dir(&expected_dir)
            .expect("read tests/expected directory");
        for entry in entries.flatten() {
            let dir = entry.path();
            if !dir.is_dir() {
                continue;
            }
            for mjs_name in ["root.mjs", "w.mjs"] {
                let mjs_path = dir.join(mjs_name);
                if !mjs_path.exists() {
                    continue;
                }
                let body = std::fs::read_to_string(&mjs_path)
                    .expect("read snapshot");
                if !body.contains("class Scheduler {") {
                    continue;
                }
                checked += 1;
                for (needle, description) in markers {
                    assert!(
                        body.contains(*needle),
                        "snapshot {} embeds `class Scheduler {{` but \
                         is missing `{}` ({}) — cascade-fix marker \
                         forked between JS_P3_SCHEDULER constant and \
                         emitted embed path",
                        mjs_path.display(),
                        needle,
                        description,
                    );
                }
            }
        }
        // Observed on main (b778ef4): 16 snapshots embed the class.
        // Floor at 15 accepts one deletion between design-time and
        // implementation-time without failing the lint spuriously.
        assert!(
            checked >= 15,
            "expected >= 15 snapshots to embed `class Scheduler {{` \
             (all async-surface fixtures), found {checked}"
        );
    }

    /// Phase C C8-layer1-widening-lint Test 2 — cross-fixture
    /// trampoline 1:1:1 count invariant. Existing per-fixture
    /// regression guards check only `tests/expected/45-composed-async/
    /// root.mjs` (`p3_c8_runtime_fixup_4_trampoline_wraps_async_lifted_target`
    /// at src/emit/mod.rs:3077 and
    /// `p3_c8_runtime_fixup_5_trampoline_swaps_to_reading_return_variant`
    /// at :3271). This lint widens coverage to every emitted snapshot
    /// containing async-composed cross-scope trampolines: for each
    /// file, the count of `const _rawTarget = _instances[` (fixup-4
    /// wrap prelude), the count of `_dstSch._invokeAsSubtaskReadingReturn(() =>`
    /// (fixup-5 swap), and the count of `return _bridgeEndpoint(_schedulers,`
    /// (Endpoint-return arm) MUST all be equal. A mismatch on any
    /// single fixture indicates half-applied fixup-4 wrap or half-
    /// applied fixup-5 swap — the exact shape that reintroduces
    /// defect #6 or defect #7.
    ///
    /// Anchor defects: #6 (fixup-4 — `_target` wrap in subtask
    /// boundary); #7 (fixup-5 — swap to reading-return variant).
    #[test]
    fn p3_c8_widening_lint_trampoline_snapshot_reading_return_one_to_one() {
        use std::path::PathBuf;
        let expected_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/expected");
        let mut composed_checked = 0usize;
        let entries = std::fs::read_dir(&expected_dir)
            .expect("read tests/expected directory");
        for entry in entries.flatten() {
            let dir = entry.path();
            if !dir.is_dir() {
                continue;
            }
            for mjs_name in ["root.mjs", "w.mjs"] {
                let mjs_path = dir.join(mjs_name);
                if !mjs_path.exists() {
                    continue;
                }
                let body = std::fs::read_to_string(&mjs_path)
                    .expect("read snapshot");
                let raw = body
                    .matches("const _rawTarget = _instances[")
                    .count();
                let irr = body
                    .matches(
                        "_dstSch._invokeAsSubtaskReadingReturn(() =>",
                    )
                    .count();
                let brg = body
                    .matches("return _bridgeEndpoint(_schedulers,")
                    .count();
                assert_eq!(
                    raw, irr,
                    "snapshot {}: raw-target binding count ({raw}) != \
                     _invokeAsSubtaskReadingReturn shim count ({irr}) — \
                     indicates half-applied fixup-5 endpoint-handle \
                     swap (defect #7 shape re-emerging)",
                    mjs_path.display()
                );
                assert_eq!(
                    irr, brg,
                    "snapshot {}: _invokeAsSubtaskReadingReturn shim \
                     count ({irr}) != `return _bridgeEndpoint(_schedulers,` \
                     count ({brg}) — indicates trampoline shape drift \
                     (an extra helper without a bridge call, or a \
                     bridge call whose `_target` binding is bare-alias \
                     / plain `_invokeAsSubtask` — defect #6 shape)",
                    mjs_path.display()
                );
                if raw > 0 {
                    composed_checked += 1;
                }
            }
        }
        // Observed on main (b778ef4): 11 async-composed snapshots
        // exhibit raw=irr=brg=2. Floor at 10 accepts one fixture
        // deletion between design-time and implementation-time
        // without failing spuriously.
        assert!(
            composed_checked >= 10,
            "expected >= 10 async-composed snapshots to exhibit the \
             trampoline shape (raw + reading-return + bridge count > 0), \
             found {composed_checked} — a lower count indicates async- \
             composed fixture coverage collapsed and the invariant this \
             lint protects is no longer exercised"
        );
    }

    /// Phase C C8-layer1-widening-lint Test 3 — emit-side single-
    /// point-of-truth for the shared `_target` binding helper. Fixup-4
    /// §8 Deviation-A extracted the async-lifted `_target` wrap into
    /// `write_cross_scope_target_binding` so both trampoline emitters
    /// (sig-form `emit_cross_scope_trampoline_body` at
    /// src/emit/transpile.rs:8961 and ctx-form
    /// `emit_cross_scope_trampoline_body_ctx` at :10204) pick up the
    /// subtask-boundary wrap — and later, fixup-5's `_invokeAsSubtask`
    /// → `_invokeAsSubtaskReadingReturn` swap — from a single source
    /// of truth. A future refactor that inlines the binding at one
    /// site but not the other would silently reintroduce defect #6
    /// (and the fixup-5 swap gap) in the un-refactored emitter path.
    ///
    /// This lint asserts the helper is DEFINED exactly ONCE (matches
    /// `fn write_cross_scope_target_binding(`) AND CALLED from
    /// EXACTLY 2 sites (matches the verbatim call-site line).
    ///
    /// Anchor defect: #6 (fixup-4 — shared helper introduction).
    #[test]
    fn p3_c8_widening_lint_write_cross_scope_target_binding_single_point_of_truth(
    ) {
        let src = include_str!("transpile.rs");
        let call_line = "write_cross_scope_target_binding(&mut out, \
                         dst_global_ci, boundary_name, \
                         callee_is_async_lifted)?;";
        let call_sites = src.matches(call_line).count();
        assert_eq!(
            call_sites, 2,
            "expected exactly 2 call sites of \
             `write_cross_scope_target_binding` in src/emit/transpile.rs \
             (one per trampoline emitter — sig-form + ctx-form), found \
             {call_sites}. A count of 1 indicates a refactor un-inlined \
             one call and will silently reintroduce defect #6 in that \
             emitter's async-lifted path. A count of 0 indicates the \
             fixup-4 §8 Deviation-A extraction was reverted."
        );
        let defs = src.matches("fn write_cross_scope_target_binding(").count();
        assert_eq!(
            defs, 1,
            "expected exactly 1 definition of \
             `write_cross_scope_target_binding` in src/emit/transpile.rs, \
             found {defs}. Multiple definitions would fork the fixup-4 / \
             fixup-5 invariants."
        );
    }

    /// Phase C C8-layer1-widening-lint Test 4 — `emit_async_intrinsic_dispatch`
    /// arm-shape lint anchored to defect #5. Every arm of
    /// `emit_async_intrinsic_dispatch` at src/emit/transpile.rs:6913
    /// MUST route through the shared `{sched}` template local (which
    /// embeds the per-instance scheduler-lookup shape
    /// `(_lookupScheduler(_schedulers, _instances[{g}]) ?? _scheduler)`)
    /// rather than referencing a bare `_scheduler.` module-level alias.
    /// A bare `_scheduler.` reference in a bag arrow misdispatches on
    /// composed multi-scheduler shapes — the EXACT signature that
    /// triggered defect #5 (`Scheduler.taskReturn` throwing
    /// `task.return outside of any task` when the consumer scope's
    /// `[task-return]` bag arrow hit the wrong scheduler).
    ///
    /// This lint scans the textual body of `fn emit_async_intrinsic_dispatch`
    /// (bounded by the next `\nfn ` at start-of-line) and asserts:
    ///   1. ZERO bare `_scheduler.` substrings inside the body.
    ///   2. `{sched}.` used by at least 20 arms (floor accommodating
    ///      arm additions between design-time and future).
    ///
    /// Anchor defect: #5 (fixup-3 — cross-scheduler ambient task
    /// resolution). The `_lookupScheduler` closure inside `{sched}` is
    /// the exact wire that fixup-3 relied on to route `[task-return]`
    /// to the right scheduler.
    #[test]
    fn p3_c8_widening_lint_async_intrinsic_dispatch_no_bare_scheduler() {
        let src = include_str!("transpile.rs");
        let start = src
            .find("fn emit_async_intrinsic_dispatch(")
            .expect(
                "emit_async_intrinsic_dispatch definition not found in \
                 src/emit/transpile.rs — fixup-3 anchor site missing",
            );
        let after_start = &src[start..];
        // Walk forward to the next start-of-line `fn ` (a sibling
        // top-level function). The dispatch body ends before that.
        let end_rel = after_start[1..]
            .find("\nfn ")
            .expect(
                "no sibling `\\nfn ` after emit_async_intrinsic_dispatch \
                 — file structure changed unexpectedly",
            )
            + 1;
        let body = &after_start[..end_rel];
        assert!(
            !body.contains("_scheduler."),
            "emit_async_intrinsic_dispatch body contains a bare \
             `_scheduler.` reference — arms must route through the \
             `{{sched}}` local (which embeds the safe \
             `(_lookupScheduler(_schedulers, _instances[{{g}}]) ?? \
             _scheduler)` lookup). A bare `_scheduler.` reintroduces \
             defect #5 (cross-scheduler misdispatch on composed \
             shapes). Offending body:\n{body}"
        );
        // Positive assertion: the shared `sched` binding is present.
        // Substring picks up the exact literal inside the format!(...)
        // call at src/emit/transpile.rs:6920-6922.
        assert!(
            body.contains(
                "(_lookupScheduler(_schedulers, _instances[{g}]) ?? \
                 _scheduler)"
            ),
            "expected the shared `sched` binding built from \
             `(_lookupScheduler(_schedulers, _instances[{{g}}]) ?? \
             _scheduler)` to remain the single point where the \
             scheduler-lookup pattern is constructed. Body:\n{body}"
        );
        let sched_hits = body.matches("{sched}.").count();
        assert!(
            sched_hits >= 20,
            "expected >= 20 arms to dispatch via `{{sched}}.` (one per \
             AsyncIntrinsicKind variant; observed 29 on main b778ef4), \
             found {sched_hits} — a lower count suggests arms were \
             deleted OR started dispatching without going through the \
             shared local"
        );
    }
```

Each `assert!` / `assert_eq!` message is diagnostic enough to name the anchor defect, the offending file/site, and the recovery path.

## §5. Non-goals

Explicitly out of scope for this arc:

- **No new lint infrastructure.** No custom `lint_*` macros, no helper types, no procedural macros, no new modules under `src/`. Tests use only `#[test]`, `assert!`, `assert_eq!`, `.contains()`, `.matches().count()`, `std::fs::read_to_string`, `std::fs::read_dir`, `include_str!`, and `env!("CARGO_MANIFEST_DIR")`. Same idiom as the existing `p3_c8_runtime_fixup_{4,5}_*` tests in `src/emit/mod.rs`.
- **No product source touched.** `git diff main..HEAD -- src/ ':(exclude)src/emit/mod.rs' | wc -l` == 0. `src/emit/mod.rs`'s only modification is additions inside the existing `#[cfg(test)] mod tests { … }` block (opens at line 1023).
- **No snapshot rebless.** `git diff --name-only main..HEAD -- tests/expected/ | wc -l` == 0. `tests/fixtures/` untouched. The lints READ snapshots at runtime; they do NOT modify them.
- **No defect fix.** No product-side change addresses defect #8. This arc adds ONLY test-side widening for defects #{3,4,5,6,7}, all of which have LANDED fixes.
- **No un-ignore.** `tests/roundtrip.rs`'s three `#[ignore]`d composed-async round-trips remain `#[ignore]`d citing `C8-runtime-fixup-6 (defect #8)`. `rg '^#\[ignore' tests/roundtrip.rs | wc -l` == 3 unchanged.
- **No defect-#8 lint.** Both suggested patterns (A: endpoint-handle write, B: packed-status return) trace to defect #8 which is currently LATENT — including either would trigger BRANCH-B halt per §6.
- **No pre-commit hook wiring.** The lints are plain `cargo test` cases. Any pre-commit/CI wiring is deferred to the follow-up in §7.
- **No lint DSL / mini-language.** The four lints are expressed inline as ordinary Rust `assert!` calls. Future consolidation into a DSL is a §7 follow-up.
- **No cross-branch or cross-arc coordination.** This arc lands strictly on `phase-c-c8-layer1-widening-lint` with `main` at `b778ef4` as the base; no other worktree touched.

## §6. BRANCH-A / BRANCH-B contingents

### BRANCH-A (INTENDED)

All 4 new tests (`p3_c8_widening_lint_*`) PASS under both `cargo test` and `cargo test --features asyncify` on current main (`b778ef4`) without any product-side change. Verification during design-time exploration:

| Lint | Verify command | Observed | Expected | Status |
|------|---------------|----------|----------|--------|
| WL-A | `for m in "let _ambientTask = null;" "_invokeAsSubtask(fn) {" "_invokeAsSubtaskReadingReturn(fn) {" "_makeSubtask(purpose, fn) {" "_currentOrAmbient()" "this._returnValues = values"; do grep -L "$m" tests/expected/*/*.mjs \| xargs grep -l "class Scheduler {" ; done` | 0 missing | 0 missing | PASS |
| WL-A (count-floor) | `grep -l "class Scheduler {" tests/expected/*/*.mjs \| wc -l` | 16 | ≥ 15 | PASS |
| WL-B | `for f in tests/expected/*/*.mjs; do r=$(grep -c "const _rawTarget = _instances\[" $f); i=$(grep -c "_dstSch._invokeAsSubtaskReadingReturn(() =>" $f); b=$(grep -c "return _bridgeEndpoint(_schedulers," $f); [ "$r" = "$i" ] && [ "$i" = "$b" ] \|\| echo MISMATCH; done` | (no MISMATCH) | (no MISMATCH) | PASS |
| WL-B (count-floor) | `grep -l "const _rawTarget = _instances\[" tests/expected/*/*.mjs \| wc -l` | 11 | ≥ 10 | PASS |
| WL-C | `grep -c "write_cross_scope_target_binding(&mut out, dst_global_ci, boundary_name, callee_is_async_lifted)?;" src/emit/transpile.rs` | 2 | 2 | PASS |
| WL-C | `grep -c "fn write_cross_scope_target_binding(" src/emit/transpile.rs` | 1 | 1 | PASS |
| WL-D | `sed -n '6913,7011p' src/emit/transpile.rs \| grep -c "_scheduler\."` | 0 | 0 | PASS |
| WL-D (count-floor) | `sed -n '6913,7011p' src/emit/transpile.rs \| grep -c "{sched}\."` | 29 | ≥ 20 | PASS |

### BRANCH-B (HALTED — pre-existing defect #8 latency)

The task brief's suggested patterns A and B both encode defect-#8 shape requirements. Defect #8 is CURRENTLY LATENT on main (`b778ef4`): three composed-async round-trips at `tests/roundtrip.rs:88-98`, `:249-263`, `:390-398` remain `#[ignore]`d citing `blocked on C8-runtime-fixup-6 (defect #8, surfaced during C8-runtime-fixup-5's un-ignore attempt; see docs/design-async-phase-c8-runtime-fixup-5.md §11)`.

Per the fixup-5 §11 POST-VERIFY OUTCOME, defect #8's shape is: *"The cross-scope trampoline emit for CANON LOWER(ASYNC) callees is incomplete. … the CALLER expects the endpoint handle WRITTEN TO A RETURN-AREA POINTER passed as the first i32 param, AND the wasm return value is the packed subtask status (not the handle). The trampoline receives the return-area pointer as its zero-arg `function()` body's ignored `..._a` and never writes to consumer memory."* Fix would live in `write_cross_scope_target_binding` (or emit-site callers).

Consequence for this arc:

- **Suggested pattern A** ("helper call at cross-scope trampoline site includes the endpoint-handle write") would assert `body.contains("_writeU32(srcMem, __a[0], _retH)")` (or equivalent) for every async-lifted cross-scope trampoline in `tests/expected/*/*.mjs`. On current main, ZERO snapshots contain this write — because the fix hasn't landed. The lint would FAIL immediately. Per this arc's BRANCH-B halt discipline, the lint is EXCLUDED and handed off to `C8-runtime-fixup-6`'s design (which will include it as its own Layer-1 test alongside the fix).
- **Suggested pattern B** ("canon lower(async) callee arm returns 0 packed as subtask status, not bare 0") would assert the trampoline body's final `return` for the Endpoint arm is a packed subtask-status i32 (e.g. `return 0;` or `return _packSubtaskResult(SUBTASK_STARTING, subtaskHandle);`), NOT `return _bridgeEndpoint(…, _retH, …);`. On current main, the return IS `return _bridgeEndpoint(…, _retH, …);` at `src/emit/transpile.rs:9708` and `:10388`. The lint would FAIL. EXCLUDED, handed off to `C8-runtime-fixup-6`.

Both exclusions are BRANCH-B halts on pre-EXISTING known latency, NOT new latent defects discovered by this arc.

### BRANCH-B (new latent defects — NEGATIVE)

No NEW latent defect was discovered during design-time exploration. The 4 included lints (WL-A through WL-D) were each verified to pass on current main via the grep commands in the BRANCH-A table above. No proposed lint's exploration surfaced a shape that violates its own assertion.

## §7. Follow-ups

- **Defect-#8 shape lints.** Move suggested patterns A and B into `C8-runtime-fixup-6`'s design doc as that arc's Layer-1 tests. Pattern A specifically: assert every cross-scope trampoline snapshot whose Endpoint arm calls `_bridgeEndpoint` also emits a `_writeU32(srcMem, __a[0], _retH)` write BEFORE the `return`. Pattern B specifically: assert the trampoline's outermost `return` for the Endpoint arm is a packed subtask-status i32, not the raw endpoint handle. Both should land ATOMICALLY with the C8-runtime-fixup-6 fix (same commit or same PR series) so they cannot go BRANCH-B on their own arc.
- **Cross-fixture 1:N:M count invariants.** Consider generalizing WL-B's 1:1:1 count to a broader "trampoline shape triple" invariant: for every snapshot, `count(trampoline preludes) == count(_target definitions) == count(_bridgeEndpoint returns) == count(_cabiPost binding)`. Currently `_cabiPost` binding is on every trampoline body (see `src/emit/transpile.rs:9776, :10456`) — a 1:1 count with `_rawTarget` would catch a hypothetical `_cabiPost` regression too. Not included in this arc because the existing `_cabiPost` shape has no landed defect anchor.
- **Snapshot-embed drift detection.** WL-A checks 6 named markers per snapshot; a stricter alternative would checksum a canonical slice of every snapshot's `class Scheduler {` block against `crate::marshal::JS_P3_SCHEDULER`'s corresponding slice. Deferred — the substring approach is simpler and diagnostic messages are per-marker.
- **Lint DSL / mini-language.** As lint count grows past ~20, consider a `layer1_lint!` macro-based DSL for expressing (pattern, anchor-defect, fixture, assertion-form) 4-tuples declaratively. Would consolidate the ~40-line boilerplate around each `#[test] fn p3_c8_widening_lint_*` into ~5 declarative lines. Estimated LoC reduction: ~200 lines across the current 4 lints + follow-ups. Deferred until 20+ lints motivate the abstraction.
- **Pre-commit hook.** Wire `cargo test --lib p3_c8_widening_lint_ p3_c8_runtime_fixup_ p3_c8_consolidate_` as a pre-commit hook (via `.git/hooks/pre-commit` or `scripts/pre-commit.sh`) so lint-inducing shape drift is caught BEFORE snapshot rebless. Requires a project-level hook installation convention that doesn't currently exist. Deferred pending umbrella discussion.
- **Widen to `emit_async_intrinsic_dispatch_task_return_for_test` and sibling shims.** The `_for_test` shims currently exist for `emit_async_intrinsic_dispatch_{task_return,future_new_scalar_u32,stream_new_scalar_u8}` and their `unresolved` variants (7 shims total, `src/emit/transpile.rs:6577-6688`). A follow-up lint could assert every AsyncIntrinsicKind variant has an emit-time coverage shim. Not included because no landed defect anchors this pattern; the C6e fail-loud tests already exercise the resolver-miss arm.
- **Runtime + snapshot coupled invariant.** For every substring `S` that appears in BOTH `crate::marshal::JS_P3_SCHEDULER` AND emitted snapshots, `S`'s occurrence count in the snapshot must match `S`'s occurrence count in the constant (per scheduler embed). Would catch a text-substitution regression where the emit-embed pipeline silently deletes / duplicates a helper method. Deferred — high implementation cost, no landed defect anchor.

## §8. POST-VERIFY OUTCOME

**BRANCH-A taken** (expected, per §6). All 4 lints landed clean on first try.

### Landing summary

- **Step 1 commit**: `61f3bfe test(async-c8-layer1-widening-lint): Step 1 — 4 defect-anchored cross-fixture Layer-1 lints (WL-A/B/C/D anchored to cascade defects #{3,4,5,6,7})`
- **Step 2 commit**: this commit (POST-VERIFY documentation)
- **Base**: `b778ef4` (post batch-5 landing)
- **Files touched**: `src/emit/mod.rs` only (+328 lines, additions inside `#[cfg(test)] mod tests { … }` block)
- **Delegation note**: the arc-3 implement agent added all four `p3_c8_widening_lint_*` tests correctly but halted (Monitor timeout) before committing. Parent agent verified via `cargo test --lib p3_c8_widening_lint_` (4/4 pass) and `cargo test --lib` (146 passed, 0 failed) on both default and asyncify configs, then committed as Step 1.

### Fence-by-fence

| Fence | Bound | Observed | Status |
|-------|-------|----------|--------|
| WL-1  | Exactly 4 new `p3_c8_widening_lint_*` tests | 4: `scheduler_snapshot_embeds_full_cascade`, `trampoline_snapshot_reading_return_one_to_one`, `write_cross_scope_target_binding_single_point_of_truth`, `async_intrinsic_dispatch_no_bare_scheduler` | PASS |
| WL-2  | `git diff main..HEAD -- src/ ':(exclude)src/emit/mod.rs' \| wc -l` == 0 | 0 (only `src/emit/mod.rs` modified) | PASS |
| WL-3  | `git diff --name-only main..HEAD -- tests/expected/ \| wc -l` == 0 | 0 (zero snapshot rebless) | PASS |
| WL-4  | Both `cargo test --lib` and `cargo test --lib --features asyncify` green | 146/146 pass default, 146/146 pass asyncify | PASS |
| WL-5  | No new lint infrastructure (`#[test]` + std + include_str + assert only) | Confirmed — only `std::fs::read_dir`, `std::fs::read_to_string`, `include_str!`, `env!`, `assert!`, `assert_eq!` used | PASS |
| WL-6  | 4 lints contiguous under single banner, delta ≤ 250 lines | Line span 3401..3634 = 233 lines contiguous, banner comment above at ~3378 | PASS |
| WL-7  | `#[ignore]` count unchanged, no defect-#8 lint | `rg '^#\[ignore' tests/roundtrip.rs \| wc -l` remains 3 (unchanged); patterns A/B correctly excluded per §6 BRANCH-B | PASS |

### BRANCH-B triggers

**NONE.** No proposed lint failed on current main. Both suggested patterns A and B were pre-excluded per §6 (defect #8 latent handoff to `C8-runtime-fixup-6`). Arc 1 (`phase-c-c8-runtime-fixup-6`) is designed to land those two lints atomically with the fix.

### Follow-up spawn recommendations

- On arc 1 (fixup-6) landing: verify arc 1's `p3_c8_runtime_fixup_6_inner_trampoline_snapshot_has_write_and_zero_return` + `p3_c8_runtime_fixup_6_outer_trampoline_snapshot_unchanged` land as the defect-#8 lints referenced in this arc's §7 first bullet. If arc 1 uses different lint names, cross-reference here.
- No new latent defects discovered during design or implementation. Cascade discipline holds.
- The §7 follow-ups (cross-fixture 1:N:M count invariants, snapshot-embed drift detection, lint DSL, pre-commit hook, `_for_test` shim coverage lint, runtime-vs-snapshot coupled invariant) remain deferred as documented.

### Sub-lesson

The arc-3 implement agent stalled at a Monitor call while waiting for test output notification. Parent agent recovery pattern: `git status` on the worktree revealed unstaged completed work; direct verification via `cargo test --lib p3_c8_widening_lint_` confirmed correctness; commit followed immediately. This is a cheap recovery when the agent gets close to done but doesn't cross the finish line — worth documenting for future implement-agent stalls of this shape.

