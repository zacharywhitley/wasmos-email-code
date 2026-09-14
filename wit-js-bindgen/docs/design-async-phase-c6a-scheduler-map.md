# Phase C — C6a per-instance scheduler map + transpile-role plumbing (distilled)

Scope-focused excerpt from `docs/design-async-phase-c.md` for the C6a PR.
Cross-links back to the parent doc where amendments live.

## Summary

Introduce a **per-instance `_schedulers` map** (`Map<instance, Scheduler>`)
plus a `_lookupScheduler(instance)` helper, and refactor the two existing
scheduler-binding sites (Consumer `emit_instantiate`, Implementer
`emit_create_import_bag`) so each `_makeScheduler(...)` call *also*
registers itself in the map. In parallel, extend the Transpile role
(`emit_transpile_instantiate`) to walk `_instances[]` after
`emit_scope_primary_registry` and populate `_schedulers` — one scheduler
per non-null core instance, memory/realloc sourced from the per-scope
primary registry. C6a is the **substrate** for C6b (async intrinsics
routed through the map), C6c (sync-arrow calling convention +
`_packSubtaskResult`), and C6d (cross-scope `_bridgeEndpoint` +
composed-async fixture). Additive-safe: single-instance fixtures stay
byte-identical because the local `_scheduler` alias binding is retained
and every existing wrapper call site continues to read `_scheduler.X()`.

## Scope filter (READ FIRST)

C6a is **infrastructure only** — new emissions gated on
`ctx.async_surface_seen`, no wrapper call-site text changes for
existing single-instance fixtures. IN scope:

- New module-scope helper `_lookupScheduler(schedulers, instance)`
  emitted into `JS_P3_SCHEDULER` next to `_makeScheduler` (both remain
  the *only* factory/lookup surface — no Scheduler constructor
  signature change).
- New `const _schedulers = new Map();` binding in each
  `instantiate()` body (Consumer) and each `createImportBag(...)`
  body (Implementer), with a single `_schedulers.set(_instance,
  _scheduler)` (Consumer) / `_schedulers.set(_mp, _scheduler)`
  (Implementer, keyed on `_mp` since there is no instance handle
  at bag-build time).
- New per-instance loop in `emit_transpile_instantiate` after
  `emit_scope_primary_registry` (L5234) that (a) builds
  `_schedulers` Map, (b) constructs a `_scheduler` local alias for
  the primary core instance (so top-level wrapper text remains
  `_scheduler.X()`), gated on `ctx.async_surface_seen`.
- `_lookupScheduler` bound as a local closure inside each
  `instantiate()` body so async intrinsics landing at C6b have a
  named lookup surface to call.
- 4-5 new Layer-1 tests (`p3_c6a_*` block in `src/emit/mod.rs`).

OUT of scope — fence explicitly:

- **Async intrinsics wiring** (`task.return`, `task.wait`,
  `waitable-set.new`, `waitable-set.wait`, `waitable-set.poll`,
  `backpressure.inc`, `backpressure.dec`, `subtask.drop`,
  `subtask.cancel`, `context.get`, `context.set`, `thread.yield`,
  `future.read`, `future.write`, `future.cancel-*`, `future.drop-*`,
  `stream.read`, `stream.write`, `stream.cancel-*`, `stream.drop-*`,
  `error-context.new`, `error-context.debug-message`,
  `error-context.drop`) routed through `_lookupScheduler(instance).X()`
  — that is **C6b**. C6a defines `_lookupScheduler` but no caller
  references it yet.
- **Sync-arrow calling convention** for async imports —
  `SUBTASK_STARTING` / `SUBTASK_RETURNED` / `SUBTASK_CANCELLED`
  constants, `_packSubtaskResult`, `beginHostImportSubtask` on
  `class Scheduler`, and the emit-side swap of `emit_import_body_mem`
  from `async (...args) => { return _scheduler.futureNewFromPromise(...); }`
  to `(...args) => { const [h, t] = _scheduler.beginHostImportSubtask(...);
  ...; return _packSubtaskResult(SUBTASK_STARTING, h); };` — that is
  **C6c**.
