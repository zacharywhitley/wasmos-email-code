---
milestone: M7-npm-package
date: 2026-07-30
topic: host
status: shipped
patches:
scripts:
  - scripts/m7-npm-package-e2e.sh
examples:
  - crates/zenoh-wasm-npm-package/examples/node-hello.mjs
  - crates/zenoh-wasm-npm-package/examples/browser-hello.html
prerequisite_milestones:
  - M6-node-session
  - M7-deno-session
followup_milestones:
  - M8-publish-checklist
  - M9-github-packages
summary: |
  Consumer-friendly `@tegmentum/zenoh-wasm` npm package — wraps the M5 P4
  session component, M5 P2b-ws link, and jco output behind a TypeScript
  surface (`Session.open`, `sess.subscribe`, `sess.put`, async-iterable
  subscriptions). Ships publish-ready with Node + Firefox-headless
  round-trips gated by `scripts/m7-npm-package-e2e.sh`; no new upstream
  patches.
---
# Milestone 7 — @tegmentum/zenoh-wasm npm package

Status: **shipped** (publish-ready, not yet published). Milestone 7
wraps the M5 P4 session component + M5 P2b-ws link component + M6
jco transpile output behind a friendly TypeScript surface, packaged
as `@tegmentum/zenoh-wasm`. A consumer never has to grok `wac plug`,
`jco --async-mode jspi`, the WHATWG WebSocket lifecycle, the
`option<sample>` polling shape, JSON5 serialization, or JSPI's
Promise/Suspending wrappers.

All patch-chain references in this doc are 0001..0019 applied to the
pinned submodule at tag `1.9.0`. Milestone 7 adds no new upstream
patches — the entire delta from M6 is TypeScript + jco output +
package plumbing.

The M7 round-trip is live in two forms:

- `crates/zenoh-wasm-npm-package/examples/node-hello.mjs` — Node.js
  hello world using the package's public API (`Session.open`,
  `sess.subscribe`, `sess.put`, async-iterable subscription).
- `crates/zenoh-wasm-npm-package/tests/browser-test.{html,mjs}` —
  Firefox-headless verification, same public API, driven by
  `tests/orchestrator.mjs`.

The turnkey reproducer `scripts/m7-npm-package-e2e.sh` runs both
against a live `zenohd` and prints
`session roundtrip OK (node + browser)`.

---

## Contents

1. The consumer surface (before/after)
2. Package structure and design decisions
3. Bundle size and performance
4. What we're NOT publishing
5. Docs consumer sees vs. docs internal to the workspace
6. Publishing checklist
7. What M8 (publish + real users + feedback) looks like

---

## 1. The consumer surface

The productization gap M7 closes.

### Before M7 — a real consumer's day-1 code

Using the raw M6 artifact directly. About 100 lines and requires the
consumer to know jco flags, WHATWG WebSocket wiring, the JSPI
suspend/resume shape, the JSON5 serialization step, and the
`option<sample>` polling pattern.

```js
import { registerPreconnected } from '../host-impl/websocket.js';
import { session } from '../js-out/session-node.js';

if (typeof WebAssembly.Suspending !== 'function') {
    throw new Error('JSPI required');
}

const WS_URL = 'ws://127.0.0.1:7447/';
const ws = new WebSocket(WS_URL);
ws.binaryType = 'arraybuffer';
await new Promise((res, rej) => {
    ws.addEventListener('open', () => res(), { once: true });
    ws.addEventListener('error', (e) => rej(new Error(e.type)), { once: true });
});
registerPreconnected(WS_URL, ws);

const configJson5 = `{ mode: "client", connect: { endpoints: ["ext/${WS_URL}"] } }`;
const sess = await session.open(configJson5);
const sub = await sess.subscribe('demo/hello/**');
await sess.put('demo/hello/world', new TextEncoder().encode('hello'));

const POLL_LIMIT = 200;
for (let i = 0; i < POLL_LIMIT; i++) {
    const s = await sub.nextSample();
    if (s) {
        console.log(new TextDecoder().decode(s.payload));
        break;
    }
    await new Promise((r) => setTimeout(r, 25));
}

await sub.close();
await sess.close();
```

Plus the consumer maintains the composed .wasm + jco transpile
flags themselves: knowing which imports are async, which exports
need `--async-exports`, which `--map` path to feed. Non-trivial.

### After M7 — the same consumer's day-1 code

