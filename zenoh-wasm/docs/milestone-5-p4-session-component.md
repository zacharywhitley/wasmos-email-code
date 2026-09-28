---
milestone: M5-p4-session-component
date: 2026-07-30
topic: session
status: shipped
patches:
  - patches/0019-zenoh-per-session-external-registry.patch
scripts:
  - scripts/m5p4-session-e2e.sh
examples:
prerequisite_milestones:
  - M5-p3-session-component-design
followup_milestones:
  - M5-p5-browser-session
  - M6-node-session
summary: |
  Session component landing record — a `wasm32-wasip2` guest exporting
  `zenoh:runtime/session` composes with the wasi-tcp link component via
  `wac plug` and completes the full Zenoh 1.9.0 Init/Open FSM against an
  unmodified native `zenohd`. Ships FULL `sample` fields (encoding,
  timestamp, source-info), the internal `link-network::connect` path,
  and patch 0019 threading a per-session `ExternalLinkRegistry` through
  upstream to unlock multi-session hosts.
---
# Milestone 5 Phase 4 — Session component landing record

Status: **shipped**. Landing record for the session-component work
Phase 4 executed against the P3 design record
(`docs/milestone-5-p3-session-component-design.md`) with the P1
resolutions (`docs/milestone-5-p3-open-questions.md` §P1) applied.
All line numbers refer to the pinned submodule commit
`81c6c933b6e41d72a05f04c4442ef57717ddc72b` (tag `1.9.0`) with patches
0001–0019 applied. Patch 0019 is added by this milestone; no other
upstream patch was added.

The end-to-end round-trip is live:
`scripts/m5p4-session-e2e.sh` builds `zenohd` (release), builds the
wasi-tcp link component and the session component (`cargo component
build --release --target wasm32-wasip2`), composes them via `wac plug`,
boots zenohd on `127.0.0.1:7447`, runs the wasmtime host driver
against the composed component, and prints `session roundtrip OK`
exit 0. Server-side trace confirms `New transport opened between …`
(the wasip2 guest completes the full Zenoh 1.9.0 Init/Open FSM against
an unmodified native `zenohd`, over `wasi:sockets/tcp` reached
through the composed link component).

---

## Contents

1. What landed vs. what the design doc said
2. Patch 0019 shape (upstream diff summary)
3. WIT session shape as shipped
4. wit-link-adapter Send/Sync story
5. Session component's config-parsing + link-registration flow
6. The two flagged risks: jco smoke + nested-block_on
7. Handoff for Phase 5

---

## 1. What landed vs. what the design doc said

Every design-doc §A/§B/§C/§D/§E/§F/§G/§H/§I decision landed as
sketched, with three deliberate divergences forced by P1 resolutions
and one wasm-specific close-path adjustment:

**Divergence 1 (P1.1 → landed): FULL sample fields.** The design
sketch had `sample = { key-expr, payload }` with encoding /
timestamp / source-info deferred to `@0.2.0`. P1.1 (2026-07-30)
elevated them to Phase 4. Shipped `sample` record:

```wit
record source-info {
    source-id: string,           // ZID as hex
    source-sn: u64,              // widened from upstream u32
}
record sample {
    key-expr: string,
    payload: list<u8>,
    encoding: string,            // mime-ish, empty when unset
    timestamp-ns: option<u64>,   // Unix nanos, None when not set
    source-info: option<source-info>,
}
```

The `source-info` accessor is behind upstream's `unstable` feature;
the session component's `zenoh` dep therefore adds `"unstable"` to
its featureset. `SourceSn` widens from `u32` (upstream) to `u64`
(WIT) as documented forward-compat room.

**Divergence 2 (P1.2 → landed): no `list<link>` on `open`.** Design
§A sketch had `open(config-json5, list<link>)`. P1.2 (2026-07-30)
picked alternative 1: the session component internally invokes the
imported `link-network::connect(address)` for every `ext/…` entry
in `connect.endpoints`. Shipped signature:

```wit
open: func(config-json5: string) -> result<session, session-error>;
```

The `open` body walks `connect.endpoints`, splits `ext/<addr>` at the
first `/`, calls `link_network::connect(addr)`, and registers the
resulting link in a fresh per-session `ExternalLinkRegistry`
(§divergence 3). Removed the endpoint/link-list ordering trap the
original sketch had.

**Divergence 3 (P1.3 → landed): per-session registry, patch 0019.**
Design §E said "recommend single-session for Phase 3, patch 0019
as a follow-up". P1.3 promoted patch 0019 into Phase 4. Details in
§2 below.

**Divergence 4 (wasm close path): `session::close` drops instead of
awaits.** Explicit `session.close().wait()` on wasip2 tries to
`std::thread::park` via `CachedParkThread` → `Condvar::wait` →
panic (no-threads condvar). The Phase-3 design record §D noted
this class of risk but did not enumerate close as an instance. The
WIT `close` body reuses patch 0012's fire-and-forget spawn by
dropping the session inside `futures_executor::block_on`; the
Drop cascade is what actually tears the session down. Documented
in `crates/zenoh-wasm-session-component/src/lib.rs::close`. See
§6 for the full analysis.

**Non-divergence: `declare-publisher` not shipped.** Design §A
recommended it as "nearly free" A1+ scope. In implementation the
benefit turned out to be marginal (WIT-side `put` already forwards
directly to upstream `Session::put`, and upstream's own KeyExpr
cache is warm after the first put on a given key), while every
additional resource + method + Guest impl is another compile-time
call site. Deferred to `@0.2.0`, same window as encoding /
priority / express knobs. WIT `session` resource has `put`,
`subscribe`, `close` only (plus `open` static + `subscription`
resource with `next-sample` + `close`).

---

## 2. Patch 0019 shape

`patches/0019-zenoh-per-session-external-registry.patch`. Adds
per-session `ExternalLinkRegistry` isolation by threading an
optional registry override from `OpenBuilder` all the way down to
`LinkManagerBuilderUnicast::make`. Touch points (~110 LOC upstream,
excluding Cargo.lock churn):

| File | Change |
|---|---|
| `io/zenoh-link/src/lib.rs` | Adds `LinkManagerBuilderUnicast::make_with_external_registry(sender, endpoint, Option<ExternalLinkRegistry>)`. Existing `make(sender, endpoint)` delegates with `None` (backwards-compatible). The `External` branch chooses `LinkManagerUnicastExternal::with_registry(sender, reg)` when `Some`, `::new(sender)` (which uses `shared()`) when `None`. |
| `io/zenoh-transport/src/manager.rs` | Adds `#[cfg(feature = "transport_external")] external_link_registry: Option<...>` field on `TransportManagerBuilder` and on `TransportManager` itself. Adds `TransportManagerBuilder::external_link_registry(registry)` setter. Threads through `build()` into `TransportManager::new(...)`. |
| `io/zenoh-transport/src/unicast/manager.rs` | `new_link_manager_unicast` now calls `make_with_external_registry`, passing `self.external_link_registry.clone()`. Non-external kinds ignore the extra arg. |
| `zenoh/src/net/runtime/mod.rs` | Adds `#[cfg(feature = "transport_external")] external_link_registry` on `RuntimeBuilder` and a public setter. Threads into the `TransportManagerBuilder` chain in `RuntimeBuilder::build`. |
| `zenoh/src/api/session.rs` | `Session::new` accepts `#[cfg(feature = "transport_external")] external_link_registry: Option<...>` and threads it to `RuntimeBuilder`. |
| `zenoh/src/api/builders/session.rs` | `OpenBuilder` gains an `#[cfg(feature = "transport_external")]` field, and a public `external_link_registry(registry) -> Self` setter (feature-gated impl). Threads to both call sites of `Session::new` (native `Wait::wait` and wasm-unknown `IntoFuture`). |

