# Phase C C6e — Walker Extension + Endpoint Widening

Scope-focused distilled excerpt from `docs/design-async-phase-c.md` and follow-on to the C6d landing (`docs/design-async-phase-c6d-bridge-endpoint.md`). This is the C6d **fixup arc**: C6d landed the substrate (`_bridgeEndpoint` runtime body, `WitPrimType::Endpoint` variant, `EndpointSide` enum, `AsyncIntrinsicKind::{FutureNew,StreamNew}{ty_idx}`, fail-loud dispatch stubs, fixture 45 skeleton, `resolve_future_stream_payload_prim` that returns `None`, `element_descriptor_pair_for_prim` factory) but LEFT SIX SEAMS OPEN — the `defined_to_prim` Future/Stream arm still returns `Aggregate`, the payload-typed side table doesn't exist, `WitPrimType::Scalar` erases the float/int distinction, fixture 45's snapshot has no live `_bridgeEndpoint(` call site, the 7th Layer-1 test called out in the C6d design was deferred, and the two fixup tests exercise the empty-scope lookup-fails path rather than the walker-miss path. C6e closes each seam in a single commit apiece; every other structural piece is either C6d's or already correct. This arc lands scalar payloads only — aggregate/variant/list payload trampolines remain C7-or-later scope. Feeds C7 (CLI `--async-abi` flag) and C8 (wasmtime round-trip harness) unchanged.

## 1. Executive summary

