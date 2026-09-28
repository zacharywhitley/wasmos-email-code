# @tegmentum/zenoh-wasm

Zenoh pub/sub over WebAssembly Components + [JSPI](https://github.com/WebAssembly/js-promise-integration).

## What's new in `0.1.0-alpha.2`

- **Cross-session pub/sub works** — two independent wasm sessions can
  pub/sub through a shared `zenohd`. Opt in via `Session.open({
  pump: true })`; see the "Cross-session pub/sub" section below.
- **`session.get` / `session.declareQueryable`** — full query/reply
  surface on the wrapper (M8-wrapper; WIT landed in M7).
- **`session.closeAsync` + `session.closeWithAck`** — awaitable close
  and application-layer goodbye handshake (M8 + M9-close-ack).
- **Auto-reconnect** — `Session.open({ reconnect: { enabled: true }})`
  re-opens the raw session and re-declares subscriptions on
  WebSocket close (M8).
- **JSPI concurrency guard** — overlapping suspending calls no longer
  deadlock; the wrapper serializes them per-session (M10-interim).
- **~5× smaller bundle** — 828 KiB gzipped, down from 1.56 MiB
  (M8-size; `wasm-opt -Oz` + size-tuned `[profile.release]`).
- **~180× faster `Session.open`** — ~55 ms, down from ~10 s (M14
  patch 0023).

Full detail in [`CHANGELOG.md`](./CHANGELOG.md).

A friendly TypeScript surface around a jco-transpiled Zenoh session
component. Runs in:

- Chrome 137+ / Chromium Edge 137+ (JSPI stable)
- Firefox 141+ (with `javascript.options.wasm_js_promise_integration=true`)
- Node.js 22.4+ (built-in global `WebSocket`, stable JSPI)
- Deno 2.0+ (V8-based, global `WebSocket`, stable JSPI)

Not supported: Safari (JSPI not shipped yet), Bun (JavaScriptCore's
JSPI is still landing).

Self-contained: the package ships a pre-transpiled ~7 MiB wasm bundle
plus JS glue. No `cargo`, `wasm-tools`, `jco`, or Rust toolchain
required at install time.

## Installation

`@tegmentum/zenoh-wasm` is currently published on **GitHub Packages**
(`npm.pkg.github.com`), not npmjs.com. Consumers need to configure npm
to resolve scoped `@tegmentum/*` packages against GitHub's registry.

### 1. Configure the registry

Add a line to your project's `.npmrc` (create the file if it doesn't
exist — it sits next to `package.json`):

```
@tegmentum:registry=https://npm.pkg.github.com
```

Or run once and let npm write the entry for you:

```sh
npm config set @tegmentum:registry https://npm.pkg.github.com
```

### 2. Authenticate (only for private consumers)

