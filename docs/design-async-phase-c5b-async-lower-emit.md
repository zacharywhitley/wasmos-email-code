# Phase C — C5b async-lower emit (distilled)

Scope-focused excerpt from `docs/design-async-phase-c.md` for the C5b
PR. Cross-links back to the parent doc where amendments live.

## Goal

Migrate **top-level `future<T>` / `stream<T>` / `error-context` returns
in async import wrappers** off the legacy `JS_RUNTIME` primitives
(`_lowerFuture` / `_lowerStream` / `_lowerErrorContext`) onto three new
scheduler-side bridge methods on `class Scheduler`
(`futureNewFromPromise` / `streamNewFromAsyncIterable` /
`errorContextFromValue`). The bridge methods sit atop the C4 endpoint
primitives (`futureNew` / `futureWrite` / `streamNew` / `streamWrite`
/ `errorContextNew`) — no new endpoint machinery, just a JS-value ↔
scheduler-endpoint adaptor per element type.

**Wire shape preserved.** The import wrapper stays an `async` arrow
returning an `i32` handle (as in the C5a state); only the JS
expression the arrow evaluates changes. The parent design's
worked-example shape — sync arrow, `_scheduler.beginHostImportSubtask`,
returning `_packSubtaskResult(SUBTASK_STARTING, subtaskHandle)` —
requires guest-side ABI cooperation (canon.lower emitting the
sync-packed-status calling convention) plus async-intrinsics wiring
plus the transpile-role per-instance scheduler map. All three land at
C6. C5b delivers the JS-side bridge without touching the wire shape,
mirroring C4's additive-safe pattern.

Per parent `docs/design-async-phase-c.md` §Sequencing:

> **C5b — async-lower emit.** Symmetric to C5a on the import side.
> Wrappers `_lowerFuture(promise)` → scheduler-registered writable-
> future endpoint. Full P3 behaviour under `default()` (final async
> import shape).

Per parent §"Recommendation: keep tables, replace stored values, gate
emission":

> The values stored under the old accessors change shape when the
> emitter walks a P3 site (the wrapper code references the new
> accessors instead), but the constant definitions inlined into
> `JS_RUNTIME` do not change.

C5b enacts that recommendation: `_lowerFuture` stays inlined in
`JS_RUNTIME` (still referenced from aggregate positions), but the
top-level import-wrapper emit site swaps to the scheduler bridge.

## Scope filter (READ FIRST)

C5b is **import-side, top-level position only**. Do NOT touch:

- **`emit_export_body_wrapped` / `emit_async_export_body`** — export
  path was fully migrated at C5a. Any diff there is out of scope.
- **`emit_transpile_instantiate`, `emit_cross_scope_trampoline_body`,
  `_bridgeEndpoint`** — C6 scope.
- **`_scheduler.beginHostImportSubtask`, `SUBTASK_*` constants,
  `_packSubtaskResult` sync-arrow emit** — C6 scope. C5b's import
  wrapper stays `async` arrow returning `i32` handle.
- **Aggregate positions** — `_lowerFuture` / `_lowerStream` /
  `_lowerErrorContext` calls emitted from `emit_flat_lower`,
  `emit_lower_type`, `emit_lift_type`, or inside `_lower_<name>`
  helper functions for records/lists/variants (grep sites at
  `src/emit/js.rs:1831,2353,2447,2722,2870,3006,3007,3042,3045,3080,3083`
  on main). Those stay legacy per parent §".d.ts and future<T> /
  stream<T> in aggregate positions". Only the two direct sites in
  `lower_flat_scalar_return` (at `src/emit/js.rs:1885,1887,1889`)
  move at C5b, and only when the caller is a top-level import
  wrapper (gated on `ctx.async_surface_seen`).
- **`.d.ts` output** — byte-identical.
- **JS_RUNTIME legacy primitives** at `src/marshal.rs:125-155` —
  stay in place, still referenced from aggregate paths.
- **Any snapshot outside `tests/expected/40-*/`, `41-*/`, `42-*/`,
  `43-*/`, `44-*/`** — sync-only invariant.
- **`.d.ts` snapshots for 40-44** — byte-identical (import
  declarations already return `Promise<T>` / `AsyncIterable<T>`;
  the emit change is JS-side only).
- **`validate_no_future_stream_in_aggregates`** — unchanged.
- **`callAsyncExport` / `Scheduler.drain()`** — established at C5a,
  no changes needed here.