- **`futureAbort` with distinct error codes** — the C5b bridge
  swallows errors as `CLOSED` in the catch arm; distinct error
  codes + `_scheduler.futureAbort(writeHandle, e)` land at **C6c**
  alongside the sync-arrow shape (both require the guest to observe
  a subtask status, which the async-arrow shape doesn't propagate).
- **Cross-scope trampoline `_bridgeEndpoint`** for
  future/stream/error-context handles crossing component boundaries
  (`emit_cross_scope_trampoline_body` at `src/emit/transpile.rs:8686+`)
  — that is **C6d**. C6a's per-instance map is the *precondition*
  for the bridge (bridge waitable installs on `_schedulers.get(dst)`
  after reading `_schedulers.get(src).endpointFor(srcHandle)`); no
  emit change to the trampoline itself at C6a.
- **Composed-async fixture** (a WIT with adopts + async surface,
  exercising the transpile-role `_schedulers` map for a shape
  beyond single-instance) — **C6d**. C6a's transpile emission is
  additive; no existing fixture surfaces `ctx.async_surface_seen ==
  true` inside `emit_transpile_instantiate` today, so the new code
  emits but is not exercised by any snapshot at C6a.
- **`elemDesc.elemLower` signature unification** (the value → memory
  vs ptr → ptr closure signature inconsistency C5b's Step 3 flagged
  in `src/emit/js.rs:element_descriptor_pair`) — that is C6b/C6c
  work when the intrinsics that consume `elemLift` / `elemLower` are
  wired end-to-end. C6a intentionally does not touch the pair.
- No `.d.ts` changes. No wire-shape changes. No changes to
  `_makeScheduler` beyond taking `instance` as its first argument
  (already does). No changes to `class Scheduler`'s constructor
  signature. No CLI `--async-abi` (C7). No wasmtime round-trip
  fixtures (C8).
- Sync-only invariant: **byte-identical for every non-40-44
  fixture**. The gate discipline is inherited unchanged from C1
  onward.

## Baseline

- Baseline: `main` at tip `4abf80c merge(async): Phase C C5b async-
  lower emit (consumer + implementer)`.
- Depends on: C1 (`JS_P3_WAITABLES`), C2 (CanonOptions extensions +
  `CanonFunctionWiring::AsyncIntrinsic`), C3 (`JS_P3_SCHEDULER` with
  `Task` / `Waitable` / `WaitableSet` / `Scheduler` +
  `callAsyncExport`), C4 (endpoint methods + endpoint tables), C5a
  (`_makeScheduler` factory + `Scheduler.drain()` + scheduler binding
  in `emit_instantiate` + `$scheduler` exposure), C5b
  (`futureNewFromPromise` / `streamNewFromAsyncIterable` /
  `errorContextFromValue` bridge methods + `lower_flat_scalar_return`
  gated swap).
- All six landed on main.

## Design deviations from parent doc

1. **Map keyed by instance object, not by global CI index.** Parent
   §5 "Transpile role" (L1655-L1667) shows
   `const _schedulers = new Array(_instances.length); for (let i = 0;
   i < _instances.length; i++) { ... _schedulers[i] = _makeScheduler(
   inst, {...}); }` — indexed by global CI. Distilled C6a uses
   `Map<instance, Scheduler>` keyed by the instance object itself
   (Consumer: `_instance`; Transpile: `_instances[i]`; Implementer:
   `_mp` as a stand-in since there's no `_instance` at
   bag-build time). Rationale: (a) `_lookupScheduler(instance)` has
   one signature across all three roles; (b) Consumer's
   `_exports._instance` lookup gives you the object, not an index,
   so async intrinsics landing at C6b can pass `_instance` directly
   without a reverse index table; (c) Map's `.get(x)` returns
   `undefined` for a missing key which composes with the `?? _scheduler`
   fallback for the single-instance case. Parent's array shape can
   still be recovered as `[..._schedulers.values()]` if needed; no
   loss of expressive power.
   *Covered later:* C6b + C6d consume `_lookupScheduler(instance)`
   directly; no follow-up needed.

2. **Local `_scheduler` alias binding preserved.** Every existing
   wrapper call site in a **single-instance shape** continues to read
   `_scheduler.callAsyncExport(...)` / `_scheduler.
   futureNewFromPromise(...)` etc. C6a does not rewrite any of the
   ~5 call-site strings the C5a/C5b commits produced (`src/emit/js.
   rs:1899`, `1910`, `1918`, `2205`, `2212`, `2219`). The
   registration into `_schedulers` happens *alongside* the existing
   `const _scheduler = _makeScheduler(...)` binding, not in place of
   it. Alternative Option A (rewrite every site to
   `_lookupScheduler(_instance).X()`) was considered and rejected
   below (§"Design choice — Option A vs Option B"). Consequence:
   **zero fixture re-bless expected for wrapper text**; the map
   binding does add 2 lines per async fixture — that is the only
   diff (see §"Fixture re-bless clause").

3. **Transpile-role emission is additive-only at C6a.** Parent §5
   folds the transpile-role scheduler map into "C6" as a single PR.
   Distilled C6a emits the map into `emit_transpile_instantiate`
   *even though no composed-async fixture exists yet* — the code path
   is unreachable at snapshot time (there is no async-surface adopts
   fixture in `tests/expected/`, verified 2026-08-20). Rationale:
   landing the emit skeleton in the substrate PR (C6a) means C6d's
   composed-async fixture bless is a *fixture add + snapshot bless*,
   not a *fixture add + snapshot bless + emit-code change* — smaller
   diff at C6d, and the transpile emission is exercised by Layer-1
   test `p3_c6a_transpile_scheduler_map_emitted_for_composed_async_shape`
   (§Step 5) which drives the emitter directly.
   *Covered later:* C6d adds `tests/expected/45-composed-async/` (or
   equivalent) and re-blesses.

4. **`_lookupScheduler` is a module-scope function (in
   `JS_P3_SCHEDULER`), not an `instantiate()`-local closure.**
   Parent doesn't specify placement. Distilled C6a puts
   `_lookupScheduler` in `JS_P3_SCHEDULER` right next to
   `_makeScheduler` because (a) both are stateless helpers over the
   Scheduler class, (b) the emitted `.mjs` already shares
   `_makeScheduler` between Consumer and Implementer bodies via the
   prelude, (c) putting the lookup surface in a shared location means
   `_bridgeEndpoint` (C6d) can call it from `JS_P3_WAITABLES` without
   a forward reference. Signature: `_lookupScheduler(schedulers,
   instance)` — takes the map as an argument so the helper stays
   pure. Fallback to `null` when the key is missing; wrappers do the
   `?? _scheduler` alias-fallback locally if they want it.
   *Covered later:* C6b callers pass `(_schedulers, someInstance)`.

5. **No `_scopeForInstance` reverse-lookup added at C6a.** Parent §5
   references `_scopeMem[_scopeForInstance[i]]` (L1660). That reverse
   map (`global_ci → scope_key`) does not exist in
   `src/emit/transpile.rs` today. C6a computes memory/realloc for
   each instance by walking `scope_primaries` (the
   `HashMap<Vec<u32>, ScopePrimary>` computed at L5220 by
   `detect_scope_primaries`) and emitting `_scopeMem[<scope_key>]` /
   `_scopeRealloc[<scope_key>]` references directly per instance —
   effectively inlining the reverse lookup at emit time. This
   removes the need to add a runtime reverse-lookup table.
   *Covered later:* if C6b's async intrinsics need runtime scope
   resolution for indirect instance-handle → scope mapping, add the
   reverse table at C6b; C6a doesn't need it.

6. **Implementer role uses `_mp` as the map key.** There is no
   `_instance` at `createImportBag(impls, memoryProvider)` build time
   — the wasm instance materialises after the caller passes the bag
   to `WebAssembly.instantiate`. Keying by `_mp` (the memoryProvider
   object) is the only stable identity available. When the eventual
   `_instance` is materialised by the caller, they can call
   `_lookupScheduler(exportedSchedulers, _mp)` on the returned bag
   metadata. This means the Implementer emit shape is:
   `const _schedulers = new Map(); _schedulers.set(_mp, _scheduler);`
   Same additive-safe pattern; sync-only Implementer fixtures still
   don't emit either line (gated on `ctx.async_surface_seen`).
   *Covered later:* C6c's `beginHostImportSubtask` on the Implementer
   side may need to expose `_schedulers` on the returned bag — add
   there.

## Anchors on main (verify with `rg -n`)

- `fn emit_instantiate` (Consumer scheduler binding site) —
  `src/emit/js.rs:1004-1012` (post-C5a: `if ctx.async_surface_seen
  { const _scheduler = _makeScheduler(_instance, {...}); }`).
- `fn emit_create_import_bag` (Implementer scheduler binding
  site) — `src/emit/js.rs:1261-1269` (post-C5a: `if
  ctx.async_surface_seen { const _scheduler = _mp.scheduler ??
  _makeScheduler(null, {...}); }`).
- `fn lower_flat_scalar_return` (C5b import-wrapper call sites,
  **untouched at C6a**) — `src/emit/js.rs:1880-1927`.
- `fn emit_async_export_body` (C5a export-wrapper call sites,
  **untouched at C6a**) — `src/emit/js.rs:2199-2223`.
- `fn emit_transpile_instantiate` — `src/emit/transpile.rs:5003`.
- `emit_scope_primary_registry` call site (target for post-primary
  scheduler-map emission) — `src/emit/transpile.rs:5234`.
- `_memory` / `_realloc` assignment site (before which the transpile
  map can't reference them for the primary) —
  `src/emit/transpile.rs:5240-5272`.
- `emit_root_scope_alias` (marks the end of the pre-body wiring
  section) — `src/emit/transpile.rs:5317`.
- `class Scheduler` opening — `src/marshal.rs:1156`.
- `Scheduler.drain()` (C5a) — `src/marshal.rs:1574`.
- `_makeScheduler` factory (C5a) — `src/marshal.rs:1716`.
- End of `JS_P3_SCHEDULER` `const` (`"#;`) —
  `src/marshal.rs:1737` (target for `_lookupScheduler` insertion,
  right after `_makeScheduler`).
- Layer-1 test insertion point — `src/emit/mod.rs:~1710` (after
  the C5b `p3_c5b_scheduler_bridge_methods_defined_in_prelude_for_fixture_40`
  test at L1685).
- Existing pattern to follow: `p3_c5a_scheduler_binding_emitted_for_fixture_40_shape`
  at `src/emit/mod.rs:1501`.

## Design choice — Option A vs Option B

**Option A** — rewrite every existing wrapper call site to
`_lookupScheduler(_schedulers, _instance).X()`. Advantages: single
resolution invariant (every call goes through the lookup); no ambient
`_scheduler` alias to reason about; matches the eventual C6b/C6c
shape 1:1 (those phases will need the lookup for async intrinsics
that receive `instance` from the guest wire). Disadvantages: every
fixture 40-44 re-blesses (~6 line changes per fixture per wrapper);
adds `_schedulers` as an implicit closure arg to every wrap-site.

**Option B (RECOMMENDED)** — keep the local `_scheduler` alias
binding; add `_schedulers` map + `_schedulers.set(_instance,
_scheduler)` alongside; emit `_lookupScheduler` in the prelude but do
not call it from any existing wrapper. Advantages: **zero wrapper
re-bless expected** (identical wrapper text for single-instance
shape); matches the "byte-identical" invariant the C-series has held
since C3; smaller Layer-1 test surface (asserts additions, not
substitutions). Disadvantages: two ways to reach the scheduler
coexist temporarily (ambient alias for existing sites; explicit
lookup for C6b/C6c sites) — but that's the same discipline C4 used
(legacy `_futureTable` beside scheduler endpoint tables), so
reviewers already know the pattern.

**Chosen: Option B.** Rationale: preserves the byte-identical
invariant absolutely, keeps C6a mechanically minimal, and the ambient
alias falls out naturally at C6d if a composed-async fixture forces
per-scope aliasing (each scope emits its own `const _scheduler =
_schedulers.get(_instances[primary_of_scope]);` binding local to the
scope's emission block; wrapper text within the scope stays
`_scheduler.X()`).

## Step-by-step plan

### Step 1 — `_lookupScheduler` helper + module-scope Map affordance in `JS_P3_SCHEDULER`

**File:** `src/marshal.rs`
**Anchor:** end of `JS_P3_SCHEDULER` const, right after
`_makeScheduler` (L1716-1736), before the closing `"#;` at L1737.

Add:

```js
// -----------------------------------------------------------------
// Phase C C6a — per-instance scheduler lookup.
//
// Consumer + Transpile bodies build a `Map<instance, Scheduler>` and
// populate it as they construct schedulers. Wrappers landing at C6b
// (async intrinsics that receive a guest instance handle) call
// `_lookupScheduler(schedulers, instance)` to resolve the right
// scheduler for the operation. At C6a nothing calls the helper yet
// — it is emitted so the C6b PR is a pure "wire it in" change with
// no new prelude additions.
//
// Returns `null` on miss so callers can `?? _scheduler` back to the
// ambient alias when a single-instance shape guarantees there's only
// one scheduler in play.
// -----------------------------------------------------------------
function _lookupScheduler(schedulers, instance) {
    return (schedulers && instance) ? (schedulers.get(instance) ?? null) : null;
}
```

Sync-only fixtures: no change (JS_P3_SCHEDULER stays gated on
`ctx.async_surface_seen`).
Async fixtures 40-44: **+~14 lines of prelude** (comment + helper).

**Estimated diff:** ~14 lines JS in `marshal.rs`.

### Step 2 — Consumer: `_schedulers` Map binding

**File:** `src/emit/js.rs`
**Anchor:** `fn emit_instantiate` at the existing C5a scheduler
binding block, `src/emit/js.rs:1004-1012`.

Extend the existing block:

Before (post-C5a):
```rust
if ctx.async_surface_seen {
    writeln!(out, "    const _scheduler = _makeScheduler(_instance, {{")?;
    writeln!(out, "        memory: _memory,")?;
    writeln!(out, "        realloc: _realloc,")?;
    writeln!(out, "    }});")?;
}
```

After (C6a):
```rust
if ctx.async_surface_seen {
    writeln!(out, "    const _scheduler = _makeScheduler(_instance, {{")?;
    writeln!(out, "        memory: _memory,")?;
    writeln!(out, "        realloc: _realloc,")?;
    writeln!(out, "    }});")?;
    // Phase C C6a — per-instance scheduler map. Substrate for C6b
    // (async intrinsics routed by instance handle) and C6d (cross-
    // scope bridge waitable). For a single-instance shape the map
    // has exactly one entry and the ambient `_scheduler` alias
    // above is byte-identical to `_lookupScheduler(_schedulers,
    // _instance)`. See docs/design-async-phase-c6a-scheduler-map.md
    // §Step 2.
    writeln!(out, "    const _schedulers = new Map();")?;
    writeln!(out, "    _schedulers.set(_instance, _scheduler);")?;
}
```

Fixture 40 shape delta — insertion of two lines between the existing
`_scheduler = _makeScheduler(...)` block (L1328-1331 in current
fixture) and the following `const _exports = {};` (L1332):

```js
    const _scheduler = _makeScheduler(_instance, {
        memory: _memory,
        realloc: _realloc,
    });
    const _schedulers = new Map();          // NEW
    _schedulers.set(_instance, _scheduler); // NEW
    const _exports = {};
```

**Estimated diff:** ~10 lines Rust in `js.rs`; +2 lines JS per async
fixture. Fixtures **do re-bless** for the +2 lines (this is one of
two exceptions to the byte-identical invariant; documented under
§"Fixture re-bless clause" below).

### Step 3 — Implementer: mirror in `emit_create_import_bag`

**File:** `src/emit/js.rs`
**Anchor:** existing C5a scheduler binding, `src/emit/js.rs:1261-1269`.

Extend the existing block:

Before (post-C5a):
```rust
if ctx.async_surface_seen {
    writeln!(out, "    const _scheduler = _mp.scheduler ?? _makeScheduler(null, {{")?;
    writeln!(out, "        memory: _mp.memory(),")?;
    writeln!(out, "        realloc: _mp.realloc,")?;
    writeln!(out, "    }});")?;
}
```

After (C6a):
```rust
if ctx.async_surface_seen {
    writeln!(out, "    const _scheduler = _mp.scheduler ?? _makeScheduler(null, {{")?;
    writeln!(out, "        memory: _mp.memory(),")?;
    writeln!(out, "        realloc: _mp.realloc,")?;
    writeln!(out, "    }});")?;
    // Phase C C6a — per-instance scheduler map. Keyed on `_mp`
    // (memoryProvider) since there is no wasm instance at bag-build
    // time; the caller's driver code re-keys against the eventual
    // `_instance` after `WebAssembly.instantiate` returns (see C6c
    // design for the impl-side hand-off shape).
    writeln!(out, "    const _schedulers = new Map();")?;
    writeln!(out, "    _schedulers.set(_mp, _scheduler);")?;
}
```

Verify: no async fixture in `tests/expected/70-impl-*` today (all
three impl fixtures are sync-only), so this branch never fires under
`BLESS`; the change is exercised by the Layer-1 test
`p3_c6a_impl_scheduler_map_binding_emitted_for_async_shape` (§Step 5).

**Estimated diff:** ~10 lines Rust in `js.rs`; 0 lines fixture diff
(no async impl fixture on main).

### Step 4 — Transpile: per-instance scheduler map population

**File:** `src/emit/transpile.rs`
**Anchor:** `fn emit_transpile_instantiate` — insert **after**
`emit_scope_primary_registry(&scope_primaries, out)?;` at
`src/emit/transpile.rs:5234` and **after** the primary
`_memory`/`_realloc` assignments at L5240-5272 (so the primary alias
can reference `_memory` / `_realloc` for the top-level scope).

Add — gated on `ctx.async_surface_seen`:

```rust
if ctx.async_surface_seen {
    writeln!(out)?;
    writeln!(
        out,
        "    // Phase C C6a — per-instance scheduler map. One \
         `Scheduler` per non-null core-instance; memory/realloc \
         sourced from the per-scope primary registry emitted above. \
         See docs/design-async-phase-c6a-scheduler-map.md §Step 4."
    )?;
    writeln!(out, "    const _schedulers = new Map();")?;
    // Walk scope_primaries deterministically (same sort order as
    // emit_scope_primary_registry — length then lex) and emit one
    // _makeScheduler + _schedulers.set(...) per scope's primary
    // instance. For scopes that hold multiple core instances, only
    // the primary gets a scheduler at C6a; secondary instances (rare
    // — from-exports bags) fold into the primary's scheduler.
    let mut keys: Vec<&Vec<u32>> = scope_primaries.keys().collect();
    keys.sort_by(|a, b| a.len().cmp(&b.len()).then_with(|| a.cmp(b)));
    for scope_path in keys {
        let prim = &scope_primaries[scope_path];
        let key = scope_key_str(scope_path);
        writeln!(
            out,
            "    _schedulers.set(_instances[{g}], _makeScheduler(\
             _instances[{g}], {{ memory: _scopeMem[{k}], realloc: \
             _scopeRealloc[{k}] }}));",
            g = prim.global_ci,
            k = js_string(&key)
        )?;
    }
    // Primary alias — every top-level wrapper text in
    // emit_transpile_instantiate below reads `_scheduler.X()`
    // (unchanged from C5a/C5b); resolve the ambient alias to the
    // primary instance's scheduler so the wrapper text stays
    // byte-identical for the single-instance shape (all current
    // transpile fixtures on main).
    writeln!(
        out,
        "    const _scheduler = _schedulers.get(_instances[{primary_global_idx}]);"
    )?;
}
```

Note: `primary_global_idx` is already computed at L5237-5238 by
`detect_primary(ctx, tree, wiring)?`; reuse the existing local.

Sync-only transpile fixtures (all of `60-*` / `61-*` / `62-*` /
`63-*` today): no change. No async transpile fixture exists on main,
so the new code emits into zero snapshots at C6a; it is exercised
only by Layer-1 test `p3_c6a_transpile_scheduler_map_emitted_for_async_composed_shape`.

**Estimated diff:** ~30 lines Rust in `transpile.rs`; 0 lines
snapshot diff (no async composed fixture on main).

### Step 5 — Layer-1 tests

**File:** `src/emit/mod.rs`
**Anchor:** end of the C5b block at `src/emit/mod.rs:~1710` (after
`p3_c5b_scheduler_bridge_methods_defined_in_prelude_for_fixture_40`).

Add 5 tests following the C5a/C5b pattern:

```rust
#[test]
fn p3_c6a_lookup_scheduler_helper_emitted_for_fixture_40() {
    // JS_P3_SCHEDULER must contain _lookupScheduler for async surfaces.
    let js = emit_js(
        r#"
            package local:demo;
            world w {
                export do-work: async func() -> future<u32>;
                import produce: async func() -> future<u32>;
            }
        "#,
        "w",
    );
    assert!(
        js.contains("function _lookupScheduler(schedulers, instance)"),
        "expected _lookupScheduler helper in prelude, got:\n{js}"
    );
}

#[test]
fn p3_c6a_lookup_scheduler_absent_for_sync_fixture_03_shape() {
    let js = emit_js(
        r#"
            package local:demo;
            world w {
                export log: func(msg: string);
            }
        "#,
        "w",
    );
    assert!(
        !js.contains("_lookupScheduler"),
        "sync-only fixture must not emit _lookupScheduler, got:\n{js}"
    );
    assert!(
        !js.contains("_schedulers"),
        "sync-only fixture must not emit _schedulers map, got:\n{js}"
    );
}

#[test]
fn p3_c6a_consumer_scheduler_map_populated_for_fixture_40_shape() {
    // instantiate() must build the map and register _instance
    // alongside the existing C5a _scheduler binding.
    let js = emit_js(
        r#"
            package local:demo;
            world w {
                export do-work: async func() -> future<u32>;
                import produce: async func() -> future<u32>;
            }
        "#,
        "w",
    );
    assert!(
        js.contains("const _schedulers = new Map();"),
        "expected _schedulers map binding, got:\n{js}"
    );
    assert!(
        js.contains("_schedulers.set(_instance, _scheduler);"),
        "expected _schedulers registration, got:\n{js}"
    );
    // Existing C5a wrapper text is byte-identical — no rewrite.
    assert!(
        js.contains("_scheduler.callAsyncExport(_instance.exports[\"do-work\"]"),
        "wrapper must still call _scheduler.callAsyncExport (Option B), got:\n{js}"
    );
}

#[test]
fn p3_c6a_impl_scheduler_map_binding_emitted_for_async_shape() {
    // createImportBag(...) mirror — keyed on _mp since there's no
    // wasm instance at bag-build time.
    let js = emit_impl_js(
        r#"
            package local:demo;
            world w {
                import produce: async func() -> future<u32>;
            }
        "#,
        "w",
    );
    assert!(
        js.contains("const _schedulers = new Map();"),
        "expected _schedulers in impl bag, got:\n{js}"
    );
    assert!(
        js.contains("_schedulers.set(_mp, _scheduler);"),
        "expected impl registration keyed on _mp, got:\n{js}"
    );
}

#[test]
fn p3_c6a_transpile_scheduler_map_emitted_for_async_composed_shape() {
    // Drive emit_transpile_instantiate directly with a two-scope
    // async surface (no fixture on main; landed at C6d). This test
    // proves the transpile-role emit path is exercised at C6a.
    let mjs = emit_transpile_for_composed_async_wit();  // helper below
    assert!(
        mjs.contains("const _schedulers = new Map();"),
        "expected transpile _schedulers binding, got:\n{mjs}"
    );
    assert!(
        mjs.contains("_makeScheduler(_instances["),
        "expected per-instance _makeScheduler call, got:\n{mjs}"
    );
    assert!(
        mjs.contains("_schedulers.set(_instances["),
        "expected transpile _schedulers.set with _instances key, got:\n{mjs}"
    );
    assert!(
        mjs.contains("const _scheduler = _schedulers.get(_instances["),
        "expected primary alias binding, got:\n{mjs}"
    );
}
```

Use `emit_js` / `emit_impl_js` helpers already present at
`src/emit/mod.rs` (used by C5a/C5b tests at L1501-1710). If
`emit_impl_js` doesn't exist under that name, match the existing
Implementer test helper's actual name. For
`emit_transpile_for_composed_async_wit`, add a small helper next to
the other emit-drivers if none is available; may reuse an existing
composed-fixture WIT string from the `9X-jspi-dual` test if that
fixture already exercises `emit_transpile_instantiate` — verify by
grep on `mod.rs`. **If no existing transpile-driver helper is
present in `mod.rs`, this test may be deferred to C6d when a
composed-async fixture is added; document the deferral in
`steps_deferred`.**

**Estimated diff:** ~85 lines Rust in `mod.rs`.

### Step 6 — Re-bless fixtures 40-44 (minimal)

Run `BLESS=1 cargo test --test snapshots` for the 5 async fixtures
and verify by inspection each fixture's diff is scoped to:

- **+~14 lines** in the prelude for the `_lookupScheduler` helper
  (all 5 async fixtures).
- **+2 lines** in each `instantiate()` body for `const _schedulers
  = new Map(); _schedulers.set(_instance, _scheduler);` (all 5
  async fixtures).
- **Zero changes** to any wrapper call-site text.
- **Zero changes** in fixtures 70-72 (sync-only Implementer).
- **Zero changes** in fixtures 60-63 (sync-only Transpile).
- **Zero changes** in fixtures 03-35, 50-53, 80-81, 9X-* (sync-only
  Consumer / composed).

**Critical:** run the full `cargo test --test snapshots` afterward
and confirm every non-40-44 fixture stays byte-identical. If any
sync-only fixture drifts, the `ctx.async_surface_seen` gate is
placed wrong; back out and re-check §Step 1-4 gates.

**Estimated diff (per fixture, 5 fixtures):** ~16 lines of `.mjs`
additions each. Zero `.d.ts` changes. Zero sync-only fixture drift.

## Fixture 40 target transformation

**Before (main tip, C5b landed):** `tests/expected/40-future-scalar/w.mjs:1275-1339`

```js
function _makeScheduler(instance, opts) { ... }
// (no _lookupScheduler yet)

export async function instantiate(module, imports = {}, extraImports = {}) {
    // ... _wasmImports setup ...
    const _instance_ = await WebAssembly.instantiate(module, _wasmImports);
    _instance = _instance_;
    _memory = _instance.exports.memory;
    _realloc = _instance.exports.cabi_realloc || _instance.exports.realloc;
    const _scheduler = _makeScheduler(_instance, {
        memory: _memory,
        realloc: _realloc,
    });
    const _exports = {};
    _exports["do-work"] = async (...args) => {
        return _scheduler.callAsyncExport(_instance.exports["do-work"], [], (values) => _liftFuture(values[0]));
    };
    // ...
}
```

**After (C6a):** two lines added between the `_scheduler` binding
and `const _exports = {};`; helper defined in prelude. Wrapper text
identical.

```js
function _makeScheduler(instance, opts) { ... }

// Phase C C6a — per-instance scheduler lookup. [comment block]
function _lookupScheduler(schedulers, instance) {
    return (schedulers && instance) ? (schedulers.get(instance) ?? null) : null;
}

export async function instantiate(module, imports = {}, extraImports = {}) {
    // ... _wasmImports setup ...
    const _instance_ = await WebAssembly.instantiate(module, _wasmImports);
    _instance = _instance_;
    _memory = _instance.exports.memory;
    _realloc = _instance.exports.cabi_realloc || _instance.exports.realloc;
    const _scheduler = _makeScheduler(_instance, {
        memory: _memory,
        realloc: _realloc,
    });
    const _schedulers = new Map();                    // NEW
    _schedulers.set(_instance, _scheduler);           // NEW
    const _exports = {};
    _exports["do-work"] = async (...args) => {
        return _scheduler.callAsyncExport(_instance.exports["do-work"], [], (values) => _liftFuture(values[0]));  // UNCHANGED
    };
    // ...
}
```

## Sync-only invariant preservation clause

Every emission introduced by C6a is guarded by
`ctx.async_surface_seen`. The gate is inherited unchanged from C1
(prelude gate), C3 (`JS_P3_SCHEDULER` gate), C4 (endpoint methods
gate), C5a (scheduler binding + `$scheduler` exposure gate), and C5b
(bridge methods + import-side swap gate). No existing gate is
touched or widened. Every sync-only fixture on the current tip
(`03-string-in` through `9X-jspi-dual`, excluding `40-*` through
`44-*`) must stay byte-identical after C6a lands; the diff-count
sanity table below marks the ~50 sync-only fixtures as **0**. If any
sync-only fixture drifts, the `BLESS`ing MUST be rolled back and the
gate discipline re-verified.

**Fixture re-bless clause (documented exception):** fixtures 40-44
DO re-bless in C6a — a strict reading of "byte-identical" fails at
those fixtures because the emitted map lines
(`const _schedulers = new Map();` + `_schedulers.set(_instance,
_scheduler);`) and the prelude helper (`function _lookupScheduler(...)
{...}`) are genuinely additive lines. This mirrors the C4/C5a/C5b
pattern: byte-identical for sync-only, additive re-bless for async.
Zero wrapper-text re-bless is the load-bearing invariant here (the
"Option B" outcome).

## Diff-count sanity table (cumulative, per parent §M10)

| File | Lines changed | Kind |
|---|---|---|
| `src/marshal.rs` | ~14 | `_lookupScheduler` helper in `JS_P3_SCHEDULER` |
| `src/emit/js.rs` | ~20 | +10 Consumer (Map + set), +10 Implementer (Map + set) |
| `src/emit/transpile.rs` | ~30 | per-instance loop + primary alias in `emit_transpile_instantiate` |
| `src/emit/mod.rs` | ~85 | 5 Layer-1 shape tests |
| `docs/design-async-phase-c6a-*.md` | new file, ~470 | this document |
| `tests/expected/40-*/w.mjs` | +16 | prelude helper (~14) + map lines (~2) |
| `tests/expected/41-*/w.mjs` | +16 | same |
| `tests/expected/42-*/w.mjs` | +16 | same |
| `tests/expected/43-*/w.mjs` | +16 | same |
| `tests/expected/44-*/w.mjs` | +16 | same |
| All other `tests/expected/**` | **0** | sync-only invariant |

Total: ~230 lines added (excluding doc), ~0 lines removed. Six
commits recommended (Steps 1-6). Test tally expected post-C6a:

- Default: **245/245** (+5 new Layer-1 shape tests from Step 5)
- `--features asyncify`: **265/265** (+5 same)
- Snapshots: **58/58** (5 async fixtures re-blessed; 0 sync drift)

## Test plan

1. `cargo test --test snapshots` (no `BLESS`) — **before** Step 6:
   expect exactly 5 diffs (fixtures 40-44), all matching the
   §"Fixture 40 target transformation" shape. Zero diffs elsewhere.
2. `BLESS=1 cargo test --test snapshots` — re-bless the 5 async
   fixtures.
3. `cargo test --test snapshots` — clean pass.
4. `cargo test` (unit + integration) — expect 245/245 including the
   5 new `p3_c6a_*` tests from Step 5.
5. `cargo test --features asyncify` — expect 265/265.

## Post-C6a state

- `_schedulers` Map exists in every emitted `instantiate()` /
  `createImportBag()` body when the world's async surface is
  non-empty; every scheduler is registered against the instance
  (or `_mp`) object it belongs to.
- `_lookupScheduler(schedulers, instance)` is defined but
  unreferenced from any wrapper — landing surface for C6b.
- Consumer + Implementer + Transpile roles all populate the map
  additively; wrapper text is unchanged.
- Sync-only invariant: byte-identical (~50 fixtures).
- Composed-async shape: emit code exists but no fixture drives it;
  Layer-1 test drives directly via
  `emit_transpile_for_composed_async_wit` helper (or is deferred to
  C6d if no transpile-driver helper is available yet).

**What C6b builds on this:** the ~32 `AsyncIntrinsicKind` variants
from C2's `CanonFunctionWiring::AsyncIntrinsic` become emit-time
dispatchers. Each intrinsic receives an instance handle from the
wasm-import wire; the dispatcher resolves the right scheduler via
`_lookupScheduler(_schedulers, <instance>) ?? _scheduler` and calls
the corresponding scheduler method. Without the map substrate C6a
lands, C6b would have to introduce both the lookup surface AND the
intrinsic wire-up in a single PR — a much larger diff. C6a splits
the risk cleanly.

**What C6c builds on this:** the sync-arrow rewrite for async
imports (`_scheduler.beginHostImportSubtask` + `_packSubtaskResult`)
needs to know which scheduler owns the subtask; multi-instance
composed worlds route through `_lookupScheduler`. Same rationale as
C6b — substrate first, wire-up second.

**What C6d builds on this:** the cross-scope trampoline's
`_bridgeEndpoint` helper reads `_schedulers.get(srcInstance)` to
find the source endpoint's owning scheduler, and
`_schedulers.get(dstInstance)` to install the bridge waitable on
the destination. C6a's map is the *precondition* for the bridge
existing at all. C6d also adds the first composed-async fixture
that exercises the transpile-role code C6a lands.

## Non-goals for C6a

- No async intrinsic wire-up (C6b).
- No `beginHostImportSubtask` / `SUBTASK_*` constants /
  `_packSubtaskResult` / sync-arrow emit (C6c).
- No `futureAbort` with distinct error codes (C6c).
- No `_bridgeEndpoint` helper (C6d).
- No composed-async fixture (C6d).
- No `elemDesc.elemLower` signature unification (C6b/C6c).
- No `_scheduler` alias removal — Option A rejected in favor of
  Option B.
- No changes to `class Scheduler`, `Task`, `Waitable`, `WaitableSet`,
  `callAsyncExport`, `drain`, `futureNewFromPromise`,
  `streamNewFromAsyncIterable`, `errorContextFromValue`, or any
  C4/C5a/C5b-landed surface.
- No `.d.ts` regeneration.
- No CLI `--async-abi` (C7).
- No wasmtime round-trip harness (C8).