```ts
import { Session, payloadAsString } from '@tegmentum/zenoh-wasm';

const sess = await Session.open({
    mode: 'client',
    connect: { endpoints: ['ext/ws://127.0.0.1:7447'] },
});

const sub = await sess.subscribe('demo/hello/**');
await sess.put('demo/hello/world', 'hello');

for await (const sample of sub) {
    console.log(payloadAsString(sample));
    break;
}

await sub.close();
await sess.close();
```

Wins layered in the wrapper:

- Config is a **typed JS object**, serialized to JSON5 automatically
  via `JSON.stringify` (JSON is a strict subset of JSON5).
- `sess.put` accepts `string | Uint8Array` — strings are UTF-8
  encoded via TextEncoder internally.
- Subscription is an **`AsyncIterable<Sample>`** — no polling loop,
  no `undefined` handling, no `setTimeout` yield.
- **WebSocket lifecycle is invisible.** The wrapper opens a
  WebSocket per `ext/<url>`, awaits `open`, registers it with the
  vendored host-impl. Consumer never types `new WebSocket(...)`.
- **JSPI presence is invisible.** The wrapper's raw import loads
  the transpiled bundle lazily, and the bundle's own top-level
  requires (WebAssembly.Suspending) surface as a clean error if
  absent instead of a raw `TypeError`.
- **Errors are Error subclasses.** `ZenohSessionError extends Error`
  with `.tag: 'config-parse' | 'connect-failed' | 'already-closed' |
  'invalid-key-expr' | 'other'` — idiomatic `try / catch` rather
  than pattern-matching on `{ tag, val }`.
- **Full `.d.ts` coverage** — every method, every field, every
  variant. IDE autocomplete works out of the box.

The `payloadAsString` / `payloadAsJSON` helpers cover the two
overwhelmingly common payload shapes (`text/plain`,
`application/json`) — a consumer that needs a different encoding
falls back to `new TextDecoder(encoding).decode(sample.payload)`.

---

## 2. Package structure and design decisions

```
crates/zenoh-wasm-npm-package/
├── package.json                          # @tegmentum/zenoh-wasm
├── README.md                             # consumer-facing docs
├── LICENSE                               # EPL-2.0 OR Apache-2.0
├── tsconfig.json
├── .gitignore, .npmignore
├── src/                                  # TypeScript sources
│   ├── index.ts                          # public API entry
│   ├── session.ts                        # Session class
│   ├── subscription.ts                   # Subscription (AsyncIterable)
│   ├── sample.ts                         # Sample interface + helpers
│   ├── config.ts                         # SessionConfig + serializeConfig
│   ├── errors.ts                         # ZenohSessionError
│   ├── raw.ts                            # lazy loader for the jco bundle
│   └── host-impls/
│       ├── websocket-web.ts              # globalThis.WebSocket
│       └── websocket-ws.ts               # ws npm package fallback
├── runtime/                              # baked-in runtime artifacts
│   ├── wasm/                             # jco --async-mode jspi output
│   │   ├── session.js                    # 193 KiB — jco glue
│   │   ├── session.core.wasm             #  55 KiB — ws-browser guest
│   │   ├── session.core2.wasm            #  12 KiB — WASI adapter
│   │   ├── session.core3.wasm            # 6.27 MiB — session guest
│   │   ├── session.core4.wasm            #  16 KiB — WASI adapter
│   │   ├── session.d.ts                  # jco-generated .d.ts
│   │   └── interfaces/                   # per-interface .d.ts
│   └── host-impl/
│       └── websocket.js                  # vendored JSPI-aware Socket
├── examples/                             # copy-paste consumer examples
│   ├── node-hello.mjs
│   ├── browser-hello.html
│   └── README.md
├── tests/                                # regression harness
│   ├── browser-test.html
│   ├── browser-test.mjs
│   └── orchestrator.mjs
├── scripts/
│   └── regen-runtime.sh                  # refresh runtime/wasm from workspace
└── dist/                                 # gitignored — tsc output
```

### Design decision: Option A (bake) vs Option B (build-at-install) vs Option C (post-install download)

**Shipped: Option A — bake the pre-transpiled wasm + jco glue
directly into the package under `runtime/`.**

The three candidates the M7 brief asked me to weigh:

- **Option A — bake**: package tarball is ~2 MiB compressed (npm
  applies gzip during `npm publish`). Consumer runs `npm install`
  and everything works. No install-time toolchain requirement. Cost:
  the git repo checks in a 6.6 MiB `runtime/wasm/` tree. Repo
  bloat is real but bounded — one binary blob, refreshed on
  milestone bumps, easily gitignored from CI attach-artifacts, and
  reviewer-visible via file size (not content).