Everything is `#[cfg(feature = "transport_external")]`-gated; without
that feature the diff is a no-op (the field, setter, and threading
vanish; call sites still compile because `#[cfg]` arms match). Feature
default in the `zenoh` crate is unchanged; `link-memory` (as before)
enables `transport_external`.

Verification (per the deliverable spec):

- Apply order 0001…0018 → apply 0019 → clean (no reject files).
- `cargo check -p zenoh --target aarch64-apple-darwin`: clean.
- `cargo check -p zenoh --no-default-features --features link-memory
  --target wasm32-wasip2`: clean.
- `zenohd` builds release (`cargo build --release --package zenohd
  --manifest-path upstream/zenoh/Cargo.toml`): clean.

Callers that never opt into the setter observe pre-0019 behaviour
(process-wide `ExternalLinkRegistry::shared()`); the `Wait::wait`
default path is bit-for-bit identical to pre-0019 when the setter
isn't invoked.

### Retro on shape vs. design brief

The design brief prescribed `TransportManagerBuilder::external_registry
(registry: Arc<ExternalLinkRegistry>)` at "~50 LOC upstream". The
actual patch is ~110 LOC (excluding Cargo.lock churn), because
threading the setter cleanly through `OpenBuilder` → `Session::new` →
`RuntimeBuilder` → `TransportManagerBuilder` → `TransportManager` →
`new_link_manager_unicast` requires touching 6 files rather than 1.
The alternative — a thread-local scope guard on
`LinkManagerUnicastExternal::new` — would have been ~30 LOC but
would not have propagated through tokio task boundaries cleanly on
native, and would have left the ABI shape unchanged in a way that
made the semantics harder to reason about. The builder plumbing is
strictly more testable, more discoverable, and more upstreamable —
if this eventually goes to `eclipse-zenoh/zenoh`, the shape is
already right.

Also: `ExternalLinkRegistry::new()` already existed in patch 0007
(returning `Self` via `Default`), so patch 0019 didn't need to add
the constructor — just the plumbing. The design brief's
"Change `shared() -> Arc<Self>` … add a `new() -> Arc<Self>`
constructor" was a false alarm: the existing constructor works
because the outer struct is a shallow `Arc` wrapper that clones
into shared identity.

---

## 3. WIT session shape as shipped

`wit/session.wit`:

- Package: `zenoh:runtime@0.1.0` (same package as every prior WIT
  file; same-package multi-file convention from Phase 2b applies —
  package doc comment lives only on `zenoh-runtime.wit`, this file's
  `package` line is bare).
- `interface session` — `session-error` variant, `source-info` +
  `sample` records, `subscription` resource with `next-sample` +
  `close`, `session` resource with `put` + `subscribe` + `close`,
  and top-level static `open(config-json5: string) -> result<session,
  session-error>`.
- `world session-component` — imports `link` + `link-network`;
  exports `session`. No `clock` / `random` import (those are
  reached transitively through Rust std → WASI 0.2's
  `wasi:clocks/monotonic-clock` + `wasi:random/random`, which show
  up in the composed component's import list as WASI 0.2 standard
  set).

`session-error` variants (design §H):

- `config-parse(string)` — JSON5 parse errors, missing keys, invalid
  ranges. Recoverable.
- `connect-failed(string)` — imported `link-network::connect` failed
  or Zenoh's Init/Open handshake failed on the returned link.
  Includes the endpoint in the message. Sometimes transient.
- `already-closed` — a prior `close` call already tore the session
  down. Not recoverable.
- `invalid-key-expr(string)` — surfaced by `put` / `subscribe`.
  Recoverable.
- `other(string)` — everything else. Not per-case actionable.

Poll-based `subscription::next-sample` per §G option G1. Returns
`option<sample>`: `None` means "no sample buffered right now, poll
again after a yield"; the design record left room for a
`session-error` on the return type, but the shipped shape drops
that — persistent `None` beyond a caller-defined deadline is the
observation-of-close story. This diverges slightly from the design
sketch (`result<option<sample>, session-error>`); the simpler
`option<sample>` shape reads cleaner and matches the ws-browser
component's `option`-based `recv` API. Documented in the WIT.

