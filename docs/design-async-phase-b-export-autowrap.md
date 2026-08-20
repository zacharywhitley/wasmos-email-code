# Phase B — Export auto-wrap through `_driver.invoke` (Task #16)

## Status

- **State:** design / not started
- **Owner:** TBA
- **Feeds into:** [design-async-phase-b.md](./design-async-phase-b.md) §"Runtime driver design" and §"Per-role integration"
- **Depends on:** the `_driver.invoke(exportFn)` façade that Phase B
  PR 3.5 already emits (per-instance for Consumer, per-scope for
  transpile). This design promotes that façade from an escape-hatch
  every caller has to remember to use into the default wrap on every
  suspending export.

## Summary

Every emitted `_exports[<name>]` for a role that owns the JS façade
(Consumer, transpile) is currently a bare `(...args) => (_instance.exports[<name>](...args) | 0) >>> 0` closure — it calls the raw core export directly and never routes through `_driver.invoke`, so JS callers on an Asyncify host silently drop off the unwind/rewind loop unless they know to double-wrap with `exports._driver.invoke(exports._instance.exports.<name>)` themselves. This design moves the wrap inside the emitter so `await exports.<name>(...)` Just Works on every backend, promoting the exposed `_driver` from an escape hatch into an implementation detail.

## Motivation

Concretely, today `tests/asyncify/run-consumer.mjs:80` reads:

```js
const result = await exports._driver.invoke(exports._instance.exports.call)(21);
```

The manual double-hop exists because the emitter stops at

```js
_exports["call"] = (...args) => {
    return ((_instance.exports["call"]((args[0]) | 0)) >>> 0);
};
```

(`tests/expected/9X-consumer-jspi-asyncify/simple.mjs:786-788`,
`tests/expected/9X-jspi-dual/bindings.mjs:841-843`) — a bare synchronous
trampoline that calls the raw core export and returns whatever it hands
back. On a JSPI host the raw export is a `WebAssembly.Function` whose
call synchronously suspends the fibre and the caller's `await` picks up
the resolved value transparently, so the trampoline "works" by
accident. On an Asyncify host the raw export returns a garbage sentinel
(the marshaled i32 of whatever landed on the stack when
`asyncify_start_unwind` fired), the caller's `await` resolves to that
garbage instantly, and the wasm state machine is stuck in `Unwinding`
until the next `invoke` re-enters the loop — a hang mode that survives
CI because the test harness knows to route around it.

The Phase B design already spends a full section
(§"Runtime driver design" → §"Instance binding — driver map") on
building the `_driver` façade, and PR 3.5a already exposes it on
`exports._driver`. What is missing is the emitter change to wrap
`_exports[<name>]` with `_driver.invoke(...)` at emit time so callers
can write

```js
const result = await exports.call(21);
```

without knowing the driver exists. This design specifies that change.

## Scope

### In scope

- Auto-wrap `_exports[<name>]` in `emit_instantiate`
  (`src/emit/js.rs:970-1013` — Consumer role) and
  `emit_transpile_instantiate` (`src/emit/transpile.rs:5065-5091` —
  transpile role) whenever the export is classified as "suspending"
  (see §"Deciding which exports get wrapped" below).
