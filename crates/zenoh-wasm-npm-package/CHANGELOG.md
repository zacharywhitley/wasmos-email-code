# Changelog

All notable changes to `@tegmentum/zenoh-wasm` are documented here.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/)
and this package adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html)
per the schedule described in `docs/milestone-8-publish-checklist.md`
(pre-`1.0.0`: alpha snapshots may break API; beta freezes API for the
duration of the beta; `1.0.0` and beyond follow strict semver).

## [Unreleased]

### Changed

-   **`OpenOptions.pump` default flipped from `false` to `true`**
    for `client` and `peer` mode (and for configs whose mode we
    can't determine). `router` mode still defaults to `false`. Opt
    out with `Session.open(cfg, { pump: false })` for strictly
    single-session workloads. M16-c —
    `docs/milestone-16c-auto-pump.md`. Addresses M16-a friction #1:
    pre-M16c consumers who forgot the opt-in got a session that
    opened, subscribed, then silently received zero samples, looking
    identical to the pre-M15 failure mode.

### Simplified

-   `examples/m11-cross-session-{pub,sub}.mjs` no longer pass
    `{ pump: true }` — the auto-enable default covers them.

## [0.1.0-alpha.2] — 2026-07-31

Second alpha snapshot. Everything landed between M8 and M15 rolls up
here. The headline is **cross-session pub/sub actually works** — M15
made distributed Zenoh real on wasm. Around that, the wrapper grew
`session.get` / `session.declareQueryable`, application-layer close
handshakes, auto-reconnect, a JSPI concurrency guard, an opt-in
scheduler-drive pump, and a wasm-strip + `wasm-opt -Oz` pass that cut
the shipped bundle nearly 5× vs. alpha.1.

### Added — distribution / network story

-   **Cross-session pub/sub works** (M15,
    `docs/milestone-15-net-zruntime-distributed-pubsub.md`). Two
    independent wasm sessions can pub/sub through a shared `zenohd`.
    `scripts/m11-cross-session-e2e.sh` delivers `25/25` samples in
    ~7.5 s across three consecutive runs. Requires `pump: true` — see
    the `session.pump` note below. Delivered by upstream patch 0025
    (`yield_now` in `read_loop` / `write_loop`) + JS-side wake
    injection in `runtime/host-impl/websocket.js`.
-   **Fast `Session.open`** — ~55 ms, down from ~10 s in alpha.1
    (M14, upstream patch 0023: `Runtime::block_on` on wasm). Session
    creation is no longer perceptibly slow.

### Added — new wrapper API surface

-   **`session.get(selector, payload?, options?)`** — issue a Zenoh
    query. Returns a `ReplyStream` (`AsyncIterable<Reply>`) where each
    reply is `{ ok?: Sample, err?: string }`. `options.consolidation`
    is `'auto' | 'none' | 'monotonic' | 'latest'` (M8-wrapper /
    `docs/milestone-8-wrapper-catch-up.md`; underlying WIT surface
    landed in M7 / `docs/milestone-7-get-queryable.md`).
-   **`session.declareQueryable(keyExpr, options?)`** — declare a
    queryable. Returns a `Queryable` (`AsyncIterable<Query>`). Each
    `Query` has `keyExpr`, `parameters`, `payload?`, `encoding?`
    fields and `reply(payload, encoding?)` / `replyError(msg)` /
    `finish()` methods.
-   **Async iterables everywhere** — `Subscription`, `Queryable`, and
    `ReplyStream` all implement `Symbol.asyncIterator`, so
    `for await (const sample of sub) { ... }` is the canonical
    consumption pattern. No polling loops, no `undefined` handling.
-   **`session.closeAsync(timeoutMs?)`** — awaitable close (M8,
    `docs/milestone-8-cleanup-close-reconnect.md`). Waits for the
    wasm-side transport to commit the close (peer FIN observed or
    timeout) before resolving. Additive to the existing
    fire-and-forget `session.close()`.
-   **`session.closeWithAck({ peerKey, timeoutMs?, payload?,
    closeTimeoutMs? })`** — application-layer goodbye handshake
    (M9-close-ack, `docs/milestone-9-close-ack.md`). Issues a query
    on `peerKey`; on the first `ok` reply from a cooperating peer's
    queryable, invokes `closeAsync` and returns
    `{ ackObserved: true }`. Throws
    `ZenohSessionError('close-ack-timeout')` on timeout without
    closing the local session (caller retries or falls back).
    Consumers need a matching queryable on the peer.
-   **`Session.open({ reconnect: { enabled, maxRetries?, backoffMs?,
    maxBackoffMs? } })`** — automatic reconnect + resubscribe (M8).
    Session transitions through `DISCONNECTED → RECONNECTING → OPEN`
    on WebSocket close, re-opens the raw session, and re-declares
    every subscription. `onDisconnect` / `onReconnect` handlers
    surface state changes without polling. Off by default.
-   **`session.pump(parkMs)`** (M14,
    `docs/milestone-14-net-zruntime-pump.md`) — opt-in scheduler-drive
    helper. Opt in via `Session.open({ pump: true })`. **Required
    for cross-session pub/sub** — with pump off, the wasm session's
    tokio timer wheel does not advance between JSPI-suspending
    `recv` calls, KeepAlives are missed, and the router drops the
    link at t≈10 s. Default remains `false` in alpha.2 to preserve
    the smaller single-session stall surface — a future milestone
    (M16-c candidate) may flip the default for `client` mode.

### Added — reliability + ergonomics

-   **JSPI concurrency guard** (M10-interim,
    `docs/milestone-10-interim-concurrency-guard.md`) — per-`Session`
    async mutex serializes overlapping suspending calls. Calling
    `session.get(...)` while a `for await sub` loop polls in the
    background no longer deadlocks the wasm instance; the get queues
    behind the poll and runs when the wrapper is idle. Cost: one
    microtask hop for uncontested calls.
    -   `debugConcurrency: true` on `Session.open` logs a
        `console.warn` for every queued call.
    -   `strictConcurrency: true` (or
        `sess.setStrictConcurrency(true)` at runtime) throws
        `ZenohSessionError('other', ...)` instead of queueing — a
        fail-fast mode for reproducing concurrency bugs. The message
        names both the offending call site and the mutex holder.

### Changed — publish path

-   **Publish target moved to GitHub Packages** (M9,
    `docs/milestone-9-github-packages.md`). Consumers add one line to
    `.npmrc`:
    `@tegmentum:registry=https://npm.pkg.github.com`
    before `npm install @tegmentum/zenoh-wasm`. Migration back to
    npmjs.com is a small YAML change once the `@tegmentum` scope on
    npmjs.com is reserved — see the migration recipe in
    `docs/milestone-8-publish-checklist.md` §8.

### Changed — bundle size

-   **~5× size reduction** (M8-size,
    `docs/milestone-8-size-optimization.md`). Delivered via a
    size-optimized `[profile.release]` block on the session component
    (`opt-level = "z"`, `lto = "fat"`, `panic = "abort"`,
    `codegen-units = 1`) plus a `wasm-strip` + `wasm-opt -Oz` pass in
    `scripts/regen-runtime.sh`. No wasm-side source changes, no WIT
    changes, no new patches. Byte-for-byte functionally equivalent.
-   **Tarball size for this release**: `npm pack --dry-run` reports
    **930 kB packaged / 2.6 MB unpacked / 78 files** for
    `tegmentum-zenoh-wasm-0.1.0-alpha.2.tgz`. Alpha.1 shipped at
    ~877 kB / 2.22 MB / 61 files after the M8-size pass. The +53 kB
    delta is dominated by the new TypeScript wrapper surface
    (query.js, queryable.js, reply-stream.js, expanded session.js)
    plus a +842 B growth in `session.core3.wasm` from patch 0025's
    two cfg-gated `yield_now().await` calls.

### Fixed

-   **JSPI + tokio driver stall** (M15 wake injection). The
    `WAKE_INTERVAL_MS = 800` ms wake timer in
    `runtime/host-impl/websocket.js` resolves a pending JSPI recv
    Promise with `undefined`, letting the guest's read loop yield and
    the tokio timer wheel advance. Under heavy traffic the wake path
    is inactive (recv returns real data first); at idle it keeps
    KeepAlives on-schedule so the router lease does not expire.
-   **Nested `block_on` + spawn-blocking hazards on wasm**
    (patches 0016 / 0017 / 0018 / 0023, M14 line). `Session.open`
    now uses a wasm-safe `Runtime::block_on` and the transport spawn
    paths avoid nested `block_in_place` calls that previously
    deadlocked JSPI reentry.

### Known limitations

-   **`sample.attachment` still not exposed** on the wrapper surface.
-   **Safari + Bun still unsupported** (JSPI not shipped).
-   **`pump: true` is required for cross-session pub/sub** and adds
    a persistent `setInterval` per session (default 500 ms wake
    cadence). CPU cost at idle is effectively unmeasurable
    (`0.0 – 0.1 %` on Node, per M15 §"CPU cost of wake injection").
-   **Pump default is `false`** — cross-session consumers must opt in.
    A future milestone (M16-c candidate) may flip this.
-   **No provenance attestation** on GitHub Packages (`--provenance`
    only wired for npmjs.com). Restored on npmjs.com migration.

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

[Unreleased]: https://github.com/tegmentum/zenoh-wasm/compare/v0.1.0-alpha.2...HEAD
[0.1.0-alpha.2]: https://github.com/tegmentum/zenoh-wasm/compare/v0.1.0-alpha.1...v0.1.0-alpha.2
[0.1.0-alpha.1]: https://github.com/tegmentum/zenoh-wasm/releases/tag/v0.1.0-alpha.1
