# `--role runtime-guest`

This role emits JS bindings that drive a wasm-cm component through
the `@tegmentum/wasmos-browser` runtime-guest driver — a portable
executor that lives in the browser (Node + Cloudflare Workers are
sibling lanes) and speaks the runtime-guest's own tagged byte-frame
codec, not the Component Model canonical ABI.

## What this role targets

The `consumer` and `implementer` roles emit JS that expects a
jco-decomposed core wasm module + `WebAssembly.instantiate(module,
_wasmImports)` with a canonical-ABI shape (linear memory + realloc
+ per-lift byte layouts). That path fundamentally requires jco to
unbundle the component into core modules before instantiation.

The `runtime-guest` role targets a different execution model. The
runtime-guest crate ships as a single portable `.wasm` — the
browser boots it, hands it component bytes, and lets it do its own
unbundling + instantiation in-guest. Host ↔ guest calls cross the
boundary as tagged byte frames through a small C-ABI:

- `wasmcm_parse_v2(bytes) -> componentHandle`
- `wasmcm_register_host_provider(interfaceName, funcCount) -> providerHandle`
- `wasmcm_instantiate_with_imports_v2(componentHandle, imports) -> instanceHandle`
- `wasmcm_call_export_v2(instanceHandle, name, argFrame) -> resultFrame`

`@tegmentum/wasmos-browser` wraps this ABI in a driver object with
`parseComponent`, `registerHostProvider`, `registerRouter`,
`instantiateWithImports`, `callExport` methods. This role's emitted
JS is what typed-lifts calls to that driver into typed method calls
on a class-based export surface.

## The byte-frame codec

Every call across the boundary carries a tagged wire frame:

```
[u32 total_bytes LE] [u32 count LE] [encoded_value * count]

encoded_value := [u32 tag LE] [tag-specific payload]
```

25 tags cover the full type surface (per the codec-gap
investigation, `elena-wasm/docs/investigations/runtime-guest-codec-vs-ducklink.md`):

| Tag | Arm       | Wire payload                                                           |
|----:|-----------|------------------------------------------------------------------------|
|   0 | Bool      | `u8 (0|1)`                                                             |
|   1 | S8        | `i8`                                                                   |
|   2 | U8        | `u8`                                                                   |
|   3 | S16       | `i16 LE`                                                               |
|   4 | U16       | `u16 LE`                                                               |
|   5 | S32       | `i32 LE`                                                               |
|   6 | U32       | `u32 LE`                                                               |
|   7 | S64       | `i64 LE`                                                               |
|   8 | U64       | `u64 LE`                                                               |
|   9 | F32       | `u32 bits LE` (NaN preserved)                                          |
|  10 | F64       | `u64 bits LE`                                                          |
|  11 | Char      | `u32 codepoint LE`                                                     |
|  12 | String    | `u32 len LE` + `u8 * len`                                              |
|  13 | List      | `u32 count LE` + `encoded_value * count`                               |
|  14 | Record    | `u32 field_count LE` + `{u32 name_len, name_bytes, encoded_value} * n` |
|  15 | Tuple     | `u32 count LE` + `encoded_value * count`                               |
|  16 | Variant   | `u32 case_index LE, u32 name_len, name_bytes, u8 has_payload, val?`    |
|  17 | Option    | `u8 has_value, encoded_value?`                                         |
|  18 | Result    | `u8 is_ok, u8 has_payload, encoded_value?`                             |
|  19 | Flags     | `u32 label_count LE` + `{u32 len, u8 * len} * label_count`             |
|  20 | Enum      | `u32 case_index LE, u32 name_len, name_bytes`                          |
|  21 | Own       | `u32 handle LE`                                                        |
|  22 | Borrow    | `u32 handle LE`                                                        |
|  23 | Stream    | `u32 handle LE` (Path-B minimal — element type out-of-band)            |
|  24 | Future    | `u32 handle LE` (Path-B minimal — element type out-of-band)            |

The encoding is deliberately verbose (labels + indices for
enum/variant, name-tagged record fields): the guest cannot consult
the host's parsed component type table when servicing an export
call, so the wire format has to be self-describing.

Every emitted `.mjs` inlines its own copy of this codec (`encodeFrame`
/ `decodeFrame` / `encodeValue` / `decodeValue`). The generated
module has no external runtime dependency — the whole point of this
role is to retire `@bytecodealliance/jco` + `@tegmentum/wasi-polyfill`
from the browser lane, so it does not swap them for a different
runtime dep either.