---

## 4. wit-link-adapter Send/Sync story

`crates/zenoh-wasm-wit-link-adapter/` is a standalone workspace crate
that wraps a WIT-imported `zenoh:runtime/link` resource handle as an
impl of the portable `zenoh_wasm_link::Link` trait. It has a
`WitLinkOps` trait the consuming component (which owns the
wit-bindgen-generated bindings module) implements against its own
`bindings::…::link::Link` newtype. The crate itself has no
wit-bindgen dep — genericity keeps it bindings-module-agnostic.

The `Send + Sync` collision:

- Upstream Zenoh's `LinkUnicastTrait` is unconditionally `Send +
  Sync`; the M3 `PortableLink` reverse adapter that lifts our
  portable `Link` into `LinkUnicastTrait` requires `Arc<dyn Link +
  Send + Sync>`.
- The wit-bindgen-generated `bindings::…::link::Link` (imported
  resource handle newtype) is `!Send` by default — wit-bindgen
  defensively adds `PhantomData<*const ()>` to discourage
  cross-thread use because reentrant host calls have complicated
  semantics.
- Solution: the session component provides its own newtype
  `SessionLink(pub ImportedLink)` and asserts `unsafe impl Send for
  SessionLink {}` + `unsafe impl Sync for SessionLink {}`. The
  crate-level doc in `crates/zenoh-wasm-session-component/src/lib.rs`
  documents the four preconditions that make the promise
  legitimate (wasip2 single-threaded, futures_executor top-level
  block_on, non-reentrant host, integer handle inside the resource
  type).

The wit-link-adapter crate itself has a `send` feature (default off)
that toggles whether the `impl Link for WitLinkAdapter<L>` requires
`L: Send + Sync`. The session component enables `send`. Test
coverage: 5 unit tests in `crates/zenoh-wasm-wit-link-adapter/src/
lib.rs::tests` cover metadata caching, write forwarding, read
forwarding, write_all loop on short writes, and idempotent close
using a hand-rolled `FakeWitLink: WitLinkOps` — no wit-bindgen dep
in the tests either.

---

## 5. Session component's config-parsing + link-registration flow

`crates/zenoh-wasm-session-component/src/open.rs::open_session`:

1. Parse `config_json5` as a `serde_json::Value` via `json5::from_str`.
   Failure → `SessionError::ConfigParse`.
2. Walk `value["connect"]["endpoints"]` (skipped if missing) and
   collect the string array. Endpoints without a value are ignored.
3. Construct a fresh `zenoh_link_external::ExternalLinkRegistry::new()`
   (patch 0019 per-session isolation).
4. For each endpoint string:
   - Split at first `/` into `(proto, address)`. Skip if the proto
     isn't `ext` (upstream Zenoh handles the other schemes).
   - Strip any trailing `?metadata` / `#config` suffix from the
     address before dialing (those are zenoh-side annotations, not
     host-dialable characters).
   - Invoke the imported `link_network::connect(dial_address)`. On
     failure → `SessionError::ConnectFailed` with the endpoint in
     the message.
   - Wrap the returned WIT link in `SessionLink(...)` → `WitLinkAdapter::
     from_wit(...)` (portable-`Link` shape) → `PortableLink::new(...)`
     (upstream `LinkUnicastTrait` shape) → `Arc<dyn LinkUnicastTrait>`.
   - `registry.register(endpoint, arc)` — key is the full locator
     string (matches how `LinkManagerUnicastExternal::new_link` looks
     it up in patch 0013).
5. Build the upstream `Config` by iterating top-level keys of the
   parsed value and calling `config.insert_json5(key, re_serialized)`.
   This is upstream's supported way of building a config from a
   JSON5 tree.
6. Call `zenoh::open(config).external_link_registry(registry.clone()).
   await` inside `futures_executor::block_on`. Patch 0019's setter
   is what routes the per-session registry down to the transport
   manager.
