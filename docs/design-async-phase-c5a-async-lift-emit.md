# Phase C — C5a async-lift emit (distilled)

Scope-focused excerpt from `docs/design-async-phase-c.md` for the C5a PR.
Cross-links back to the parent doc where amendments live.

## Goal

Wire the **async export wrapper body** in the Consumer + Implementer
roles onto the scheduler surface established at C3 (Task/Waitable/
WaitableSet/Scheduler + `callAsyncExport`) and C4 (endpoint tables +
`futureNew` / `futureRead` / `futureWrite` / `streamNew` / `streamRead`
/ `streamWrite` / `errorContextNew` / etc.). Land the shape milestone
for async exports: the final wrapper text, promise-timing semantics,
and the `$scheduler` observation seam. The Implementer symmetric change
lands here too — same wrapper transformation, differing only in how the
scheduler is obtained (`memoryProvider.scheduler ?? _makeScheduler(null,
{...})`).

Per parent `docs/design-async-phase-c.md` §Sequencing:

> **C5a — async-lift emit.** Consumer/Implementer wire wrapper bodies
> onto scheduler.callAsyncExport / scheduler.futureNew /
> scheduler.futureWrite. Header emission. Single-return-array unwrap.
> $scheduler.drain observation method. Instance object gains $scheduler
> / drain.

## Scope filter (READ FIRST)

C5a is **export-side only** in the Consumer + Implementer roles. Do NOT
touch:

- **Async import wrapper bodies** (`emit_import_body` + its
  `emit_import_body_mem` variant): those still emit `_lowerFuture` /
  `_lowerStream` at C5a. Symmetric migration lands at C5b.
- **Transpile role** (`emit_transpile_instantiate`,
  `emit_cross_scope_trampoline_body`): per-instance scheduler map,
  cross-scope bridge waitable, deferred-start scheduler dispatch — all
  C6.
- **`_bridgeEndpoint` helper** or any cross-scope trampoline logic —
  C6.
- **`.d.ts` output** (`emit_types_dts`, `.d.ts` snapshots): stays
  byte-identical. The single-return unwrap this doc adds is
  specifically what lets today's `Promise<T>` (not `Promise<[T]>`)
  declarations stay valid.
- **`validate_no_future_stream_in_aggregates`** (C0): unchanged.
- **`JS_RUNTIME` legacy primitives** (`_liftFuture` / `_lowerFuture` /
  `_liftStream` / `_lowerStream` in `src/marshal.rs:133-155`): still
  referenced from the import side and from record/list/variant paths
  in `emit_flat_lower` / `emit_flat_lift` / `emit_lower_type` /
  `emit_lift_type` at `src/emit/js.rs:1831,2353,2447,2722,2870,3006,3042,3080`.
  Those aggregate positions stay legacy at C5a (parent §".d.ts and
  future<T> / stream<T> in aggregate positions" defers the aggregate
  migration; only top-level parameter/return positions in async
  exports move at C5a). Confirmed by the fixture 40-44 shape:
  every async lift is a top-level `future<T>` / `stream<T>` return.
- **Any snapshot outside `tests/expected/40-*/`, `41-*/`, `42-*/`,
  `43-*/`, `44-*/`**: sync-only invariant holds absolutely. Zero
  drift in the ~50 sync-only fixtures. If any of them diff, the
  implementation has a bug — do NOT bless them.
- **`.d.ts` snapshots for 40-44**: byte-identical. The wrapper change
  is `.mjs`-only.

## Baseline

- Baseline: `main` at tip `cf03b30 merge(async): Phase C C4 waitable-
  table migration (additive endpoint surface)`.
- Depends on: C1 (`JS_P3_WAITABLES` gated prelude), C2 (`CanonOptions`
  extended with `post_return_core_index` / `is_async` /
  `callback_core_index` / `string_encoding`; `CanonFunctionWiring::
  AsyncIntrinsic` with 32 kinds), C3 (`JS_P3_SCHEDULER` with
  `class Task` / `Waitable` / `WaitableSet` / `Scheduler` +
  `callAsyncExport`), C4 (`_errCtxRefcountTable` + 16 endpoint methods
  on `Scheduler` incl. `futureNew` / `futureRead` / `futureWrite` /
  `streamNew` / `streamRead` / `streamWrite`).