- **Option B — build at install time**: `postinstall` script
  invokes `cargo component build` + `wac plug` + `jco transpile`.
  Consumer needs `cargo`, `cargo-component`, `wac`, `jco`, and the
  patched upstream/zenoh source tree, at install time. Non-starter
  for the "npm install and use it" story — a consumer working on a
  Node service should not be asked to install Rust, then bootstrap
  a Zenoh checkout, to add pub/sub to their app.

- **Option C — postinstall download prebuilts**: mimics
  serialport-style native module wheels. Reasonable for a mature
  package, but adds a hard release-infra dep (someone runs a wheel
  server, versions match the package version) and doesn't win
  meaningfully over Option A at our scale — the whole binary is 2
  MiB gzipped, well under the download-worthiness threshold.

The consumer experience with Option A: `npm install
@tegmentum/zenoh-wasm` → done. No prebuilds to fetch, no cargo to
install, no wasm-tools chain to resolve. That's the win the brief
targets.

### Design decision: TypeScript wrapper depth

Three defensible depths for the wrapper:

- **Thin adapter** (~50 LOC): re-export jco's session namespace,
  add TS types, done. Doesn't bury JSPI/WHATWG/JSON5, doesn't add
  async iteration. Consumer still writes half the raw driver code.
- **Medium wrapper** (shipped, ~350 LOC across src/): every
  friction we identified in the raw shape got hidden. Async
  iteration, error taxonomy, config serialization, WebSocket
  wiring, string payload coercion.
- **Thick wrapper**: add high-level abstractions we haven't
  validated with real consumer requirements — retry policies,
  automatic reconnect, subscription multiplexing, request/reply
  aliases. Every one of those is a design decision that ossifies
  before we have evidence.

