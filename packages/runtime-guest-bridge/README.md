# `@wasmos/runtime-guest-bridge`

Runtime scaffolding for JS bindings emitted by
[`wit-js-bindgen --role runtime-guest`](https://github.com/tegmentum/wit-js-bindgen).

The emitter produces `<world>.runtime-guest.mjs` modules that speak
the [wasm-cm](https://github.com/tegmentum/wasm-cm) runtime-guest's
25-tag byte-frame codec directly, without a decomposition-and-jco
step. Every wire concern — the codec, per-type encoders and
decoders, the module-scope handle table backing exported-resource
wrapper classes — is inlined into that emitted `.mjs`. There is
deliberately no runtime codec dependency across the boundary; the
whole point of the runtime-guest role is to retire
`@bytecodealliance/jco` from the browser lane.

This package fills the two runtime gaps the emitter leaves open:

1. **WASI byte-frame provider** — `buildWasiImpls(polyfill,
   interfaces)` converts a
   [`@tegmentum/wasi-polyfill`](https://github.com/tegmentum/wasi-polyfill)
   `Polyfill` instance's per-interface plugin implementations into
   the `impls` shape the emitter's `registerHostProviders(driver,
   impls)` expects: interface-string keys, `safeIdent`-cased
   lowerCamelCase function keys, raw u32 resource handles.

2. **Host-side resource handle table** — `createHandleTable<T>()`
   gives host providers that implement *imported* resource types a
   reusable u32 handle space that mirrors the shape the emitter
   inlines into every generated `.mjs` for guest-*exported*
   resources. Downstream code that graduates a resource from
   "host-only" to "guest-visible" doesn't rebuild against a
   different contract.

3. **Imported-resource drop auto-wire** — `wireDropDispatchers(driver,
   instanceHandle, dispatchers, { resolveTypeIdx })` stitches the
   `dropDispatchers` map `buildWasiImpls` captures onto the driver's
   nm3-landing `onImportedResourceDrop` observer (wit-js-bindgen
   commit `e1b2a29` / wasm-cm commit `b633bc5`). Registers one
   fire-and-forget observer per `(iface, resource)` pair and returns
   a `dispose()` thunk that unregisters everything this call
   installed. Preferred over the caller-driven
   `disposeAllImportedResources` sweep on drivers that expose the
   observer — the sweep helper remains for host-initiated teardowns.

Supporting exports: type-only mirrors of the `RuntimeGuestDriver`
contract, a stub driver for tests (`makeStubDriver`), and name
conversion helpers (`safeIdent`, `parseWitFlatName`,
`toLowerCamel`) matching wit-js-bindgen's `safe_ident` exactly.

## Usage

```ts
import { createPolyfill, createSafePolicy } from "@tegmentum/wasi-polyfill/wasip2";
import { bootRuntimeGuestFromUrl } from "@tegmentum/wasmos-browser";
import runtimeGuestUrl from "@tegmentum/wasmos-browser/runtime-guest.wasm?url";
import {
  buildWasiImpls,
  buildImportBindings,
} from "@wasmos/runtime-guest-bridge";
import {
  bindRuntimeGuest,
  registerHostProviders,
} from "./my-component.runtime-guest.mjs";

// 1. Boot the portable runtime-guest executor.
const { driver } = await bootRuntimeGuestFromUrl(runtimeGuestUrl);
const componentBytes = new Uint8Array(
  await (await fetch("/my-component.wasm")).arrayBuffer(),
);
const componentHandle = driver.parseComponent(componentBytes);

// 2. Bridge wasi-polyfill's plugins onto the byte-frame protocol.
const polyfill = createPolyfill({ policy: createSafePolicy() });
const { impls } = await buildWasiImpls(polyfill, [
  "wasi:cli/environment@0.2.6",
  "wasi:clocks/monotonic-clock@0.2.6",
  "wasi:random/random@0.2.6",
]);

// 3. Register the providers + routers the emitter expects.
const handles = registerHostProviders(driver, impls);
const bindings = buildImportBindings(handles);

// 4. Instantiate and use the component through the typed export
//    facade the emitter produces.
const instanceHandle = driver.instantiateWithImports(componentHandle, bindings);
const api = bindRuntimeGuest(driver, instanceHandle);
```

## Scope + deferred

**Handled today (matching W1a v0.1 emitter contract):**

- Freestanding functions on imported interfaces — the full WASI
  interface surface (`wasi:random`, `wasi:clocks`, `wasi:cli`, and
  the freestanding functions of `wasi:filesystem`, `wasi:sockets`,
  `wasi:io`).
- Guest-exported resources (constructor + methods + drop) via the
  emitter-inlined per-class handle table.
- Host-side resource lifecycle management for imported resource
  types (`createHandleTable`).

**Deferred to a later revision:**

- Machine-readable `(interfaceName, resourceName) → typeIdx` map
  from the driver's introspection surface. The nm3 landing
  (wasm-cm `b633bc5` + wit-js-bindgen `e1b2a29`) closed the
  imported-resource-drop observer gap so `wireDropDispatchers`
  (see below) fires per-plugin cleanup on every guest
  `canon.resource.drop`, but the runtime's
  `wasmcm_instance_introspect` JSON body still surfaces resource
  types as WIT-text signatures rather than an indexed table.
  Callers must supply `resolveTypeIdx` themselves — typically
  threaded from a build-time component-parsing pass, a
  fixture-controlled table, or a downstream `driver.introspect`
  channel once one lands. Consumers wanting the older
  "cleanup at teardown" behaviour keep
  `disposeAllImportedResources` unchanged.
- Async `WebAssembly.Suspending` / JSPI routers — the runtime-guest
  driver is sync-shaped in v0.1, and this bridge's stub driver
  mirrors that. The JSPI-flavored driver at
  `@tegmentum/wasmos-browser` accepts `Promise<Uint8Array>` from
  routers, so async plugin implementations become available the
  moment the emitter's JSPI lane lands.
- `stream<T>` / `future<T>` / `error-context` — codec tags 23, 24
  are Path-B-minimal handle-only today; a general element-typed
  lift is future work in wasm-cm.

## Tests

```sh
pnpm --filter @wasmos/runtime-guest-bridge test
```

Six test files:

- `handle-table.test.ts` — insert / get / remove / has / entries /
  free-list re-use / `onEvict` semantics.
- `naming.test.ts` — kebab → lowerCamel + reserved-word suffix,
  bracket-marker classification.
- `wasi-provider.test.ts` — key + name shape shuffle,
  resource-op audit trail, missing/denied propagation.
- `integration-record.test.ts` — round-trip a record through a
  W1a-emitted binding against the stub driver + a byte-frame
  codec smoke sweep.
- `integration-counter-resource.test.ts` — full attach → method →
  dispose lifecycle against a W1a-emitted resource class.
- `integration-host-provider.test.ts` — the emitter's
  `registerHostProviders` router path end-to-end.

The `src/__tests__/fixtures/` directory holds verbatim copies of
W1a `--role runtime-guest` snapshot outputs (`06-record`,
`12-counter-resource`, `20-import-iface`); refresh them from
`~/git/wit-js-bindgen/.claude/worktrees/manual-w1a-runtime-guest-role/tests/expected/`
whenever the emit contract changes.