## What the emitter produces

For a WIT world named `w`, the emitter writes
`w.runtime-guest.mjs` + `w.runtime-guest.d.ts` with three main
exports:

### 1. `bindRuntimeGuest(driver, instanceHandle)`

Returns a typed export facade. For a fixture world like

```wit
package local:demo;
world w {
  record point { x: f32, y: f32 }
  export translate: func(p: point) -> point;
}
```

the emitted `translate` looks like:

```js
export function bindRuntimeGuest(driver, instanceHandle) {
  const _api = {};
  _api["translate"] = function translate(p) {
    const _args = encodeFrame([_encode_point(p)]);
    const _raw = driver.callExport(instanceHandle, "translate", _args);
    const _vs = decodeFrame(_raw);
    if (_vs.length === 0) return undefined;
    if (_vs.length !== 1) throw new Error("runtime-guest: expected 1 return, got " + _vs.length);
    return _decode_point(_vs[0]);
  };
  return _api;
}
```

For interface-typed exports (`export foo;` where `foo` is a
package-level interface), the emitter nests them under a key that
matches the runtime-guest's export naming convention:
`<pkg>:<ns>/<iface>#<fn>`. That's the same convention the
`form-recovery` demo hand-authored.

### 2. `registerHostProviders(driver, impls)`

For every imported interface, registers a host provider and a
router with the driver. Returns a `{ [interfaceName]: providerHandle }`
map that the caller passes into `driver.instantiateWithImports`:

```js
const handles = registerHostProviders(driver, {
  "wasi:cli/environment@0.2.6": {
    getEnvironment() { return [["FOO", "bar"]]; },
  },
});
const instanceHandle = driver.instantiateWithImports(componentHandle,
  Object.entries(handles).map(([interfaceName, providerHandle]) =>
    ({ interfaceName, providerHandle })));
```

The router decodes the incoming arg frame, dispatches to the
matching function in `impls[interfaceName]` by `funcIdx`, and
encodes the result back into a return frame — inside a single
`switch` per interface.

The router covers **freestanding functions AND every resource
operation**: `[method]<res>.<name>`, `[constructor]<res>`, and
`[static]<res>.<name>`. Freestanding entries land under their
`safe_ident` name (`getEnvironment`); resource entries keep the
WIT flat form verbatim (`impls[iface]["[method]input-stream.read"]`)
so a `@tegmentum/wasi-polyfill` plugin's `getImports()` output can
be handed straight through as `impls`. `funcCount` +
per-`funcIdx` case ordering match the wire order the runtime-
guest's `resolve_interface_func_slot` walks — i.e., wit-parser's
`Interface.functions` IndexMap insertion order, which is WIT-
source order. `[resource-drop]<res>` is NOT routed through the
provider — canonical `resource.drop` is handled by the runtime's
`synthesize_resource_drop_trampoline`, so it never consumes a
func slot.

For every method or borrow-taking freestanding call, the router
decodes the corresponding `own`/`borrow` arg to its raw u32
handle before invoking the impl. A `[constructor]<res>` impl
may return either a raw u32 handle or a wrapper instance whose
`.__handle` field is the handle — the emitted encoder accepts
either shape and wire-encodes as `own`.

### 3. Resource wrapper classes

Every WIT resource gets a JS class:

```js
export class Counter {
  constructor(driver, instanceHandle, handle, opts) { ... }
  static attach(driver, instanceHandle, initial) { ... }   // if constructor
  increment() { ... }
  value() { ... }
  [Symbol.dispose]() {
    // Fires `[resource-drop]counter` via the codec, then evicts
    // from the module-scope handle table.
  }
}
```

Handle lifecycle:

- A **module-scope handle table** (`_ht_<slug>`) per resource. The
  constructor `insert`s the wrapper; `[Symbol.dispose]` `remove`s
  it and calls `[resource-drop]<res>` on the driver so the
  runtime-guest evicts its own side.
- Collisions across interfaces (two `resource foo`, one in each of
  `alpha` and `beta`) are namespaced at class-name level
  (`AlphaFoo` / `BetaFoo`) so the module scope has no duplicate
  identifiers. Snapshot fixture:
  `tests/fixtures/34-cross-iface-resource-collision.wit`.

