# Phase C C6g — Aggregate Payload elemDesc Pairs

Scope-focused distilled design for the C6f follow-up landing (`docs/design-async-phase-c6f-multi-instance-fixture45.md`). C6f produced fixture 45's live `_bridgeEndpoint(_schedulers, _instances[3], _retH, _schedulers, _instances[0], "future.readable", { copy: (m, src, dst) => _writeU32(m, dst, _readU32(m, src)), serialize: (m, val, dst) => _writeU32(m, dst, val) })` call site at `tests/expected/45-composed-async/root.mjs:1808`, but only for a **scalar u32** payload. C6g widens the payload contract of the elemDesc factory (`element_descriptor_pair_for_prim` at `src/emit/transpile.rs:6458`) so aggregate payloads (record / tuple / variant / flags / enum) reach the cross-scope bridge with a **real** memcpy-based `{ copy, serialize }` pair instead of the current no-op stub. Adds a new hand-authored composed-async fixture 46 (`future<record<u32,u32>>` — 8-byte POD payload) to lock the aggregate emit path on the transpile-role snapshot. Fixture 45 stays byte-identical (Fence #7 carried); `marshal.rs` stays byte-identical (Fence #3 carried); walker + WitPrimType enum + trampoline body match arms are UNCHANGED. Feeds C6h (`error-context` cross-scope bridge), C6i (aggregate payloads > 8 bytes — requires marshal.rs scratch enlargement), C6j (pointer-carrying payloads — requires elemDesc contract redesign), C8 (wasmtime round-trip harness) — all unchanged. Baseline: `main` at `b18984d`. Worktree: `/Users/zacharywhitley/git/wit-js-bindgen/.claude/worktrees/phase-c-c6g/`.

## §0. Load-bearing audit (three questions, cited answers)

The C6g scope depends on which of the walker / factory-enum / emit-site tiers already covers aggregates. Answers below determine whether C6g is emitter-only, walker+emitter, or all three.

### Q1. Walker coverage — does `defined_to_prim` visit aggregate payload types on canonical `future`/`stream` type definitions?

**Answer: YES — walker coverage is COMPREHENSIVE.** `defined_to_prim`'s Future/Stream arms at `src/emit/transpile.rs:2702-2721` construct `WitPrimType::Endpoint { side, payload_prim: Box::new(payload) }` where `payload = valtype_to_prim(vt, defined)`. `valtype_to_prim` at `src/emit/transpile.rs:2147-2154` resolves `ComponentValType::Type(idx)` by consulting the scope's `DefinedMap` (`defined.get(idx).cloned().unwrap_or(WitPrimType::Aggregate)`). Because `extract_boundary_sigs_all_scopes` processes `CT::Defined` entries in declaration order (each `insert(ti, defined_to_prim(dt, &snapshot))` at `src/emit/transpile.rs:2937`), a `future<record<u32,u32>>` sees the record's ty-idx already populated as `WitPrimType::RecordPod { size: 8, align: 4, flat_slots: 2 }` in the DefinedMap by the time the future's `CT::Defined` arm fires. The C6f side-table population at `src/emit/transpile.rs:2931-2952` unwraps the Endpoint wrapper and stores the payload prim directly:

```
let payload_for_table = match &p {
    WitPrimType::Endpoint { payload_prim, .. } => Some((**payload_prim).clone()),
    _ => None,
};
```

So `wiring.scopes[<path>].future_stream_payload_prims[<future_ty_idx>]` correctly ends up as `WitPrimType::RecordPod { size: 8, align: 4, .. }` for a `future<record<u32,u32>>` declaration, `WitPrimType::Variant { .. }` for a `future<result<u32, u32>>`, `WitPrimType::String` for a `future<string>`, etc. **No walker change is required in C6g.**

### Q2. Factory-enum coverage — does `WitPrimType` already have aggregate variants?

**Answer: YES — every aggregate variant exists.** `enum WitPrimType` at `src/emit/transpile.rs:684-887` already carries: `Scalar { slots, byte_size, byte_align, float }` (704), `String` (706), `ListPod { elem_size, elem_align }` (709), `Handle { .. }` (712), `RecordPod { size, align, flat_slots }` (724), `ListOfHandleStringTuple { .. }` (743), `ListOfString` (755), `ListOfStringStringTuple` (759), `Variant { size, align, disc_size, num_cases }` (774), `RecordAggregate { size, align }` (799), `Flags { size, align }` (810), `Enum { size, align, num_cases }` (830), `ResultListErr { .. }` (858), `Aggregate` (869), `Endpoint { side, payload_prim: Box<WitPrimType> }` (879). Every one of the aggregates called out by the C6g task (record / tuple / variant / flags / enum / list / string) has a first-class variant added in earlier Phase 2 arcs (2j / 2ℓ.5 / 2ℓ.6 / 2ℓ.7 / 2ℓ.9 / 2ℓ.12). **No enum extension is required in C6g.**

### Q3. Emit-site coverage — where does the payload prim reach the elemDesc emission, and is there a hidden `todo!()`?

**Answer: One authoritative factory site + two trampoline consumers, no hidden `todo!()`.**

