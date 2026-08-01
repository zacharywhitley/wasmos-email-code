# wit-js-bindgen

WIT → JavaScript / TypeScript bindings generator, aligned with
[`@tegmentum/wasm-cm`](https://github.com/tegmentum/wasm-cm)'s
canonical ABI implementation.

**Status:** MVP + interfaces + resources + async + **`include`** —
emits `.mjs` + `.d.ts` for WIT worlds using primitives, strings, lists,
records, tuples, enums, flags, variants, options, results,
interface-typed imports and exports, inline interfaces,
cross-interface `use`, resources (guest-exported classes and
host-imported handle-tabled classes, constructors, methods, statics,
`own`/`borrow`, `[Symbol.dispose]` lifecycle), `future<T>` /
`stream<T>` / `error-context` (async funcs → `Promise<T>`; streams →
`AsyncIterable<T>`; handle-tabled waitables on the wire), and world
composition via `include` (basic, `with { ... as ... }` rename,
transitive, and cross-package). Subtask scheduler is caller-supplied
runtime; JSPI or a shim is required to actually run async wire
end-to-end. Design lives in [`docs/design.md`](docs/design.md);
release-cadence coordination with wasm-cm in
[`docs/release-cadence.md`](docs/release-cadence.md).

## Usage

```
wit-js-bindgen <WIT_PATH> [--world <NAME>] [--role <ROLES>] \
               [--async-imports <SPEC>[,<SPEC>...]]... --out <OUT_DIR>
```

`WIT_PATH` is a `.wit` file or a WIT package directory. `--world`
defaults to the sole world in the package. `--role` accepts
`consumer` (default), `implementer`, or a comma-separated combination.
`--async-imports` (see below) opts individual imports into a
`WebAssembly.Suspending` wrap for JSPI hosts. Output goes under
`<OUT_DIR>`:

- Consumer: `<world>.mjs` + `<world>.d.ts` — call a wasm module that
  exports the WIT.
- Implementer: `<world>.impl.mjs` + `<world>.impl.d.ts` — satisfy a
  WIT that a wasm module imports.

The consumer-role emitted module exposes one entry point:

```js
import { instantiate } from "./w.mjs";

const module = await WebAssembly.compile(coreBytes);
const exports = await instantiate(module, {
    // world-level imports keyed by kebab-case name
    "log": (msg) => console.log(msg),
    // interface-typed imports keyed by fully-qualified interface id
    "wasi:io/streams": {
        "read": (stream, len) => /* ... */,
    },
});

// world-level exports called directly
exports.tick();
// interface-typed exports on nested objects, indexed by interface id
exports["wasi:http/incoming-handler"].handle(req);
```

The implementer-role emitted module exposes:

```js
import { createImportBag } from "./w.impl.mjs";

const box = { instance: null };
const bag = createImportBag(impls, {
    memory: () => box.instance.exports.memory,
    realloc: (o, os, a, s) => box.instance.exports.cabi_realloc(o, os, a, s),
});
box.instance = (await WebAssembly.instantiate(module, { ...bag })).instance;
```

Runtime canonical-ABI helpers (string transcode, list marshal,
record layout, variant discriminant, flags pack) are inlined into
each generated `.mjs` — no companion npm package to install.

### `--async-imports` (JSPI opt-in)

Some sync-declared imports are inherently async on some targets — a
browser or Cloudflare Workers host implementing
`wasmos:host/http#fetch` returns a `Promise`, but the WIT declares
the function as sync. `--async-imports` names those imports so the
emitted module wraps them in `WebAssembly.Suspending` (JS Promise
Integration). The WIT is untouched.

```
--async-imports 'pkg:name/iface[@ver]#fn'   # one function
--async-imports 'pkg:name/iface[@ver]'      # every function in an interface
--async-imports 'freestanding-fn'           # world-level import
```

Entries are comma-separated within a single flag and the flag may be
passed multiple times. The emitted module fails loud at load time on
hosts without `WebAssembly.Suspending`. For a JSPI import to actually
suspend the caller, the wasm export it is called from must be invoked
through `WebAssembly.promising(...)` — consumer-role bindings expose
the underlying instance as a non-enumerable `exports._instance` for
that purpose.

## What this owns

Takes a [WIT](https://component-model.bytecodealliance.org/design/wit.html)
world (or the WIT recovered from a component) and emits:

- TypeScript type definitions for the world's exports and imports.
- JavaScript marshaling code that lifts and lowers values across the
  component-model canonical ABI.

This is the isolated **Operation B** of the jco split described in
[`docs/design.md`](docs/design.md#the-jco-split): jco historically bundled
"understand the Component Model" (Operation A) with "emit JS bindings"
(Operation B). wasm-cm owns A; wit-js-bindgen owns B. Sharing the
canonical ABI truth (via a `wasmcm-canonical` crate dependency)
guarantees divergence-free lift/lower between the wasm side and the
generated JS side.

## The tegmentum wasm ecosystem

Ten repos, one concern each:

| Repo | Concern |
|------|---------|
| [`tegmentum/wasmos`](https://github.com/tegmentum/wasmos) | Portable `wasmos:runtime` WIT contract + native adapters (wasmtime, wamr, js) + example guests |
| [`tegmentum/wasm-cm`](https://github.com/tegmentum/wasm-cm) | Component Model implementation, portable, runs as wasm above a small core-engine ABI |
| [`tegmentum/wit-js-bindgen`](https://github.com/tegmentum/wit-js-bindgen) | **This repo** — WIT → JavaScript/TypeScript bindings generator, aligned with wasm-cm's canonical ABI |
| [`tegmentum/browser-wit`](https://github.com/tegmentum/browser-wit) | WIT contracts for cross-browser Web platform capabilities (fetch, crypto, time, console, …) |
| [`tegmentum/wasmjs`](https://github.com/tegmentum/wasmjs) | Ergonomic JS API — three layers (WebAssembly-mirror + `launch()` + fluent builder) composing the whole stack |
| [`tegmentum/wasmos-host-js`](https://github.com/tegmentum/wasmos-host-js) | Shared JS host runtime — `host:js` implementation, cap system, wasi-plumbing |
| ~~`tegmentum/wasmbrowsers`~~ | *Deprecated — superseded by this repo's [`examples/wasmos-browser`](examples/wasmos-browser) scaffold (`@tegmentum/wasmos-browser`).* |
| ~~`tegmentum/wasmworkers`~~ | *Deprecated — the Cloudflare Workers deploy shape lives at [`wasm-continuity/examples/deploy-cloudflare-workers`](https://github.com/tegmentum/wasm-continuity/tree/main/examples/deploy-cloudflare-workers).* |
| [`tegmentum/wasi-rs`](https://github.com/tegmentum/wasi-rs) | Portable Rust WASI 0.2 — wasm-cm's ADR-001 pattern applied to WASI; adapters for Endive (Java) and browser (JS) |
| [`tegmentum/wasi-polyfill`](https://github.com/tegmentum/wasi-polyfill) | WASI 0.2 surface for JS runtimes (migrating to modular wasm components) |

## License

Apache-2.0. See [`LICENSE`](LICENSE).
