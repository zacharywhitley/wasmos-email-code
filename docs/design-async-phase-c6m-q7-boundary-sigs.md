# Phase C C6m §Q7 — resolve consumer-side `boundary_sigs` key through wrapped-instance path so instance-wrapped imports find their signature

Scope-focused distilled design for the C6m §Q7 latent keying gap surfaced during the C6m Step 3 bless (`docs/design-async-phase-c6m-sig-typed-trampoline-list-arm.md:479`). The extractor at `src/emit/transpile.rs:3157` keys instance-wrapped imports as `"{ns}#{fname}"` (e.g. `"prod#produce"`), while the consumer-side lookup at `src/emit/transpile.rs:4846` reads only bare `dst_ref_name` (== the producer's core-export name, e.g. `"produce"`) — miss. Every multi-instance async fixture (`45`, `46`, `46-runtime`, `47`, `47-runtime`, `48`, `49-*`, `50`) currently degrades to `maybe_wrap_cross_scope_func`'s identity shim `((_fn) => (..._a) => _fn(..._a))(_instances[N]["produce"])` at the `_bag["produce"]` slot, bypassing the sig-typed trampoline body entirely (see e.g. `tests/expected/45-composed-async/root.mjs:1962`). Only fixture 4A (`4A-composed-list-handle-string-sync`, authored intentionally with a DIRECT func import at Step 2 of C6m per §Q7 Discovery) hits the sig-typed body today (`tests/expected/4A-composed-list-handle-string-sync/root.mjs:610-621`). Fix: at the FromExports bag emit site, resolve the bag entry's core-func provenance one step deeper (`CoreFuncProv::Lower` → `component_func_index`) and hand the resulting set of `(ns, wit_fname)` pairs — computed by the pre-existing `resolve_comp_func_to_wit` helper at `src/emit/transpile.rs:4139` — into `emit_cross_scope_func_ref` as fallback lookup keys. Consumer tries bare `dst_ref_name` first (preserves fixture 4A byte-identical), then each `"{ns}#{fname}"` composed from the resolved WIT pairs. Both sides converge on the SAME key shape via the SAME helper — the "canonicalize on both sides" discipline. Baseline: `main` at `e627225`. Worktree: `/Users/zacharywhitley/git/wit-js-bindgen/.claude/worktrees/phase-c-c6m-q7-boundary-sigs/`.

## §1. Scope & Objective

**Objective.** Close the keying asymmetry between `extract_boundary_sigs_all_scopes` (which mints `"{ns}#{fname}"` keys for func exports of instance-typed imports) and `emit_cross_scope_func_ref` (which today only looks up under the bare core-export name derived from the resolved `_instances[N]["<name>"]` alias). Post-fix, instance-wrapped cross-scope boundaries route through the sig-typed trampoline body (`emit_cross_scope_trampoline_from_sig` → `emit_cross_scope_trampoline_body`) instead of falling through to the bare-passthrough identity shim.

**In scope.**
1. Add a shared helper `boundary_sig_lookup_keys(ctx, tree, wiring, scope_path, core_func_index) -> Vec<String>` that returns the set of candidate `boundary_sigs` keys the bag entry could match against: `[dst_ref_name]` ∪ `{"{ns}#{fname}" | (ns, fname) ∈ resolve_comp_func_to_wit(..)}`.
2. Modify `emit_cross_scope_func_ref` signature at `src/emit/transpile.rs:4792-4799` to accept the pre-computed candidate key list (or the core-func index + tree/ctx to compute it inline). The lookup at `4846` iterates the candidates, first-hit-wins across scopes.
3. Thread `ctx`, `tree`, and `e.index` (already in scope at the FromExports emit site — `src/emit/transpile.rs:6188`) into the call.
4. Rebless the ~10 multi-instance snapshots whose `_bag["produce"]` entry (and any sibling instance-wrapped bag entries) grow from the ~1-line identity shim into the full sig-typed trampoline body.
5. Layer-1 assertion: `p3_c6m_q7_instance_wrapped_boundary_resolves_through_wrapped_path` — synthesizes a two-scope wiring with an instance-wrapped import and asserts that `emit_cross_scope_func_ref` returns a `_scopeMem[...]`-capturing trampoline (not the identity shim).

**Out of scope.**
1. Producer-side extractor rewrite. `extract_boundary_sigs_all_scopes` keying (`transpile.rs:3157` for instance-wrapped, `transpile.rs:3172` for direct) is ALREADY correct and canonical — the fix is symmetrizing the consumer to catch up. The extractor is touched ONLY to add a doc-comment cross-reference to the shared helper (zero LoC behavior change).
2. C6m Option B "activation" — per-scope `Scheduler.scopeIndex` emit-side computation and the non-wac-plug multi-instance topology fixture (`docs/design-async-phase-c6l-multi-instance-handle-translation.md:515`). This §Q7 fix is a PREREQUISITE for Option B but does not activate it (see §7).
3. Any change to `maybe_wrap_cross_scope_func`'s bare-passthrough shim (`transpile.rs:4952-4977`). Its behavior remains the fallback for boundaries whose WIT type genuinely cannot be recovered (Phase 2g permissive shim discipline preserved).

## §2. Defect statement

**Producer (extraction) site** — `src/emit/transpile.rs:3141-3177`:

```rust
// instance-typed import (line 3156-3159):
for (fname, sig) in &func_exports {
    let key = format!("{ns}#{fname}");
    scope.boundary_sigs.insert(key, sig.clone());
}
// direct func import (line 3170-3174):
if let ComponentTypeRef::Func(fidx) = entry.ty {
    if let Some(sig) = funcs.get(&fidx).cloned() {
        let key = entry.name.name.to_string();  // bare fname
        scope.boundary_sigs.insert(key, sig);
    }
}
```

**Consumer (lookup) site** — `src/emit/transpile.rs:4841-4864`:

```rust
for scope_wiring in wiring.scopes.values() {
    if let Some(sig) = scope_wiring.boundary_sigs.get(&dst_ref_name) {
        // ... route through emit_cross_scope_trampoline_from_sig ...
    }
}
```

`dst_ref_name` derives from `extract_simple_alias_ref(raw_expr)` (`transpile.rs:8456-8478`) on the resolved bag entry expression `_instances[<G>]["<name>"]` — always the destination scope's core-export name (== the producer's WIT-lifted export name, `"produce"` for fixture 45 and its 45-49 siblings). Instance-wrapped consumer imports never present this key in their `boundary_sigs` map; direct-func imports do (fixture 4A). Miss cascades to `maybe_wrap_cross_scope_func` at `4868` → identity shim → sig-typed body dead code for the instance-wrapped topology.

