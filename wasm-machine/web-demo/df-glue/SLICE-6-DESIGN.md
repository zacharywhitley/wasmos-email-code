# SLICE 6 — flip datafission browser-host to wasmos

Design record for the parallel-path → single-path cutover. Slice 6
is the moment df-glue stops shipping two runtime backends and picks
wasmos as the only one. This doc captures the shape before code so
the actual implementation session doesn't have to re-derive it.

## Landing status

- **Slice 6a — wasmos-side router helper** — LANDED. `registerDfRuntimeShim`
  in `runtime-shim-wasmos.js` (bottom of file). Codec Strategy B
  (wit-js-bindgen runtime-guest emitter) confirmed working — the
  generated file at `_df-runtime-shim.gen.mjs` (873 LOC) speaks the
  byte-frame codec directly; my helper builds the impls bag from the
  ported top-level functions with a throw → tagged Result adapter for
  the five Result-returning WIT functions.
- **Slice 6b — datafission browser-host rebuild** — the
  `~/git/datafission/crates/browser-host/` crate ALREADY builds
  `wasm32-wasip2` (the Cargo.toml docstring claiming wasi-p1 is
  stale). Slice 6b is a small change to `tools/browser-host/
  package.json`: add a `build:wasmos` script that runs `build:cargo`
  alone (skips `jco transpile` + `wasm-opt` + `rewrite-imports`).
- **Slice 6c — df-glue loader flip — LANDED (2026-09-24).**
  `worker-main-wasmos.mjs` is spawned by `index.html` in place of
  `worker-main.js`. Same page-facing message protocol; internally
  boots via `bootWasmosRuntime` → `registerDfRuntimeShim` →
  `bootComponentGuest` (three-stage — the one-shot
  `bootWasmosComponent` call was insufficient because provider
  registration MUST land BEFORE instantiation to satisfy component-
  level imports). Verified end-to-end via `check-call-wasmos.mjs`
  running against the compiled wasm-cm browser-host — api.init() →
  session-new-with-spill → three SELECT queries → session-drop, all
  green. `@tegmentum/wasi-polyfill` removed from
  `datafission/tools/browser-host/package.json`.

  The trap that stalled Slice 6c investigation for two sessions
  turned out to be a one-line bug in `_df-runtime-shim.gen.mjs`:
  the pre-generated spill-store router carried a stale
  `memory-budget` positional entry, shifting `set-budget`'s funcIdx
  by one. Fixed in-tree; needs a proper regeneration from current
  WIT (follow-up).
- **Kmeans — Path 2 selected.** `kmeans-direct-plugin-wasmos.js` now
  targets `~/git/kmeans-wasm/` (Rust linfa-backed component). The
  CPython reactor path (Path 1) is retired.
- **Typed-client swap — deferred as its own future slice.**
  wit-js-bindgen's typed-client emitter (D-003) is a viable
  alternative to the hand-written `driver.callExport` boundaries in
  `worker-main-wasmos.mjs` / `postgis-plugin-wasmos.js`, but
  requires either (A) rebuilding the boot on `@wasmos/sdk`'s
  LiveInstance abstraction, or (B) adding a small `LiveInstance`-
  shaped adapter over `driver.callExport`. See
  `runtime-shim-wasmos.js::makeLiveInstance` (already exported) —
  option B is groundwork-complete. Migration lands when a future
  slice re-emits the plugin bindings via typed-client. Not
  blocking Slice 6c or Slice 7.
- **Two-copy resolution — LANDED.** `datafission@22204542
  refactor(browser-host): collapse df-glue duplicates to canonical
  wasmos copy` deletes 8 duplicate files from
  `~/git/datafission/tools/browser-host/` and rewires 23 consumers
  (worker-main, benches, checks, plugin-* smokes, verify-*, HTML
  harnesses) to import from
  `../../../wasmos/wasm-machine/web-demo/df-glue/*.js`. Cross-repo
  relative paths resolve in Workers, Node scripts, and HTML inline
  imports without needing a bundler step. Diff was cosmetic-only
  (bare-specifier vs. relative-path imports; one TODO comment) so no
  semantic drift risk. Future changes to any df-glue module now land
  once.

## Scope

- Replace the jco-transpiled `browser-host` build in
  `~/git/datafission` with a wasm-cm component that imports
  `df:runtime/shim@0.1.0` at the WIT level.
