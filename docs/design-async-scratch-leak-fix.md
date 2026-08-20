# Argument-marshaling scratch leak on Asyncify rewind — fix design

## Status

- **State:** design / not started
- **Owner:** TBA
- **Feeds into:**
  [design-async-phase-b-export-autowrap.md](./design-async-phase-b-export-autowrap.md)
  §"Risks" (the Task #16 doc that first surfaced this bug).
- **Depends on:** the Task #16 auto-wrap emit sites landing first, or
  this fix folding into that PR — see §"Interaction with Task #16".

## Summary

On the Asyncify backend, the driver's `invoke(exportFn, args)` re-calls
the emitted `_exports[<name>]` closure on every rewind pass. That
closure lowers indirect args (string / record / list / large tuple)
through `_realloc(0, 0, _align, _size)` and never releases the buffer,
so each suspend / rewind cycle stacks a fresh scratch allocation on top
of the last. The recommended fix (option **(c)**) hoists the marshaling
prelude out of the driver-wrapped closure and hands `_driver.invoke`
the raw wasm export, so `_realloc` runs exactly once per outer JS call
regardless of how many rewind hops happen inside.

## Motivation — concrete example

A world that both suspends AND has an indirect argument:

```wit
world w {
  import fetch: async func(url: string) -> string;
  export foo: func(url: string) -> u32;
}
```

Under Consumer / transpile emit with Task #16 auto-wrap applied, `foo`
becomes roughly:

```js
_wasmImports[""]["fetch"] = _driver.suspend(async (urlPtr, urlLen) => {
    /* ... read url, await real fetch, write result ... */
});

_exports["foo"] = _driver.invoke((...args) => {
    const _argPtr0 = _realloc(0, 0, 1, args[0].length);   // (*)
    _lower_string(_memory, _realloc, _argPtr0, args[0]);
    return _instance.exports["foo"](_argPtr0, args[0].length);
});
```

Line `(*)` is `src/emit/js.rs:1772` (and sibling `:1497`); transpile
role reuses the same helper. Walk the Asyncify rewind loop
(`src/marshal.rs:682-720`):

1. `_driver.invoke` calls the closure. Prelude allocates `_argPtr0 =
   1024`. Core `foo` calls `fetch`, unwinds, returns a sentinel. Driver
   observes `getState() === Unwinding`.
2. Driver awaits the pending `fetch` result.
3. Driver `startRewind` + re-calls the closure. Prelude allocates
   `_argPtr0 = 1024 + ceil(len, align)` — a fresh pointer. The previous
   buffer is orphaned. Core `foo` rewinds, resumes, returns the real
   result.
4. Every additional unwind/rewind pass (nested async imports, chained
   awaits inside the guest) adds one more orphaned copy.

For N suspend hops per outer call, this leaks `N × sizeof(scratch)`
bytes of linear memory. This doc addresses the rewind multiplier
specifically; the pre-existing single-pass leak (first-pass buffer is
never freed on return either) is called out under §"Risks" but out of
scope.

## Root cause

Two independent contracts collide:

- **Driver contract** (`src/marshal.rs:682-720`). `invoke` is
  documented to re-call `exportFn` on every rewind pass. It is
  deliberately shape-agnostic — it cannot know whether `exportFn` is a
  raw wasm export or a JS closure that mutates linear memory.
- **Emit contract** (`src/emit/js.rs:1750-1813` and transpile sibling).
  The `_exports[<name>]` closure lowers indirect args into scratch
  before the core call. The closure is not idempotent w.r.t. linear
  memory: every re-call bumps the allocator.

Task #16 papers over the manual double-hop
(`exports._driver.invoke(exports._instance.exports.foo)(args)`) by
moving the closure INSIDE the driver — which inherits the leak by
construction. The manual path avoided it by accident, handing the RAW
wasm export to the driver and running marshaling exactly once outside
the loop.

## Fix options

### (a) Cache the scratch pointer inside the closure

Give each closure a `let ptr = null` reused across re-invocations.
Wins: driver stays shape-agnostic. Loses: the cache lifecycle is a
landmine — the closure survives across unrelated outer calls, so a
second outer call reuses the first call's pointer at a stale size.
Introducing a per-outer-call reset leaks driver internals into the
emitter; option (c) is the same idea done cleanly. **Rejected.**

### (b) Emit `_free` after the export call returns

Shrink-to-zero via `_realloc(_argPtr0, oldSize, align, 0)` in a
`finally`. Wins: local emit change; no coordination needed. Loses:
wrong semantics for the rewind loop — the `finally` fires when the
closure returns from ANY pass, including the sentinel-return on the
unwinding pass, so Pass 2 re-call would run against a freed pointer.
Adds the shape-awareness the driver refuses to have. Also relies on
guest `cabi_realloc` handling shrink-to-zero as de-facto free —
wit-bindgen 0.36+ does, but the fixture bump-allocator at
`tests/fixtures/wat/99-jspi-async-import.wat:52-88` does not. **Rejected.**

### (c) Hoist marshaling out of the driver-wrapped closure — RECOMMENDED

```js
_exports["foo"] = async (...args) => {
    const _argPtr0 = _realloc(0, 0, 1, args[0].length);
    _lower_string(_memory, _realloc, _argPtr0, args[0]);
    return await _driver.invoke(
        _instance.exports["foo"],
        [_argPtr0, args[0].length],
    );
};
```

The driver now re-calls `_instance.exports["foo"]` directly — a pure
re-entry point by construction of the Asyncify transform. `_realloc`
runs exactly once per outer call. Wins: leak vanishes; aligns with
Task #16's own JSPI-side need (`WebAssembly.promising` requires a
`WebAssembly.Function`, not a JS closure), so both fixes share one
emit refactor. Loses: bigger emit-shape change; outer wrapper becomes
async unconditionally, which trickles into `.d.ts` typing (already
covered by Task #16's `Promise<T>` predicate extension).

### (d) Per-instance global scratch pool

Reserve a pool sized to the largest-ever observed request, reused
across every call. Wins: no per-call allocation at all. Loses: grows
to worst-case size forever; not re-entrant against a nested async
import that itself calls back into a Consumer export and races the
outer call for the pool. **Rejected — worse than the disease.**

## Interaction with Task #16

Task #16's landed shape puts `_driver.invoke` on the OUTSIDE of the
marshaling closure — the shape that leaks. Independently, JSPI's
`WebAssembly.promising` takes a `WebAssembly.Function`, not an
arbitrary JS closure, so Task #16 already needs to invert its shape
for the JSPI backend to stop relying on the current byte-invariance
loophole. Option (c) is a strict subset of that inversion:
`_driver.invoke` receives the raw wasm export, marshaling lives in
the outer wrapper. One refactor solves both problems. The
implementation should therefore fold option (c) into Task #16's PR
from day 1, or land it as an immediate follow-up.

## Snapshot / test impact

- **No CI-visible leak today.** Both current async fixtures
  (`99-jspi-async-import.wat`, `A2-multi-inst-nested-async.wat`) use
  `(x: u32) -> u32` signatures — the leak is real but has no observable
  path in the tree as it stands.
- **New fixture required.** A variant of `99-jspi-async-import.wat`
  with a `string` (or `record`) argument, so the golden snapshot
  captures the hoisted-marshaling emit shape and a round-trip test
  can exercise the rewind path with a real indirect arg.
- **Growth regression test.** Run the export N=100 times through a
  suspending import; assert `_instance.exports.memory.buffer.byteLength`
  does not grow super-linearly. Wasm-page quantisation means N=100 is
  the smallest N that survives allocator noise. Recommend gating
  behind `--ignored` or `CI_SMOKE=1` — slow, page-size-flaky.
- **`.d.ts` update.** Outer wrapper becomes `async`, so wrapped
  exports advertise `Promise<T>`. Task #16 already extends the
  `Promise<T>` predicate at `src/emit/ts.rs:305,395`; option (c)
  reuses it unchanged.

## Risks

- **Coordination with Task #16.** Same emit sites; folding this into
  Task #16's PR keeps the diff coherent, splitting rewrites code that
  just landed. Prefer folding.
- **First-pass buffer still leaks on return.** Option (c) fixes the
  *multiplicative* leak on rewind. The first-pass buffer is still not
  reclaimed after `foo` returns — a pre-existing single-pass leak
  affecting every indirect-arg export in every role, independent of
  async. Out of scope; tracked separately as a "cabi_realloc post-call
  shrink" follow-up.
- **Microtask hop on non-suspending exports.** The outer wrapper
  becomes async unconditionally. Task #16 already accepted this cost
  for its own reasons (realistic wasm-call cost dwarfs the hop);
  option (c) inherits the same tradeoff.
- **Runtime-guest role unaffected.** Runtime-guest exports go through
  the external driver's `callExport(handle, name, argFrame)` byte-frame
  codec — no `_realloc` in a JS wrapper, no leak. Skip that role.

## Estimated implementation size + prereqs

- **Prereq:** Task #16 auto-wrap lands first, or this fix folds into
  that PR.
- **Emit:** ~40 lines net across `src/emit/js.rs::emit_export_body`
  and its transpile-role sibling. The `arg_exprs` builder already
  separates prelude from call site; hoisting is a straight refactor.
- **Runtime driver:** zero change. The Asyncify driver's `invoke` loop
  already works correctly with a raw wasm export as `exportFn` — that
  is the contract the manual `tests/asyncify/run-consumer.mjs` path
  exercises today.
- **Fixtures + test:** one new fixture (async import + indirect-arg
  export), one new golden snapshot, one gated growth-regression test.
- **Docs:** update the Task #16 doc's §Risks to note the leak fix
  folded in.

Overall: ~200 lines including fixture and test.

## Open questions for the implementation PR

1. **Land inside Task #16 or as a follow-up PR?** Folding is cheaper
   overall but bloats Task #16's review; a follow-up rewrites emit
   code that just landed.
2. **Growth regression test in CI or manual-only?** A byte-length
   assertion after N=100 cycles is precise but slow and page-flaky.
   Gate behind `--ignored` / `CI_SMOKE=1`, or accept the CI cost?
3. **Fix the pre-existing single-pass leak in the same PR?** Doubling
   the emit diff and forcing a floor on guest `cabi_realloc`
   shrink-to-zero semantics is a bigger commitment; keeping it
   separate keeps this PR focused on the loop-multiplier bug.