- `element_descriptor_pair_for_prim(prim: &WitPrimType) -> String` at `src/emit/transpile.rs:6458-6489` is the single elemDesc factory. Its match at 6459 dispatches only on `WitPrimType::Scalar { byte_size, float, .. }` with sub-arms `(1,_) → _writeU8` (6461), `(2,_) → _writeU16` (6464), `(4,false) → _writeU32` (6467), `(4,true) → _writeF32` (6470), `(8,false) → _writeU64` (6473), `(8,true) => _writeF64` (6476), and a catch-all `_ => "{ copy: () => {}, serialize: () => {} }"` at 6479. Every non-Scalar payload — String, RecordPod, RecordAggregate, Variant, Flags, Enum, ListPod, ListOfString, ListOfHandleStringTuple, ListOfStringStringTuple, ResultListErr, Handle, Aggregate, Endpoint — falls through the outer `_ =>` no-op stub at 6487. **No `todo!()`, no `unimplemented!()`, no `panic!()` — the fall-through is a graceful, silent no-op.**
- `emit_cross_scope_trampoline_body`'s Endpoint arm (arg position, `src/emit/transpile.rs:8837-8863`) and return-position arm (`src/emit/transpile.rs:9262-9290`) both consume the payload prim via `element_descriptor_pair_for_prim(payload_prim.as_ref())` (lines 8850, 9274). The trampoline body has NO explicit match on the payload prim's inner variant — it just splats whatever string the factory returned into the emitted `_bridgeEndpoint(...)` call.
- `emit_cross_scope_trampoline_body_ctx`'s Endpoint arm (arg position, `src/emit/transpile.rs:9530-9548`) and return-position arm (`src/emit/transpile.rs:9639-9664`) mirror the same pattern; both call `element_descriptor_pair_for_prim(&payload_prim)` (lines 9535, 9649). On the ctx path, the payload prim comes from `try_endpoint_from_wit_type` (`src/emit/transpile.rs:9398-9424`) which delegates to `wit_prim_scalar_from_type` (`src/emit/transpile.rs:9431-9472`) — currently only produces `Scalar` variants and falls back to `Aggregate` for anything else. **C6g does NOT extend this ctx path** (wac-plug fixtures don't yet exercise future/stream aggregate payloads; the sig-typed path used by fixture 45/46 flows through `_body`, not `_body_ctx`).
- `emit_async_intrinsic_dispatch`'s `K::FutureNew { ty_idx } | K::StreamNew { ty_idx }` arm at `src/emit/transpile.rs:6584-6593` also feeds the payload prim into the factory via `emit_future_or_stream_new_dispatch(&sched, is_stream, &payload)` at 6588 → `element_descriptor_pair_for_prim(payload)` at 6501. Any `canon future.new` / `canon stream.new` with an aggregate payload flows through the same factory site.

### Gating conclusion

Q1 comprehensive + Q2 comprehensive + Q3 no-`todo!()` fall-through ⇒ **C6g is emitter-side only**, and the emitter-side extension is ONE function: `element_descriptor_pair_for_prim`. No walker change, no WitPrimType change, no trampoline body change. This makes C6g a strictly smaller arc than C6e (which added the walker, side table, and factory Scalar-float widening) or C6f (which added the multi-instance snapshot invocation, Endpoint arm bodies, and side-table unwrap). The runtime `_bridgeEndpoint` scratch is fixed at 8 bytes (`dstScheduler.realloc(0, 0, 8, 8)` at `src/marshal.rs:880`), which constrains C6g's aggregate payload coverage to `size ≤ 8`; larger aggregates AND pointer-carrying payloads (String, List) are deferred to sibling arcs — see §Follow-up.

## §1. Fences (numbered — referenced by later steps)