All four landed on main.

## Actual anchors on main (verify with `rg -n`)

- Consumer `emit_instantiate` (target for scheduler-binding
  emission) — `src/emit/js.rs:772` (opening line). Post-instantiate
  block ends at `src/emit/js.rs:975` with `_realloc = _instance.exports.cabi_realloc || _instance.exports.realloc;`.
- Consumer export loop head (target for async-branch prologue) —
  `src/emit/js.rs:1028` (`let prefix = if f.kind.is_async() { "async " } else { "" };`).
- `emit_export_body` shim — `src/emit/js.rs:1840`
- `emit_export_body_wrapped` — `src/emit/js.rs:1865` (this is where
  the async branch lives).
- `emit_create_import_bag` (Implementer role) — `src/emit/js.rs:1167`
- `emit_import_body` / `emit_import_body_mem` — `src/emit/js.rs:1957`
  / `src/emit/js.rs:1987` (**do NOT touch — C5b scope**).
- `_exports` bag construction + non-enumerable properties —
  `src/emit/js.rs:1095-1140` (`_instance`, `_driver`,
  `_activeSuspensionBackend` patterns to mirror for `$scheduler`).
- `JS_P3_SCHEDULER` const, `class Scheduler` — `src/marshal.rs:1156`;
  `callAsyncExport` — `src/marshal.rs:1034`.
- Layer-1 prelude tests location — `src/emit/mod.rs:1415-1489`
  (adjacent to `p3_c4_endpoint_methods_*` tests landed at C4).
- Consumer emit test locations for wrapper-shape assertion —
  `src/emit/mod.rs:1261-1489` block of async-surface tests.

## Design deviations from parent doc

1. **Single-scheduler binding (not per-lift).** Parent §3 shows the
   scheduler bound with a single `callback: _instance.exports.<callback_name>`
   and `postReturn: _instance.exports.<post_return_name>`. This
   distilled design keeps that shape: one scheduler per instance
   with one callback/post-return slot. All 5 async fixtures (40-44)
   have at most one primary async export, so the single-slot shape
   is sufficient at C5a. Multi-callback resolution (worlds with
   multiple async exports each having distinct `[callback]<n>`
   trampolines) is out of scope; the shape extension lands at C6
   alongside the transpile-role scheduler map (which already needs
   per-lift resolution across scopes).

2. **Callback/post-return name discovery — runtime scan.** Parent §3
   assumes the emitter has already walked `CanonFunctionWiring::
   AsyncIntrinsic { options: CanonOptions { callback_core_index,
   post_return_core_index, ... } }` (from C2) and picks the concrete
   export names by index. That requires threading the wiring result
   into `emit_instantiate` and cross-referencing the core-export
   name table. Direct wiring integration is a follow-up; C5a uses a
   **runtime probe** at scheduler-binding time that picks the
   callback/post-return by wit-bindgen's naming convention
   (`[callback]<lift-name>`, `[post-return]<lift-name>`), falling
   back to null if absent. Rationale: fixtures 40-44 use standard
   wit-bindgen guest emit; the runtime probe is stable across
   bindgen versions; landing the shape without also plumbing C2's
   wiring keeps this PR reviewable. When a fixture surfaces a
   guest that names them differently, C6 wires the CanonOptions
   path.

3. **Import-side wrapper unchanged.** Parent §Sequencing lets C5a
   ship the export shape alone. C5b handles imports symmetrically.
   Fixtures 40-44 will look internally inconsistent at C5a (export
   side speaks scheduler; import side still emits `_lowerFuture`).
   That is the deliberate intermediate — the fixtures are not
   runnable end-to-end until C5b + C6 land. Documented in the
   header comment emitted at Step 1.