- **CLI `--async-abi`** — C7.

## Baseline

- Baseline: `main` at tip `51d5a08 merge(async): Phase C C5a async-
  lift emit (consumer + implementer)`.
- Depends on: C1 (`JS_P3_WAITABLES` gated prelude), C2 (`AsyncIntrinsic`
  wiring), C3 (`JS_P3_SCHEDULER` with `class Scheduler` +
  `callAsyncExport`), C4 (endpoint methods `futureNew` / `futureWrite`
  / `streamNew` / `streamWrite` / `errorContextNew`), C5a
  (`_makeScheduler` factory + `Scheduler.drain()` + scheduler binding
  in emit_instantiate + `$scheduler` exposure on `_exports`).

All five landed on main.

## Actual anchors on main (verify with `rg -n`)

- `fn lower_flat_scalar_return` — `src/emit/js.rs:1870` (the only
  function that maps `TypeDefKind::Future(_)` /
  `TypeDefKind::Stream(_)` / `Type::ErrorContext` to `_lowerFuture` /
  `_lowerStream` / `_lowerErrorContext` in **flat-scalar-return
  position**, which is where top-level async import returns land).
  Callers at `src/emit/js.rs:1862` (`emit_import_result_mem`) and
  `src/emit/js.rs:2214` (verify with grep to confirm).
- `fn emit_import_body_mem` — `src/emit/js.rs:1987`. Delegates to
  `lower_flat_scalar_return` for return-position lowering when
  `!indirect_result`.
- `class Scheduler` opening — `src/marshal.rs:1156`.
- `errorContextNew(msg)` method — `src/marshal.rs:1415`.
- End of `class Scheduler {}` (target for insertion of 3 new bridge
  methods) — search `rg -n "^}\|^\s+// canon" src/marshal.rs`
  around L1440-L1500; the class-close `}` is where the C5a `drain()`
  method landed. Find `async drain()` and add the new bridge methods
  after it, before class-close.
- `_makeScheduler` factory — `src/marshal.rs:1617` (post-C5a).
- Layer-1 shape tests location — `src/emit/mod.rs:~1590` (after the
  C5a `p3_c5a_*` tests at ~L1489-L1589).
- Fixture 40 import wrapper on main (C5a state): grep for
  `_wasmImports["$root"]["produce"]` in
  `tests/expected/40-future-scalar/w.mjs` (~L1218) — the current
  shape is:
  ```js
  _wasmImports["$root"]["produce"] = async (...args) => {
      return _lowerFuture(((imports["produce"]) ?? (...))());
  };
  ```

## Design deviations from parent doc

1. **Wire shape kept as async-arrow returning `i32`.** Parent §"Worked
   example — writable-future lower (host → guest)" shows a full
   rewrite to a **sync** arrow that returns
   `_packSubtaskResult(SUBTASK_STARTING, subtaskHandle)` after
   spawning a background `(async () => { ... })()` IIFE. That shape
   requires:
   - Guest-side canon.lower emitting the async-lower calling
     convention (wasm import signature changes from `[] -> [i32]` to
     `[destPtr] -> [i32]` where the returned i32 is a packed subtask
     status word — a **guest ABI change**),
   - Async-intrinsics wiring (`subtask.wait`, `subtask.poll`,
     `subtask.drop`) so the guest can read the eventual future handle
     from `destPtr` after the subtask completes,
   - The transpile-role per-instance scheduler map so a multi-scope
     component can route each import to its owner-instance scheduler.

   None of the three are in C5b scope; all three land at C6. C5b
   therefore keeps the wire signature the C5a state emits
   (async-arrow returning int) and swaps only the storage —
   `_futureTable` → scheduler waitables. This is the same
   additive-safe pattern C4 used for endpoint machinery. Documented
   in the header comment emitted at Step 1.