7. Wrap the resulting `zenoh::Session` in `SessionResource { inner:
   Mutex<Option<Session>>, registry }` — the registry Arc is kept
   alive as a field so upstream's transport manager can still see
   registered links through its own clone of the same underlying
   `Arc<Mutex<HashMap<...>>>`.

`session::put` and `session::subscribe` on the exported resource
each `futures_executor::block_on` a small async closure calling
the corresponding `Session::put(...).await` /
`declare_subscriber(...).await`, mapping errors to `SessionError`.

`session::close` (see §6 for the wasm-close story) drops the session
inside `block_on(async move { drop(session); Ok(()) })`, routing
through patch 0012's fire-and-forget Drop.

`subscription::next-sample` calls `subscriber.handler().try_recv()`
(non-blocking). Sample conversion via
`sample_convert::sample_to_wit`:

- `key-expr` — copied from `sample.key_expr().as_str()`.
- `payload` — `sample.payload().to_bytes().into_owned()`.
- `encoding` — `sample.encoding().to_string()` (upstream's Display
  produces a mime-ish string).
- `timestamp-ns` — computed from `sample.timestamp()` (a
  `uhlc::Timestamp`) by converting NTP64 to Unix nanos manually
  (uhlc has no direct helper; the split-secs-and-frac formula is
  documented inline in `sample_convert.rs`).
- `source-info` — `sample.source_info()` (behind upstream's
  `unstable` feature) with the ZID rendered via `Display` and the
  `SourceSn` widened `u32 → u64`.

`subscription::close` drops the subscriber inline (no async); the
Subscriber's own Drop handles undeclare.

---

## 6. The two flagged risks

### Risk 1: jco compat — **PASSED on day 1**

The task brief said "smoke-test jco transpile within day 1". Done
immediately after the session component's first successful build:

```sh
jco transpile crates/zenoh-wasm-session-component/target/wasm32-wasip2/release/*.wasm \
  -o /tmp/jco-smoke
```

Result:
- jco 1.15.3 succeeded end-to-end.
- Output size: 6.27 MiB core wasm + 15.6 KiB JS shim + 135 KiB
  driver + interface `.d.ts` files.
- Import list matches expectations exactly:
  - `zenoh:runtime/link@0.1.0`
  - `zenoh:runtime/link-network@0.1.0`
  - Standard WASI 0.2 set: cli/{environment, exit, stdin, stdout,
    stderr, terminal-*}, io/{error, poll, streams},
    clocks/{monotonic-clock, wall-clock}, filesystem/{types,
    preopens}, random/{random, insecure-seed}
- The generated `zenoh_wasm_session_component.d.ts` declares the
  full `session-component` world with all four resources
  (`session`, `subscription` — via the exported `session` interface
  namespace) and correct types for `sample` / `source-info` /
  `session-error`.

No P0 blockers surfaced. Phase 5 (browser session round-trip) is
unblocked at the toolchain level.

### Risk 2: nested `Handle::block_on` at new sites — **1 site surfaced**

The Phase 3 design record §D anticipated this class of risk and
enumerated three specific candidate sites: publisher warmup during
`session::open`, subscriber declaration, and close-via-WIT before
Drop.

**Two sites turned out fine:**

- `session::open` → `zenoh::open(config).await`: works cleanly under
  `futures_executor::block_on`. Same code path m4b_demo exercises;
  the added patch 0019 setter runs before the async body and
  doesn't introduce any new suspension points.
- `session::subscribe` → `session.declare_subscriber(...).await`:
  works cleanly. The subscriber returns immediately once its
  handler is registered; upstream doesn't wait on a peer round-trip
  for local declarations in client mode.
- `session::put` → `session.put(...).await`: works cleanly. Same
  shape as m4b's put.
- `subscription::next-sample` → `handler.try_recv()`: non-blocking
  by construction; no nested-runtime hazard.

**One site required a workaround — session::close.** Two failure
modes surfaced during bring-up:

1. First attempt: `block_on(session.close().await)` panicked in
   `<tokio::time::sleep::Sleep>::new_timeout` with "there is no
   reactor running, must be called from the context of a Tokio 1.x
   runtime". Root cause: `CloseBuilder::IntoFuture` uses
   `tokio::time::timeout(...).await`, which needs an ambient tokio
   reactor. `futures_executor::block_on` doesn't establish one (by
   design — that's what keeps the *other* sites' nested Handle::
   block_on calls unpanicked).
2. Second attempt: `session.close().wait()` panicked in
   `<CachedParkThread>::park` → `<Condvar>::wait` → `condvar wait
   not supported`. Root cause: `CloseBuilder::wait` routes through
   `ZRuntime::Net.block_in_place(future)`, which on wasm becomes
   `Handle::block_on(future)` (patch 0016 alias). Tokio's
   current-thread runtime parks the thread on a condvar when a
   task suspends; wasip2 has no threads and its `Condvar::wait`
   panics.

**Landing solution: rely on patch 0012's fire-and-forget Drop.** The
WIT `close` body simply takes the session out of its `Mutex<Option>`
and drops it inside `futures_executor::block_on(async move { drop
(session); Ok(()) })`. Patch 0012's `Drop for Session` (on wasm)
calls `Handle::spawn(close_future)` on the current tokio Handle —
which is exactly what we need. The close message gets driven while
our top-level executor is still alive; the WIT call returns Ok(())
as soon as the drop is scheduled.

Trade-off: the WIT `close` returns Ok before the peer's close-ack
lands. That matches upstream's own Drop-based cleanup semantics for
wasm and is documented in `src/lib.rs::close`. A caller that needs
close-ack semantics has to poll on a separately-observable signal
(subscription disconnect, session Drop-time telemetry) — not
available in the Phase 4 WIT surface but a candidate for `@0.2.0`.

