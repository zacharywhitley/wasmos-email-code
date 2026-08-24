# Phase C C8-runtime-fixup-1 — pack `[future.new]` / `[stream.new]` intrinsic-dispatch return as i64 BigInt at the wasm-import boundary

Scope-focused distilled design for the C8 §11 POST-VERIFY OUTCOME follow-up "Defect #3 (runtime) — `SyntaxError: Cannot convert 1,2 to a BigInt` inside `Scheduler.callAsyncExport` when the emitted `.mjs` actually executes". Defects #1 (C8-emit-fixup — `extract_instance_indices` late-bound skip) and #2 (C8-wat-fixup — shared imported-memory host in `45-runtime.wat`) landed cleanly; running the round-trip with those two in place surfaces this third, RUNTIME-stage defect. Root cause: the emitted `[future.new]` bag entry `_bag["[future.new]"] = () => (_lookupScheduler(_schedulers, _instances[G]) ?? _scheduler).futureNew({...})` forwards the Scheduler's two-element JS array `[readable, writable]` return VERBATIM to the wasm import; the WAT signature is `(func $future_new (result i64))`; WebAssembly's JS↔i64 marshal calls `BigInt(returnedArray)`, which invokes `Array.prototype.toString` → `"1,2"` → `BigInt("1,2")` → `SyntaxError`. Fix: pack the returned pair to i64 = `(writable << 32) | readable` at the wire boundary — inside the emit factory `emit_future_or_stream_new_dispatch` at `src/emit/transpile.rs:6653-6661`. Zero marshal.rs edits; ~5 LoC in `src/emit/transpile.rs`; +2 Layer-1 tests; ZERO snapshot rebless; un-ignore `composed_async_scalar_u32_round_trip`. Baseline: `main` at `502c52e`. Worktree: `/Users/zacharywhitley/git/wit-js-bindgen/.claude/worktrees/phase-c-c8-runtime-fixup-1/`.

## §0. TL;DR

- **Defect**: `[future.new]` intrinsic-dispatch closure returns a JS array where the wasm import expects an i64. WebAssembly coerces via `BigInt(array)` → `"1,2"` → SyntaxError.
- **Fix**: pack `[readable, writable]` to `(BigInt(writable) << 32n) | BigInt(readable)` inline inside `emit_future_or_stream_new_dispatch`. Matches the P3 canonical ABI's packed encoding (readable = low 32, writable = high 32 — see WAT lines 86-95 of `tests/fixtures/wat/45-runtime.wat`).
- **Location**: `src/emit/transpile.rs:6653-6661`. Zero marshal.rs edits (three JS-internal callers of `Scheduler.futureNew` / `Scheduler.streamNew` destructure the array and would break under a runtime-side reshape).
- **Blast radius**: emit-only, ~5 LoC changed. Every existing snapshot BYTE-IDENTICAL (`rg '\[future.new\]|\[stream.new\]' tests/expected/` → zero hits — the emission arm was never blessed into a fixture). Every existing Layer-1 test stays green: `p3_c6d_future_new_dispatch_uses_scheduler_method_not_stub`'s `.contains(".futureNew({")` assertion still matches inside the wrapped closure.
- **Un-ignore**: `#[ignore]` on `tests/roundtrip.rs::composed_async_scalar_u32_round_trip` REMOVED as Step 3; the test runs under `cargo test --test roundtrip` (no `--ignored`) and prints `ROUNDTRIP_OK 42`.
- **Bonus**: same emit factory handles `stream.new` — fix is symmetric and unblocks future stream-new runtime fixtures for free (not exercised in this arc).

## §1. Context

Phase C P3 async ABI arc C8 landed the round-trip harness `composed_async_scalar_u32_round_trip` (`tests/roundtrip.rs:88-177`) plus fixture `tests/fixtures/wat/45-runtime.wat` and driver `tests/roundtrip/run-composed-async-scalar.mjs`. During C8's integration verification THREE latent defects surfaced:

- **Defect #1 (transpile-stage)**: `extract_instance_indices` reported the `_instances[G]` reference inside the late-bound `_lookupScheduler(_schedulers, _instances[G])` closure body as a real predecessor, producing a 2-cycle that panicked `topological_reorder_emission`. Fixed by **C8-emit-fixup** (fixed-prefix lookback skip in `extract_instance_indices`; see `docs/design-async-phase-c8-emit-fixup.md`). LANDED on main.
- **Defect #2 (WAT-stage)**: canon `future.write` / `task.return` / `lower(async)` in `45-runtime.wat` bound to a `$prod_libc_i.memory` / `$cons_libc_i.memory` detour rather than the memory the guest actually read/wrote. Fixed by **C8-wat-fixup** (shared imported-memory host pattern via `$prod_mem_host` / `$cons_mem_host`; see `docs/design-async-phase-c8-wat-fixup.md`). LANDED on main.
- **Defect #3 (runtime-stage)**: this arc. Only observable when the emitted `.mjs` actually executes under Node — snapshot tests never exercised the wire-level BigInt coercion. The C8-emit-fixup + C8-wat-fixup merge attempted to un-ignore the round-trip test and surfaced the third defect (stack trace pinned to `Scheduler.callAsyncExport` invoking `coreFn(...flatArgs)` — misleading, since the wasm-side frame that actually throws is `prod_mod.produce` at `wasm-function[4]:0xb8` calling `[future.new]`). Test was re-ignored pending this arc.