## Worked example

WIT (from `tests/fixtures/06-record.wit`):

```wit
package local:demo;
world w {
  record point { x: f32, y: f32 }
  export translate: func(p: point) -> point;
}
```

Emit:

```sh
wit-js-bindgen tests/fixtures/06-record.wit --role runtime-guest --out /tmp/out
# → /tmp/out/w.runtime-guest.mjs
# → /tmp/out/w.runtime-guest.d.ts
```

Consume from a browser workload:

```js
import { bootRuntimeGuestFromUrl } from "@tegmentum/wasmos-browser";
import runtimeGuestUrl from "@tegmentum/wasmos-browser/runtime-guest.wasm?url";
import { bindRuntimeGuest } from "./w.runtime-guest.mjs";

const { driver } = await bootRuntimeGuestFromUrl(runtimeGuestUrl);
const bytes = new Uint8Array(await (await fetch("/my-component.wasm")).arrayBuffer());
const componentHandle = driver.parseComponent(bytes);
const instanceHandle = driver.instantiateWithImports(componentHandle, []);

const api = bindRuntimeGuest(driver, instanceHandle);
const result = api.translate({ x: 1.5, y: -2.25 });
console.log(result); // { x: 1.5, y: -2.25 } — the component's translate impl
```

## Scope + deferred

Every WIT type constructor DuckLink's `libduckdb` world uses is
covered — the codec is a strict superset of DuckLink's WIT type
surface per the gap investigation. Specifically:

**Handled:** bool, s8/u8, s16/u16, s32/u32, s64/u64, f32/f64, char,
string; record, tuple, variant, enum, flags, option, result, list;
own<T>, borrow<T>.

**Deferred (v0.1):**

- **`stream<T>` / `future<T>`.** The codec has Path-B-minimal
  `u32 handle` arms today; a general element-typed lift is future
  work. DuckLink does not use either constructor.
- **Async imports** (`WebAssembly.Suspending` / JSPI). The
  runtime-guest driver is sync-shaped today. The `--async-imports`
  JSPI wrap in the canonical-ABI lane has no runtime-guest
  counterpart yet.
- **`error-context`.** The codec has no tag for it yet.

**Non-composable:** `--typed-client` is rejected in combination
with `--role runtime-guest` — the runtime-guest emitter already
produces a typed factory (`bindRuntimeGuest`) that speaks the
byte-frame codec, so a `LiveInstance`-shaped typed-client on top
of it would be a second, subtly-different typed surface.

## Snapshot + acceptance tests

Test suite in `tests/snapshots.rs`:

- `rg_*` — per-fixture snapshot pair
  (`tests/expected/<name>/w.runtime-guest.mjs` + `.d.ts`).
  Refresh with `BLESS=1 cargo test`.
- `runtime_guest_emitted_is_parseable` — self-contained
  bracket-balancer over every snapshot, catches
  arrow-returning-object-literal and similar syntax regressions
  that byte-identical snapshots would miss.
- `runtime_guest_round_trip` — Node-hosted end-to-end: emits
  `06-record` bindings, wires them to an echo-driver, checks a
  typed `translate` call round-trips both record fields through
  the codec. Skips if `node` is not on PATH.
- `runtime_guest_ducklink_acceptance` — emits DuckLink's
  `libduckdb` world through this role, asserts the expected
  surface (`bindRuntimeGuest`, `registerHostProviders`, inlined
  codec, per-type helpers for `colvec` / `column` / `duckvalue`
  — the hot types). Skips if the DuckLink WIT isn't locally
  available (override with `DUCKLINK_WIT=<path>`).

## Cross-links

- Runtime-guest codec source of truth:
  `wasm-cm/crates/wasmcm-runtime-guest/src/codec.rs`
- C-ABI export sites: `wasm-cm/crates/wasmcm-runtime-guest/src/exports.rs`
- Codec-gap investigation:
  `elena-wasm/docs/investigations/runtime-guest-codec-vs-ducklink.md`
- Reference consumer (hand-authored 7-tag codec, the shape this
  emitter automates + generalises):
  `examples/wasmos-browser/form-recovery/main.mjs`
- Browser driver:
  `examples/wasmos-browser/src/wasmcm-runtime-guest-loader.mjs`