**No new upstream patch (0020+) was needed for close.** A patch that
cfg-splits `CloseBuilder::IntoFuture` on wasm to skip the timeout
would still hit the second failure mode (Handle::block_on inside
CachedParkThread::park). The truly correct fix on wasm is
fire-and-forget spawn — which patch 0012 already delivers, and
which the WIT close now correctly routes through. The design brief
anticipated this ("If you hit … same fix pattern as patches
0016/0017"); the specific site turned out to be reusing 0012 rather
than adding new cfg-splits.

Zenohd server-side trace on the round-trip:
```
New transport opened between 5d3bd... and cd524... — whatami: client
RX task failed: Read error on TCP link ... early eof
```
The "early eof" is exactly the fire-and-forget close producing a
peer-side signal — the TCP link tears down cleanly from zenohd's
perspective.

---

## 7. Handoff for Phase 5

Phase 5 (browser session round-trip via jco) needs:

**Ready to ship:**

- `wit/session.wit` composes cleanly with `wit/link.wit` +
  `wit/link-network.wit`.
- Session component compiles on wasm32-wasip2 and transpiles via
  jco 1.15 (Risk 1 verified).
- Session ↔ wasi-tcp round-trip is proven end-to-end
  (`scripts/m5p4-session-e2e.sh`).

**Blocking items for Phase 5:**

1. **Second link factory: ws-browser composition world.** The
   session component targets `world session-component` which
   imports `link` + `link-network`. The ws-browser component
   already exports these (Phase 2b-ws). The obvious composition:

   ```sh
   wac plug \
     crates/zenoh-wasm-session-component/target/.../*.wasm \
     --plug crates/zenoh-wasm-link-ws-browser-component/target/.../*.wasm \
     -o zenoh.browser.pre-jco.wasm
   jco transpile zenoh.browser.pre-jco.wasm -o browser-out/ \
     --map 'zenoh:host/websocket=../host-impl/websocket.js'
   ```

   Small verification: the ws-browser component's world is
   `link-network-ws-browser-component` (from a different package,
   `zenoh:link-ws-browser@0.1.0`), which exports `zenoh:runtime/link`
   + `zenoh:runtime/link-network` re-uses. That should satisfy the
   session's imports through `wac plug`'s type-matching, but Phase 5
   should verify — worst case a tiny recipe file is needed.

2. **Nested-block_on hazard on wasm-unknown (jco) executor.** M4c
   ran on wasm32-unknown-unknown with wasm-bindgen; patch 0018's
   cfg-split of `OpenBuilder::IntoFuture` handles it. jco transpiles
   wasm32-wasip2 to JS; the wasip2 branch of patch 0018 preserves
   the Ready(self.wait()) shape. Whether that works inside jco's
   preview2-shim `wasi:clocks/monotonic-clock` polyfill (which
   backs `std::time::Instant::now()` under `preview2-shim`) is
   verifiable via jco's built-in Node.js driver — but not yet
   verified against a real browser. Phase 5 should add a browser
   driver test.

3. **Close-path on browser.** The current close-via-Drop relies on
   patch 0012's `Handle::spawn` running before the JS execution
   context tears down. jco's async model runs each guest call to
   completion synchronously (JS promise resolves once the guest
   returns); a spawned task from Drop may not get its executor tick.
   Phase 5 needs to verify or add an explicit "wait for close-ack"
   knob if browser callers need it. A candidate is to expose a
   companion async `close-async` in `@0.2.0` that yields to the JS
   event loop until close completes.

4. **Composition topology for browser: single instance vs multi.**
   Phase 4's e2e uses a single session component instance
   (single-session per composed .wasm). Patch 0019 supports
   multi-session — but Phase 5's browser story should decide whether
   one tab hosts one or many session components. This isn't a
   pre-blocker; the WIT ABI supports both.

5. **jco's `--async-mode jspi` for wasm-unknown.** Phase 4 uses jco's
   default sync mode. If Phase 5 hits the close-path issue in browser
   Node.js drivers, `--async-mode jspi` may be the escape hatch (JS
   Promise Integration lets wasm suspend/resume at JS await points).
   Requires opt-in on both jco and the browser (Chrome 137+, Firefox
   Nightly). Document if used.

**Not blocking Phase 5:**

- Sample source-info uses upstream's `unstable` feature. The
  `zenoh` dep's `unstable` feature is already enabled in
  `zenoh-wasm-session-component`'s Cargo.toml. Phase 5's browser
  composition inherits this without additional configuration.
- No new upstream patches (0020+) surfaced. Patch chain is
  0001–0019 as of this landing.
- All prior round-trips (m4a, m4b, m5p1 memory, m5p2a clock,
  m5p2a random, m5p2a wasi-tcp) still pass unchanged.

---

## Appendix: File inventory

| Path | Purpose | Size / LOC |
|---|---|---|
| `patches/0019-zenoh-per-session-external-registry.patch` | Per-session `ExternalLinkRegistry` threading | ~350 lines of diff, ~110 LOC upstream |
| `wit/session.wit` | Session interface + `session-component` world | 168 lines |
| `crates/zenoh-wasm-wit-link-adapter/` | Generic `WitLinkAdapter<L: WitLinkOps>` for lifting WIT `link` → portable `Link` | 5 tests, ~360 LOC |
| `crates/zenoh-wasm-session-component/` | The guest (wasm32-wasip2, cargo-component) | ~550 LOC of Rust |
| `crates/zenoh-wasm-m5p4-session-host/` | wasmtime driver | ~180 LOC |
| `scripts/m5p4-session-e2e.sh` | Turnkey reproducer | ~120 lines shell |
| `docs/milestone-5-p4-session-component.md` | This landing record | ~2600 words |

Composed session-component wasm: 6.72 MiB (session-component 6.61
MiB + wasi-tcp-component 212 KiB). Aligns with the design record's
estimate ("comparable to M4b's ~6.9 MiB baseline is a reasonable
guess"). No `wasm-opt` / `strip` applied — Phase 5 can size-optimize
if the browser case demands it.
