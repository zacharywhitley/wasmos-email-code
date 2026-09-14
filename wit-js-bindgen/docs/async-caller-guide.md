# Async caller guide — consuming the Phase B async emit

This guide covers the JS-side contract the generator emits when
`--async-imports` is combined with a `--async-fallback` mode. It is
the counterpart to `docs/design-async-phase-b.md` (design) and
`docs/async-migration.md` (upgrade steps for existing callers).

The scope of Phase B is: async imports that are declared sync in WIT
but happen to return a `Promise` in their JS implementation
(`wasmos:host/http#fetch` on a browser, for example). Phase C will
add first-class P3 async ABI support (`async func`, `future<T>`,
`stream<T>`); Phase B is about running today's sync-declared `Promise`
imports on hosts without JSPI.

## 1. The three backend modes

`--async-fallback=<mode>` (both `generate` and `transpile` verbs)
picks which suspension backends the emitted `.mjs` bundles. All three
modes are declared in `src/emit/mod.rs:43` (`AsyncFallback`).

| Mode | JSPI hosts | Non-JSPI hosts | Payload |
|------|------------|----------------|---------|
| `none` (default) | Suspend via `WebAssembly.Suspending` | Load succeeds; first suspending call throws | Smallest — no driver, no transform |
| `asyncify` | Suspend via JSPI, but the Asyncify driver plus instrumented wasm ship alongside | Suspend via the Asyncify driver over the transformed wasm | One transformed wasm blob + inlined driver |
| `dual` | Compile the pristine (untransformed) blob; suspend via JSPI | Compile the Asyncify blob; suspend via the driver | Two wasm blobs inlined side-by-side; transpile verb only |

Pick `none` when you only ship to JSPI-capable runtimes (Chrome,
Node ≥ 22, `--experimental-wasm-jspi` flags where required). Pick
`asyncify` when you must run on Safari, Firefox, older Node, or
Cloudflare Workers and are willing to pay the +10-30 % instrumentation
tax on JSPI hosts as well. Pick `dual` when both matter and payload
doubling is acceptable — JSPI hosts pay zero Asyncify overhead
because the pristine blob is the one that gets compiled.

Runtime-guest role hard-errors on `dual`; the byte-frame codec has no
JSPI/Asyncify split (`src/main.rs:374`).

## 2. CLI usage

### `--async-imports` grammar

Comma-separated within one flag; the flag may be passed multiple
times. Three entry forms, parsed by
`AsyncImports::from_specs` (`src/emit/async_imports.rs:104`):

```
--async-imports 'pkg:name/iface[@ver]#fn'    # exact function on an interface
--async-imports 'pkg:name/iface[@ver]'       # every function on the interface (wildcard)
--async-imports 'freestanding-fn'            # world-level import by kebab-case name
```

Interface namespaces compare as literal strings against the
`resolve.name_world_key(...)` output — the version suffix must match
exactly. `#fn` with an empty namespace is treated as world-level.
An unknown import in the spec is fail-soft: it never matches, no
error is raised.

### `--async-fallback` on each verb

- `generate --role=consumer/implementer`: `none`, `asyncify` (Dual
  degrades to Asyncify with a stderr warning; runtime-guest role
  rejects Dual up front).
- `transpile`: `none`, `asyncify`, `dual`. Dual is fully wired here
  — this is the intended home.
- `prepare-asyncify`: no `--async-fallback` — implied `asyncify`.

Concrete invocations:

```
# Consumer, JSPI-only (default).
wit-js-bindgen --role=consumer \
  --async-imports=wasmos:host/http@0.1.0#fetch,log \
  path/to/world.wit -o out/

# Transpile, universal (Dual).
wit-js-bindgen transpile \
  --async-imports='wasmos:host/http@0.1.0' \
  --async-fallback=dual \
  path/to/component.wasm -o out/bindings.mjs

# Implementer, non-JSPI hosts covered (Asyncify).
wit-js-bindgen --role=implementer \
  --async-imports=async-double \
  --async-fallback=asyncify \
  path/to/world.wit -o out/
```

## 3. Consumer role