- Land a `registerDfRuntimeShim({ driver, providerHandle })` helper
  in `runtime-shim-wasmos.js` that binds the 19 ported dispatchers
  into wasmos-browser's per-boot router.
- Rewire df-glue's top-level `loader/entry` (once located) to call
  `bootWasmosComponent(browserHostBytes, {...})` +
  `registerDfRuntimeShim(...)` instead of importing the jco output.
- Delete the four legacy files: `runtime-shim.js`,
  `postgis-plugin.js`, `route-plugin.js`, `kmeans-direct-plugin.js`.
  **REVISED 2026-09-24**: legacy JS files stay indefinitely.
  `datafission/tools/browser-host/*.mjs` carries ~18 benchmark /
  verify / plugin-dispatch scripts (`plugin-smoke.mjs`,
  `bench-lever-a.mjs`, `check-spill.mjs`, TPC-DS scorecards, q-
  isolate perf harness) that legitimately exercise the jco path —
  they import `buildGuestEnvImports`, `registerPlugin`,
  `setSpillStoreBackend` directly from `runtime-shim.js` and use
  the jco-transpiled `./transpiled/datafission_browser_host.js`.
  Migrating them to the wasmos path defeats their purpose (they
  exist to test the jco substrate). The Slice 6/7 goal was the
  DEMO PATH cutover, which is done — the legacy files remain as
  the jco benchmark substrate.

Slice 7 (`npm rm @tegmentum/wasi-polyfill`) landed independently
of the file deletions — the polyfill is only reachable through
jco's transpiled shim, which the benchmarks ship with themselves
(`@bytecodealliance/preview2-shim`). Removing the file: dep from
`datafission/tools/browser-host/package.json` didn't break the
benchmarks.

## Prerequisites

| Item | Status |
|---|---|
| Slice 5a (js-plugin surface) | Landed — `runtime-shim-wasmos.js` |
| Slice 5b (native-ABI plugin surface) | Landed alongside this doc |
| postgis-composed.wasm is a wasi-p2 component | Confirmed via `wasm-tools component wit` (magic `\0asm 0x0d`) |
| ortools-solvers.wasm is a wasi-p2 component | Confirmed — exports `ortools:solver/routing@0.1.0` etc. |
| CPython kmeans-reactor.wasm | **Not on disk.** Two paths (see § Open decisions). |
| datafission `browser-host` component build | Currently jco-based; needs a wasm-cm variant. Real work in `~/git/datafission/crates/browser-host/`. |

## Interface shape

The full `df:runtime/shim@0.1.0` WIT lives at
`~/git/datafission/crates/df-runtime/wit/runtime-shim.wit`. Nineteen
functions, funcIdx `0..=18` in declaration order:

| idx | function | Consumes | Produces |
|-----|----------|----------|----------|
| 0 | `instantiate(bytes)` | `list<u8>` | `result<u32, string>` |
| 1 | `drop(handle)` | `u32` | — |
| 2 | `memory-size(handle)` | `u32` | `u32` |
| 3 | `memory-read(handle, off, len)` | `u32, u32, u32` | `list<u8>` |
| 4 | `memory-write(handle, off, bytes)` | `u32, u32, list<u8>` | `result<_, string>` |
| 5 | `memory-grow(handle, min)` | `u32, u32` | `result<u32, string>` |
| 6 | `reset(handle)` | `u32` | `u32` |
| 7 | `cache-func(handle, name, sig)` | `u32, string, u32` | `result<u32, string>` |
| 8 | `call-cached(handle, id, sig, args)` | `u32, u32, u32, list<s64>` | `result<s64, string>` |
| 9 | `drop-cached(handle, id)` | `u32, u32` | — |
| 10 | `extension-display(type-id, bytes)` | `u32, list<u8>` | `option<string>` |
| 11 | `extension-hash(type-id, bytes)` | `u32, list<u8>` | `option<u64>` |
| 12 | `extension-compare(type-id, a, b)` | `u32, list<u8>, list<u8>` | `option<s32>` |
| 13 | `extension-parse(type-id, input)` | `u32, string` | `option<list<u8>>` |
| 14 | `extension-function-i64(type-id, name, arg-bytes)` | `u32, string, list<u8>` | `option<s64>` |
| 15 | `extension-function-i64-multi(type-id, name, args)` | `u32, string, list<list<u8>>` | `option<s64>` |
| 16 | `extension-function-blob(type-id, name, arg-bytes)` | `u32, string, list<u8>` | `option<list<u8>>` |
| 17 | `extension-function-blob-multi(type-id, name, args)` | `u32, string, list<list<u8>>` | `option<list<u8>>` |
| 18 | `extension-function-return-type(type-id, name)` | `u32, string` | `option<string>` |

