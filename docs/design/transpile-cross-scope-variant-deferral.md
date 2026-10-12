# Deferred: `round_trip_cross_scope_variant_boundary` (JS emit)

**Status:** Open. **Not** fixed by the cpython-ext v0.2 arc.

**Test:** `wit-js-bindgen/tests/transpile.rs::round_trip_cross_scope_variant_boundary`
**Fixture:** `wit-js-bindgen/tests/fixtures/wasm/97-nested-variant-boundary.wasm`
**Role:** `transpile` (produces a self-contained `.mjs` for Node.js) —
NOT `cpython-ext`.

## Diagnostic

Running the test under Node drives:

```javascript
const r1 = iface.classify(10, 5);   // threshold=10, n=5 → expect small(5)
```

The generated `.mjs` returns `{tag: "medium", val: 10}` instead of
`{tag: "small", val: 5}`. The two emitted fields are coming through
transposed: the discriminator ends up as the "no-threshold" arm and
the payload carries the threshold value. The call site provides the
right args (first positional = threshold, second = n) — the bug is
on the emitter side of the cross-scope variant trampoline, which
emits the result's `tag` and `val` writes in the wrong order OR
reads from the wrong Core-ABI slot.

## Reproduction isolation

Stash the cpython-ext arc commits, checkout `transpile.rs` at
commit `fffd7a0f5` ("fix(wit-js-bindgen): use guest-allocates
convention for indirect returns"), re-run:

```
cargo test -p wit-js-bindgen --test transpile round_trip_cross_scope_variant_boundary -- --ignored
```

The test fails with the same shape. The regression predates the
cpython-ext v0.2 arc.

## Why deferred

The failure's code paths are entirely in `wit-js-bindgen/src/emit/
transpile.rs` and the JS variant-trampoline helpers it emits. The
cpython-ext role lives in `src/emit/cpython_ext.rs` and never
touches the transpile emission chain. Fixing it requires:

1. Reading the 97-nested-variant-boundary.wat fixture to understand
   the cross-scope boundary shape (two components, `local:sock/
   iface-b::classify` called from the outer).
2. Instrumenting the trampoline emission inside `transpile.rs` to
   log the per-arm offsets it writes.
3. Comparing against the component model's Core-ABI lowering spec
   for variant returns across an instance boundary.
4. Correcting the offsets or the tag-field order.

This is a focused JS-emit workstream, not a cpython-ext one.

## Decision

Keep the test `#[ignore]` with a message pointing at this doc so
the gap stays visible in the test output but doesn't flake the
suite. The cpython-ext v0.2 release gate (`crates/wasmos-py-sqlite-ext`
+ `crates/wasmos-py-canvas-ext` + the counter + shapes + generator-
edge-cases suites) is unaffected and remains green.

A follow-on arc should:
- Un-ignore this test.
- Debug the trampoline emission.
- Add a tag-order lint test to prevent regression.