The medium wrapper is what shipped. It's the minimum wrapper depth
where the ergonomic promise from the brief ("real consumers don't
have to grok jco, JSPI, or WIT") actually holds. Retry / reconnect
/ RPC land in later minor versions after we've seen what real
consumers ask for.

### Design decision: host-impl selection strategy

Two bindings ship: `webSocketBinding` (global `WebSocket`) and
`wsPackageBinding` (npm `ws`). `Session.open({ wsBinding: 'auto' })`
(default) picks `web` when `globalThis.WebSocket` is a function,
else `ws`.

The vendored `runtime/host-impl/websocket.js` uses
`this._ws.constructor.OPEN` (not `WebSocket.OPEN`) to look up the
numeric constant, so it works with either binding without needing
to import the constructor. The `ws` binding also polyfills
`globalThis.WebSocket` on first use as an insurance for any code
path that reaches for the global.

The `ws` package is a peer OPTIONAL dep — the consumer only
installs it if they need the older-Node path. Zero required
transitive deps beyond `@bytecodealliance/preview2-shim` (which is
mandatory since the jco output imports it).

### Design decision: raw escape hatch

`import { loadRaw } from '@tegmentum/zenoh-wasm'` returns the raw
jco namespace. That's for consumers building non-standard drivers
(a custom async runtime, a mock harness, a bespoke transport). The
wrapper covers the 90% case; the raw entry point covers the rest.

---

## 3. Bundle size and performance

Measured on the M7 shipped build (gzip -9):

| Component                        | Uncompressed | Gzipped   |
|----------------------------------|--------------|-----------|
| Session .wasm (core3, main)      | 6.27 MiB     | 1.50 MiB  |
| ws-browser .wasm (core, guest)   |   55 KiB     |   20 KiB  |
| WASI adapters (core2, core4)     |   28 KiB     |   12 KiB  |
| jco JS glue (session.js)         |  193 KiB     |   25 KiB  |
| TypeScript wrapper (dist/)       |   27 KiB     |   12 KiB  |
| Vendored host-impl (websocket.js)|    6 KiB     |    2 KiB  |
| **Package total**                | **6.57 MiB** | **1.57 MiB** |

For comparison, the tarball an `npm publish` produces is around 1.7
MiB (all files gzip-compressed inside a tar). Consumers with a fresh
`node_modules/@tegmentum/zenoh-wasm` see the uncompressed 6.57 MiB
on disk — comparable to a mid-size npm package with a native
addon (e.g. `sharp` at ~10 MiB, `puppeteer` at ~200 MiB with
Chromium).

### Not yet optimized

`wasm-strip` alone shaves the main core3 wasm from 6.27 MiB to 4.87
MiB uncompressed (from 1.50 MiB to 1.34 MiB gzipped). A full
`wasm-opt -Oz` pass typically gets another 15-30% off. Target for
M8: <3 MiB gzipped total.

### Cold-start timing

Node.js 22.4+ against a local `zenohd`:

| Phase | Wall clock |
|---|---|
| `import '@tegmentum/zenoh-wasm'` (loads dist only, ~40 KiB) | 5-10 ms |
| First `Session.open()` — lazy `loadRaw()` warms JSPI + fetches 4 wasm modules | 20-25 ms |
| WebSocket connect to loopback | 3-5 ms |
| Zenoh Init/Open FSM completion | 5-10 ms |
| **Total first-put-ready** | **35-50 ms** |
| Second and later `Session.open` (cached raw namespace) | 20-25 ms |

The wrapper adds <1 ms overhead vs. calling the raw jco namespace
directly (measured against the M6 driver).

---

## 4. What we're NOT publishing

The npm package is **just the wrapper + the jco output + the
runtime host-impl**. Everything else stays in the workspace and
never sees `npm publish`:

- The **patch chain** (`patches/0001..0019`). Consumers don't need
  to know that we forked upstream Zenoh 1.9.0 with 19 wasm
  compat patches — the wasm they get was already built with those
  patches applied. If they hit a bug, we address it in the wasm
  build side and republish the package.
- The **workspace crates** (`crates/zenoh-wasm-*`). These are the
  Rust sources that produce the wasm. Even the session component,
  the ws-browser link, and the wit-link-adapter never appear in
  the npm tarball.
- The **upstream/zenoh submodule** and its 250 MB checkout. That's
  a build-time input, not a runtime dep.
- The **wasmtime hosts** (m5p1, m5p2a, m5p4). Rust-side test
  harnesses; not relevant to a JS consumer.
- The **M5 P5 harness / M6 demo** (browser + Node reference
  drivers). Those live in the workspace as reference code and as
  the round-trip cases we run pre-publish; they're not shipped.
- **Design docs**. The workspace's `docs/milestone-*` records
  document the internal design; the consumer sees the package's
  README + JSDoc on the API surface.

`package.json.files` explicitly lists what goes in: `dist/`,
`runtime/`, `README.md`, `LICENSE`. Everything else is excluded via
`.npmignore` as belt-and-braces.

---

## 5. Docs consumer sees vs. docs internal to the workspace

**Consumer-facing** (inside the package tarball):

- `README.md` — installation, hello world, API surface summary,
  config schema, endpoint format, bundle size, bundler
  integration notes.
- `examples/README.md` — how to run `node-hello.mjs` and
  `browser-hello.html` against a local `zenohd`.
- JSDoc on every public export (`Session`, `Subscription`,
  `Sample`, `SessionConfig`, `ZenohSessionError`, helpers). The
  jsdoc appears in the generated `.d.ts` files and is what a
  consumer's IDE surfaces on hover.
- The generated `dist/*.d.ts` files (via `tsc --declaration`).

**Workspace-internal** (not shipped, lives in `docs/`):

- `milestone-5-p3-session-component-design.md` — the design
  record for the WIT session interface.
- `milestone-5-p4-session-component.md` — the landing record
  including the wit-link-adapter Send/Sync story, the
  nested-block_on hazard analysis, and patch 0019.
- `milestone-5-p5-browser-session.md` — browser + JSPI adoption
  notes.
- `milestone-6-node-session.md` — Node.js + WebSocket parity
  verification.
- `milestone-7-npm-package.md` — this document.
- `wasm-portability-audit.md`, patch-chain rationale, etc.

The split is intentional: a consumer needs to know what the API
does and how to call it. A contributor needs to know why the API
looks the way it does, what patches shim which upstream behavior,
and how to reproduce the round-trip.

---

## 6. Publishing checklist

Not yet performed — the M7 deliverable is a publish-ready package,
not an actually-published one. M8 will do the publish. Checklist:

- [ ] **npm scope reservation**: register `@tegmentum` on npmjs.com.
  If the scope is taken, fall back to `zenoh-wasm` (unscoped) or
  `@eclipse-zenoh/wasm-client` (once we get project blessing on
  the eclipse-zenoh org).
- [ ] **Version schema**: start at `0.1.0-alpha.1`. Semver
  minor-bump on every WIT-visible change; patch-bump on wrapper
  fixes. Move to `0.1.0` (drop `-alpha`) when the first real
  consumer says they're deploying it.
- [ ] **README polish**: the shipped README covers the essentials
  but doesn't have a "compared to zenoh-python / zenoh-c" section
  or a screenshot / gif of the browser demo. Add for M8 once the
  package has a canonical link to point at.
- [ ] **LICENSE**: shipped (EPL-2.0 OR Apache-2.0, copied from
  upstream Zenoh). Verify the SPDX identifier in package.json
  matches upstream policy.
- [ ] **CI publish workflow**: a GitHub Action that (a) runs the
  M7 e2e on every PR, (b) publishes on tagged release (with
  `NODE_AUTH_TOKEN`), (c) attaches the package tarball to the
  GitHub release. Not present today.
- [ ] **`.npmignore` audit**: the shipped `.npmignore` excludes
  `src/`, `tests/`, `scripts/`, `tsconfig.json`. Verify against
  `npm pack --dry-run` output before publish.
- [ ] **Peer-dep declarations**: `ws` is peer OPTIONAL; document in
  README that older Node needs `npm install ws @tegmentum/zenoh-wasm`.
  Already covered but re-verify wording.
- [ ] **CHANGELOG.md**: none today. Add before first publish.

---

## 7. What M8 (publish + real users + feedback) looks like

Two intertwined threads.

### M8.a — actually publish

- npm name reservation (fallback plan if `@tegmentum` is taken).
- CI publish workflow: tag → GitHub Actions → `npm publish` with
  provenance attestation.
- Cut `0.1.0` (drop `-alpha`) when the first real dogfood consumer
  ships against it.
- Document semver policy: pre-1.0 minor bumps are breaking,
  post-1.0 minor is additive.

### M8.b — real user feedback loop

The most valuable M8 output isn't a bump in downloads — it's the
first three bug reports from real consumers. The wrapper choices in
M7 are informed guesses; they will move once someone tries to build
a real application with the package.

Anticipated categories of feedback the wrapper does NOT yet handle:

- **Reconnect**: consumers will want the session to reconnect when
  the WebSocket drops. Requires either (a) library-level retry with
  backoff, or (b) exposing enough state that a consumer can build
  their own. M7 does neither — the session dies with the WebSocket.
- **Publisher declarations + queryables**: the current API is put +
  subscribe only. Real applications want `Publisher`, `Queryable`,
  `session.get()`. Each maps to an upstream Zenoh primitive;
  requires adding it to the WIT surface and re-shipping. Some are
  hostile to JSPI (queryables + reply handlers are effectively
  server-side callbacks — need an async_iterable on the guest side).
- **Encoding hint**: `session.put(key, payload, { encoding:
  'application/json' })`. Trivial addition once someone asks for it;
  the upstream `Publisher::put` already takes it.
- **Attachment / user data**: `sample.attachment` is in upstream
  Zenoh but not in our WIT surface. Add when a consumer needs it.
- **Session multiplexing**: single session per composed .wasm today
  (patch 0019 enables multi-session but the wrapper doesn't test it).
  A consumer that wants to open two sessions in one process may hit
  a per-session-registry edge case we haven't exercised.
- **Config schema**: the typed `SessionConfig` covers the fields M4
  through M6 exercised. Real consumers will want fuller coverage of
  `scouting`, `transport`, `qos`, `access_control`, and friends.
  These pass through as `[key: string]: unknown` today; making them
  typed is grunt work rewarded by IDE autocomplete.
- **Bundler integration**: the README lists Vite / Webpack / esbuild
  / Rollup patterns for the .wasm sibling files, but they aren't
  live-tested against real integrations. Vite is the most likely
  first stumbling block.

The M8 activity that unlocks the most information per unit effort:
**one real integration** (Zenoh dashboard, IoT gateway UI, a demo
map app) built on the npm package by someone who didn't design the
package. Their friction is the signal.

---

## 8. File inventory

| Path | Purpose |
|---|---|
| `crates/zenoh-wasm-npm-package/package.json` | @tegmentum/zenoh-wasm publish manifest |
| `crates/zenoh-wasm-npm-package/README.md` | Consumer-facing docs |
| `crates/zenoh-wasm-npm-package/LICENSE` | EPL-2.0 OR Apache-2.0 |
| `crates/zenoh-wasm-npm-package/tsconfig.json` | tsc build config (NodeNext ESM) |
| `crates/zenoh-wasm-npm-package/.gitignore, .npmignore` | Ignore lists |
| `crates/zenoh-wasm-npm-package/src/index.ts` | Public API entry |
| `crates/zenoh-wasm-npm-package/src/session.ts` | Session class (WebSocket wiring, JSON5 config, error wrapping) |
| `crates/zenoh-wasm-npm-package/src/subscription.ts` | Subscription class with AsyncIterable |
| `crates/zenoh-wasm-npm-package/src/sample.ts` | Sample interface + payload helpers |
| `crates/zenoh-wasm-npm-package/src/config.ts` | SessionConfig + serializeConfig (JSON5) |
| `crates/zenoh-wasm-npm-package/src/errors.ts` | ZenohSessionError |
| `crates/zenoh-wasm-npm-package/src/raw.ts` | Lazy jco loader |
| `crates/zenoh-wasm-npm-package/src/host-impls/websocket-web.ts` | globalThis.WebSocket binding |
| `crates/zenoh-wasm-npm-package/src/host-impls/websocket-ws.ts` | ws npm package binding |
| `crates/zenoh-wasm-npm-package/runtime/wasm/*` | jco --async-mode jspi output (baked in) |
| `crates/zenoh-wasm-npm-package/runtime/host-impl/websocket.js` | Vendored JSPI-aware Socket |
| `crates/zenoh-wasm-npm-package/examples/node-hello.mjs` | Node hello world |
| `crates/zenoh-wasm-npm-package/examples/browser-hello.html` | Browser hello world (importmap-based) |
| `crates/zenoh-wasm-npm-package/examples/README.md` | Example walkthrough |
| `crates/zenoh-wasm-npm-package/tests/browser-test.html` | Regression harness page |
| `crates/zenoh-wasm-npm-package/tests/browser-test.mjs` | Regression harness driver |
| `crates/zenoh-wasm-npm-package/tests/orchestrator.mjs` | Firefox headless orchestrator |
| `crates/zenoh-wasm-npm-package/scripts/regen-runtime.sh` | Refresh runtime/wasm from workspace |
| `scripts/m7-npm-package-e2e.sh` | Turnkey reproducer |
| `docs/milestone-7-npm-package.md` | This landing record |

Not modified: the session component, the ws-browser link component,
existing WIT files, prior patches, prior demo scripts, prior
host-impl. The M6 demo dir is untouched; the M7 package has its own
vendored host-impl (a light adaptation using
`this._ws.constructor.OPEN` for the WebSocket constant lookup so
`ws` package binding works without needing to import the constructor).

Workspace-root Cargo.toml gained one documentation-only exclude
entry for the new package directory.

---

## 9. Verification

Reproducible from the worktree root with the submodule initialized
and patches 0001..0019 applied:

```sh
# All prior round-trips:
cargo run --release --manifest-path crates/zenoh-wasm-m5p1-host/Cargo.toml
cargo run --release --manifest-path crates/zenoh-wasm-m5p2a-clock-host/Cargo.toml
cargo run --release --manifest-path crates/zenoh-wasm-m5p2a-random-host/Cargo.toml
cargo run --release --manifest-path crates/zenoh-wasm-m5p2a-wasi-tcp-host/Cargo.toml
scripts/m5p2b-ws-e2e.sh
scripts/m5p4-session-e2e.sh
scripts/m5p5-browser-session-e2e.sh
scripts/m6-node-session-e2e.sh

# M7:
scripts/m7-npm-package-e2e.sh          # prints "session roundtrip OK (node + browser)"
```

All 8 prior round-trips exit 0. M7 e2e exits 0 in ~30 seconds
(dominated by npm install and Firefox startup).

Verified live on this run:

- Node v26.5.0 (JSPI + WebSocket stable, no flags).
- Firefox headless via geckodriver (JSPI via
  `moz:firefoxOptions.prefs.javascript.options.wasm_js_promise_integration`).
- jco 1.15.3, wac 0.10.1, cargo-component 0.21.1, wasm-tools 1.254.0,
  TypeScript 5.9.3.
- Zenoh submodule at 1.9.0 with patches 0001..0019 applied.

---

That is Milestone 7 delivered: a publish-ready TypeScript npm package
that hides jco, JSPI, WIT, WHATWG WebSocket wiring, JSON5
serialization, and the poll-based subscription shape behind an
idiomatic `Session.open` / `sess.subscribe` / async-iterable
`Subscription` API. The wasm is baked in; the consumer install
experience is `npm install @tegmentum/zenoh-wasm`; the API is fully
typed via `.d.ts`. M8 turns the publish key.