`instantiate()` accepts a wider first-arg under `--async-imports`
than under sync-only builds (`src/emit/js.rs:754`): `WebAssembly.Module
| Promise<Module> | Uint8Array | ArrayBuffer | Response`. `Response`
routes through `WebAssembly.compileStreaming`; bytes route through
`WebAssembly.compile`.

Immediately after `WebAssembly.instantiate`, the emitter picks the
runtime backend and binds it into a per-instance driver
(`src/emit/js.rs:923`):

```js
const _backend = _selectSuspensionBackend(_instance);
const _memoryName  = _instance.exports.memory ? "memory" : null;
const _reallocName = _instance.exports.cabi_realloc
    ? "cabi_realloc"
    : (_instance.exports.realloc ? "realloc" : null);
_implDriver = (_backend !== "none" && _SUSPENSION_BACKENDS[_backend])
    ? _SUSPENSION_BACKENDS[_backend].bindInstance(_instance, _memoryName, _reallocName, 16384)
    : { suspend: _suspend, invoke: _invoke, abortAndReset: () => {} };
```

Import trampolines route through the `_driver.suspend(...)` façade
declared inside `instantiate()` (see `SuspendSite::LocalDriver`,
`src/emit/js.rs:2093`), so a JSPI-only build and an Asyncify build
share the same wrap-site source shape. JSPI wraps eagerly with
`new WebAssembly.Suspending(...)`; the Asyncify path defers to the
per-instance driver bound above.

### Reaching the driver from JS

The driver is exposed as a non-enumerable property on the returned
exports (`src/emit/js.rs:1031`):

```js
const exports = await instantiate(bytes, imports);
// Non-enumerable escape hatches:
exports._instance                      // the raw WebAssembly.Instance
exports._driver                        // { suspend, invoke, abortAndReset }
```

### Manually wrapping suspending exports (today's contract)

Consumer-role exports are *not* auto-wrapped in Phase B. A wasm
export that transitively calls a suspending import needs an active
`invoke` frame — JSPI's `WebAssembly.promising(...)` wrapper or the
Asyncify driver's `invoke` state-machine pump. The current contract:
route the raw core export through `_driver.invoke` yourself.

`tests/asyncify/run-consumer.mjs:81` is the reference:

```js
const result = await exports._driver.invoke(
    exports._instance.exports.call
)(21);
```

Under JSPI, `_driver.invoke(fn)` returns `WebAssembly.promising(fn)`;
under Asyncify it returns a closure that pumps
`suspend/await/rewind` until the export finishes. The two APIs are
identical from the caller's side.

Emit-side auto-wrap — the emitted export wrapper transparently
routing through `_driver.invoke` — is a follow-up (design will land
as `design-async-phase-b-export-autowrap.md`). Until then, callers
that want to await a suspending export must do the wrap themselves.

## 4. Implementer role

`createImportBag(impls, memoryProvider)` gains a new required
field on the second argument when `--async-fallback` needs a driver
(`src/emit/js.rs:1095`):

```js
if (!memoryProvider.driver || typeof memoryProvider.driver.suspend !== "function") {
    throw new Error(
        "createImportBag: --async-fallback=asyncify was configured at generate time; "
        + "supply memoryProvider.driver (see SuspensionBackends.asyncify.bindInstance)"
    );
}
```

The error surfaces at bag-construction time — before any suspending
wrap site can fire — pointing at the concrete fix. Construct the
driver via the exported `SuspensionBackends` registry:

```js
import { createImportBag, SuspensionBackends } from "./w.impl.mjs";

const instance = ...; // your WebAssembly.Instance
const driver = SuspensionBackends.asyncify.bindInstance(
    instance,
    "memory",          // export name for the linear memory
    "cabi_realloc",    // export name for realloc
    16 * 1024,         // stack scratch size (bytes); optional
);

const bag = createImportBag(impls, {
    memory:  () => instance.exports.memory,
    realloc: (o, os, a, s) => instance.exports.cabi_realloc(o, os, a, s),
    driver,
});
```

Wrap sites route through `SuspendSite::ProviderDriver` (`_mp.driver.suspend(...)`,
`src/emit/js.rs:2099`) so the caller-supplied driver is the single
source of truth.

