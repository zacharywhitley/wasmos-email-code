# @tegmentum/wasmcm-component-decoder

Zero-dependency, pure-JS **decoder** for Component Model binaries
(magic `\0asm`, version `0x0d`, layer `0x01`).

Turns a `component.wasm` blob into an object exposing:

- **Core module bytes** — one `Uint8Array` per embedded core module,
  ready for `WebAssembly.compile()`.
- **Top-level imports/exports** — decoded names (with attribute
  metadata: `implements`, `versionSuffix`, `externalId`) plus sort /
  extern-type discriminants.
- **Canonical ABI ops** — `lift`, `lower`, `resource.new/.drop/.rep`
  extracted verbatim (opts, type-idx, core-func-idx) so a JS lift/lower
  engine can consume them without re-parsing.
- **Nested components** — recursively decoded from section-4 payloads.
- **Section directory** — every top-level section's `{id, offset,
  payloadOffset, payloadLength}` for callers that want to walk the
  binary themselves.
- **Feature ledger** — deferred CM features encountered (`async`,
  `values`, unrecognised canon-op discriminants).

Universal: uses only Web-standard APIs (`WebAssembly`, `Uint8Array`,
`TextDecoder`). Runs in Node, Deno, Bun, browsers, and Cloudflare
Workers.

## Why this exists

`WebAssembly.compile()` only accepts core wasm (version `0x01`). A
component (version `0x0d`) is a *wrapper* around one or more core
modules plus a canonical-ABI IR that says how to lift/lower values
across imports and exports.

This package is the **decoder half** of the two-half design:

```
                              +----------------------------+
   .component.wasm  ------->  |  wasmcm-component-decoder  |  <- this repo
                              |  (pure JS, no wasm blob)   |
                              +-------------+--------------+
                                            |
                                            v
                            { coreModules[], imports[], exports[],
                              canon[], nested[], sections[] }
                                            |
                                            v
                              +----------------------------+
                              |  wit-js-bindgen `.instantiate()`
                              |  (typed lift/lower shim,   |
                              |   generated from WIT world)|
                              +----------------------------+
```

wit-js-bindgen already knows the WIT world statically. What it does
not know from a `.component.wasm` alone is which core module to hand
to `WebAssembly.compile`; this decoder answers that.

## Usage

```js
import { readFile } from "node:fs/promises";
import {
    decodeComponent,
    compileCoreModule,
    compileAllCoreModules,
} from "@tegmentum/wasmcm-component-decoder";

const bytes = new Uint8Array(await readFile("component.wasm"));
const decoded = decodeComponent(bytes);

// 1. Compile the primary core module.
const module0 = await compileCoreModule(decoded, 0);
//    or: const modules = await compileAllCoreModules(decoded);

// 2. Inspect the interface surface.
for (const im of decoded.imports) {
    console.log("import:", im.key, "→", im.externType.kind);
    // im.name.attrs.implements / versionSuffix / externalId if present
}
for (const ex of decoded.exports) {
    console.log("export:", ex.key, "sort=", ex.sort, "idx=", ex.index);
}

// 3. Hand to wit-js-bindgen's generated instantiate().
//    (Consumer side, `--role=consumer` output.)
//    The generated instantiate function typically takes:
//      - an async compileCore(bytes) callback
//      - an importObject keyed by wire-import name
//    Feed it decoded.coreModules[i] and match wire names by ex.key /
//    im.key. See wit-js-bindgen docs for the exact signature.
```

## Return shape

```ts
type DecodedComponent = {
    kind: "component";
    preamble: { version: [number, number]; layer: [number, number] };
    coreModules: Uint8Array[];
    imports: ExternRef[];
    exports: ExternRef[];
    canon: CanonEntry[];
    sections: SectionRef[];
    nested: DecodedComponent[];
    features: Set<string>;
};

type ExternRef = {
    kind: "import" | "export";
    name: {
        name: string;              // e.g. "wasi:filesystem/types@0.2.0"
        attrs: {
            form: 0 | 1 | 2;
            implements?: string;   // 🏷️
            versionSuffix?: string;// 🔗
            externalId?: string;   // 🏷️
        };
    };
    key: string;                   // shorthand for name.name
    externType?: {
        kind: "core-module" | "func" | "value-eq" | "value-type"
            | "type-eq" | "type-sub-resource" | "component" | "instance";
        // discriminant-specific fields
    };
    sort?: "core-func" | "core-table" | "core-memory" | ... ;  // exports only
    index?: number;                                            // exports only
    ascribed?: object | null;                                  // exports only
};

type CanonEntry =
    | { kind: "lift"; coreFuncIdx: number; opts: CanonOpt[]; typeIdx: number }
    | { kind: "lower"; funcIdx: number; opts: CanonOpt[] }
    | { kind: "resource.new" | "resource.drop" | "resource.rep"; typeIdx: number }
    | { kind: "opaque"; disc: number };
```

## Scope for this iteration

Covered:

- Preamble check (rejects core wasm / bad layer).
- Top-level section walker (all 13 section ids).
- Core-module extraction (verbatim `Uint8Array` payload).
- Nested-component recursion (section 4).
- Imports + exports: names (all three attribute forms), sort tags,
  extern-type discriminants, ascribed types on exports.
- Canon: `lift` / `lower` / `resource.new` / `.drop` / `.rep` fully
  decoded. Other canon ops are recognised structurally, added to
  `features`, and stop canon iteration — the remainder is opaque.

Deferred:

- Full type-section reconstruction (record / variant / list / etc.).
  For the full canonical-ABI IR, consumers should either drive the
  Rust parser via `@tegmentum/wasmcm-cm-host` + `runtime-guest.wasm`,
  or extend this decoder.
- Alias resolution, core-instance / component-instance graphs.
- Custom `component-name` subsection parsing.
- Async / streams / futures / error-context / thread canon ops
  (recognised but not decoded).
- Value / start sections (recognised but not decoded).

None of the deferred items block the primary use case (extract a
core module for `WebAssembly.compile`).

## Handoff to wit-js-bindgen

The output shape is intentionally aligned with wit-js-bindgen's
runtime input:

| wit-js-bindgen expects | decoder produces         |
|------------------------|--------------------------|
| async `compileCore(bytes)` callback | `decoded.coreModules[i]` — feed to `WebAssembly.compile` |
| `importObject` keyed by wire name | `decoded.imports[i].key` |
| export lookup by wire name | `decoded.exports[i].key` |
| lift/lower ops per export | `decoded.canon` (v0.1: lifts + lowers, plus opaque tail marker) |

## Ecosystem

- [`tegmentum/wasm-cm`](https://github.com/tegmentum/wasm-cm) — the
  Component Model implementation this decoder lives in.
- [`tegmentum/wit-js-bindgen`](https://github.com/tegmentum/wit-js-bindgen)
  — the typed JS binding generator this decoder feeds.
- Sibling packages under `hosts/`:
  - `js` — layer-1 `env.host_*` primitives for wasm-cm transpile output.
  - `js-cm` — layer-2 `wasmcm:host/component-runtime` impl (drives
    `runtime-guest.wasm`; the *runtime* half, complementing this
    *decoder* half).

## License

Apache-2.0.