4. **`$scheduler.drain()` implementation.** Parent §Migration lists
   `drain()` as "resolves when every task the scheduler owns has
   completed (task-returned AND every waitable the task subscribed
   to has drained)". C5a implements the minimal viable version:
   `drain()` returns `Promise.all([...this.tasks].map(t =>
   t.returnPromise))`. Full waitable-drain is a C6 refinement.

## Step 1 — Emit `// p3:` header

**File:** `src/emit/js.rs`
**Anchor:** near the top of `emit_module`-ish function (find the
call site that emits the initial `"// Generated by wit-js-bindgen"`
comment — likely `src/emit/mod.rs:emit` or `src/emit/js.rs:emit`).
Grep: `rg -n "Generated by wit-js-bindgen"` under `src/`.

Right after the "Generated by" header, when `ctx.async_surface_seen`
is true, emit:

```
// p3: async surface detected (--async-abi={auto|p3})
```

Sync-only fixtures: no change (guard on `ctx.async_surface_seen`).
Async fixtures 40-44: gain one line near the top of `w.mjs`.

**Estimated diff:** ~5 lines Rust, 1 line JS per async fixture.

## Step 2 — `_makeScheduler` factory in JS_P3_SCHEDULER

**File:** `src/marshal.rs`
**Anchor:** inside `JS_P3_SCHEDULER` const (starts at
`src/marshal.rs:883`); add near the end of the const, after the last
`class` block but before the closing `"#;`.

Add a thin factory so the emitted wrapper doesn't have to know the
Scheduler constructor's parameter shape:

```js
// -----------------------------------------------------------------
// Phase C C5a — scheduler factory used by consumer/implementer
// wrapper emit. Discovers callback / post-return by wit-bindgen
// naming convention; caller may override via `opts.callback` /
// `opts.postReturn`.
// -----------------------------------------------------------------
function _makeScheduler(instance, opts) {
    // Runtime probe: pick the first `[callback]<n>` / `[post-return]<n>`
    // export if the caller didn't name them explicitly. Wit-bindgen
    // guest emit uses these names for every async lift; if the guest
    // was compiled from wit-bindgen ≥ v0.44.0 the names are present.
    let cb = opts.callback ?? null;
    let pr = opts.postReturn ?? null;
    if ((cb === null || pr === null) && instance) {
        for (const name in instance.exports) {
            if (cb === null && name.startsWith("[callback]"))
                cb = instance.exports[name];
            if (pr === null && name.startsWith("[post-return]"))
                pr = instance.exports[name];
            if (cb && pr) break;
        }
    }
    return new Scheduler(instance, {
        memory: opts.memory,
        realloc: opts.realloc,
        callback: cb,
        postReturn: pr,
        backpressureQueueMax: opts.backpressureQueueMax,
        streamBufferSize: opts.streamBufferSize,
    });
}
```

Also add a `drain()` method to `class Scheduler` (still inside
`JS_P3_SCHEDULER`; find `class Scheduler {` near line 1156 and add
before the closing `}` of the class):

```js
// C5a — observation method. Resolves when every task the scheduler
// owns has task-returned. Not part of the P3-mandated surface;
// wit-js-bindgen extension. Full waitable-drain lands at C6.
async drain() {
    while (this.tasks.size > 0) {
        const snapshot = [...this.tasks];
        await Promise.all(snapshot.map(t => t.returnPromise));
        for (const t of snapshot) this.tasks.delete(t);
    }
}
```

Sync-only fixtures: no change (JS_P3_SCHEDULER stays gated on
`ctx.async_surface_seen`).
Async fixtures 40-44: +25 lines of prelude (factory + drain method).

**Estimated diff:** ~30 lines JS in `marshal.rs`.

## Step 3 — Consumer role: scheduler binding + `$scheduler` exposure

**File:** `src/emit/js.rs`
**Anchor:** `fn emit_instantiate` at `src/emit/js.rs:772`.

Insert a new block **right after** `_realloc = _instance.exports.cabi_realloc || _instance.exports.realloc;`
(currently at ~L975, right before the `has_exported` check for
`_wrapToken`), gated on `ctx.async_surface_seen`:

```rust
if ctx.async_surface_seen {
    writeln!(out, "    const _scheduler = _makeScheduler(_instance, {{")?;
    writeln!(out, "        memory: _memory,")?;
    writeln!(out, "        realloc: _realloc,")?;
    writeln!(out, "    }});")?;
}
```

And near the end of `emit_instantiate`, alongside the
`Object.defineProperty(_exports, "_instance", ...)` /
`_driver` / `_activeSuspensionBackend` patterns (~L1095-L1140), add
the `$scheduler` exposure gated on the same classifier:

```rust
if ctx.async_surface_seen {
    writeln!(
        out,
        "    Object.defineProperty(_exports, \"$scheduler\", {{ value: _scheduler, enumerable: false }});"
    )?;
}
```

Fixture-40 shape after Step 3 (still with legacy `_liftFuture` in
wrapper body until Step 4):

```js
_memory = _instance.exports.memory;
_realloc = _instance.exports.cabi_realloc || _instance.exports.realloc;
const _scheduler = _makeScheduler(_instance, {
    memory: _memory,
    realloc: _realloc,
});
...
Object.defineProperty(_exports, "_instance", { value: _instance, enumerable: false });
Object.defineProperty(_exports, "$scheduler", { value: _scheduler, enumerable: false });
```

**Estimated diff:** ~10 lines Rust; ~7 lines JS per async fixture.

## Step 4 — Consumer role: async export wrapper body

**File:** `src/emit/js.rs`
**Anchor:** `fn emit_export_body_wrapped` at `src/emit/js.rs:1865`.

Add an **early branch** at the top of `emit_export_body_wrapped` (right
after the `flat_result` / `indirect_result` locals are computed):

```rust
// Phase C C5a — async-lift emit. When the WIT declares this export
// as `async func`, dispatch through the scheduler instead of a
// direct call + `_liftFuture` on the return integer. The lifted
// return closure unwraps the single-return array to a scalar so
// today's `Promise<T>` (not `Promise<[T]>`) `.d.ts` declarations
// keep working (§design-async-phase-c.md M13, "Single-return
// unwrap").
if f.kind.is_async() && wrap_ident.is_none() {
    return emit_async_export_body(ctx, core_name, f, indent, out);
}
```

Then define `emit_async_export_body`:

```rust
fn emit_async_export_body(
    ctx: &Ctx<'_>,
    core_name: &str,
    f: &Function,
    indent: &str,
    out: &mut String,
) -> Result<()> {
    // Lower the flat args exactly as the sync path would (reuse
    // emit_flat_lower per-parameter into a Vec<String>).
    let mut arg_exprs = Vec::new();
    let mut prelude = String::new();
    let mut fresh: usize = 0;
    for (i, p) in f.params.iter().enumerate() {
        let slots = flat_slots(ctx, &p.ty);
        let js = format!("args[{i}]");
        if slots <= 16 && !contains_variant(ctx, &p.ty) {
            emit_flat_lower(
                ctx, &p.ty, &js, indent,
                &mut prelude, &mut arg_exprs, &mut fresh,
            )?;
        } else {
            // Aggregate-arg path stays legacy for now (C5a scope).
            let name = type_slug_ty(ctx, &p.ty);
            let ptr_var = format!("_argPtr{i}");
            writeln!(
                prelude,
                "{indent}const {ptr_var} = _realloc(0, 0, _align_{name}, _size_{name});"
            )?;
            writeln!(
                prelude,
                "{indent}_lower_{name}(_memory, _realloc, {ptr_var}, {js});"
            )?;
            arg_exprs.push(ptr_var);
        }
    }
    out.push_str(&prelude);

    // Emit the scheduler dispatch. `callAsyncExport` resolves
    // returnPromise with a values-array; the liftReturn closure
    // maps that back to the caller's expected shape:
    //   0 returns → resolve with undefined
    //   1 return  → resolve with values[0] (SINGLE-RETURN UNWRAP)
    //   >1 returns → resolve with values (unchanged)
    // Today's `.d.ts` declares `Promise<T>` (not `Promise<[T]>`) —
    // the unwrap keeps that valid.
    let call_target = format!("_instance.exports[{}]", js_string(core_name));
    let args_list = format!("[{}]", arg_exprs.join(", "));
    match &f.result {
        None => {
            // 0-return: liftReturn ignores values; resolve with undefined.
            writeln!(
                out,
                "{indent}return _scheduler.callAsyncExport({call_target}, {args_list}, () => undefined);"
            )?;
        }
        Some(ret_ty) => {
            // Single-return unwrap — the WIT declares exactly one
            // return type at the wire, so `values` is a 1-element
            // array. Resolve with `values[0]` after lifting.
            //
            // For a top-level `future<T>` / `stream<T>` / error-context
            // return, values[0] is the endpoint handle produced by
            // the guest's canon call — feed it through
            // `_liftFuture` / `_liftStream` / `_liftErrorContext`
            // exactly as the sync path did. (The legacy lifter reads
            // the JS_RUNTIME `_futureTable` — that stays valid at
            // C5a because the guest side still writes into it; the
            // scheduler waitable table is only populated once C6
            // wires the transpile-role bridge. The fixtures compile
            // but are not runtime-executable end-to-end until C5b+C6.)
            let lifted = lift_flat_scalar_with_ctx(ctx, ret_ty, "values[0]");
            writeln!(
                out,
                "{indent}return _scheduler.callAsyncExport({call_target}, {args_list}, (values) => {lifted});"
            )?;
        }
    }
    Ok(())
}
```