C6g carries C6f fences forward. Two NEW fences (Fence #14 aggregate-size ≤ 8 bytes; Fence #15 fixture 46 shape lock); one relaxation of Fence #9 (aggregate arms in factory now emit real memcpy, not no-op stub — but only for `size ≤ 8`).

**#1. `_makeScheduler` factory** at `src/marshal.rs` UNCHANGED. Fence carried. Tripwire: `git diff main..HEAD -- src/marshal.rs` empty.

**#2. `_lookupScheduler` at `src/marshal.rs` UNCHANGED.** Fence carried. Same tripwire.

**#3. Every C4/C5/C6a-C6f-landed Scheduler method signature and body UNCHANGED, including `_bridgeEndpoint` (`src/marshal.rs:846-925`).** C6g is emit-only. Tripwire: `git diff main..HEAD -- src/marshal.rs` MUST be empty.

**#4. Consumer + Implementer wrap-site TEXT for sync-only imports byte-identical.** Every `_wasmImports[...][...] = (...args) => { ... }` where the WIT function is NOT async and NOT `--async-imports`-matched emits pre-C6g bytes. Tripwire (post Step 4): `git diff tests/expected/ | rg -c '^-.*_wasmImports\['` returns zero for every sync fixture (03-35, 50-53, 60-63, 70-72, 80-81, 9X-*, A0-A2).

**#5. C6c's `beginHostImportSubtask` IIFE ownership discipline UNCHANGED.** No touch. Tripwire: `git diff main..HEAD -- src/marshal.rs` empty.

**#6. `element_descriptor_pair_for_prim` scalar-arm byte-identity for u8/u16/u32/u64/f32/f64.** RELAXATION of C6e Fence #6 remains in effect; C6g adds arms without touching the Scalar match. Tripwire: `rg 'copy: \(m, src, dst\) => _writeU32' tests/expected/45-composed-async/root.mjs` unchanged pre/post C6g.

**#7. Fixture 45's snapshot BYTE-IDENTICAL.** RELAXATION of C6d/C6e/C6f fences: C6f's Deliverable 5 blessed fixture 45 into the transpile-role shape with a `future<u32>` payload; that shape stays byte-identical under C6g (payload is Scalar, hits Scalar-arm which is untouched). Tripwire post-Step 4: `git diff tests/expected/45-composed-async/root.mjs` empty.

**#8. Fixture .wasm regeneration boundary.** Fixture 45's .wasm is NOT regenerated. Fixtures 40-44's .wasm are NOT regenerated. Fixture 46's .wasm is NEWLY BUILT once (via `wasm-tools parse tests/fixtures/wat/46-composed-async-record.wat -o tests/fixtures/wasm/46-composed-async-record.wasm`) and thereafter frozen — Fence #8 covers it from the moment it lands. Tripwire: `git status tests/fixtures/wasm/` shows only fixture 46's new blob post-Step 2.

**#9. `emit_cross_scope_trampoline_body` invariants — arms for scalar / string / list / handle / recordpod / listofstring / listofhandlestringtuple / listofstringstringtuple / variant / recordaggregate / flags / enum / resultlisterr / aggregate arm bodies UNCHANGED.** C6g touches ONLY `element_descriptor_pair_for_prim`; the trampoline body's match arms are not modified. Tripwire: `git diff tests/expected/60-*/ tests/expected/61-*/ tests/expected/62-*/ tests/expected/63-*/` empty after bless (transpile-role fixture set unchanged).

**#10. `.d.ts` fixture files unchanged for every fixture including new fixture 46.** Transpile emit does not produce `.d.ts`; fixture 46's snapshot dir contains ONLY `root.mjs`. Tripwire: `ls tests/expected/46-composed-async-record/` returns exactly `root.mjs`.

**#11. Fence #11 relaxation from C6e (no `todo!()` / `unimplemented!()` / `panic!()` / fail-loud runtime throw closure in production paths) CARRIES.** C6g's new factory arms emit real `_copyBytes` calls, not runtime throws. Tripwire: `rg -n "throw new Error.*payload" tests/expected/46-composed-async-record/root.mjs` returns ZERO post-bless.

**#12. Prior-art `_translateHandle` at `src/marshal.rs:288-330` UNCHANGED.** C6g does not touch the resource-side trampoline.

**#13. Snapshot invocation for fixture 46 uses `run_transpile_wasm` (the C6f helper at `tests/snapshots.rs:40-55`), NOT `run_wasm` / `run`.** Same routing discipline as fixture 45. Tripwire post-C6g: `rg -n "run_transpile_wasm" tests/snapshots.rs` returns exactly ONE definition + TWO call sites (fixture 45 + fixture 46).

**#14. NEW — Aggregate payload size ≤ 8 bytes.** `element_descriptor_pair_for_prim`'s aggregate arms fire ONLY for `RecordPod { size, .. } | RecordAggregate { size, .. } | Variant { size, .. } | Flags { size, .. } | Enum { size, .. }` where `size <= 8`. Larger POD aggregates OR pointer-carrying payloads (String, List, ListOf*, ResultListErr) continue to fall through the no-op stub. Rationale: the runtime `_bridgeEndpoint` scratch is `dstScheduler.realloc(0, 0, 8, 8)` at `src/marshal.rs:880` — a memcpy of >8 bytes would overrun. `size > 8` support is C6i scope (requires marshal.rs scratch enlargement, which violates Fence #3). Tripwire (Layer-1): `p3_c6g_element_descriptor_pair_for_prim_no_op_stub_for_size_9_record` asserts a synthetic `RecordPod { size: 12, align: 4, .. }` hits the no-op stub.

**#15. NEW — Fixture 46's WAT declares EXACTLY `future<record<u32,u32>>` (8-byte POD payload).** No stream variants; no >8-byte payload; no pointer-carrying payload. Rationale: keeps fixture 46 scoped to the ≤8-byte aggregate coverage C6g locks in; leaves room for a C6i-era fixture 47 to add the larger-aggregate case once marshal.rs grows scratch. Tripwire: `rg -c 'future .record' tests/fixtures/wat/46-composed-async-record.wat` returns 1; `rg -c 'stream' tests/fixtures/wat/46-composed-async-record.wat` returns 0.

## §2. Public / internal API surface after C6g

**Public library API — UNCHANGED.** `transpile_component_with_options(&bytes, EmitOptions::default())` (declared at `src/lib.rs:221`) and `EmitOptions` (re-exported) keep their pre-C6g signatures. Consumer/Implementer wrap-site emit signatures are untouched. CLI surface (`--async-abi`, `--async-fallback`) unchanged.

**Internal API — additive-only:**
- `element_descriptor_pair_for_prim(prim: &WitPrimType) -> String` at `src/emit/transpile.rs:6458` gains five aggregate match arms; the existing Scalar arm and fallback `_ =>` arm are BYTE-IDENTICAL. The function's signature and return type are unchanged. No new `pub(crate)` re-exports.
- `WitPrimType` enum (declared `pub(crate)` at `src/emit/transpile.rs:684`) UNCHANGED — no new variants, no new fields. C6g dispatches on existing variants only.

**No new runtime helpers.** The elemDesc closures use `_copyBytes` (defined at `src/marshal.rs:260`, prelude-emitted, already reachable from every fixture's snapshot) — no fresh `_writeRecord` / `_writeVariant` / etc. Reusing `_copyBytes` keeps the fence discipline (marshal.rs unchanged) and mirrors the existing scalar-arm pattern (which uses `_readU32`/`_writeU32` — also prelude-defined helpers).

## §3. Step 1 — Extend `element_descriptor_pair_for_prim` with aggregate arms

**File:** `src/emit/transpile.rs`
**Anchor:** `element_descriptor_pair_for_prim` at 6458-6489.

Insert five new arms between the existing Scalar arm (6460-6480) and the fallback `_ =>` arm (6487). Each arm is guarded by `size <= 8` (Fence #14). Aggregates whose byte extent exceeds the 8-byte runtime scratch stay on the no-op stub with a design-doc comment reference so a future C6i lift is discoverable.

Sketch (append after the Scalar match block, before the outer `_ =>`):

```rust
        // Phase C C6g — aggregate payload with resolvable byte layout ≤ 8.
        // Emits a symmetric memcpy pair (`copy` for memory-to-memory
        // rendezvous, `serialize` for JS-value-to-memory when a caller
        // invokes futureNewFromPromise). The runtime `_bridgeEndpoint`
        // scratch at src/marshal.rs:880 is a fixed 8-byte allocation, so
        // aggregates >8 bytes stay on the fallback no-op stub — Fence #14.
        // See docs/design-async-phase-c6g-aggregate-payloads.md §Follow-up.
        WitPrimType::RecordPod { size, .. } if *size <= 8 => format!(
            "{{ copy: (m, src, dst) => _copyBytes(m, src, m, dst, {size}), \
                serialize: (m, val, dst) => _copyBytes(m, val, m, dst, {size}) }}"
        ),
        WitPrimType::RecordAggregate { size, .. } if *size <= 8 => format!(
            "{{ copy: (m, src, dst) => _copyBytes(m, src, m, dst, {size}), \
                serialize: (m, val, dst) => _copyBytes(m, val, m, dst, {size}) }}"
        ),
        WitPrimType::Variant { size, .. } if *size <= 8 => format!(
            "{{ copy: (m, src, dst) => _copyBytes(m, src, m, dst, {size}), \
                serialize: (m, val, dst) => _copyBytes(m, val, m, dst, {size}) }}"
        ),
        WitPrimType::Flags { size, .. } if *size <= 8 => format!(
            "{{ copy: (m, src, dst) => _copyBytes(m, src, m, dst, {size}), \
                serialize: (m, val, dst) => _copyBytes(m, val, m, dst, {size}) }}"
        ),
        WitPrimType::Enum { size, .. } if *size <= 8 => format!(
            "{{ copy: (m, src, dst) => _copyBytes(m, src, m, dst, {size}), \
                serialize: (m, val, dst) => _copyBytes(m, val, m, dst, {size}) }}"
        ),
```

Also update the outer `_ =>` arm's doc comment (6481-6486) to reference C6g's aggregate coverage:

```
        // Every non-scalar payload whose size exceeds 8 bytes OR carries
        // pointers (String, ListPod, ListOf*, Handle, ResultListErr,
        // Aggregate, Endpoint) — degrades to the no-op stub. Fence #14
        // caps the aggregate arms above at size ≤ 8 (runtime scratch
        // limit at src/marshal.rs:880). Larger aggregates: C6i.
        // Pointer-carrying payloads: C6j (elemDesc contract redesign
        // required — copy() cannot allocate through the caller's realloc).
```

**Rationale (aggregate serialize discipline):** The `copy` closure is called by the runtime bridge pump with three args `(m, src, dst)` where both `src` and `dst` are offsets into the same memory buffer (the runtime's scratch region) — symmetric memcpy. The `serialize` closure is called from `futureNewFromPromise` / `streamNewFromAsyncIterable` at `src/marshal.rs:1752` / `1799` with `(m, val, dst)` where `val` is a JS value. For scalar payloads `val` is a JS number and the closure writes it directly. For aggregate payloads `val` is expected to be a pre-allocated pointer into the SAME memory `m` — the closure treats it symmetrically to `copy`. This is defensible: the bridge NEVER calls `serialize` (it only calls `copy`), so the aggregate `serialize` is exercised only when a JS caller invokes `futureNewFromPromise` with a pre-allocated pointer payload. Alternative (fail-loud serialize for aggregates) rejected because it silently breaks a legitimate use case (a JS caller pre-allocating an 8-byte scratch and handing the pointer to futureNewFromPromise), whereas the symmetric memcpy is correct for that use case AND harmless for the bridge case.

**Alternative rejected: threading `wit_parser::Type` through `element_descriptor_pair_for_prim` to emit per-field lift/lower for `serialize`.** Would let `serialize(m, {a: 1, b: 2}, dst)` write `_writeU32(m, dst, 1); _writeU32(m, dst+4, 2)`. Rejected because (a) `WitPrimType::RecordPod { size, align, flat_slots }` erases field-name info by design — recovering it would require plumbing `wit_parser::Type` through the entire payload-resolver pipeline (walker → side table → factory), duplicating the DefinedMap in a different type system; (b) the bridge NEVER calls `serialize`, so the fully-correct JS-value marshaling isn't actually needed to make C6g's fixture work; (c) the symmetric-memcpy shape is a strictly SMALLER blast radius (~20 LoC in one function).

**LoC estimate:** +40 / -6 in `src/emit/transpile.rs` (5 new arms of ~7 lines each + 6 lines of doc-comment refresh).

**cargo check:** green — additive arms on an existing match; the ordering `WitPrimType::Scalar { .. } => .., WitPrimType::RecordPod { size, .. } if *size <= 8 => .., .., _ => ..` is well-formed.

**cargo test rubric:** every existing test stays green. The 5-arm addition is unreachable from any existing fixture — fixture 40 (future-scalar) is Consumer-role (doesn't reach this factory site at all — the Consumer wrap-site uses `js.rs::element_descriptor_pair` which C6e collapsed into a thin adapter over this shared helper, but with Scalar-only payloads); fixture 45 has a Scalar u32 payload; every non-async fixture is `async_surface_seen == false`. Fixture 46's Layer-1 test (Step 4) is the first live coverage.

**Commit subject:** `feat(async-c6g): Step 1 — element_descriptor_pair_for_prim aggregate arms (≤8-byte payloads)`

## §4. Step 2 — Author fixture 46 (WAT + .wasm blob)

**Files:**
- NEW `tests/fixtures/wat/46-composed-async-record.wat` (~110 lines, mirrors 45's two-scope skeleton with a `record<u32,u32>` future payload).
- NEW `tests/fixtures/wasm/46-composed-async-record.wasm` (~3 KB blob from `wasm-tools parse`).

WAT skeleton (mirror fixture 45 modulo the payload declaration):

```
;; Fixture 46 — composed-async future<record<u32,u32>> hand-off between
;; two nested components. Producer canon-lifts `produce: async func() ->
;; future<record { a: u32, b: u32 }>`; consumer canon-lowers it and
;; re-exports as `do-work`. Locks the C6g aggregate-payload elemDesc
;; emission via _copyBytes(m, src, m, dst, 8) — the 8-byte record just
;; fits the runtime scratch at src/marshal.rs:880 (Fence #14).
;;
;; Rebuild:
;;   wasm-tools parse \
;;     tests/fixtures/wat/46-composed-async-record.wat \
;;     -o tests/fixtures/wasm/46-composed-async-record.wasm
(component
  (component $producer
    (core module $prod_mod
      (func $produce (export "produce") (result i32) i32.const 0)
      (func $cb (export "cb") (param i32 i32 i32) (result i32) i32.const 0)
      (func $realloc (export "cabi_realloc") (param i32 i32 i32 i32) (result i32) i32.const 0)
      (memory (export "memory") 1)
    )
    (core instance $prod_ci (instantiate $prod_mod))
    (alias core export $prod_ci "produce"       (core func $produce))
    (alias core export $prod_ci "cb"            (core func $prod_cb))
    (alias core export $prod_ci "cabi_realloc"  (core func $prod_realloc))
    (alias core export $prod_ci "memory"        (core memory $prod_mem))
    ;; C6g payload: 8-byte POD record. Field order matters for the
    ;; DefinedMap population; producer declares the record type BEFORE
    ;; the future type so valtype_to_prim resolves to WitPrimType::RecordPod
    ;; { size: 8, align: 4, flat_slots: 2 } at the future's CT::Defined
    ;; arm.
    (type $rec_pair (record (field "a" u32) (field "b" u32)))
    (type $fut_rec (future $rec_pair))
    (type $produce_ty (func async (result $fut_rec)))
    (func $produce_l (type $produce_ty)
      (canon lift (core func $produce)
        (memory $prod_mem)
        (realloc (core func $prod_realloc))
        async
        (callback (core func $prod_cb))))
    (export "produce" (func $produce_l))
  )
  (instance $prod_inst (instantiate $producer))
  (component $consumer
    (type $rec_pair (record (field "a" u32) (field "b" u32)))
    (type $fut_rec (future $rec_pair))
    (type $produce_ty (func async (result $fut_rec)))
    (import "prod" (instance $imp
      (export "produce" (func (type $produce_ty)))
    ))
    (alias export $imp "produce" (func $import_produce))
    (core module $cons_mod
      (func (import "cons_wire" "produce") (param i32) (result i32))
      (func $do_work (export "do-work") (result i32) i32.const 0)
      (func $cb (export "cb") (param i32 i32 i32) (result i32) i32.const 0)
      (func $realloc (export "cabi_realloc") (param i32 i32 i32 i32) (result i32) i32.const 0)
      (memory (export "memory") 1)
    )
    (core module $cons_libc (memory (export "memory") 1))
    (core instance $cons_libc_i (instantiate $cons_libc))
    (core func $lowered_produce
      (canon lower (func $import_produce) async (memory $cons_libc_i "memory")))
    (core instance $cons_ci
      (instantiate $cons_mod
        (with "cons_wire" (instance
          (export "produce" (func $lowered_produce))))))
    (alias core export $cons_ci "do-work"       (core func $do_work))
    (alias core export $cons_ci "cb"            (core func $cons_cb))
    (alias core export $cons_ci "cabi_realloc"  (core func $cons_realloc))
    (alias core export $cons_ci "memory"        (core memory $cons_mem))
    (func $do_work_l (type $produce_ty)
      (canon lift (core func $do_work)
        (memory $cons_mem)
        (realloc (core func $cons_realloc))
        async
        (callback (core func $cons_cb))))
    (export "do-work" (func $do_work_l))
  )
  (instance $cons_inst
    (instantiate $consumer
      (with "prod" (instance $prod_inst))))
  (alias export $cons_inst "do-work" (func $root_do_work))
  (export "do-work" (func $root_do_work))
)
```

**Type-declaration ordering discipline.** The producer's `(type $rec_pair (record ...))` at line ~42 must precede the `(type $fut_rec (future $rec_pair))` at line ~43. Reason: `extract_boundary_sigs_all_scopes`'s `CT::Defined(dt)` arm at `src/emit/transpile.rs:2913-2953` processes ComponentType entries in emission order — the `defined_stack.last()` DefinedMap the future's arm sees only contains ty-indices that landed EARLIER in the same section. Reversing the order would leave `defined.get(&record_ty_idx)` empty at the future's arm; `valtype_to_prim` would return `WitPrimType::Aggregate` (its fallback at line 2151); the C6f side-table would store `Aggregate`; the C6g factory would fall through the no-op stub. Fence #15 assumes the correct ordering.

Build the .wasm blob:
```
wasm-tools parse tests/fixtures/wat/46-composed-async-record.wat \
  -o tests/fixtures/wasm/46-composed-async-record.wasm
```

**LoC estimate:** +110 lines WAT, +~3 KB .wasm blob (binary).

**cargo check:** N/A (fixture files, no Rust).

**cargo test rubric:** no test runs against fixture 46 yet — Step 3 wires it in.

**Commit subject:** `test(async-c6g): Step 2 — add fixture 46-composed-async-record WAT + .wasm blob`

## §5. Step 3 — Wire fixture 46 into `tests/snapshots.rs` + bless snapshot

**File:** `tests/snapshots.rs`
**Anchor:** `composed_async` at 132 (adds a sibling `composed_async_record` test one line below).

Change:
```rust
#[test] fn composed_async()             { run_transpile_wasm("45-composed-async", "45-composed-async", Some("root")); }
#[test] fn composed_async_record()      { run_transpile_wasm("46-composed-async-record", "46-composed-async-record", Some("root")); }
```

Bless the fixture 46 snapshot:
```
BLESS=1 cargo test --test snapshots composed_async_record
cargo test --test snapshots     # confirm zero drift on every other fixture including fixture 45
```

**Expected snapshot shape** (fresh file `tests/expected/46-composed-async-record/root.mjs`, ~800-1000 lines mirroring fixture 45's transpile-role shape):
- Two `_instances[N]` entries (producer + consumer core-instances).
- Two `_schedulers.set(_instances[G], _makeScheduler(_instances[G], { memory: _scopeMem["cN"], realloc: _scopeRealloc["cN"] }))` entries.
- ONE `_bridgeEndpoint(_schedulers, _instances[<dst_g>], _retH, _schedulers, _instances[<src_g>], "future.readable", { copy: (m, src, dst) => _copyBytes(m, src, m, dst, 8), serialize: (m, val, dst) => _copyBytes(m, val, m, dst, 8) })` call site at the root's `do-work` re-export trampoline (mirror of fixture 45's line 1808 but with `_copyBytes(..., 8)` instead of `_writeU32`).
- `.d.ts` is NOT emitted (`run_transpile_wasm` doesn't emit TypeScript — Fence #10).

**Fixture 45 sanity check post-bless:** `git diff tests/expected/45-composed-async/root.mjs` empty (Fence #7).

**Expected drift matrix:**

| Fixture bucket | File count | Expected byte drift | Assertion |
|---|---|---|---|
| Sync 03-35 | ~30 | 0 bytes | Fence #4 — `git diff` per-fixture zero |
| Sync 50-53, 60-63, 70-72, 80-81, 9X-*, A0-A2 | ~40 | 0 bytes | Fence #4/#9 |
| Async 40-44 (Consumer) | 5 × w.mjs | 0 bytes | Fence #4/#6 |
| Async 45 (Transpile, u32 payload) | 1 × root.mjs | 0 bytes | Fence #7 |
| Async 46 (Transpile, record payload — NEW) | 1 × root.mjs | FULL FRESH FILE (~800-1000 lines) | Fence #15 |
| `.d.ts` files (all) | ~70 | 0 bytes | Fence #10 |

Post-bless verification:
```
cargo test --test snapshots                       # zero drift without BLESS=1
git diff tests/expected/40-*/                      # empty
git diff tests/expected/45-*/root.mjs              # empty (Fence #7)
git diff tests/expected/46-*/root.mjs              # non-empty; fresh file
ls tests/expected/46-composed-async-record/        # exactly one file: root.mjs (Fence #10)
```

**LoC estimate:** +1 line in `tests/snapshots.rs`; +~30 KB in `tests/expected/46-composed-async-record/root.mjs` (fresh blessed file).

**cargo check:** green.

**cargo test rubric:** `cargo test --test snapshots composed_async_record` passes post-bless; `cargo test --test snapshots composed_async` still passes (Fence #7); every other snapshot still passes.

**Commit subject:** `test(async-c6g): Step 3 — bless fixture 46 (transpile-role record<u32,u32> future payload)`

## §6. Step 4 — Layer-1 tests `p3_c6g_*`

**File:** `src/emit/mod.rs`
**Anchor:** end of `p3_c6e_*` / `p3_c6f_*` block (after `p3_c6e_composed_async_fixture_45_snapshot_emits_bridge_site` at 2590-2670); before mod-closing `}`.

Add four tests. Each has non-vacuous positive assertions on real emitted symbols; each refutes a specific regression.

```rust
    /// Phase C C6g Test 1 — factory unit: RecordPod (8 bytes) dispatches
    /// to a symmetric _copyBytes memcpy pair, not the no-op stub.
    /// Refutes a Step 1 regression that forgets to add the RecordPod arm
    /// or mis-orders the guard (e.g. `if *size <= 8` typo'd to `>= 8`).
    #[test]
    fn p3_c6g_element_descriptor_pair_for_prim_record_pod_8_dispatches_copy_bytes() {
        let pair = crate::emit::transpile::element_descriptor_pair_for_prim(
            &crate::emit::transpile::WitPrimType::RecordPod {
                size: 8, align: 4, flat_slots: 2,
            },
        );
        assert!(
            pair.contains("_copyBytes(m, src, m, dst, 8)"),
            "RecordPod {{size:8}} must emit _copyBytes(m, src, m, dst, 8) — got: {pair}"
        );
        assert!(
            pair.contains("_copyBytes(m, val, m, dst, 8)"),
            "RecordPod {{size:8}} serialize must emit _copyBytes(m, val, m, dst, 8) — got: {pair}"
        );
        assert!(
            !pair.contains("copy: () => {}"),
            "RecordPod {{size:8}} must not degrade to the no-op stub — got: {pair}"
        );
    }

    /// Phase C C6g Test 2 — factory unit: RecordPod (12 bytes — exceeds
    /// the 8-byte runtime scratch) STAYS on the no-op stub. Refutes a
    /// regression that drops the `if *size <= 8` guard and silently
    /// emits a memcpy that overruns the runtime scratch at
    /// src/marshal.rs:880. Locks Fence #14.
    #[test]
    fn p3_c6g_element_descriptor_pair_for_prim_no_op_stub_for_size_12_record() {
        let pair = crate::emit::transpile::element_descriptor_pair_for_prim(
            &crate::emit::transpile::WitPrimType::RecordPod {
                size: 12, align: 4, flat_slots: 3,
            },
        );
        assert!(
            pair.contains("copy: () => {}") && pair.contains("serialize: () => {}"),
            "RecordPod {{size:12}} must fall through to the no-op stub (>8-byte scratch limit) — got: {pair}"
        );
        assert!(
            !pair.contains("_copyBytes"),
            "RecordPod {{size:12}} must NOT emit _copyBytes (would overrun runtime scratch) — got: {pair}"
        );
    }

    /// Phase C C6g Test 3 — factory unit: Variant / Flags / Enum with
    /// size ≤ 8 all dispatch to _copyBytes. Refutes a Step 1 regression
    /// that adds RecordPod but forgets sibling aggregate variants.
    #[test]
    fn p3_c6g_element_descriptor_pair_for_prim_variant_flags_enum_dispatch_copy_bytes() {
        use crate::emit::transpile::{element_descriptor_pair_for_prim, WitPrimType};
        for prim in &[
            WitPrimType::Variant { size: 8, align: 4, disc_size: 1, num_cases: 2 },
            WitPrimType::Flags { size: 1, align: 1 },
            WitPrimType::Enum { size: 4, align: 4, num_cases: 3 },
            WitPrimType::RecordAggregate { size: 6, align: 2 },
        ] {
            let pair = element_descriptor_pair_for_prim(prim);
            assert!(
                pair.contains("_copyBytes"),
                "{prim:?} (size ≤ 8) must emit _copyBytes — got: {pair}"
            );
            assert!(
                !pair.contains("copy: () => {}"),
                "{prim:?} (size ≤ 8) must not degrade to the no-op stub — got: {pair}"
            );
        }
    }

    /// Phase C C6g Test 4 — end-to-end: fixture 46's blessed snapshot
    /// surfaces a live _bridgeEndpoint call site whose elemDesc arg
    /// carries the real 8-byte _copyBytes closure pair. Refutes:
    ///  * Step 3 bless landing without exercising Step 1's factory arm
    ///    (walker unwrap missed, side table stored the Endpoint wrapper).
    ///  * A regression that emits _writeU32 (scalar arm) on an 8-byte
    ///    record — WOULD cross the type system but miss field b.
    ///  * A regression that falls through the no-op stub (elemDesc is
    ///    an empty pair).
    /// Retains the C6f discipline of positive assertions on the full
    /// closure format string (not just substring matches on prelude
    /// comments — see C6f verify agent's L1454 false-positive lesson).
    #[test]
    fn p3_c6g_composed_async_fixture_46_snapshot_emits_record_bridge_site() {
        let snap = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/expected/46-composed-async-record/root.mjs"),
        )
        .expect("fixture 46 snapshot missing (bless via BLESS=1 cargo test --test snapshots composed_async_record)");
        // (1) Bridge call site exists as a CALL, not just a prelude body.
        assert!(
            snap.contains("_bridgeEndpoint(_schedulers, _instances["),
            "fixture 46 must emit a live _bridgeEndpoint call site — got snap of {} bytes",
            snap.len()
        );
        // (2) The elemDesc arg carries the real 8-byte copy closure.
        assert!(
            snap.contains("copy: (m, src, dst) => _copyBytes(m, src, m, dst, 8)"),
            "fixture 46 must emit real _copyBytes(m, src, m, dst, 8) copy closure — got snap of {} bytes",
            snap.len()
        );
        assert!(
            snap.contains("serialize: (m, val, dst) => _copyBytes(m, val, m, dst, 8)"),
            "fixture 46 must emit real _copyBytes(m, val, m, dst, 8) serialize closure — got snap of {} bytes",
            snap.len()
        );
        // (3) Refute no-op stub survival on this fixture (elemDesc empty).
        assert!(
            !snap.contains("copy: () => {}, serialize: () => {}"),
            "fixture 46 must NOT retain the no-op stub in the bridge call — got snap of {} bytes",
            snap.len()
        );
        // (4) Refute scalar-arm mis-dispatch on the record payload.
        assert!(
            !snap.contains("copy: (m, src, dst) => _writeU32(m, dst, _readU32(m, src))"),
            "fixture 46 must NOT emit the u32 scalar closure on a record payload — got snap of {} bytes",
            snap.len()
        );
        // (5) Two _schedulers.set entries mirror fixture 45's two-scope shape.
        let count = snap.matches("_schedulers.set(_instances[").count();
        assert!(
            count >= 2,
            "fixture 46 must emit at least 2 _schedulers.set entries (producer + consumer) — got {count}"
        );
    }
```

**Layer-1 assertion strategy (matches the C6f verify agent's false-positive lesson).** Each positive assertion pattern is a FULL closure fragment (`_copyBytes(m, src, m, dst, 8)`), NOT a substring like `_copyBytes` alone. Rationale: the runtime prelude at `src/marshal.rs:260` defines `_copyBytes` (comment reference and function body — both would match a bare substring); the full closure fragment matches ONLY the emitted call site. Test 4's assertion (5) uses `snap.matches(...).count() >= 2` per the C6f fixup pattern (see `tests/expected/45-composed-async/root.mjs:1793-1794`; the two `_schedulers.set(...)` lines only appear in code emission — no prelude comment substring collision). Test 4's negative assertion (4) refutes the specific regression where a Step 1 typo (`Scalar { byte_size: 4, .. }` accidentally still matching an 8-byte record via a broken guard) leaks u32 semantics onto the record payload.

**LoC estimate:** +100 in `src/emit/mod.rs`.

**cargo check:** green.

**cargo test rubric:** all four `p3_c6g_*` tests pass post-Step 3 bless; every prior `p3_c6d_*` / `p3_c6e_*` / `p3_c6f_*` test stays green (Fence #7 keeps fixture 45's snapshot byte-identical, so `p3_c6e_composed_async_fixture_45_snapshot_emits_bridge_site` at 2590 stays green).

**Commit subject:** `test(async-c6g): Step 4 — p3_c6g_* Layer-1 tests locking aggregate elemDesc dispatch`

## §Test plan

Full test invocation post-C6g:
```
cargo check
cargo test                                        # every test green
cargo test --test snapshots                       # zero drift on every fixture except fixture 46 (fresh)
cargo test --test emit p3_c6g_                    # 4 new tests pass
cargo test --test emit p3_c6f_                    # every C6f test still passes
cargo test --test emit p3_c6e_                    # every C6e test still passes
git diff tests/expected/45-composed-async/        # empty (Fence #7)
git diff tests/expected/40-*/                     # empty
git diff main..HEAD -- src/marshal.rs             # empty (Fence #3)
git diff main..HEAD -- src/lib.rs                 # empty (public API unchanged)
```

Fixture-choice rationale (task item): **Option (b) — new fixture 46** is picked over (a) extending fixture 45's WAT. Reasoning: (a) would force a re-bless of fixture 45's transpile-role snapshot, breaking the C6f Fence #7 byte-stability guarantee that the C6f arc EXPLICITLY landed to protect (the C6f design's Deliverable 5 blessed a specific shape and its Layer-1 test at `src/emit/mod.rs:2590-2670` locks that shape); (b) isolates the C6g aggregate emit to a fresh fixture with an independent Layer-1 test whose assertions can name specific new emission (`_copyBytes(m, src, m, dst, 8)`) without disturbing the u32 scalar assertions that fixture 45's test already locks. Fixture 45 stays the "scalar payload lives here" reference; fixture 46 becomes the "aggregate payload lives here" reference; a future fixture 47+ would be the natural home for stream aggregate payloads (C6i once marshal.rs scratch grows) and error-context bridges (C6h).

## §Anti-fence verification checklist (for the Verify agent)

1. **Fixture 45 byte-identical** — `git diff tests/expected/45-composed-async/root.mjs` empty. Refutation: any drift indicates the Step 1 factory arm accidentally fires on Scalar payloads (would surface a `_copyBytes` emission where a `_writeU32` was blessed).
2. **Fixture 46 aggregate closure emitted correctly** — `rg -c '_copyBytes\(m, src, m, dst, 8\)' tests/expected/46-composed-async-record/root.mjs` ≥ 1. Refutation: the record payload landed at the no-op stub (Step 1 didn't fire — walker unwrap missing, or Step 1's guard mis-typed).
3. **No aggregate emission on sync fixtures** — `rg -l '_copyBytes\(m, src, m, dst,' tests/expected/03-*/ tests/expected/05-*/ ...` returns ZERO for every sync fixture. Refutation: `ctx.async_surface_seen` gate leaked; a sync path started calling `element_descriptor_pair_for_prim` for a compound record it lifts elsewhere.
4. **Fence #14 aggregate size cap** — `p3_c6g_element_descriptor_pair_for_prim_no_op_stub_for_size_12_record` at Step 4 asserts the ≥9-byte record hits the no-op. Refutation: Step 1's guard is inverted or missing.
5. **`marshal.rs` untouched** — `git diff main..HEAD -- src/marshal.rs` empty (Fence #3). Refutation: any change to marshal.rs — even a whitespace tweak — is out of scope.
6. **Public library API unchanged** — `git diff main..HEAD -- src/lib.rs` empty (or a strictly additive re-export). Refutation: signature drift on `transpile_component_with_options` / `generate` / `EmitOptions`.
7. **CLI surface unchanged** — `git diff main..HEAD -- src/cli.rs src/main.rs` empty for the flag surface. Refutation: any drift on `--async-abi` / `--async-fallback`.
8. **`.d.ts` for fixture 46 not emitted** — `ls tests/expected/46-composed-async-record/ | wc -l` returns 1 (root.mjs only). Refutation: a `.d.ts` snuck in because Step 3 used `run` / `run_wasm` instead of `run_transpile_wasm`.
9. **Fixture 46 WAT declares exactly one future and no streams** — `rg -c 'future .record' tests/fixtures/wat/46-composed-async-record.wat` == 1; `rg -c 'stream' tests/fixtures/wat/46-composed-async-record.wat` == 0. Refutation: fixture drift adds a stream variant that would separately need its own elemDesc arm coverage.
10. **`element_descriptor_pair_for_prim` still emits _writeU32 for Scalar u32** — `rg 'copy: \(m, src, dst\) => _writeU32' tests/expected/45-composed-async/root.mjs` still returns the line at 1808. Refutation: Step 1's aggregate arms accidentally cover Scalar { byte_size:4, .. } (would be a match-arm ordering bug).
11. **Bridge call site's `_schedulers` closure captures are the map, NOT `_scheduler` alias** — `rg -n '_bridgeEndpoint\(_scheduler,' tests/expected/46-composed-async-record/root.mjs` returns ZERO hits (matches the C6f Anti-fence Item 4 discipline).

## §Follow-up (post-C6g — separate tickets)

- **C6h: `error-context` cross-scope bridge.** Extend `WitPrimType` with `ErrorContext { .. }` variant (or reuse `Aggregate` with a discriminant flag), grow `_bridgeErrorContext` runtime helper next to `_bridgeEndpoint` at `src/marshal.rs`, wire through the same trampoline arm. Scope: ~100 LoC + fixture 47. Unchanged from C6f's non-goals list.

- **C6i: Aggregate payloads > 8 bytes.** Requires ENLARGING the runtime scratch at `src/marshal.rs:880` from `dstScheduler.realloc(0, 0, 8, 8)` to an elemDesc-driven size (`elemDesc.size` / `elemDesc.align` fields). Elemdesc contract widens to `{ copy, serialize, size, align }`. `_bridgeEndpoint` reads `elemDesc.size` / `elemDesc.align` and allocates the scratch dynamically. `element_descriptor_pair_for_prim`'s aggregate arms drop the `size <= 8` guard. Scope: ~40 LoC in marshal.rs + factory guard-removal + a fixture 47 or 48 with `record<u32, u32, u32>` (12 bytes) payload. Fence #3 relaxation required — C6i is when marshal.rs first re-opens post-C6g.

- **C6j: Pointer-carrying payloads (String / List / ListOf*).** Requires re-architecting the elemDesc contract. Currently `copy(m, src, dst)` operates on ONE memory `m`; for pointer-carrying payloads the bytes at `src` need to be memcpy'd to `dst` AND the pointer field rewritten to a fresh `srcRealloc` / `dstRealloc` allocation in the destination memory. This means `copy` needs `(srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc)` signature. Non-trivial elemDesc contract change; scope ~150 LoC + fixture 48/49 with `future<string>` / `future<list<u32>>` payloads. Blocked on C6i (whose elemDesc size/align field addition is a natural prelude to widening the closure signature).

- **C6k: `emit_cross_scope_trampoline_body_ctx` mirror for aggregate payloads on the wac-plug path.** The ctx-typed trampoline body currently uses `wit_prim_scalar_from_type` at `src/emit/transpile.rs:9431-9472` which returns `Aggregate` for compound WIT types. Extending it to also produce `RecordPod` / `Variant` / `Flags` / `Enum` from `wit_parser::Type` (mirroring `defined_to_prim`'s DefinedMap-driven walker in Rust `wit_parser::Type` space) would unblock wac-plug composed shapes carrying future/stream aggregate payloads. Not needed for fixture 46 (which flows through `_body`, not `_body_ctx`); a future wac-plug'd async fixture would trigger the need.

- **C8: wasmtime round-trip harness — cross-runtime execution of fixture 45 AND fixture 46.** Blocked on C6i's marshal.rs scratch enlargement for cross-memory correctness (`_bridgeEndpoint`'s copy closure currently only handles same-memory copies per the C6f Finding D punt). C8 is the first end-to-end verification that fixture 46's blessed .mjs actually round-trips an 8-byte record through the two-scope bridge under real wasmtime execution.

- **Layer-1 coverage of the aggregate arm on the return-position vs arg-position trampoline paths.** C6g's fixture 46 exercises the return-position Endpoint arm (mirror of fixture 45's `_target()` → `_bridgeEndpoint(_schedulers, ..., _retH, ...)` shape at line 1808). The arg-position Endpoint arm at `src/emit/transpile.rs:8837-8863` — where a caller passes a future/stream handle into a callee across scopes — is not exercised by fixture 46's shape. A future fixture 47 (or extension of fixture 46's WAT with a second async func taking a future arg) would fill the coverage gap.
