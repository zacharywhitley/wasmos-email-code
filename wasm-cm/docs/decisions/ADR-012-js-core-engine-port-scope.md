# ADR-012 — JS Port of `wasmcm:host/core-engine`

- Status: **Proposed** (scoping)
- Date: 2026-07-27
- Depends on: [ADR-002](ADR-002-core-engine-boundary.md),
  [ADR-004](ADR-004-adapter-emission-strategy.md),
  [ADR-008](ADR-008-runtime-guest-wit-canonical-export.md)
- Related:
  [`wit/core-engine.wit`](../../wit/core-engine.wit),
  [`hosts/rust-cm/`](../../hosts/rust-cm/),
  [`hosts/js-cm/`](../../hosts/js-cm/),
  [`hosts/js/`](../../hosts/js/)

## Context

Per the `wasmcm-cm-host-family` design, each backend gets its own
`wit-bindgen`-driven implementation of `wasmcm:host/core-engine@0.1.0`
so that the single `adapter-wasm-cm.wasm` artifact composes uniformly.

Reference impl lives at `hosts/rust-cm/` (wasmtime), commit range
`8c3a7d0…` — `src/lib.rs` implements every WIT function on the
generated `bindings::wasmcm::host::core_engine::Host` trait against
the wasmtime component API.

The JS-side sibling `hosts/js-cm/` **already exists** and today
provides only the higher-level `wasmcm:host/component-runtime`
implementation (compile / instantiate / invoke via runtime-guest.wasm).
The `wit-js-bindgen --role=implementer` output at
`hosts/js-cm/generated/wasmcm-host-full.impl.mjs` already exposes hooks
for every core-engine op (see lines 1280..1495 of that file) and typed
them in `wasmcm-host-full.impl.d.ts`. The runtime object slot
`impls["wasmcm:host/core-engine@0.1.0"]` is unclaimed today — every op
throws `missing import` at first invocation.

This ADR scopes the work to fill that slot.

## Home directory

`hosts/js-cm/src/core_engine.mjs` — new module, sibling of
`component_runtime.mjs`. Public entry `createCoreEngine({ ... })`
mirrors `createComponentRuntime`'s factory shape. Wire it from
`hosts/js-cm/src/index.mjs` alongside the existing export list.

There is no case for a separate package. `hosts/js-cm/` already
targets universal JS runtimes (browser / Node / Deno / Bun / Workers)
and depends on `@tegmentum/wasmcm-host-shim` (layer-1). Core-engine's
underlying primitive is the built-in `WebAssembly.*` API, which is
present on every runtime the package already ships to.

The layer-1 `hosts/js/` package (raw `env.host_*` primitives that
runtime-guest imports) is **not** the target: it satisfies the C-ABI
that `wasmcm_runtime_guest.wasm` imports, not the WIT-level surface
that adapter-wasm-cm imports. The naming collision (`shim.mjs` exports
`createCoreEngineShim`) is unfortunate but structural; the two lanes
are independent.

## Function-by-function mapping to `WebAssembly.*`

Each WIT op from `wit/core-engine.wit` mapped to its JS API equivalent:

