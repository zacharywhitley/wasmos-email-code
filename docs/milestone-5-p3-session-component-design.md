---
milestone: M5-p3-session-component-design
date: 2026-07-30
topic: session
status: design-only
patches:
scripts:
examples:
prerequisite_milestones:
  - M5-p2b-wit-split
  - M5-p3-open-questions
followup_milestones:
  - M5-p4-session-component
summary: |
  Session component design record — five key decisions covering the
  minimal pub/sub WIT surface (`session`/`subscriber` resources), the
  M3 injection-point reuse for wiring, sync WASI-0.2 ABI with a
  poll-based subscriber, tokio bundled inside the guest, and a bespoke
  `WitLinkAdapter` extracted into its own helper crate. Blueprint the
  Phase 4 implementation record executes against, alongside the P1
  open-questions resolutions.
---
# Milestone 5 Phase 3 — Session component design

Status: design record (no code). Written after Phase 1 (link WIT round-trip),
Phase 2a (clock + random + wasi-tcp components), and Phase 2b (WIT split +
ws-browser component) landed; consumes the toolchain, resource-lifetime,
async-to-sync, and per-world-per-import conventions those phases settled.
All line numbers refer to the pinned submodule commit
`81c6c933b6e41d72a05f04c4442ef57717ddc72b` (tag `1.9.0`) with patches
0001–0018 applied. No upstream patch is added by this design; Phase 3
implementation may add one small optional patch (§E).

Sibling doc `milestone-5-p3-open-questions.md` enumerates the small set
of decisions Phase 3 implementation should confirm with a human before
building.

---

## Contents

1. Executive summary — five key decisions
2. §A — the session WIT surface (recommendation + sketch)
3. §B — wiring the session guest to upstream Zenoh
4. §C — imports-vs-exports asymmetry for the link resource
5. §D — the runtime story (tokio inside the guest)
6. §E — upstream cfg-gate audit and (near-zero) patch plan
7. §F — configuration input shape
8. §G — backpressure and event delivery (subscriber shape)
9. §H — error variant design
10. §I — composition and deployment story (wac + jco)
11. Phase 3 → Phase 4 handoff: implementation-agent deliverables
12. Open questions (deferred, not blocking)

---

## 1. Executive summary — five key decisions

**D1. WIT surface is "minimal pub/sub" (§A option A1+).** One `session`
resource with `open`, `put`, `subscribe`, `close`; one `subscriber`
resource with `next-sample` (poll shape). Optional `declare-publisher`
so the WIT can express warmup / configured publications, but no
queryable, no get, no config typed record. Keeps Phase 3's ABI tight
enough to fit through wit-bindgen 0.44 cleanly, matches the
`docs/milestone-5-plan.md` §3.4 sketch almost verbatim, and mirrors
exactly the surface the M4b / M4c demos already prove end-to-end.
Everything beyond it is a `zenoh:runtime@0.2.0` bump.

**D2. Wiring uses M3's existing injection point unchanged (§B option
B1).** The session component crate takes a Rust dep on upstream `zenoh`
with `--no-default-features --features client,link-memory`. At
`session::open` time it drains the imported `link-network::connect` (or
`link-memory::create-pair`) result, wraps it in a small
`WitLinkAdapter` implementing our `zenoh_wasm_link::Link`, wraps that
in the existing `zenoh_wasm_link_external::PortableLink`, and calls
`ExternalLinkRegistry::shared().register_endpoint(...)` before invoking
`zenoh::open(config)`. This is the same code the M4b wasip2 demo and
M4c browser demo already run; only the input source of the link
changes.

**D3. Session guest bundles tokio (§D option D1).** Reuses the
`tokio = --no-default-features --features rt,sync,macros,time,io-util`
featureset patches 0001+ established. Session-level exports use
`futures_executor::block_on` at their entry (same pattern the concrete
link components use) so the WIT ABI stays synchronous under WASI 0.2.
Tokio's timer routes to `wasi:clocks/monotonic-clock` on wasip2 and to
the browser's `setTimeout` shim on jco; both come in via the composed
capability providers rather than the session's own imports.

**D4. Bespoke `WitLinkAdapter` lives in a new small helper crate,
`zenoh-wasm-wit-link-adapter` (§C).** The bridge from a WIT `link`
resource to `zenoh_wasm_link::Link` is a self-contained ~150 LOC piece
that has one obvious owner: the session component that consumes it. But
it is also the WIT-side mirror of the M2c `UpstreamLink` adapter and
the M3 `PortableLink` reverse adapter, and future components (a
router-mode component; an integration-test host) will want to consume
imported links the same way. Extract it into its own crate from the
start so Phase 3's session crate stays a single-purpose ~500-LOC glue
layer and the adapter is unit-testable in isolation with a wasmtime
in-process host driving it.

**D5. Session ABI stays synchronous under WASI 0.2 with a poll-based
subscriber (§G option G1); WASI 0.3 upgrade is a `@0.2.0` package
bump, not a Phase 3 concern.** `session::open` blocks until Zenoh's
Init/Open FSM completes (or fails). `subscriber::next-sample` returns
`option<sample>` and is called in a driver loop with cooperative yield
between calls. Under WASI 0.3, `next-sample` becomes a
`stream<sample>` on the resource; the Rust guest code changes but the
consumer's mental model doesn't. Keeps Phase 3 buildable on the same
toolchain (`cargo-component 0.21`, `wit-bindgen 0.44`,
`wasm-tools 1.254`, `jco 1.15`) Phases 1 and 2 already pin.

---

## 2. §A — The session WIT surface

Zenoh's Rust API is broad. `Session`, `Publisher`, `Subscriber`,
`Queryable`, `Query`, `Reply`, `Sample`, `KeyExpr`, `Selector`,
`Config`, `ZBytes`, plus fluent builders and IntoFuture ceremony on
each. Modelling all of it in WIT is a milestone in its own right.

### Options

- **A1 — Minimal.** `session` resource with `open` / `put` /
  `subscribe` / `close`. Enough to prove end-to-end. This is the M4b
  and M4c demo shape verbatim. Grows organically as callers surface.
- **A2 — Pub/sub-complete.** A1 plus `declare-publisher` (returns a
  `publisher` resource with pre-computed key expression); plus a
  handful of common per-put knobs (encoding, priority, congestion
  control, express); plus richer `sample` (source-info, timestamp,
  encoding). No get/queryable.
- **A3 — Full.** Everything in Rust today, including queryable, get,
  liveliness, matching listeners, storage. Big lift; no known Phase 3
  consumer.

### Recommendation: A1+ (minimal, with optional `declare-publisher`)