- The suspending-export classifier and its data source
  (per-core-instance metadata computed in the walker, matched against
  the export's owning core instance at emit time).
- `.d.ts` sidecar updates so wrapped exports advertise `Promise<T>`
  return types (`src/emit/ts.rs:305,395` already special-cases
  `Promise<T>` for `f.kind.is_async()` component-model async — extend
  the same predicate to cover suspending exports).
- Snapshot regeneration strategy for the three affected fixtures
  (`9X-consumer-jspi-asyncify`, `9X-jspi-dual`, and any Consumer/dual
  snapshot added between now and landing).
- Deprecation notes on the manual-wrap contract exposed to
  `tests/asyncify/run-consumer.mjs` and its downstream siblings.

### Out of scope

- **`Role::Implementer`.** The implementer role emits `impl.mjs` that
  is *called by* the outer host with a `memoryProvider` — it produces
  no `_exports[…]` bag of wasm exports at all (confirm:
  `tests/expected/9X-implementer-jspi-asyncify/simple.impl.mjs`
  contains no `_exports[` at all). The suspend/invoke plumbing on the
  implementer side lives in the imports the host hands us, not in
  exports we hand the host, so there is nothing to auto-wrap.
- **`Role::RuntimeGuest`.** Runtime-guest exports go through the
  external driver's `callExport(handle, name, argFrame)` byte-frame
  codec (`src/emit/runtime_guest.rs:5-20`); the whole
  `_driver.invoke` façade is a Phase C concern for that role.
- **`AsyncFallback::None`.** JSPI-only mode must stay byte-invariant.
  The current emit shape works correctly on JSPI hosts — a raw
  `WebAssembly.Function` call is transparently promising when the
  caller `await`s it — so this design gates the auto-wrap behind
  `async_fallback != AsyncFallback::None` **and** produces the
  present-day emit when the gate is off. This preserves the existing
  golden snapshots for JSPI-only fixtures verbatim.
- Runtime-cost optimizations for over-wrapping (see §"Risks").

## Deciding which exports get wrapped

Three shapes were weighed:

- **(a) Wrap ALL exports whenever `--async-imports` is non-empty and
  `async_fallback != None`.** Simplest emit change — the classifier is
  `ctx.options.async_imports.is_empty() || ctx.options.async_fallback
  == AsyncFallback::None`, and every `_exports[<name>]` in a build
  with a non-empty allow-list gets the `_driver.invoke` wrap.
  Over-wraps: exports that never call an async import pay one closure
  allocation + one microtask hop per invocation for no semantic gain.
  On the JSPI backend the extra hop is `_driver.invoke` returning
  `WebAssembly.promising(exportFn)` which is a native JSPI wrap — the
  cost is one extra `Promise` per call. On the Asyncify backend the
  `invoke` async function short-circuits on state=Normal after one
  `exportFn(...args)` call (see the loop in
  `docs/design-async-phase-b.md` §"Asyncify backend", the
  `while (getState() === State.Unwinding)` guard), so the cost is one
  `async` frame per invocation. Realistic wasm call costs (10-100 µs
  for anything doing real work) dwarf both.

- **(b) Wrap only exports that transitively reach an async-flagged
  import via the WIT call graph.** Correct — pays zero cost on
  exports that can never suspend. The walk is a
  reverse-reachability search over each core module's CFG starting
  from the imports the wiring extractor has already flagged as async
  (per Phase B §"Allow-list derivation"). Two integration risks:
  (i) the WIT-side wiring reverse-lookup does not yet exist —
  `core_import_provenance` is PR 2a work per Phase B §2.1 — and
  (ii) the actual CFG walk is a *different* piece of machinery from
  the wiring reverse-lookup: `core_import_provenance` maps core
  imports back to WIT imports, but this analysis needs
  core-export → core-function → transitively-called imports, which
  is a call-graph walk over the core module (essentially the
  computation Binaryen does internally when it computes the
  Asyncify instrumentation set from `asyncify-imports@`). We could
  read that set back from the transformed module's post-Asyncify
  export list, but that ties the classifier to a post-transform
  artifact and breaks byte-invariance for the `AsyncFallback::None`
  path.
  Indirect calls (function-table dispatch, resource drops) inflate
  the false-negative surface — if the classifier says "sync-only"
  and misses a resource-drop that reaches an async import, we
  silently emit the un-wrapped shape and hit the same hang mode
  Task #16 was supposed to eliminate. `--asyncify-ignore-indirect`
  is opt-in-only in Phase B specifically because of this class of
  bug; a classifier that has to be transitively-precise against
  indirect calls carries the same risk.

- **(c) Wrap on demand via a new WIT annotation
  (`@wit-js-bindgen(async-callable)`).** User-driven — no default
  behaviour change, no over-wrap cost, no reachability walk needed.
  Regresses the "make my async imports work" story from "flip one
  flag" to "flip one flag and annotate every export that can reach
  the flag" — the exact opposite of what auto-wrap is trying to
  fix. Also fails silently when a user forgets to annotate a
  reachable export: same hang mode Task #16 exists to eliminate.

**Recommendation: (a).** The pragmatic default — wrap ALL exports
whenever `async_fallback != None` and `--async-imports` is non-empty.
Justification:

1. The user has already opted into async by supplying
   `--async-imports` and picking a non-None fallback — the "async"
   framing of every export in the build is now the intent, not a
   surprise.
2. The per-call overhead is one native `WebAssembly.promising` wrap
   (JSPI) or one JS `async` frame that returns immediately
   (Asyncify sync-return fast path — the loop's `while
   (getState() === State.Unwinding)` guard skips the entire await
   dance when the export didn't suspend). Both are on the order of
   nanoseconds against wasm calls that are typically microseconds.
3. Option (b) requires new call-graph machinery for a category of
   bug (silent-corruption from a mis-classified indirect call) that
   Phase B has already chosen to reject as "not worth it" for the
   Asyncify allow-list itself. Applying the same reasoning to the
   export classifier keeps the two decisions coherent.
4. If (a)'s cost ever measurably hurts a real workload, (b) can
   land as an optimization behind an opt-in
   `EmitOptions::async_narrow_export_wrap` flag, using whatever
   reachability data the wiring extension is producing by then.
5. Option (c) is antithetical to the stated goal
   ("make `await exports.call(21)` Just Work"); an annotation
   requirement is a new footgun in the exact place we are trying
   to remove one.

## Emit shape

Current Consumer emit (`src/emit/js.rs:970-976`, resulting output
visible at `tests/expected/9X-consumer-jspi-asyncify/simple.mjs:786-788`):

```js
_exports["call"] = (...args) => {
    return ((_instance.exports["call"]((args[0]) | 0)) >>> 0);
};
```

Post-Task-#16 shape for the same fixture with
`async_fallback=asyncify`:

```js
_exports["call"] = _driver.invoke((...args) => {
    return ((_instance.exports["call"]((args[0]) | 0)) >>> 0);
});
```

Byte-identical output when `async_fallback == None` — the classifier's
`false` arm falls through to the current code path, so the
byte-invariance gate on §"Snapshot churn" holds by construction.

### Argument marshaling collision

The `(args[0]) | 0` int-coerce lives **inside** the closure the
driver invokes, not outside. This is important:

- On the Asyncify rewind pass the driver re-calls `exportFn(...args)`
  with the same `args` array. The closure runs its argument-lower
  code again against the same array — `(args[0]) | 0` is
  int-idempotent (double-coercion is a no-op), and any `_realloc`
  followed by `_lower_<name>` (for indirect args, see
  `src/emit/js.rs:1770-1778`) allocates fresh scratch each call. The
  driver's contract already assumes the export fn is re-callable
  with the same logical args, so per-arg marshaling running twice is
  correct — the wasm side will spill/restore whatever the second
  run wrote into `_argPtrN` the same way it spilled the first
  run's write.
- The one wrinkle is `_realloc` — the second pass leaks the first
  pass's allocation because the emitter does not thread a free.
  This is pre-existing behaviour (`emit_export_body` never emits a
  `_free`), and every current sync call already relies on the
  guest's own arena discipline to reclaim; the extra pass just
  doubles the leak amplitude for that one call. Documented as an
  accepted cost — the same cost the current
  `_driver.invoke(exports._instance.exports.call)(21)` manual path
  already pays.
- Return-value marshaling (`>>> 0` in the sample above, or the
  `_lift_<name>(_memory, _retPtr)` shape for indirect returns)
  also runs *inside* the closure. The closure returns the
  marshaled JS value; `_driver.invoke` returns a `Promise` that
  resolves to that value. The caller `await`s it. This is exactly
  what the JSPI backend does today with
  `WebAssembly.promising(fn)`.

### Where the driver comes from

- **Consumer** (`emit_instantiate`, `src/emit/js.rs`): `_driver` is
  the per-instance driver bound at
  `src/emit/js.rs` around L946-951 (the
  `_implDriver` / `_driver` block visible at
  `tests/expected/9X-consumer-jspi-asyncify/simple.mjs:755-766`).
  Auto-wrap uses `_driver.invoke(...)` directly — same identifier
  the existing `_wasmImports["$root"]["async-double"] =
  _driver.suspend(...)` call site uses (see `simple.mjs:769`).

- **Transpile** (`emit_transpile_instantiate`,
  `src/emit/transpile.rs`): `_driver` is scoped per-core-instance
  through the driver map (see `docs/design-async-phase-b.md`
  §"Instance binding — driver map"). The emit-side wrap-site names
  the driver by owning-instance index:

  ```js
  _exports["call"] = _drivers[<i>].invoke((...args) => { ... });
  ```

  where `<i>` is the core-instance index whose exports host the
  named export. For single-core-instance transpile snapshots
  (the current `9X-jspi-dual` shape), this degenerates to
  `_driver.invoke(...)` against the module-scope `_driver`
  variable the current emit already binds.

## Snapshot churn

Every expected fixture where `--async-imports` is non-empty AND
`async_fallback != None` regenerates:

- `tests/expected/9X-consumer-jspi-asyncify/simple.mjs` — line
  ~786 (`_exports["call"] = (...args) => …`) rewrites to
  `_exports["call"] = _driver.invoke((...args) => …)`.
- `tests/expected/9X-jspi-dual/bindings.mjs` — line ~841 same
  rewrite against `_driver` (already declared in the transpile
  role's per-instance map at ~L810-820).
- `tests/expected/9X-implementer-jspi-asyncify/simple.impl.mjs` —
  **unchanged**. The implementer role emits no `_exports[…]` bag
  and is explicitly out of scope; verify by
  `grep -c '_exports\[' simple.impl.mjs` returning `0`.

Fixtures where `async_fallback == None` (JSPI-only) stay
byte-identical. This must be enforced as a snapshot-diff test in
the same PR — see §"Testing plan" below.

Estimate: **2 snapshots re-blessed**
(`9X-consumer-jspi-asyncify/simple.mjs`,
`9X-jspi-dual/bindings.mjs`). If a Consumer-dual snapshot lands
between now and this PR, that becomes 3.

## `.d.ts` strategy

`src/emit/ts.rs:305,395` already threads `Promise<T>` for
component-model async exports (`f.kind.is_async()` — the WIT
`async` keyword). Extend the same predicate:

```rust
// src/emit/ts.rs — around L305 and L395
let should_promisify =
    f.kind.is_async()
    || (ctx.options.async_fallback != AsyncFallback::None
        && export_is_suspending(ctx, f));
if should_promisify && !base.starts_with("Promise<") {
    format!("Promise<{base}>")
} else { base }
```

Under recommendation (a), `export_is_suspending` is
`!ctx.options.async_imports.is_empty()` — the same gate that decides
the JS-side auto-wrap. The `!base.starts_with("Promise<")` guard
avoids double-wrapping when both predicates fire on the same
declaration.

Downstream TS callers who already `await` their exports get no type
change and no runtime behaviour change (their code was
sync-declared-but-awaited-anyway, which is a soft no-op in TS 4+).

Downstream TS callers who call the export synchronously get a type
error at build time — `Promise<number>` is not assignable to `number`.
This is correct: those callers were already broken at runtime on any
non-JSPI host that took the Asyncify fallback, they just didn't know
it. The build-time break moves the failure from CI-runtime to
CI-typecheck, which is a strict improvement.

## Testing plan

- **New shape test.** Add
  `tests/expected/9X-consumer-jspi-asyncify/simple.mjs.expected` to
  the golden set (already covered by BLESS regen). Add a Rust-side
  emit-string assertion:

  ```rust
  #[test]
  fn consumer_exports_are_wrapped_through_driver_invoke() {
      let emitted = /* run emitter against the 9X-consumer fixture */;
      assert!(
          emitted.contains(r#"_exports["call"] = _driver.invoke("#),
          "Consumer export `call` should be auto-wrapped through _driver.invoke; \
           got emit fragment:\n{}", excerpt(&emitted, "_exports[\"call\"]"));
  }
  ```

  Same for `transpile_exports_are_wrapped_through_driver_invoke`
  against the `9X-jspi-dual` fixture.
- **Byte-invariance assertion.** Add
  `jspi_only_mode_stays_byte_identical` — emit against an
  `async_fallback=None` fixture and diff against the pre-Task-#16
  golden. Any drift fails the test with the diff hunk in the message.
- **Harness update.** Rewrite `tests/asyncify/run-consumer.mjs:80` to:

  ```js
  const result = await exports.call(21);
  ```

  ...dropping the manual `_driver.invoke(exports._instance.exports.call)`
  hop. This IS the acceptance criterion for Task #16 — if the harness
  stops needing the manual wrap and the round-trip test still passes
  on both `--no-jspi` (Asyncify path) and JSPI paths, the auto-wrap
  works.
- **Same rewrite for the future
  `tests/asyncify/run-implementer.mjs`** — but note the implementer
  role has no `_exports[…]` to auto-wrap, so what actually gets
  simplified there is any test-side hop that manually promises the
  raw core export. Track separately.
- **Round-trip tests** (`tests/asyncify/run.mjs` for transpile,
  `run-consumer.mjs` for Consumer, both `--no-jspi` and JSPI
  variants) continue to pass. This exercises the full
  suspend/rewind cycle end-to-end and is the load-bearing signal
  that the wrap-site refactor did not break either backend.
- **Reentrancy test.** Add a case where `exports.call(21)` is
  invoked twice concurrently — the second invocation must reject
  synchronously with the "cannot enter a new invoke while another
  suspend is in flight" error (per Phase B §"Reentrancy" — the
  `inFlight` guard inside `_driver.invoke` should fire on the
  second entry). This confirms the auto-wrap did not accidentally
  suppress the reentrancy guard.

## Risks

- **Over-wrapping cost.** Every export in an async build pays one
  extra Promise per call (JSPI) or one `async`-frame worth of
  microtask (Asyncify sync-return fast path). Real risk profile:
  small overhead per call, real in a hot loop. Mitigation:
  option (b) as a follow-up if a real workload measurably hurts —
  the classifier is a single predicate function, easy to swap.
- **`(args[0]) | 0` running inside the driver's rewind loop.**
  Asyncify rewind re-enters the export closure with the same
  args array (Phase B §"Asyncify backend" driver:
  `result = exportFn(...args)` at the bottom of the
  `while (getState() === State.Unwinding)` loop). Per-arg int
  coercion is idempotent and safe. Indirect-arg
  `_realloc`/`_lower_<name>` lowering is *not* free of side
  effects — it allocates fresh scratch each pass and leaks the
  prior pass's allocation — but this is pre-existing sync-path
  behaviour (see §"Argument marshaling collision" above) and the
  guest's arena discipline already handles it. Verify with a
  fixture that exercises an indirect-arg export
  (`list<string>` or similar) end-to-end under the Asyncify
  backend before shipping.
- **`.d.ts` breakage on sync callers.** `call(x: number): number`
  becomes `call(x: number): Promise<number>` — sync callers get
  a hard type error. Correct behaviour, user-visible, may
  surprise a downstream user who never hit the runtime hang
  because they only ran on JSPI hosts locally. Mitigation:
  release notes call it out as a **behavioural bug fix**
  (silent-corruption → type error) and reference the
  new `await exports.<name>(...)` shape.
- **Reachability walk (option b) would need machinery Phase B
  hasn't built.** Documented as a follow-up in the recommendation
  above. Not a blocker for landing (a).
- **`_driver` name collision with a user-defined WIT export
  called `_driver`.** Extremely unlikely (leading underscore is
  reserved-ish in WIT and the emitter already prefixes
  internals), but worth an emit-time collision check that hard-
  errors with a clear "rename your export or file a bug" message.

## Estimated PR sizes

- **PR 1 — emit + snapshots.** The emit change is ~30 lines each in
  `src/emit/js.rs` and `src/emit/transpile.rs` (wrap the existing
  `writeln!(out, "    _exports[…] = {prefix}(...args) => …")` with
  a `_driver.invoke(` prefix and `)` suffix under the classifier
  gate), plus the `.d.ts` predicate extension in `src/emit/ts.rs`
  (~10 lines) and the classifier helper (~15 lines in
  `src/emit/mod.rs`). Snapshot regen re-blesses 2-3 fixture files.
  Two shape tests and one byte-invariance test. Total: **~200 LOC
  net + 2-3 blessed fixtures**.
- **PR 2 — harness cleanup.** Drop the manual `_driver.invoke`
  routing in `tests/asyncify/run-consumer.mjs` and any sibling
  harness that landed after PR 3.5. Also update `docs/design.md`
  §"Async imports" and the Phase B doc's §"Per-role integration"
  Consumer subsection to reflect the new "callers just `await`
  exports" contract, marking the "callers own the wrap-site"
  language as historical. Total: **~30 LOC + docs**.
- **PR 3 (optional follow-up) — reachability-narrow classifier
  (option b).** Only if a real workload's over-wrap cost bites.
  Wires the wiring extractor's `core_import_provenance` (PR 2a
  from Phase B) into a per-export reverse-CFG walk, and swaps
  the classifier predicate. Behind an
  opt-in flag; default stays option (a). Sizeable but avoidable:
  **~400 LOC + a fixture matrix**.

## Open questions for user

1. **Wrapping strategy — (a), (b), or (c)?** Recommendation is (a);
   is the over-wrap cost per call (one Promise on JSPI, one async
   frame on Asyncify) acceptable as the default? If the answer is
   "we want (b) from day one", scope PR 1 to depend on the Phase B
   wiring reverse-lookup landing first and add the core-CFG walk to
   the initial PR.
2. **Deprecate `exports._driver.invoke(...)` as a public escape
   hatch, or keep it exposed?** The auto-wrap makes it redundant
   for the common case, but advanced callers (custom
   promise-scheduling, testing harnesses probing state transitions,
   users who want to `_driver.invoke(a_raw_export_we_didnt_wrap)`)
   still benefit from having the driver on the exports bag. Two
   sub-questions: (i) keep the `_driver` symbol non-enumerable as
   today so it stays out of JSON/for-in but is still reachable, or
   (ii) hard-deprecate with a getter that logs a warning?
   Recommendation: keep as (i).
3. **`.d.ts` sync-caller breakage — soft warning cycle or immediate
   hard type-change?** Recommendation: immediate. The sync-caller
   was already runtime-broken on any Asyncify host and the type
   error is the friendliest way to surface it. But if downstream
   users lean heavily on the current sync typings (e.g. they wrap
   the export in a Promise themselves and rely on the sync return
   for a fast path on JSPI), a version of the sidecar that emits
   `Promise<T> | T` for a release cycle would let them migrate at
   their own pace at the cost of typing precision.
