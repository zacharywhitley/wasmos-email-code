# @tegmentum/wasi-p2-browser

The JavaScript edge of the [wasi-p2-rs](../../README.md) sandwich —
mirrors [`adapters/endive`](../endive/README.md) with JS instead of
Java, and browser / Node / Deno / Bun / Cloudflare Workers as the
target host instead of the JVM.

```
+--------------------------------------------------+
|  application component (Rust / C / Zig / Go)     |
|  imports wasi:cli, wasi:clocks, wasi:filesystem, |
|  wasi:io, wasi:random, ...                       |
+---------------------------+----------------------+
                            |  wasi:* @0.2
                            v
+--------------------------------------------------+
|  wasi-p2-* Rust crates (this repository)         |
|  compiled to wasm32-unknown-unknown              |
|  implement wasi:* semantics in guest Wasm        |
+---------------------------+----------------------+
                            |  wasip2:host/primitives
                            |  (~26 leaf ops)
                            v
+--------------------------------------------------+
|  JavaScript shim  (this package)                 |
|  routes primitives to browser-wit interfaces     |
+---------------------------+----------------------+
                            |  browser:crypto / :time / :console
                            |  browser:process / :stdio / :filesystem
                            v
+--------------------------------------------------+
|  browser-shaped host (real browser, Deno, Bun,   |
|  Node, Cloudflare Workers, ...)                  |
+--------------------------------------------------+
```

## Install

```sh
# package is private for now; consume via workspace path
```

## Usage

```js
import { createShim } from "@tegmentum/wasi-p2-browser";

const wasmBytes = await (await fetch("./wasi_p2_clocks.wasm")).arrayBuffer();
const module = await WebAssembly.compile(wasmBytes);

const shim = createShim();
const instance = await shim.linkAndInstantiate(module);

const nanos = instance.exports.wasi_clocks_monotonic_now();
console.log(`monotonic now = ${nanos} ns`);
```

## browserImpls shape