Pick A1 as the floor with one A2 concession: `declare-publisher` as an
export from the outset. Reasoning:

- **Phase 3's job is proving the loop, not shipping the whole API.**
  Every additional method is another sync-in-async surface, another
  place resource-lifetime debts accrue, another set of tests. A1 is
  what M4b/M4c demonstrate live today.
- **`declare-publisher` is nearly free.** It's a WIT resource with one
  method (`put`); the guest binding is a wrapper around
  `Session::declare_publisher(...).await?`. Adding it now lets the
  session component signal "the publisher warmup happens once, not
  per-put", which is real perf on high-frequency streams. Skipping it
  means every WIT-side put re-does the KeyExpr parse and route
  resolution.
- **Everything else waits for a caller.** get/queryable, replies,
  matching listeners, storage — none has a Phase 3 consumer. Growing
  the WIT to serve a real client's need is cheap
  (`zenoh:runtime@0.2.0` bump; WIT is versioned); adding surface
  without a caller adds maintenance without benefit.
- **`list<u8>` vs `wasi:io/streams`: keep `list<u8>` for Phase 3.**
  Phase 1 (§3.1) established the direct-list shape for `Link::read` /
  `write`; the same rationale applies here for `put` payload and
  `sample.payload`. The canonical-ABI copy cost per payload is real
  but not measured against a real load yet; a Phase-4 benchmark
  should decide whether to upgrade to `stream<u8>` on
  `sample.payload` before shipping the WASI 0.3 variant. Streams are
  where large-payload optimization lives; Phase 3's job is
  correctness first.

### Sketch (`wit/session.wit`)

```wit
package zenoh:runtime@0.1.0;

// Session interface — the top-level export of the composed
// zenoh.component.wasm. Session state lives inside the resource;
// dropping the resource closes the session. `open` is a static
// constructor. Errors are stringly-typed for Phase 3 (see §H).

interface session {
    use link.{link};

    /// Errors reported by any session-level operation. Stringly-typed
    /// for Phase 3 — upstream Zenoh's own `zenoh_result::Error =
    /// Box<dyn IError + Send + Sync>` is stringly-typed too, and a
    /// caller has no more actionable information than a message. A
    /// future @0.2.0 can promote well-known cases (invalid-config,
    /// no-router, key-parse-error, closed) to typed variants without
    /// breaking existing callers who only look at Display.
    variant session-error {
        /// Malformed config JSON5, unknown config key, invalid value
        /// range. Recoverable by fixing the config.
        invalid-config(string),
        /// Zenoh session-open handshake failed (no peer, wrong
        /// version, transport error, timeout). Recoverable by fixing
        /// the peer or waiting.
        open-failed(string),
        /// KeyExpr syntax error. Recoverable by fixing the key.
        invalid-key-expr(string),
        /// Peer/router closed the session or the transport died
        /// asynchronously. Not recoverable on this session; caller
        /// should open a new one.
        closed(string),
        /// Anything else — internal error, unexpected state, upstream
        /// bug. Not actionable per-case; caller retries or gives up.
        other(string),
    }

    /// One Zenoh Sample as delivered to a subscriber.
    ///
    /// Payload as `list<u8>` for Phase 3 — see design doc §A for the
    /// list-vs-stream trade-off and the deferred upgrade path. Encoding
    /// omitted from Phase 3 (all payloads are opaque bytes on the
    /// caller side); a @0.2.0 with a typed `encoding` field is a
    /// backward-compatible addition.
    record sample {
        key-expr: string,
        payload: list<u8>,
    }

    /// A live Zenoh session. Corresponds to `zenoh::Session`.
    resource session {
        /// Open a session against a caller-supplied JSON5 config plus
        /// zero or more pre-connected link resources.
        ///
        /// The `link` resources are consumed by open — the caller
        /// hands them off. On success, they belong to the session
        /// until it closes. On failure, the resources are dropped
        /// (which closes the underlying transports).
        ///
        /// The address grammar in the config's `connect.endpoints`
        /// must contain matching `ext/…` entries for each supplied
        /// link, in the same order — the session component registers
        /// each link under its endpoint via M3's
        /// ExternalLinkRegistry before invoking `zenoh::open`. See
        /// design doc §B for the wiring.
        open: static func(
            config-json5: string,
            links: list<link>,
        ) -> result<session, session-error>;

        /// Publish `payload` on `key-expr`. Equivalent to
        /// `session.put(key_expr, payload).await`. Blocks until the
        /// message enters the local session's send queue, not until
        /// the peer acknowledges.
        put: func(
            key-expr: string,
            payload: list<u8>,
        ) -> result<_, session-error>;

        /// Declare a publisher on `key-expr` and return it as a
        /// resource. Cheaper than repeated `put` for high-frequency
        /// keys because the key-expression parse and route
        /// installation happen once per publisher, not per put.
        declare-publisher: func(
            key-expr: string,
        ) -> result<publisher, session-error>;

        /// Declare a subscriber and return it as a resource whose
        /// `next-sample` method yields inbound samples one at a time.
        /// See §G for the poll shape and its WASI 0.3 upgrade path.
        declare-subscriber: func(
            key-expr: string,
        ) -> result<subscriber, session-error>;

        /// Close the session. Idempotent. Dropping the resource
        /// without calling `close` also closes; `close` is here for
        /// callers who want to observe close-time errors.
        close: func() -> result<_, session-error>;
    }

    /// A pre-declared publisher. Cheaper per-put than `session.put`.
    resource publisher {
        /// Publish `payload` on this publisher's pre-declared key.
        put: func(payload: list<u8>) -> result<_, session-error>;
    }

    /// A live subscription. `next-sample` polls the internal channel;
    /// see design doc §G for the driver contract and backpressure
    /// story.
    resource subscriber {
        /// Take the next inbound sample.
        ///
        /// Returns `Ok(Some(sample))` if one is ready.
        /// Returns `Ok(None)` if no sample is ready right now — the
        /// caller should yield to the host (via a caller-side sleep
        /// or a driver-level microtask yield) and call again.
        /// Returns `Err(closed)` if the subscription has been closed
        /// (peer disconnect, session close, subscriber drop pending);
        /// no further samples will arrive.
        next-sample: func() -> result<option<sample>, session-error>;
    }
}