| WIT op | JS API | Notes |
|---|---|---|
| `query-engine-capabilities` | Static constant | V8/JSC/SM feature floor; no runtime API to enumerate. Hard-code `multi-value / reference-types / bulk-memory / multi-memory / simd / tail-call / gc = true`; `memory64 / threads / exceptions` = detect at boot. |
| `compile` | `WebAssembly.compile(bytes)` | Async in JS; synchronous in WIT — see Blocker 1. |
| `module-imports` | `WebAssembly.Module.imports(module)` | Returns `{ module, name, kind }`. `kind` is a string; map to `external-type` via a small typed-signature probe — no direct signature reflection. See Blocker 2. |
| `module-exports` | `WebAssembly.Module.exports(module)` | Same shape problem as imports. |
| `instantiate` | `new WebAssembly.Instance(module, importObject)` | Build `importObject` by walking `imports: list<extern-import>`. Function bindings route through dispatcher-frame; see below. |
| `instance-export-{func,memory,table,global}` | `instance.exports[name]` | Discriminate by `instanceof WebAssembly.{Memory,Table,Global,Function}`. Return `Option`, wrap in handle. |
| `func-type-of` | *(unavailable directly)* | `WebAssembly.Function.type()` exists in some engines under type-reflection proposal but is not baseline. Cache the type at handle-creation time from `module-exports`/`module-imports` reflection. |
| `call` | `func(...args)` | Direct JS call. Marshal `core-value` ↔ JS primitive per arm; V128 becomes a `BigInt64Array(2)` if v128 support present. |
| `memory-type-of` | `memory.type()` (type-reflection proposal) OR cache at handle-creation | Not universally available; cache preferred. |
| `memory-size-pages` | `memory.buffer.byteLength / 65536` | Pure arithmetic; no API call. |
| `memory-grow` | `memory.grow(delta)` | Returns previous size in pages; matches WIT return. |
| `memory-read` / `memory-write` | `new Uint8Array(memory.buffer, offset, len)` + `.slice()` / `.set()` | Bounds-check first; on out-of-bounds, return `Trap(MemoryOutOfBounds)`. |
| `memory-read-{u8,u16,u32,u64,f32,f64}` | `DataView(memory.buffer).get*(offset, /*littleEndian*/ true)` | Matches the reference impl's little-endian promise. |
| `memory-write-{u8,u16,u32,u64,f32,f64}` | `DataView.set*(offset, v, true)` | Same. |
| `table-type-of` | `table.type()` (type-reflection) OR cache | Same caveat as memory-type-of. |
| `table-size` | `table.length` | Trivial. |
| `table-grow` / `table-get` / `table-set` | `table.grow(delta, init)` / `table.get(i)` / `table.set(i, v)` | Reference impl currently returns Unsupported for these because funcref/externref construction is non-trivial across the WIT boundary — match that behavior initially. |
| `global-type-of` | `global.type()` (type-reflection) OR cache | Same caveat. |
| `global-get` / `global-set` | `global.value` (getter/setter) | Direct. |
| `guest-dispatch [constructor]` | Validate the passed Instance exports `wasmcm_dispatch: (i64, i32) → i32`, `wasmcm_alloc: (i32, i32) → i32`, `wasmcm_free: (i32, i32)`, `memory` | Follow reference impl `lib.rs:1180–1244` exactly — validate signature, register in ambient DispatcherRegistry, return handle. |
| Function-binding dispatch | Build closure that: `alloc → write frame → dispatch → read frame → free` | Reference impl `lib.rs:1083–1132` (`invoke_dispatch`). The dispatcher-frame v1 codec is language-agnostic; port `guest_dispatch.rs`'s `frame_layout / encode_frame / decode_frame` to `.mjs`. |

All six resource kinds (`module / instance / function / memory / table
/ global`) already have handle-table registries generated at
`impl.mjs:_ht_*`; each `[resource-drop]<kind>` hook is already wired
to `_ht_*.delete(handle)`. Implementation code only needs to `_ht_*
.insert(rec)` on the create path — no manual disposal plumbing.

Follow the pattern that `hosts/js-cm/src/resources.mjs` establishes
for Component/Instance in the component-runtime side (`makeRegistry`
+ `insert / get / delete`).

## Top three blockers

1. **Sync-only WIT vs. async `WebAssembly.compile`.** The WIT signature
   `compile: func(bytes) → result<module, error>` is sync. The
   ergonomic JS API is `WebAssembly.compile(bytes) → Promise<Module>`.
   The sync sibling `new WebAssembly.Module(bytes)` exists but is
   **blocked in the main thread on browsers** for modules over 4KB —
   Workers / Node / Deno / Bun / Workers allow it. Since `adapter-wasm-cm`
   invokes `compile` synchronously across the WIT boundary via
   `wit-js-bindgen`, the JS impl **must** use the sync form. Downstream
   restriction: JS core-engine cannot run on a browser main thread with
   modules >4KB. Either (a) require Worker deployment on browsers (aligns
   with existing wasmos-host-js SAB architecture and JSPI recommendation
   — see memory `jspi-workers-recommendation`), or (b) require callers
   to pre-warm the module cache. Recommend (a). This is worth flagging
   in ADR-013 too — WAMR side lacks async APIs entirely, so it doesn't
   hit this specific bind.

2. **`module-imports` / `module-exports` return `external-type` with
   full func-type signatures — the JS `WebAssembly.Module.imports/
   exports` API returns only `kind: "function" | "memory" | ...` with
   no signature detail.** For memory/table/global the JS type-reflection
   proposal exposes `.type()` but is not baseline across V8/JSC/SM. For
   function signatures, JS gives nothing. Two options: (a) require the
   type-reflection proposal at boot and error if absent (Node 22+,
   Deno, modern Chrome/Safari — but not older Firefox); (b) do a
   probe-and-cache dance using tiny synthesized `WebAssembly.Module`s
   that re-export the imported function through an inspectable
   trampoline (the pattern is already used in `hosts/js/src/shim.mjs`
   for `makeTypedI32ToI32`, lines 25–40). Recommend (a) with a soft
   fallback to (b) for `funcref`/`externref` details. Either way,
   requires a runtime-capabilities probe at boot.