**Ground-truth evidence** (`rg -c '_bag\["produce"\] = \(\(_fn\)' tests/expected/*/root.mjs`, run at baseline `e627225`):

| Fixture | `_bag["produce"]` shape | Import shape |
|---|---|---|
| 45-composed-async/root.mjs:1962 | identity shim | instance-wrapped |
| 46-composed-async-record/root.mjs:1975 | identity shim | instance-wrapped |
| 46-composed-async-record-pod-runtime/root.mjs:2017 | identity shim | instance-wrapped |
| 47-composed-async-record-12/root.mjs:1977 | identity shim | instance-wrapped |
| 47-composed-async-record-12-runtime/root.mjs:2019 | identity shim | instance-wrapped |
| 48-composed-async-string/root.mjs:1962 | identity shim | instance-wrapped |
| 49-composed-async-error-context/root.mjs:1962 | identity shim | instance-wrapped |
| 49-composed-async-list-handle-string/root.mjs:2002 | identity shim | instance-wrapped |
| 50-composed-async-stream-error-context/root.mjs:1962 | identity shim | instance-wrapped |
| 4A-composed-list-handle-string-sync/root.mjs:610-621 | **sig-typed body** | direct func import |

## §3. Root cause — key derivation asymmetry

Two independent code paths mint boundary_sigs keys, but only one lookup shape exists on the consumer:

- **Producer walks the WIT type-import decl** (transpile.rs:3126-3167). For an `Instance`-typed component-import at scope `S`, the walker knows `ns` (the import name — `"prod"`) and enumerates func exports of the imported instance via `walk_instance_decls` → `(fname, sig)` pairs. Key = `format!("{ns}#{fname}")`. For a `Func`-typed component-import, no `ns` exists; key = bare `entry.name.name`.

- **Consumer walks the core-func alias chain** to produce `_instances[<G>]["<core_export_name>"]` (via `resolve_core_func_ref` → `resolve_component_func_lower` → `resolve_component_func_value` → `CompFuncProv::AliasedFromInstance { component_instance_index, name }` → `resolve_export_of_instance` → outer-scope Instantiate arg → `CompInstanceProv::Instantiate(rec)` → nested-scope export). The final resolved expression's `["<name>"]` slot is the DESTINATION-scope's core-export name — always the WIT function's own name (`"produce"`), never the SOURCE-scope's instance-import namespace.

The consumer's chain DOES pass through `CompFuncProv::AliasedFromInstance { name: "produce" }` whose `component_instance_index` targets a `CompInstanceProv::Import { name: "prod", .. }` node — but that `"prod"` is discarded at every intermediate step. `extract_simple_alias_ref` only sees the resolved final expression, not the chain.

**The pre-existing helper `resolve_comp_func_to_wit` (`transpile.rs:4139-4204`) already walks this chain and returns the exact `(ns, fname)` set the extractor keyed on.** It is used today for the Step 4b WIT-lookup path (`resolve_export_of_instance_to_wit` at `transpile.rs:4215`) but is not consulted for boundary_sigs key derivation. The fix is to call it on the miss path.

## §4. Fix design

**Shared helper (new)** — `src/emit/transpile.rs`, sited next to `resolve_comp_func_to_wit`:

```rust
/// C6m §Q7 — canonical boundary_sigs lookup keys for a
/// consumer-side bag entry. Returns the bare core-export name FIRST
/// (matches direct-func imports keyed at extraction as bare `fname`)
/// followed by `"{ns}#{fname}"` for every (ns, fname) that
/// `resolve_comp_func_to_wit` reaches — matches instance-wrapped
/// imports keyed at extraction as `format!("{ns}#{fname}")`.
///
/// Symmetric with the two extractor keying sites at transpile.rs:
/// 3157 (instance-wrapped) and 3172 (direct func). Both sides now
/// converge on the same key shape via a single walk primitive.
fn boundary_sig_lookup_keys(
    tree: &ComponentTree,
    wiring: &Wiring,
    scope_path: &[u32],
    core_func_index: u32,
    bare_dst_ref_name: &str,
) -> Vec<String> {
    let mut out: Vec<String> = vec![bare_dst_ref_name.to_string()];
    let Some(scope) = wiring.scopes.get(scope_path) else { return out; };
    let Some(cfp) = scope.core_func_provenance.get(core_func_index as usize)
    else { return out; };
    if let CoreFuncProv::Lower { component_func_index } = cfp {
        for (ns, fname) in resolve_comp_func_to_wit(
            tree, wiring, scope_path, *component_func_index,
        ) {
            out.push(format!("{ns}#{fname}"));
        }
    }
    out
}
```

**BEFORE — `emit_cross_scope_func_ref`, `src/emit/transpile.rs:4841-4864`:**

```rust
for scope_wiring in wiring.scopes.values() {
    if let Some(sig) = scope_wiring.boundary_sigs.get(&dst_ref_name) {
        // ... sig-typed trampoline emit ...
    }
}
```

**AFTER:**