Reproduce with `cargo test --test roundtrip composed_async_scalar_u32_round_trip -- --ignored --nocapture` from the worktree; expect stderr `ROUNDTRIP_FAIL exception: SyntaxError: Cannot convert 1,2 to a BigInt`.

## §2. Scope

**In scope.** Exactly ONE emit-side change plus its Layer-1 + integration coverage plus un-ignore:

1. Modify `emit_future_or_stream_new_dispatch` at `src/emit/transpile.rs:6653-6661` to pack the Scheduler's two-element `[readable, writable]` array into a packed i64 BigInt = `(BigInt(writable) << 32n) | BigInt(readable)` at the wire boundary, matching the P3 canonical ABI `[future.new]` / `[stream.new]` `(result i64)` signature.
2. Add three Layer-1 `p3_c8_runtime_fixup_1_*` unit tests: (a) `emit_async_intrinsic_dispatch_future_new_scalar_u32_for_test` output contains the BigInt pack; (b) `emit_async_intrinsic_dispatch_stream_new_scalar_u8_for_test` mirrors the pack; (c) negative regression asserting C8-emit-fixup's `LATE_BOUND_PREFIX` skip and C8-wat-fixup's `(import "mem" "memory"` WAT pattern remain unchanged.
3. Un-ignore `composed_async_scalar_u32_round_trip` (`tests/roundtrip.rs:88-93`) — remove the `#[ignore = "..."]` attribute AND its POST-VERIFY OUTCOME doc-comment block (lines 53-87), leaving the test's body untouched.

**Out of scope.** Everything else — see §6 Non-goals.

## §3. Fences (numbered — referenced by later steps)

Carries forward every C8 / C8-emit-fixup / C8-wat-fixup fence UNCHANGED except Fence #C8-2 which is EXPLICITLY RELAXED (this arc is the runtime-stage counterpart the parent-arc §11 POST-VERIFY OUTCOME split from). Adds seven fixup-specific fences.

**Fence #1 (CONTRACT).** The emitted `[future.new]` and `[stream.new]` intrinsic-dispatch closure bodies MUST return an i64-encoded BigInt equal to `(BigInt(writable) << 32n) | BigInt(readable)`, where `[readable, writable]` is the two-element array returned by `Scheduler.futureNew(elemDesc)` / `Scheduler.streamNew(elemDesc)`. The encoding matches the P3 canonical ABI packed layout confirmed by `tests/fixtures/wat/45-runtime.wat` lines 84-95 (`i32.wrap_i64` extracts low32 = readable; `i64.shr_u 32 ; i32.wrap_i64` extracts high32 = writable). Tripwire: `cargo test --lib p3_c8_runtime_fixup_1_future_new_dispatch_packs_i64` passes; the assertion `dispatch.contains("(BigInt(_p[1]) << 32n) | BigInt(_p[0])")` (or equivalent lexical spelling of the same math) holds.

**Fence #2 (NO REGRESSION of C8-emit-fixup + C8-wat-fixup).** Both preceding fixups remain byte-identical on main. Tripwires:
  - C8-emit-fixup: `rg -n 'LATE_BOUND_PREFIX: &str = "_lookupScheduler\(_schedulers, "' src/emit/transpile.rs` returns exactly 1 hit; `cargo test --lib p3_c8_extract_instance_indices_skips_intrinsic_dispatch_closure p3_c8_extract_instance_indices_reports_eager_alias_references p3_c8_extract_instance_indices_mixed_eager_and_late_bound` — all three pass.
  - C8-wat-fixup: `rg -c '\(import "mem" "memory" \(memory 1\)\)' tests/fixtures/wat/45-runtime.wat` == 2; `rg -c 'canon\s+(task\.return|future\.write|lower).*\$(prod|cons)_libc_i' tests/fixtures/wat/45-runtime.wat` == 0.

**Fence #RF-3. Scheduler.futureNew / Scheduler.streamNew return shape UNCHANGED.** Both methods continue to return the two-element array `[readable_handle, writable_handle]`. Three JS-internal callers (`_bridgeEndpoint` at `src/marshal.rs:1002-1004`, `futureNewFromPromise` at 1926, `streamNewFromAsyncIterable` at 1973) all destructure that shape and MUST keep working. Tripwire: `git diff main..HEAD -- src/marshal.rs | wc -l` == 0. This fence forbids the "runtime-side reshape" alternative discussed in §7.

**Fence #RF-4. Every existing snapshot BYTE-IDENTICAL.** Tripwire: `git status tests/expected/` clean; `cargo test --test snapshots` reports zero drift. Backed by grep evidence: `rg -rn '\[future.new\]|\[stream.new\]' tests/expected/` returns zero hits — the emission arm this arc modifies was never blessed into a fixture.

**Fence #RF-5. Existing Layer-1 tests UNCHANGED.** `p3_c6d_future_new_dispatch_uses_scheduler_method_not_stub` (`src/emit/mod.rs:2399-2419`) and `p3_c6d_stream_new_dispatch_uses_scheduler_method_not_stub` (2422-2433) continue to pass byte-identically — both use `.contains(".futureNew({")` / `.contains(".streamNew({")` assertions that still match inside the wrapped closure. Tripwire: `git diff main..HEAD -- src/emit/mod.rs | rg 'p3_c6d_future_new_dispatch\|p3_c6d_stream_new_dispatch' | rg '^[-+]'` empty (context lines OK; +/- lines forbidden on those specific assertions).

