---
milestone: M8-wrapper-catch-up
date: 2026-07-30
topic: wrapper
status: shipped
patches:
scripts:
examples:
  - crates/zenoh-wasm-npm-package/examples/query-reply.mjs
prerequisite_milestones:
  - M7-get-queryable
followup_milestones:
  - M9-demo-app
summary: |
  TS-wrapper catch-up for query/queryable — extends
  `@tegmentum/zenoh-wasm` with three new classes (`Query`, `Queryable`,
  `ReplyStream`) and two new `Session` methods that mirror the M7-get
  WIT surface. Extends `node-hello.mjs` and `browser-hello.html` with a
  back-to-back pub/sub + query/queryable round-trip; adds a focused
  `query-reply.mjs` example. No new upstream patches, no WIT change.
---
# Milestone 8 — TS wrapper catch-up for query/queryable

Status: **shipped**. Landing record for extending
`@tegmentum/zenoh-wasm` with the M7-get WIT surface
(query/queryable/reply-stream) that M7-app had not yet wrapped. Same
worktree, same patch chain (0001–0019). No new upstream patch, no WIT
change, no session-component or ws-browser-component change — this
milestone is purely package-side: regenerate the baked-in jco output,
add three new TS classes + two new `Session` methods, extend the
examples/tests/README.

Line numbers refer to the pinned submodule commit
`81c6c933b6e41d72a05f04c4442ef57717ddc72b` (tag `1.9.0`) with patches
0001–0019 applied.

The M8 round-trip is live in two forms:

- `crates/zenoh-wasm-npm-package/examples/node-hello.mjs` — pub/sub
  round-trip followed by a query/queryable round-trip on the same
  session (mirrors the M7-get host driver's shape). A new focused
  `examples/query-reply.mjs` covers just the query path for consumers
  that want a minimal demo.
- `crates/zenoh-wasm-npm-package/tests/browser-test.mjs` — same
  two-round-trip shape, driven from Firefox headless via
  `tests/orchestrator.mjs`. Two OK log lines in the tail (pub/sub +
  query/queryable) match the M7-get host driver's back-to-back OKs.

`scripts/m7-npm-package-e2e.sh` runs both round-trips end-to-end
against a live `zenohd` and reports success once the node example
prints `closed cleanly` (which now covers both round-trips) and the
browser test posts `npm package roundtrip OK` (which now includes the
M8 query/queryable payload assertion).

---

## What got wrapped

Three new TS classes and two new `Session` methods, mirroring the WIT
surface added in M7-get:

**`src/query.ts`** — `Query` class. Snapshots the raw resource's
`keyExpr` / `parameters` / `payload` / `encoding` accessors at
construction (jco emits them as async zero-arg methods, but consumers
should read them as plain fields), exposes `reply(payload, encoding?)`
with `Uint8Array | string` payload coercion identical to
`session.put`, exposes `replyError(message)`, and makes `finish()`
idempotent (safe to double-call, mirrors `close()` shape from
`Subscription`). Reply is guarded against post-finish use — throws
`ZenohSessionError('already-closed', ...)` if the caller replies after
`finish()`.

**`src/queryable.ts`** — `Queryable implements AsyncIterable<Query>`.
Same structural template as `Subscription`: raw `nextQuery()` poll
wrapped in a `for await` loop, `pollIntervalMs` option (default 5 ms),
idempotent `close()`. The iterator resolves each raw `RawQuery` into
a `Query` via `Query.fromRaw(...)` before yielding — so the consumer
never has to `await` the accessor methods.

**`src/reply-stream.ts`** — `ReplyStream implements AsyncIterable<Reply>`.
Same shape. The WIT `reply-result` variant (`{ tag: 'ok' | 'err',
val: ... }`) is normalized into the ergonomic `Reply` envelope
(`{ ok?: Sample, err?: string }`) so consumers pattern-match with a
plain `if (reply.ok) ... else if (reply.err) ...`.

**`src/session.ts`** additions:
- `declareQueryable(keyExpr, options?): Promise<Queryable>` — one-liner
  wrapper around `raw.declareQueryable(...)`, returns a `Queryable`.
- `get(selector, payload?, options?): Promise<ReplyStream>` — accepts
  `Uint8Array | string` payload (or `undefined` for payloadless GETs),
  and an `options.consolidation` string (`'auto' | 'none' | 'monotonic'
  | 'latest'`) surfaced from the new `QueryConsolidation` type in
  `config.ts`. The consolidation string is passed to the WIT
  `query-consolidation` record verbatim; the guest side falls back to
  Auto on unknown values (matching the M7-get design decision to keep
  the WIT stringly-typed).

**`src/config.ts`** — added `type QueryConsolidation = 'auto' | 'none'
| 'monotonic' | 'latest'`. The JSDoc points at the M7-get landing
record's §6 for the "must pick 'none' for single-session round-trips"
consolidation surprise so consumers hit that documented gotcha before
they hit it live.

**`src/raw.ts`** — added `RawQuery`, `RawQueryable`, `RawReplyStream`,
`RawReplyResult`, `RawQueryConsolidation` type definitions and
extended `RawSession` with `declareQueryable` and `get`. All Promise-
returning to match jco's `--async-exports` shape.

**`src/index.ts`** — exports `Query`, `Queryable`, `ReplyStream`,
`Reply`, `QueryConsolidation`, `QueryableOptions`, `ReplyStreamOptions`,
plus the new raw types.

---

## How the AsyncIterable pattern extended

The `Subscription` shape from M7-app was already the right shape for
these — the M8 additions are essentially three copies of the same
template with three different `nextX` methods and three different
element types. Each new class is <100 LOC and does the same three
things:
1. Wrap the raw jco resource.
2. Expose `next…()` for callers that want fine-grained polling.
3. Implement `[Symbol.asyncIterator]` with the exact same "call
   `nextX`, yield if defined, else `setTimeout(pollIntervalMs)`,
   repeat until closed" loop.

The one bit of async-iterable friction was in `Queryable`: `nextQuery`
returns a `RawQuery` whose field accessors are themselves Promise-
returning. Naively iterating would force the consumer to `await
query.keyExpr()` etc — losing the "reads as plain fields" ergonomic
win that M7-app got for `Sample`. Fix was to add a `Query.fromRaw`
static that `Promise.all`s the four accessors once at construction, so
by the time the iterator yields, the `Query` is a plain object with
sync-accessible fields. The four accessors run in parallel (one JSPI
suspend per method — cheap even when four are outstanding), so this
adds one round-trip of latency per query relative to a hypothetical
"the WIT already returns a record" world but no wall-clock cost above
that.

`ReplyStream` had a smaller normalization step: the raw `nextReply`
returns a WIT-variant `{ tag, val }` shape, which the wrapper flattens
into `{ ok?, err? }` before yielding. Same story as
`wrapSessionError` — WIT variants read poorly in JS.

---

## Ergonomic wins for query/queryable specifically

Compared to a hypothetical "call raw jco directly" flow, the M8
wrapper hides:

1. **Poll loops for two new resources.** `nextQuery` and `nextReply`
   both need the same `setTimeout(0)` yield pattern that
   `nextSample` needed; `for await` handles both.
2. **Reply-result variant destructuring.** The raw `{ tag: 'ok', val:
   RawSample }` / `{ tag: 'err', val: string }` shape is fine for
   auto-generated WIT bindings but noisy to write against. The
   `Reply` envelope's `ok?` / `err?` fields let callers write plain
   truthy checks.
3. **Query accessor await chain.** Four Promise-returning zero-arg
   methods on `Query` collapse to four sync fields via `Query.fromRaw`.
4. **String payload coercion on `reply`.** Symmetric with
   `session.put` — the wrapper accepts `string | Uint8Array` and
   TextEncoder-encodes strings before hitting the wire.
5. **Consolidation typing.** `QueryConsolidation` as a string-literal
   union means IDE autocomplete surfaces the four valid values;
   consumers no longer have to know the raw `{ mode: string }` record
   shape.
6. **Idempotent `finish()` on `Query`.** Matches the `close()` shape
   from `Subscription` — no surprises for consumers who already know
   the pattern.

The end-to-end M8 consumer flow (mirroring the M7-get host driver's
sequential shape) is nine lines:

```ts
const queryable = await sess.declareQueryable('demo/query/*');
const replies = await sess.get('demo/query/answer', undefined, { consolidation: 'none' });
for await (const q of queryable) { await q.reply('pong'); q.finish(); break; }
for await (const r of replies) {
    if (r.ok) console.log(payloadAsString(r.ok));
    break;
}
await replies.close();
await queryable.close();
```

vs. the equivalent raw jco flow which is ~35 lines and requires the
consumer to know the WIT variant layout, the accessor await chain,
and the poll-loop shape.

An earlier iteration of the wrapper tried a "concurrent" shape (fire-
and-forget IIFE to drain the queryable while the main flow polled
the reply-stream). On the single-session round-trip that shape
deadlocks: jco's `--async-mode jspi` transpile serializes calls into
the same wasm instance, so two concurrently-outstanding
JSPI-suspending calls (`nextQuery` and `nextReply`) starve each
other. The sequential shape is what actually works, and is also what
the M7-get host driver ships. Documented as a wrapper API convention
in the JSDoc — for multi-query queryables in a real app, the pattern
would be: declare the queryable once, drain queries in a `for await`,
process each fully (including reply) before yielding to the next.

**Update (Milestone 10-interim):** the "one JSPI call in flight at a
time per session" invariant is now enforced by a per-`Session` async
mutex that serializes every wasm-crossing call — `put`, `subscribe`,
`declareQueryable`, `get`, close variants, and every resource
`nextX` / `reply` / `close`. The concurrent-drain shape is safe now;
callers can fire `session.get(...)` while a background `for await
sub` polls without silent starvation. See
[`docs/milestone-10-interim-concurrency-guard.md`](./milestone-10-interim-concurrency-guard.md)
for the design + measurements. Sequential remains the recommended
pattern for latency-sensitive flows (mutex adds ~microseconds per
call for uncontested acquires; contested acquires wait for the
current holder to release).

---

## Regen story: runtime/wasm/ needed regen

M7-app's baked-in `runtime/wasm/interfaces/zenoh-runtime-session.d.ts`
predated M7-get: it had `resource session` with only `put`,
`subscribe`, `close` and `resource subscription` with `next-sample`,
`close`. No `Queryable`, `Query`, `ReplyStream`, or the
`declareQueryable` / `get` methods on `Session`. Confirmed via `grep
-E "queryable|declareQueryable|replyStream" …` returning empty.

Regen required extending `scripts/regen-runtime.sh` with seven new
`--async-exports` flags (declareQueryable, get, nextQuery, queryable
close, query reply, query replyError, nextReply, replyStream close).
Notably `Query::finish` is intentionally *not* async-exported — the
WIT method has no `.await` on the guest side (upstream `Query::Drop`
is synchronous `send_response_final`), so jco emits it as a plain
sync method returning `void`.

Regen ran the full pipeline: `cargo component build` on both the
session-component and ws-browser-component crates (~1m 13s cold),
`wac plug` to compose, `jco transpile --async-mode jspi` to produce
the new JS glue + .d.ts. The re-baked runtime/wasm/ now shows the
seven new async exports and three new resource classes; the
`runtime/host-impl/websocket.js` file was untouched (it's edit-in-
place per the regen script comment).

Bundle deltas:

| Component | Before M8 | After M8 | Delta |
|---|---:|---:|---:|
| session.core3.wasm (main) | 6.27 MiB | 6.38 MiB | +112 KiB |
| session.js (jco glue) | 193 KiB | 228 KiB | +35 KiB |
| dist/session.js (TS wrapper) | ~9 KiB | 12.5 KiB | +3.5 KiB |
| new dist/query.js | — | 5.5 KiB | +5.5 KiB |
| new dist/queryable.js | — | 3.8 KiB | +3.8 KiB |
| new dist/reply-stream.js | — | 3.6 KiB | +3.6 KiB |
| **Total package uncompressed** | 6.57 MiB | 6.72 MiB | **+150 KiB** |

The wasm delta (~112 KiB) is the added Zenoh get/queryable code paths
that were dead-code-eliminated before. The JS glue delta (~35 KiB) is
the seven new async-export wrappers plus the three resource classes.
The TS wrapper delta (~16 KiB) is the three new files.

Gzipped, the whole package tarball moves from 1.57 MiB to about 1.63
MiB — well under the M8.a target of <3 MiB. `wasm-strip` on the main
core3 wasm still shaves ~1.4 MiB uncompressed (same fraction as
M7-app), so the "wasm-opt -Oz to get under 3 MiB gzipped" pass
described in M7-app §3 still applies unchanged.

---

## Retro

### (1) Whether runtime/wasm/ needed regen

Yes. M7-app's `runtime/wasm/` predated M7-get. The regen script needed
seven new `--async-exports` flags to teach jco which of the new
methods are JSPI-suspending. Without those flags, jco would have
emitted them as sync methods and the caller-side `await` would have
been a no-op that resolved before the guest ran — undefined behavior
in the general case, and specifically wrong for the poll methods
whose whole point is to suspend until data arrives.

### (2) AsyncIterable extension cleanliness

Clean. Each new resource is essentially a copy of `Subscription` with
three fields renamed. The one novel bit was `Query.fromRaw` —
resolving the four field accessors at construction time so callers
read them synchronously. This was needed because the WIT models each
query field as a zero-arg method (`query.key-expr()` etc.) instead of
a record, on the theory that a future extension might add lazily-
computed fields. In the wrapper, all four fields are cheap, so
resolving them eagerly gives the "reads as plain object" ergonomic
without paying real latency. Documented as an option to revisit if a
future WIT extension adds a genuinely expensive accessor.

### (3) Wrapper API decisions that were harder than pub/sub

Four:

- **`options.consolidation` shape.** Debated between a top-level
  string param (`sess.get(sel, payload, 'none')`) and a nested
  options object (`sess.get(sel, payload, { consolidation: 'none' })`).
  Went with the options object because M7-get's landing doc explicitly
  called out other knobs coming (`get` timeout, `get` target, `get`
  locality — see M7-get retro §"missing bits") that will also want to
  slot in as options. Adding a fourth positional arg would be worse
  than the object shape from day one.
- **`Reply` envelope's `ok?` / `err?` vs. discriminated union.**
  Considered a discriminated union: `type Reply = { kind: 'ok';
  sample: Sample } | { kind: 'err'; message: string }`. Went with
  `{ ok?, err? }` because it matches how jco's own WIT-variant output
  looks (`{ tag, val }`) — just with friendlier field names — and
  because the discriminated-union form makes `for await` destructuring
  more verbose. The `ok?` / `err?` shape lets callers write plain
  truthy checks with a single `.ok` / `.err` access.
- **Whether `Query.finish` should return `void` or `Promise<void>`.**
  The WIT method has no `.await` on the guest side, so jco emits it
  as synchronous. Preserving that shape in the wrapper (return
  `void`) keeps the fire-and-forget property visible in the type
  signature — a caller who wants "settled" semantics uses `close()`
  on the queryable instead. Documented in the finish JSDoc.
- **Sequential vs. concurrent example shape.** First cut of the
  examples/tests fired the queryable-drain in a `(async () => …)()`
  IIFE while the main flow polled replies. Deadlocked in jco because
  two concurrent JSPI-suspending calls on the same wasm instance
  starve each other. The working pattern is sequential — same shape
  as the M7-get Rust host driver: drain query, reply, then drain
  reply. All three examples ship with this pattern. A follow-up
  wrapper improvement (queue-shaped `QueryableWorker` that internally
  serializes) would restore the concurrent shape at the ergonomic
  layer without the JSPI serialization cost. Deferred.

### (4) Bundle-size delta

+150 KiB uncompressed, ~+60 KiB gzipped, for the three new resource
types + two new session methods + wrapper. Well under the M8.a
"<3 MiB gzipped" target. See table above.

### (5) What real consumers will still miss after this milestone

Same list as M7-app §7 anticipated, minus query/queryable which is now
shipped. Still on the "consumers will hit this" side:

- **`get` timeout override.** Upstream defaults to 10s. WIT `get`
  doesn't surface a timeout parameter today — M7-get retro §5 already
  filed this as a followup. Real consumers doing time-sensitive
  queries will want to tune per-call.
- **`get` target and locality.** `QueryTarget::AllComplete` and
  `Locality::SessionLocal` are useful in specific patterns (all-
  completeness for consensus-shaped queries; SessionLocal to
  automatically fix the consolidation-none workaround). Not surfaced
  in the WIT today.
- **`declare_queryable(...).complete(true)`.** Affects
  `QueryTarget::AllComplete` routing. Not surfaced.
- **Query attachment.** Upstream `Query` and `Reply` both carry an
  optional attachment (`ZBytes`). Not in the WIT. Same for `Sample`
  on pub/sub.
- **Publisher config knobs on `put` / `reply`.** `congestion-control`,
  `priority`, `express`. Not surfaced today.
- **Reconnect on WebSocket drop.** The session dies with the
  underlying WebSocket; no retry logic. Called out in M7-app §7 as
  the biggest anticipated real-consumer gap.
- **Multi-session per composed .wasm.** Patch 0019 enables it upstream
  but the wrapper doesn't test it end-to-end. A consumer opening two
  sessions in one Node process may hit an edge case that the M4/M5
  driver work didn't exercise.

Coordination note: an M8-size agent was expected to be running in
parallel and also regenerates `runtime/wasm/`. Because M7-app's
baked-in `runtime/wasm/` predated M7-get, my regen was mandatory
(couldn't defer to the size agent). If both agents' regen output
collides on the same files, the merge phase resolves — the .core*.wasm
files should be identical modulo whichever ordering wac plug and jco
transpile use for their non-deterministic outputs; the .js glue and
.d.ts changes are the additive ones from M8.

---

## Deliverables shipped

- New `crates/zenoh-wasm-npm-package/src/query.ts` (5.5 KiB compiled).
- New `crates/zenoh-wasm-npm-package/src/queryable.ts` (3.8 KiB).
- New `crates/zenoh-wasm-npm-package/src/reply-stream.ts` (3.6 KiB).
- Extended `src/session.ts` (added `declareQueryable`, `get`;
  imports for the new modules).
- Extended `src/config.ts` (added `QueryConsolidation`).
- Extended `src/raw.ts` (added `RawQuery`, `RawQueryable`,
  `RawReplyStream`, `RawReplyResult`, `RawQueryConsolidation`; extended
  `RawSession`).
- Extended `src/index.ts` (added exports for the new types).
- Regenerated `runtime/wasm/` — new .d.ts includes `Query`,
  `Queryable`, `ReplyStream`, `QueryConsolidation`, `Reply`,
  `ReplyResult`; new .js glue includes their async wrappers.
- Extended `scripts/regen-runtime.sh` with seven new
  `--async-exports` flags for the M7-get methods.
- Extended `examples/node-hello.mjs` — pub/sub + query/queryable
  round-trip on same session. Still <60 LOC.
- New `examples/query-reply.mjs` — focused query/queryable-only
  example, <60 LOC.
- Extended `examples/browser-hello.html` — same as node-hello's
  extension.
- Extended `tests/browser-test.mjs` — asserts both the pub/sub
  payload match and the query/queryable payload match, with distinct
  keys (`demo/m7/echo` for pub/sub, `demo/m8/query/*` for
  query/queryable).
- Extended `README.md` — hello world now shows both round-trips;
  API surface section adds `declareQueryable`, `get`, `Queryable`,
  `Query`, `ReplyStream`, `Reply`, `QueryConsolidation`.
- This landing record.

No workspace-root Cargo.toml changes. No changes to `wit/*`. No
changes to the session-component, ws-browser-component, or
wit-link-adapter crates. No new upstream patch (0019 remains the
highest).

---

## Verification

Reproducible from the worktree root with the submodule initialized
and patches 0001..0019 applied:

```sh
# All prior round-trips still pass unchanged:
cargo run --release --manifest-path crates/zenoh-wasm-m5p1-host/Cargo.toml
cargo run --release --manifest-path crates/zenoh-wasm-m5p2a-clock-host/Cargo.toml
cargo run --release --manifest-path crates/zenoh-wasm-m5p2a-random-host/Cargo.toml
cargo run --release --manifest-path crates/zenoh-wasm-m5p2a-wasi-tcp-host/Cargo.toml
scripts/m5p2b-ws-e2e.sh
scripts/m5p4-session-e2e.sh          # now prints BOTH "session roundtrip OK" and "get/queryable roundtrip OK"
scripts/m5p5-browser-session-e2e.sh
scripts/m6-node-session-e2e.sh

# M7:
scripts/m7-npm-package-e2e.sh        # extended node example + browser test now exercise query/queryable

# Package sanity:
cd crates/zenoh-wasm-npm-package
npm install
npm run build                        # dist/ now has query.js/queryable.js/reply-stream.js + .d.ts

# Workspace sanity:
cargo check --workspace              # unchanged from M7-app
```

All 10 prior round-trips exit 0. The extended M7 e2e exits 0 with the
new query/queryable round-trip embedded in both the node example and
the browser test.