```rust
// C6m §Q7 — walk the bag entry's core-func-provenance chain to
// recover the instance-wrapped import ns, then try both bare and
// `<ns>#<fname>` shapes. `candidate_keys` comes pre-computed from
// the caller (emit_one_core_instance's FromExports arm) so the
// tree/ctx/scope_path parameters don't need to be threaded through
// every intermediate emit path.
for scope_wiring in wiring.scopes.values() {
    for key in &candidate_keys {
        if let Some(sig) = scope_wiring.boundary_sigs.get(key) {
            // ... sig-typed trampoline emit (unchanged body) ...
        }
    }
}
```

**Call-site delta at `emit_one_core_instance`, `src/emit/transpile.rs:6178-6196`:**

```rust
"func" => {
    let raw = resolve_core_func_ref(ctx, tree, wiring, scope_path, e.index)?;
    // C6m §Q7 — supply instance-wrapped-aware lookup keys.
    // extract_simple_alias_ref may not tell us <ns>, so pre-walk.
    let candidate_keys = if let Some((_, bare)) = extract_simple_alias_ref(&raw) {
        boundary_sig_lookup_keys(tree, wiring, scope_path, e.index, &bare)
    } else {
        vec![]
    };
    emit_cross_scope_func_ref(
        ctx, wiring, scope_primaries, scope_path,
        &e.name, &raw, &candidate_keys,
    )
}
```

**Producer keying** — no behavior change. The two extractor sites at `transpile.rs:3157` and `3172` gain a doc-comment cross-reference block pointing to `boundary_sig_lookup_keys` and asserting the shape symmetry ("consumer's `boundary_sig_lookup_keys(..)` returns keys of THIS exact shape; any drift here MUST be mirrored there"). Zero-LoC behavior delta; ~4 lines of comment.

**Why the extra `candidate_keys` parameter and not compute inside `emit_cross_scope_func_ref`?** `emit_cross_scope_func_ref` is called from two sites: FromExports bag emit (line 6188 — has `e.index` in scope) AND `maybe_wrap_top_level_export`'s residual reach (line 4920 — passes empty scope + no core-func-idx). Threading `Option<u32>` for a core-func-idx is uglier than passing the empty candidate list explicitly; the top-level path degrades cleanly (candidate list is `[bare]` only, matching today's behavior).

## §5. Alternatives considered

**Alt A — Iterate all boundary_sigs entries and match any key ending in `#{dst_ref_name}`.** ~4 LoC. Rejected: collision risk — two instance-wrapped imports whose `fname` matches (`"prod#produce"` + `"alt#produce"`) become ambiguous; first-hit-wins is order-dependent on `HashMap` iteration; wrong sig silently substituted for the wrong boundary. The fix would appear to work under fixtures but corrupt any real multi-provider composition.

