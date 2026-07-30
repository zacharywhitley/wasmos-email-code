# Changelog

All notable changes to `@tegmentum/zenoh-wasm` are documented here.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/)
and this package adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html)
per the schedule described in `docs/milestone-8-publish-checklist.md`
(pre-`1.0.0`: alpha snapshots may break API; beta freezes API for the
duration of the beta; `1.0.0` and beyond follow strict semver).

## [Unreleased]

Nothing yet.

## [0.1.0-alpha.1] — 2026-07-30

### Added

-   Initial publish-ready release.
-   `Session.open(config, options?)` — opens a Zenoh session over a
    JSPI-transpiled wasm component. Config is a typed JS object
    (`SessionConfig`), auto-serialized to JSON5 internally, or
    hand-crafted via `{ configJson5: '...' }`.
-   `session.put(keyExpr, payload)` — publish. Payload is
    `string | Uint8Array` (strings are UTF-8 encoded via TextEncoder).
-   `session.subscribe(keyExpr, options?)` — returns a `Subscription`
    that is an `AsyncIterable<Sample>`. No polling loop, no `undefined`
    handling, no `setTimeout` yield.
-   `Sample` record — `{ keyExpr, payload: Uint8Array, encoding,
    timestampNs?, sourceInfo? }`. Helpers: `payloadAsString(sample)`,
    `payloadAsJSON(sample)`.
-   `ZenohSessionError` — `Error` subclass with `.tag` of
    `'config-parse' | 'connect-failed' | 'already-closed' |
    'invalid-key-expr' | 'other'` for idiomatic `try/catch`.
-   Automatic WebSocket transport wiring for `ext/<url>` endpoints —
    the wrapper opens a WebSocket per endpoint, awaits `open`, and
    registers it with the vendored host-impl before `session.open()`
    completes. Consumers never type `new WebSocket(...)`.
-   Configurable WebSocket binding: `webSocketBinding` (uses
    `globalThis.WebSocket`) or `wsPackageBinding` (npm `ws` package,
    peer-optional dep for pre-22.4 Node). `Session.open({ wsBinding:
    'auto' })` picks based on `typeof globalThis.WebSocket`.
-   Baked-in JSPI-transpiled wasm bundle (~6.5 MiB uncompressed,
    ~1.6 MiB gzipped in the tarball). No cargo, wasm-tools, jco, or
    Rust toolchain required at install time.
-   Full `.d.ts` coverage on every public export — IDE autocomplete
    works out of the box.
-   Raw escape hatch via `import { loadRaw } from '@tegmentum/zenoh-wasm'`
    for consumers building non-standard drivers (custom async
    runtimes, mock harnesses, bespoke transports).
-   Node.js ≥ 22.4 support (stable JSPI + global WebSocket, no flags).
-   Deno ≥ 2.0 support (V8-based JSPI, global WebSocket).
-   Firefox 141+ support (with
    `javascript.options.wasm_js_promise_integration` pref) and
    Chrome/Chromium Edge 137+ (JSPI stable, unflagged).
-   Regression harnesses: `examples/node-hello.mjs`,
    `tests/browser-test.{html,mjs}`,
    `tests/orchestrator.mjs` (Firefox headless via geckodriver).

### Known limitations

-   No auto-reconnect. Session dies with the WebSocket. Consumers who
    need reconnect logic must handle it at the application layer.
-   API is put + subscribe only — no `Publisher`, `Queryable`,
    `session.get()` yet.
-   `sample.attachment` (upstream Zenoh field) is not exposed.
-   Config schema is typed for `mode`, `connect.endpoints`,
    `listen.endpoints`, `id`; other upstream Zenoh knobs pass through
    as `[key: string]: unknown`.
-   Safari (JSPI not shipped) and Bun (JSPI still landing) are not
    supported.
-   Wasm bundle is not `wasm-opt`-optimized — a `wasm-strip` +
    `wasm-opt -Oz` pass could shave ~30% off the shipped size
    (planned for a subsequent alpha).

[Unreleased]: https://github.com/tegmentum/zenoh-wasm/compare/v0.1.0-alpha.1...HEAD
[0.1.0-alpha.1]: https://github.com/tegmentum/zenoh-wasm/releases/tag/v0.1.0-alpha.1
