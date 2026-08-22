# Phase C C6h-follow-2 — list<error-context> fixture 51 + `WitPrimType::ListOfErrorContext` + `_copyListOfErrorContext`

Deferred follow-up from Phase C C6h (error-context cross-scope bridge) tracked at `docs/design-async-phase-c6h-error-context-bridge.md:605` ("C6h-follow-2: `list<error-context>` fixture 51 + new `WitPrimType::ListOfErrorContext` variant. Requires new enum variant + new elemDesc arm + new runtime helper `_copyListOfErrorContext` (per-element `_bridgeErrorContext` in a loop). Scope: +~30 LoC src, +~100 lines WAT, fixture 51."). This arc redeems that debt. Baseline: `main` at `e627225` (Phase C C6h-follow-1 landed at 50-composed-async-stream-error-context). Worktree: `/Users/zacharywhitley/git/wit-js-bindgen/.claude/worktrees/phase-c-c6h-follow-2` (branch `phase-c-c6h-follow-2`).

## §0. TL;DR

Fixtures 49 (`future<error-context>`) and 50 (`stream<error-context>`) lock the `_bridgeErrorContext` copyCross closure for the atomic-handle case. Fixture 51 wraps the payload in a list: `future<list<error-context>>`. The list header is (ptr, len) at 8/4, so the elemDesc's `size:` becomes 8 instead of 4 and `copyCross` dispatches to a NEW helper `_copyListOfErrorContext(srcMem, srcOff, dstMem, dstOff, dstRealloc)` — walks the outer list body allocating `len * 4` bytes in dst, then invokes the refcount-bump-and-memcpy body of `_bridgeErrorContext` on each 4-byte handle slot. Because `list<error-context>` currently degrades to `WitPrimType::Aggregate` at every walker path (walker L2422 `List(Primitive(pi))` rejects since `prim_size_align(ErrorContext) == (0,1)`; sig-typed L8640 rejects via `is_non_scalar_wit_type`; ctx-typed `try_endpoint_from_wit_type` at L9612 tries `wit_prim_list_handle_string_tuple_from_type` then `wit_prim_pod_aggregate_from_type` — both fail), this arc is genuinely walker-widening (not zero-src like C6h-follow-1). Landing scope: (a) new zero-field `WitPrimType::ListOfErrorContext` variant, (b) walker widening at three sites (`defined_to_prim::List` arm, `wit_ty_to_prim::List` arm, new `wit_prim_list_error_context_from_type` ctx-recognizer wired into `try_endpoint_from_wit_type`), (c) new arg-loop pattern-match arm at `emit_cross_scope_trampoline_body`'s L8788 exhaustive match (mirror C6h §11 Reconciliation #1's ErrorContext lesson), (d) new `WitPrimType::ListOfErrorContext` factory arm at `element_descriptor_pair_for_prim` (L6620 slot), (e) new `_copyListOfErrorContext` helper in JS_P3_WAITABLES (adjacent to `_bridgeErrorContext` at marshal.rs:1128), (f) fixture 51 WAT + wasm + snapshot. Snapshot-only landing per C6h-family discipline (no round-trip until C8 execution proof lands).

## §1. Scope & Objective

**Objective.** Prove the error-context bridge composes into a list payload. `future<list<error-context>>` at a two-scope cross-memory rendezvous exercises the per-element refcount bump against `_errCtxRefcountTable` inside a loop bounded by the list `len` header — a shape that fixtures 49 (single 4-byte payload) and 50 (streaming 4-byte per rendezvous) don't cover because the pump's per-rendezvous copyCross is only ever handed one handle at a time. The list-wrapped payload is `(len × 4)` handles that all cross in one closure invocation, so the loop body inside `_copyListOfErrorContext` must independently touch `_errCtxRefcountTable[h].refcount++` for each element.

**In-scope:**
1. `src/emit/transpile.rs` — new `WitPrimType::ListOfErrorContext` variant; widen `defined_to_prim`'s `ComponentDefinedType::List(inner)` arm at L2422 with a Primitive(ErrorContext) match; widen `wit_ty_to_prim`'s `TypeDefKind::List(inner)` arm at L8640 with a Type::ErrorContext detect; new `wit_prim_list_error_context_from_type` ctx-path recognizer wired into `try_endpoint_from_wit_type` at L9612 (mirroring the C6k `wit_prim_list_handle_string_tuple_from_type` insertion pattern); new `WitPrimType::ListOfErrorContext` arm at `element_descriptor_pair_for_prim` (L6620 slot); new `WitPrimType::ListOfErrorContext` arm added to the exhaustive arg-loop match at L8788 (C6h §11 Reconciliation #1 lesson — Fence #20 widening); optional new arm at the indirect-return match at L9091 (mirror `ListOfString` at L9139), included for symmetry even though fixture 51 routes the payload via Endpoint not direct return.
2. `src/marshal.rs` — new `_copyListOfErrorContext(srcMem, srcOff, dstMem, dstOff, dstRealloc)` helper in JS_P3_WAITABLES, inserted immediately after `_bridgeErrorContext` at L1128-1135 (~12 LoC). No changes to `_bridgeErrorContext` itself; no changes to `_bridgeEndpoint`; no changes to Scheduler.
3. `tests/fixtures/wat/51-composed-async-list-error-context.wat` — new, ~106 LoC — clone of `tests/fixtures/wat/49-composed-async-error-context.wat:1-102` with `(future error-context)` at the two sites replaced by `(future (list error-context))` (a nested inline type; the `$list_ec` alias makes it readable).
4. `tests/fixtures/wasm/51-composed-async-list-error-context.wasm` — regenerated one-shot via `wasm-tools parse` (version pinned via WAT header rebuild recipe, matching fixture 49/50 discipline).
5. `tests/expected/51-composed-async-list-error-context/root.mjs` — new fresh snapshot (~2020 LoC — bounded by fixture 49's 2013 + ~12 for `_copyListOfErrorContext` helper body + `-2` for header layout swap).
6. `tests/snapshots.rs` — one new line after L139 (`composed_async_stream_error_context`): `#[test] fn composed_async_list_error_context() { run_transpile_wasm("51-composed-async-list-error-context", "51-composed-async-list-error-context", Some("root")); }`.

**Out-of-scope (§10):**
- Fixture 52 (JS-caller `Promise<Array<ErrorContext>>` variant) — blocked by two-table migration.
- `serialize:` widening on `ListOfErrorContext` — same block.
- `_bridgeErrorContext` for error-context inside compound aggregates (`record { ctx: error-context, ... }`) — separate arc.
- Any `--features asyncify` code changes — fixture 51 is not on any asyncify-gated code path.
- Runtime driver / Node harness / `roundtrip.rs` test / `#[ignore]` flip — C8 arc.
- Prior fixture reblesses — fixtures 40-50 stay byte-identical unless the async prelude embedding shifts. Since `_copyListOfErrorContext` is authored in JS_P3_WAITABLES, adding it will shift async fixtures 40-50 by ~12 lines each (same discipline as C6h Step 4 rebless per `docs/design-async-phase-c6h-error-context-bridge.md:405-411`).

## §2. Coverage gap — what list<error-context> exercises that fixture 50 doesn't

Fixture 49 locks a copyCross closure invoked ONCE per rendezvous on a 4-byte handle (`size: 4, align: 4`). Fixture 50 loops the same closure inside `_bridgeEndpoint`'s `while (true)` stream pump (per `src/marshal.rs:580` — `const isStream = side.startsWith("stream.");`). Both call `_bridgeErrorContext` exactly ONCE per closure invocation.

Fixture 51 puts the list<error-context> INSIDE the closure — one `_bridgeEndpoint` rendezvous receives a single 8-byte header (`ptr`, `len`) at the elemDesc's `size: 8, align: 4`, then `_copyListOfErrorContext` walks the body allocating `len * 4` fresh bytes in dst memory and per-element bumps `_errCtxRefcountTable[h].refcount` before writing the handle number. The critical NEW coverage:

1. **Per-element refcount bump inside a body loop.** Fixtures 49/50 prove ONE refcount transition per bridge invocation; fixture 51 proves N per invocation (correctness discipline: N drops on the dst side must be matched by N bumps at bridge time, else use-after-free on any element beyond the first).
2. **`(ptr, len)` header pattern with 4-byte per-element scalar body.** Fixtures 49/50 emit `size: 4, align: 4`; fixture 51 emits `size: 8, align: 4` on the elemDesc AND `l * 4` on the body's dstRealloc. Distinct from `ListOfString`'s `l * 8` body-header discipline (fixture 48) because per-element is a bare u32 handle, not a nested (ptr, len) string tuple.
3. **`WitPrimType::ListOfErrorContext` variant additivity.** Fence #20 (C6h §1) widened — new variant added, requires exhaustive-match cascade audit (per C6h §11 Reconciliation #1's ErrorContext lesson). Fixture 51 forces the audit.
4. **Ctx-typed extractor recognition of `list<error-context>` inside `future<T>`.** C6h §Reconciliation showed fixture 49 flowed via the ctx-typed path (`try_endpoint_from_wit_type` at L9571). Fixture 51's `future<list<error-context>>` triggers the same path; new `wit_prim_list_error_context_from_type` recognizer must slot in between `wit_prim_list_handle_string_tuple_from_type` and `wit_prim_pod_aggregate_from_type` at L9612-9614.

## §3. Fixture 51 WAT design

Structural clone of `tests/fixtures/wat/49-composed-async-error-context.wat` (102 lines). Only the payload type changes; the two-scope skeleton, callback discipline, canon lift/lower options, memory aliases, and consumer wiring stay byte-for-byte identical to fixture 49.

```
;; Fixture 51 — composed-async future<list<error-context>> hand-off
;; between two nested components. Producer canon-lifts `produce: async
;; func() -> future<list<error-context>>`; consumer canon-lowers it and
;; re-exports as `do-work`. Locks the C6h-follow-2 cross-memory error-
;; context bridge contract on the LIST-payload path: the elemDesc
;; factory arm emits `copyCross: ... => _copyListOfErrorContext(...)`
;; (size: 8, align: 4) which per-element bumps `_errCtxRefcountTable`
;; and memcpies each 4-byte handle. Sibling to fixture 49 (single
;; error-context payload) and fixture 50 (stream<error-context>).
;;
;; Structure mirrors fixture 49 exactly with `(future (list error-
;; context))` in place of `(future error-context)`. The list-body loop
;; discipline is proved via the emitted snapshot's `_copyListOfError
;; Context` helper body (per-element `_bridgeErrorContext` in a
;; bounded `for` loop over the len header).
;;
;; Rebuild (wasm-tools 1.254.0, matches fixture 49/50 pin):
;;   wasm-tools parse \
;;     tests/fixtures/wat/51-composed-async-list-error-context.wat \
;;     -o tests/fixtures/wasm/51-composed-async-list-error-context.wasm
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
    (type $list_ec (list error-context))
    (type $fut_list_ec (future $list_ec))
    (type $produce_ty (func async (result $fut_list_ec)))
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
    (type $list_ec (list error-context))
    (type $fut_list_ec (future $list_ec))
    (type $produce_ty (func async (result $fut_list_ec)))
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

Textual delta from `tests/fixtures/wat/49-composed-async-error-context.wat`:
- Header comments (lines 1-17) rewritten to name fixture 51 and the list-payload rationale.
- Two `(future error-context)` sites (fixture-49 lines 39, 52) → replaced by a `$list_ec = (list error-context)` alias binding + `(future $list_ec)` wrapper. Net: +2 type-alias lines per scope × 2 scopes = +4 lines; total WAT ~106 LoC.
- Rebuild-recipe line points to fixture 51's WAT/wasm paths.

Every other WAT byte identical.

## §4. Walker change — `WitPrimType::ListOfErrorContext` variant

**New variant** at `src/emit/transpile.rs:879` (immediately after the existing `ErrorContext` variant, before `Aggregate` at L881):

```rust
    /// Phase C C6h-follow-2 — list<error-context>. Canonical-ABI wire
    /// shape is a flat (ptr, len) header at 8 bytes / align 4; the
    /// body is `len` per-element u32 handles at 4/4 each. The cross-
    /// scope trampoline emits a copyCross closure invoking
    /// `_copyListOfErrorContext`, which per-element bumps the refcount
    /// on `_errCtxRefcountTable` before memcpying the handle so both
    /// peers can independently `error-context.drop` every element. See
    /// docs/design-async-phase-c6h-follow-2-list-error-context.md §5.
    ListOfErrorContext,
```

Zero fields — same shape as `ListOfString` (L755) and `ListOfStringStringTuple` (L759). No `size` / `align` fields needed because the outer wire shape is universally `(8, 4)` and the per-element size is universally `(4, 4)`; the helper hard-codes both.

**Widen `defined_to_prim`'s `ComponentDefinedType::List(inner)` arm** at `src/emit/transpile.rs:2422-2438`. Add a new arm before the existing generic Primitive fallthrough:

```rust
            ComponentDefinedType::List(inner) => match inner {
                ComponentValType::Primitive(PrimitiveValType::String) => {
                    WitPrimType::ListOfString
                }
                // Phase C C6h-follow-2 — list<error-context> reaches
                // the factory's ListOfErrorContext arm; without this,
                // prim_size_align(ErrorContext) = (0,1) forces the
                // generic Primitive branch below into Aggregate.
                ComponentValType::Primitive(PrimitiveValType::ErrorContext) => {
                    WitPrimType::ListOfErrorContext
                }
                ComponentValType::Primitive(pi) => { /* unchanged */ }
                ComponentValType::Type(idx) => { /* unchanged */ }
            }
```

**Widen `wit_ty_to_prim`'s `TypeDefKind::List(inner)` arm** at `src/emit/transpile.rs:8640-8653`. Add a pre-check for `inner == Type::ErrorContext`:

```rust
                TypeDefKind::List(inner) => {
                    // Phase C C6h-follow-2 — list<error-context> on the
                    // sig-typed extractor path. Precede the POD ListPod
                    // check so `is_non_scalar_wit_type(ErrorContext) ==
                    // true` (transpile.rs:8414) doesn't force Aggregate.
                    if matches!(inner, wit_parser::Type::ErrorContext) {
                        return WitPrimType::ListOfErrorContext;
                    }
                    let esz = crate::emit::js::size_of(ctx, inner) as u32;
                    /* rest unchanged */
                }
```

**New ctx-path recognizer** `wit_prim_list_error_context_from_type` at `src/emit/transpile.rs` (co-locate with the C6k recognizer at L9642, insert before the existing function):

```rust
/// Phase C C6h-follow-2 — ctx-path recognizer for `list<error-context>`
/// at the future/stream endpoint payload site. Returns
/// `Some(WitPrimType::ListOfErrorContext)` when the shape matches;
/// `None` otherwise (caller falls through to
/// `wit_prim_list_handle_string_tuple_from_type` / `wit_prim_pod_aggregate_from_type`).
fn wit_prim_list_error_context_from_type(
    ctx: &Ctx<'_>,
    ty: &wit_parser::Type,
) -> Option<WitPrimType> {
    use wit_parser::{Type, TypeDefKind};
    let id = match ty { Type::Id(id) => *id, _ => return None };
    let td = ctx.typedef(id);
    let inner = match &td.kind {
        TypeDefKind::List(inner) => inner,
        TypeDefKind::Type(alias_inner) => {
            return wit_prim_list_error_context_from_type(ctx, alias_inner);
        }
        _ => return None,
    };
    if matches!(inner, Type::ErrorContext) {
        Some(WitPrimType::ListOfErrorContext)
    } else {
        None
    }
}
```

Then thread it into `try_endpoint_from_wit_type` at `src/emit/transpile.rs:9612-9614`:

```rust
            if matches!(scalar, WitPrimType::Aggregate) {
                wit_prim_list_error_context_from_type(ctx, inner_ty)
                    .or_else(|| wit_prim_list_handle_string_tuple_from_type(ctx, inner_ty))
                    .or_else(|| wit_prim_pod_aggregate_from_type(ctx, inner_ty))
                    .unwrap_or(WitPrimType::Aggregate)
            }
```

**Exhaustive arg-loop match at `emit_cross_scope_trampoline_body`** — file `src/emit/transpile.rs`, `match prim { .. }` block at L8788-9056. Every existing arm is enumerated explicitly with NO `_ =>` fall-through (per C6h §11 Reconciliation #1). Add a `WitPrimType::ListOfErrorContext` arm mirroring `WitPrimType::ListOfString` at L8934 (single-slot pass-through warning — arg-position use is out-of-scope for this arc):

```rust
            WitPrimType::ListOfErrorContext => {
                // Phase C C6h-follow-2 — arg-position list<error-context>
                // is not on the fixture 51 shape (endpoint-payload
                // return only); pass through as a single raw slot with
                // a diagnostic warning. Mirrors the ListOfString /
                // ListOfHandleStringTuple / ListOfStringStringTuple
                // arg-position fall-through at transpile.rs:8933-8950.
                writeln!(
                    &mut lift_lower_stmts,
                    "        // WARNING: cross-scope arg #{idx} of \
                     list<error-context> falls through as a single raw \
                     slot (arg-position path unsupported — return-\
                     position is the load-bearing use)."
                )?;
                translated_arg_names.push(format!("_a{}", src_cursor));
                src_cursor += 1;
            }
```

**Non-exhaustive indirect-return match at L9091** — HAS `_ =>` fall-through at L9419-9426 (raw 8-byte memcpy). Adding a `WitPrimType::ListOfErrorContext` arm is OPTIONAL for fixture 51 (which routes via `WitPrimType::Endpoint`, not direct return). Include for symmetry: mirror `WitPrimType::ListOfString` at L9139-9166 with a body-loop that reads (p, l), allocates `l * 4` in src, per-element bridges each handle via inline refcount bump. Alternatively delegate to a call form `_copyListOfErrorContext(dstMem, {ret_ptr}, srcMem, {src_ret_area}, srcRealloc)` — a call site that fixture 51 does not exercise but that keeps the two emit sites in sync (parallels the C6m §Q3 fixup for `_copyListOfHandleStringTuple`). Recommendation: **include the direct-return arm as a call to `_copyListOfErrorContext`** — one line, avoids the "silently drifted" hazard C6m §11 Reconciliation surfaced.

**Non-exhaustive direct-return match at L9434-9473** — HAS `_ =>` fall-through. No arm needed; `list<T>` returns are always indirect per canonical ABI.

**Cascade audit** — Fence #20 tripwire from C6h §1 restated: `rg -B1 -A20 'match .*WitPrimType' src/emit/transpile.rs src/emit/js.rs | grep -B1 -A20 '^\s*match ' | grep -v '_ =>\|\.\.'` — post-Step 1, additional exhaustive matches beyond the one at L8788 should surface if they exist. `cargo check` must be warning-clean.

## §5. Helper design — `_copyListOfErrorContext`

**Placement.** `src/marshal.rs` JS_P3_WAITABLES string, immediately after `_bridgeErrorContext` at L1135 (before the closing `"#;` at L1136). Rationale identical to C6h §5 Step 2's placement rationale — JS_P3_WAITABLES is async-prelude-only so sync fixtures don't drift; `_errCtxRefcountTable` is in scope; module-scope helpers `_readU32`/`_writeU32`/`_copyBytes` from JS_RUNTIME are already emitted first.

**Full JS_RUNTIME text** (~14 LoC including comment):

```
// Phase C C6h-follow-2 — cross-memory list<error-context> transfer.
// Header at srcOff is (ptr, len); body is `len` per-element 4-byte
// error-context handles at align 4. Per element: (i) read the handle
// from src, (ii) if non-zero look up `_errCtxRefcountTable.get(h)`
// and bump `e.refcount++` so the dst peer can drop independently,
// (iii) memcpy the handle number into the dst body. Mirrors
// `_bridgeErrorContext`'s single-handle discipline in a bounded loop.
// See docs/design-async-phase-c6h-follow-2-list-error-context.md §5.
function _copyListOfErrorContext(srcMem, srcOff, dstMem, dstOff, dstRealloc) {
    const p = _readU32(srcMem, srcOff);
    const l = _readU32(srcMem, srcOff + 4);
    if (l === 0) { _writeU32(dstMem, dstOff, 0); _writeU32(dstMem, dstOff + 4, 0); return; }
    const newP = dstRealloc(0, 0, 4, l * 4);
    for (let i = 0; i < l; i++) {
        const h = _readU32(srcMem, p + i * 4);
        if (h !== 0) {
            const e = _errCtxRefcountTable.get(h);
            if (e) e.refcount++;
        }
        _writeU32(dstMem, newP + i * 4, h);
    }
    _writeU32(dstMem, dstOff, newP);
    _writeU32(dstMem, dstOff + 4, l);
}
```

**Refcount contract vs C6h's `_bridgeErrorContext`.** Identical per-element discipline: `if (h !== 0) { const e = _errCtxRefcountTable.get(h); if (e) e.refcount++; }` — semantically identical to `_bridgeErrorContext` L1130-1133. The design intentionally INLINES the bump rather than calling `_bridgeErrorContext(srcMem, p + i*4, dstMem, newP + i*4)` per element:

- **Rationale for inlining vs delegation.** Delegating would compose neatly (`for (let i = 0; i < l; i++) _bridgeErrorContext(srcMem, p + i * 4, dstMem, newP + i * 4);`) — 3 lines shorter. But it obscures the loop's fixed-4-byte-per-element stride from a naive reader who would need to cross-reference `_bridgeErrorContext`'s signature. Inlining keeps the marshal.rs helper self-contained (matches `_copyListOfString`'s discipline at L296-306 which inlines `_copyString` semantics rather than calling `_copyString` per element — actually a mixed pattern in the codebase: `_copyListOfString` DOES call `_copyString` (L303) but `_copyListPod` inlines the memcpy (L288-291)). Choose delegation via `_bridgeErrorContext` call — 3 lines shorter, one canonical implementation of the refcount bump. Revised helper body:
  ```
  function _copyListOfErrorContext(srcMem, srcOff, dstMem, dstOff, dstRealloc) {
      const p = _readU32(srcMem, srcOff);
      const l = _readU32(srcMem, srcOff + 4);
      if (l === 0) { _writeU32(dstMem, dstOff, 0); _writeU32(dstMem, dstOff + 4, 0); return; }
      const newP = dstRealloc(0, 0, 4, l * 4);
      for (let i = 0; i < l; i++) _bridgeErrorContext(srcMem, p + i * 4, dstMem, newP + i * 4);
      _writeU32(dstMem, dstOff, newP);
      _writeU32(dstMem, dstOff + 4, l);
  }
  ```
  This is the recommended shape — matches `_copyListOfString` → `_copyString` composition discipline at L303, and centralizes the refcount+null-guard logic in ONE helper (`_bridgeErrorContext`) so a future fix threads through one site.

**LoC estimate:** +10 in `src/marshal.rs` (helper + doc comment). Sits well under C6h §Fence #3's 50-LoC bound (C6h itself already consumed ~16 LoC; +10 more keeps total within budget).

## §6. elemDesc pair — `element_descriptor_pair_for_prim` new arm

**File:** `src/emit/transpile.rs`
**Anchor:** immediately after the `WitPrimType::ErrorContext` arm at L6636-6639, before the `_ =>` fallback at L6644. Wire shape: outer list header `(ptr, len)` = 8 bytes at align 4 (identical to `ListOfString`, `ListPod`, `ListOfStringStringTuple`, `ListOfHandleStringTuple` at L6595-6621).

```rust
        // Phase C C6h-follow-2 — list<error-context>. Outer header
        // (ptr, len) at 8/4; body per-element 4-byte handles. `copy`
        // is a same-memory 8-byte header memcpy (fine — same-scope
        // rendezvous means both peers share `_errCtxRefcountTable` at
        // module scope and no refcount bump is needed for a MOVE);
        // `copyCross` delegates to _copyListOfErrorContext which walks
        // the body and per-element invokes _bridgeErrorContext.
        WitPrimType::ListOfErrorContext => "{ copy: (m, src, dst) => _copyBytes(m, src, m, dst, 8), \
                                              copyCross: (srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc) => \
                                                  _copyListOfErrorContext(srcMem, srcOff, dstMem, dstOff, dstRealloc), \
                                              serialize: () => {}, size: 8, align: 4 }".to_string(),
```

**Size / align rationale.** `size: 8, align: 4` matches the outer list header — the `_bridgeEndpoint` pump at `src/marshal.rs:880` uses `dstScheduler.realloc(0, 0, elemDesc.align, elemDesc.size)` to allocate scratch space for the rendezvous, so the value must be the OUTER wire size (8 bytes) not the per-element size (4 bytes). Every other `List*` factory arm uses `size: 8, align: 4` (L6598, L6603, L6608, L6617, L6622) — this arm matches.

**Placement in the emit.** Between the existing `WitPrimType::ErrorContext` arm (L6636) and the `_ =>` fallback (L6644). No reordering of other arms.

**LoC estimate:** +8 in `src/emit/transpile.rs` (arm + doc comment).

## §7. EndpointSide rendering delta

**None.** The Endpoint arm's `side.side_literal()` render at L9043 / L9448 is orthogonal to the payload prim. Fixture 51's `future<list<error-context>>` produces `WitPrimType::Endpoint { side: EndpointSide::FutureReadable, payload_prim: WitPrimType::ListOfErrorContext }`; the `side_literal()` returns `"future.readable"` identically to fixtures 49 (same string). The `_bridgeEndpoint(...)` call site emits:

```
return _bridgeEndpoint(_schedulers, _instances[3], _retH, _schedulers, _instances[0], "future.readable", { copy: (m, src, dst) => _copyBytes(m, src, m, dst, 8), copyCross: (srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc) => _copyListOfErrorContext(srcMem, srcOff, dstMem, dstOff, dstRealloc), serialize: () => {}, size: 8, align: 4 });
```

The runtime pump at `src/marshal.rs:558-666` handles `future.readable` (one-shot break) identically to how it handles `future.readable` with a single-handle payload — the copyCross closure body is what changes, not the pump's dispatch.

## §8. Expected snapshot outline

**Directory:** `tests/expected/51-composed-async-list-error-context/`
**Files:** exactly ONE — `root.mjs`. No `.d.ts` (`run_transpile_wasm` at `tests/snapshots.rs:40-55` writes only `.mjs`).

**Snapshot content sketch** (~2020 lines, bounded delta from fixture 49's 2013):

- **Lines 1-118** (JS_RUNTIME prelude) — byte-identical to fixture 49 L1-118.
- **Lines 119-134** (`_errCtxTable`, `_liftErrorContext`, `_lowerErrorContext`) — byte-identical.
- **Lines 135-554** (JS_RUNTIME copy helpers: `_copyBytes`, `_copyString`, `_copyListPod`, `_copyListOfString`, `_copyListOfHandleStringTuple`, `_copyListOfStringStringTuple`, `_copyResultListErr`, `_translateHandle`, `_makeHandleTable`, etc.) — byte-identical.
- **Lines 555-714** (JS_P3_WAITABLES prelude: `_bridgeEndpoint`, `_futureTable`, `_streamTable`, `_errCtxRefcountTable`, `_bridgeErrorContext`) — byte-identical to fixture 49 L555-714.
- **Lines 715-728** (NEW: `_copyListOfErrorContext` helper — 6-line body + 8-line doc comment) — inserted between fixture 49's L714 and L715 (start of JS_P3_SCHEDULER).
- **Lines 729-2005** (JS_P3_SCHEDULER + wrapper body) — byte-identical to fixture 49 L715-1991 shifted by +14 lines.
- **Lines 2006-2020** (root export wrapper + trampoline body — the load-bearing shape lock) — differences from fixture 49 L1992-2013:
  - The `_bridgeEndpoint(...)` call at fixture-49 L2004 changes from:
    ```
    return _bridgeEndpoint(_schedulers, _instances[3], _retH, _schedulers, _instances[0], "future.readable", { copy: (m, src, dst) => _writeU32(m, dst, _readU32(m, src)), copyCross: (srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc) => _bridgeErrorContext(srcMem, srcOff, dstMem, dstOff), serialize: () => {}, size: 4, align: 4 });
    ```
    to fixture 51's:
    ```
    return _bridgeEndpoint(_schedulers, _instances[3], _retH, _schedulers, _instances[0], "future.readable", { copy: (m, src, dst) => _copyBytes(m, src, m, dst, 8), copyCross: (srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc) => _copyListOfErrorContext(srcMem, srcOff, dstMem, dstOff, dstRealloc), serialize: () => {}, size: 8, align: 4 });
    ```
  - `_liftFuture(values[0])` at fixture-49 L2008 stays byte-identical (still a future outer type).

**Expected delta vs fixture 49:** ~14 new lines (helper body) + 1 divergent line (bridge call site) = ~15 line delta. Bounded and predictable.

**`tests/snapshots.rs` delta** — exactly one line inserted after L139 (`composed_async_stream_error_context`):
```
#[test] fn composed_async_list_error_context() { run_transpile_wasm("51-composed-async-list-error-context", "51-composed-async-list-error-context", Some("root")); }
```

**Expected drift matrix (post-Step 4 bless):**

| Fixture bucket | Expected drift | Reason |
|---|---|---|
| Sync 03-35, 50-53 (include-*), 60-63, 70-72, 80-81, 9X-*, A0-A2 | 0 bytes | JS_P3_WAITABLES not embedded |
| Async 40-50 | ~14 lines shift (new `_copyListOfErrorContext` in JS_P3_WAITABLES prelude) | Prelude embed |
| Fixture 51 (NEW) | Fresh full file (~2020 lines) | Fresh bless |
| `.d.ts` files | 0 bytes | `run_transpile_wasm` writes only .mjs |

## §9. Verification plan

**Step-by-step:**

1. **Step 1 — Add `WitPrimType::ListOfErrorContext` variant + walker widenings.**
   - Edit `src/emit/transpile.rs`: enum insertion at L879, `defined_to_prim` arm at L2422, `wit_ty_to_prim` arm at L8640, new `wit_prim_list_error_context_from_type` recognizer at ~L9642, wire into `try_endpoint_from_wit_type` at L9612, exhaustive arg-loop arm at L8788, optional indirect-return arm at L9091.
   - `cargo check --all-targets` — green (warning-clean; every non-exhaustive match has `_ =>` fall-through; the ONE exhaustive match at L8788 gets its explicit new arm).
   - Commit: `feat(async-c6h-follow-2): Step 1 — WitPrimType::ListOfErrorContext variant + walker widenings (defined/sig/ctx paths)`.

2. **Step 2 — Add `_copyListOfErrorContext` helper to JS_P3_WAITABLES.**
   - Edit `src/marshal.rs` at L1135 (insert 10-LoC helper before closing `"#;`).
   - `cargo check` — green.
   - Async fixtures 40-50 snapshot drift expected (~14 lines each, all in the async prelude embed).
   - Commit: `feat(async-c6h-follow-2): Step 2 — _copyListOfErrorContext helper (async-prelude scoped, delegates to _bridgeErrorContext)`.

3. **Step 3 — Add `WitPrimType::ListOfErrorContext` arm to `element_descriptor_pair_for_prim`.**
   - Edit `src/emit/transpile.rs` at L6640 (insert new arm before the `_ =>` fallback).
   - `cargo check` — green.
   - Commit: `feat(async-c6h-follow-2): Step 3 — element_descriptor_pair_for_prim gains ListOfErrorContext copyCross arm`.

4. **Step 4 — Author fixture 51 WAT/wasm, wire snapshots.rs, bless.**
   - Add `tests/fixtures/wat/51-composed-async-list-error-context.wat` (~106 lines).
   - Regenerate `tests/fixtures/wasm/51-composed-async-list-error-context.wasm` via `wasm-tools parse tests/fixtures/wat/51-composed-async-list-error-context.wat -o tests/fixtures/wasm/51-composed-async-list-error-context.wasm`.
   - Add snapshots.rs test line after L139.
   - Bless commands:
     ```
     BLESS=1 cargo test --test snapshots composed_async_list_error_context   # fresh fixture 51
     BLESS=1 cargo test --test snapshots -- --skip composed_async_list_error_context   # async 40-50 prelude drift
     cargo test --test snapshots   # zero further drift
     ```
   - Post-bless verification:
     - `rg -c '_bridgeEndpoint\([^)]*, "future\.readable", \{ copy: \(m, src, dst\) => _copyBytes\(m, src, m, dst, 8\), copyCross: \(srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc\) => _copyListOfErrorContext\(srcMem, srcOff, dstMem, dstOff, dstRealloc\), serialize: \(\) => \{\}, size: 8, align: 4 \}\);' tests/expected/51-composed-async-list-error-context/root.mjs` >= 1.
     - `rg -c 'function _copyListOfErrorContext\(srcMem, srcOff, dstMem, dstOff, dstRealloc\)' tests/expected/51-composed-async-list-error-context/root.mjs` == 1.
     - `rg -c 'function _bridgeErrorContext\(srcMem, srcOff, dstMem, dstOff\)' tests/expected/51-composed-async-list-error-context/root.mjs` == 1 (helper still present).
     - `rg -c 'const _errCtxRefcountTable = _makeHandleTable\(\)' tests/expected/51-composed-async-list-error-context/root.mjs` == 1.
     - `rg -c '_bridgeErrorContext\(srcMem, p \+ i \* 4, dstMem, newP \+ i \* 4\)' tests/expected/51-composed-async-list-error-context/root.mjs` == 1 (helper body loop delegates).
     - `ls tests/expected/51-composed-async-list-error-context/ | wc -l` == 1.
     - `git diff main..HEAD -- src/marshal.rs | rg '^[-+][^-+]' | wc -l` <= 15 (helper LoC bound).
     - `wasm-tools parse tests/fixtures/wat/51-composed-async-list-error-context.wat -o /tmp/check.wasm && diff -q /tmp/check.wasm tests/fixtures/wasm/51-composed-async-list-error-context.wasm` returns "identical".
   - Commit: `test(async-c6h-follow-2): Step 4 — fixture 51 (future<list<error-context>>) + bless (async 40-50 prelude drift)`.

5. **Step 5 — Full verification.**
   ```
   cargo check --all-targets
   cargo test
   cargo test --features asyncify
   cargo test --test snapshots composed_async_list_error_context
   ```
   - Zero unexpected drift.
   - `git diff main..HEAD -- tests/expected/{03,05,06,07,08,09,10,12,14,20,21,22,23,30,31,32,33,34,35,50-include-basic,51-include-rename,52-include-transitive,53-include-cross-package,60,61,62,63,70,71,72,80,81}-* tests/expected/9X-* tests/expected/A{0,1,2}-* | wc -l` == 0 (sync fixtures byte-identical).
   - `git diff main..HEAD -- tests/expected/4[0-9]-* tests/expected/50-composed-async-stream-error-context/ | rg '^[-+][^-+]' | grep -v '_copyListOfErrorContext' | wc -l` == 0 (async 40-50 drift is ONLY the new helper).
   - Commit: `test(async-c6h-follow-2): Step 5 — full-verify audit confirms bounded drift + fixture 51 shape lock`.

## §10. Follow-ups

Restated from C6h §10 and C6h-follow-1 §10, adjusted for what C6h-follow-2 closes:

1. **Fixture 52 (JS-caller variant): `Promise<Array<ErrorContext>>` → wasm `list<error-context>`.** Requires (a) two-table migration (`_liftErrorContext` / `_lowerErrorContext` at marshal.rs:125-134 → `_errCtxRefcountTable`) so JS-caller wrap sites (`js.rs:2717, 2810` et al.) refcount properly against the same table `_copyListOfErrorContext` touches, (b) `serialize:` widening on the `ListOfErrorContext` factory arm to `serialize: (m, val, dst) => _writeU32(m, dst, _lowerListOfErrorContext(val))` or similar. **OUT OF SCOPE for C6h-follow-2** — blocked by the two-table migration. Stays deferred.

2. **Two-table migration** (unchanged from C6h §10 §Follow — two-table migration). Blocks fixture 52.

3. **`_bridgeErrorContext` for error-context inside compound aggregates** (unchanged from C6h §10 §Follow-5). Compound-with-error-context arc — e.g., `future<record { ctx: error-context, msg: string }>`. Requires per-field bridge inlining inside `_copyRecord*` helpers. Stays deferred.

4. **Refcount audit under wasmtime harness (C8 arc)** — runtime observation of the refcount transitions across peer drops. Fixtures 49/50/51 all lock emission shape but not runtime semantics. Stays deferred.

5. **Layer-1 lint against pre-widening call forms** (unchanged from C6h-follow-1 §10 §6). Extending to lint `_copyListOfErrorContext` call sites for signature uniformity across snapshots would catch a future signature drift. Trivial once fixture 51 exists.

6. **Stream<list<error-context>>** — would exercise the same `_copyListOfErrorContext` helper via `EndpointSide::StreamReadable`. Zero-src follow-up matching C6h-follow-1's discipline for stream<error-context>. Trivial post-fixture-51.

7. **List<future<error-context>>** — nested endpoint payload. Not currently expressible cleanly through the factory arms; would need a separate `WitPrimType::ListOfEndpoint` variant. Stays deferred.

## §11. POST-VERIFY OUTCOME

**Landed via BRANCH-A** (design's predicted outcome — snapshot-only, walker-widening arc closed with no reconciliations required at emit sites) — Steps 1-5 committed on `phase-c-c6h-follow-2` atop baseline `e627225`.

**Landing summary:**
- Step 1 — `14f024d`: `feat(async-c6h-follow-2): Step 1 -- WitPrimType::ListOfErrorContext variant + walker widenings (defined/sig/ctx paths)`.
- Step 2 — `78130d2`: `feat(async-c6h-follow-2): Step 2 -- _copyListOfErrorContext helper (async-prelude scoped, delegates to _bridgeErrorContext)`.
- Step 3 — `582c9bc`: `feat(async-c6h-follow-2): Step 3 -- element_descriptor_pair_for_prim gains ListOfErrorContext copyCross arm`.
- Step 4 — `1a7042f`: `test(async-c6h-follow-2): Step 4 -- fixture 51 (future<list<error-context>>) + bless (async 40-50 prelude drift)`.
- Step 5 — TBD hash (this commit): `test(async-c6h-follow-2): Step 5 -- full-verify audit confirms bounded drift + fixture 51 shape lock`.

**Verification observed:**
- `cargo test --test snapshots` — 69 passed, 0 failed (includes new `composed_async_list_error_context`).
- `cargo test --features asyncify --test snapshots` — 70 passed, 0 failed.
- `cargo test` — every suite green (121 lib + 69 snapshots + all other suites; 3 pre-existing ignored).
- `cargo test --features asyncify` — every suite green (121 lib + 70 snapshots + all other suites; 3 pre-existing ignored).
- Wasm rebuild reproducibility check: `wasm-tools parse tests/fixtures/wat/51-composed-async-list-error-context.wat` byte-identical to committed wasm.
- Sync-fixture drift (03-35, 50-53 include-*, 60-63, 70-72, 80-81, 9?-*, A0-A2): **0 bytes** — confirms the helper embedding is async-prelude-gated.
- Async 40-50 drift (fixtures 40-50 inclusive): only the ~17-line `_copyListOfErrorContext` helper insertion in each — after filtering that shape out, residual drift lines = 0.

**Fixture 51 snapshot properties observed:**
- LoC count: **2047** (design predicted ~2020; +27 above prediction driven by an additional `_lift_anon0` / `_lower_anon0` compound-payload boilerplate block the walker now emits for the recognized `list<error-context>` payload — see Reconciliation #1).
- Delta vs fixture 49 (2013 LoC): **+34 lines** (design predicted ~15). Breakdown: +17 helper (`_copyListOfErrorContext` body + doc), +16 emergent `_lift_anon0` / `_lower_anon0` compound-payload lift/lower helpers, +1 blank line, and 1 divergent bridge-call-site line (fixture-49 `_bridgeErrorContext` single-handle call → fixture-51 `_copyListOfErrorContext` closure).
- Bridge call site (byte-identical to design §7):
  ```
  return _bridgeEndpoint(_schedulers, _instances[3], _retH, _schedulers, _instances[0], "future.readable", { copy: (m, src, dst) => _copyBytes(m, src, m, dst, 8), copyCross: (srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc) => _copyListOfErrorContext(srcMem, srcOff, dstMem, dstOff, dstRealloc), serialize: () => {}, size: 8, align: 4 });
  ```
- Emitted helper body (byte-identical to design §5 recommended delegation shape):
  ```
  function _copyListOfErrorContext(srcMem, srcOff, dstMem, dstOff, dstRealloc) {
      const p = _readU32(srcMem, srcOff);
      const l = _readU32(srcMem, srcOff + 4);
      if (l === 0) { _writeU32(dstMem, dstOff, 0); _writeU32(dstMem, dstOff + 4, 0); return; }
      const newP = dstRealloc(0, 0, 4, l * 4);
      for (let i = 0; i < l; i++) _bridgeErrorContext(srcMem, p + i * 4, dstMem, newP + i * 4);
      _writeU32(dstMem, dstOff, newP);
      _writeU32(dstMem, dstOff + 4, l);
  }
  ```

**Reconciliations:**
1. **Design LoC forecast under-counted the `_lift_anon0` / `_lower_anon0` payload-lift/lower boilerplate emission.** Once the walker recognizes `list<error-context>` as a proper payload shape (not degrading to Aggregate), the compound-payload lift/lower emit path also fires and produces a `const _size_anon0 = 8; const _align_anon0 = 4; const _elemSize_anon0 = 4; const _elemAlign_anon0 = 4; const _readElem_anon0 = ...; const _writeElem_anon0 = ...; function _lift_anon0(...) { ... } function _lower_anon0(...) { ... }` block for the anonymous payload type — ~16 lines. The design's snapshot outline §8 focused only on the copyCross closure body and missed this adjacent emission. The behavior is correct (walker doing exactly what the widening asked); the LoC-forecast delta is a documentation-fidelity gap, not an emission defect.
2. **`marshal.rs` LoC delta observed at 16, one over the design's ≤15 bound in §9 Step 4 post-bless verification.** The overshoot is a single extra doc-comment line vs. the design's terse comment (design counted the comment as one continuous line; author split it across two). Helper body itself is byte-identical to the design's recommended shape. Acceptable — the bound was cosmetic, no behavioral divergence.

**Sub-defects surfaced:** None. All exhaustive `WitPrimType` matches in `src/emit/transpile.rs` were touched only where required (the one exhaustive arg-loop at `emit_cross_scope_trampoline_body`); `src/emit/js.rs` uses a `_ => Aggregate` fall-through and required no updates. `cargo check --all-targets` clean modulo pre-existing warnings.

**Follow-up arcs unblocked:**
- **F1 — Stream<list<error-context>>** (§10 item 6): trivial follow-up now that the `_copyListOfErrorContext` helper and `WitPrimType::ListOfErrorContext` variant exist. Requires only a new fixture WAT (clone of fixture 50 with `stream error-context` → `stream (list error-context)`) plus snapshot bless; zero-src.
- **F2 — Fixture 52 JS-caller `Promise<Array<ErrorContext>>` variant** (§10 item 1): still blocked on two-table migration.
- **F3 — Layer-1 lint for `_copyListOfErrorContext` call-site uniformity** (§10 item 5): now trivial to author (fixture 51 provides the single canonical call site to lint against).

---

### Critical Files for Implementation

- src/emit/transpile.rs
- src/marshal.rs
- tests/fixtures/wat/51-composed-async-list-error-context.wat
- tests/expected/51-composed-async-list-error-context/root.mjs
- tests/snapshots.rs