3. **Function-binding via `guest-dispatch` needs synchronous re-entry
   into the guest's `wasmcm_dispatch` from inside a host function that
   was itself called by the guest.** In JS this works trivially because
   both sides share a single JS call stack, but the codec (dispatcher-
   frame v1) must be byte-identical to `hosts/rust-cm/src/guest_dispatch
   .rs` — the same `adapter-wasm-cm.wasm` writes frames on the guest
   side. Requires a straight port of `frame_layout`, `encode_frame`,
   `decode_frame`, and the value-arm bytecodes. Not conceptually hard,
   but the alignment / padding rules leave zero room for error.
   Recommend gating on a shared golden-vector suite; treat the Rust
   test at `hosts/rust-cm/tests/` as the reference oracle and run the
   same vectors in JS.

## Sketch — module scaffold

```js
// hosts/js-cm/src/core_engine.mjs
import { makeRegistry } from "./resources.mjs";
import { encodeDispatchFrame, decodeDispatchFrame, frameLayout }
    from "./dispatcher_frame.mjs";  // new — port of guest_dispatch.rs

export function createCoreEngine(options = {}) {
    const modules   = makeRegistry();
    const instances = makeRegistry();
    const functions = makeRegistry();
    const memories  = makeRegistry();
    const tables    = makeRegistry();
    const globals   = makeRegistry();
    let activeDispatcher = null;  // { instanceHandle, exportName }

    const coreEngine = {
        Module: class {}, Instance: class {}, Function: class {},
        Memory: class {}, Table: class {}, Global: class {},
        GuestDispatch: class { constructor(inst, name) { /* validate */ } },

        queryEngineCapabilities() { /* static + probe */ },
        compile(bytes) {
            try {
                const mod = new WebAssembly.Module(Uint8Array.from(bytes));
                const rec = { inner: mod };
                modules.insert(rec);
                return { tag: "ok", val: rec };
            } catch (e) {
                return { tag: "err", val: { tag: "compile", val: String(e) } };
            }
        },
        // ...one method per WIT op, ~30 total, ~250 LOC estimate
    };
    return { coreEngine };
}
```

Wire into `hosts/js-cm/src/index.mjs`:

```js
export { createCoreEngine } from "./core_engine.mjs";
```

And on the consumer side, populate the impls bag:

```js
const { coreEngine } = createCoreEngine();
const { componentRuntime } = createComponentRuntime({ runtimeGuest });
const importBag = createImportBag(
    {
        "wasmcm:host/core-engine@0.1.0":       coreEngine,
        "wasmcm:host/component-runtime@0.1.0": componentRuntime,
        "wasmcm:host/types@0.1.0":             {},
    },
    memoryProvider,
);
```

## Rollout

1. Port `dispatcher-frame v1` codec to `dispatcher_frame.mjs` +
   golden-vector tests cross-checked against Rust.
2. Implement `core_engine.mjs` with all ~30 ops. Estimated 250–350 LOC
   (matches memory note's "thin ~200-300 LOC per language").
3. Reuse handle-table registrations `makeRegistry` pattern from
   `resources.mjs`.
4. Boot-time capability probe: type-reflection availability, sync
   `new WebAssembly.Module` size ceiling, v128 support, threads.
5. Cross-backend conformance smoke: compose `adapter-wasm-cm.wasm`
   against the JS impl via `wac plug` and run the same fixtures
   the Rust impl passes.

## Enforcement

Each new op must map to a specific `WebAssembly.*` call or documented
absence + graceful `unsupported-feature` return. Follow the reference
impl's "trap surface is opaque + enumerated" rule (ADR-002): any
JS-side exception becomes `Trap(Other(msg))`.

## Related

- [`wasmcm-cm-host-family`](../../.claude/wasmcm-cm-host-family.md)
  memory note — family framing
- [`jspi-workers-recommendation`](../../.claude/jspi-workers-recommendation.md)
  memory note — the Workers runtime-detection story that Blocker 1
  intersects with
- [ADR-011](ADR-011-native-cm-passthrough.md) — pass-through for
  native-CM hosts; JS via jco is one such candidate that could
  short-circuit this whole layer on browsers eventually