**Fence #RF-6. LoC bound on the emit change.** `src/emit/transpile.rs` diff for `emit_future_or_stream_new_dispatch` ≤ 15 LoC (body extension + doc-comment paragraph). Tripwire: `git diff main..HEAD -- src/emit/transpile.rs | rg '^[-+][^-+]' | wc -l` ≤ 20.

**Fence #RF-7. Public API unchanged.** `transpile_component_with_options`, `EmitOptions`, CLI flags — all byte-identical. Tripwire: `git diff main..HEAD -- src/lib.rs src/cli.rs src/main.rs` empty.

**Fence #RF-8. Round-trip test un-ignored and passing.** `tests/roundtrip.rs::composed_async_scalar_u32_round_trip` has its `#[ignore]` attribute REMOVED as Step 3. Tripwire (post-arc):
  - `rg '^#\[ignore' tests/roundtrip.rs | wc -l` == 0 (previously 1).
  - `cargo test --test roundtrip composed_async_scalar_u32_round_trip 2>&1 | rg 'ROUNDTRIP_OK 42'` returns ≥ 1.
  - `cargo test --test roundtrip 2>&1 | rg 'test result: ok\. 2 passed'` (both `composed_async_scalar_u32_round_trip` AND `composed_async_scalar_u32_transpile_ok` pass, zero ignored).

**Fence #RF-9. No new fixtures, no `.wasm` regen.** Tripwire: `git status tests/fixtures/` clean.

## §4. Layer-1 tests

Three additions in `src/emit/mod.rs`, alongside the `p3_c6d_*` block (lines ~2399-2433) — placed adjacent to the sibling `futureNew` / `streamNew` dispatch tests they extend:

### `p3_c8_runtime_fixup_1_future_new_dispatch_packs_i64`

```rust
    /// Phase C C8-runtime-fixup-1 Test 1 — the emitted [future.new]
    /// dispatch closure MUST pack the Scheduler's two-element
    /// [readable, writable] return into an i64 BigInt at the wire
    /// boundary. Wasm import signature is `(result i64)` per the
    /// P3 canonical ABI; returning the raw array causes
    /// `BigInt([r, w])` → `BigInt("r,w")` → SyntaxError at runtime.
    /// Encoding: (writable << 32) | readable, matching the WAT-side
    /// unpacking at `tests/fixtures/wat/45-runtime.wat:84-95`.
    /// Refutes:
    ///   * regression that drops the pack and returns the raw array;
    ///   * inversion of the pack (readable << 32 | writable) that
    ///     would silently misroute handles.
    #[test]
    fn p3_c8_runtime_fixup_1_future_new_dispatch_packs_i64() {
        let dispatch =
            crate::emit::transpile::emit_async_intrinsic_dispatch_future_new_scalar_u32_for_test(3);
        assert!(
            dispatch.contains("BigInt(") && dispatch.contains("<< 32n"),
            "expected FutureNew dispatch to pack pair to i64 BigInt, got: {dispatch}"
        );
        // Encoding order MUST place writable in the high 32 (index 1
        // of the Scheduler's return) and readable in the low 32
        // (index 0). Match the exact spelling the fix emits.
        assert!(
            dispatch.contains("(BigInt(_p[1]) << 32n) | BigInt(_p[0])"),
            "expected pack `(BigInt(_p[1]) << 32n) | BigInt(_p[0])`, got: {dispatch}"
        );
    }
```

### `p3_c8_runtime_fixup_1_stream_new_dispatch_packs_i64`

Mirror of the above for `emit_async_intrinsic_dispatch_stream_new_scalar_u8_for_test(3)`. Same pack contract (canon `stream.new` also returns `(result i64)` per P3 spec). Not exercised by fixture 45-runtime's round-trip but the shared emit factory handles both — locking the pack for stream.new prevents a future stream-runtime fixture from re-surfacing the same defect.

### `p3_c8_runtime_fixup_1_predecessor_arcs_hold` (negative regression)

Locks the sibling C8-emit-fixup + C8-wat-fixup fences against silent regression. Fails loud if either preceding fixup is reverted:

```rust
    /// Phase C C8-runtime-fixup-1 Test 3 — negative regression.
    /// Verifies that C8-emit-fixup's `LATE_BOUND_PREFIX` and
    /// C8-wat-fixup's `(import "mem" "memory")` pattern remain
    /// on-tree. If either regresses, this arc's runtime fix is
    /// necessary but not sufficient — the round-trip would surface
    /// a different defect. Refutes:
    ///   * silent revert of C8-emit-fixup's fixed-prefix skip;
    ///   * silent revert of C8-wat-fixup's memory-host imports.
    #[test]
    fn p3_c8_runtime_fixup_1_predecessor_arcs_hold() {
        // C8-emit-fixup guard.
        let transpile_src = include_str!("transpile.rs");
        assert!(
            transpile_src.contains(
                "LATE_BOUND_PREFIX: &str = \"_lookupScheduler(_schedulers, \""
            ),
            "C8-emit-fixup regressed: LATE_BOUND_PREFIX constant missing from \
             src/emit/transpile.rs — extract_instance_indices skip is gone."
        );
        // C8-wat-fixup guard — read the fixture WAT and count imports.
        let wat = std::fs::read_to_string(
            concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/wat/45-runtime.wat"),
        )
        .expect("read 45-runtime.wat");
        let import_count = wat.matches("(import \"mem\" \"memory\" (memory 1))").count();
        assert_eq!(
            import_count, 2,
            "C8-wat-fixup regressed: expected 2 `(import \"mem\" \"memory\" (memory 1))` \
             clauses (one per main core module), found {import_count}"
        );
        let libc_hits =
            wat.matches("$prod_libc").count() + wat.matches("$cons_libc").count();
        assert_eq!(
            libc_hits, 0,
            "C8-wat-fixup regressed: found {libc_hits} `$prod_libc` / `$cons_libc` references \
             — the shared-memory-host pattern renamed them to $prod_mem_host / $cons_mem_host."
        );
    }