Every field is optional; defaults are browser-global-backed and safe on
web pages. Each nested slot corresponds exactly to a WIT interface in
[`tegmentum/browser-wit`](https://github.com/tegmentum/browser-wit) —
swap in your own impl to override behavior for that capability.

```js
import { createShim, FsError, IoError } from "@tegmentum/wasi-p2-browser";

const shim = createShim({
    // browser:crypto
    crypto: {
        getRandomBytes(len) { return myPrng(len); },
        getRandomU64() { return myPrng64(); },
    },
    // browser:time
    time: {
        monotonic: { now() { return BigInt(myClock()); },
                     resolution() { return 1n; } },
        wall:      { now() { return { seconds: 1_700_000_000n, nanoseconds: 0 }; } },
    },
    // browser:console  — text-level log routing, level enum
    console: {
        write(level, message) { myLogger[level](message); },
    },
    // browser:process
    process: {
        args: { count: () => 2, get: (i) => ["myapp", "--flag"][i] },
        env:  { count: () => 1,
                getAt: (i) => ["PATH", "/opt/bin"],
                lookup: (name) => name === "PATH" ? "/opt/bin" : undefined },
        exit: { exit(status) { /* observer only; ExitTrap is thrown either way */ } },
    },
    // browser:stdio  — byte-level; default line-buffers to console.log/error
    stdio: {
        stdin:  { read: (maxLen) => new Uint8Array(0) },
        stdout: { write: (bytes) => bytes.length },
        stderr: { write: (bytes) => bytes.length },
    },
    // browser:filesystem
    filesystem: {
        preopens: { count: () => 1, name: (i) => "/" },
        files: {
            open(dir, path, flags) { /* return u32 or throw FsError */ },
            read(fd, maxLen)       { /* return Uint8Array or throw FsError */ },
            write(fd, bytes)       { /* return u32 accepted or throw FsError */ },
            close(fd)              { /* return undefined or throw FsError */ },
            stat(fd)               { /* return { kind, sizeBytes, mtimeNs } or throw FsError */ },
        },
    },
});
```

Errors from `stdio` and `filesystem` impls are signalled by throwing
`IoError(tag)` / `FsError(tag, detail?)` — the shim maps them to the
host-primitives `host-error` variant. `open-flags` reach the impl as a
`browser:filesystem`-shaped object `{ read, write, create, truncate }`
(booleans), not the raw bit-mask the guest passes.

## Bare-core vs component-model mode

This adapter binds the **bare-core** shape: `wasi-p2-*.wasm` cross-compiled
directly with a synthetic `wasip2_host` import module. Same shape the
Endive adapter binds — see the architecture doc for the sandwich chain
end to end.

**Component-model mode** — the `wasi-p2-*-cm` sibling components that
import `wasip2:host/primitives@0.1.0` in canonical-ABI form — is future
work. Once [`tegmentum/wit-js-bindgen`](https://github.com/tegmentum/wit-js-bindgen)
emits glue for `host-primitives.wit`, the shim's per-interface impls
can be handed to that glue's imports bag verbatim. The primitive
functions themselves stay unchanged; only the import namespace changes.

## Import-name convention

Every primitive is imported under module name `wasip2_host` and its
snake_case name (matching the Rust `#[link(wasm_import_module = ...)]`
attribute in `crates/wasi-p2-common/src/generated_host_primitives.rs`).
Strings and byte lists cross as `(len, read)` pairs — the guest calls
`_len` to size a buffer, then `_read(ptr, cap)` to fill it. See the
[architecture doc](../../docs/architecture.md#the-shape-of-wasip2hostprimitives)
for the reasoning.

## Generated bindings

`generated/` holds [wit-js-bindgen](https://github.com/tegmentum/wit-js-bindgen)
output for each [browser-wit](https://github.com/tegmentum/browser-wit)
package — for each package, both `--role=consumer` (`<world>.d.ts` +
`<world>.mjs`) and `--role=implementer` (`<world>.impl.d.ts` +
`<world>.impl.mjs`) under `generated/<pkg>/`. Plus a hand-authored
`generated/index.d.ts` that composes the shapes the adapter cares about:

- `BrowserImplsWit` — strict WIT-conforming shape. Methods returning
  `result<T, E>` are `{tag:"ok",val:T} | {tag:"err",val:E}`. A wasm
  component satisfying browser-wit exposes exactly this.
- `BrowserImpls` — the adapter-side shape. Methods that would return
  `result<T, E>` throw `FsError`/`IoError` instead — idiomatic JS.
  See `src/errors.mjs` for the classes; the adapter maps them to
  `host-error` at the wasm boundary.
- `<Pkg>HostCmImpls` + `create<Pkg>HostImportBag` type aliases —
  re-exports from each `.impl.d.ts`. These are the shapes a CM path
  will consume; not wired at runtime today.

None of the generated `.mjs` files are used at runtime today. The
consumer `.d.ts` shapes back the JSDoc annotations on
`src/default-impls.mjs` and `src/shim.mjs`, enforced by
`npm run typecheck`. The implementer `.impl.mjs` `createImportBag`
helpers wait for the -cm crate path (CM-mode instantiation);
wiring is future work, blocked on a component-model instantiator
on the browser side.

Regenerate after any browser-wit change:

```sh
# From wasi-p2-rs root:
just wit-bindgen

# Or with an override binary:
WIT_JS_BINDGEN=/path/to/wit-js-bindgen \
BROWSER_WIT_DIR=../browser-wit \
  just wit-bindgen
```

The generated files are committed. A diff after `just wit-bindgen`
shows shape drift explicitly during code review.

## Testing

```sh
just build-wasm            # produce target/wasm32-unknown-unknown/release/wasi_p2_clocks.wasm
cd adapters/browser
npm test                   # or: node --test 'test/**/*.test.mjs'
```

The clocks smoke test is skipped (not failed) if
`wasi_p2_clocks.wasm` isn't on disk yet.

## The tegmentum wasm ecosystem

Nine repos, one concern each:

| Repo | Concern |
|------|---------|
| [`tegmentum/wasmos`](https://github.com/tegmentum/wasmos) | Portable `wasmos:runtime` WIT contract + native adapters (wasmtime, wamr, js) + example guests |
| [`tegmentum/wasm-cm`](https://github.com/tegmentum/wasm-cm) | Component Model implementation, portable, runs as wasm above a small core-engine ABI |
| [`tegmentum/wit-js-bindgen`](https://github.com/tegmentum/wit-js-bindgen) | WIT → JavaScript/TypeScript bindings generator, aligned with wasm-cm's canonical ABI |
| [`tegmentum/browser-wit`](https://github.com/tegmentum/browser-wit) | WIT contracts for cross-browser Web platform capabilities (fetch, crypto, time, console, process, stdio, filesystem) |
| [`tegmentum/wasmos-host-js`](https://github.com/tegmentum/wasmos-host-js) | Shared JS host runtime — `host:js` implementation, cap system, wasi-plumbing |
| [`tegmentum/wasmbrowsers`](https://github.com/tegmentum/wasmbrowsers) | WasmOS on browsers — deploy target, Playwright cross-browser tests |
| [`tegmentum/wasmworkers`](https://github.com/tegmentum/wasmworkers) | WasmOS on Cloudflare Workers — deploy target, workerd tests |
| [`tegmentum/wasi-p2-rs`](https://github.com/tegmentum/wasi-p2-rs) | Portable Rust WASI 0.2 — wasm-cm's ADR-001 pattern applied to WASI; adapters for Endive (Java) and browser (this package) |
| [`tegmentum/wasi-polyfill`](https://github.com/tegmentum/wasi-polyfill) | WASI 0.2 surface for JS runtimes (migrating to modular wasm components) |

## License

Apache-2.0.