**Alt B — Insert a bare-`fname` alias entry at extraction time (both keys populated for instance-wrapped imports).** ~2 LoC at `transpile.rs:3157`. Rejected: same collision risk as Alt A (two `prod#produce` + `alt#produce` decls in the same scope collide on the bare alias entry), plus it collides with a direct-func import of the same bare name (a real wac-plug pattern where a top-level func-import shadows a sub-component's instance-wrapped export). Silent last-writer-wins.

**Alt C — Key `boundary_sigs` by (scope_path, comp_inst_idx, fname) tuple.** Rejected: much larger blast radius (touches every extractor and lookup site), and doesn't help — the consumer at emit time only has `(dst_global_ci, dst_ref_name)` from `extract_simple_alias_ref`; it would still need `resolve_comp_func_to_wit` to reach the tuple key. Adds indirection without eliminating the walk.

**Alt D — Resolve the walk once at extraction time and materialize a `HashMap<(String /* fname */), Vec<String /* candidate ns */>>` side table.** Rejected: extraction happens per-scope during the walker pass; the walker at `transpile.rs:3141-3177` sees the DECLARATION, not the eventual instantiation topology. The `ns` in the extractor key IS the decl-time namespace; the walk-time chain that recovers it lives naturally on the consumer side (already implemented as `resolve_comp_func_to_wit`). Doing it at extraction time duplicates logic that already exists.

**Chosen — Alt E (this fix): consumer-side walk + shared helper.** Reuses `resolve_comp_func_to_wit` verbatim (already unit-tested by the WIT-lookup path). ~15 LoC net addition. First-hit-wins order is deterministic (bare-first — preserves fixture 4A byte-identical). Collision-free: the ns in `"{ns}#{fname}"` uniquely identifies the source's instance-import decl, matching the extractor's exact key.

## §6. Test surface impact

**Predicted snapshot deltas** (fixtures currently exhibiting the identity-shim degradation — every hit from §2's grep table except 4A):

| Fixture | Snapshot | Expected delta |
|---|---|---|
| 45-composed-async | `tests/expected/45-composed-async/root.mjs` | `_bag["produce"]` line 1962 expands from 1-line identity shim to full sig-typed trampoline body invoking `_bridgeEndpoint` for the `future<u32>` Endpoint arm (mirrors the shape at line 2004 that already fires in `emit_export_body` for `do-work`). Body captures `_scopeMem["c0"]`/`["c1"]` + `_scopeRealloc[..]`. |
| 46-composed-async-record | line 1975 | Same shape; record payload routes through the sig-typed body's aggregate arm (currently degrades to Phase 2h fail-loud comment — a SEPARATE pre-existing gap; the identity-shim → aggregate-degrade transition is still net-positive because the aggregate arm is what fixture 45's `_bridgeEndpoint` return-arm needs). |
| 46-composed-async-record-pod-runtime | line 2017 | Same shape as 46. |
| 47-composed-async-record-12 | line 1977 | Same shape. |
| 47-composed-async-record-12-runtime | line 2019 | Same shape. |
| 48-composed-async-string | line 1962 | String payload — Endpoint arm with `_writeString`/`_readString` dispatcher. |
| 49-composed-async-error-context | line 1962 | Endpoint arm w/ error-context payload. |
| 49-composed-async-list-handle-string | line 2002 | Endpoint arm w/ `_copyListOfHandleStringTuple` copyCross dispatcher (C6l-widened 10-arg form, per c6l Q7 → c6m §1 lineage). |
| 50-composed-async-stream-error-context | line 1962 | Endpoint arm w/ stream + error-context payloads. |
| 4A-composed-list-handle-string-sync | line 610-621 | **BYTE-IDENTICAL** — bare-first candidate ordering ensures the direct-func-import path continues to hit on iteration 1 exactly as today. Locked as a Fence. |

**Fence #Q7-1** (fixture 4A byte-identical): `diff <(git show e627225:tests/expected/4A-composed-list-handle-string-sync/root.mjs) tests/expected/4A-composed-list-handle-string-sync/root.mjs` = empty post-fix. Any drift = ordering-discipline regression (bare-first violated); investigate before blessing.

**Fence #Q7-2** (`maybe_wrap_top_level_export` residual reach byte-identical): the top-level-export caller of `emit_cross_scope_func_ref` at `transpile.rs:4920` passes an empty `candidate_keys` list; per §4 this degrades cleanly. Fixtures 82 / 92 / others exercising the top-level path must show zero snapshot drift.

**New Layer-1 tests:**
- `p3_c6m_q7_boundary_sig_lookup_keys_bare_first` — asserts `boundary_sig_lookup_keys(...)` returns `[bare, "ns#fname", ...]` in that order for a synthesized Lower-provenance scope with an instance-wrapped import chain.
- `p3_c6m_q7_boundary_sig_lookup_keys_direct_func_import` — asserts the direct-func case returns only `[bare]`.
- `p3_c6m_q7_instance_wrapped_boundary_resolves_through_wrapped_path` — end-to-end assertion on fixture 45's transpile output: `snap.contains("_bag[\"produce\"] = (function")` AND `!snap.contains("_bag[\"produce\"] = ((_fn) => (..._a) => _fn(..._a))")` — locks the identity-shim regression closed.

## §7. Blocker relationship (C6m Option B activation)

C6m Option B — the "non-wac-plug multi-instance sync topology plumbing" — requires per-scope `Scheduler.scopeIndex` values to reach the sig-typed trampoline body's `copyCross` dispatcher so `_translateHandle(srcScopeIdx, dstScopeIdx, ...)` sees distinct source/dest scope indices and mints a fresh dst-scope resource-table slot (see `docs/design-async-phase-c6l-multi-instance-handle-translation.md:262`). Under today's keying gap, the sig-typed body is **never** emitted for instance-wrapped imports — so the C6l-widened `copyCross(..., srcScopeIdx, dstScopeIdx)` arm at fixture 49's `_bridgeEndpoint` return site is only reachable via a fixture 4A-style direct-func-import shape, and the natural composition topology (wac-plug or a downstream orchestrator generating instance-wrapped imports) can never activate Option B.

Post-§Q7 fix, fixtures 45-49 emit the sig-typed body for their `_bag["produce"]` slots and can accept fixture-side plumbing that materializes distinct `srcScopeIdx`/`dstScopeIdx` values via a future arc. Activation of Option B itself — per-scope `.scopeIndex` emit-side computation, non-wac-plug shared-resource-topology fixture, and any breaking-change plumbing for `Scheduler.scopeIndex` construction — is EXPLICITLY OUT OF SCOPE for this arc. §Q7 lands the prerequisite ONLY.

## §8. Verification plan

1. **Build**: `cargo build --release` from the worktree root.
2. **Layer-1 shape tests**: `cargo test --release --test emit p3_c6m_q7_` — all three new tests green.
3. **Snapshot bless (in two phases for auditability)**:
   - Phase 1 — negative-fence dry-run: `cargo test --release --test snapshots 2>&1 | tee /tmp/q7-dry.log`. Every failure must be one of the 9 predicted fixtures from §6 (45, 46, 46-runtime, 47, 47-runtime, 48, 49-error-context, 49-list-handle-string, 50). Fixture 4A must PASS unchanged (Fence #Q7-1). Any single-blob or non-transpile fixture (Consumer-role, e.g. 40-44, 82, 92) must PASS unchanged.
   - Phase 2 — bless: `BLESS=1 cargo test --release --test snapshots`.
4. **Post-bless diff audit**: `git diff --stat tests/expected/` — line count MUST be additive (identity shim was 1 line, trampoline body is ~10-20 lines) with zero non-listed files touched.
5. **Round-trip regression sweep**: `cargo test --release --test roundtrip 2>&1 | tee /tmp/q7-rt.log`. Any test that PASSED at baseline `e627225` MUST still pass; any that were `#[ignore]`d stay ignored. New test wins are OUT OF SCOPE for this arc (roundtrip green-flip belongs to Option B activation).
6. **Fixture 4A byte-identical check**: `git diff tests/expected/4A-composed-list-handle-string-sync/root.mjs` = empty. Any drift here is a critical regression — investigate before continuing.
7. **Fixture 45 positive-assertion sanity**: `rg -n '_bag\["produce"\] = \(function' tests/expected/45-composed-async/root.mjs` returns exactly one hit; `rg -n '_bag\["produce"\] = \(\(_fn\) => \(\.\.\._a\)' tests/expected/45-composed-async/root.mjs` returns ZERO hits.

## §9. Rollback plan

Single-file source change (`src/emit/transpile.rs`) + snapshot rebless. Rollback:

1. `git revert <fix-commit>` reverses both the emit code change and the snapshot rebless in one atomic op (the fix lands as a single commit per §8 discipline: source + snapshots + Layer-1 tests together).
2. If a partial-rollback is needed (e.g., Layer-1 tests are correct but snapshots reveal a hidden issue), revert only the snapshot diff via `git checkout e627225 -- tests/expected/` and add `#[ignore]` to the three new Layer-1 tests with a comment citing the deferred re-bless.
3. Fixture 4A remains functional under rollback (its pre-fix path uses only the bare-name lookup which is preserved in Alt E's bare-first ordering) — no regression risk to the C6m Step 1-3 landing.

There is no runtime prelude (`src/marshal.rs`) or fixture-WAT change in this arc, so no third-order rollback surface exists.

## §10. Follow-ups spawned

- **None from within this arc.** The aggregate-arm degradation warned about in §6 (fixtures 46/47's `_bag["produce"]` transitioning from identity-shim to sig-typed body) did NOT manifest as a fail-loud Phase 2h comment — the emit path correctly recognises the tuple<u32,u32> / tuple<u32,u32,u32> record payloads as `WitPrimType::RecordPod` and routes through the `_copyBytes(m, src, m, dst, N)` byte-copy arm with the right size/align. No follow-up arc needed for the aggregate arm on 46/47.
- **Extractor gap surfaced and fixed as part of this arc (deviation from §1 out-of-scope).** The design's §1 asserted the extractor at `transpile.rs:3157` was already canonical; empirically it was NOT populating `boundary_sigs` for instance-wrapped imports whose func-type is defined at the enclosing scope and referenced via an `alias outer $consumer $produce_ty` inside the instance-type decl. `walk_instance_decls` was only carrying the outer TYPE aliases into `inner_defined` (for value-type layout) and not the outer FUNC types into `inner_funcs`, so subsequent `Export{Func(fidx)}` decls found no `WitSig` to insert into `func_exports` → the extractor produced an empty `boundary_sigs` map for scope [1] of every 45-50 fixture. Fixed in-arc by extending `walk_instance_decls` to accept `outer_funcs: &[&HashMap<u32, WitSig>]` and mirroring the outer-alias lookup in the func namespace. This is a producer-side change that the design explicitly listed as out-of-scope — it is documented as a deviation in §11 rather than spawned as a follow-up because without it the consumer-side fix would be inert. Fixture 4A byte-identical (Fence #Q7-1) preserved because 4A imports `produce` as a direct func at scope [1], not through an outer-aliased func-type inside an instance-import decl, so the extractor's line 3184-3191 direct-func path already keyed `boundary_sigs["produce"]` correctly with no change needed.

## §11. POST-VERIFY OUTCOME

**Landed on branch `phase-c-c6m-q7-boundary-sigs`.**

**Snapshot deltas vs §6 predictions — MATCH EXACTLY.** All 9 predicted fixtures rebless with `_bag["produce"]` growing +12/-1 lines each from the 1-line identity shim `((_fn) => (..._a) => _fn(..._a))(_instances[0]["produce"])` to the full sig-typed trampoline body invoking `_bridgeEndpoint`. Post-bless `git diff --stat tests/expected/` reports:

| Fixture | Actual delta | Predicted delta |
|---|---|---|
| 45-composed-async | +12/-1 | Endpoint arm w/ future<u32> `_bridgeEndpoint` copy/serialize scalar dispatchers ✓ |
| 46-composed-async-record | +12/-1 | Same shape; record payload — POD-aggregate (8-byte tuple<u32,u32>) routes through `_copyBytes(m, src, m, dst, 8)` byte-copy arm (NOT fail-loud degrade — see §10 warning-resolved note) ✓ |
| 46-composed-async-record-pod-runtime | +12/-1 | Same shape as 46 ✓ |
| 47-composed-async-record-12 | +12/-1 | Same shape; 12-byte POD tuple<u32,u32,u32> → `_copyBytes(..., 12)` ✓ |
| 47-composed-async-record-12-runtime | +12/-1 | Same shape ✓ |
| 48-composed-async-string | +12/-1 | Endpoint arm w/ `_copyString` copyCross dispatcher ✓ |
| 49-composed-async-error-context | +12/-1 | Endpoint arm w/ `_bridgeErrorContext` copyCross dispatcher ✓ |
| 49-composed-async-list-handle-string | +12/-1 | Endpoint arm w/ C6l-widened 10-arg `_copyListOfHandleStringTuple(..., srcScopeIdx, dstScopeIdx)` copyCross dispatcher forwarding LIVE bindings (NOT the dormant-fallback `undefined, undefined` pair) ✓ |
| 50-composed-async-stream-error-context | +12/-1 | Endpoint arm w/ stream + error-context payloads (`_bridgeErrorContext`) ✓ |
| 4A-composed-list-handle-string-sync | 0 (byte-identical) | Fence #Q7-1 PRESERVED — bare-first candidate ordering hits on iteration 1 ✓ |

**Fence #Q7-1 PRESERVED** — `git diff tests/expected/4A-composed-list-handle-string-sync/root.mjs` = empty post-fix. Verified.

**Fence #Q7-2 PRESERVED** — top-level-path fixtures (82, 92, others) show zero snapshot drift. `emit_cross_scope_func_ref` with an empty `candidate_keys` list falls back to `[dst_ref_name]` (single-key lookup, same as pre-§Q7 shape); `maybe_wrap_top_level_export` at `transpile.rs:4879` does not call `emit_cross_scope_func_ref` at all (it calls `emit_cross_scope_trampoline` directly), so its residual reach carries zero risk. Verified.

**Fixture 45 positive-assertion sanity (§8 step 7).** `rg -n '_bag\["produce"\] = \(function' tests/expected/45-composed-async/root.mjs` returns exactly one hit; `rg -n '_bag\["produce"\] = \(\(_fn\) => \(\.\.\._a\)' tests/expected/45-composed-async/root.mjs` returns zero hits. Verified.

**Regression sweep.** `cargo test --release` — all 201 tests pass (0 failed, 3 ignored pre-existing blockers on C8-runtime-fixup-3). `cargo test --release --features asyncify` — all pass (dual-blob layout snapshot included). No previously-passing test regressed. Task discipline preserved: 3 ignored roundtrip tests continue to reference their pre-existing C8-runtime-fixup-3 blocker with unchanged ignore reasons.

**Layer-1 tests.** Three new `p3_c6m_q7_*` tests landed in `src/emit/mod.rs`:
- `p3_c6m_q7_boundary_sig_lookup_keys_bare_first` — locks fixture 4A's sig-typed body via bare-first ordering (Fence #Q7-1 assertion).
- `p3_c6m_q7_boundary_sig_lookup_keys_direct_func_import` — asserts fixture 4A's direct-func-import bare `"produce"` key hit reaches the sig-typed body (scope memory + realloc captures).
- `p3_c6m_q7_instance_wrapped_boundary_resolves_through_wrapped_path` — asserts fixture 45's `_bag["produce"]` reaches the sig-typed body via the `"prod#produce"` fallback key AND the identity-shim regression is CLOSED.

The pre-existing `p3_c6m_pump_path_unchanged` test was updated in-arc: post-§Q7 fixture 49 has 3 `_copyListOfHandleStringTuple(` occurrences (was 2), the new one being the sig-typed cross-scope arm using LIVE `srcScopeIdx, dstScopeIdx` (not the C6m dormant-fallback `undefined, undefined` pair). Test comments updated to reflect the new invariant.

**Deviation from design §1 out-of-scope.** The producer-side extractor at `walk_instance_decls` needed extension to handle func-typed outer aliases inside instance-import decls (see §10 second bullet). Without this, `boundary_sigs` was empty for all 9 target fixtures and the consumer-side fix alone would have been inert. Documented in §10 rather than spawned as a follow-up because it is prerequisite to the §Q7 landing itself.

**Aggregate-arm degradation on fixtures 46/47 — DID NOT MANIFEST.** The design's §6 warning about the aggregate arm degrading to a Phase 2h fail-loud comment did not fire. Both fixtures emit the `_copyBytes(m, src, m, dst, N)` POD-aggregate byte-copy arm cleanly (`size: 8, align: 4` for 46 and `size: 12, align: 4` for 47). The RecordPod recognition path handles the tuple payloads without falling through to the fail-loud stub. No follow-up needed.

---

### Critical Files for Implementation

- src/emit/transpile.rs
- tests/expected/45-composed-async/root.mjs
- tests/expected/4A-composed-list-handle-string-sync/root.mjs
- tests/fixtures/wat/45-composed-async.wat
- docs/design-async-phase-c6m-sig-typed-trampoline-list-arm.md