```

## §5. Fixture / snapshot impact

**Zero snapshot rebless.** Evidence:

- `rg -rn '\[future.new\]|\[stream.new\]' tests/expected/` → zero hits. The `_bag["[future.new]"] = () => ...` / `_bag["[stream.new]"] = () => ...` emission arm has never been blessed into a checked-in fixture. Every async fixture 40-49 has stub-body WATs that either don't invoke canon.future.new or invoke it in a code path that never reaches the `emit_async_intrinsic_dispatch` bag entry.
- `rg -rn 'futureNew|streamNew' tests/expected/` returns hits ONLY inside the `JS_P3_WAITABLES` prelude verbatim — Scheduler class method definitions, doc comments, and internal callers. This arc modifies zero prelude bytes.

Fixture 45-runtime specifically is NEVER blessed as a snapshot (Fence #C8-4 from C8). Transpiled in-memory in `tests/roundtrip.rs` only.

**Runtime code (marshal.rs) UNCHANGED.** All three JS-internal callers of `Scheduler.futureNew` / `Scheduler.streamNew` destructure the two-element array shape:

- `_bridgeEndpoint`: `const [dstReadHandle, dstWriteHandle] = isStream ? dstScheduler.streamNew(elemDesc) : dstScheduler.futureNew(elemDesc);` (line 1002-1004)
- `futureNewFromPromise`: `const [readHandle, writeHandle] = this.futureNew(elemDesc);` (line 1926)
- `streamNewFromAsyncIterable`: `const [readHandle, writeHandle] = this.streamNew(elemDesc);` (line 1973)

Reshaping the Scheduler methods to return the packed BigInt directly would break all three JS callers — hence the emit-side pack (Fence #RF-3).

## §6. Non-goals

Explicitly out of scope for this arc:

- **Refactoring `Scheduler.futureNew` / `Scheduler.streamNew` return shape.** Would break three JS-internal callers (Fence #RF-3).
- **Adding a runtime helper `_packHandles([r, w])`** in `JS_P3_WAITABLES`. Would drift every existing async-fixture snapshot for the prelude addition. Deferred to §10 as an optional consolidation if a future arc adds a THIRD wire-boundary pack site.
- **Stacking coverage — `46-composed-async-record-pod-runtime`, `47-composed-async-record-12-runtime`, `48-composed-async-string-runtime` (planned), and `49-composed-async-list-handle-string-runtime` (planned) runtime fixtures.** Explicitly deferred to C8-stacking arcs per the parent agent's instruction. This arc unblocks the single scalar u32 round-trip only.
- **Wasmtime reference-host cross-check.** Deferred as C8b per the C8 landing design.
- **`.tool-versions` pin drift reconciliation** (wasm-tools 1.230 vs local 1.254; wasmtime 46 vs local 47). Orthogonal.
- **Any src/marshal.rs edit.** Fence #RF-3 forbids reshaping Scheduler methods; the only marshal.rs edit that would be in-scope would be adding the `_packHandles` helper — see §10.
- **Any src/emit/js.rs, src/lib.rs, src/cli.rs, src/main.rs edit.** Fence #RF-7.
- **Un-ignoring the sibling `composed_async_scalar_u32_transpile_ok` test.** Already un-ignored on main (landed by C8-emit-fixup).

## §7. Risks

1. **BigInt marshaling assumption in host JS engines.** The fix relies on Node's WebAssembly runtime accepting a `BigInt` return value from a JS-callback wasm import declared `(result i64)`. This is standard behavior across all Node versions the harness supports (v14+). Mitigation: Fence #C8-9 already restricts the driver to Node-built-ins; runtime uses v26.5.0 (per local `node --version`). Zero exotic runtime dependency.

2. **Alternative Option A2 (runtime helper `_packHandles`) preserved as fallback.** If reviewer preference favors keeping BigInt math out of the emit factory, an alternative fix adds `function _packHandles(pair) { return (BigInt(pair[1]) << 32n) | BigInt(pair[0]); }` to `JS_P3_WAITABLES` and rewrites the emit factory to `() => _packHandles({sched}.{method}({elem_desc}))`. Cost: ~5 LoC in `src/marshal.rs`, drifts every async-fixture snapshot with the +1 helper. Not recommended (~11 fixture rebless for cosmetic clarity), but zero-risk if adopted; the fix's semantics are identical.

3. **Pack-order inversion.** The emit MUST place writable in high 32 and readable in low 32 — matches the WAT's unpacking `i32.wrap_i64` (low = readable) + `i64.shr_u 32 ; i32.wrap_i64` (high = writable). Inverting the order would silently misroute handles and produce a `_lookupWaitable` mismatch error at first use. Test 1 in §4 locks the exact spelling `(BigInt(_p[1]) << 32n) | BigInt(_p[0])`.

4. **Stream.new fix is untested at runtime.** Fixture 45-runtime only exercises future.new. The parallel stream.new pack is applied via the shared emit factory but not exercised end-to-end until a future stream-runtime fixture lands. Mitigation: Layer-1 Test 2 asserts the pack is emitted for stream.new; the emit shape is confirmed at unit-test level even though no round-trip currently exercises it.

5. **The parent-agent's hypothesis "async-lift ABI produces (params, contextI32) => returnPromise" is INCORRECT.** The stack-trace's `Scheduler.callAsyncExport` frame is the JS-side call into wasm; the throw originates on the wasm→JS return path for `[future.new]`, not on the JS→wasm entry path for `callAsyncExport`. The design must not chase the wrong hypothesis. This risk is retired by root-cause analysis in §0 / §1; documenting for the impl agent's context.

6. **`p3_c6d_*` Layer-1 tests survive the change.** Their `.contains(".futureNew({")` / `.contains(".streamNew({")` assertions still match inside the wrapped closure — `{sched}.{method}({elem_desc})` is still emitted verbatim, just now wrapped in `() => { const _p = ...; return (BigInt(_p[1]) << 32n) | BigInt(_p[0]); }`. Fence #RF-5 tripwire covers this.

7. **Un-ignore race with concurrent work.** If a maintainer merges a concurrent arc that regresses either C8-emit-fixup or C8-wat-fixup between this arc's implement-time and its merge-time, un-ignoring the round-trip would produce a red main. Mitigation: Step 3's acceptance criterion re-runs `cargo test --test roundtrip` immediately before commit and refuses to commit if it fails; Test 3 in §4 additionally guards C8-emit-fixup + C8-wat-fixup at every future `cargo test` run.

## §8. Sequenced step list (machine-consumable)

Each step is self-contained, has explicit acceptance criteria, and produces a Conventional Commits commit message. Total: 3 steps + 1 close-out.

### Step 1 — Emit-side pack in `emit_future_or_stream_new_dispatch`

**File**: `src/emit/transpile.rs`
**Anchor**: `emit_future_or_stream_new_dispatch` at lines 6653-6661.

**Change**: Replace the closure body to pack the array to a packed i64 BigInt. Extend the doc comment with the C8-runtime-fixup-1 rationale and a link to this design.

**Diff sketch**:
```rust
/// Phase C C6d — render `() => sched.futureNew(elemDesc)` /
/// `() => sched.streamNew(elemDesc)` for the FutureNew / StreamNew
/// dispatch. Factored out of `emit_async_intrinsic_dispatch` so the
/// test shim can short-circuit the payload resolver by handing a
/// synthesized `WitPrimType` directly.
///
/// # Phase C C8-runtime-fixup-1 — pack to i64 at the wire boundary
///
/// `Scheduler.futureNew` / `Scheduler.streamNew` return a two-element
/// JS array `[readable_handle, writable_handle]`. The wasm import
/// signature per the P3 canonical ABI is `(result i64)`: WebAssembly
/// coerces the returned JS value to a `BigInt`, and `BigInt([r, w])`
/// invokes `Array.prototype.toString` → `"r,w"` → SyntaxError. Pack the
/// pair inline: `(BigInt(writable) << 32n) | BigInt(readable)` —
/// matches the WAT-side unpacking (low 32 = readable via
/// `i32.wrap_i64`; high 32 = writable via `i64.shr_u 32 ;
/// i32.wrap_i64`). See `tests/fixtures/wat/45-runtime.wat:84-95` and
/// `docs/design-async-phase-c8-runtime-fixup-1.md` §Fence #1.
///
/// The pack lives ON THE EMIT SIDE (not the Scheduler method) because
/// three JS-internal callers destructure the array shape:
/// `_bridgeEndpoint` (marshal.rs:1002-1004), `futureNewFromPromise`
/// (1926), `streamNewFromAsyncIterable` (1973). Reshaping the
/// Scheduler methods would break all three (Fence #RF-3).
fn emit_future_or_stream_new_dispatch(
    sched: &str,
    is_stream: bool,
    payload: &WitPrimType,
) -> String {
    let elem_desc = element_descriptor_pair_for_prim(payload);
    let method = if is_stream { "streamNew" } else { "futureNew" };
    format!(
        "() => {{ const _p = {sched}.{method}({elem_desc}); \
         return (BigInt(_p[1]) << 32n) | BigInt(_p[0]); }}"
    )
}
```

**LoC estimate**: +15 doc comment / +2 body change / -1 old body line = ~16 LoC net.

**Acceptance criteria**:
- `cargo check` green.
- `cargo test --lib p3_c6d_future_new_dispatch_uses_scheduler_method_not_stub` passes (Fence #RF-5): the `.contains(".futureNew({")` substring still matches inside the wrapped closure.
- `cargo test --lib p3_c6d_stream_new_dispatch_uses_scheduler_method_not_stub` passes (Fence #RF-5).
- `cargo test --test snapshots` reports zero drift (Fence #RF-4).
- `git diff main..HEAD -- src/emit/transpile.rs | rg '^[-+][^-+]' | wc -l` ≤ 20 (Fence #RF-6).
- `git diff main..HEAD -- src/marshal.rs | wc -l` == 0 (Fence #RF-3).

**Commit subject**: `feat(async-c8-runtime-fixup-1): Step 1 - pack [future.new] / [stream.new] intrinsic-dispatch return to i64 BigInt at wire boundary`

### Step 2 — Layer-1 tests locking the pack contract + preceding-arc regression guard

**File**: `src/emit/mod.rs`
**Anchor**: end of the `p3_c6d_*` test block, immediately after `p3_c6d_stream_new_dispatch_uses_scheduler_method_not_stub` (line ~2433).

**Add**: three tests per §4 above — `p3_c8_runtime_fixup_1_future_new_dispatch_packs_i64`, `p3_c8_runtime_fixup_1_stream_new_dispatch_packs_i64`, `p3_c8_runtime_fixup_1_predecessor_arcs_hold`.

**LoC estimate**: +75 in `src/emit/mod.rs` (three test bodies + doc comments).

**Acceptance criteria**:
- `cargo test --lib p3_c8_runtime_fixup_1_future_new_dispatch_packs_i64` passes.
- `cargo test --lib p3_c8_runtime_fixup_1_stream_new_dispatch_packs_i64` passes.
- `cargo test --lib p3_c8_runtime_fixup_1_predecessor_arcs_hold` passes.
- Mutation check: reverting Step 1 causes tests 1 and 2 to fail; renaming `LATE_BOUND_PREFIX` or restoring `$prod_libc` in the WAT causes test 3 to fail.
- `cargo test --lib p3_c8_extract_instance_indices_skips_intrinsic_dispatch_closure` passes (Fence #2 backstop).
- Every prior `p3_c6*` / `p3_c8_*` test stays green.

**Commit subject**: `test(async-c8-runtime-fixup-1): Step 2 - Layer-1 pack-contract tests + C8-emit-fixup / C8-wat-fixup regression guard`

### Step 3 — Un-ignore `composed_async_scalar_u32_round_trip`

**File**: `tests/roundtrip.rs`
**Anchors**:
- Lines 53-87 (POST-VERIFY OUTCOME doc-comment block enumerating defects #1/#2/#3).
- Lines 88-93 (`#[test]` attribute + `#[ignore = "..."]` attribute).