**Fixture 40 shape delta:**

Before (main tip):
```js
_exports["do-work"] = async (...args) => {
    return _liftFuture(_instance.exports["do-work"]());
};
```

After Step 4:
```js
_exports["do-work"] = async (...args) => {
    return _scheduler.callAsyncExport(_instance.exports["do-work"], [], (values) => _liftFuture(values[0]));
};
```

Note: the wrapper is still `async` (not `await`) — `callAsyncExport`
returns a Promise; the wrapper returns that Promise directly.

For fixture 41 (`read-file: (path: string) => Promise<AsyncIterable<u8>>`)
which today emits:
```js
_exports["read-file"] = async (...args) => {
    const _s0 = ..._encode_string(args[0]);
    return _liftStream(_instance.exports["read-file"](_s0[0], _s0[1]));
};
```
After Step 4:
```js
_exports["read-file"] = async (...args) => {
    const _s0 = ..._encode_string(args[0]);
    return _scheduler.callAsyncExport(_instance.exports["read-file"], [_s0[0], _s0[1]], (values) => _liftStream(values[0]));
};
```

**Estimated diff:** ~80 lines Rust in `js.rs` for
`emit_async_export_body`; +2/-1 lines JS per async export per
fixture. Fixtures 40-44 have ~1-3 async exports each.

## Step 5 — Implementer role: mirror in `emit_create_import_bag`

**File:** `src/emit/js.rs`
**Anchor:** `fn emit_create_import_bag` at `src/emit/js.rs:1167`.

The Implementer emits `createImportBag(impls, memoryProvider)` which
builds `_bag` (a map of core-import wrappers) — the mirror of Consumer's
`_wasmImports` construction. There is NO wasm instance at bag-build
time; the scheduler must come from `memoryProvider.scheduler` or be
constructed with `instance = null` (bind-later mode). Add — gated on
`ctx.async_surface_seen` — near the top of `emit_create_import_bag`:

```rust
if ctx.async_surface_seen {
    writeln!(out, "    const _mp = memoryProvider;")?;
    writeln!(out, "    const _scheduler = _mp.scheduler ?? _makeScheduler(null, {{")?;
    writeln!(out, "        memory: _mp.memory,")?;
    writeln!(out, "        realloc: _mp.realloc,")?;
    writeln!(out, "    }});")?;
}
```

