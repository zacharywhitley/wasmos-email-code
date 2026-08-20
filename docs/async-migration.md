# Async migration — pre-Phase-A → post-Phase-B

Migration notes for callers upgrading past the Phase B async-emit
series (PRs 1 through 4 plus PR 3.5a–d). If you have never opted
into `--async-imports` this doc does not apply — sync-only worlds
emit byte-identical output before and after.

The companion is `docs/async-caller-guide.md` (green-field usage) and
`docs/design-async-phase-b.md` (rationale + phasing narrative).

## 1. What changed

**Before Phase A.** `--async-imports` wrapped matched imports in
`new WebAssembly.Suspending(...)` directly at each wrap site and
emitted a load-time `throw` on any host lacking
`WebAssembly.Suspending`. One shape, one backend, hard-fail on
non-JSPI.

**After Phase B PR 4 + PR 3.5d.** `--async-imports` still marks the
imports to wrap, but wrapping now routes through a per-instance
driver façade (`_driver.suspend(...)`) that dispatches to one of
three suspension backends at call time:

- JSPI when `WebAssembly.Suspending` + `.promising` are both present
- Asyncify (Binaryen-instrumented wasm + inlined JS state machine)
  when `--async-fallback=asyncify` or `dual` was passed and the
  driver can bind against the instance
- A lazy-error backend that lets the module load on hosts with
  neither support, throwing only when a suspending call is actually
  invoked (`src/marshal.rs:453`)

The load-time throw is gone. The precedence order is JSPI first,
Asyncify second, `"none"` (lazy error) last — deliberately hard-coded
and guarded by a snapshot test against alphabetisation refactors
(`src/marshal.rs:436`).

Composed transpile output can also carry a two-blob Dual layout that
picks the pristine or the instrumented wasm at compile time. Consumer
and Implementer roles inline the driver but leave wasm preparation
to the caller (see PR 3.5c + PR 3.5d).

## 2. CLI additions

Three surface changes on the CLI, all opt-in:

**New flag `--async-fallback` on `generate` and `transpile`.**
Values: `none` (default; preserves the pre-Phase-A behaviour minus
the load-time throw), `asyncify` (bundle the Asyncify driver +
transformed wasm), `dual` (transpile-only two-blob layout).
`src/main.rs:99`, `src/main.rs:190`.

**New verb `prepare-asyncify`** (`src/main.rs:209`) — runs the same
`wasm-opt --asyncify` transform the transpile role uses in place,
but against a caller-supplied `.wasm`. Necessary because Consumer /
Implementer roles never see the wasm bytes. Two-step flow:

```
wit-js-bindgen --role=consumer \
  --async-imports=async-double --async-fallback=asyncify \
  path/to/world.wit -o out/
wit-js-bindgen prepare-asyncify \
  --async-imports=async-double \
  path/to/module.wasm -o out/module.asyncify.wasm
```

**Grammar of `--async-imports` is unchanged.** Three entry forms
(`freestanding-fn`, `pkg:name/iface[@ver]#fn`, `pkg:name/iface[@ver]`)
parse exactly as before (`src/emit/async_imports.rs:104`). No spec
values need updating.

## 3. Consumer / Implementer breaking changes

### Consumer: `instantiate()` first-arg widened

Under `--async-imports` the accepted first argument is now:

```
WebAssembly.Module | Promise<Module> | Uint8Array | ArrayBuffer | Response
```

versus the historic `Module | Promise<Module>`
(`src/emit/js.rs:764`). Callers passing a `Module` still work
byte-identically. Passing a `Response` routes through
`WebAssembly.compileStreaming`; bytes route through
`WebAssembly.compile`. Sync-only worlds still get the historic
two-shape signature.

**.d.ts drift:** the widened union is a compatible superset — a
caller who was passing `Module` continues to type-check. No consumer
should need to update code, but if you want the extra accept-list
in your own types, refresh from the emitted `.d.ts`.

### Implementer: `memoryProvider` requires a `driver` field

Under `--async-fallback=asyncify` (or `dual` — which degrades to
Asyncify semantics for Consumer/Implementer with a stderr warning),
`createImportBag(impls, memoryProvider)` now hard-fails at entry
if `memoryProvider.driver` is missing or lacks a `.suspend`
method (`src/emit/js.rs:1097`):

```
createImportBag: --async-fallback=asyncify was configured at generate
time; supply memoryProvider.driver (see SuspensionBackends.asyncify.bindInstance)
```

The error message names the concrete construction site. Migration is
mechanical:

```diff
+ import { createImportBag, SuspensionBackends } from "./w.impl.mjs";
+
+ const driver = SuspensionBackends.asyncify.bindInstance(
+     instance, "memory", "cabi_realloc", 16 * 1024,
+ );
  const bag = createImportBag(impls, {
      memory:  () => instance.exports.memory,
      realloc: (o, os, a, s) => instance.exports.cabi_realloc(o, os, a, s),
+     driver,
  });
```

Under `--async-fallback=none` (the default) the validation branch is
never emitted; existing callers pay nothing.

### Both roles: load-time throw removed

The pre-Phase-A `emit_jspi_guard` emitted a `throw new Error(...)`
at module top level when the host lacked `WebAssembly.Suspending`.
That is gone (`src/emit/js.rs:129`): the emit is now a documentary
banner comment; the module loads on any host, and the failure surface
moves to first-suspending-call. Downstream code that used to catch
the load-time throw needs to move the catch to the call site.

## 4. Snapshot / .d.ts drift

The snapshot fixtures under `tests/expected/` split cleanly:

- **`AsyncFallback::None` fixtures** (every historical fixture that
  does not explicitly opt into `--async-fallback`) are byte-identical
  to their pre-PR-1 output. `_SUSPENSION_BACKENDS`, `_driver`, and
  `SuspensionBackends` are all gated behind `!async_imports.is_empty()`
  (`src/emit/js.rs:64`, `src/emit/js.rs:87`), so sync-only worlds
  and JSPI-only-without-fallback worlds see zero drift.

- **New fixtures under `--async-imports` non-empty** carry three
  new emit fragments:
  1. Banner text: `// async-imports: supplied (...)` +
     `// async-fallback: <mode>` (`src/emit/js.rs:36`).
  2. `SuspensionBackends` frozen export (`src/emit/js.rs:249`).
  3. `Object.defineProperty(_exports, "_driver", ...)` on the
     returned bag (`src/emit/js.rs:1031`, `src/emit/transpile.rs:5109`).

  Consumer / Implementer additionally get the "prepare-asyncify"
  banner (allow-list + `wasm-opt` invocation) when the fallback needs
  the transform (`src/emit/js.rs:175`).

  Reference snapshots: `tests/expected/9X-consumer-jspi-asyncify/simple.mjs`,
  `tests/expected/9X-implementer-jspi-asyncify/simple.impl.mjs`,
  `tests/expected/9X-jspi-dual/bindings.mjs`.

- **.d.ts drift.** Consumer's `instantiate()` signature widens
  its first-arg union (§3 above). Implementer's `createImportBag`
  keeps its shape but the `memoryProvider` type gains a `driver`
  field; if you drive Implementer `.d.ts` consumers manually, add
  the field.

If a snapshot changes under `--async-fallback=none` after upgrading,
that's a bug — one of the emit gates leaked outside its
`!async_imports.is_empty()` guard. File it.

## 5. Deprecations

The `_suspend` and `_invoke` module-scope primitives
(`src/marshal.rs:453`, `src/marshal.rs:483`) are still emitted for
backward compatibility and remain the fallback the driver façade
uses when both JSPI and Asyncify are unavailable. But the wrap sites
themselves no longer emit `_suspend(...)` in the common path — the
per-instance `_driver.suspend(...)` façade (`SuspendSite::LocalDriver`
in Consumer / transpile, `SuspendSite::ProviderDriver` in
Implementer; `src/emit/js.rs:2093`) is what fires at every JSPI /
Asyncify wrap site.

The `SuspendSite::Legacy` shape (`_suspend(`) still exists in the
emitter but only fires under `AsyncFallback::None` for the
Implementer role, so byte-identical fixtures stay identical
(`src/emit/js.rs:1130`). New callers should reach the driver
through:

- `exports._driver` (Consumer / transpile) — non-enumerable escape
  hatch
- `memoryProvider.driver` (Implementer) — required field on the
  createImportBag second arg
- `SuspensionBackends.asyncify.bindInstance(instance, memName, reallocName, stackSize)`
  — the module-scope constructor used by Implementer callers and
  advanced Consumer harnesses

Downstream code latched onto the `_suspend` / `_invoke` global
primitives should migrate to `_driver.suspend` / `_driver.invoke`
where a per-instance driver is in reach. The globals are not
scheduled for removal in Phase B but their sole remaining purpose is
the "no backend at all" degrade path.

Similarly, the pre-Phase-A `emit_jspi_guard` function has been
renamed to `emit_suspension_guard` and now emits a documentary
comment instead of a throw (`src/emit/js.rs:129`). Callers relying on
the historical guard-text string (a common hook for detection
scripts) should switch to the new marker text or the
`SuspensionBackends` export.

## 6. Deferred work — what's still coming

Phase B is not finished when this doc lands. Three known follow-ups:

- **Export auto-wrap.** Suspending exports (a WIT-declared export
  that transitively calls a suspending import) are not
  transparently wrapped by the emit today. Callers must reach into
  `exports._instance.exports.<name>` and pipe it through
  `exports._driver.invoke(...)` themselves — see
  `tests/asyncify/run-consumer.mjs:81` for the reference pattern.
  A follow-up will lift this into the emitted export wrapper so
  `await exports.myFn(x)` just works on both backends. Tracked as
  Task #16 in the internal roadmap; a design will land as
  `docs/design-async-phase-b-export-autowrap.md`.

- **P3 async ABI — Phase C.** The `async func` keyword,
  `future<T>`, `stream<T>`, `error-context`, and the Canonical ABI
  scheduler-with-tasks are a separate work stream. Design is under
  review in `docs/design-async-phase-c.md` +
  `docs/design-async-phase-c-critique-*.md`. Phase B's
  sync-declared-Promise coverage is a strict subset — Phase C
  reuses the `_driver` seam but adds a scheduler + a P3-ABI-shaped
  wire format on top. Existing Phase B imports keep working.

- **Cross-browser CI matrix — PR 6.** Phase B's suspend/rewind
  tests currently run on Node with `delete WebAssembly.Suspending`
  as a non-JSPI simulation. Real Firefox / Safari / Workers coverage
  is deferred to a `tests/asyncify-browser.rs` gated on
  `WIT_JS_BINDGEN_BROWSER=firefox|safari|chromium|workerd`
  (design-async-phase-b.md §Test plan, §Sequencing item 6). Until
  it lands, treat "runs on Node" as the CI signal for the code
  paths; real-engine differences in microtask ordering and
  `WebAssembly.Function` availability are not yet checked in CI.

Multi-instance composed transpile output combined with
`--async-imports` also hard-fails today
(`src/emit/transpile.rs:4713`); the per-core-instance driver map
mentioned in the design (§Instance binding) is not yet wired. Single-
instance fixtures are the supported shape.