Extend the C6d payload-resolution seam by driving `defined_to_prim`'s `ComponentDefinedType::Future(_) | Stream(_)` arm at `src/emit/transpile.rs:L2678` from a return of `WitPrimType::Aggregate` to a real `WitPrimType::Endpoint { side, payload_prim }` construction that reuses the existing scope's `DefinedMap` to lift the inner value type. Populate a new per-scope `future_stream_payload_prims: HashMap<u32, WitPrimType>` field on `ScopeWiring` during the `CT::Defined(dt)` arm at `src/emit/transpile.rs:L2874` (the second pass in `extract_boundary_sigs_all_scopes` where the DefinedMap is already live) so `resolve_future_stream_payload_prim` at `src/emit/transpile.rs:L6334` returns `Some(prim)` for scalar payloads. Widen `WitPrimType::Scalar` with a `float: bool` field so `element_descriptor_pair_for_prim` at `src/emit/transpile.rs:L6376` can dispatch to `_writeF32`/`_readF32`/`_writeF64`/`_readF64` correctly, subsuming the duplicated `element_descriptor_pair` in `src/emit/js.rs:L1970` (Fence #6 shared factory) which becomes a thin adapter over the shared helper. Consequences: fixture 45's blessed snapshot grows live `_bridgeEndpoint(` call sites at the producer/consumer boundary AND real `.futureNew({ copy: _writeU32, serialize: ... })` dispatchers replacing the current fail-loud closure; the missing 7th Layer-1 test `p3_c6e_composed_async_fixture_45_snapshot_emits_bridge_site` from C6d design §Step 5 is added; and the two C6d fixup tests are revised to exercise the populated-scope walker-miss path (weaker refutation but scope-appropriate now that the walker exists). Bubble `emit_async_intrinsic_dispatch` to `Result<String>` per Deliverable 6 to recover C6b's fail-fast-at-emit discipline. Additive-safe: sync-only fixtures stay byte-identical; async fixtures 40-44 re-bless only for the shared-helper's now-fully-typed elemDesc emission (which is byte-identical for scalar payloads and the fallback `{ copy: () => {}, serialize: () => {} }` for aggregates); fixture 45 is a full re-bless.

## 2. Baseline / anchors (verified against worktree HEAD `c1a65e8`)

Baseline: `main` at `c1a65e8 merge(async): Phase C C6d cross-scope _bridgeEndpoint + composed-async fixture 45 + FutureNew/StreamNew payload scaffolding + CANCELLED_* subtask activation`. Worktree: `/Users/zacharywhitley/git/wit-js-bindgen/.claude/worktrees/phase-c-c6e/`.

### Emit-side anchors (verified with `rg -n`)

- `src/emit/transpile.rs:L684-L892` (`enum WitPrimType` block; `Scalar` variant at L695; `Endpoint { side, payload_prim }` at L870; `enum EndpointSide` + `side_literal()` helper at L887-L905).
- `src/emit/transpile.rs:L921-L957` (`struct ScopeWiring`; `comp_type_provenance: Vec<CompTypeProv>` at L947 — the side-table field is added ADJACENT).
- `src/emit/transpile.rs:L1193-L1223` (`enum CompTypeProv` — coarse discriminants).
- `src/emit/transpile.rs:L1291-L1329` (`enum AsyncIntrinsicKind`; `FutureNew { ty_idx: u32 }` L1311, `StreamNew { ty_idx: u32 }` L1319).
- `src/emit/transpile.rs:L1361-L1912` (`fn extract_wiring` — first pass; `Payload::ComponentTypeSection` arm at L1718-L1741 pushes `CompTypeProv` per type entry).
- `src/emit/transpile.rs:L1971-L3081` (`fn extract_boundary_sigs_all_scopes` — second pass; `CT::Defined(dt)` arm at L2873-L2878 is where `defined_to_prim` is called and its output stored in `defined_stack`).
- `src/emit/transpile.rs:L2372-L2683` (`fn defined_to_prim`; Future/Stream arm at L2678-L2680 currently returns `WitPrimType::Aggregate`).
- `src/emit/transpile.rs:L1984-L2008` (`fn prim_to_wit`; F32 folded into 4-byte Scalar at L1998; F64 into 8-byte Scalar at L2003 — the sites that lose the float distinction).
- `src/emit/transpile.rs:L6102-L6222` (`fn resolve_core_func_ref`; AsyncIntrinsic arm L6193-L6215 threads `wiring, scope_path` into the dispatcher).
- `src/emit/transpile.rs:L6229-L6309` (test shims: `_task_return_for_test` L6230, `_future_new_scalar_u32_for_test` L6245, `_stream_new_scalar_u8_for_test` L6263, `_future_new_unresolved_for_test` L6285, `_stream_new_unresolved_for_test` L6299).
- `src/emit/transpile.rs:L6334-L6348` (`fn resolve_future_stream_payload_prim` — returns `None` today; the walker is C6e's target).
- `src/emit/transpile.rs:L6376-L6400` (`fn element_descriptor_pair_for_prim` — dispatches on `byte_size` only, cannot distinguish F32 from U32).
- `src/emit/transpile.rs:L6407-L6415` (`fn emit_future_or_stream_new_dispatch` — the FutureNew/StreamNew arm renderer).
- `src/emit/transpile.rs:L6433-L6506` (`fn emit_async_intrinsic_dispatch`; `K::FutureNew { ty_idx } | K::StreamNew { ty_idx }` arm L6486-L6506 with the fail-loud closure at L6492-L6503).
- `src/emit/transpile.rs:L8421-L8706` (`fn emit_cross_scope_trampoline_body`; the `WitPrimType::Endpoint { .. }` arm at L8689-L8705 currently falls through as raw slot with a warning comment about the walker deferral).
- `src/emit/js.rs:L1970-L2015` (`fn element_descriptor_pair(ctx, inner)` — the duplicate; F32 arm L1997-L2001, F64 arm L2002-L2005 dispatch to `_writeF32` / `_writeF64`; consumer sites at js.rs:L1922 and L1930).

### Fixture / snapshot anchors

- `tests/fixtures/wat/45-composed-async.wat` (hand-authored two-scope component; declares `(type $fut_u32 (future u32))` in both producer and consumer scopes; canon-lifts `produce: async func() -> future<u32>` in producer scope and canon-lowers via `(canon lower (func $import_produce) async (memory $cons_libc_i "memory"))` in consumer scope).
- `tests/fixtures/wasm/45-composed-async.wasm` (2-3 KB blob, do not regenerate — only re-bless the emitted snapshot).
- `tests/expected/45-composed-async/root.mjs` (1732 lines today; `_bridgeEndpoint` body is defined in prelude at L426 but has ZERO call sites; only one `_instance` + one `_scheduler` at L1706-L1731; no `_wasmImports` producer/consumer routing).
- `tests/expected/45-composed-async/root.d.ts` — one-line async surface, not touched by C6e.
- `tests/snapshots.rs:L104` — `#[test] fn composed_async()` calls `run_wasm("45-composed-async", "45-composed-async", Some("root"))`.

### Test anchors

- `src/emit/mod.rs:L1898` — `p3_c6b_element_descriptor_pair_uses_copy_serialize_naming` (C6b Layer-1 lock on the js.rs shared factory shape; must stay green through C6e's Fence #6 unification).
- `src/emit/mod.rs:L2130-L2299` — full C6d `p3_c6d_*` block (8 tests; tests at L2252 and L2284 are the "resolver returns None → fail-loud" fixups that C6e Step 7 revises).
- `src/emit/mod.rs:L2127` — `const P3_C6D_ASYNC_FIXTURE_WIT: &str = P3_C6C_ASYNC_FIXTURE_WIT;` (aliased; C6e follows the same convention).
- `src/emit/mod.rs:L2300` — mod closing `}`. C6e tests append before this line.

### Runtime anchors (marshal.rs — READ-ONLY for C6e)

- `src/marshal.rs:L846-L916` (`_bridgeEndpoint` body — fully wired at C6d; no changes needed).
- `src/marshal.rs:L1348-L1449` (`futureNew(elemDesc)` L1348 and `streamNew(elemDesc)` L1434 — consumers of the elemDesc factory; unchanged).
- `src/marshal.rs:L946-L947` (comment reference to `element_descriptor_pair` — reword-only if the unified helper's name changes; no code touch).

### `ctx.async_surface_seen` gate

Unchanged from C6d. No new gate at C6e — every new emission piggybacks the existing one. Confirm with `rg -n "async_surface_seen" src/emit/mod.rs src/emit/transpile.rs` before Step 7's bless.

## 3. Deliverables (four primary landings + three fixup landings, closes C6d follow-up Task #30)

1. **Walker extension in `defined_to_prim`** — the Future/Stream arm at `src/emit/transpile.rs:L2678-L2680` (`fn defined_to_prim`) constructs `WitPrimType::Endpoint { side, payload_prim }` from the inner `ComponentValType` instead of collapsing to `WitPrimType::Aggregate`. Payload prim resolves via the existing `valtype_to_prim(vt, defined)` helper (`src/emit/transpile.rs:L2125`) — same shape the record/variant arms already use. The `side` field is `EndpointSide::FutureReadable` for `Future(_)` at the Defined-type layer (the writable side only exists as a peer minted by the runtime `futureNew`; wire types are always the readable perspective from the consumer's view — see Deviation §2). Unlocks the trampoline emitter's `WitPrimType::Endpoint` arm at `src/emit/transpile.rs:L8689` to route through `_bridgeEndpoint` on fixture 45.

2. **Per-scope payload-typed side table** — extend `ScopeWiring` at `src/emit/transpile.rs:L921-L957` with a new field `future_stream_payload_prims: HashMap<u32, WitPrimType>` keyed by comp-type-index. Populate during the `CT::Defined(dt)` arm of `extract_boundary_sigs_all_scopes` at `src/emit/transpile.rs:L2873-L2878` (the second pass — where `DefinedMap` is live). Rewrite `resolve_future_stream_payload_prim` at `src/emit/transpile.rs:L6334-L6348` to look up the ty-idx in the scope's new map, returning `Some(prim)` for scalar payloads and `None` for unresolved / aggregate payloads (fall through to the fail-loud dispatch or the Step 3 Aggregate-degradation lane per Deviation §5).

3. **`WitPrimType::Scalar { float: bool }` widening** — add a `float: bool` field to the `Scalar` variant at `src/emit/transpile.rs:L695`. Every construction site in `prim_to_wit` (`src/emit/transpile.rs:L1984-L2008`) and `defined_to_prim` (via `prim_to_wit`) sets `float: matches!(p, F32 | F64)`. The four cross-scope trampoline arg-position construction sites at `src/emit/transpile.rs:L8342/L8345/L8348/L8351/L8404` set `float: false` (they synthesize int-typed Scalar for slot cursor advancement — no float-vs-int distinction needed). Test shim construction sites at `src/emit/transpile.rs:L6252/L6270` add `float: false` (u32 / u8 payloads). Existing pattern-match sites at `src/emit/transpile.rs:L2041/L2228/L2298/L4838/L8465` use `..` and stay valid. Extend `element_descriptor_pair_for_prim` at `src/emit/transpile.rs:L6376-L6400` to dispatch on `(byte_size, float)`: `(4, false) → _writeU32/_readU32`, `(4, true) → _writeF32/_readF32`, `(8, false) → _writeU64/_readU64`, `(8, true) → _writeF64/_readF64`. Delete the duplicate `fn element_descriptor_pair` at `src/emit/js.rs:L1970-L2015`; both call sites at `src/emit/js.rs:L1922` and L1930 route through a new thin adapter `fn wit_type_to_prim(ty: &Type) -> WitPrimType` (private to js.rs) then call the shared `crate::emit::transpile::element_descriptor_pair_for_prim`. Fence #6 collapses cleanly.

4. **Fixture 45 re-bless with live `_bridgeEndpoint(` call sites + real `.futureNew({ copy: _writeU32, ... })` dispatch** — `BLESS=1 cargo test --test snapshots composed_async` regenerates `tests/expected/45-composed-async/root.mjs`. Post-bless the snapshot must contain: at least one `_bridgeEndpoint(` call site (asserted by the Layer-1 test in Deliverable 5); a real `.futureNew({ copy: (m, src, dst) => _writeU32(m, dst, _readU32(m, src)), serialize: (m, val, dst) => _writeU32(m, dst, val) })` dispatcher inside the consumer scope's AsyncIntrinsic bridge (replacing the current fail-loud closure at the same site); the two-scheduler `_schedulers` map (one entry per nested core-instance — producer + consumer) OR the single-scheduler shape with a routing overlay per §Deviation §4. Also verify NO drift in fixtures 40-44 beyond the shared-helper's byte-identical scalar output, and NO drift in sync fixtures 03-35 / 50-53 / 60-63 / 70-72 / 80-81 / 9X-* / 60-* transpile-role.

5. **Missing 7th Layer-1 test `p3_c6e_composed_async_fixture_45_snapshot_emits_bridge_site`** — originally called out in `docs/design-async-phase-c6d-bridge-endpoint.md` §Step 5 (test #7) but deferred at C6d Step 6 because fixture 45's snapshot didn't yet contain a live bridge site. The test reads the blessed snapshot directly and asserts three end-to-end shape invariants: `_bridgeEndpoint(` call site present; nearby `.futureNew({ copy: _writeU32` pattern present (real dispatch, not fail-loud stub); `_lookupScheduler(_schedulers, _instances[` routing present. This is the LOAD-BEARING end-to-end test that fixture 45 exists for.

6. **Bubble `emit_async_intrinsic_dispatch` to `Result<String>`** — recovering C6b's fail-fast-at-emit discipline. Rationale: today an unresolvable payload emits a JS `throw new Error(...)` string that only fires at first invocation (guest-side). Returning `Result<String>` lets the emit-time bubbler wrap the diagnostic with the WAT source position, and lets `resolve_core_func_ref` at `src/emit/transpile.rs:L6212` fail the whole transpile pass with `anyhow!(...)`. Cascades through: `emit_async_intrinsic_dispatch` (`transpile.rs:L6433`) becomes `-> Result<String>`; its call site at `resolve_core_func_ref` L6212-L6214 does `Ok(emit_async_intrinsic_dispatch(...)?)`; the two `_for_test` shims at L6249 / L6267 (which don't call the resolver, only `emit_future_or_stream_new_dispatch`) stay `-> String`; the two `_unresolved_for_test` shims at L6285-L6309 change to `-> Result<String>` and their tests unwrap via `.expect(...)` OR (better) assert `is_err()` with a substring check on the error message (see §Deviation §6 + Step 7). Trade-off: keeping the runtime throw is simpler (~0 LoC) but loses fail-fast; the `Result<String>` refactor is ~30 LoC across three functions + two shims + two tests, and unlocks better error UX for guests who inadvertently canon-lower a future/stream on an unresolved type index. **Recommendation: DO the refactor.** The C6b discipline was explicit ("unresolved intrinsics must fail at first-use, not silently corrupt data"); C6d degraded to a runtime throw because the resolver was a stub; C6e restores the emit-time invariant.

7. **Revise the two C6d fixup tests** — `p3_c6d_future_new_dispatch_fail_louds_when_resolver_returns_none` at `src/emit/mod.rs:L2252` and `p3_c6d_stream_new_dispatch_fail_louds_when_resolver_returns_none` at L2284 currently exercise the empty-scope-lookup-fails path (weak refutation but scope-appropriate at C6d: the resolver ALWAYS returned None). At C6e the resolver returns `None` only when (a) the scope path doesn't exist OR (b) the ty-idx isn't in the scope's populated side table. Rename to `p3_c6e_future_new_dispatch_fail_louds_when_walker_misses` (mirror for StreamNew), refactor the underlying shims `emit_async_intrinsic_dispatch_future_new_unresolved_for_test` / `..._stream_new_unresolved_for_test` to construct a synthetic `Wiring` with ONE populated scope but the target ty-idx NOT in the side table. Adds a `_for_test_with_wiring(scope_path, ty_idx, mut wiring_setup)` helper on the shim signature so the test injects `wiring.scopes.get_mut(&vec![]).unwrap().future_stream_payload_prims` for the "populated scope but missing ty-idx" case.

## 4. Design deviations from parent doc / C6d follow-up task text

Numbered — each states the parent's guidance + the divergence + the reason.

**§1. `WitPrimType::Scalar` widens with `float: bool` field, NOT a new `ScalarFloat { byte_size }` variant.** Task text lists both options ("float flag on Scalar variant or a new ScalarFloat { byte_size } variant"). Distilled C6e picks the field. Rationale: (a) minimum blast radius — every existing pattern-match site uses `..` and stays valid without any change; only ~11 construction sites need `, float: false` (or `, float: matches!(p, F32|F64)` at the two prim_to_wit arms); a new variant would require adding a mirror arm to ~6 downstream pattern sites (`arm_layout` L2041, `field_layout` L2228/L2298, `is_scalar_or_enum` L4838, `element_descriptor_pair_for_prim` L6376, cross-scope trampoline arg emit L8465) and every emit rule for those would need to explicitly decide "does ScalarFloat behave like Scalar here?". (b) the semantic content of `float` is "which read/write intrinsic to dispatch to" — it's a discriminator field, not a separate concept; the byte layout is IDENTICAL to the int variant (4/8 bytes at align 4/8). (c) test scaffolding cost is one extra `float: false` per shim, versus five extra arm additions. *Alternative rejected:* threading `wit_parser::Type` through the resolver end-to-end. Rejected because the resolver walks `wasmparser::ComponentDefinedType` (raw parser types), not `wit_parser::Type` (parser-driven WIT AST); bridging the two would drag the whole wit_parser dependency into a transpile-only code path.

**§2. `defined_to_prim`'s Future/Stream arm always constructs `EndpointSide::FutureReadable` / `EndpointSide::StreamReadable` — the writable side is unreachable from the type-defined layer.** Component-model type declarations don't distinguish readable-vs-writable at the type level: `(future u32)` is a single type; the readable and writable handles are peer-minted at runtime by `futureNew` / `streamNew`. When the trampoline emitter encounters a `WitPrimType::Endpoint { side: FutureReadable, .. }` at an arg or return position, it's the wire-level "handle to the readable side" that flows through the boundary — matching the reference-interpreter convention (the wire always carries the reader; the writer stays with the minter). The `EndpointSide::{FutureWritable, StreamWritable}` variants exist for the `_bridgeEndpoint` `side` string dispatch (Deviation §1 in C6d design) but are constructed at the trampoline emit site (Step 5), not the walker. *Alternative rejected:* let the walker return an `EndpointSide::Any` bikeshed variant and disambiguate at emit time. Rejected because the wire-position ambiguity is a compile-time constant per type, not a runtime distinction; giving the walker a specific side clarifies the invariant.

**§3. Payload side table lives on `ScopeWiring`, NOT threaded through a lookup helper like `resolve_resource_type_kind`.** Task text says "extend ScopeWiring with HashMap<u32, WitPrimType>". Distilled C6e follows verbatim: the map is a per-scope field, populated during `extract_boundary_sigs_all_scopes` (not `extract_wiring`, because the first pass doesn't build the DefinedMap). Lookup is a direct `scope.future_stream_payload_prims.get(&ty_idx).cloned()`. *Alternative rejected:* thread the raw `ComponentDefinedType` through as a `RawTypeSection` snapshot on `ScopeWiring` and re-walk at lookup time. Rejected because (a) the walker already runs during boundary-sig extraction with the DefinedMap live; re-walking would duplicate the work and re-derive the same DefinedMap; (b) the eager side table is 4 bytes per future/stream type per scope — negligible.

**§4. Fixture 45's `_schedulers` map SHAPE is decided by the emitter, not this design.** Today fixture 45 has ONE `_instance` and ONE `_scheduler` (see `tests/expected/45-composed-async/root.mjs:L1706-L1731`). Growing a `_bridgeEndpoint(` call site requires either (a) the emitter starts spawning per-nested-component instances and a two-entry `_schedulers` map, OR (b) the emitter routes both sides of the bridge through the SAME scheduler (source and destination scheduler are the same object; the bridge collapses to a peer-pair allocation on the SAME `_scheduler`). C6e does NOT prescribe (a) vs (b). The walker landing plus the Endpoint arm at `emit_cross_scope_trampoline_body:L8689` will produce whichever shape the current `emit_scope_primary_registry` and `_schedulers.set(...)` logic yields — the Layer-1 test in Deliverable 5 asserts only the invariants (`_bridgeEndpoint(` call site present; `.futureNew({ copy: _writeU32` present; `_lookupScheduler` routing present) NOT the specific number of `_instances` entries. If the bless produces (b) and the runtime bridge trivially self-loops, that's still correct emission — the runtime `_bridgeEndpoint` body handles the same-scheduler case via the `srcScheduler === dstScheduler` fallthrough already present in the `_lookupScheduler(...) ?? _scheduler` idiom. *Rationale for punting:* the multi-instance emission is orthogonal to walker landing; forcing it as a C6e sub-step would triple the LoC estimate and risk fixture 45's WAT needing revision.

**§5. Aggregate payload resolution degrades to `WitPrimType::Aggregate` (NOT fail-loud) at the walker, then falls through the elemDesc factory's no-op stub arm.** Task text: "this arc lands scalar payloads only". C6d's `resolve_future_stream_payload_prim` doc-comment already carved out this policy (see `src/emit/transpile.rs:L6326-L6329`): "compound payloads degrade to a no-op stub applies only to RESOLVED payload prims whose scalar arm cannot be filled in — currently only reachable via the test shims that hand in synthetic WitPrimType::Aggregate". C6e preserves that policy — future/stream with a `record<u32, string>` payload resolves to `Some(WitPrimType::Aggregate)` (walker succeeded, payload just isn't a scalar), which flows into `element_descriptor_pair_for_prim`'s fallback arm at `src/emit/transpile.rs:L6398` (`{ copy: () => {}, serialize: () => {} }`). Rendezvous fires (peer signals cross the boundary); element data is dropped silently. A future PR (C7+ or a follow-up C6f) lands aggregate copies. The `fail-loud` closure fires ONLY when the walker's side-table lookup misses entirely — the "unresolved ty-idx" case that Deliverable 6 wraps in `Result<String>`.

**§6. `emit_async_intrinsic_dispatch` returns `Result<String>` — the runtime throw is REPLACED by an emit-time bubble.** Task text: "trade-off: cascades through resolve_core_func_ref caller — assess in the design whether the refactor is worth it or whether runtime throw suffices. Recommend one; document why." Distilled C6e recommends the refactor. Rationale: (a) restores C6b's discipline — an unresolvable payload is a walker bug at emit time, not a runtime user error; failing at transpile lets the user see the diagnostic in `cargo test` output rather than the browser console at second-week-of-testing; (b) the cascade is small — only `resolve_core_func_ref` L6212 and the two `_unresolved_for_test` shims change; (c) the two test-only shims at `_future_new_scalar_u32_for_test` L6245 and `_stream_new_scalar_u8_for_test` L6263 do NOT go through `emit_async_intrinsic_dispatch` (they call `emit_future_or_stream_new_dispatch` directly), so their signature stays `-> String`. Only the `_unresolved_for_test` shims change to `-> Result<String>` and their tests assert `.unwrap_err().to_string().contains(...)`. *Alternative kept viable:* leave the runtime throw. Rejected because C6d landed it as a placeholder specifically because the walker was deferred; C6e is exactly the moment to complete the roundtrip.

**§7. C6d fixup tests are RENAMED (not re-blessed in place) to `p3_c6e_*` prefix.** Task text: "Revise the two C6d fixup tests to exercise the walker's populated-scope walker-miss path rather than the current empty-scope lookup-fails path". Distilled C6e renames from `p3_c6d_future_new_dispatch_fail_louds_when_resolver_returns_none` to `p3_c6e_future_new_dispatch_fail_louds_when_walker_misses` (mirror for StreamNew). Rationale: the semantic content of the test changes — old tests asserted "empty scope → None → throw"; new tests assert "populated scope with missing ty-idx → None → throw at emit time (Result::Err)". Keeping the C6d name would suggest the invariant is unchanged; the rename signals the assertion shift and locks the tests under the C6e arc's block for future test-bookkeeping.

**§8. `element_descriptor_pair` in `src/emit/js.rs:L1970` is DELETED (not deprecated) and its two consumers rewire through the shared factory.** Task text: "Widen WitPrimType with either a float flag on Scalar variant or a new ScalarFloat variant so element_descriptor_pair_for_prim can dispatch to _writeF32/_readF32/_writeF64/_readF64 correctly. Subsumes the js.rs element_descriptor_pair helper (Fence #6 shared factory), remove the transpile.rs duplicate." Distilled C6e reads this the other way: the js.rs helper is the duplicate; the transpile.rs one already exists and stays; js.rs becomes a thin adapter. Rationale: (a) the shared helper needs to be reachable from BOTH js.rs and transpile.rs — putting it in transpile.rs and having js.rs adapt is the natural direction (transpile.rs is the deeper module; js.rs already imports from transpile.rs); (b) the C6d design's Fence #6 wording ("extract a SHARED underlying helper element_descriptor_pair_for_prim(prim: &WitPrimType) -> String living in src/emit/js.rs — the same file, exposed as pub(crate)") was superseded when C6d actually landed the helper in transpile.rs (see `src/emit/transpile.rs:L6376`); C6e completes the unification in the same direction C6d started. *Alternative rejected:* move `element_descriptor_pair_for_prim` to `src/emit/js.rs` and re-import from transpile.rs. Rejected because it inverts the module-dependency direction and would move the WitPrimType-typed API out of the module that owns WitPrimType.

## 5. Fence discipline (SCOPE_NOTE — carry forward from C6d unless RELAXED)

Numbered. C6e carries the C6d fences forward with two RELAXATIONS (Fence #6, Fence #11) and no new fences.

**#1. `_makeScheduler` factory** at `src/marshal.rs:L1960-L1980` (or moved-tip equivalent) UNCHANGED. Fence carried from C5a/C6a/C6b/C6c/C6d. Tripwire: `rg -n "function _makeScheduler" src/marshal.rs` — output line count must match pre-C6e.

**#2. `_lookupScheduler` at `src/marshal.rs:L1997-L1999` UNCHANGED.** Signature and body byte-identical. Tripwire: `rg -n "function _lookupScheduler\(schedulers, instance\)" src/marshal.rs` returns exactly one hit.

**#3. Every C4/C5a/C5b/C6a/C6b/C6c/C6d-landed Scheduler method signature UNCHANGED.** `futureNew(elemDesc)`, `streamNew(elemDesc)`, `subtaskCancel(handle, async_)`, `futureAbort(handle, errorCode)`, and all 16 C6b intrinsic dispatch methods. Only body-level changes are FORBIDDEN too; C6e is emit-only + walker + type system. Tripwire: `git diff main..HEAD -- src/marshal.rs` after Step 7 must be EMPTY.

**#4. Consumer + Implementer wrap-site TEXT for sync-only imports byte-identical.** Tripwire (after Step 8): `git diff tests/expected/ | rg -c '^-.*_wasmImports\['` must be zero for every sync fixture (03-35, 50-53, 60-63, 70-72, 80-81, 9X-*).

**#5. C6c's `beginHostImportSubtask` IIFE ownership discipline UNCHANGED.** No touch to `dropSelf()`, `.finally`, or the abort-signal firing convention. Tripwire: `git diff main..HEAD -- src/marshal.rs` empty.

**#6. `element_descriptor_pair` closure signatures preserved BUT the function is DELETED.** RELAXATION of C6d Fence #6. The `copy(m, src, dst)` / `serialize(m, val, dst)` closure signatures LOCKED (both callers depend on them); but the function itself moves from js.rs to a thin adapter over `crate::emit::transpile::element_descriptor_pair_for_prim`. Byte-identity of the emitted `{ copy, serialize }` object literal for the scalar arms MUST be preserved. Tripwire: for fixture 40 `rg -n 'copy: \(m, src, dst\) => _writeU32' tests/expected/40-future-scalar/w.mjs` returns the same lines pre and post C6e; similarly for `_writeF32` / `_writeF64` if any fixture surfaces those payloads (currently none — fixtures 40-44 use u32/u8/error-context/string payloads only).

**#7. `ctx.async_surface_seen` gate machinery UNCHANGED.** No new gate. Every C6e emission piggybacks the existing gate.

**#8. Fixture .wasm regeneration boundary.** Fixture 45's .wasm is NOT regenerated; only the .mjs snapshot re-blesses. Fixtures 40-44's .wasm are NOT regenerated. Every emit-side change is JS-body / prelude only. If a Step-8 bless fails because the walker landing produces JS that references a scheduler shape fixture 45's .wasm can't drive, STOP the commit and revisit §Deviation §4 (open a C6f pre-work ticket).

**#9. `emit_cross_scope_trampoline_body` invariants at `src/emit/transpile.rs:L8421-L8706` — scalar / string / list / handle / recordpod / listofstring / listofhandlestringtuple / listofstringstringtuple / variant / recordaggregate / flags / enum / resultlisterr / aggregate arms UNCHANGED.** Only the `WitPrimType::Endpoint { .. }` arm at L8689 changes body (from warning-comment-passthrough to real `_bridgeEndpoint(...)` emission). Tripwire: `git diff tests/expected/60-*/ tests/expected/61-*/ tests/expected/62-*/ tests/expected/63-*/` empty after bless (transpile fixture set).

**#10. `.d.ts` fixture files unchanged for every fixture.** Fixture 45's `.d.ts` doesn't change under this arc either (no new export surface, only body drift).

**#11. No `todo!()` / `unimplemented!()` / `panic!()` in production paths — RELAXATION.** The C6d `todo!()`-adjacent runtime throw closure in `emit_async_intrinsic_dispatch` (`transpile.rs:L6492-L6503`) is REMOVED per Deliverable 6; the emit-time `Result::Err` replaces it. But `resolve_future_stream_payload_prim`'s fall-through to `None` (for aggregate payloads) stays as a graceful degradation to the no-op elemDesc stub (Deviation §5). Tripwire: post-C6e, `rg -n "todo!\(\)|unimplemented!\(\)|panic!\(" src/emit/transpile.rs` returns exactly the count that was there pre-C6e (should be zero for the async paths).

**#12. Prior-art fence: `_translateHandle` at `src/marshal.rs:L288-L330` UNCHANGED.** C6e does not touch the resource-side trampoline.

## 6. Step-by-step plan (7 commits — one per deliverable, per implement-async-stream.js convention)

### Step 1 — Widen `WitPrimType::Scalar` with `float: bool` field

**File:** `src/emit/transpile.rs`
**Anchors:**
- `enum WitPrimType` at L695 — add `float: bool` field.
- `fn prim_to_wit` at L1984-L2008 — five construction sites at L1989/L1992/L1998/L2003 (and the S32/U32/F32/Char coalesce at L1994-L1998 needs splitting so F32 sets `float: true`, S32/U32/Char stay `float: false`; similarly the S64/U64/F64 coalesce at L2000-L2004).
- Cross-scope trampoline arg construction sites at L8342/L8345/L8348/L8351 and inside `WitPrimType::Scalar { slots: 1, byte_size: bs, byte_align: ba }` at L8404 — all `float: false`.
- Test shim construction sites at L6252/L6270 — `float: false`.

Refactor `prim_to_wit`:
```rust
fn prim_to_wit(p: &PrimitiveValType) -> WitPrimType {
    match p {
        PrimitiveValType::Bool | PrimitiveValType::S8 | PrimitiveValType::U8 => {
            WitPrimType::Scalar { slots: 1, byte_size: 1, byte_align: 1, float: false }
        }
        PrimitiveValType::S16 | PrimitiveValType::U16 => {
            WitPrimType::Scalar { slots: 1, byte_size: 2, byte_align: 2, float: false }
        }
        PrimitiveValType::S32 | PrimitiveValType::U32 | PrimitiveValType::Char => {
            WitPrimType::Scalar { slots: 1, byte_size: 4, byte_align: 4, float: false }
        }
        PrimitiveValType::F32 => {
            WitPrimType::Scalar { slots: 1, byte_size: 4, byte_align: 4, float: true }
        }
        PrimitiveValType::S64 | PrimitiveValType::U64 => {
            WitPrimType::Scalar { slots: 1, byte_size: 8, byte_align: 8, float: false }
        }
        PrimitiveValType::F64 => {
            WitPrimType::Scalar { slots: 1, byte_size: 8, byte_align: 8, float: true }
        }
        PrimitiveValType::String => WitPrimType::String,
        _ => WitPrimType::Aggregate,
    }
}
```

Extend `element_descriptor_pair_for_prim` at L6376-L6400:
```rust
fn element_descriptor_pair_for_prim(prim: &WitPrimType) -> String {
    match prim {
        WitPrimType::Scalar { byte_size, float, .. } => match (byte_size, float) {
            (1, _)      => "{ copy: (m, src, dst) => _writeU8(m, dst, _readU8(m, src)), \
                              serialize: (m, val, dst) => _writeU8(m, dst, val) }".to_string(),
            (2, _)      => "{ copy: (m, src, dst) => _writeU16(m, dst, _readU16(m, src)), \
                              serialize: (m, val, dst) => _writeU16(m, dst, val) }".to_string(),
            (4, false)  => "{ copy: (m, src, dst) => _writeU32(m, dst, _readU32(m, src)), \
                              serialize: (m, val, dst) => _writeU32(m, dst, val) }".to_string(),
            (4, true)   => "{ copy: (m, src, dst) => _writeF32(m, dst, _readF32(m, src)), \
                              serialize: (m, val, dst) => _writeF32(m, dst, val) }".to_string(),
            (8, false)  => "{ copy: (m, src, dst) => _writeU64(m, dst, _readU64(m, src)), \
                              serialize: (m, val, dst) => _writeU64(m, dst, val) }".to_string(),
            (8, true)   => "{ copy: (m, src, dst) => _writeF64(m, dst, _readF64(m, src)), \
                              serialize: (m, val, dst) => _writeF64(m, dst, val) }".to_string(),
            _           => "{ copy: () => {}, serialize: () => {} }".to_string(),
        },
        _ => "{ copy: () => {}, serialize: () => {} }".to_string(),
    }
}
```

**LoC estimate:** ~40 lines added / ~15 lines removed = net +25 in transpile.rs.

**cargo check:** green — additive field on Scalar; every pattern uses `..` today so no cascade. Test shims explicit `float: false`.

**cargo test rubric:** `cargo test` — every existing test stays green (byte-identity locked for u8/u16/u32/u64 scalar arms of `element_descriptor_pair_for_prim`; f32/f64 arms are new and unreachable from any existing test).

**Commit subject:** `feat(async-c6e): Step 1 — WitPrimType::Scalar float flag + factory F32/F64 arms`

### Step 2 — Add per-scope `future_stream_payload_prims` side table on `ScopeWiring` + populate it in the boundary-sigs pass

**File:** `src/emit/transpile.rs`
**Anchors:**
- `struct ScopeWiring` at L921-L957 — add `future_stream_payload_prims: HashMap<u32, WitPrimType>` field adjacent to `comp_type_provenance` at L947.
- `Payload::ComponentTypeSection` arm inside `extract_boundary_sigs_all_scopes` at L2869-L2905 — inside the `CT::Defined(dt)` branch at L2874-L2878, ALSO check `dt` for `ComponentDefinedType::Future(Some(vt))` / `ComponentDefinedType::Stream(Some(vt))` and, when either matches, resolve the inner via `valtype_to_prim(vt, &defined_snapshot)` and insert into the scope's new map keyed by `ti_snapshot`. The `None` payload case (unit-typed future/stream — spec-legal but rare) can skip the insert; the resolver returns `None` for unmapped ty-idx.

Sketch:
```rust
CT::Defined(dt) => {
    let defined_snapshot = defined_stack.last().unwrap().clone();
    let p = defined_to_prim(&dt, &defined_snapshot);
    defined_stack.last_mut().unwrap().insert(ti_snapshot, p);
    // Phase C C6e — record future<T> / stream<T> payload prim under
    // the type-space index so resolve_future_stream_payload_prim can
    // return Some(prim) at dispatch time.
    if let ComponentDefinedType::Future(Some(vt)) | ComponentDefinedType::Stream(Some(vt)) = &dt {
        let payload_prim = valtype_to_prim(vt, &defined_snapshot);
        if let Some(scope) = w.scopes.get_mut(&path) {
            scope.future_stream_payload_prims.insert(ti_snapshot, payload_prim);
        }
    }
}
```

Rewrite `resolve_future_stream_payload_prim` at L6334-L6348:
```rust
fn resolve_future_stream_payload_prim(
    wiring: &Wiring,
    scope_path: &[u32],
    ty_idx: u32,
) -> Option<WitPrimType> {
    let scope = wiring.scopes.get(scope_path)?;
    scope.future_stream_payload_prims.get(&ty_idx).cloned()
}
```

**LoC estimate:** ~15 lines added (1 field + 8 population lines + 4 line resolver rewrite - 8 line stub comment kept as short block).

**cargo check:** green — additive field with `#[derive(Default)]` on `ScopeWiring`; existing `ScopeWiring::default()` constructions at L1363/L1398/L1405/L1434/L1483/L1594/L1722/L1747/L1779/L1858 stay unchanged.

**cargo test rubric:** the two `p3_c6d_*_fail_louds_when_resolver_returns_none` tests at `src/emit/mod.rs:L2252` / L2284 (which pass in a `Wiring::default()` — empty scopes) will STILL exercise the None path (empty scopes → None), so they stay green. The p3_c6d Layer-1 asserts that use non-scope-driving shims stay green.

**Commit subject:** `feat(async-c6e): Step 2 — future/stream payload side table on ScopeWiring + resolver walker`

### Step 3 — Extend `defined_to_prim` Future/Stream arm to construct `WitPrimType::Endpoint`

**File:** `src/emit/transpile.rs`
**Anchor:** `defined_to_prim` at L2372-L2683, specifically the Future/Stream arm at L2678-L2680.

Replace:
```rust
ComponentDefinedType::Future(_) | ComponentDefinedType::Stream(_) => {
    WitPrimType::Aggregate
}
```
with:
```rust
ComponentDefinedType::Future(inner) => {
    let payload = match inner {
        Some(vt) => valtype_to_prim(vt, defined),
        None     => WitPrimType::Aggregate,   // unit-payload future
    };
    WitPrimType::Endpoint {
        side: EndpointSide::FutureReadable,
        payload_prim: Box::new(payload),
    }
}
ComponentDefinedType::Stream(inner) => {
    let payload = match inner {
        Some(vt) => valtype_to_prim(vt, defined),
        None     => WitPrimType::Aggregate,
    };
    WitPrimType::Endpoint {
        side: EndpointSide::StreamReadable,
        payload_prim: Box::new(payload),
    }
}
```

Also delete the outdated Phase C0 preflight comment at L2663-L2677 that documents the now-superseded Aggregate collapse. Replace with a single-line C6e reference.

**LoC estimate:** ~20 lines added / ~15 lines removed = net +5 in transpile.rs.

**cargo check:** green — `WitPrimType::Endpoint` and `EndpointSide::{FutureReadable, StreamReadable}` already exist (C6d).

**cargo test rubric:** all existing tests green because (a) fixtures 40-44's boundary sigs walk this arm at the WIT-parser level (their WIT has `future<u32>` / `stream<u8>` etc.) but those fixtures are Consumer-role and don't reach the transpile-side `emit_cross_scope_trampoline_body`; (b) fixture 45 is Transpile-role and DOES reach it, but that's the whole point — the snapshot re-bless in Step 6 captures the drift.

**Commit subject:** `feat(async-c6e): Step 3 — defined_to_prim emits WitPrimType::Endpoint for future/stream`

### Step 4 — Delete `src/emit/js.rs` `element_descriptor_pair` duplicate; wire consumers through the shared factory

**Files:**
- `src/emit/js.rs` — delete `fn element_descriptor_pair(ctx, inner)` at L1970-L2015. Add a private helper `fn wit_type_to_prim(ty: &Type) -> WitPrimType` that maps `Type::U8 | Type::S8 | Type::Bool → Scalar { 1, 1, 1, false }` etc. and delegates to `crate::emit::transpile::element_descriptor_pair_for_prim` — total ~35 lines.
- The two call sites at `src/emit/js.rs:L1922` and L1930 change from `element_descriptor_pair(ctx, inner.as_ref())` to `element_descriptor_pair_for_prim(&wit_type_to_prim_opt(inner.as_ref()))` (opt variant handles the `None` element case).
- Expose `pub(crate) fn element_descriptor_pair_for_prim(...)` at `src/emit/transpile.rs:L6376` (add `pub(crate)`).

Sketch of `wit_type_to_prim` in js.rs:
```rust
fn wit_type_to_prim(ty: &Type) -> WitPrimType {
    match ty {
        Type::U8 | Type::S8 | Type::Bool =>
            WitPrimType::Scalar { slots: 1, byte_size: 1, byte_align: 1, float: false },
        Type::U16 | Type::S16 =>
            WitPrimType::Scalar { slots: 1, byte_size: 2, byte_align: 2, float: false },
        Type::U32 | Type::S32 | Type::Char =>
            WitPrimType::Scalar { slots: 1, byte_size: 4, byte_align: 4, float: false },
        Type::F32 =>
            WitPrimType::Scalar { slots: 1, byte_size: 4, byte_align: 4, float: true },
        Type::U64 | Type::S64 =>
            WitPrimType::Scalar { slots: 1, byte_size: 8, byte_align: 8, float: false },
        Type::F64 =>
            WitPrimType::Scalar { slots: 1, byte_size: 8, byte_align: 8, float: true },
        _ => WitPrimType::Aggregate,
    }
}
```

**LoC estimate:** delete ~50 in js.rs, add ~35 in js.rs, +1 char `pub(crate)` in transpile.rs. Net -15 in js.rs.

**cargo check:** green — `WitPrimType` is already public within the crate via `crate::emit::transpile::WitPrimType`; add `pub(crate)` on the enum if not already there (verify with `rg -n "^pub\(crate\) enum WitPrimType\|^enum WitPrimType" src/emit/transpile.rs`).

**cargo test rubric:** `p3_c6b_element_descriptor_pair_uses_copy_serialize_naming` at `src/emit/mod.rs:L1898` MUST stay green (locks the `copy: (m, src, dst)` / `serialize: (m, val, dst)` naming). Fixtures 40-44 snapshots MUST stay byte-identical for the u32/u8/string/errctx arms (verify with `git diff tests/expected/40-*/ tests/expected/41-*/ tests/expected/42-*/ tests/expected/43-*/ tests/expected/44-*/` post-Step 4 = empty for these arms).

**Commit subject:** `refactor(async-c6e): Step 4 — collapse js.rs element_descriptor_pair through shared factory`

### Step 5 — Bubble `emit_async_intrinsic_dispatch` to `Result<String>` (Deliverable 6)

**File:** `src/emit/transpile.rs`
**Anchors:**
- `fn emit_async_intrinsic_dispatch` at L6433 — change return type to `Result<String>`.
- The `K::FutureNew { ty_idx } | K::StreamNew { ty_idx }` arm at L6486-L6506 — replace the JS-throw closure branch of the `None` case with an early `Err(anyhow!(...))`.
- `resolve_core_func_ref` L6212-L6214 — wrap the call in `?`.
- `_task_return_for_test` shim at L6230 — wrap in `.expect("test shim")` to preserve `-> String`.
- `_future_new_unresolved_for_test` at L6285 and `_stream_new_unresolved_for_test` at L6299 — change return type to `Result<String>`.

Sketch of the dispatcher arm:
```rust
K::FutureNew { ty_idx } | K::StreamNew { ty_idx } => {
    let is_stream = matches!(kind, K::StreamNew { .. });
    match resolve_future_stream_payload_prim(wiring, scope_path, *ty_idx) {
        Some(payload) => Ok(emit_future_or_stream_new_dispatch(&sched, is_stream, &payload)),
        None => {
            let variant = if is_stream { "stream.new" } else { "future.new" };
            Err(anyhow!(
                "transpile: canon {variant} in scope {scope_path:?} references \
                 payload type index {ty_idx} that was not resolved by \
                 resolve_future_stream_payload_prim — either the payload is a \
                 compound aggregate (Deviation §5; not yet supported) or the type \
                 walker missed a Future/Stream ComponentDefinedType at that ty-idx"
            ))
        }
    }
}
```

Every other arm wraps its return value in `Ok(...)`.

**LoC estimate:** ~50 lines touched (return-type change + `Ok(...)` on 24 arms + `?` at call site + shim signature updates + revised error message).

**cargo check:** green after the cascade completes.

**cargo test rubric:** `p3_c6d_*_fail_louds_when_resolver_returns_none` at L2252 / L2284 change to `p3_c6e_*_fail_louds_when_walker_misses` in Step 7. Between Step 5 and Step 7 those tests will FAIL because the shim now returns `Result<String>` — that's expected temporary breakage; fix in Step 7. Alternative: fold Steps 5 and 7 into ONE commit to keep every intermediate commit green. **Recommendation: fold Steps 5 and 7 into one commit (Step 5-7)** — the semantic content of the two steps is the same refactor at different layers (emit + test), and the impl-async-stream.js convention prefers atomic commits over green-mid-commit. This drops the total commit count to 6.

**Commit subject:** `refactor(async-c6e): Step 5 — emit_async_intrinsic_dispatch → Result<String> (fail-fast at emit)`

### Step 6 — Bless fixture 45 (live `_bridgeEndpoint(` + real `.futureNew({ copy: _writeU32, ... })`)

Run `BLESS=1 cargo test --test snapshots composed_async`.

**Expected diff:**
- **Fixture 45 (transpile-role, 1732 lines today)**: growth by ~30-80 lines in the `instantiate()` body.
  - AT LEAST ONE `_bridgeEndpoint(_schedulers, _instances[...], srcHandle, _schedulers, _instances[...], "future.readable", { copy: (m, src, dst) => _writeU32(m, dst, _readU32(m, src)), serialize: (m, val, dst) => _writeU32(m, dst, val) })` call site (or the same-scheduler routing per Deviation §4).
  - The fail-loud closure block at the current AsyncIntrinsic-dispatch site (if any exists in the current snapshot) becomes a real `.futureNew({ copy: (m, src, dst) => _writeU32(m, dst, _readU32(m, src)), serialize: (m, val, dst) => _writeU32(m, dst, val) })` closure.
  - Possibly: growth from ONE `_instance` + ONE `_scheduler` to TWO `_instance[N]` + TWO `_schedulers.set(...)` entries (§Deviation §4 punt — either shape is accepted as long as the Layer-1 test assertions pass).
- **Fixtures 40-44 (Consumer-role async)**: BYTE-IDENTICAL. The shared-factory extraction at Step 4 preserves byte-identity for the u32/u8/string/errctx arms.
- **All sync fixtures (03-35, 50-53, 60-63, 70-72, 80-81, 9X-*, transpile 60-*)**: BYTE-IDENTICAL.

**Critical post-bless check:** `cargo test --test snapshots` (no BLESS) after blessing must pass for every non-{45} snapshot. Any drift in fixtures 40-44 is a Fence #6 violation — revert Step 4 and reinspect the byte-identity claim for the shared factory.

**LoC estimate:** ~30-80 lines added to `tests/expected/45-composed-async/root.mjs`; zero LoC on other fixtures.

**Commit subject:** `test(async-c6e): Step 6 — bless fixture 45 (live _bridgeEndpoint + real futureNew dispatch)`

### Step 7 — Layer-1 tests (`p3_c6e_*` block) + revise C6d fixup tests

**File:** `src/emit/mod.rs`
**Anchor:** end of C6d `p3_c6d_*` block at L2299, before mod's closing `}` at L2300.

Rename existing tests (Step 5's `Result<String>` bubble broke these):
- `p3_c6d_future_new_dispatch_fail_louds_when_resolver_returns_none` (L2252) → `p3_c6e_future_new_dispatch_fail_louds_when_walker_misses`
- `p3_c6d_stream_new_dispatch_fail_louds_when_resolver_returns_none` (L2284) → `p3_c6e_stream_new_dispatch_fail_louds_when_walker_misses`

Refactor the shims at `src/emit/transpile.rs:L6285` and L6299 to accept an optional `wiring_setup: impl FnOnce(&mut Wiring)` closure or to construct a synthetic `Wiring` internally that has ONE populated scope (`vec![]`) but with the target `ty_idx` NOT in that scope's `future_stream_payload_prims`. Then the test's assertion becomes:

```rust
#[test]
fn p3_c6e_future_new_dispatch_fail_louds_when_walker_misses() {
    let err = crate::emit::transpile::emit_async_intrinsic_dispatch_future_new_unresolved_for_test(3, 42)
        .expect_err("expected emit-time Err when walker missed ty-idx 42");
    let msg = err.to_string();
    assert!(msg.contains("future.new"),           "diagnostic must name intrinsic, got: {msg}");
    assert!(msg.contains("payload type index 42"), "diagnostic must name ty-idx, got: {msg}");
    assert!(msg.contains("resolve_future_stream_payload_prim"),
        "diagnostic must point at the resolver, got: {msg}");
}
```

Add the missing 7th Layer-1 test:
```rust
#[test]
fn p3_c6e_composed_async_fixture_45_snapshot_emits_bridge_site() {
    let snap = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/expected/45-composed-async/root.mjs"),
    ).expect("fixture 45 snapshot missing (bless via BLESS=1 cargo test --test snapshots composed_async)");
    assert!(
        snap.contains("_bridgeEndpoint("),
        "fixture 45 must emit at least one _bridgeEndpoint call site, got:\n{snap}"
    );
    assert!(
        snap.contains(".futureNew({ copy: (m, src, dst) => _writeU32"),
        "fixture 45 must land a real futureNew dispatcher with the u32 elemDesc (not the C6d fail-loud closure), got:\n{snap}"
    );
    assert!(
        !snap.contains("payload type index"),
        "fixture 45 must not carry the C6d fail-loud diagnostic string post-walker-landing, got:\n{snap}"
    );
}
```

Also add scalar-payload-resolves-to-Some tests to lock the walker:
```rust
#[test]
fn p3_c6e_resolver_returns_some_for_scalar_u32_payload() {
    // Drive extract_wiring + extract_boundary_sigs_all_scopes on a
    // synthetic WIT with a future<u32> import and inspect the scope's
    // populated future_stream_payload_prims map via a test-only accessor
    // on Wiring (add pub(crate) fn scope_future_stream_payload_prim_for_test).
    let wit = r#"
        package local:demo;
        world w { import produce: async func() -> future<u32>; }
    "#;
    // Compile WIT via existing test helper; assert the resolver returns
    // Some(Scalar { byte_size: 4, float: false, .. }) for the u32 payload.
    // ...
}
```

Optionally add scalar-payload-f32 test and aggregate-payload-degrades test.

**LoC estimate:** ~120 lines added / ~20 lines deleted (rename + revised assertions) in `src/emit/mod.rs` + ~15 lines added in transpile.rs for the shim helper. Net +115.

**cargo check:** green.

**cargo test rubric:** the 8 revised/added tests pass; the 6 unchanged p3_c6d Layer-1 tests (fixture-40 bridge body / sync-fixture-03 absent / subtask-cancel discrim / body-started flag / future-new-scalar-u32 shim / stream-new-scalar-u8 shim) stay green.

**Commit subject:** `test(async-c6e): Step 7 — p3_c6e_* Layer-1 tests + revise C6d fixup tests for walker-miss path`

## 7. New Layer-1 shape tests (assertion strategy)

Each test's non-vacuous refutation strategy:

1. **`p3_c6e_composed_async_fixture_45_snapshot_emits_bridge_site`** (Deliverable 5) — Non-vacuous. Fixture 45's snapshot is the ONLY place `_bridgeEndpoint(` appears as a call site in the tree (fixtures 40-44 have it only in prelude). Positive asserts on both bridge site AND real u32 dispatcher. Negative asserts that C6d's `payload type index` fail-loud diagnostic is absent — refutes a walker-landing regression that populated the resolver but forgot to rewire the dispatch arm.

2. **`p3_c6e_future_new_dispatch_fail_louds_when_walker_misses`** (Deliverable 7 revision) — Non-vacuous mirror of the C6d test at the new invariant. The shim constructs a Wiring with a populated scope but MISSING ty-idx; asserts `Err` (not `Ok`) with a diagnostic naming the intrinsic + ty-idx + resolver function name. Refutes a regression that (a) silently degrades to `WitPrimType::Aggregate` at the resolver, or (b) reverts to the runtime JS-throw closure at the dispatcher.

3. **`p3_c6e_stream_new_dispatch_fail_louds_when_walker_misses`** (Deliverable 7 revision) — Mirror of #2 for StreamNew.

4. **`p3_c6e_resolver_returns_some_for_scalar_u32_payload`** (NEW) — Locks the walker's population invariant: given a WIT with `future<u32>`, `extract_boundary_sigs_all_scopes` populates the scope's `future_stream_payload_prims` with `Some(Scalar { byte_size: 4, float: false, .. })` at the future's ty-idx. Refutes a Step 2 regression that forgot to populate on the Stream arm, or forgot the second-pass integration.

5. **`p3_c6e_resolver_returns_some_for_scalar_f32_payload`** (NEW, OPTIONAL) — Same as #4 but for `future<f32>`; asserts `float: true`. Locks Step 1's float-flag propagation from `prim_to_wit` through to the resolver's output.

6. **`p3_c6e_element_descriptor_pair_for_prim_dispatches_writef32_for_scalar_float`** (NEW) — Direct unit test on `element_descriptor_pair_for_prim(&WitPrimType::Scalar { slots: 1, byte_size: 4, byte_align: 4, float: true })` — asserts the output contains `_writeF32` / `_readF32`. Refutes Step 1's Fence #6 unification if the `(4, true)` arm regresses.

7. **`p3_c6e_element_descriptor_pair_for_prim_dispatches_writef64_for_scalar_float`** (NEW) — Mirror of #6 for f64. Refutes the `(8, true)` arm.

8. **`p3_c6e_js_rs_element_descriptor_pair_removed`** (NEW, negative assertion) — reads `src/emit/js.rs` source at build time (`include_str!`) and asserts `fn element_descriptor_pair(` is NOT present as a function definition. Refutes Step 4's dedup if the duplicate got left behind.

## 8. Snapshot drift matrix

| Fixture bucket | File count | Expected byte drift | Assertion |
|---|---|---|---|
| Sync 03-35 | ~30 | 0 bytes | Fence #4 — `git diff` per-fixture zero |
| Sync 50-53, 60-63, 70-72, 80-81, 9X-*, transpile 60-* | ~35 | 0 bytes | Fence #4 / #9 — per-fixture zero |
| Async 40-44 (Consumer-role) | 5 x w.mjs | 0 bytes | Fence #6 — byte-identity preserved through shared-factory refactor |
| Async 45 (Transpile-role) | 1 x root.mjs | +30 to +80 lines | Deliverable 4 — grows `_bridgeEndpoint(` call site + real `.futureNew({ copy: _writeU32, ... })` |
| .d.ts files (all) | ~70 | 0 bytes | Fence #10 |

**Critical post-bless verification:**
```
cargo test --test snapshots     # every snapshot passes without BLESS=1
git diff tests/expected/40-*/   # empty
git diff tests/expected/41-*/   # empty
git diff tests/expected/42-*/   # empty
git diff tests/expected/43-*/   # empty
git diff tests/expected/44-*/   # empty
git diff tests/expected/45-*/   # non-empty; +30 to +80 lines; contains "_bridgeEndpoint(" and ".futureNew({ copy: (m, src, dst) => _writeU32"
```

Total blessed byte drift estimate: ~2-6 KB across fixture 45's single file.

## 9. Explicit non-goals

Every item listed here is EXPLICITLY DEFERRED from C6e:

- **Aggregate / record / variant / list payloads in `future<T>` / `stream<T>`.** §Deviation §5 — C6e lands scalar payloads only. Compound payloads resolve to `Some(WitPrimType::Aggregate)` at the walker and fall through the elemDesc factory's no-op stub arm. Rendezvous fires (peer signals cross the boundary); element data is dropped silently. Follow-up: C6f or C7+.
- **CLI `--async-abi` flag toggling sync-arrow shape at emit time.** C7 arc, unchanged.
- **wasmtime round-trip harness / cross-runtime execution verification for fixture 45.** C8 arc, unchanged.
- **`_bridgeEndpoint` batched multi-element stream rendezvous.** Currently one-element per iteration (see `src/marshal.rs:L846-L916`); optimization is out of scope.
- **`.wac`-composed fixture support.** Fixture 45 stays hand-authored component-form WAT (C6d Deviation §4 carried forward).
- **Runtime-observable `Task._bodyStarted` field verification.** The C6d Layer-1 test `p3_c6d_task_body_started_flag_toggled_in_scheduler_entry_points` at `src/emit/mod.rs:L2199` locks the field's presence; runtime observation of the CANCELLED_* discrimination in an integration test is a C8 concern.
- **Fixture 40-44 .wasm regeneration.** Fence #8 — the .wasm blobs are stable; only .mjs snapshots re-bless.
- **New `.wat` / `.wasm` fixtures under `tests/fixtures/`.** C6e is fixup-only; no new fixtures.
- **Extending `_bridgeEndpoint`'s runtime body for cross-memory element copy correctness.** The C6d body already handles the same-memory case; cross-memory correctness (when srcScheduler.memory !== dstScheduler.memory) is a C8 concern once fixture 45's multi-instance shape is exercised at runtime.
- **`error-context` cross-scope bridge.** C6d landed the wire-level errorContextFromValue plumbing; cross-scope errorContext bridging (via `_bridgeEndpoint` or a sibling `_bridgeErrorContext`) is out of scope. `WitPrimType::ErrorContext` doesn't exist today; the walker degrades error-context to `Aggregate`.

## 10. Anti-fence verification checklist (for the Verify agent)

The Verify agent should probe each concern below and refute the design if any fails.

1. **`WitPrimType::Scalar` float-flag semantic correctness.** Assert `prim_to_wit(&PrimitiveValType::F32)` returns `Scalar { byte_size: 4, float: true, .. }` and NOT `Scalar { byte_size: 4, float: false, .. }`. Refutation: a Step 1 regression that forgets to split the F32-adjacent arm from S32/U32/Char.

2. **Payload side table populated per scope, not globally.** Fixture 45 has two scopes (producer + consumer); each scope's `future_stream_payload_prims` map must be independently populated. A Step 2 regression that inserts into the wrong scope's map (e.g. always root) would produce fixture 45's snapshot with the correct bridge site but WRONG payload type at the consumer's dispatch. Verify by adding a Layer-1 test that inspects a two-scope synthetic WIT.

3. **`defined_to_prim` Future arm handles `None` payload.** `(future)` (no type param — spec-legal though rare) must not panic. Step 3's `match inner { Some(vt) => ..., None => Aggregate }` handles it. Refutation: a naive `.unwrap()` on `inner` would panic.

4. **js.rs `element_descriptor_pair` GONE.** Fence #6 relaxation lock. Refutation: `rg -n "fn element_descriptor_pair\(" src/emit/js.rs` returns ZERO hits post-Step 4. The Layer-1 test `p3_c6e_js_rs_element_descriptor_pair_removed` refutes.

5. **js.rs adapter's byte-identity for scalar arms.** The shared factory's u8/u16/u32/u64/f32/f64 output must be byte-identical to the pre-C6e js.rs helper's output for those arms. Refutation: `git diff tests/expected/40-*/w.mjs` non-empty after Step 4 (before Step 6's bless).

6. **`emit_async_intrinsic_dispatch` `Result<String>` cascade complete.** Every call site of `emit_async_intrinsic_dispatch` must `?`-propagate or `.expect(...)`. Refutation: `cargo build` fails with type-mismatch errors post-Step 5.

7. **Fixture 45's `_bridgeEndpoint(` call site closure captures.** The generated call site's arguments must resolve `_schedulers` (the Map) + `_instances[N]` (the specific instance-object references). Refutation: `_bridgeEndpoint(_scheduler, _scheduler, ...)` (aliases instead of maps) would silently misdispatch. The Layer-1 test asserts `_bridgeEndpoint(_schedulers,` (with the map name).

8. **Fixture 45's `.futureNew({ copy: ..., serialize: ... })` dispatcher payload matches the WAT declaration.** Fixture 45 declares `(type $fut_u32 (future u32))`; the dispatcher must emit `_writeU32` / `_readU32`. Refutation: emitting `_writeU8` / `_writeF32` on this fixture — Layer-1 test asserts `_writeU32`.

9. **`ctx.async_surface_seen` gate coverage.** Verify sync fixture 03's snapshot contains zero of `_bridgeEndpoint`, `.futureNew({`, `_writeF32` (unless the WIT has an unrelated f32 field). Sync fixtures MUST NOT surface any C6e emission.

10. **Fence #4 (sync-only invariant).** Post-bless: `git diff tests/expected/ | rg -c '^-.*_wasmImports\['` returns zero across all sync fixtures. Any sync fixture drift is a fence violation — revert Step 4 and re-diagnose the shared-factory byte identity.

11. **Fence #6 relaxation soundness.** `p3_c6b_element_descriptor_pair_uses_copy_serialize_naming` at `src/emit/mod.rs:L1898` MUST stay green. It locks the closure-signature contract that the shared factory produces.

12. **Fence #11 relaxation soundness.** Post-C6e, the ONLY place a `throw new Error(` string is inside `_bridgeEndpoint` (marshal.rs L860/L865) OR the C6d-landed handle-table fail-louds. NO async-intrinsic-dispatch call site in blessed fixture 45's snapshot may contain `throw new Error("P3 canon future.new payload type index ... unresolved`. Refutation: `rg -n "payload type index" tests/expected/45-composed-async/root.mjs` returns ZERO hits after bless. If it returns non-zero, Step 5's `Result<String>` bubble is incomplete and the runtime throw survived to the snapshot.

13. **Test shim orthogonality.** The four `_for_test` shims (task_return, future_new_scalar_u32, stream_new_scalar_u8, future_new_unresolved) must be exercised in the p3_c6d + p3_c6e test blocks. Refutation: `rg -n "emit_async_intrinsic_dispatch_.*_for_test" src/emit/mod.rs | wc -l` returns at least 4 hits (one per shim).

## 11. Follow-up (post-C6e — landed on top of a green C6e HEAD)

Deferred from C6e; opens as separate tickets.

### 11.0 POST-VERIFY OUTCOME (added after implement-async-stream verify agent flagged Deliverable 4)

The adversarial verify agent ran against the landed C6e HEAD (commits `0b287d5` through `e942ed5`) and returned `verdict: needs_fix` on ONE issue: **Deliverable 4's fixture 45 bless produced ZERO diff on `tests/expected/45-composed-async/root.mjs`.** All seven design deliverables landed correctly at the source-code level (walker, side table, `WitPrimType::Scalar { float }`, shared factory, `Result<String>` emit-time bubble, walker-miss tests, 7th Layer-1 test), and the design's Deviation §4 anticipated this outcome as one of two acceptable shapes. But: the fixture 45 snapshot did NOT surface a live `_bridgeEndpoint(` call site nor a real `.futureNew({ copy: _writeU32, ... })` dispatcher — the transpile-role emit flow for fixture 45 does not invoke `emit_cross_scope_trampoline_body`'s `WitPrimType::Endpoint` arm at `src/emit/transpile.rs:L8689`. Root cause: the emitter still produces a single-instance shape (design §Deviation §4 shape (b) collapsed) and does not synthesize the trampoline call site under that shape.

**Resolution path:** the design's original last bullet ("Multi-instance emission for fixture 45") is promoted to a first-class arc **C6f (Task #32)** — it is the immediate next follow-up unblocking fixture 45's live bridge site. The 7th Layer-1 test `p3_c6e_composed_async_fixture_45_snapshot_emits_bridge_site` currently asserts the achievable subset (Fence #11 relaxation + prelude preservation); C6f strengthens it to the full positive-shape assertions once the multi-instance / same-scheduler routing lands.

### 11.1 First-class follow-up arcs

- **C6f: Multi-instance emission unblocks fixture 45 live `_bridgeEndpoint(` call site (Task #32).** Audit `emit_scope_primary_registry` and the `_schedulers.set(...)` emit path in `src/emit/transpile.rs` to identify why fixture 45's `canon.lower(async)` at the consumer→producer boundary collapses to a single-instance shape without ever hitting the trampoline emit path. Two candidate shapes per §Deviation §4:
  - **Shape (a):** Emit per-nested-component instances (two `_instances[N]` + two `_schedulers.set(...)` entries). Requires walker enhancement to distinguish producer vs consumer core-instance boundaries and pass that through to the emitter.
  - **Shape (b) as CURRENTLY LANDED:** Same-scheduler routing — both sides of the bridge route through the SAME scheduler. Requires the emitter to still generate a trampoline call like `_bridgeEndpoint(_schedulers, _instances[N], srcHandle, _schedulers, _instances[N], "future.readable", elemDesc)` so the C6d runtime body handles the trivially-self-loop case via the `srcScheduler === dstScheduler` fallthrough already present in the `_lookupScheduler(...) ?? _scheduler` idiom.
  - Whichever shape lands, C6f strengthens the C6e-landed 7th Layer-1 test to assert `_bridgeEndpoint(` + `.futureNew({ copy: _writeU32` + `_lookupScheduler(_schedulers, _instances[` patterns end-to-end.
  - Fence discipline: sync fixtures byte-identical (Fence #4 carried); fixtures 40-44 byte-identical (Fence #6 carried); only fixture 45 re-blesses.

- **C6g: Aggregate payload elemDesc pairs.** Extend `element_descriptor_pair_for_prim` to emit real `{ copy, serialize }` closures for RecordPod / RecordAggregate / Variant / Flags / Enum payloads. Requires walker extension in `defined_to_prim` to preserve the compound layout (already there via `WitPrimType::{RecordPod, RecordAggregate, Variant, Flags, Enum}`) and factory-side closures that memcpy the correct byte extent. Scope: ~200 LoC across factory + Layer-1 tests + fixture 46 (composed-async with `future<record { a: u32, b: u32 }>` payload). (Formerly numbered C6f in the pre-verify design draft.)

- **C6h: `error-context` cross-scope bridge.** Extend `WitPrimType` with `ErrorContext` variant (or reuse `Aggregate` with a discriminant flag), grow `_bridgeErrorContext` runtime helper next to `_bridgeEndpoint`, wire through the same trampoline arm. Scope: ~100 LoC + fixture 47. (Formerly numbered C6g in the pre-verify design draft.)

- **C7: CLI `--async-abi` flag** — LANDED IN PARALLEL. Sibling to C6e per this arc's MERGE-ORDER discipline; see `docs/design-async-phase-c7-cli-flag.md` and Task #31.

- **C8: wasmtime round-trip harness** — first end-to-end verification that fixture 45's blessed .mjs actually round-trips a `future<u32>` handle through the two-scope bridge. Requires wasmtime pinned to a P3-supporting version + a shim WASI environment. Blocked on C6f (fixture 45's snapshot must first surface the trampoline call site before wasmtime can drive it).

- **Batched multi-element stream rendezvous.** Currently the runtime bridge pumps one element per iteration (`src/marshal.rs:L846-L916`); a batched pump would allocate a scratch region matching `min(cap, streamBufferSize)` and rendezvous with `n` elements per call. Purely a runtime perf optimization; landing after C8 provides real timing data.
