# @tegmentum/wasmcm-cm-host

**JS implementation of `wasmcm:host/component-runtime`.**

Layer-2 companion to `@tegmentum/wasmcm-host-shim` (layer-1, raw
`env.host_*` primitives). This package drives `runtime-guest.wasm`
through layer-1 to expose Component Model semantics — compile, instantiate,
invoke — that a JS component loader (or `adapter-wasm-cm.wasm`) can consume.

## Sandwich

```
   adapter-wasm-cm.wasm  (or any JS-side CM consumer)
      │  imports wasmcm:host/component-runtime
      ▼
   @tegmentum/wasmcm-cm-host       (this package — layer-2)
      │  drives runtime-guest via layer-1
      ▼
   @tegmentum/wasmcm-host-shim     (layer-1 — 46 env.host_* impls)
      │
      ▼
   runtime-guest.wasm              (wasm-cm CM as wasm)
      │
      ▼
   Any JS runtime: browser / Node / Deno / Bun / CF Workers
```

## Usage sketch

```js
import { readFile } from "node:fs/promises";
import { bootRuntimeGuest, RuntimeGuest, createComponentRuntime }
    from "@tegmentum/wasmcm-cm-host";

const rtgBytes = await readFile(process.env.WASMCM_RUNTIME_GUEST_WASM
    ?? "../../target/wasm32-unknown-unknown/release/wasmcm_runtime_guest.wasm");
const booted = await bootRuntimeGuest(rtgBytes);
const rg = new RuntimeGuest(booted);
const { componentRuntime } = createComponentRuntime({ runtimeGuest: rg });

// componentRuntime now satisfies Impls["wasmcm:host/component-runtime@0.1.0"]
// per generated/wasmcm-host-full.impl.d.ts. Hand it to createImportBag from
// the generated wit-js-bindgen output when wiring adapter-wasm-cm.
const compiled = componentRuntime.compile([...myComponentBytes]);
// -> { tag: "ok", val: Component }
```

## MVP scope

Matches wasm-cm/hosts/rust-cm's Rust MVP semantically:

| Op | Status |
|---|---|
| `compile` | Real — routes through `wasmcm_parse_v2` |
| `instantiate` | Real for empty caps only; non-empty returns `unsupported-feature` |
| `invoke` | Real — Value codec encodes args, decodes results |
| `componentExportNames` | Stubbed empty |
| `instanceExportNames` | Stubbed empty |

Value type: 7 arms (v-i32, v-i64, v-f32, v-f64, v-string, v-bytes,
v-null) — mirrors `wasmos:runtime/types.value`. Aggregate return types
(record/variant/list-of-non-u8/etc.) surface as `unsupported-feature`.

## Layout

```
hosts/js-cm/
├── package.json
├── README.md
├── wit/                       vendored WITs; drives wit-js-bindgen regeneration
│   ├── component-runtime.wit
│   ├── core-engine.wit
│   └── deps/tegmentum-common/common.wit
├── src/
│   ├── index.mjs              public entry
│   ├── codec.mjs              ComponentValue codec (mirrors hosts/rust-cm/src/codec.rs byte-for-byte)
│   ├── resources.mjs          Component/Instance JS classes + handle registry
│   ├── runtime_guest.mjs      wraps runtime-guest's C ABI; layer-1-backed
│   └── component_runtime.mjs  the wasmcm:host/component-runtime impl
├── generated/                 wit-js-bindgen --role=implementer output (committed)
│   ├── wasmcm-host-full.impl.mjs
│   └── wasmcm-host-full.impl.d.ts
└── test/
    ├── unit.test.mjs
    └── smoke.test.mjs
```

## Regenerate bindings

```sh
wit-js-bindgen wit/ --world wasmcm-host-full --role=implementer --out generated/
```

## Constraints

- Zero runtime deps beyond `@tegmentum/wasmcm-host-shim` (layer-1).
- Universal runtime: `src/*.mjs` uses only Web-standard APIs (WebAssembly,
  DataView, Uint8Array, TextEncoder). Only `test/` and one default fallback
  in `runtime_guest.mjs` may touch `node:*`.
- Semantic parity with hosts/rust-cm — same MVP scope, same codec wire.
