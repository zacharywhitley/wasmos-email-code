# Examples

Two copy-paste examples. Both open a session against a running `zenohd`
on a `ws/` locator, publish one message on `demo/hello/world`, receive
the local-echo sample, and exit cleanly.

## Prerequisite: a running `zenohd`

```sh
# from the workspace root:
cargo run --release --package zenohd -- \
    --no-multicast-scouting -l ws/127.0.0.1:7447
```

Any `zenohd` binary works — the package's e2e script (`scripts/m7-npm-package-e2e.sh`) uses `upstream/zenoh/target/release/zenohd`.

## Node (`node-hello.mjs`)

Requires Node.js 22.4+ (built-in global WebSocket + stable JSPI).

```sh
cd crates/zenoh-wasm-npm-package
npm install
npm run build
node examples/node-hello.mjs
```

Custom URL:

```sh
ZENOH_WS_URL=ws://127.0.0.1:7449/ node examples/node-hello.mjs
```

Expected output:

```
[hello] opening session to ws://127.0.0.1:7447/
[hello] session opened
[hello] subscribed to demo/hello/**
[hello] published "hello from node" on demo/hello/world
[hello] received: key=demo/hello/world payload="hello from node"
[hello] closed cleanly
```

## Browser (`browser-hello.html`)

Requires Chrome 137+, Firefox 141+ (with the pref
`javascript.options.wasm_js_promise_integration=true`), or Chromium-
based Edge 137+. Safari has no JSPI yet.

```sh
cd crates/zenoh-wasm-npm-package
npm install
npm run build
npx http-server . -c-1 -p 8080
# open http://localhost:8080/examples/browser-hello.html?ws=ws://127.0.0.1:7447/
```

The example uses an inline `<script type="importmap">` to resolve
package-relative imports (`@tegmentum/zenoh-wasm` and the WASI shim).
Real consumers using a bundler (Vite, Webpack, esbuild, Rollup) don't
need this — the bundler resolves the imports normally.