/// The composed session world. Imports every capability the session
/// crate needs; exports the session interface. This is the world the
/// Phase 3 session component targets. Concrete deployment worlds
/// (§I) copy this shape and swap the imported link factory.
world session-component {
    import link;
    import link-network;
    import clock;
    import random;
    // wasi:cli/io/filesystem come in incidentally through Rust std +
    // upstream zenoh's dep graph; not declared here.

    export session;
}
```

Key shape decisions in this sketch:

- **`open` takes `list<link>` explicitly.** The alternative — the
  session component internally calls the imported `link-network::
  connect(...)` for each endpoint in the config — is possible but
  conflates two things the composition layer is better at:
  (i) which link factory to use (memory / wasi-tcp / ws-browser),
  (ii) which address to dial. Handing the links in explicitly means
  the same session component works with all three link providers
  (and future ones) without knowing which factory produced them.
- **`config-json5` is the same JSON5 string zenoh already parses.**
  See §F.
- **Errors are stringly-typed variants.** See §H for the mapping.
- **Sample carries `key-expr` + `payload` only.** See §A for what's
  deferred.

---

## 3. §B — Wiring the session guest to upstream Zenoh

Two shapes considered:

### B1 — Direct Rust dep on upstream `zenoh`

The session component crate depends on `zenoh = { path =
"../../upstream/zenoh/zenoh", default-features = false, features =
["client", "link-memory"] }`. Inside `session::open`:

1. Iterate the WIT-supplied `list<link>` and the config's
   `connect.endpoints`, pair them (in-order), wrap each WIT `link` in
   a `WitLinkAdapter` implementing `zenoh_wasm_link::Link`, wrap that
   in `PortableLink`, register with `ExternalLinkRegistry::shared()
   .register_endpoint(&endpoint, arc)`.
2. Parse the config JSON5 into `zenoh::Config`. Ensure
   `mode = client` and `connect.endpoints` matches the registered
   `ext/...` keys. Fail if they don't align.
3. Call `zenoh::open(config).await` inside a `block_on` scope. Return
   the `Session` inside a WIT `session` resource.
4. Forward `session::put(...)`, `declare_subscriber(...)`,
   `declare_publisher(...)`, `close()` to the corresponding
   `Session::` methods; wrap results / errors into the WIT shapes.

This is the identical shape M4b and M4c already run. The only
substitution is that the source of the `Link` moves from a Rust-level
`WasiTcpLink::connect(...)` / `ws_connect(...).await` call to a
WIT-imported `link-network::connect(...)` or
`link-memory::create-pair()` call.

Cost estimate:
- Session component crate (`crates/zenoh-wasm-m5p3-session-component`,
  or a shorter name): ~500 LOC, mostly the `impl Guest`s.
- `WitLinkAdapter` helper crate (see §C): ~150 LOC.
- Rebuild / config wiring across two crates, no new upstream patches.

### B2 — Reimplement Zenoh's session state machine on WIT

Session component owns nothing upstream — no dep on `zenoh`. Instead it
speaks the Zenoh protocol wire format directly against links it takes
via WIT. Publish, subscribe, and the Init/Open handshake are all
re-implemented in the guest crate.

Cost: huge. Zenoh's session logic is thousands of LOC of async state
machines. Any protocol-level upstream change would require re-catching
it here. The current cfg-gate patch set (0001-0018) covers upstream's
wasm-hostilities; a rewrite forgoes that leverage entirely.

### Recommendation: B1

Overwhelmingly. Rationale:

- **Zero new upstream patches.** The whole M3 injection story (patch
  0007 + 0013's ExternalLinkRegistry) was built exactly for this
  moment. B1 consumes it verbatim.
- **All the M4 e2e demos are proof-of-life.** M4a on native, M4b on
  wasip2, M4c in browser — all three run the same
  `PortableLink → ExternalLinkRegistry → zenoh::open` sequence B1
  proposes. The WIT wrapping is thin; the surrounding architecture
  is settled.
- **Correctness compounds.** Upstream fixes flow through with no
  additional work; if patch 0017's `spawn_blocking` fix ever needs a
  successor, we don't have to re-derive it.

### Where the bridge code lives

The `WitLinkAdapter` (Rust type wrapping the WIT-imported `link`
resource and implementing our `zenoh_wasm_link::Link`) is the natural
mirror of M2c's `UpstreamLink` (upstream → portable) and M3's
`PortableLink` (portable → upstream). Add a third small crate:

```
crates/zenoh-wasm-wit-link-adapter/
├── Cargo.toml       -- native + wasip2 + wasm32-unknown-unknown; std only
├── src/
│   ├── lib.rs       -- pub use adapter::WitLinkAdapter;
│   └── adapter.rs   -- ~150 LOC of #[async_trait] impl Link
```

The crate depends only on `zenoh-wasm-link` (portable trait) and on the
Rust bindings that wit-bindgen generates for `zenoh:runtime/link` as an
*imported* resource. Because wit-bindgen bindings are generated
per-component, the adapter crate takes the bindings as a generic
parameter or by trait re-export — the session component (and any
future consumer) provides the concrete bindings module. Alternative:
duplicate the ~150 LOC into the session component crate directly. Not
recommended — the crate cost (extra manifest, extra bindings-gen
callsite) is small, and the reuse for a future router-mode component
is real.

The session component crate itself:

```
crates/zenoh-wasm-m5p3-session-component/
├── Cargo.toml       -- targets wasm32-wasip2, cargo-component driven
├── wit/             -- session.wit alongside per-crate imports
├── src/
│   ├── lib.rs       -- #[allow(warnings)] mod bindings; impl Guests
│   ├── adapter.rs   -- instantiates WitLinkAdapter around imported link
│   └── open.rs      -- session::open body: register links, call zenoh::open
```

Standalone workspace (empty `[workspace]` block), matching Phase 1/2
convention. Not a member of the outer workspace.

---

## 4. §C — Imports-vs-exports asymmetry for the link resource

WIT `resource link` is single-owner (Phase 1 §4 established path (b)).
Upstream Zenoh internally holds `Arc<dyn LinkUnicastTrait>`,
multi-owner. Two directions of translation are needed inside the
session component.

### 4.1 WIT-imported link → Rust `Arc<dyn Link + Send + Sync>`

The `WitLinkAdapter` wraps the imported WIT `link` resource. Sketch:

```rust
// crates/zenoh-wasm-wit-link-adapter/src/adapter.rs
use core::sync::atomic::{AtomicU16, Ordering};
use zenoh_wasm_link::{Link as PortableLinkTrait, LinkError};