**Change**:
- DELETE lines 53-87 in their entirety (the doc-comment block through and including the paragraph beginning "Un-ignored transiently at the C8-emit-fixup ...").
- DELETE the `#[ignore = "blocked on C8-runtime-fixup-1 ..."]` attribute (lines 89-93). Retain the `#[test]` attribute on line 88.
- Optionally add a compact single-line doc comment noting the round-trip is now live: `/// Phase C C8 P3 async ABI round-trip harness — all three surfacing defects resolved (C8-emit-fixup + C8-wat-fixup + C8-runtime-fixup-1). See design docs docs/design-async-phase-c8-*.md.`

The function BODY (lines 94-177 pre-strip) is UNCHANGED — the sanity guardrails on `_bridgeEndpoint(_schedulers,` and per-instance scheduler count remain intact.

**LoC estimate**: -38 doc + -5 attribute + optional +1 compact doc = ~-42 LoC net.

**Acceptance criteria** (MUST all pass locally before commit):
- `cargo test --test roundtrip composed_async_scalar_u32_round_trip 2>&1 | rg 'ROUNDTRIP_OK 42'` returns ≥ 1.
- `cargo test --test roundtrip 2>&1 | rg 'test result: ok\. 2 passed'` — both round-trip tests pass, zero ignored (Fence #RF-8).
- `rg '^#\[ignore' tests/roundtrip.rs | wc -l` == 0.
- `cargo test` full suite passes; zero regression; zero ignored tests in the roundtrip binary.

**Commit subject**: `test(async-c8-runtime-fixup-1): Step 3 - un-ignore composed_async_scalar_u32_round_trip (all three C8 defects resolved)`

### Step 4 — Design close-out (this file's §11 POST-VERIFY OUTCOME)

After Steps 1-3 land, run the full §9 verification checklist and edit this design's §11 placeholder with the actual outcome (green / any surfaced sub-defect).

**Commit subject**: `docs(async-c8-runtime-fixup-1): Step 4 - §11 POST-VERIFY OUTCOME (all fences held)`

## §9. Verification checklist

Post-arc discipline for the Verify agent:

1. **Round-trip passes**: `cargo test --test roundtrip composed_async_scalar_u32_round_trip 2>&1 | rg 'ROUNDTRIP_OK 42'` — ≥ 1 hit (Fence #RF-8).
2. **Both round-trip tests green**: `cargo test --test roundtrip 2>&1 | rg 'test result: ok\. 2 passed'` (Fence #RF-8).
3. **Full test suite green**: `cargo test` — every test passes; zero regressions.
4. **Snapshot suite zero-drift**: `cargo test --test snapshots` (Fence #RF-4).
5. **Asyncify suite still green**: `cargo test --features asyncify`.
6. **Pack contract locked**: `cargo test --lib p3_c8_runtime_fixup_1_future_new_dispatch_packs_i64 p3_c8_runtime_fixup_1_stream_new_dispatch_packs_i64` — 2 pass.
7. **Preceding-arc regression guard locked**: `cargo test --lib p3_c8_runtime_fixup_1_predecessor_arcs_hold` passes.
8. **C8-emit-fixup preserved**: `cargo test --lib p3_c8_extract_instance_indices_skips_intrinsic_dispatch_closure p3_c8_extract_instance_indices_reports_eager_alias_references p3_c8_extract_instance_indices_mixed_eager_and_late_bound` — 3 pass; `rg -c 'LATE_BOUND_PREFIX: &str = "_lookupScheduler\(_schedulers, "' src/emit/transpile.rs` == 1 (Fence #2).
9. **C8-wat-fixup preserved**: `rg -c '\(import "mem" "memory" \(memory 1\)\)' tests/fixtures/wat/45-runtime.wat` == 2; `rg -c 'canon\s+(task\.return|future\.write|lower).*\$(prod|cons)_libc_i' tests/fixtures/wat/45-runtime.wat` == 0 (Fence #2).
10. **Marshal.rs untouched**: `git diff main..HEAD -- src/marshal.rs | wc -l` == 0 (Fence #RF-3).
11. **Public API untouched**: `git diff main..HEAD -- src/lib.rs src/cli.rs src/main.rs` empty (Fence #RF-7).
12. **No new fixtures**: `git status tests/fixtures/` clean (Fence #RF-9).
13. **`#[ignore]` gone**: `rg '^#\[ignore' tests/roundtrip.rs | wc -l` == 0 (Fence #RF-8).
14. **LoC bound respected**: `git diff main..HEAD -- src/emit/transpile.rs | rg '^[-+][^-+]' | wc -l` ≤ 20 (Fence #RF-6).
15. **`p3_c6d_*` legacy tests unaffected**: `cargo test --lib p3_c6d_future_new_dispatch_uses_scheduler_method_not_stub p3_c6d_stream_new_dispatch_uses_scheduler_method_not_stub` — 2 pass (Fence #RF-5).
16. **Files-touched budget**: `git diff main..HEAD --name-only` returns exactly 4 entries — `docs/design-async-phase-c8-runtime-fixup-1.md`, `src/emit/mod.rs`, `src/emit/transpile.rs`, `tests/roundtrip.rs`.

## §10. Deferred follow-ups (separate tickets)

- **C8-stacking-a / b / c: fixtures `46-composed-async-record-pod-runtime`, `47-composed-async-record-12-runtime`, `48-composed-async-string-runtime` (planned), and `49-composed-async-list-handle-string-runtime` (planned).** Extend the round-trip harness pattern to POD-aggregate, string, and list-of-handle-tuple payloads. Each new runtime fixture inherits (a) C8-wat-fixup's shared imported-memory pattern; (b) this arc's i64 pack contract for canon.future.new / canon.stream.new; (c) C8-emit-fixup's transpile-stage `LATE_BOUND_PREFIX` skip. Per parent-agent instruction, deferred from this arc.

- **C8b: wasmtime reference-host cross-check.** Now unblocked — invoke `wasmtime run --wasm=component-model=y --wasm=component-model-async=y --invoke '"do-work"()' tests/fixtures/wasm/45-runtime.wasm` and byte-compare the payload observation against Node's `ROUNDTRIP_OK 42`.

- **Optional consolidation: promote inline pack to a `_packHandles` runtime helper in `JS_P3_WAITABLES`.** If a THIRD wire-boundary pack site ever surfaces (e.g., a hypothetical future intrinsic returning a `(readable, writable, meta)` triple), the inline BigInt math should migrate into `function _packHandles(pair) { return (BigInt(pair[1]) << 32n) | BigInt(pair[0]); }` in the prelude, with the emit factory calling `_packHandles(...)`. Cost: ~5 LoC in `src/marshal.rs` + ~11 fixture rebless for the +1 prelude helper. NOT worth the churn for the single current use site; revisit at the next such site.

- **Emit-side hardening: schedule-time fence on wire-boundary type coercion.** The transpile could statically flag closures whose wasm-import signature declares `(result i64)` but whose emitted JS body returns a non-BigInt-coercible value. Would have caught this bug pre-C8. Not a small change; parking as a longer-term follow-up.

- **`.tool-versions` pin bump (`wasm-tools 1.230.0` → 1.254.0; `wasmtime 46.0.1` → 47.0.2).** Reconcile the pin drift called out by prior C8 arcs. Orthogonal to this arc.

- **Documentation cross-ref**: update the WAT header comment in `tests/fixtures/wat/45-runtime.wat` to add a bullet noting the i64 pack contract now applies at the JS↔wasm boundary. Optional; not required for correctness.

## §11. POST-VERIFY OUTCOME

**Landing summary.** Two of four planned steps landed clean:
- `a7fdb6f` Step 1 — emit-side pack in `emit_future_or_stream_new_dispatch`. Final diff: 17 LoC changed in `src/emit/transpile.rs` (Fence #RF-6 ≤ 20 satisfied — initial doc-comment expansion overshot at 24 LoC and was trimmed to a single-paragraph block).
- `104d657` Step 2 — three Layer-1 tests. Test 3 (`p3_c8_runtime_fixup_1_predecessor_arcs_hold`)'s WAT-side assertion needed adaptation: the raw substring `(import "mem" "memory" (memory 1))` occurs THREE times in `tests/fixtures/wat/45-runtime.wat` because line 19 contains it inside a header comment (`;;   `). The impl agent adapted the assertion to require six-space core-module indentation (`      (import ...)`), which excludes the comment line and matches exactly the two real canon-import clauses at lines 59 and 172. Semantic Fence #2 (C8-wat-fixup preserved) still verified.

**Steps 3 & 4 DEFERRED — DEFECT #4 SURFACED.**

Step 1's fix is verifiably correct at runtime: re-running `cargo test --test roundtrip composed_async_scalar_u32_round_trip -- --ignored --nocapture` with Steps 1+2 in place NO LONGER throws the `SyntaxError: Cannot convert 1,2 to a BigInt` — the wire-boundary BigInt pack works as designed.

However, a FOURTH runtime-stage defect surfaces immediately after the BigInt fix:

```
Error: task.return in state 0
    at Task.taskReturn (…/45-runtime.mjs:842:15)
    at _bag['[task-return]'] (…/45-runtime.mjs:1971)
    at prod_mod.produce (wasm-function[4]:0xd0)
    at ← cons_mod.do_work (wasm-function[3]:0x9e)
    at ← lowered_produce host closure
    at ← Scheduler.callAsyncExport
```

The producer task invokes `task.return` (via the emitted `_bag['[task-return]']` bag entry), which dispatches to `Scheduler.taskReturn` → `Task.taskReturn`. The Task instance's state machine reports state 0 ("not started" / "invalid"), so `Task.taskReturn` refuses the call. Root cause is orthogonal to the wire-boundary pack: likely a task-lifecycle wiring issue in the async-lift adapter, the WAT's producer control flow, or `Scheduler.callAsyncExport` failing to transition the callee task's state before invoking the wasm.

**Steps 3 & 4 status:**
- **Step 3 (un-ignore `composed_async_scalar_u32_round_trip`)** — NOT COMMITTED. Committing would leave `main` red, violating the standing no-red-main rule. Impl agent correctly refused per work rule #9.
- **Step 4 (§11 close-out)** — this fixup fulfills the §11 requirement post-mortem, documenting the deferral rather than the clean-landing outcome the placeholder originally anticipated.

**New follow-up arc: C8-runtime-fixup-2** — Task #45 tracks the `task.return in state 0` defect. Once resolved, un-ignoring `composed_async_scalar_u32_round_trip` becomes atomic on that arc (BOTH scalar-u32 AND POD-aggregate round-trip tests un-ignore together per C8-stacking-a Fence #SA-6).

**Fences held:**
- #1 (CONTRACT) — pack contract emitted and Layer-1-locked.
- #2 (NO REGRESSION of C8-emit-fixup + C8-wat-fixup) — 3 preceding-arc tests pass; WAT-import grep-count == 2 satisfied.
- #RF-3 (Scheduler methods unchanged) — `git diff main..HEAD -- src/marshal.rs | wc -l` == 0.
- #RF-4 (snapshots byte-identical) — `cargo test --test snapshots` reports zero drift.
- #RF-5 (`p3_c6d_*` legacy tests) — both still pass.
- #RF-6 (LoC bound) — 17 diff LoC ≤ 20.
- #RF-7 (public API) — untouched.
- #RF-9 (no new fixtures) — clean.

**Fences NOT held (deferred to C8-runtime-fixup-2):**
- #RF-8 (Round-trip un-ignored and passing) — Step 3 deferred; test still `#[ignore]`d citing C8-runtime-fixup-1 blocker (will be updated to cite C8-runtime-fixup-2 when merged, but the current wording remains accurate — this arc is still the necessary predecessor).

**Sub-lesson:** the C-series defect cascade is one-per-arc. C8 surfaced #1 → C8-emit-fixup fixed #1, surfaced #2 → C8-wat-fixup fixed #2, surfaced #3 → C8-runtime-fixup-1 (this arc) fixed #3, surfaced #4 → C8-runtime-fixup-2 (Task #45) will fix #4. Each fix un-blocks the NEXT symptom on the round-trip execution path. The design-time Step 3 acceptance-criteria expectation (Step 1+2 → passing round-trip) proved too optimistic; future runtime-fixup arcs should EXPLICITLY plan for the possibility that the fix un-blocks a further downstream defect and leave Step-3 un-ignore as an OPTIONAL close-out contingent on the round-trip going green under the fix alone. Consider making this pattern explicit in future runtime-fixup design templates: an "un-ignore-if-clean" branch in the step list rather than a mandatory Step 3.

**Post-arc test tallies (Steps 1+2 landed):**
- `cargo test` full suite: 110+29+3+4+6+3+10+1+64+53+27 pass; 1 ignored (round-trip); 0 failed.
- `cargo test --features asyncify`: 65 snapshot pass; 0 failed.
- `cargo test --test snapshots`: 64 pass, zero drift.

**Recommended merge posture:** Steps 1+2 are independently correct and lock the wire-boundary pack contract for all future runtime fixtures. Merging without Step 3 is strictly better than the pre-arc state (BigInt defect fixed at emit, Layer-1 tests lock the pack, C8-emit-fixup + C8-wat-fixup regression guarded). C8-runtime-fixup-2 will land Step 3 as its own close-out.