The world is `df:runtime@0.1.0/runtime`, which also imports
`df:runtime@0.1.0/spill-store` (a sibling interface — spill-store
already has JS impls in `spill-store-memory.js` / `spill-store.js`;
same router pattern applies).

## Router-binding pattern

The wasmos runtime-guest calls host imports through a numeric
`(providerHandle, funcIdx, args: Uint8Array)` protocol. Every host
provider is one router closure. Registration is per-boot (see
`wasmos-browser/src/embedder-callbacks-impl.mjs` — `createRouterRegistry`
mints a fresh triple per `bootRuntimeGuest` boot).

The `registerDfRuntimeShim` helper turns the 19 top-level
`export function`s into one router:

```js
export function registerDfRuntimeShim({ driver }) {
  const providerHandle = driver.registerHostProvider(
    'df:runtime/shim@0.1.0',
    /* funcCount */ 19,
  )
  driver.registerRouter(providerHandle, (funcIdx, argsBytes) => {
    // decode argsBytes per the WIT signature (funcIdx → decoder),
    // dispatch to the corresponding top-level function,
    // encode the return per the WIT signature (funcIdx → encoder).
  })
  return providerHandle
}
```

The tricky half is codec — decoding `argsBytes` into the JS-native
shape each dispatcher expects (e.g. funcIdx 4 gets
`(u32, u32, list<u8>)` on the wire; the JS `memoryWrite(handle,
guestOff, bytes)` wants `(number, number, Uint8Array)`), and
encoding return values symmetrically.

## Codec — three viable strategies

**Strategy A: hand-roll the 19 codecs.** Straightforward, ~200 LOC.
Each funcIdx gets an entry in a dispatch table:

```js
const DISPATCH = [
  // 0: instantiate(bytes: list<u8>) -> result<u32, string>
  (bytes) => {
    const [ok, val] = readResult(readU32, readString);
    const r = instantiate(readList(bytes, readU8));
    return writeResult(r, writeU32, writeString);
  },
  // 1: drop(handle: u32)
  // ...
]
```

Every codec is small; the table is exhaustive; failures are loud.
Downside: 19 hand-rolled entries drift when the WIT changes.

**Strategy B: reuse wit-js-bindgen's runtime-guest emitter.** The
generator at `wit-js-bindgen/src/emit/runtime_guest.rs` already
produces router-shaped code for a WIT interface. Run it against
`df-runtime/wit/runtime-shim.wit` in `--role implementer` mode; the
output binds each function idx to a JS closure. Wire the closures
to our top-level `export function`s.

This is the same trick vela and terminal-component use. Zero
hand-written codec — the generator handles list<u8> / string /
result / option verbatim. **Preferred.** Requires:
- Adding a build step to `web-demo/df-glue` that regenerates
  `_df-runtime-shim.impl.mjs` from the WIT on install.
- Confirming that `df:runtime/shim@0.1.0`'s types don't trip the
  `bail!` guardrails in the emitter — the typed-client emitter
  refused postgis's anonymous tuples, but runtime-guest is a
  different code path and may accept them. Quick check: run the
  emitter and see. runtime-shim.wit itself uses no tuples (checked
  visually), so this should just work.

**Strategy C: hybrid — hand-roll the extension-* dispatchers only,
generate the rest.** Only meaningful if B fails. Skip.

## Kmeans reactor — open decision

The CPython kmeans-reactor `.wasm` isn't on disk. Two paths for
Slice 6 to close:

**Path 1: keep CPython.** Locate the reactor's source (`spike/
poc-kmeans` per legacy comment in kmeans-direct-plugin.js) and its
build recipe. Ship the raw wasm-cm-compatible component in the
df-glue asset base. Requires whoever built the original
`kmeans-transpiled/kmeans.js` to hand us the pre-jco wasm.

**Path 2: switch to `~/git/kmeans-wasm`.** The Rust component
exists in-tree. Semantics change: no resident interpreter, no
`kmeans(points, k) -> centroids` reactor pattern — instead direct
function call. Numerical parity with the scipy implementation
needs a spot check. If parity is close, this is the smaller
Slice 6 answer (one less black-box wasm blob).

**Recommendation.** Path 2 unless numerical parity fails a
threshold the caller cares about. Rationale: simpler, smaller,
faster cold-start, no encodings-fs bootstrap, no CPython black
box. If the demo cares about scipy behavior specifically, Path 1
is worth the work to preserve.

## Datafission browser-host — rebuild shape

The current `~/git/datafission/crates/browser-host/` builds a
component that jco transpiles into JS. For Slice 6, that same
crate needs a build that emits the raw component (no jco); the
imports (`df:runtime/shim`, `df:runtime/spill-store`) are already
declared in its WIT.

Concretely:
- Confirm `crates/browser-host/Cargo.toml` builds against
  `wasm32-wasip2`. Likely already does.
- Add a `just wasmcm-build` recipe that runs `cargo component build
  --target wasm32-wasip2 --release` and drops the artifact at a
  predictable path.
- df-glue's loader boots that artifact via `bootWasmosComponent`,
  passing the `df:runtime/shim` + `df:runtime/spill-store` provider
  handles from `registerDfRuntimeShim` + a sibling
  `registerDfSpillStore` (spill-store equivalent).
- The browser-host component's `wasi:*` imports still need
  satisfying — `bootComponentGuest`'s `imports` bag handles that
  via wasmos-host-js's default polyfill (or a scoped subset).

## Success criteria

Slice 6 lands when:

1. `~/git/wasmos/wasm-machine/web-demo/df-glue/` contains only the
   `*-wasmos.js` variants (plus `geometry-wkb.js`, `spill-store*.js`,
   `sqlite-stub.js`, `package.json`). No `runtime-shim.js`, no
   `postgis-plugin.js`, no `route-plugin.js`, no
   `kmeans-direct-plugin.js`.
2. The df-glue smoke query
   `SELECT ST_AsText(route(kmeans(geom, 4))) FROM points` succeeds
   on the wasmos boot path.
3. `wasm-tools component wit` on the built browser-host shows
   `import df:runtime/shim@0.1.0` — confirms the wire is real, not
   a jco-flattened placeholder.
4. `grep -rn 'wasi-polyfill' ~/git/wasmos/wasm-machine` returns
   nothing outside of design docs like this one.

## Open items after Slice 6

- **Slice 7** — `npm rm @tegmentum/wasi-polyfill` in whichever
  outer build populates df-glue's node_modules (may already be
  handled by your existing `chore(wasi-polyfill-cleanup)` sweep).
- **Slice 2c real** — extend `wit-js-bindgen/src/emit/typed_client.rs`
  to handle anonymous tuples in encode/decode position, so postgis's
  facade generates cleanly. Deferred; the hand-written facade in
  `postgis-plugin-wasmos.js` works.
- **encodings-fs provider** — CPython kmeans (Path 1) needs the
  `/lib/encodings/*.py` files served via wasmos-host-js. If Path 2
  wins that TODO evaporates.

## Sequencing suggestion

1. Confirm codec strategy (default: B, wit-js-bindgen runtime-guest
   emitter).
2. Add `registerDfRuntimeShim` + `registerDfSpillStore` to
   `runtime-shim-wasmos.js` — thin router wrappers around the
   generator output.
3. Rebuild `~/git/datafission/crates/browser-host/` as a wasm-cm
   component; drop the jco pipeline. Land the artifact at
   `web-demo/browser-host-wasmos/browser-host.wasm` (or similar).
4. Rewrite df-glue's entry point (the outer HTML / JS loader that
   currently pulls the jco bundle) to `bootWasmosComponent` +
   `registerDfRuntimeShim` + `registerDfSpillStore`, then
   `registerPostgis` + `registerRoute` + `registerKmeansDirect`
   against the new boot.
5. Decide kmeans path (default: Path 2, kmeans-wasm).
6. Delete the four legacy files. Verify smoke query.
7. Slice 7 follow-up if any wasi-polyfill refs remain.