/// Wraps a WIT-imported `link` resource (as generated by wit-bindgen
/// for the `zenoh:runtime/link` interface's imported side) as a Rust
/// impl of `zenoh_wasm_link::Link`. This is the WIT-side mirror of
/// M2c's `UpstreamLink` and M3's `PortableLink`; the direction here
/// is "guest imports a WIT link, hands its bytes as a portable Link
/// to the rest of the guest's Rust code".
pub struct WitLinkAdapter<L> {
    /// The imported WIT resource. `L` is the wit-bindgen-generated
    /// Rust type for the imported `link` resource (differs per
    /// component-instance's binding module). Owned by-value — WIT
    /// resource ownership is single-owner (Phase 1 §4 decision), so
    /// this struct is the sole holder.
    inner: L,
    /// Cached local/remote address so `Link::local_addr` /
    /// `remote_addr` can return `&str` without re-crossing the WIT
    /// boundary on every access.
    local: String,
    remote: String,
    /// Cached MTU (same rationale).
    mtu: u16,
    /// Cached reliability / framing flags.
    reliable: bool,
    streamed: bool,
}

impl<L: WitLinkOps> WitLinkAdapter<L> {
    pub fn from_wit(inner: L) -> Self {
        let local = inner.local_address();
        let remote = inner.remote_address();
        let mtu = inner.mtu();
        let reliable = matches!(inner.reliability(), Reliability::Reliable);
        let streamed = matches!(inner.framing(), Framing::Streamed);
        Self { inner, local, remote, mtu, reliable, streamed }
    }
}

#[async_trait::async_trait]
impl<L: WitLinkOps + Send + Sync> PortableLinkTrait for WitLinkAdapter<L> {
    fn mtu(&self) -> u16 { self.mtu }
    fn local_addr(&self) -> &str { &self.local }
    fn remote_addr(&self) -> &str { &self.remote }
    fn is_reliable(&self) -> bool { self.reliable }
    fn is_streamed(&self) -> bool { self.streamed }

    async fn write(&self, buf: &[u8]) -> Result<usize, LinkError> {
        // Synchronous WIT call from an async body — same as our
        // concrete link components do internally. The WIT method is
        // sync from the guest's perspective; the wait (if any) lives
        // in the host implementation.
        self.inner
            .write(buf)
            .map(|n| n as usize)
            .map_err(map_wit_err)
    }

    async fn read(&self, buf: &mut [u8]) -> Result<usize, LinkError> {
        let out = self.inner.read(buf.len() as u32).map_err(map_wit_err)?;
        let n = out.len();
        buf[..n].copy_from_slice(&out);
        Ok(n)
    }

    async fn close(&self) -> Result<(), LinkError> {
        self.inner.close().map_err(map_wit_err)
    }
}
```

`WitLinkOps` is a small trait the session component implements against
its own wit-bindgen output; the adapter doesn't depend on any specific
binding module. Alternative shape: skip the trait indirection and pin
the adapter to a specific bindings module — makes the crate less
reusable but keeps compile times down. Deferrable.

Once wrapped, the session component composes the standard M3 chain:

```rust
let portable: Arc<dyn PortableLinkTrait + Send + Sync> =
    Arc::new(WitLinkAdapter::from_wit(wit_link));
let upstream: Arc<dyn LinkUnicastTrait> =
    Arc::new(PortableLink::new(portable)?);