2. **Three new bridge methods on `class Scheduler`.** C4 delivered
   the *wire-level* endpoint methods (`futureNew` / `futureRead` /
   `futureWrite`, etc.) — those speak in `(memory, ptr, cap)` and
   are called by the guest through async intrinsics. C5b adds three
   *host-side* bridge methods that adapt JS values ↔ scheduler
   endpoints:
   - `futureNewFromPromise(promise, elemDesc)` — allocates a paired
     endpoint via `futureNew(elemDesc)`, spawns a background await
     that materialises the resolved value into a temp memory slot
     and rendezvous-writes via `futureWrite`, returns the readable
     handle.
   - `streamNewFromAsyncIterable(iter, elemDesc)` — same for
     streams; the background loop pulls from the AsyncIterable and
     writes each chunk.
   - `errorContextFromValue(err)` — wraps a JS error / string as a
     `Scheduler.errorContextNew(String(err.message ?? err))`.

   These are wit-js-bindgen extensions on the C4 Scheduler class;
   they compose with `_makeScheduler` (C5a) and the C4 endpoint
   surface without changing any existing signatures.

3. **`futureAbort` and `SUBTASK_*` constants deferred.** Parent
   §Worked-example shows `_scheduler.futureAbort(writeHandle, e)` in
   the catch arm and `SUBTASK_STARTING` in the return value.
   `futureAbort` is only useful when the wrapper wants to fault the
   endpoint on error — but since C5b's wrapper still returns an
   `i32` handle synchronously (the async body just writes into the
   endpoint when the promise settles), an error in the impl
   Promise turns into an endpoint-side `CLOSED` signal via the
   background bridge's catch arm, which the guest observes on
   `future.read`. Full `futureAbort` (with a distinct error code)
   plus `SUBTASK_*` constants land at C6.

4. **Aggregate positions stay legacy.** The `_lowerFuture` calls
   inside `_lower_<record-name>` helpers (per grep at
   `src/emit/js.rs:2353,2447,3080,3083`) continue to hit the legacy
   `JS_RUNTIME._futureTable`. That's the same choice C5a made for
   the `_liftFuture` lift side. Full aggregate migration is a
   post-C-series follow-up per parent §".d.ts and future<T> /
   stream<T> in aggregate positions".

## Step 1 — Update `// p3:` header

**File:** `src/emit/js.rs` (or wherever C5a Step 1 landed the
header)
**Anchor:** grep for `p3: async surface detected` — one line
emitted at the top of each async fixture at C5a.

Add a second line right below it, unconditionally paired:

```
// p3: async surface detected (--async-abi={auto|p3})
// p3: import wrappers bridge Promise / AsyncIterable / Error via scheduler (C5b)
```

Gated on the same `ctx.async_surface_seen` flag. If C5a's header
emission is a single `writeln!`, extend it to a two-line emission
block. Fixtures 40-44 gain one line; sync-only fixtures unchanged.

**Estimated diff:** ~3 lines Rust, +1 line JS per async fixture.

Optional. If the impl agent judges the second line clutters the
header, they may collapse it into the existing one:

```
// p3: async surface detected (--async-abi={auto|p3}) — export + import scheduler-wired
```

Either is acceptable; document the choice in the commit message.

## Step 2 — Bridge methods on `class Scheduler`

**File:** `src/marshal.rs`
**Anchor:** end of `class Scheduler { ... }` inside JS_P3_SCHEDULER.
The C5a `async drain()` method lands near the class-close; insert
these methods right after `drain()` and before the closing `}`.

Add three methods:

```js
// -----------------------------------------------------------------
// Phase C C5b — host-side bridge helpers for async-import wrappers.
//
// Adapt JS values (Promise<T>, AsyncIterable<T>, error / string) into
// scheduler-registered endpoints. Wrap-site emit calls these instead
// of the legacy `_lowerFuture` / `_lowerStream` / `_lowerErrorContext`
// (which stay live in JS_RUNTIME for aggregate positions).
//
// The bridge is asynchronous by construction: the readable handle is
// registered synchronously and returned to the guest immediately; the
// background await/loop writes into the endpoint when the JS side
// produces a value. The guest observes the write via `future.read` /
// `stream.read` on the readable handle (both call sites wire through
// scheduler endpoints once C6 lands the async intrinsics dispatch).
// -----------------------------------------------------------------

// Bridge Promise<T> → writable future endpoint.
//   promise: JS Promise resolving with the value to publish.
//   elemDesc: { elemLift, elemLower } — same shape futureNew accepts.
// Returns the readable-end handle. The writable end is dropped when
// the promise settles (success: after the write completes; failure:
// after signalling CLOSED to the reader).
futureNewFromPromise(promise, elemDesc) {
    const [readHandle, writeHandle] = this.futureNew(elemDesc);
    (async () => {
        try {
            const value = await promise;
            // Serialise the value into a temp slot in wasm memory,
            // then call the wire-level futureWrite (which does the
            // rendezvous copy through elemDesc.elemLower / elemLift).
            // For scalar element types this is 8 bytes; use realloc
            // to reserve (leave leaked — the pending's resolve path
            // completes the copy and drops the slot's usefulness).
            const ptr = this.realloc(0, 0, 8, 8);
            elemDesc.elemLower(this.memory, value, ptr);
            await this.futureWrite(writeHandle, ptr, 1);
        } catch (e) {
            // Propagate as CLOSED — the reader observes on future.read.
            // Detailed error propagation (futureAbort with an error
            // code) lands at C6.
        } finally {
            this.futureDropWritable(writeHandle);
        }
    })();
    return readHandle;
}

// Bridge AsyncIterable<T> → writable stream endpoint.
//   iter: JS AsyncIterable / AsyncIterator / iterable protocol.
//   elemDesc: { elemLift, elemLower }.
// Returns the readable-end handle. The background pull-loop
// awaits each next() and rendezvous-writes.
streamNewFromAsyncIterable(iter, elemDesc) {
    const [readHandle, writeHandle] = this.streamNew(elemDesc);
    const iterator = iter[Symbol.asyncIterator]
        ? iter[Symbol.asyncIterator]()
        : iter[Symbol.iterator]
            ? iter[Symbol.iterator]()
            : iter;
    (async () => {
        try {
            while (true) {
                const step = await iterator.next();
                if (step.done) break;
                // One-element rendezvous per next() — matches the
                // reference-interpreter chunked semantics documented
                // in the parent design §"Worked example — writable-
                // stream lift". Multi-element optimisation (batched
                // reads) is a post-series follow-up.
                const ptr = this.realloc(0, 0, 8, 8);
                elemDesc.elemLower(this.memory, step.value, ptr);
                await this.streamWrite(writeHandle, ptr, 1);
            }
        } catch (e) {
            // Same CLOSED-propagation policy as futures.
        } finally {
            this.streamDropWritable(writeHandle);
        }
    })();
    return readHandle;
}

// Bridge JS error / string → error-context handle.
//   err: any — Error, string, or arbitrary value. `String(err.message
//        ?? err)` produces the debug message.
// Returns the error-context handle (owns the initial refcount = 1).
errorContextFromValue(err) {
    const msg = String((err && err.message) ?? err ?? "");
    return this.errorContextNew(msg);
}
```

Sync-only fixtures: no change (gated on `async_surface_seen` via
JS_P3_SCHEDULER prelude gating).
Async fixtures 40-44: +~55 lines per fixture (all three methods).

**Estimated diff:** ~60 lines JS in `marshal.rs`.

## Step 3 — Import wrapper emit switch

**File:** `src/emit/js.rs`
**Anchor:** `fn lower_flat_scalar_return` at `src/emit/js.rs:1870`.

The function currently maps:
```rust
Type::ErrorContext => format!("_lowerErrorContext({expr})"),
Type::Id(id) => {
    let td = ctx.typedef(*id);
    match &td.kind {
        TypeDefKind::Future(_) => format!("_lowerFuture({expr})"),
        TypeDefKind::Stream(_) => format!("_lowerStream({expr})"),
        _ => expr.into(),
    }
}
```

This is called from TWO sites (grep for `lower_flat_scalar_return`):
- `emit_import_result_mem` at `src/emit/js.rs:1862` (import
  wrapper return-position — **C5b target**)
- `src/emit/js.rs:2214` (a different caller — likely an aggregate
  path; leave unchanged).

**Design choice: gate the swap inside `lower_flat_scalar_return`
itself on `ctx.async_surface_seen`.** Rationale: both call sites
pass `ctx`, and only async-surface worlds emit the new bridge
methods; a sync-only world doesn't emit `_scheduler` at all and
must keep the legacy shape. This preserves the sync-only invariant
without needing per-site logic.

Amended body:

```rust
fn lower_flat_scalar_return(ctx: &Ctx<'_>, ty: &Type, expr: &str) -> String {
    if is_handle_type(ctx, ty) {
        return handle_lower_expr(ctx, ty, expr);
    }
    match ty {
        Type::Bool => format!("({expr}) ? 1 : 0"),
        Type::S8 | Type::S16 | Type::S32 | Type::U8 | Type::U16 | Type::U32 => {
            format!("({expr}) | 0")
        }
        Type::S64 | Type::U64 => format!("BigInt({expr})"),
        Type::F32 | Type::F64 => format!("+({expr})"),
        Type::Char => format!("({expr}).codePointAt(0)"),
        Type::ErrorContext => {
            if ctx.async_surface_seen {
                format!("_scheduler.errorContextFromValue({expr})")
            } else {
                format!("_lowerErrorContext({expr})")
            }
        }
        Type::Id(id) => {
            let td = ctx.typedef(*id);
            match &td.kind {
                TypeDefKind::Future(inner) => {
                    if ctx.async_surface_seen {
                        let (lift, lower) = element_descriptor_pair(ctx, inner);
                        format!(
                            "_scheduler.futureNewFromPromise({expr}, {{ elemLift: {lift}, elemLower: {lower} }})"
                        )
                    } else {
                        format!("_lowerFuture({expr})")
                    }
                }
                TypeDefKind::Stream(inner) => {
                    if ctx.async_surface_seen {
                        let (lift, lower) = element_descriptor_pair(ctx, inner);
                        format!(
                            "_scheduler.streamNewFromAsyncIterable({expr}, {{ elemLift: {lift}, elemLower: {lower} }})"
                        )
                    } else {
                        format!("_lowerStream({expr})")
                    }
                }
                _ => expr.into(),
            }
        }
        _ => expr.into(),
    }
}
```

Add `element_descriptor_pair` helper — maps an element `Option<Type>`
(or however `TypeDefKind::Future(inner)` names it — inspect
wasmparser 0.254 types) to a `(elemLiftExpr, elemLowerExpr)` pair
of JS closure strings. For scalars, uses `_readU32` / `_writeU32`
etc.; for records/strings, uses existing `_lift_<name>` /
`_lower_<name>` helpers.

Minimum viable pair for the 5 fixtures — all elements are scalar
(u32) or string or record. The impl agent should:
1. Grep the fixture 40-44 WITs to enumerate element types: u32
   (fixture 40, 43), u8 (fixture 41 — `stream<u8>`), record
   (fixture 42 — `stream<record { ... }>`), unit (fixture 44 —
   `error-context` has no element).
2. Emit a closure pair per unique element type. Reuse
   `lift_flat_scalar_with_ctx` / `lower_flat_scalar_return`-style
   helpers to build the closure bodies.

Suggested closure shape for scalar u32:
```js
{
    elemLift:  (m, srcPtr, dstPtr) => _writeU32(m, dstPtr, _readU32(m, srcPtr)),
    elemLower: (m, val, dstPtr) => _writeU32(m, dstPtr, val),
}
```

Suggested closure shape for scalar u8:
```js
{
    elemLift:  (m, srcPtr, dstPtr) => _writeU8(m, dstPtr, _readU8(m, srcPtr)),
    elemLower: (m, val, dstPtr) => _writeU8(m, dstPtr, val),
}
```

For record elements: call the existing `_lift_<name>` /
`_lower_<name>` helpers.

If `element_descriptor_pair` gets long (multiple record/complex
element shapes), factor into a `fn emit_element_desc(ctx, ty)
-> String` that returns the full `{ elemLift: ..., elemLower: ... }`
literal.

**Estimated diff:** ~40 lines Rust in `js.rs` (helper + case
gating).

## Step 4 — Read helpers (if missing)

Verify `_readU32` / `_writeU32` / `_readU8` / `_writeU8` all exist
in `JS_RUNTIME`. Grep at `src/marshal.rs:1-155`. If any are
missing, add them at the top of `JS_RUNTIME`. Most likely already
present from earlier phases — if so, this step is a no-op.

If a new read/write helper needs adding, it will diff every
sync-only fixture — this is **not acceptable** at C5b. If any
helper is missing, either:
- (a) Add the helper as a **gated** extension in `JS_P3_WAITABLES`
  or `JS_P3_SCHEDULER`, keeping sync-only fixtures byte-identical.
- (b) Emit the read/write inline (e.g. `new Uint32Array(m.buffer,
  srcPtr, 1)[0]`) inside the elemLift/elemLower closure.

Option (b) is simpler and lands at the emit-time expression, not
prelude. Prefer (b) if any helper is missing.

**Estimated diff:** likely 0 lines; contingent on grep result.

## Step 5 — Layer-1 tests

**File:** `src/emit/mod.rs`
**Anchor:** end of C5a test block (`src/emit/mod.rs:~1589`, after
`p3_c5a_single_return_unwrap_in_liftreturn_closure`).

Add four tests following the C5a pattern:

```rust
#[test]
fn p3_c5b_import_wrapper_uses_scheduler_future_bridge_for_fixture_40() {
    let mjs = build_and_emit_consumer(&fixture_40_wit());
    // Fixture 40 imports `produce: async func() -> future<u32>`.
    // C5b emit must swap _lowerFuture(...) for _scheduler.
    // futureNewFromPromise(..., {elemLift, elemLower}).
    assert!(
        mjs.contains("_scheduler.futureNewFromPromise("),
        "expected scheduler-side future bridge in import wrapper, got:\n{}",
        mjs
    );
    // Fixture 40 has exactly one top-level future<u32> import — no
    // top-level _lowerFuture should survive. (Aggregate positions
    // don't exist in fixture 40's WIT.)
    assert!(
        !mjs.contains("_lowerFuture("),
        "top-level future import must not call _lowerFuture, got:\n{}",
        mjs
    );
}

#[test]
fn p3_c5b_import_wrapper_uses_scheduler_stream_bridge_for_fixture_41() {
    let mjs = build_and_emit_consumer(&fixture_41_wit());
    assert!(
        mjs.contains("_scheduler.streamNewFromAsyncIterable("),
        "expected scheduler-side stream bridge in import wrapper, got:\n{}",
        mjs
    );
}

#[test]
fn p3_c5b_scheduler_bridge_methods_absent_for_fixture_03_shape() {
    let mjs = build_and_emit_consumer(&fixture_03_wit());
    assert!(
        !mjs.contains("futureNewFromPromise"),
        "sync-only fixture must not emit host-bridge futureNewFromPromise, got:\n{}",
        mjs
    );
    assert!(
        !mjs.contains("streamNewFromAsyncIterable"),
        "sync-only fixture must not emit host-bridge streamNewFromAsyncIterable, got:\n{}",
        mjs
    );
    assert!(
        !mjs.contains("errorContextFromValue"),
        "sync-only fixture must not emit host-bridge errorContextFromValue, got:\n{}",
        mjs
    );
}

#[test]
fn p3_c5b_scheduler_bridge_methods_defined_in_prelude_for_fixture_40() {
    // The bridge methods themselves live in JS_P3_SCHEDULER (Scheduler
    // class body). Confirm they show up in the emitted prelude of an
    // async-surface fixture.
    let mjs = build_and_emit_consumer(&fixture_40_wit());
    assert!(
        mjs.contains("futureNewFromPromise(promise, elemDesc)"),
        "expected futureNewFromPromise method definition in prelude, got:\n{}",
        mjs
    );
    assert!(
        mjs.contains("streamNewFromAsyncIterable(iter, elemDesc)"),
        "expected streamNewFromAsyncIterable method definition in prelude, got:\n{}",
        mjs
    );
    assert!(
        mjs.contains("errorContextFromValue(err)"),
        "expected errorContextFromValue method definition in prelude, got:\n{}",
        mjs
    );
}
```

Use the same `build_and_emit_consumer` / `fixture_XX_wit` helpers
the C5a `p3_c5a_*` tests use at `src/emit/mod.rs:1489-1589`. If
those helper names differ, match the actual pattern rather than
inventing new ones.

**Estimated diff:** ~55 lines Rust in `mod.rs`.

## Step 6 — Re-bless fixtures 40-44

Run `BLESS=1 cargo test --test snapshots` for the 5 async fixtures
and verify by inspection that each fixture's diff is scoped to:

- The optional `// p3:` header (+1 line if adopted at Step 1)
- The 3 new Scheduler bridge methods in JS_P3_SCHEDULER (+~55 lines
  per fixture, all in the prelude section — same block that landed
  at C5a Step 2)
- Per import wrapper with a top-level `future<T>` / `stream<T>` /
  `error-context` return: replacement of the legacy
  `_lowerFuture(...)` / `_lowerStream(...)` / `_lowerErrorContext(...)`
  call with the scheduler-side `_scheduler.futureNewFromPromise(...)`
  / `_scheduler.streamNewFromAsyncIterable(...)` /
  `_scheduler.errorContextFromValue(...)` call, plus the inline
  element descriptor closure literal.

**Critical:** run the full `cargo test --test snapshots` afterward
and confirm every non-40-44 fixture stays byte-identical. Sync-only
invariant is the hard-line check. If any sync-only fixture drifts,
back out to Step 3 and re-check the `ctx.async_surface_seen` gate.

**Estimated diff (per fixture, 5 fixtures):** ~70-90 lines of
`.mjs` additions each (55 for the prelude bridge methods + 15-35
for per-wrapper replacements). Zero `.d.ts` changes.

## Non-goals for C5b

- No `beginHostImportSubtask` / sync-arrow / `SUBTASK_*` constants
  / `_packSubtaskResult` emission — parent design's worked-example
  shape is C6 scope.
- No `futureAbort` method with distinct error codes — CLOSED
  propagation via bridge catch arm suffices at C5b.
- No `emit_transpile_instantiate` changes / cross-scope trampoline
  / `_bridgeEndpoint` — C6.
- No aggregate-position migration (`_lowerFuture` calls inside
  `_lower_<record>` helpers).
- No wasmtime round-trip harness (fixtures remain shape-only; C8).
- No CLI `--async-abi` (C7).
- No `.d.ts` regeneration.
- No changes to `validate_no_future_stream_in_aggregates`.
- No changes to `callAsyncExport`, `drain()`, `emit_async_export_body`,
  or any C5a-landed emit site.

## Diff-count sanity table (cumulative, per parent §M10)

| File | Lines changed | Kind |
|---|---|---|
| `src/emit/js.rs` | ~50 | 3-arm case-gate in `lower_flat_scalar_return` + `element_descriptor_pair` helper |
| `src/marshal.rs` | ~65 | 3 new Scheduler methods (futureNewFromPromise / streamNewFromAsyncIterable / errorContextFromValue) |
| `src/emit/mod.rs` | ~55 | 4 Layer-1 shape tests |
| `docs/design-async-phase-c5b-*.md` | new file, ~400 | this document |
| `tests/expected/40-*/w.mjs` | +70-90 | async fixture re-bless |
| `tests/expected/41-*/w.mjs` | +70-90 | async fixture re-bless |
| `tests/expected/42-*/w.mjs` | +70-90 | async fixture re-bless |
| `tests/expected/43-*/w.mjs` | +70-90 | async fixture re-bless |
| `tests/expected/44-*/w.mjs` | +70-90 | async fixture re-bless |
| All other `tests/expected/**` | **0** | sync-only invariant |

Total: ~570-670 additions, ~5 removals; ~6 commits (Steps 1-6).
Test tally expected post-C5b:
- Default: **240/240** (+4 new Layer-1 shape tests from Step 5)
- `--features asyncify`: **260/260** (+4 same)
- Snapshots: **58/58** (5 async fixtures re-blessed; 0 sync drift)

## Post-C5b state

- Fixtures 40-44 emit the final async import shape at C5b's chosen
  wire convention (async arrow, int handle return, scheduler-
  backed storage). Wrappers reference `_scheduler.
  futureNewFromPromise` / `streamNewFromAsyncIterable` /
  `errorContextFromValue` for top-level positions.
- Consumer + Implementer async surfaces are now scheduler-wired
  end-to-end at the JS level (excluding aggregate positions).
- Transpile role unchanged (per-instance scheduler map + cross-
  scope bridge lands at C6).
- Sync-only invariant: byte-identical (~50 fixtures).
- The 5 async fixtures are STILL not runtime-executable end-to-end
  under wasmtime — that requires:
  - C6: transpile role + async intrinsics wiring
    (`future.read` / `stream.read` etc.)
  - C8: wasmtime harness fixtures

C5b closes the shape work on Consumer/Implementer async emit;
runtime coherence with the guest ABI is C6+C8.

## Pre-release cut points

- **`0.1.0-p3.1`** — was slated for C5a tip; already available at
  `51d5a08`. No new cut for C5b (bump only if the C-series wants
  a mid-stream tag).
- **`0.1.0-p3.2`** off **C5b tip** per parent §Release/semver: C5b
  completes the JS-side async lift+lower emit (default() runtime
  behaviour on async worlds is now the final export + import
  shape).

Tagging is a separate commit outside the design-work stream; land
C5b first, then cut `0.1.0-p3.2` off the C5b merge commit if
desired.