**Important:** the Implementer role emits **import** bag entries
(mirroring Consumer's `_wasmImports` construction); export bodies
are NOT in the Implementer bag output. The async-lift branch in
`emit_export_body_wrapped` from Step 4 applies to the Consumer's
`_exports` emit only. The Implementer's `createImportBag` output
does not have `$scheduler`-exposure needs at C5a — the impl caller
supplies the scheduler via `memoryProvider`.

If `emit_create_import_bag` already references `_mp` under a
different alias (grep for `memoryProvider` uses inside the function
body first), reuse the existing alias.

**Estimated diff:** ~8 lines Rust; new lines emitted in the
Implementer output only when `async_surface_seen`.

Verify: no async fixtures in `tests/expected/70-impl-*` today. If
the Implementer output is exercised by fixture `71-impl-resource`
or similar, that fixture must NOT be async-surface (sync-only
invariant applies). Confirm by inspection.

## Step 6 — Layer-1 tests

**File:** `src/emit/mod.rs`
**Anchor:** end of the `p3_c4_endpoint_methods_*` block at
`src/emit/mod.rs:1489`.

Add four tests following the pattern already in place:

```rust
#[test]
fn p3_c5a_scheduler_binding_emitted_for_fixture_40_shape() {
    // Async surface must emit `_scheduler = _makeScheduler(_instance, {...})`
    // after the memory/realloc assignments in emit_instantiate.
    let mjs = build_and_emit_consumer(&fixture_40_wit());
    assert!(mjs.contains("const _scheduler = _makeScheduler(_instance,"),
            "expected scheduler binding, got:\n{}", mjs);
    assert!(mjs.contains("Object.defineProperty(_exports, \"$scheduler\","),
            "expected $scheduler exposure on _exports, got:\n{}", mjs);
}

#[test]
fn p3_c5a_scheduler_binding_absent_for_fixture_03_shape() {
    let mjs = build_and_emit_consumer(&fixture_03_wit());
    assert!(!mjs.contains("_makeScheduler"),
            "sync-only fixture must not emit scheduler binding, got:\n{}", mjs);
    assert!(!mjs.contains("$scheduler"),
            "sync-only fixture must not expose $scheduler, got:\n{}", mjs);
}

#[test]
fn p3_c5a_async_export_wrapper_uses_callAsyncExport() {
    // Fixture 40's `do-work` export must call scheduler.callAsyncExport,
    // not the legacy `_liftFuture(_instance.exports["do-work"]())`.
    let mjs = build_and_emit_consumer(&fixture_40_wit());
    assert!(mjs.contains("_scheduler.callAsyncExport(_instance.exports[\"do-work\"]"),
            "expected callAsyncExport dispatch for async export, got:\n{}", mjs);
    // The legacy inline lift-and-return shape must be gone for this export.
    assert!(!mjs.contains("_liftFuture(_instance.exports[\"do-work\"]())"),
            "legacy inline liftFuture must be replaced by callAsyncExport, got:\n{}", mjs);
}

#[test]
fn p3_c5a_single_return_unwrap_in_liftreturn_closure() {
    // The liftReturn closure must dereference `values[0]` (single-return
    // unwrap for TS-compat), not `values` directly.
    let mjs = build_and_emit_consumer(&fixture_40_wit());
    assert!(mjs.contains("(values) => _liftFuture(values[0])"),
            "expected single-return unwrap `values[0]` in liftReturn closure, got:\n{}", mjs);
}
```

Use whatever fixture-loader helpers already exist for the C1/C3/C4
tests (`p3_scheduler_prelude_emitted_for_fixture_40_shape` at
`src/emit/mod.rs:1328` is the pattern to copy). If those helpers
have private names, match them exactly rather than inventing new
ones.

**Estimated diff:** ~60 lines Rust in `mod.rs`.

## Step 7 — Re-bless fixtures 40-44

Run `BLESS=1 cargo test --test snapshots` **only for the 5 async
fixtures** and verify by inspection that the diff is scoped to:

- The new `// p3: async surface detected` header line near the top
  (+1 line per fixture)
- The new `_makeScheduler` factory in JS_P3_SCHEDULER (+25 lines per
  fixture)
- The new `drain()` method on `class Scheduler` (~5 lines per
  fixture)
- The new `const _scheduler = _makeScheduler(_instance, {...});`
  binding in `instantiate()` (+4 lines per fixture)
- The new `Object.defineProperty(_exports, "$scheduler", ...)`
  (+1 line per fixture)
- Per async export: replacement of the legacy inline `_liftFuture(...)`
  / `_liftStream(...)` / `_liftErrorContext(...)` return with the
  `_scheduler.callAsyncExport(fn, [args], (values) => _lift…(values[0]))`
  shape (+1/-1 line per export)

**Critical:** run the full `cargo test --test snapshots` afterward
and confirm every non-40-44 fixture stays byte-identical. If any
sync-only fixture has drifted, the implementation has a bug — do
NOT bless the drift; back out to Step 4 and fix the async-branch
guard.

**Estimated diff (per fixture, 5 fixtures):** ~35-45 lines of
`.mjs` additions each. Zero `.d.ts` changes. Zero sync-only
fixture drift.

## Non-goals for C5a

- No changes to `emit_import_body` / `emit_import_body_mem` (C5b).
- No changes to `emit_transpile_instantiate` / cross-scope
  trampoline (C6).
- No `_bridgeEndpoint` (C6).
- No CanonOptions integration for callback/post-return discovery
  (deferred; runtime probe suffices at C5a).
- No end-to-end runtime harness (fixtures 40-44 remain shape-only
  at C5a; wasmtime round-trip lands at C8).
- No CLI `--async-abi` (C7).
- No `.d.ts` regeneration.
- No changes to `validate_no_future_stream_in_aggregates`.

## Diff-count sanity table (cumulative, per parent §M10)

| File | Lines changed | Kind |
|---|---|---|
| `src/emit/js.rs` | ~100 | +80 for `emit_async_export_body`; ~15 for scheduler binding + `$scheduler` exposure; ~5 for Implementer mirror |
| `src/marshal.rs` | ~30 | `_makeScheduler` factory + `drain()` method on `Scheduler` |
| `src/emit/mod.rs` | ~60 | 4 Layer-1 shape tests |
| `docs/design-async-phase-c5a-*.md` | new file, ~350 | this document |
| `tests/expected/40-*/w.mjs` | +35-45 | async fixture re-bless |
| `tests/expected/41-*/w.mjs` | +35-45 | async fixture re-bless |
| `tests/expected/42-*/w.mjs` | +35-45 | async fixture re-bless |
| `tests/expected/43-*/w.mjs` | +35-45 | async fixture re-bless |
| `tests/expected/44-*/w.mjs` | +35-45 | async fixture re-bless |
| All other `tests/expected/**` | **0** | sync-only invariant |

Total: ~575 lines added, ~5 lines removed, single-commit-per-step
sequence gives 7 commits (Steps 1-7). Header line addition (Step 1)
can be folded into Step 3 if it produces a trivially-small commit;
leave that to the impl agent's judgement.

## Post-C5a state

- Fixtures 40-44 emit the final export shape; imports still emit
  legacy `_lowerFuture` / `_lowerStream` (C5b).
- `_exports.$scheduler` is a `Scheduler` instance; `.drain()` on it
  returns a Promise resolving when every task the scheduler owns
  has task-returned.
- Consumer + Implementer roles use the scheduler surface.
- Transpile role unchanged (per-instance scheduler map + cross-
  scope bridge lands at C6).
- Sync-only invariant: byte-identical.
- Test tallies expected post-C5a:
  - Default: **236/236** (+4 new Layer-1 shape tests from Step 6)
  - `--features asyncify`: **256/256** (+4 same)
  - Snapshots: **58/58** (5 async fixtures re-blessed; 0 sync drift)

## Pre-release cut point

Per parent §"Release / semver" and C4 distilled design's post-cut
note, the `0.1.0-p3.1` pre-release tag was originally slated for
C4 tip; shifted to C5a tip because C4 only delivers the endpoint
surface with no wrapper-observable behaviour. C5a is the first
milestone where a caller can `await inst.doWork()` and observe the
scheduler-driven promise-timing semantics (even if the underlying
wasm call is not yet runtime-coherent with the import side).

Tagging is a separate commit outside the design-work stream; land
C5a first, then cut `0.1.0-p3.1` off the C5a merge commit.