ExternalLinkRegistry::shared().register_endpoint(&endpoint, upstream);
```

This is the identical wrapping sequence M4b's `wasip2_main.rs` runs
today; the only substitution is that `portable` originates from a
WIT-imported resource rather than a Rust-level `WasiTcpLink::connect`.

### 4.2 WIT-exported session methods → Rust `Session` calls

Straightforward. `session::put(key_expr, payload)` receives WIT-side
`String` + `Vec<u8>`, calls `self.inner.put(&key_expr, payload).await`.
No lifetime or resource-ownership pitfalls: WIT-lifted values are
already `Vec<u8>` / `String` owned by the guest.

The one subtlety: `Session::declare_subscriber(...)` returns a
`Subscriber<flume::Receiver<Sample>>` whose `recv_async()` yields the
sample stream. The WIT `subscriber` resource stores that whole
subscriber and forwards `next-sample` calls to `try_recv()` (or
`recv_async` with a poll adapter — see §G). No async iterator escape,
no lifetime coupling between the subscriber and the parent session
beyond what upstream already enforces.

---

## 5. §D — The runtime story

The session component runs upstream `zenoh`, which uses tokio for
every internal async primitive (channels, timers, spawns). The guest
needs a tokio runtime alive when session code executes.

### Options

- **D1 — Bundle tokio in the guest.** Same
  `default-features = false, features = ["rt", "sync", "macros",
  "time", "io-util"]` featureset patches 0001+ established. Tokio's
  current-thread runtime lives inside the wasm module.
- **D2 — Import a WIT `runtime` capability from the host.** The host
  provides `spawn`, `sleep`, join semantics. Complex — projecting
  tokio's task model through WIT is enormous (see plan-doc §9 open
  question 7); no benefit unless multiple components on the same host
  can share one host executor.
- **D3 — No internal runtime; expose `poll_*` shapes.** Guest exposes
  `poll_open` / `poll_step` methods that return `Pending` /
  `Complete`; caller drives an event loop. Awkward WIT surface,
  fights against upstream Zenoh's async-fn shape.

### Recommendation: D1

Rationale:

- **Upstream Zenoh is tokio-native.** Ripping tokio out is a
  strategic project of its own; D1 is what M4b/M4c already do.
- **Tokio's featureset compiles on wasip2 clean.** Patches 0001+
  proved it, and Phase 1's `futures-executor::block_on` pattern
  already exercises it.
- **Time source is provided by the composed clock component (or
  wasi:clocks directly).** On wasip2, `tokio::time::sleep` routes
  transparently to `wasi:clocks/monotonic-clock` via `std::time`.
  On jco (browser via preview2-shim), the same route runs through
  jco's browser polyfill, which is backed by `setTimeout`. Both
  cases: the session component doesn't have to import the WIT clock
  interface (the plan-doc's Phase 3 world does — see §I). It's
  imported because a caller composing the session with a custom
  clock provider expects it to be there; the session itself uses
  it only indirectly, via tokio's time driver.

### Guest-side execution pattern

Every WIT export body wraps its async body in `block_on`, matching
Phase 1 (`MemoryLink`) and Phase 2a (`WasiTcpLink`) — see
`crates/zenoh-wasm-link-wasi-tcp-component/src/lib.rs`'s `write` /
`read` / `close` for the shape. Key wrinkle: `block_on` sets a tokio
runtime context, but many of upstream Zenoh's internal
`ZRuntime::…block_in_place(async_expr)` sites (patch 0016's audit)
call `Handle::block_on` on *their own* tokio runtimes. Nested
`Handle::block_on` panics with "Cannot start a runtime from within a
runtime".

The mitigation both M4b and M4c apply: use `futures_executor::block_on`
(NOT `tokio::runtime::Runtime::block_on`) as the top-level driver.
`futures-executor` doesn't establish a tokio runtime context, so the
inner `ZRuntime` runtimes are free to `Handle::block_on` their own
handles without triggering the nested-runtime detector. Phase 3's WIT
export bodies do the same.

Concretely:

```rust
impl GuestSession for SessionResource {
    fn put(&self, key_expr: String, payload: Vec<u8>) -> Result<(), SessionError> {
        futures_executor::block_on(async {
            self.inner
                .put(&key_expr, payload)
                .await
                .map_err(map_session_err)
        })
    }
    // ... same shape for declare_subscriber, declare_publisher, close.
}
```

Note: the `open` static constructor is trickier because
`zenoh::open(...).await` is where the nested-runtime hazard fires
first (M4b/M4c both hit it during bring-up, patch 0018 among others
addressed it). Phase 3 implementation should exercise `session::open`
early and often against real peers to catch any remaining wasm-hostile
sites the concrete-link demos didn't cover.

### wasm32-unknown-unknown via jco

The session component compiles for wasm32-wasip2. jco transpiles it
into a JS module for browser use. Under jco, WASI 0.2 imports the
component uses (via Rust std + upstream zenoh's dep graph) route to
`@bytecodealliance/preview2-shim`. That shim provides wasi:clocks,
wasi:random, wasi:cli/io/filesystem enough for the session code to
run. Tokio's time driver, filtered through `std::time`, routes
through the shim's `wasi:clocks/monotonic-clock`, which on browser
uses `performance.now()` + `setTimeout`. Same shape M4c already
runs, only now under jco instead of wasm-bindgen.

Patch 0018 (M4c-prep, wasm-unknown-unknown time fix) may or may not
apply directly — jco routes `std::time` through preview2-shim, so the
"panics on Instant::now" case that patch 0018 fixed for pure
wasm32-unknown-unknown may not surface under jco (jco's std really is
tokio-and-wasi-flavored, not the browser-tokio-shim of M4c's
wasm-bindgen path). This is one of the concrete
verify-early-in-Phase-3 items §E discusses.

---

## 6. §E — Upstream cfg-gate audit and patch plan

Every existing patch that the M4b or M4c live demo path exercises is
load-bearing for Phase 3, because Phase 3 is packaging that same
runtime path as a component. Enumeration:

| Patch | Purpose | Phase-3 relevance |
|---|---|---|
| 0001 | `zenoh-runtime` wasm featureset — tokio subset | Load-bearing. Session pulls this. |
| 0002 | `zenoh-util` wasm — env / filesystem gate | Load-bearing. Session pulls this transitively. |
| 0003 | `zenoh-link-commons` wasm — socket2 / tokio-net split | Load-bearing. Session's PortableLink dep chain hits this. |
| 0004 | `zenoh-task` wasm — task-spawning featureset | Load-bearing. |
| 0005 | `zenoh-transport` wasm — transport-layer featureset | Load-bearing. |
| 0006 | `zenoh-ext` wasm — ext-layer featureset | Load-bearing. |
| 0007 | `zenoh-link-external` new crate + `LinkKind::External` | Load-bearing. This is the injection point. |
| 0008 | socket2 wasm cfg | Load-bearing. |
| 0009 | `zenoh-sync` wasm — event-listener stub | Load-bearing. |
| 0010 | `zenoh-plugin-trait` wasm — plugin surface stub | Load-bearing. |
| 0011 | `zenoh-orchestrator` scouting wasm — bail-out for scouting | Load-bearing. |
| 0012 | `Session::Drop` wasm fix — spawn on active handle | Load-bearing. |
| 0013 | canonical-key in registry — registration ergonomics | Load-bearing. Session uses `register_endpoint` (M4c pattern). |
| 0014 | scouting-bail refinement — respect explicit endpoints | Load-bearing. |
| 0015 | dead-code cleanup (warnings-only) | Not load-bearing but keeps the wasip2 build warning-clean. Session inherits `-D warnings` cleanliness. |
| 0016 | nested-`block_on` audit fixes | Load-bearing. |
| 0017 | `spawn_blocking` wasm fix | Load-bearing. |
| 0018 | wasm-unknown-unknown time / IntoFuture cfg-split | Load-bearing for M4c. See below for Phase 3 caveat. |

### Feature set the session component uses

The session's Cargo dep on upstream `zenoh`:

```toml
zenoh = {
    path = "../../upstream/zenoh/zenoh",
    default-features = false,
    features = ["client", "link-memory"]
}
```

- `client` — Phase 3 uses it as a marker (upstream defines it as `[]`
  today, per M3 plan §5.3). If Phase 3 finds a real cfg site that
  needs to be client-only, we file a follow-up patch to expand
  `client`'s meaning; leaving it as a marker is fine.
- `link-memory` — turns on `transport_external`. This is what wires
  patch 0007's registry into `LinkManagerBuilderUnicast::make`.

### Whether `ExternalLinkRegistry` needs per-session isolation

M3 plan §9 open question 1 and §7 risk 1 flagged the process-wide
`LazyLock` registry as a concern for multi-session hosts. Phase 3
implementation should probably introduce a per-session registry
before the session component ships to any multi-session host
(browser tabs with multiple concurrently open Zenoh sessions,
wasmtime hosts running multiple session instances). The mechanism
already exists: `ExternalLinkRegistry::new()` constructor is public
in patch 0007. What's needed is threading a registry instance
through `TransportManagerBuilder` so a session can register its
own links to its own registry instead of the shared one.

Optional new patch: **`patches/0019-per-session-external-registry.
patch`** — adds a `TransportManagerBuilder::external_link_registry
(registry: ExternalLinkRegistry)` setter that, when set, overrides
`ExternalLinkRegistry::shared()` inside `LinkManagerUnicastExternal
::new_link`. Design deferred to Phase 3 implementation; may not be
needed if Phase 3 ships as a single-session shape and defers
multi-session to M6a (router deployment) or an M5-p3-followup.

Not blocking Phase 3. Recommend: Phase 3 implementation begins by
building the session component with the shared registry (single
session per component-instance), documents the multi-session
limitation in the design record, and files patch 0019 as a
follow-up when a real multi-session consumer surfaces.

### `IntoFuture for OpenBuilder` — patch 0018

Patch 0018's cfg-split makes `IntoFuture for OpenBuilder` return the
real inner async future on `wasm32-unknown-unknown, not-wasi`,
matching browser executor conventions. On `wasip2` it stays on the
native `Ready(self.wait())` path.

For Phase 3's session component running under wasmtime (wasip2
target), this cfg-split is exactly what we want — the session's
`open` body does `zenoh::open(config).await` inside
`futures_executor::block_on`, and the native `Ready(self.wait())`
path is what routes through the M4b-tested sync-in-async chain.

For Phase 3's session component running under jco (wasm32-wasip2
target, but *executed* on JS), the same wasip2 `Ready(self.wait())`
path runs. This is a slightly untested combination — M4c ran on
`wasm32-unknown-unknown` with wasm-bindgen, not on wasm32-wasip2
under jco. Phase 3 should verify this combination works end-to-end
before declaring victory. If jco's WASI shim doesn't cooperate with
`Ready(self.wait())`, a further cfg-split (e.g. gating on a
`zenoh-jco` cargo feature the session crate turns on) may be needed
— but this is a "verify then fix" question, not a "design now" one.

### Summary

- 0 new patches required to build the session component.
- 1 optional patch (0019 — per-session registry) that becomes
  required if the session component is deployed multi-session.
- Possibly 1 more patch depending on what jco surfaces when the
  session component is transpiled and driven under it — the same
  bring-up-driven patching process M4b and M4c already ran.

---

## 7. §F — Configuration input shape

### Options

- **F1 — Pass JSON5 string through.** WIT method signature is
  `open(config-json5: string, links: list<link>) -> result<...>`. The
  session guest parses via `zenoh::Config::default() +
  insert_json5(...)`, exactly what M4b and M4c do today.
- **F2 — Typed WIT config record.** Model `mode`, `connect.endpoints`,
  `scouting.multicast.enabled`, and any other fields the session
  component actually uses as a WIT record. Guest translates
  record → `zenoh::Config`.

### Recommendation: F1

- **Delegates parsing to upstream.** The JSON5 shape is upstream's
  contract, versioned with upstream. F1 tracks upstream automatically;
  F2 drifts when upstream adds config keys.
- **Matches every existing caller.** M4b's `wasip2_main.rs` and M4c's
  `browser_main.rs` both build config via
  `Config::default() + insert_json5(...)`. Handing the guest the
  same JSON5 blob is one line at the WIT boundary and no translation
  step.
- **The typing win is small.** WIT record types are attractive because
  they give the caller autocomplete + compile-time schema, but
  Zenoh's config is deep and hierarchical; a WIT record that covers
  even the fields Phase 3 uses would be 20+ fields and would drift.
  Better to hand the whole blob through and let upstream validate.

### Where does the JSON come from?

The caller decides. Three shapes fit:

- **Constructor arg (recommended for Phase 3).** The JS or Rust host
  calls `session::open(json_string, links)` with the JSON5 baked into
  the call. Zero I/O from the guest's perspective. Matches the M4b/M4c
  hard-coded-endpoint shape.
- **File via wasi:filesystem.** Guest imports `wasi:filesystem` and
  reads a `zenoh.json5` at start. Adds an import to the world;
  callers must grant filesystem access. Fine on wasmtime, awkward on
  browser (jco's preview2-shim has a filesystem shim, but browser
  file access is CSP-restricted).
- **Import from host via bespoke WIT.** Host provides a `zenoh:host/
  config` interface with a `get_config() -> string` method. Most
  flexible; not needed for Phase 3.

Recommend: Phase 3 uses the constructor-arg shape. Callers wanting
file-based config wrap the session component in a driver that reads
the file and passes the string to `open`. Adding `wasi:filesystem`
imports to the session world is a Phase 4 concern.

---

## 8. §G — Backpressure and event delivery

Subscribers deliver an unbounded stream of samples. WIT has three
shapes:

- **G1 — Pull model.** `subscriber` resource with `next-sample:
  func() -> result<option<sample>, session-error>`. Ok(Some) if a
  sample is ready; Ok(None) if none is ready right now; Err(closed)
  on subscription end.
- **G2 — Push via `stream<sample>`.** WIT 0.3 native stream. Not
  fully supported in `cargo-component 0.21` or `wit-bindgen 0.44`;
  jco 1.15 has partial support.
- **G3 — Callback via WIT export-from-host.** Guest imports a
  `zenoh:host/subscriber-callback` interface with an `on-sample`
  method; the guest invokes host callbacks from inside a spawned
  task. Complex, requires host-side reentrancy.

### Recommendation: G1

Rationale:

- **Toolchain compatibility.** G1 works on the same
  cargo-component 0.21 + wit-bindgen 0.44 + wasm-tools 1.254 stack
  Phases 1 and 2 use. G2's `stream<sample>` would require upgrading
  the toolchain and revisiting Phase 1/2 components' compat, which
  is scope creep.
- **Matches the Phase 2b-ws would-block pattern.** The ws-browser
  component's `recv` returns `Ok(None)` when no message is ready,
  and the JS driver loops with a setTimeout yield. Phase 3's
  `next-sample` uses the same shape: `Ok(None)` means "poll again
  after a yield". Callers already know this pattern.
- **WASI 0.3 upgrade is a package-version bump.** When
  `zenoh:runtime@0.2.0` cuts, `next-sample` becomes a
  `stream<sample>` method on the resource; the guest binding
  changes but the caller mental model stays the same.

### The driver contract

The session component's `subscriber` resource stores the
`Subscriber<flume::Receiver<Sample>>` from upstream. `next-sample`
calls `try_recv()`:

```rust
impl GuestSubscriber for SubscriberResource {
    fn next_sample(&self) -> Result<Option<Sample>, SessionError> {
        futures_executor::block_on(async {
            match self.inner.handler().try_recv() {
                Ok(sample) => Ok(Some(sample_to_wit(sample))),
                Err(flume::TryRecvError::Empty) => Ok(None),
                Err(flume::TryRecvError::Disconnected) => {
                    Err(SessionError::Closed(
                        "subscription channel disconnected".into()
                    ))
                }
            }
        })
    }
}
```

Trade-off documented: `try_recv` is not asynchronous, so this
implementation is a busy-poll from the caller's perspective. Caller
mitigations:

- Under wasmtime (Rust host, tokio-driven): sleep between calls or
  use a `Notify` on the caller side.
- Under jco (browser): the `next-sample` returns `Ok(None)` back into
  JS; the driver loop uses `await new Promise(r => setTimeout(r, ms))`
  between polls, letting the JS event loop drain any tokio-driven
  progress on the guest side (samples arrive as the guest's tokio
  runtime makes progress).

An alternative for Phase 3-b: replace `try_recv` with a bounded
`recv_async` that blocks the WIT export for up to N ms
(configurable). Trades busy-poll for a longer WIT method call
duration; probably better ergonomics for callers that don't want to
implement backoff. Deferred as a Phase 3 implementation refinement.

---

## 9. §H — Errors

Every WIT export can fail. The `session-error` variant sketch in §A
picks these cases:

| Variant | Upstream category | When | Actionable |
|---|---|---|---|
| `invalid-config(string)` | `Config::insert_json5(...)` errors, `EndPoint::from_str(...)` errors | At `open` before dial | Yes — fix the config |
| `open-failed(string)` | `zenoh::open(config).await` errors: no peer, wrong version, transport error, timeout | During `open` | Sometimes — fix the peer, or retry |
| `invalid-key-expr(string)` | KeyExpr parsing errors on `put` / `declare_subscriber` / `declare_publisher` | Any method | Yes — fix the key |
| `closed(string)` | Session or subscriber closed asynchronously | Any post-open method | No — open a new session |
| `other(string)` | Everything else | Anywhere | No — retry or give up |

**Design principle.** Prefer stringly-typed variants for Phase 3.
Every upstream error is ultimately `Box<dyn std::error::Error + Send
+ Sync>`; there's no ergonomic way to preserve the source chain
through WIT. A future `@0.2.0` package version can promote well-known
cases (e.g. `key-expr-error` with a typed structure) without breaking
the current shape — new variants added to a WIT variant are
backward-compatible when the caller only handles known ones plus a
default.

**Transient vs permanent.** The variant tag itself doesn't encode
retry semantics. Callers who care can pattern-match:

- `invalid-config`, `invalid-key-expr` are permanent (won't succeed on
  retry with the same input).
- `open-failed`, `other` may be transient (peer not up yet, timeout).
- `closed` is permanent for the current session; must open a new one.

Documenting this in the WIT comments and in the caller README is
sufficient for Phase 3. A `retriable: bool` field on the variant
would be nicer but overspecifies for a first release.

---

## 10. §I — Composition and deployment story

Two composition tools in the ecosystem:

- **`wac plug`** (Bytecode Alliance) — imperative composition, one
  producer per plug. Used by Phase 2b to compose the ws-browser
  component. Well-established.
- **`wac compose`** with a `.wac` recipe file — declarative
  composition, multiple producers, named wiring. More flexible;
  harder to reason about on the first read.

For Phase 3's deployment recipes we use whichever is clearer per
scenario; the wasip2 flavor is straightforward `wac plug`, and the
browser flavor may want a recipe file because jco's `--map` cannot
express component-to-component wiring.

### wasip2 deployment recipe

```sh
# Build the pieces (already built by prior phases + Phase 3):
cargo component build --release --target wasm32-wasip2 \
  --manifest-path crates/zenoh-runtime-clock-component/Cargo.toml
