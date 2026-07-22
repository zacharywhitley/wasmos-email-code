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
|  implements host-primitives against browser APIs |
|  no native code, no polyfills                    |
+---------------------------+----------------------+
                            v
+--------------------------------------------------+
|  browser globals  (crypto, performance, Date,    |
|                    console, fetch, ...)          |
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

Overriding the browser-facing implementations:

```js
const shim = createShim({
    crypto: {
        getRandomBytes(n) { return myPrng(n); },
    },
    time: {
        monotonicNowNs() { return BigInt(myClock()); },
        wallNowNs() { return BigInt(Date.now()) * 1_000_000n; },
        monotonicResolutionNs() { return 1n; },
    },
    console: {
        writeStdout(bytes) { myLogger.info(bytes); return bytes.length; },
        writeStderr(bytes) { myLogger.error(bytes); return bytes.length; },
    },
    process: {
        args: ["myapp", "--flag"],
        env: { PATH: "/opt/bin", HOME: "/home/user" },
        stdinRead: (maxLen) => new Uint8Array(0),
        exit: (status) => { /* observer only; ExitTrap is thrown either way */ },
    },
    fs: {
        open(dir, path, flags) { /* return { handle } or { err } */ },
        read(handle, maxLen) { /* return { bytes } or { err } */ },
        write(handle, bytes) { /* return { written } or { err } */ },
        close(handle) { return {}; },
        stat(handle) { /* return { kind, sizeBytes, mtimeNs } or { err } */ },
    },
    preopens: ["/"],
});
```

Every field is optional. Defaults use `globalThis.crypto`, `performance.now`,
`Date.now`, `console`, an empty environment, EOF stdin, and a filesystem
that always returns `NOT_FOUND`.

## Bare-core vs component-model mode

This adapter binds the **bare-core** shape: `wasi-p2-*.wasm` cross-compiled
directly with a synthetic `wasip2_host` import module. Same shape the
Endive adapter binds — see the architecture doc for the sandwich chain
end to end.

**Component-model mode** — the `wasi-p2-*-cm` sibling components that
import `wasip2:host/primitives@0.1.0` in canonical-ABI form — is future
work. Once [`tegmentum/wit-js-bindgen`](https://github.com/tegmentum/wit-js-bindgen)
grows a lit for the `host-primitives.wit` world, the shim can pick up
the generated JS glue and satisfy the component-model import shape too.
The primitive functions themselves stay unchanged; only the import
namespace changes.

## Gaps between host-primitives and browser-wit today

[`tegmentum/browser-wit`](https://github.com/tegmentum/browser-wit) ships
four packages today: `browser:crypto`, `browser:time`, `browser:console`,
`browser:fetch`. Those cover ~5 of the ~26 primitives. The rest
(`args_*`, `env_*`, `proc_exit`, `stream_stdin_read`, `fs_*`) live in
this adapter's private `process` / `fs` surfaces until browser-wit
grows corresponding interfaces (candidates: `browser:process`,
`browser:stdio`, `browser:storage`).

## Import-name convention

Every primitive is imported under module name `wasip2_host` and its
snake_case name (matching the Rust `#[link(wasm_import_module = ...)]`
attribute in `crates/wasi-p2-common/src/generated_host_primitives.rs`).
Strings and byte lists cross as `(len, read)` pairs — the guest calls
`_len` to size a buffer, then `_read(ptr, cap)` to fill it. See the
[architecture doc](../../docs/architecture.md#the-shape-of-wasip2hostprimitives)
for the reasoning.

## Testing

```sh
just build-wasm            # produce target/wasm32-unknown-unknown/release/wasi_p2_clocks.wasm
cd adapters/browser
npm test                   # or: node --test 'test/**/*.test.mjs'
```

The clocks smoke test is skipped (not failed) if
`wasi_p2_clocks.wasm` isn't on disk yet.

## The tegmentum wasm ecosystem

Eight repos, one concern each:

| Repo | Concern |
|------|---------|
| [`tegmentum/wasmos`](https://github.com/tegmentum/wasmos) | Portable `wasmos:runtime` WIT contract + native adapters (wasmtime, wamr, js) + example guests |
| [`tegmentum/wasm-cm`](https://github.com/tegmentum/wasm-cm) | Component Model implementation, portable, runs as wasm above a small core-engine ABI |
| [`tegmentum/wit-js-bindgen`](https://github.com/tegmentum/wit-js-bindgen) | WIT → JavaScript/TypeScript bindings generator, aligned with wasm-cm's canonical ABI |
| [`tegmentum/browser-wit`](https://github.com/tegmentum/browser-wit) | WIT contracts for cross-browser Web platform capabilities (fetch, crypto, time, console, …) |
| [`tegmentum/wasmos-host-js`](https://github.com/tegmentum/wasmos-host-js) | Shared JS host runtime — `host:js` implementation, cap system, wasi-plumbing |
| [`tegmentum/wasmbrowsers`](https://github.com/tegmentum/wasmbrowsers) | WasmOS on browsers — deploy target, Playwright cross-browser tests |
| [`tegmentum/wasmworkers`](https://github.com/tegmentum/wasmworkers) | WasmOS on Cloudflare Workers — deploy target, workerd tests |
| [`tegmentum/wasi-polyfill`](https://github.com/tegmentum/wasi-polyfill) | WASI 0.2 surface for JS runtimes (migrating to modular wasm components) |

## License

Apache-2.0.