## 5. Transpile role

Transpile owns the core-wasm bytes end-to-end, so the emit is
self-contained: `instantiate(imports)` compiles the embedded blob(s),
binds the driver, and returns the export bag. No caller-side
`memoryProvider` handoff.

`Dual` mode inlines both the pristine and the Asyncify-transformed
bytes as two base64 blobs (`src/emit/transpile.rs:4869`), then a
pre-compile `_selectBlob()` (`src/marshal.rs:750`) picks one before
`WebAssembly.compile` runs:

```js
// Inlined at module load — instance-free, safe to run pre-compile.
function _selectBlob() {
    if (typeof WebAssembly !== "undefined"
        && typeof WebAssembly.Suspending === "function"
        && typeof WebAssembly.promising === "function") return "jspi";
    return "asyncify";
}
const _preferredBackend = _selectBlob();
```

`_preferredBackend` is exposed post-instantiate as
`exports._activeSuspensionBackend` (`src/emit/transpile.rs:5131`).
Under single-blob Asyncify the same seam reflects the
post-instantiate `_selectSuspensionBackend(_instance)` answer instead.

Single-instance is the currently-supported shape — the transpile
emitter bails loudly when `--async-imports` combines with
multi-instance composed components (`src/emit/transpile.rs:4713`)
until the per-instance driver map lands.

## 6. `prepare-asyncify` — for Consumer / Implementer ownership

The `generate` verb never sees the caller's wasm bytes. If you ship
a `--role=consumer` or `--role=implementer` binding under
`--async-fallback=asyncify` and expect it to run on non-JSPI hosts,
the wasm the caller instantiates must have already been through the
same Binaryen pass the transpile role runs internally. Two ways:

**Recommended — use the CLI** (`src/main.rs:209`):

```
wit-js-bindgen prepare-asyncify \
  --async-imports=async-double \
  path/to/module.wasm -o out/module.asyncify.wasm
```

Accepts both raw core modules and single-level components; an empty
`--async-imports` is a no-op (byte-identical output). Requires the
`asyncify` cargo feature at build time OR
`WIT_JS_BINDGEN_WASM_OPT=/path/to/wasm-opt` in the environment.

**By hand** — run `wasm-opt` directly. The banner comment the
emitter injects at the top of every `--async-fallback=asyncify`
Consumer/Implementer emit (`src/emit/js.rs:175`) includes the exact
invocation:

```
wasm-opt --asyncify --pass-arg=asyncify-imports@$root.async-double \
  -O2 input.wasm -o output.wasm
```

The wire allow-list under `--pass-arg=asyncify-imports@<list>` uses
`mod.field` core-wasm-space names (not WIT-space), so the banner
enumerates them explicitly.

Library callers can access the same pipeline: `prepare_component_asyncify`
(`src/lib.rs:28`) for the full transform, `derive_asyncify_allowlist`
for just the resolved concrete `(mod.field)` list.

## 7. Runtime detection

Two seams let a caller introspect what shipped:

- **`SuspensionBackends`** — a frozen module-level export
  (`src/emit/js.rs:249`) exposing the JSPI and Asyncify backend
  entries the emitter inlined. `SuspensionBackends.jspi` is `null` on
  hosts without JSPI; `SuspensionBackends.asyncify` is `null` unless
  the module was emitted under `--async-fallback=asyncify` or `dual`.
  Frozen with `Object.freeze` so monkey-patching an `isAvailable`
  predicate can't silently flip the JSPI-first precedence chain
  across the module.

- **`exports._activeSuspensionBackend`** — non-enumerable post-bind
  observation (`src/emit/transpile.rs:5131`; transpile role only).
  Values: `"jspi"`, `"asyncify"`, `"none"`. Under Dual it reflects
  `_preferredBackend` (the pre-compile pick); under single-blob
  Asyncify it reflects the post-instantiate probe.

Both seams are stable public surface. The lower-level
`_SUSPENSION_BACKENDS` object and the `_suspend` / `_invoke`
module-scope primitives (`src/marshal.rs:398`) are still present but
deprecated — callers should reach for `_driver` / `SuspensionBackends`
instead. See `docs/async-migration.md` §5.