cargo component build --release --target wasm32-wasip2 \
  --manifest-path crates/zenoh-runtime-random-component/Cargo.toml
cargo component build --release --target wasm32-wasip2 \
  --manifest-path crates/zenoh-wasm-link-wasi-tcp-component/Cargo.toml
cargo component build --release --target wasm32-wasip2 \
  --manifest-path crates/zenoh-wasm-m5p3-session-component/Cargo.toml

# Compose. Session component is the "socket" (takes plugs); each
# capability component is a "plug" (satisfies imports).
wac plug \
    crates/zenoh-wasm-m5p3-session-component/target/.../session-component.wasm \
  --plug crates/zenoh-runtime-clock-component/target/.../*.wasm \
  --plug crates/zenoh-runtime-random-component/target/.../*.wasm \
  --plug crates/zenoh-wasm-link-wasi-tcp-component/target/.../*.wasm \
  -o zenoh.wasip2.wasm

# Run under wasmtime.
wasmtime run \
  -S inherit-network -S tcp \
  --dir=. \
  zenoh.wasip2.wasm \
  --invoke 'session::open(...)'
# (Realistically: a small native binary that instantiates the
# composed component and calls session::open through wasmtime's
# component-model host bindings — see Phase 3 §11 for the driver
# crate.)
```

The composed `zenoh.wasip2.wasm` exports `zenoh:runtime/session` and
imports only WASI 0.2 interfaces. Any WASI 0.2 host (wasmtime, jco,
future WASI hosts) can instantiate it.

### Browser deployment recipe

```sh
# Same session + clock + random components, but swap the wasi-tcp
# link component for the ws-browser link component.
wac plug \
    crates/zenoh-wasm-m5p3-session-component/target/.../session-component.wasm \
  --plug crates/zenoh-runtime-clock-component/target/.../*.wasm \
  --plug crates/zenoh-runtime-random-component/target/.../*.wasm \
  --plug crates/zenoh-wasm-link-ws-browser-component/target/.../*.wasm \
  -o zenoh.browser.pre-jco.wasm

# Transpile with jco, providing the bespoke zenoh:host/websocket
# implementation from the M5p2b-ws recipe.
jco transpile zenoh.browser.pre-jco.wasm \
  -o browser-out/ \
  --name zenoh-browser-session \
  --map 'zenoh:host/websocket=../host-impl/websocket.js'

# Consume from a browser page:
# <script type="module">
#   import { session } from './browser-out/zenoh-browser-session.js';
#   const sess = await session.open(configJson5, [linkResource]);
#   ...
# </script>
```

Same composed session bytes drive both deployments; the difference is
in which link provider is composed in and whether jco transpiles
afterwards. That's the whole point of Phase 3.

### Composed component size

Phase 1's memory link component was 105 KiB unstripped. Phase 2b-ws
was ~79 KiB (mostly bindings). The session component will be
substantially larger because it embeds patched upstream `zenoh` —
comparable to M4b's ~6.9 MiB baseline is a reasonable guess. Worth
measuring in Phase 3 completion; if it exceeds ~10 MiB, we look at
`wasm-opt`, `strip`, or feature-narrowing.

---

## 11. Phase 3 → Phase 4 handoff

An implementation agent starting from this design record and cold-
starting Phase 3 needs the following deliverables:

### Deliverable 1 — the WIT

`wit/session.wit` at the workspace root, following the Phase 2b
same-package convention (`package zenoh:runtime@0.1.0;` on the first
non-blank line, no leading comments; header comment goes below).
Interface + resources per §A sketch. World `session-component` per
§A sketch.

### Deliverable 2 — the WIT link adapter crate

`crates/zenoh-wasm-wit-link-adapter/` (standalone workspace like the
component crates):
- `Cargo.toml` — depends on `zenoh-wasm-link`; no upstream deps.
- `src/lib.rs` + `src/adapter.rs` — the `WitLinkAdapter<L>` +
  `WitLinkOps` trait sketched in §C.
- Unit tests: not much to test in isolation without a wasmtime driver;
  most of the coverage comes from the session component's e2e tests.

### Deliverable 3 — the session component crate

`crates/zenoh-wasm-m5p3-session-component/` (standalone workspace):
- `Cargo.toml` — cargo-component metadata: `world = "session-
  component"`, `target.path = "../../wit"`. Deps: upstream `zenoh`
  with `--no-default-features --features client,link-memory`;
  `zenoh-wasm-link-external` (M3 reverse adapter);
  `zenoh-wasm-wit-link-adapter`; `wit-bindgen-rt`;
  `futures-executor`.
- `wit/session.wit` — as in Deliverable 1.
- `src/lib.rs` — bindings module + Guest impls for `session`,
  `publisher`, `subscriber`.
- `src/adapter.rs` — instantiates `WitLinkAdapter` around imported
  links, wraps in `PortableLink`, registers.
- `src/open.rs` — the `session::open` body: parse endpoints from
  config, pair with links, register each, call `zenoh::open`.
- `src/errors.rs` — `map_session_err`, `map_upstream_zerror`.

### Deliverable 4 — a wasmtime host driver

`crates/zenoh-wasm-m5p3-session-host/`:
- Native binary (`main.rs`) that instantiates the *composed* session
  component (`zenoh.wasip2.wasm`) via `wasmtime::component::
  Component::from_file`, calls `session::open(config, [])`, does a
  put + subscribe round-trip, asserts, prints `session roundtrip
  OK`. Same shape as Phase 1's `zenoh-wasm-m5p1-host`.
- Deferred: a "with wasi-tcp link provider" driver that composes the
  session with wasi-tcp + registers a running zenohd endpoint; that
  becomes the M5 end-to-end script (§ next deliverable).

### Deliverable 5 — end-to-end scripts

`scripts/m5-e2e.sh` — analogous to `scripts/m4b-e2e.sh`. Starts
`zenohd`, composes `zenoh.wasip2.wasm`, runs it under wasmtime,
asserts subscribe/put/echo. Prints `m5 wasip2 e2e OK`.

`scripts/m5-browser-e2e.sh` — analogous to `scripts/m5p2b-ws-e2e.
sh`. Builds and transpiles the browser-flavored composition, spins
up a WS-flavored zenohd + a browser via geckodriver, drives the
composed session through jco. Prints `m5 browser e2e OK`.

### Deliverable 6 — the landing record

`docs/milestone-5-p3-session-component.md` (implementation record,
following the Phase 2a / 2b template): what shipped, what diverged
from this design, what surprised, what remains open. Retro on
patch-audit vs actual patches needed.

### Estimated cost

Following plan-doc §7 estimates: ~800-1200 LOC of Rust in the session
component + ~200-300 LOC in the WIT-link adapter crate + ~300 LOC of
composition recipes / scripts, plus 1-2 additional upstream patches
if the bring-up surfaces new wasm-hostility. 8-14 agent-days.

---

## 12. Open questions

Non-blocking; enumerate rather than guess. See sibling doc
`milestone-5-p3-open-questions.md` for the short prioritized list a
human should confirm before implementation begins.

1. **Should `WitLinkAdapter` be generic over `L: WitLinkOps` or pin to
   a specific bindings module?** Generic is more reusable; pinned is
   simpler and faster to compile. Recommend generic; revisit if
   bindgen overhead is a problem.

2. **Does the `session::open` WIT signature really need `list<link>`?**
   Alternative: session component internally invokes imported
   `link-network::connect(...)` for each endpoint in the config. That
   would remove the "config endpoint / link list must match by
   order" implicit invariant. But it requires the session component
   to know which factory (network vs memory) to call for each
   endpoint — which the WIT world would have to constrain (e.g. by
   only importing one factory interface per world). Deferred.

3. **Per-session vs process-wide `ExternalLinkRegistry`.** Discussed in
   §E. Recommend single-session for Phase 3, patch 0019 as a
   follow-up when multi-session need surfaces.

4. **jco compatibility of the wasip2 session component.** M4c worked
   for wasm32-unknown-unknown with wasm-bindgen; the Phase 3 session
   is wasm32-wasip2 transpiled by jco. Different toolchain path.
   Verify early.

5. **Sample encoding, source-info, timestamp — deferred to @0.2.0.**
   Real Zenoh consumers want these. Not in Phase 3 scope, but the
   `sample` record should have a comment noting the intended
   additions and their backward-compat story.

6. **Long-poll `recv_async` inside `next-sample`?** Trades busy-poll
   for longer WIT call duration. Design choice for Phase 3
   implementation to make once real callers surface.

7. **Publisher congestion control / priority / express knobs.**
   Deferred to @0.2.0. Phase 3 uses upstream defaults.

8. **Whether the wac composition should also produce a queryable /
   get surface exported from the session.** No — pub/sub only for
   Phase 3.

9. **Multiple links per session.** The `open(config, list<link>)`
   shape supports N links, but nothing in the design or the wire-
   protocol expects N > 1 today. Fine; leaves the door open.

10. **A per-component-instance clock/random provider vs process-wide.**
    Follows from Q3: if multiple sessions run in the same host
    process, each needs its own clock/random (currently they don't;
    all sessions share the composed capability providers). Ties to
    the same multi-session hazard.

---

## Appendix: Comparison to plan-doc §3.4 / §5 / §7

- **§3.4** sketched a session interface almost identical to §A here.
  Only material change: this design adds `declare-publisher` as a
  first-class export (small surface, real perf win) and refines
  errors from stringly-typed `result<..., string>` to a
  `session-error` variant.
- **§5** presented two injection strategies (5a keep registry, 5b
  add `SessionBuilder::with_wit_link`). This design commits to 5a
  (matches the M3 plan §4 recommendation and every M4 demo).
- **§7** estimated Phase 3 at 800-1200 Rust LOC + 300 WIT/WAC LOC.
  Still valid.
- **§9** flagged eight open questions (WIT resource semantics vs
  Arc, WASI 0.2 vs 0.3, async-fn translation, multi-session,
  composition tool, size, WIT runtime interface, router mode).
  Phase 3 design closes: OQ1 (Phase 1 already resolved), OQ2
  (defer to @0.2.0), OQ7 (recommend no WIT `runtime`), OQ8 (defer
  to M6a). Phase 3 defers: OQ3 (async-fn translation — poll shape
  chosen for subscribers), OQ4 (multi-session — patch 0019
  proposed as follow-up), OQ5 (wac is the tool), OQ6 (size —
  measure at end of Phase 3).
