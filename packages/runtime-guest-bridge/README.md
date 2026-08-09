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

- Host-observable notification when the guest drops an *imported*
  resource. The runtime-guest's
  `synthesize_resource_drop_trampoline` in wasm-cm handles canonical
  `resource.drop` internally against `CanonResourceRegistry::drop_own`
  and never calls back to the host, so per-plugin
  `[resource-drop]<res>` cleanup does not fire on guest drop today —
  a long-running component will leak file descriptors / sockets /
  GPU buffers between explicit teardowns. `buildWasiImpls` captures
  every polyfill drop fn in a structured
  `dropDispatchers: { [iface]: { [resource]: (h) => void } }` seam
  and ships `disposeImportedResource` /
  `disposeAllImportedResources` helpers so a caller can drive
  cleanup at instance teardown; a per-drop wire-up depends on
  wasm-cm exposing a drop observer on the JS driver surface. See
  `wasi-provider.ts`'s module docstring for the specifics.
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