Public GitHub Packages allow anonymous read once you're inside the
GitHub ecosystem, but npm still expects a token when it hits
`npm.pkg.github.com`. Create a
[personal access token](https://github.com/settings/tokens) with the
`read:packages` scope and add it to `~/.npmrc` (user-level, NOT the
project `.npmrc`):

```
//npm.pkg.github.com/:_authToken=YOUR_PAT_HERE
```

In CI, use the auto-provisioned `GITHUB_TOKEN` instead of a PAT:

```yaml
- run: echo "//npm.pkg.github.com/:_authToken=${{ secrets.GITHUB_TOKEN }}" >> ~/.npmrc
- run: npm install
```

### 3. Install

```sh
npm install @tegmentum/zenoh-wasm
```

Older Node (< 22.4)? Add the `ws` peer:

```sh
npm install @tegmentum/zenoh-wasm ws
```

### Migrating to npmjs.com

If/when the `@tegmentum` scope on npmjs.com is available and we
publish there, the `.npmrc` line becomes unnecessary and
`npm install @tegmentum/zenoh-wasm` will work out of the box. See
[`docs/milestone-9-github-packages.md`](../../docs/milestone-9-github-packages.md)
for the migration record.

## Hello world

```ts
import { Session, payloadAsString } from '@tegmentum/zenoh-wasm';

const sess = await Session.open({
    mode: 'client',
    connect: { endpoints: ['ext/ws://127.0.0.1:7447'] },
});

// Pub/sub
const sub = await sess.subscribe('demo/hello/**');
await sess.put('demo/hello/world', 'hello!');

for await (const sample of sub) {
    console.log(sample.keyExpr, payloadAsString(sample));
    break;
}
await sub.close();

// Query/queryable — sequential: declare the queryable, issue the
// get (delivers the query to the local queryable synchronously),
// drain one query, reply, then drain one reply.
const queryable = await sess.declareQueryable('demo/query/*');
const replies = await sess.get('demo/query/answer', undefined, {
    consolidation: 'none',
});
for await (const q of queryable) {
    await q.reply('pong', 'text/plain');
    q.finish();
    break;
}
for await (const r of replies) {
    if (r.ok) console.log('reply:', payloadAsString(r.ok));
    else if (r.err) console.warn('reply err:', r.err);
    break;
}
await replies.close();
await queryable.close();

await sess.close();
```

Full runnable examples in [`examples/`](./examples).

## Cross-session pub/sub (`pump: true`)

Two independent wasm sessions can pub/sub through a shared `zenohd`
router — but the wasm side needs to opt into a scheduler-drive pump
so tokio's timer wheel keeps advancing between JSPI-suspending
`recv` calls. Without the pump, the router's KeepAlive lease
expires at t≈10 s and the link drops:

```ts
const pub = await Session.open({
    mode: 'client',
    connect: { endpoints: ['ext/ws://127.0.0.1:7447'] },
    pump: true,                          // required for cross-session
});

const sub = await Session.open({
    mode: 'client',
    connect: { endpoints: ['ext/ws://127.0.0.1:7447'] },
    pump: true,
});

const rx = await sub.subscribe('demo/cross/**');
await pub.put('demo/cross/hello', 'world');
for await (const sample of rx) {
    console.log(sample.keyExpr, payloadAsString(sample));
    break;
}
```

The pump runs a persistent `setInterval` (500 ms) that calls a WIT
export driving one iteration of the wasm-side tokio scheduler. CPU
cost at idle is effectively unmeasurable (`0.0 – 0.1 %` on Node).
See [`docs/milestone-15-net-zruntime-distributed-pubsub.md`](../../docs/milestone-15-net-zruntime-distributed-pubsub.md)
for the design and
[`examples/m11-cross-session-{pub,sub}.mjs`](./examples) for
runnable demos.

**Default is `false`** — single-session consumers (e.g. a wasm session
subscribing to samples published inside the same session) don't need
it. A future milestone may flip the default for `client` mode.

## API surface

- `Session.open(config, options?)` → open a session. `config` is a JS
  object (typed as `SessionConfig`); the wrapper serializes it to
  JSON5. Options include:
  - `wsBinding` — `'auto'` (default), `'web'` (`globalThis.WebSocket`),
    `'ws'` (npm `ws` package), or a custom `WebSocketBinding`.
  - `pump` — `true` starts a scheduler-drive interval required for
    **cross-session** pub/sub. Default `false`. See the "Cross-session
    pub/sub" section above.
  - `reconnect` — `{ enabled, maxRetries?, backoffMs?, maxBackoffMs? }`
    for automatic reconnect + resubscribe on WebSocket close.
  - `debugConcurrency` / `strictConcurrency` — diagnostic toggles for
    the JSPI concurrency guard (see "Concurrency" below).
- `session.put(keyExpr, payload)` — publish. `payload` is
  `Uint8Array | string` (strings are UTF-8-encoded).
- `session.subscribe(keyExpr, options?)` → `Subscription` — an
  `AsyncIterable<Sample>`. Just `for await (const s of sub) { ... }`.
- `session.declareQueryable(keyExpr, options?)` → `Queryable` — an
  `AsyncIterable<Query>`. Each `Query` has `keyExpr`, `parameters`,
  `payload?`, `encoding?` fields and `reply(payload, encoding?)` /
  `replyError(msg)` / `finish()` methods.
- `session.get(selector, payload?, options?)` → `ReplyStream` — an
  `AsyncIterable<Reply>` where each `Reply` is
  `{ ok?: Sample, err?: string }`. `options.consolidation` is
  `'auto' | 'none' | 'monotonic' | 'latest'` — use `'none'` for
  single-session round-trips (see
  [docs/milestone-7-get-queryable.md](../../docs/milestone-7-get-queryable.md#6-consolidation--single-session-routing)).
- `subscription.close()` / `queryable.close()` / `replyStream.close()` /
  `session.close()` — idempotent teardown.
- `Sample` — `{ keyExpr, payload: Uint8Array, encoding, timestampNs?,
  sourceInfo? }`. Helpers: `payloadAsString(sample)`,
  `payloadAsJSON(sample)`.
- `session.closeWithAck({ peerKey, timeoutMs?, payload?,
  closeTimeoutMs? })` — Milestone-9 application-layer goodbye
  handshake. Issues a query on `peerKey`; on the first `ok` reply
  from a cooperating peer's queryable, invokes `closeAsync` and
  returns `{ ackObserved: true }`. On timeout throws
  `ZenohSessionError('close-ack-timeout')`. See the
  "Graceful close" section below.
- `ZenohSessionError` — Error subclass with `.tag`
  (`'config-parse' | 'connect-failed' | 'already-closed' |
  'invalid-key-expr' | 'close-ack-timeout' | 'other'`).

Advanced consumers can reach the raw jco surface via
`import { loadRaw } from '@tegmentum/zenoh-wasm'` — see
[`src/raw.ts`](./src/raw.ts).

## Graceful close (`closeWithAck`)

`session.close()` and `session.closeAsync()` unwind the local
transport; the PEER observes close via the TCP FIN as the WebSocket
tears down. If your deployment needs the caller to know that a
specific peer application (not just its transport layer) observed the
shutdown intent, use the Milestone-9 goodbye protocol:

```ts
// On the LEAVER side:
const result = await sess.closeWithAck({
    peerKey: 'sys/close-ack/peer-b',   // cooperating peer's ack key
    timeoutMs: 5000,                    // total budget for the round-trip
});
if (result.ackObserved) { /* peer replied — safe to exit */ }
```

`closeWithAck` performs a query/reply handshake and only calls
`closeAsync` internally after the first `ok` reply arrives. On
timeout it throws `ZenohSessionError` with `.tag === 'close-ack-
timeout'` and does NOT close the local session — the caller can
retry, escalate, or fall back to `closeAsync`.

**Cooperating-peer requirement.** The other side must have declared
a queryable on the agreed key that replies at least once (typical
convention: each side declares a queryable on
`sys/close-ack/<own-zid>` at startup and echoes any inbound query):

```ts
// On the RESPONDER side (e.g. at process startup):
const q = await sess.declareQueryable('sys/close-ack/peer-b');
(async () => {
    for await (const query of q) {
        await query.reply('ack:draining', 'text/plain');
        query.finish();
    }
})();
```

Deployments where the two sides don't know each other's ZIDs (or
don't share a naming scheme for ack keys) cannot use this API — build
peer discovery on top or fall back to `closeAsync`. See
[`examples/close-ack-example.mjs`](./examples/close-ack-example.mjs)
for a runnable same-process demo and
[`docs/milestone-9-close-ack.md`](../../docs/milestone-9-close-ack.md)
for the design rationale.

## Concurrency

All Session operations are serialized internally by a per-Session async
mutex. Calling `session.get(...)` while a `for await sub` loop is
polling in the background is safe — the get will queue behind the poll
and run when the wrapper is idle:

```ts
// Fine — the mutex prevents JSPI starvation.
const sub = await sess.subscribe('demo/**');
(async () => { for await (const s of sub) { /* ... */ } })();
const replies = await sess.get('demo/query/*'); // queues, does not deadlock
```

The underlying wasm is JSPI-suspending; two concurrent suspend points
would deadlock the shared wasm instance (jco's `--async-mode jspi`
model serializes suspenders per instance — see
[`docs/milestone-9-demo-app.md`](../../docs/milestone-9-demo-app.md#3-sessionget-a-concurrent-subscription-for-await-starves-the-beat-pump-s1)
§"friction 3"). The mutex added in Milestone 10-interim prevents this
transparently, at the cost of one microtask hop for uncontested calls
and one call-duration wait for contested calls.

**Debug logging.** Pass `debugConcurrency: true` to
`Session.open({...})` to log a `console.warn` line every time a call
queues behind another:

```
[zenoh-wasm] concurrent call queued: session.get(demo/answer) waiting for subscription.nextSample to complete
```

Off by default — mixing an in-flight get with a background subscription
drain always triggers the warning, which would be noise for consumers
not actively debugging.

**Fail-fast for diagnostics.** For reproducing a concurrency bug,
opt into a strict mode that throws instead of queueing:

```ts
sess.setStrictConcurrency(true);            // toggle at runtime
// -> ZenohSessionError('other',
//    'strict-concurrency: session.get(...) rejected —
//     mutex held by subscription.nextSample')
```

The thrown `ZenohSessionError.message` names the offending call site
AND the holder. Toggle back with `sess.setStrictConcurrency(false)` or
pass `strictConcurrency: true` to `Session.open` for a permanently
strict session.

See [`examples/concurrent-safe.mjs`](./examples/concurrent-safe.mjs)
for a runnable demo and
[`docs/milestone-10-interim-concurrency-guard.md`](../../docs/milestone-10-interim-concurrency-guard.md)
for the design rationale.

## Config

Accepts an idiomatic JS object serialized to JSON5 via
`JSON.stringify`. Only the fields the current session component
recognizes are typed (`mode`, `connect.endpoints`,
`listen.endpoints`, `id`); other upstream Zenoh knobs pass through
via `[key: string]: unknown`.

```ts
const config: SessionConfig = {
    mode: 'client',
    connect: { endpoints: ['ext/ws://router.example.com:7447'] },
    scouting: { multicast: { enabled: false } }, // arbitrary upstream key
};
```

For hand-crafted JSON5 (comments, trailing commas) pass
`{ configJson5: '...' }` instead.

## Endpoints

WebAssembly hosts currently support endpoints of the form
`ext/<url>` — the guest's link factory hands the URL to the
package's vendored WebSocket host-impl. For each such endpoint the
wrapper preconnects a WebSocket, awaits its `open`, and registers it
before `session.open()` runs — no consumer wiring required.

## Bundle size

Measured on the shipped v0.1.0-alpha.2 build (`gzip -9`). The M8 size
pass (`docs/milestone-8-size-optimization.md`) shipped a
size-optimized `[profile.release]` on the session component plus a
`wasm-strip` + `wasm-opt -Oz` pass in `scripts/regen-runtime.sh`; the
result is ~5× smaller than the alpha.1 baseline.

| Component                            | Uncompressed | Gzipped |
|--------------------------------------|-------------:|--------:|
| Session .wasm (core3, main)          |   2.02 MiB   | 784 KiB |
| ws-browser .wasm (core, guest)       |     34 KiB   |  14 KiB |
| WASI adapters (core2, core4)         |     16 KiB   |   8 KiB |
| jco JS glue (session.js)             |    234 KiB   |  27 KiB |
| Vendored host-impl (websocket.js)    |     10 KiB   |   4 KiB |
| **Total runtime (excl. wrapper)**    | **~2.32 MiB**| **~837 KiB** |

The TypeScript wrapper (`dist/`) adds ~30 KiB uncompressed / ~13 KiB
gzipped on top; the `npm pack` tarball comes in around 900 KiB
(see `npm pack --dry-run` for the exact number of the shipped
version — recorded in the CHANGELOG entry for each release).

Alpha.1 baseline was 6.57 MiB uncompressed / 1.57 MiB gzipped. Further
lift potential (dead-code stripping in upstream Zenoh, `wasm-opt`
`--enable-bulk-memory` passes, feature-gating unused transports)
tracked as post-beta work — target: <500 KiB gzipped.

## What's inside

```
@tegmentum/zenoh-wasm/
├── dist/                              # TypeScript build output
│   ├── index.{js,d.ts}                # public API entry
│   ├── session.{js,d.ts}
│   ├── subscription.{js,d.ts}
│   ├── sample.{js,d.ts}
│   ├── config.{js,d.ts}
│   ├── errors.{js,d.ts}
│   ├── raw.{js,d.ts}
│   └── host-impls/
├── runtime/
│   ├── wasm/                          # jco-transpiled bundle
│   │   ├── session.js
│   │   ├── session.core.wasm          # 55 KiB — ws-browser guest
│   │   ├── session.core2.wasm         # 12 KiB — WASI adapter
│   │   ├── session.core3.wasm         # 6.27 MiB — session guest
│   │   ├── session.core4.wasm         # 16 KiB — WASI adapter
│   │   ├── session.d.ts
│   │   └── interfaces/                # jco-generated .d.ts
│   └── host-impl/
│       └── websocket.js               # JSPI-aware Socket implementation
├── examples/
│   ├── node-hello.mjs
│   ├── browser-hello.html
│   └── README.md
├── package.json
└── README.md                          # you are here
```

## Bundler integration

The transpiled bundle uses relative import paths to reach its
`.core.wasm` sibling files (`new URL('./session.core.wasm',
import.meta.url)`). Bundlers must be told to preserve this shape.

Three worked examples ship under
[`examples/bundlers/`](./examples/bundlers) — each installs cleanly,
builds cleanly, and passes a Firefox-headless session.open + put +
subscribe round-trip via
[`scripts/m18-bundlers-e2e.sh`](../../scripts/m18-bundlers-e2e.sh):

- [`examples/bundlers/vite/`](./examples/bundlers/vite) — Vite 5.x.
  Needs `optimizeDeps.exclude`, `assetsInclude: ['**/*.wasm']`,
  `build.target: 'esnext'`, and — for local `file:` deps —
  `server.fs.allow`.
- [`examples/bundlers/webpack/`](./examples/bundlers/webpack) —
  Webpack 5. Needs `experiments.{asyncWebAssembly, topLevelAwait}`,
  `asset/resource` for `.wasm`, `parser.javascript.url: 'relative'`,
  `resolve.symlinks: false`, and a `NormalModuleReplacementPlugin`
  for `node:*` imports.
- [`examples/bundlers/esbuild/`](./examples/bundlers/esbuild) —
  esbuild ≥ 0.24. Needs `loader: { '.wasm': 'file' }` (NOT
  `binary`), `external: ['node:*']`, and a small copy plugin for
  the four wasm siblings.

Full landing doc + friction retro:
[`docs/milestone-18-bundlers.md`](../../docs/milestone-18-bundlers.md).

## Bundler-less (importmap)

Consumers who prefer a plain `<script type="module">` (no build
step) can copy [`pkg/importmap.snippet.html`](./pkg/importmap.snippet.html)
verbatim. Ships in two shapes:

- **Shape A (jsdelivr CDN)** — jsdelivr URLs; works once the package
  is on npmjs.com.
- **Shape B (locally installed)** — points at `/dist/...` and
  `/node_modules/@bytecodealliance/preview2-shim/...`; the exact
  layout the M9-M16a demo consumer app has always used.

Live regression test:
[`examples/importmap-hello.html`](./examples/importmap-hello.html)
(driven by the m18 e2e script's importmap step).

## Wire it up manually (advanced)

If you'd rather manage the WebSocket lifecycle yourself, import the
raw surface:

```ts
import { loadRaw } from '@tegmentum/zenoh-wasm';
// You'll also need to import the host-impl's registerPreconnected
// from '@tegmentum/zenoh-wasm/runtime/host-impl/websocket.js'.
```

The raw namespace mirrors the jco-generated `.d.ts` at
`runtime/wasm/session.d.ts`.

## Runtime & host requirements

- **JSPI**: WebAssembly.Suspending must be a constructor. Chrome
  137+, Firefox 141+ (with pref), Node.js 22.4+ (stable, unflagged),
  Node.js 22.0-22.3 (with `--experimental-wasm-jspi`).
- **WHATWG WebSocket**: `globalThis.WebSocket` or the `ws` npm
  package. Any implementation supporting `binaryType='arraybuffer'`,
  `addEventListener`, numeric `readyState`, and `close(code)`.
- **`@bytecodealliance/preview2-shim`**: transitive dep of the jco
  transpile output — this package declares it as a required dep.

## Related documentation

- `docs/milestone-5-p4-session-component.md` — the session
  component + WIT surface (raw shape).
- `docs/milestone-5-p5-browser-session.md` — the browser reference
  driver.
- `docs/milestone-6-node-session.md` — the Node.js reference
  driver.
- `docs/milestone-7-npm-package.md` — this package's design record
  (what the wrapper hides, and why).

## License

Dual-licensed under [EPL-2.0](https://www.eclipse.org/legal/epl-2.0/)
or [Apache-2.0](https://www.apache.org/licenses/LICENSE-2.0), per
upstream Zenoh.
