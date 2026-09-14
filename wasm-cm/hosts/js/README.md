# @tegmentum/wasmcm-host-shim

JavaScript implementation of `wasmcm:host/core-engine` so a wasm
module produced by `wasmcm-transpile` loads in any JS runtime.

Zero dependencies, ESM-only, universal (Node 20+, Deno, Bun,
browsers, Cloudflare Workers).

## The sandwich

```
+-----------------------------------------------+
|  application component (.wasm)                |
|  imports wasi:*, other CM interfaces          |
+---------------------+-------------------------+
                      |  packaged in
                      v
+-----------------------------------------------+
|  transpile output (single self-contained     |
|  core wasm; runtime-guest + component bytes) |
|  imports env.host_* (46 primitives)          |
+---------------------+-------------------------+
                      |  wasmcm:host/core-engine
                      v
+-----------------------------------------------+
|  @tegmentum/wasmcm-host-shim (this repo)     |
|  compiles / instantiates / calls inner core  |
|  modules via WebAssembly.compile / .instantiate |
+---------------------+-------------------------+
                      |  browser / Node / Deno / Bun / Workers
                      v
                    ...
```

## Usage

```js
import { createCoreEngineShim } from '@tegmentum/wasmcm-host-shim';

const bytes = await (await fetch('component.transpiled.wasm')).arrayBuffer();
const module = await WebAssembly.compile(bytes);

const shim = createCoreEngineShim();
const instance = await shim.linkAndInstantiate(module);

// Boot sequence (runtime-guest C ABI):
const ptr = instance.exports.__wasmcm_component_ptr.value;
const len = instance.exports.__wasmcm_component_len.value;

// Allocate an error slot in guest memory.
const errPtr = instance.exports.wasmcm_alloc(16, 4);
try {
    const componentHandle = instance.exports.wasmcm_parse_v2(ptr, len, errPtr);
    if (componentHandle === 0) throw new Error('parse failed');

    const instanceHandle = instance.exports.wasmcm_instantiate_v2(componentHandle, errPtr);
    if (instanceHandle === 0) throw new Error('instantiate failed');

    // Call a no-arg export (arg_frame_len = 0 = empty frame):
    const nameBytes = new TextEncoder().encode('translate');
    const namePtr = instance.exports.wasmcm_alloc(nameBytes.length, 1);
    new Uint8Array(instance.exports.memory.buffer, namePtr, nameBytes.length).set(nameBytes);
    const resultPtr = instance.exports.wasmcm_call_export_v2(
        instanceHandle, namePtr, nameBytes.length, 0, 0, errPtr,
    );
    // Decode result frame at (resultPtr, dv.getUint32(resultPtr)) ...
} finally {
    instance.exports.wasmcm_free(errPtr, 16);
}
```

## What this owns

The 46 `env.host_*` primitive imports the runtime-guest declares.
Each implementation is a thin wrapper over `WebAssembly.compile` /
`WebAssembly.instantiate` / calling instance exports, plus opaque
handle tables for `module`/`instance`/`func`/`memory`/`table`/`global`
resources.

## Scope for the current iteration

- Full 46/46 host_* imports implemented (see `src/primitives.mjs`).
- `WebAssembly.compile`/`instantiate`/call routed through the JS
  engine's native APIs.
- Handle tables freelist-backed, monotonic ids starting at 1
  (0 reserved for "null").
- Empty-imports-only instantiation, matching the runtime-guest's
  M11 scope (see `crates/wasmcm-runtime-guest/src/host_engine.rs`
  which returns `Unlinkable` for non-empty imports lists).
- Best-effort result tagging in `host_call` — JS's
  `WebAssembly.Function` doesn't expose type descriptors, so we
  infer from JS value shapes. Sufficient for MVP fixtures; a real
  component whose exports are called through `func_type_of` will
  need better introspection.
- Tables / globals are minimal — the CM synchronous MVP doesn't
  touch them from the canonical ABI, but the primitives don't panic
  if the guest pokes them.

## Deferred

- Component-level import forwarding (imports frame with non-empty
  list) — matches the runtime-guest's own gap.
- `host_func_type_of` returning meaningful types — blocked on JS
  type-reflection API.
- Fully-fledged capability slots — core-engine.wit has no capability-
  shaped ops today; when it grows some (e.g. debug tracing), the
  `capabilities` arg to `createCoreEngineShim` grows named slots.

## Ecosystem

- [`tegmentum/wasm-cm`](https://github.com/tegmentum/wasm-cm) — this
  repository; the Component Model implementation.
- [`tegmentum/wasm-cm` `crates/wasmcm-transpile/`](https://github.com/tegmentum/wasm-cm/tree/main/crates/wasmcm-transpile)
  — produces the wasm this shim satisfies.
- [`tegmentum/wit-js-bindgen`](https://github.com/tegmentum/wit-js-bindgen)
  — will emit typed loaders for the components this shim runs
  (`--role=consumer` for callers; `--role=implementer` for host WITs).
- [`tegmentum/browser-wit`](https://github.com/tegmentum/browser-wit)
  — browser-capability WIT interfaces the wasi-p2-* components ride
  on top of.

## License

Apache-2.0. See [`../../LICENSE`](../../LICENSE).
