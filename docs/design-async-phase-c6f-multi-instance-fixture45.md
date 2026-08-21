# Phase C C6f — Multi-Instance Emission for Fixture 45

Scope-focused distilled design for the C6f follow-up landing to C6e (`docs/design-async-phase-c6e-walker-endpoint-widening.md`). C6e completed the walker + payload-typed side table + `WitPrimType::Scalar { float }` widening + `emit_async_intrinsic_dispatch → Result<String>` bubble, but its adversarial verify agent flagged Deliverable 4 (`fixture 45 grows live _bridgeEndpoint( call site + real .futureNew({ copy: _writeU32, ... })`) as `needs_fix` because the fixture's snapshot re-bless produced zero diff. C6f resolves that: it routes fixture 45's snapshot generation through the transpile-role emitter (`transpile_component_with_options`), fleshes out `emit_cross_scope_trampoline_body`'s `WitPrimType::Endpoint { .. }` arg-position + return-position arms to emit real `_bridgeEndpoint(...)` call sites, and strengthens the C6e-landed 7th Layer-1 test to assert the full C6d/C6e design intent. Feeds C6g (aggregate payload elemDesc pairs), C6h (error-context bridge), C8 (wasmtime round-trip harness) unchanged. Baseline: `main` at `3077d81` (Task ref #32, blocks-on ref #30 completed, sibling to C7 at `997d1d9` — already landed).

## 1. Executive summary

The load-bearing decision is **Shape (a)**: rewire fixture 45's snapshot test at `tests/snapshots.rs:105` from `run_wasm("45-composed-async", "45-composed-async", Some("root"))` (which routes through `Role::Consumer` at `src/lib.rs:145-147` → `emit::js::emit_with_options`, producing a single-blob `WebAssembly.instantiate(module, _wasmImports)` wrapper) to a new invocation shape that calls `wit_js_bindgen::transpile_component_with_options(&bytes, opts)` at `src/lib.rs:221` — the entrypoint that drives `emit::transpile::emit_transpile_instantiate` at `src/emit/transpile.rs:5137`, which walks the composed component's nested-instance structure and emits per-scope `_instances[N]`, `_scopeMem` / `_scopeRealloc` registries, and per-instance `_schedulers.set(_instances[G], _makeScheduler(...))` entries. Shape (a) — not (b) — because the audit at §2 below reveals fixture 45 was never on the transpile emit path at all; the "single-instance collapse" flagged by C6e's verify is a routing artefact of `load_wasm → generate → Role::Consumer`, not an emitter defect. Once the routing lands, the transpile emitter already produces two `_instances[N]` entries (producer + consumer) and two `_schedulers.set(...)` entries out-of-the-box via the C6a-landed `_schedulers` loop at `src/emit/transpile.rs:5429-5438` (one entry per scope-primary key). The remaining work is (i) fleshing out `emit_cross_scope_trampoline_body`'s `WitPrimType::Endpoint { .. }` arm at `src/emit/transpile.rs:8771-8787` — which today still falls through with a stale C6d "walker still emits Aggregate" WARNING comment — to synthesize the `_bridgeEndpoint(_schedulers, _instances[src_g], srcHandle, _schedulers, _instances[dst_g], "future.readable", <elemDesc>)` call, (ii) adding an Endpoint arm to the return-position dispatch (Endpoint is currently absent from the `indirect_return` `matches!` at `src/emit/transpile.rs:8521-8534` and falls through the direct-return `return _target(...)` path at 9184), and (iii) strengthening the deferred assertions inside `p3_c6e_composed_async_fixture_45_snapshot_emits_bridge_site` at `src/emit/mod.rs:2590`. Fence discipline: sync fixtures byte-identical (Fence #4 carried); fixtures 40-44 byte-identical (Fence #6 carried); ONLY fixture 45 re-blesses, and it re-blesses to an ENTIRELY NEW shape (~800-1000 lines instead of today's 1732 Consumer wrapper — the transpile emitter emits materially different code). The runtime `_bridgeEndpoint` body at `src/marshal.rs:846-925` is UNCHANGED — the same-scheduler case is soundness-safe out-of-the-box (mints a fresh peer pair on the destination even when `dstScheduler === srcScheduler`; wasteful but correct).

## 2. Audit findings (LOAD-BEARING — decides Shape (a) vs Shape (b))

The C6e adversarial verify verdict identified Deliverable 4 as `needs_fix` because `BLESS=1 cargo test --test snapshots composed_async` produced ZERO diff on `tests/expected/45-composed-async/root.mjs`. The C6e design's Deviation §4 anticipated two shapes; C6f resolves the ambiguity via an audit of the emit pipeline. Findings:

**Finding A (root cause — routing, NOT emitter):** Fixture 45's snapshot test at `tests/snapshots.rs:105` invokes `run_wasm("45-composed-async", "45-composed-async", Some("root"))`. `run_wasm` at `tests/snapshots.rs:25-28` calls `load_wit(&input_wasm)` at `src/lib.rs:69-89`; because the path ends in `.wasm`, control falls into `load_wasm` at `src/lib.rs:91-103` which invokes `wit_parser::decode(bytes)`. For fixture 45's composed component, `decode` returns `DecodedWasm::Component(resolve, world)` — the resolved WIT world (a single "root" world declaring `export do-work: async func() -> future<u32>`) — NOT the raw component structure. `run_input` at `tests/snapshots.rs:30-50` then calls `wit_js_bindgen::generate(resolve, world_id)` which at `src/lib.rs:146` unconditionally hands off to `generate_with(resolve, world, Role::Consumer)`. Consumer role dispatches through `emit::js::emit_with_options` at `src/emit/js.rs:19` — the black-box wrapper emitter — NOT through `emit::transpile::run_transpile` (only reachable via `transpile_component_with_options` at `src/lib.rs:221`).

Consequence: fixture 45's snapshot is a CONSUMER-ROLE wrapper — one `_instance`, one `_scheduler`, one `_schedulers.set(_instance, _scheduler)` (see `tests/expected/45-composed-async/root.mjs:1706-1731`) — the SAME shape fixtures 40-44 have because they too are Consumer-role. The composed component's internal producer→consumer nested-instance topology is entirely opaque to Consumer emit; there is no `emit_cross_scope_trampoline_body` call anywhere in the pipeline.

**Finding B (transpile-role path already emits multi-instance):** `emit_transpile_instantiate` at `src/emit/transpile.rs:5137` calls `detect_scope_primaries(wiring)` at 5354 (function at `src/emit/transpile.rs:7881-7981`), then emits the per-scope registry at 5368 via `emit_scope_primary_registry` at 7987, then emits the per-instance scheduler map at 5417-5449 gated on `ctx.async_surface_seen`. The loop at 5429-5438 emits ONE `_schedulers.set(_instances[G], _makeScheduler(_instances[G], { memory: _scopeMem[K], realloc: _scopeRealloc[K] }))` per scope-primary. Fixture 45 declares TWO scopes (producer at `[0]`, consumer at `[1]`), each with its own core-instance carrying a `memory` export (WAT anchors: `(core instance $prod_ci ...)` at `tests/fixtures/wat/45-composed-async.wat:37`, `(alias core export $prod_ci "memory" ...)` at 41 for producer scope; `(core instance $cons_ci ...)` at 84, `(alias core export $cons_ci "memory" ...)` at 91 for consumer scope). `detect_scope_primaries` will therefore return a two-entry map, and the loop will emit two `_schedulers.set(...)` entries WITHOUT any emitter change — provided the transpile emit path is actually exercised.

**Finding C (Endpoint arm is stale, arg-position falls through, return-position is missing):** `emit_cross_scope_trampoline_body` at `src/emit/transpile.rs:8503-9256+` handles arg positions in the `for (idx, prim) in params.iter().enumerate()` loop at 8545. The `WitPrimType::Endpoint { .. }` arm at 8771-8787 currently emits a WARNING comment and passes the raw slot through:

```
// WARNING: cross-scope arg #{idx} of Phase C C6d Endpoint shape falls through
// as a single raw slot (walker still emits Aggregate for future<T>/stream<T>
// — cross-scope _bridgeEndpoint emission lands with fixture 45).
```

The comment is stale post-C6e (the walker now returns `WitPrimType::Endpoint` per `src/emit/transpile.rs:2702-2721`, contradicting the "walker still emits Aggregate" claim). Return-position handling is even weaker: the `indirect_return` decision `matches!` at 8521-8534 does NOT include `WitPrimType::Endpoint`, so an endpoint return trips `indirect_return = false` and falls through the direct-return path at 9184-9193 (`return _target({translated_args})`), which passes the raw handle slot through unchanged.

**Finding D (runtime `_bridgeEndpoint` handles same-scheduler cleanly):** `_bridgeEndpoint` at `src/marshal.rs:846-925` mints a fresh `[dstReadHandle, dstWriteHandle]` peer pair via `dstScheduler.futureNew(elemDesc)` at 869-871 REGARDLESS of whether `srcScheduler === dstScheduler`. The background pump at 875-921 reads from `srcHandle` and writes into `dstWriteHandle` — since `futureNew` allocates fresh table entries, `srcHandle`, `dstReadHandle`, `dstWriteHandle` are all distinct even in the same-scheduler case (no infinite loop, no aliasing). Semantically the same-scheduler bridge is wasteful (an unnecessary peer pair + pump) but SOUND. **No `marshal.rs` change is required for C6f.**

**Finding E (`_schedulers` map is per-transpile-role, ctx.async_surface_seen gates it):** The `_schedulers` loop at 5417-5449 is gated on `if ctx.async_surface_seen`. Fixture 45's WAT declares `(future u32)` types in both nested scopes (`type $fut_u32 (future u32)` at `tests/fixtures/wat/45-composed-async.wat:42, 55`) and canon-lifts async functions in both, so `async_surface_seen` fires. The map + `_scheduler` alias emission at 5426-5448 fires as expected.

**Finding F (payload resolver already returns Some(Scalar { u32 }) for fixture 45's future<u32>):** `resolve_future_stream_payload_prim` at `src/emit/transpile.rs:6404-6411` reads the per-scope `future_stream_payload_prims` side table populated during `extract_boundary_sigs_all_scopes`'s `CT::Defined` arm (`src/emit/transpile.rs:2921-2933`). Fixture 45's producer scope has ty-idx 0 (`type $fut_u32 (future u32)`), consumer scope has ty-idx 0 (`type $fut_u32 (future u32)`); each resolves to `Some(WitPrimType::Endpoint { side: FutureReadable, payload_prim: Scalar { byte_size: 4, float: false, .. } })`. Wait — the SIDE TABLE stores the *Endpoint* variant, but `emit_async_intrinsic_dispatch`'s `K::FutureNew { ty_idx }` arm at 6565-6582 does `match resolve_future_stream_payload_prim(...) { Some(payload) => emit_future_or_stream_new_dispatch(&sched, is_stream, &payload) }` — passing an `Endpoint` variant into `element_descriptor_pair_for_prim` at 6439-6470, which falls through the catch-all `_ => "{ copy: () => {}, serialize: () => {} }"` arm at 6468 (Endpoint is not the scalar branch). **This is a C6f-relevant bug**: the side table should store the PAYLOAD prim (the u32 Scalar), not the Endpoint that wraps it. See §Deviation §3 for the fix.

**Decision: Shape (a)** — rewire the snapshot invocation, flesh out the trampoline's Endpoint arms, and fix the side-table population to store the payload prim (not the Endpoint wrapper).

## 3. Baseline / anchors (verified against worktree HEAD `3077d81`)

Baseline: `main` at `3077d81 merge(async): Phase C C6e walker extension + endpoint widening (with C6f pre-work follow-up)`. Worktree: `/Users/zacharywhitley/git/wit-js-bindgen/.claude/worktrees/phase-c-c6f/`.

### Emit-side anchors (verified with `rg -n`)

- `src/emit/transpile.rs:684-887` — `enum WitPrimType` block; `Endpoint { side: EndpointSide, payload_prim: Box<WitPrimType> }` at 879-886; `EndpointSide` enum at 896-905.
- `src/emit/transpile.rs:965` — `future_stream_payload_prims: HashMap<u32, WitPrimType>` field on `ScopeWiring` (C6e-landed side table).
- `src/emit/transpile.rs:2702-2721` — `defined_to_prim`'s Future/Stream arms; C6e-landed `WitPrimType::Endpoint` construction. **NOTE:** this is what gets *stored* in the DefinedMap; whether the same value goes into the side table depends on the `extract_boundary_sigs_all_scopes` population site — see next anchor.
- `src/emit/transpile.rs:2921-2933` — the `CT::Defined(dt)` arm's side-table insert. Current code inserts the `defined_to_prim` output verbatim (the Endpoint wrapper). C6f Step 2 changes this to unwrap the payload for storage.
- `src/emit/transpile.rs:5137-5450+` — `emit_transpile_instantiate`; scope-primary detection at 5354; scope-primary registry emit at 5368; instances array allocation at 5343-5347; per-instance scheduler-map emit at 5417-5449 (loop at 5429-5438; primary alias at 5445-5448).
- `src/emit/transpile.rs:6404-6411` — `resolve_future_stream_payload_prim`.
- `src/emit/transpile.rs:6439-6470` — `element_descriptor_pair_for_prim` (Fixed by C6e's Scalar-float widening; C6f consumes as-is once Step 2's side-table fix lands).
- `src/emit/transpile.rs:6477-6485` — `emit_future_or_stream_new_dispatch` factory.
- `src/emit/transpile.rs:6512-6612+` — `emit_async_intrinsic_dispatch` (Result<String> post-C6e); FutureNew/StreamNew arm at 6565-6582.
- `src/emit/transpile.rs:7881-7981` — `detect_scope_primaries`; consumed by `emit_scope_primary_registry` and (implicitly) by the scheduler-map loop.
- `src/emit/transpile.rs:7987-8037` — `emit_scope_primary_registry`.
- `src/emit/transpile.rs:8503-9256+` — `emit_cross_scope_trampoline_body`. Arg-position Endpoint arm at 8771-8787 (STALE fall-through, replaced in Step 3). Return-position `indirect_return` matches! at 8521-8534 (Endpoint currently OMITTED — added in Step 3). Direct-return path at 9184-9193.
- `src/emit/transpile.rs:8347-8395` — `emit_cross_scope_trampoline_from_sig` + `emit_cross_scope_trampoline`; both call `emit_cross_scope_trampoline_body`.
- `src/emit/transpile.rs:9280+` — `emit_cross_scope_trampoline_body_ctx` (ctx-typed sibling; mirror Endpoint arm changes here too — Step 3).

### Runtime anchors (READ-ONLY for C6f)

- `src/marshal.rs:846-925` — `_bridgeEndpoint` body. Same-scheduler soundness confirmed by audit Finding D; no change needed.
- `src/marshal.rs:1687-1689` — `_lookupScheduler(schedulers, instance)` (returns null on miss — the `?? _scheduler` idiom in `emit_async_intrinsic_dispatch` falls back to the ambient alias).

### Fixture / snapshot / test anchors

- `tests/fixtures/wat/45-composed-async.wat` (105 lines; two nested components `$producer` at L22 + `$consumer` at L54; producer canon-lifts `produce: async func() -> future<u32>` at L44-49; consumer canon-lowers via `(canon lower (func $import_produce) async (memory $cons_libc_i "memory"))` at L82-83; consumer canon-lifts `do-work` at L92-97; root re-exports at L103-104). NO WAT CHANGE required by C6f.
- `tests/fixtures/wasm/45-composed-async.wasm` (~3 KB blob) — NOT regenerated.
- `tests/expected/45-composed-async/root.mjs` (currently 1732 lines, Consumer wrapper shape). WILL BE FULLY REGENERATED by Step 5 into a transpile-role shape (~800-1000 lines).
- `tests/expected/45-composed-async/root.d.ts` — untouched by C6f (transpile emit re-emits the same TS surface).
- `tests/snapshots.rs:25-50` — `run_wasm` + `run_input`. C6f Step 1 adds a NEW sibling function or inlines a variant for fixture 45.
- `tests/snapshots.rs:105` — `#[test] fn composed_async()`. Rewritten in Step 1 to route through `transpile_component_with_options`.
- `src/emit/mod.rs:2590-2630` — `p3_c6e_composed_async_fixture_45_snapshot_emits_bridge_site`. STRENGTHENED in Step 4 (retains `p3_c6e_*` prefix per §Deviation §5).
- `src/emit/mod.rs:2244-2299` — `p3_c6d_bridge_endpoint_body_defined_in_prelude_for_fixture_40` and siblings (unchanged by C6f — they lock the runtime body shape).

### `ctx.async_surface_seen` gate

Unchanged from C6d/C6e. Transpile emit's `_schedulers` map + `_scheduler` alias at `src/emit/transpile.rs:5417-5449` fires when the classifier detects `future<T>` / `stream<T>` / `error-context` / async func in the world — fixture 45 has all of these in both nested scopes. No new gate.

## 4. Deliverables (five landings, closes Task #32)

1. **Snapshot test rewire.** Change `#[test] fn composed_async()` at `tests/snapshots.rs:105` from `run_wasm(...)` (Consumer) to a new variant that reads `tests/fixtures/wasm/45-composed-async.wasm`, calls `wit_js_bindgen::transpile_component_with_options(&bytes, EmitOptions::default())`, writes to `tests/expected/45-composed-async/root.mjs`, and BLESS-diffs like the sibling `dual_two_blob_layout` at `tests/snapshots.rs:458-485`. Alternative: extend `run_wasm` with a new `mode: EmitMode` parameter — §Deviation §2 picks the standalone variant.

2. **Side-table stores payload prim (not Endpoint wrapper).** `extract_boundary_sigs_all_scopes`'s side-table population site at `src/emit/transpile.rs:2921-2933` currently inserts the raw `defined_to_prim` output (which for Future/Stream is `WitPrimType::Endpoint { payload_prim: <scalar> }`). C6f changes the insert to store `*payload_prim` (the unwrapped scalar) so `resolve_future_stream_payload_prim` returns `Some(WitPrimType::Scalar { byte_size: 4, float: false, .. })` for fixture 45's ty-idx-0, letting `element_descriptor_pair_for_prim`'s `(4, false)` arm dispatch to the real `_writeU32` copy closure. Without this, C6f's snapshot re-bless would still emit the no-op `{ copy: () => {}, serialize: () => {} }` stub.

3. **`emit_cross_scope_trampoline_body`'s `WitPrimType::Endpoint { .. }` arm (arg + return).** ARG position at 8771-8787: replace the stale fall-through with a real `_bridgeEndpoint(_schedulers, _instances[<src_g>], _a{cursor}, _schedulers, _instances[<dst_g>], "<side_literal>", <elem_desc>)` emission. `<src_g>` / `<dst_g>` are the source/destination global CI indices already threaded into the body (via `dst_global_ci` at 8506 for destination; source resolves via `src_scope_path` → global CI lookup — mirror the `_translateHandle` L8636 pattern). RETURN position: add `WitPrimType::Endpoint { .. }` to the `indirect_return` `matches!` at 8521-8534 IF endpoint returns are indirect (they're not — a single-slot handle is direct), OR add a dedicated Endpoint arm at the direct-return path near 9184 that wraps `_target(...)` in a `_bridgeEndpoint(_schedulers, _instances[<dst_g>], _target(...), _schedulers, _instances[<src_g>], "<side_literal>", <elem_desc>)` call (source and dest swap because the return flows from callee → caller). Mirror the changes to `emit_cross_scope_trampoline_body_ctx` at 9280+.

4. **Strengthen the C6e-landed Layer-1 test.** `p3_c6e_composed_async_fixture_45_snapshot_emits_bridge_site` at `src/emit/mod.rs:2590-2630` currently asserts only Fence #11 relaxation (no `payload type index` string) + prelude preservation. The C6f-deferred positive assertions comment-block at 2618-2629 becomes real assertions: `snap.contains("_bridgeEndpoint(")` AS A CALL SITE (not just prelude), `snap.contains(".futureNew({ copy: (m, src, dst) => _writeU32(m, dst, _readU32(m, src)),")` (real u32 dispatcher), `snap.contains("_lookupScheduler(_schedulers, _instances[")` (per-instance routing). Also assert `snap.matches("_schedulers.set(_instances[").count() >= 2` (two-entry map). Retain the `p3_c6e_` prefix per §Deviation §5.

5. **Fixture 45 re-bless with transpile-role shape.** `BLESS=1 cargo test --test snapshots composed_async` regenerates `tests/expected/45-composed-async/root.mjs`. Expected shape: ~800-1000 lines (transpile-role emitter's own overhead). Contains: two `_instances[N]` entries; two `_schedulers.set(_instances[G], _makeScheduler(_instances[G], {...}))` entries; a `_scheduler = _schedulers.get(_instances[<primary>])` alias line; at least one `_bridgeEndpoint(_schedulers, _instances[<src_g>], <handle>, _schedulers, _instances[<dst_g>], "future.readable", { copy: (m, src, dst) => _writeU32(m, dst, _readU32(m, src)), serialize: (m, val, dst) => _writeU32(m, dst, val) })` call site at the producer→consumer boundary; and a `(_lookupScheduler(_schedulers, _instances[<consumer_g>]) ?? _scheduler).futureNew({ copy: (m, src, dst) => _writeU32(m, dst, _readU32(m, src)), ... })` closure inside the consumer scope's async-intrinsic dispatch.

## 5. Design deviations from parent doc / Task #32 text

Numbered. Each states the parent guidance + divergence + reason.

**§1. Shape (a) — routing rewire — chosen over Shape (b) (same-scheduler routing on the existing Consumer path).** Task text: "Design MUST pick one and justify. Prefer shape (b) if the audit finds fixture 45's WAT truly has only one core-instance boundary from the walker's perspective; prefer shape (a) if the walker actually sees two but the emitter collapses." The audit (Finding A) reveals a third possibility: the walker sees two but the *emitter isn't being run*. Shape (b) as originally framed (same-scheduler routing) presupposes fixture 45 has one core-instance boundary that the walker sees; the WAT declares TWO core-instances (`$prod_ci`, `$cons_ci`) with distinct memories — this is a genuine two-scope shape at the component level. Extending the Consumer emit to synthesize `_bridgeEndpoint(...)` call sites would require walking the composed-component structure inside Consumer emit — architecturally wrong (Consumer emit treats wasm as a black box). Shape (a) — routing rewire — is the minimum-invasion fix; the transpile emitter already handles multi-instance correctly, and once the routing lands most of the code needed is C6d/C6e-landed. *Alternative rejected:* introduce a "Role::Transpile" variant that plumbs through `generate_with` — rejected because `transpile_component_with_options` is the correct entrypoint for a component-bytes input, and mixing it into the WIT-driven `generate` verb muddles the API.

**§2. Snapshot invocation is a NEW top-level function `run_transpile_wasm(name, wasm_name)` in `tests/snapshots.rs`, NOT an extension to `run_wasm`.** Task text: unspecified. Distilled C6f adds a sibling helper next to `run_wasm` at `tests/snapshots.rs:25-28`. Rationale: `run_wasm` is used by ~30 sync fixtures (60-record through 63-record-component and other WitPackage-decoded shapes) that MUST stay on Consumer emit (Fence #4 — sync fixtures byte-identical). Extending `run_wasm` with an emit-mode parameter would require touching every caller. A parallel `run_transpile_wasm` isolates C6f's one call site. *Alternative rejected:* inline the transpile invocation into the `composed_async` test directly (like `dual_two_blob_layout` does at `tests/snapshots.rs:458-485`) — kept as a viable fallback if bikeshed pressure prefers the inline shape.

**§3. Side-table stores the PAYLOAD prim, not the Endpoint wrapper.** Task text: unspecified. Audit Finding F reveals that C6e's side-table population site at `src/emit/transpile.rs:2921-2933` stores the raw `defined_to_prim(dt)` output — for a `(future u32)` type this is `Endpoint { side: FutureReadable, payload_prim: Scalar { byte_size: 4, .. } }`. `resolve_future_stream_payload_prim` returns this wrapper directly, and `emit_future_or_stream_new_dispatch` hands it to `element_descriptor_pair_for_prim`, which has no Endpoint arm and falls through to the no-op stub. C6f Step 2 changes the insert to unwrap `if let WitPrimType::Endpoint { payload_prim, .. } = &prim { *payload_prim.clone() } else { prim }` so the SIDE TABLE stores the payload directly. Rationale: the resolver's contract is "return the ELEMDESC PRIM for a future/stream ty-idx" — the wrapper is bookkeeping the walker owns. *Alternative rejected:* teach `element_descriptor_pair_for_prim` to unwrap Endpoint — rejected because the factory's contract is "given a prim, produce the copy/serialize pair"; the caller (dispatch) is responsible for handing in the correct prim.

**§4. `_bridgeEndpoint` runtime body UNCHANGED — same-scheduler case is soundness-safe.** Task text: "Consider whether `_bridgeEndpoint`'s runtime body handles the `srcScheduler === dstScheduler` case cleanly; verify by reading the body. If not, minimal `marshal.rs` body enhancement needed — noted as a step or a fence." Audit Finding D confirms the same-scheduler case allocates a fresh peer pair via `dstScheduler.futureNew(elemDesc)` at `src/marshal.rs:869-871` and pumps signals through distinct handles — semantically wasteful (extra table entries + a background microtask) but SOUND. Shape (a) produces a two-scheduler shape (not same-scheduler) for fixture 45 in the common case, so the same-scheduler code path only fires under a pathological wac-plug shape not in scope. No `marshal.rs` change is required; Fence #3 CARRIES.

**§5. Layer-1 test retains the `p3_c6e_` prefix.** Task text: "recommend one". Distilled C6f keeps `p3_c6e_composed_async_fixture_45_snapshot_emits_bridge_site` (not `p3_c6f_*`). Rationale: (a) the test's REGISTRATION (existence, invocation site, snapshot-file target) was landed at C6e; C6f only STRENGTHENS its assertions from "prelude preserved + no C6d diagnostic" to include "call site + real u32 dispatcher"; (b) renaming across arcs adds git churn without semantic content; (c) the C6e block's comment-and-code proximity (see `src/emit/mod.rs:2570-2630`) telegraphs "this is the shared C6e/C6f end-to-end test" better than a rename. *Alternative rejected:* rename to `p3_c6f_*` — rejected on the (b) grounds and because the C6e block's design deviation §7 documented the rename convention as "when the semantic content SHIFTS, rename"; here the assertion set STRENGTHENS but the semantic content (fixture 45 grows bridge site) is exactly what C6e's test was pre-declared for.

**§6. `emit_cross_scope_trampoline_body_ctx` at `src/emit/transpile.rs:9280+` gets the same Endpoint-arm treatment as `_body`.** Task text: unspecified. The two functions handle different trampoline construction paths (`emit_cross_scope_trampoline` calls `_ctx`, `emit_cross_scope_trampoline_from_sig` calls the non-ctx `_body`); both walk the same primitive-lift/lower discipline. C6f Step 3 mirrors the Endpoint-arm changes in both to preserve the "either path produces the same bridge emission" invariant. Rationale: the `_ctx` variant is used by the p2h wac-plug adopt lane (`src/emit/transpile.rs:4789-4813`); if we only fix `_body` and later a wac-plug shape carries a future<T> handle, the wac-plug trampoline would silently pass through with a raw slot.

**§7. Thread `wiring: &Wiring` into `emit_cross_scope_trampoline_body` + `_body_ctx`.** Task text: unspecified. `emit_cross_scope_trampoline_body` receives `src_scope_path: &[u32]`; the global CI for the source scope's primary instance is `wiring.global_ci(src_scope_path, primary_local_idx)?` — but the body doesn't currently take `wiring` as an arg. Alternatives: (a) thread `wiring: &Wiring` into the signatures (~4 call sites at 8358, 8392, 4789, 4813); (b) resolve source global CI at call time by capturing it into the trampoline body via `scope_key_str` + a `_scopePrimaryG[key]` global map. Picked (a) — smaller blast radius, preserves the emit-time resolution discipline that other cross-scope trampoline arms already rely on. *Alternative rejected:* `_scopePrimaryG` map — rejected because it introduces a new global map that duplicates data `detect_scope_primaries` already computed.

## 6. Fence discipline (SCOPE_NOTE — carry forward from C6d/C6e unless RELAXED)

Numbered. C6f carries C6d/C6e fences forward with ONE RELAXATION (Fence #7 — fixture 45's snapshot changes shape entirely) and adds ONE NEW fence (Fence #13 — transpile snapshot invocation).

**#1. `_makeScheduler` factory** at `src/marshal.rs` UNCHANGED. Fence carried from C5a/C6a/C6b/C6c/C6d/C6e. Tripwire: `git diff main..HEAD -- src/marshal.rs` empty.

**#2. `_lookupScheduler` UNCHANGED.** Signature and body byte-identical. Tripwire: `git diff main..HEAD -- src/marshal.rs` empty.

**#3. Every C4/C5a/C5b/C6a/C6b/C6c/C6d/C6e-landed Scheduler method signature and BODY UNCHANGED, including `_bridgeEndpoint`.** C6f is emit-only. Tripwire: `git diff main..HEAD -- src/marshal.rs` MUST be empty.

**#4. Consumer + Implementer wrap-site TEXT for sync-only imports byte-identical.** Every `_wasmImports[...][...] = (...args) => { ... }` where the WIT function is NOT async and NOT `--async-imports`-matched emits pre-C6f bytes. Tripwire (post Step 5): `git diff tests/expected/ | rg -c '^-.*_wasmImports\['` returns zero for every sync fixture (03-35, 50-53, 60-63, 70-72, 80-81, 9X-*).

**#5. C6c's `beginHostImportSubtask` IIFE ownership discipline UNCHANGED.** No touch. Tripwire: `git diff main..HEAD -- src/marshal.rs` empty.

**#6. `element_descriptor_pair_for_prim` scalar-arm byte-identity for u8/u16/u32/u64/f32/f64.** RELAXATION of C6d Fence #6 remains in effect (C6e-landed Scalar-float widening); C6f consumes the factory as-is. Tripwire: `rg 'copy: \(m, src, dst\) => _writeU32' tests/expected/40-future-scalar/w.mjs` unchanged pre/post C6f (fixture 40 byte-identical per Fence #4).

**#7. Fixture 45's snapshot re-blesses to an ENTIRELY NEW SHAPE — RELAXATION.** C6d/C6e's Fence #6 for fixture 45 asserted "prelude preservation + narrow body drift"; C6f RELAXES this because the transpile-role emit produces a materially different `instantiate()` body (~800-1000 lines vs today's 1732-line Consumer shape). The blessed snapshot IS a full replacement, not a delta. The Fence #4 promise on OTHER fixtures (byte-identity for 03-44 / 50-72 / 80-9X) still holds. Post-Step 5 tripwire: `git diff tests/expected/45-composed-async/root.mjs | wc -l` non-zero (expected; the file is largely rewritten). Every other `git diff tests/expected/<name>/` per Fence #4.

**#8. Fixture .wasm regeneration boundary.** Fixture 45's .wasm is NOT regenerated (WAT unchanged per §Deviation §1); fixtures 40-44's .wasm are NOT regenerated. Every emit-side change is JS-body only.

**#9. `emit_cross_scope_trampoline_body` invariants for scalar / string / list / handle / recordpod / listofstring / listofhandlestringtuple / listofstringstringtuple / variant / recordaggregate / flags / enum / resultlisterr / aggregate arms UNCHANGED.** Only the `WitPrimType::Endpoint { .. }` arg-position arm at 8771-8787 body changes; the return-position addition is a NEW ARM insertion. Tripwire: `git diff tests/expected/60-*/ tests/expected/61-*/ tests/expected/62-*/ tests/expected/63-*/` empty after bless (transpile-role fixture set).

**#10. `.d.ts` fixture files unchanged for every fixture.** Fixture 45's `.d.ts` may re-bless to an identical output (transpile emit re-runs the same TS extractor); IF the bless drifts the .d.ts, STOP and re-diagnose Step 1's routing invocation (transpile TS emit differences would signal a bug).

**#11. Fence #11 relaxation from C6e (no `todo!()` / `unimplemented!()` / `panic!()` in production paths; no fail-loud runtime throw closure) CARRIES.** C6f's Endpoint arm bodies emit `_bridgeEndpoint(...)` calls, not runtime throws. Tripwire: `rg -n "throw new Error.*payload type index" tests/expected/45-composed-async/root.mjs` returns ZERO post-bless.

**#12. Prior-art `_translateHandle` at `src/marshal.rs:288-330` UNCHANGED.** C6f does not touch the resource-side trampoline.

**#13. NEW — Snapshot invocation for fixture 45 uses `transpile_component_with_options`, NOT `generate`.** The new `run_transpile_wasm` (§Deviation §2) is the SOLE entrypoint for fixture 45. Every other fixture in `tests/snapshots.rs` continues on its existing invocation (`run`, `run_named`, or `run_wasm`). Tripwire post-C6f: `rg -n "run_transpile_wasm" tests/snapshots.rs` returns exactly ONE definition + ONE call site (`composed_async`).

## 7. Step-by-step plan (5 commits — one per deliverable, per implement-async-stream.js convention)

### Step 1 — Rewire fixture 45's snapshot invocation through `transpile_component_with_options`

**File:** `tests/snapshots.rs`
**Anchors:**
- `run_wasm` at 25-28 (sibling helper reference shape).
- `composed_async` at 105 (rewrite).
- `dual_two_blob_layout` at 458-485 (transpile-invocation template).

Add a new helper next to `run_wasm`:
```rust
fn run_transpile_wasm(name: &str, wasm_name: &str, world: Option<&str>) {
    let input = fixtures_dir().join("wasm").join(format!("{wasm_name}.wasm"));
    let bytes = fs::read(&input).expect("read wasm");
    let js = wit_js_bindgen::transpile_component_with_options(
        &bytes,
        wit_js_bindgen::EmitOptions::default(),
    ).expect("transpile");
    let world_name = world.unwrap_or("root");
    let expected_root = expected_dir().join(name);
    let expected_js = expected_root.join(format!("{world_name}.mjs"));
    if std::env::var("BLESS").is_ok() {
        fs::create_dir_all(&expected_root).unwrap();
        fs::write(&expected_js, &js).unwrap();
        return;
    }
    let expected_js_s = fs::read_to_string(&expected_js).expect("expected mjs missing");
    assert_eq!(js, expected_js_s, "js mismatch for {name}");
}
```

Rewrite line 105:
```rust
#[test] fn composed_async() { run_transpile_wasm("45-composed-async", "45-composed-async", Some("root")); }
```

Note: transpile emit doesn't re-emit `.d.ts` (see `transpile_component_with_options` returns String, not (String, String)); the current `root.d.ts` at `tests/expected/45-composed-async/root.d.ts` stays as it is (from the C6d-era Consumer bless). If Step 5's bless notices a .d.ts mismatch, re-check — but the transpile helper does not touch .d.ts.

**LoC estimate:** +20 / -1 in `tests/snapshots.rs`.

**cargo check:** green.

**cargo test rubric:** `cargo test --test snapshots composed_async` fails with a snapshot mismatch (expected — Step 5 blesses); every other snapshot passes unchanged.

**Commit subject:** `test(async-c6f): Step 1 — route fixture 45 snapshot through transpile_component_with_options`

### Step 2 — Side-table stores payload prim (unwrap Endpoint at insertion)

**File:** `src/emit/transpile.rs`
**Anchors:**
- `extract_boundary_sigs_all_scopes` — `CT::Defined(dt)` arm side-table population at 2921-2933.

Current shape (approximate, verify at implementation time):
```rust
let prim = defined_to_prim(dt, &defined);
scope.future_stream_payload_prims.insert(ti, prim.clone());
// ... rest of arm
```

Change to:
```rust
let prim = defined_to_prim(dt, &defined);
let payload_for_table = match &prim {
    WitPrimType::Endpoint { payload_prim, .. } => (**payload_prim).clone(),
    other => other.clone(),
};
scope.future_stream_payload_prims.insert(ti, payload_for_table);
// ... rest of arm
```

Rationale: `emit_async_intrinsic_dispatch`'s `K::FutureNew { ty_idx }` arm at 6565 uses `resolve_future_stream_payload_prim` to produce the PAYLOAD (not the endpoint) — dispatching the endpoint would fall through the no-op stub in `element_descriptor_pair_for_prim`.

**LoC estimate:** +6 / -1 in `src/emit/transpile.rs`.

**cargo check:** green.

**cargo test rubric:** C6e Layer-1 test `p3_c6e_resolver_returns_some_for_scalar_u32_payload` (at `src/emit/mod.rs`, C6e-added) — if its assertion checks `Some(Scalar { .. })` this remains green; if it checks `Some(Endpoint { .. })` it fails and needs updating (audit at implementation — the C6e design's Deliverable 4 test #4 asserted `Some(Scalar { byte_size: 4, float: false, .. })`, so it stays green).

**Commit subject:** `feat(async-c6f): Step 2 — side table stores payload prim (unwrap Endpoint at insertion)`

### Step 3 — `emit_cross_scope_trampoline_body`'s Endpoint arm (arg + return) emits `_bridgeEndpoint(...)`

**File:** `src/emit/transpile.rs`
**Anchors:**
- `emit_cross_scope_trampoline_body` at 8503; Endpoint arg arm at 8771-8787.
- `indirect_return` matches! at 8521-8534 (Endpoint currently absent).
- Direct-return path at 9184-9193.
- `emit_cross_scope_trampoline_body_ctx` at 9280+ (mirror).
- `EndpointSide::side_literal()` helper at src/emit/transpile.rs:900+ (returns the JS string).

Replace the Endpoint arg-position arm at 8771-8787:
```rust
WitPrimType::Endpoint { side, payload_prim } => {
    // Phase C C6f — future/stream endpoint at a cross-scope boundary.
    // Mint a peer pair on dst via _bridgeEndpoint(...) and pass the
    // dst-scope handle to the callee. The runtime body handles the
    // same-scheduler case correctly (mints a fresh peer pair; wasteful
    // but sound — see docs/design-async-phase-c6f-multi-instance-fixture45.md §Deviation §4).
    let handle_slot = format!("_a{}", src_cursor);
    let dst_handle = format!("_dstEp{idx}");
    let src_g_expr = /* resolve source scope's global CI — mirror _translateHandle L8636 pattern */;
    let elem_desc = element_descriptor_pair_for_prim(payload_prim.as_ref());
    let side_lit = side.side_literal();
    writeln!(
        &mut lift_lower_stmts,
        "        const {dst_handle} = _bridgeEndpoint(_schedulers, _instances[{src_g}], {handle_slot}, _schedulers, _instances[{dst_g}], {side_lit_lit}, {elem_desc});",
        src_g = src_g_expr,
        dst_g = dst_global_ci,
        side_lit_lit = js_string(side_lit),
    )?;
    translated_arg_names.push(dst_handle);
    src_cursor += 1;
}
```

Add `WitPrimType::Endpoint { .. }` handling for return position. Since a future/stream handle return is a SINGLE i32 slot (direct-return path), extend the direct-return block at 9184-9193 to bridge before returning:
```rust
} else {
    match prim {
        WitPrimType::Endpoint { side, payload_prim } => {
            let elem_desc = element_descriptor_pair_for_prim(payload_prim.as_ref());
            let side_lit = side.side_literal();
            writeln!(
                &mut return_stmts,
                "        const _retH = _target({args}); return _bridgeEndpoint(_schedulers, _instances[{dst_g}], _retH, _schedulers, _instances[{src_g}], {side_lit_lit}, {elem_desc});",
                args = translated_arg_names.join(", "),
                dst_g = dst_global_ci,
                src_g = /* resolve source scope's global CI */,
                side_lit_lit = js_string(side_lit),
            )?;
        }
        _ => {
            writeln!(
                &mut return_stmts,
                "        return _target({});",
                translated_arg_names.join(", ")
            )?;
        }
    }
}
```

Note the src/dst swap on return-position: the callee (dst) returns a handle in dst-scope numbering; the caller (src) needs a handle in src-scope numbering.

Mirror both changes in `emit_cross_scope_trampoline_body_ctx` at 9280+.

**LoC estimate:** +50 / -15 in `src/emit/transpile.rs` (arg arm rewrite ~20 lines, return arm addition ~15 lines, mirror in `_body_ctx` ~20 lines, signature threading ~5 lines / 4 sites).

**cargo check:** green.

**cargo test rubric:** transpile fixture set (`wasm_wit_pkg_record`, `wasm_real_component`, etc. at `tests/snapshots.rs:115+`) stays byte-identical (Fence #9 — those fixtures don't surface Endpoint). Fixture 45 fails on the mismatch (bless in Step 5).

**Commit subject:** `feat(async-c6f): Step 3 — cross-scope trampoline Endpoint arm emits _bridgeEndpoint call site`

### Step 4 — Strengthen `p3_c6e_composed_async_fixture_45_snapshot_emits_bridge_site`

**File:** `src/emit/mod.rs`
**Anchor:** the deferred-assertion comment block at 2618-2629 inside the test at 2590.

Replace the deferred-block comment with real assertions:
```rust
// C6f Deliverable 4 — positive assertions (strengthened from C6e's
// prelude-only checks). Fixture 45's transpile-role emit now surfaces
// (a) a live _bridgeEndpoint( call site, (b) a real .futureNew({ copy:
// _writeU32, ... }) dispatcher for the u32 payload, (c) per-instance
// scheduler routing via _lookupScheduler(_schedulers, _instances[N]).
assert!(
    snap.contains("_bridgeEndpoint(_schedulers, _instances["),
    "fixture 45 must emit a live _bridgeEndpoint call site (not just prelude body)"
);
assert!(
    snap.contains(".futureNew({ copy: (m, src, dst) => _writeU32(m, dst, _readU32(m, src)),"),
    "fixture 45 must emit real u32 elemDesc dispatch (not the no-op stub)"
);
assert!(
    snap.contains("_lookupScheduler(_schedulers, _instances["),
    "fixture 45 must route async-intrinsic dispatch through _lookupScheduler + per-instance scheduler map"
);
let scheduler_set_count = snap.matches("_schedulers.set(_instances[").count();
assert!(
    scheduler_set_count >= 2,
    "fixture 45 must emit at least 2 _schedulers.set(_instances[..]) entries (producer + consumer scope); got {scheduler_set_count}"
);
```

Keep the existing `!snap.contains("payload type index")` (Fence #11 relaxation) and `snap.contains("function _bridgeEndpoint(")` (prelude preservation) assertions unchanged.

**LoC estimate:** +25 / -14 in `src/emit/mod.rs` (comment block → assertion block).

**cargo check:** green.

**cargo test rubric:** fails until Step 5 blesses fixture 45.

**Commit subject:** `test(async-c6f): Step 4 — strengthen p3_c6e_composed_async_fixture_45 Layer-1 assertions`

### Step 5 — Bless fixture 45 snapshot (transpile-role shape)

Run:
```
BLESS=1 cargo test --test snapshots composed_async
cargo test --test snapshots     # confirm zero drift on 03-44 / 50-72 / 80-9X
```

Expected drift:
- `tests/expected/45-composed-async/root.mjs`: FULL REGENERATION (~800-1000 lines; today's 1732-line Consumer wrapper is entirely replaced by the transpile emit).
- Every other snapshot: byte-identical.

Post-bless verification per §8 snapshot drift matrix.

**LoC estimate:** N/A (auto-blessed; blob is ~30-50 KB).

**Commit subject:** `test(async-c6f): Step 5 — bless fixture 45 snapshot (transpile-role _bridgeEndpoint call site + two-scheduler shape)`

## 8. Snapshot drift matrix

CRITICAL — fixture 45 changes shape entirely (Fence #7 RELAXATION). Every other fixture stays byte-identical.

| Fixture bucket | File count | Expected byte drift | Assertion |
|---|---|---|---|
| Sync 03-35 | ~30 | 0 bytes | Fence #4 — `git diff` per-fixture zero |
| Sync 50-53, 60-63, 70-72, 80-81, 9X-*, transpile 60-* | ~35 | 0 bytes | Fence #4 / #9 — per-fixture zero |
| Async 40-44 (Consumer-role) | 5 x w.mjs | 0 bytes | Fence #4/#6 — byte-identity preserved |
| Async 45 (Transpile-role NEW SHAPE) | 1 x root.mjs | FULL REPLACE (~800-1000 lines) | Deliverable 5 — Fence #7 RELAXATION; contains `_bridgeEndpoint(_schedulers, _instances[`, `.futureNew({ copy: (m, src, dst) => _writeU32,`, `_lookupScheduler(_schedulers, _instances[`, `>=2 _schedulers.set(_instances[` |
| .d.ts files (all incl. 45) | ~70 | 0 bytes | Fence #10 |

**Critical post-bless verification:**
```
cargo test --test snapshots              # every snapshot passes without BLESS=1
git diff tests/expected/40-*/            # empty
git diff tests/expected/41-*/            # empty
git diff tests/expected/42-*/            # empty
git diff tests/expected/43-*/            # empty
git diff tests/expected/44-*/            # empty
git diff tests/expected/45-*/root.d.ts   # empty (Fence #10)
git diff tests/expected/45-*/root.mjs    # non-empty; contains the four positive patterns
```

Total blessed byte drift: ~30-50 KB across fixture 45's single .mjs file (delta from Consumer wrapper to transpile-role emit).

## 9. Runtime `_bridgeEndpoint` same-scheduler soundness

Dedicated audit result per Task #32's "Consider whether `_bridgeEndpoint`'s runtime body handles the `srcScheduler === dstScheduler` case cleanly" prompt.

**Verdict: SOUND. No runtime change required.**

`_bridgeEndpoint` at `src/marshal.rs:846-925`:
1. Primary lookup (847-849) resolves `srcScheduler = srcSchedulers.get(srcInstance)` and `srcEntry = srcScheduler._waitables.get(srcHandle)`.
2. Fallback scan (853-858) iterates `srcSchedulers.values()` on miss — unchanged behaviour.
3. `dstScheduler = dstSchedulers.get(dstInstance)` (863) — WHEN `srcSchedulers === dstSchedulers` AND `srcInstance === dstInstance`, this equals `srcScheduler`.
4. `[dstReadHandle, dstWriteHandle] = dstScheduler.futureNew(elemDesc)` (869-871) mints FRESH handle-table entries on `dstScheduler._waitables`. Since `_makeHandleTable` yields monotonically increasing slot indices, `dstReadHandle`, `dstWriteHandle` are BOTH distinct from `srcHandle` in the same-scheduler case.
5. Background pump (875-921) reads `srcHandle` and writes `dstWriteHandle` — three DIFFERENT handles; no self-loop, no aliasing.
6. Return `srcIsReadable ? dstReadHandle : dstWriteHandle` (924) hands the caller a fresh handle in dst-scope numbering — even in the same-scheduler case.

Consequence: fixture 45's Shape (a) transpile emit produces TWO schedulers (producer + consumer) so the same-scheduler case doesn't fire in the common path. But even in a pathological future where the emitter routes both sides through the same scheduler (e.g. a wac-plug'd single-instance shape), the runtime body handles it correctly — allocates an extra peer pair (wasteful) and pumps elements through it (semantically correct rendezvous). NO `marshal.rs` change required by C6f.

Tripwire (post-C6f):
```
git diff main..HEAD -- src/marshal.rs        # must be empty
rg -n "_bridgeEndpoint\(_schedulers" tests/expected/45-composed-async/root.mjs  # >= 1 hit
```

## 10. Explicit non-goals

Every item listed here is EXPLICITLY DEFERRED from C6f:

- **Aggregate / record / variant / list payloads in `future<T>` / `stream<T>`.** C6g arc. C6f lands scalar u32 payloads only (fixture 45's shape). Compound payloads still resolve to `WitPrimType::Aggregate` at the walker (or unwrapped to Aggregate at Step 2's side-table insert) and fall through the elemDesc factory's no-op stub. Rendezvous fires; element data is dropped silently.
- **`error-context` cross-scope bridge.** C6h arc. `WitPrimType::ErrorContext` doesn't exist today; error-context degrades to `WitPrimType::Aggregate` at the walker and doesn't invoke `_bridgeEndpoint` (no Endpoint wrap). A future PR extends `WitPrimType` and adds a sibling `_bridgeErrorContext` runtime helper.
- **CLI `--async-abi` flag** — LANDED at C7 (`997d1d9`). Sibling arc.
- **wasmtime round-trip harness / cross-runtime execution verification for fixture 45.** C8 arc. C6f is emit-only; C8 is the first end-to-end verification that fixture 45's blessed .mjs actually round-trips a `future<u32>` handle through the two-scope bridge.
- **`_bridgeEndpoint` batched multi-element stream rendezvous.** Currently one-element per iteration (see `src/marshal.rs:875-921`); optimization is out of scope.
- **`.wac`-composed fixture support.** Fixture 45 stays hand-authored component-form WAT (C6d Deviation §4 carried).
- **New `.wat` / `.wasm` fixtures under `tests/fixtures/`.** C6f is fixup-only; no new fixtures.
- **Fixture 40-44 .wasm regeneration.** Fence #8 — the .wasm blobs are stable; only fixture 45's .mjs re-blesses.
- **`_bridgeEndpoint`'s runtime body cross-memory element copy correctness.** The C6d body handles the same-memory case; cross-memory correctness (when `srcScheduler.memory !== dstScheduler.memory` — the actual fixture 45 scenario) is a C8 concern once wasmtime actually drives the fixture. The runtime pump uses `dstScheduler.realloc` for the scratch slot (`src/marshal.rs:880`) which is the correct memory, but the copy closure inside elemDesc reads via `srcScheduler.memory` — verify at C8.
- **Layer-1 test coverage of the return-position Endpoint arm at `emit_cross_scope_trampoline_body`.** Fixture 45 exercises only the arg-position (or only the return-position — check WAT); the OTHER arm gets code coverage via emit tests but no snapshot lock. C6g/C6h likely surface the second position via a fixture 46/47.

## 11. Anti-fence verification checklist (for the Verify agent)

The Verify agent should probe each concern and refute the design if any fails.

1. **`p3_c6e_composed_async_fixture_45_snapshot_emits_bridge_site` positive assertions HOLD post-Step 5 bless.** Refutation: `cargo test --test emit p3_c6e_composed_async_fixture_45_snapshot_emits_bridge_site` fails on any of the four positive assertions. Root causes: Step 2 side-table unwrap missed (dispatcher still emits no-op stub), Step 3 Endpoint arm didn't fire (raw slot pass-through), Step 3's `src_g` resolution wrong (`_instances[0]` on both sides instead of `[0]`/`[1]`), or Step 1's routing didn't land (fixture 45 still on Consumer emit).

2. **Fence #4 (sync-only invariant) HOLDS.** Post-bless: `git diff tests/expected/03-*/ tests/expected/05-*/ ... (through 35)` and equivalent for 50-53, 60-63, 70-72, 80-81, 9X-* must all be empty. Any sync fixture drift is a fence violation — revert Steps 3-5 and re-diagnose whether `emit_cross_scope_trampoline_body`'s Endpoint arm accidentally fires on non-async fixtures (it shouldn't — Endpoint only surfaces from the walker's Future/Stream arm, which requires the WIT to declare a future/stream type).

3. **Fixture 45 blessed snapshot has TWO `_schedulers.set(_instances[N]` entries.** Refutation: `rg -c '_schedulers.set\(_instances\[' tests/expected/45-composed-async/root.mjs` returns fewer than 2. Root cause: `detect_scope_primaries` didn't emit a primary for one of the two scopes (producer or consumer) — audit `scope.canon_functions` and `scope.core_memory_provenance` for the missing scope.

4. **`_bridgeEndpoint(` call site closure captures.** The generated call site's arguments resolve `_schedulers` (the Map) + `_instances[N]` (the specific instance-object reference); NEITHER `_scheduler` (the ambient alias) NOR `_instance` (Consumer-role fallback). Refutation: `rg -n '_bridgeEndpoint\(_scheduler,' tests/expected/45-composed-async/root.mjs` returns any hit.

5. **Fixture 45's `.futureNew({ copy: ..., serialize: ... })` dispatcher payload matches u32.** Refutation: dispatcher emits `_writeU8` / `_writeF32` — Layer-1 test asserts `_writeU32`. Root cause: Step 2's unwrap stored the Endpoint (falls through to no-op stub) — check `element_descriptor_pair_for_prim` traces.

6. **`ctx.async_surface_seen` gate coverage.** Sync fixture 03's snapshot contains ZERO of `_bridgeEndpoint(`, `.futureNew({`, `_writeF32` (unless the WIT has an unrelated f32 field). Refutation: `rg -n '_bridgeEndpoint\|.futureNew\(' tests/expected/03-*/w.mjs` returns non-zero hits.

7. **Runtime `_bridgeEndpoint` body UNCHANGED.** `git diff main..HEAD -- src/marshal.rs` empty. Refutation: any change to marshal.rs in C6f — Fence #3.

8. **Fence #11 relaxation soundness (no `payload type index` string in fixture 45).** Refutation: `rg -n "payload type index" tests/expected/45-composed-async/root.mjs` returns any hit. Root cause: `emit_async_intrinsic_dispatch`'s `K::FutureNew` arm's `None` branch fired (which now returns `Err`, so the entire transpile aborted — the snapshot wouldn't even bless). If the string is present, Step 2's side-table unwrap left ty-idx-0 unpopulated.

9. **`emit_cross_scope_trampoline_body_ctx` mirrored.** Refutation: `rg -n "_bridgeEndpoint" src/emit/transpile.rs | wc -l` should show at least ~4 emission sites (arg + return in each of `_body` and `_body_ctx`), plus one Rust-const string reference. If only 2, `_body_ctx` was skipped.

10. **Transpile emit path for fixture 45 exercised.** Refutation: `tests/expected/45-composed-async/root.mjs` still contains `const _instance_ = await WebAssembly.instantiate(module, _wasmImports);` (Consumer emit signature). Step 1's routing didn't land.

11. **Side-table population invariant.** Refutation: a Layer-1 test that constructs a synthetic Wiring with a `future<u32>` type and inspects `wiring.scopes[<path>].future_stream_payload_prims[0]` — expects `WitPrimType::Scalar { byte_size: 4, float: false, .. }`; fails if `WitPrimType::Endpoint { .. }` (Step 2 not landed). This is optional but recommended as a new Layer-1 test if not already present.

12. **`.d.ts` byte-identity for fixture 45.** Refutation: `git diff tests/expected/45-composed-async/root.d.ts` non-empty post-Step 5. Root cause: `transpile_component_with_options` doesn't emit `.d.ts`, so the file stays as-is (no change) — if drift appears, some other emitter is touching it.

13. **Fixture 45's WAT UNCHANGED.** `git diff main..HEAD -- tests/fixtures/wat/45-composed-async.wat tests/fixtures/wasm/45-composed-async.wasm` empty. C6f is emit-only.

## 12. Follow-up (post-C6f — landed on top of green C6f HEAD)

Deferred from C6f; opens as separate tickets.

- **C6g: Aggregate payload elemDesc pairs.** Extend `element_descriptor_pair_for_prim` at `src/emit/transpile.rs:6439` to emit real `{ copy, serialize }` closures for `RecordPod` / `RecordAggregate` / `Variant` / `Flags` / `Enum` payloads. Requires walker extension in `defined_to_prim` to preserve the compound layout at the Endpoint's `payload_prim` (already there via `WitPrimType::{RecordPod, RecordAggregate, Variant, Flags, Enum}`) and factory-side closures that memcpy the correct byte extent. Scope: ~200 LoC across factory + Layer-1 tests + fixture 46 (composed-async with `future<record { a: u32, b: u32 }>` payload).

- **C6h: `error-context` cross-scope bridge.** Extend `WitPrimType` with `ErrorContext` variant (or reuse `Aggregate` with a discriminant flag), grow `_bridgeErrorContext` runtime helper next to `_bridgeEndpoint` at `src/marshal.rs`, wire through the same trampoline arm. Scope: ~100 LoC + fixture 47.

- **C8: wasmtime round-trip harness.** First end-to-end verification that fixture 45's C6f-blessed .mjs actually round-trips a `future<u32>` handle through the two-scope bridge. Requires wasmtime pinned to a P3-supporting version + a shim WASI environment. Blocked on C6f (which lands the trampoline call site) AND on the cross-memory correctness audit of `_bridgeEndpoint`'s copy closures (§10 non-goal — the same-memory case is landed; cross-memory needs verification once the fixture actually runs).

- **Runtime observability for the same-scheduler wasteful-peer-pair case.** If profiling under fixture 45's C6f shape reveals the wasteful same-scheduler bridge (which shouldn't fire for the actual two-scheduler fixture but might for future wac-plug shapes), add a fast-path in `_bridgeEndpoint` that detects `srcScheduler === dstScheduler` and short-circuits by aliasing the handle instead of pumping. Out-of-scope for C6f — noted for future perf work.

- **Layer-1 coverage of the return-position Endpoint arm.** C6f's Step 3 adds a return-position Endpoint arm at `emit_cross_scope_trampoline_body`'s direct-return path (near 9184). Fixture 45 exercises one of arg/return position (audit at implementation which); the OTHER position gets no snapshot lock. C6g's fixture 46 likely fills the gap.
