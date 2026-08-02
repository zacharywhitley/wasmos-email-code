---
milestone: M2-link-abstraction
date: 2026-07-29
topic: foundation
status: shipped
patches:
scripts:
examples:
prerequisite_milestones:
  - M1c-zenoh-util-restructuring
followup_milestones:
  - M2b-runtime-abstraction
  - M2c-native-link-adapter
  - M2d-wasi-tcp-link
  - M3-plan
summary: |
  Portable link abstraction — introduces the `crates/zenoh-wasm-link`
  trait (byte-pipe `write`/`read`/`close` with `mtu`, `local_addr`,
  `remote_addr`, `is_reliable`, `is_streamed`) and
  `crates/zenoh-wasm-link-memory` reference impl so wasm builds can
  substitute link implementations for the native `zenoh-link-commons`
  socket-shaped stack that patches 0001-0006 could not cover. Trait
  is deliberately stripped of upstream `Priority`/`Locator` types
  so a per-target adapter layer can absorb the vocabulary gap.
---
# Milestone 2a — Portable link abstraction

Status: prototype landed as `crates/zenoh-wasm-link` (trait) and
`crates/zenoh-wasm-link-memory` (reference impl).

This is the decision record for audit `docs/wasm-portability-audit.md`
§5 step 4 ("add link abstraction"). It refines that step in light of
the empirical wall reached at the end of Milestone 1c (§9.4 postscript:
`zenoh-link-commons` on `wasm32-wasip2` still fails at `socket2` because
the crate is fundamentally native-socket-shaped) and the recommendation
in `docs/wasi-capability-map.md` §4b that TCP/UDP-flavored links become
a WIT-shaped abstraction whose wasip2 default delegates to
`wasi:sockets` and whose browser default is host-supplied.

---

## 1. Framing

Milestones 1a–1c cleared the wasm-hostile *runtime primitives* out of
Zenoh's lower crates (patches 0001–0006 gated tokio's `net`/`fs`/
`rt-multi-thread` featureset, filesystem access, and interface
discovery behind `cfg(not(target_family = "wasm"))`). Those patches
were narrow, upstreamable, and preserved public API. But they stopped
short of the layer where upstream Zenoh actually *touches* the socket:
`io/zenoh-link-commons/src/{tcp.rs, dscp.rs, listener.rs, multicast.rs}`
unconditionally use `socket2::Socket`, `tokio::net::{TcpSocket,
UdpSocket}`, `tokio_util::sync::CancellationToken` around task
handles, and (via `zenoh_util::net::set_bind_to_device_*`) the
interface-binding shims that patch 0002 already excluded on wasm.
`--target wasm32-wasip2` still fails on `socket2` regardless of
patches 0001–0006. Retrofitting `zenoh-link-commons` in place to
compile on wasm would delete or gate away most of what it does — its
value on native is precisely the socket-shaped abstractions we cannot
express on wasm.

Step 4 of the audit's §5 sequence anticipated exactly this: introduce
a portable link *trait* in the outer workspace, provide the in-memory
reference implementation, and design how upstream's native link
manager surface becomes one implementation behind that trait rather
than the only link surface. That is the shape of this milestone.

Explicitly out of scope: touching upstream, adding a WIT file, building
a `wasi:sockets` implementation, building any browser implementation.
Those are follow-up milestones with their own decision records.

---

## 2. Upstream vocabulary survey

`upstream/zenoh/io/zenoh-link-commons/src/` exposes, in decreasing
order of relevance to this milestone:

- **`LinkUnicastTrait`** (`unicast.rs:57`) — the byte-pipe abstraction
  every reliable transport implements. Methods: `get_mtu`, `get_src`,
  `get_dst`, `is_reliable`, `is_streamed`, `get_interface_names`,
  `get_auth_id`, `supports_priorities`, `async write(&self, buf,
  Option<Priority>)`, `async write_all`, `async read`, `async
  read_exact`, `async close`. Supertrait: `Send + Sync`. Object-safe
  via `async_trait`. Wraps in `LinkUnicast(NewLink)`, where
  `NewLink::MixedReliability { reliable, best_effort }` is how a
  single logical link can multiplex two reliability levels behind one
  handle.
- **`LinkMulticastTrait`** (`multicast.rs:49`) — same shape, plus a
  `read` that returns `(usize, Cow<'a, Locator>)` so the receiver
  learns the sender's locator. No `is_streamed`; multicast is
  intrinsically datagram-preserving.
- **`LinkManagerUnicastTrait`** (`unicast.rs:32`) — connection
  establishment surface: `new_link(EndPoint) -> LinkUnicast`,
  `new_listener`, `del_listener`, `get_listeners`, `get_locators`.
  This is where socket bind/connect logic lives.
- **`LinkManagerMulticastTrait`** (`multicast.rs:36`) — same for
  multicast.
- **`Link`** (`lib.rs:57`) — metadata struct returned to the
  transport layer, aggregating `src`/`dst` locators, `mtu`,
  `is_streamed`, `interfaces`, `auth_identifier`, and optional
  `priorities`/`reliability`.
- **`ListenersUnicastIP`** (`listener.rs:53`) — helper for listener
  bookkeeping, unconditionally tokio-typed (`JoinHandle`,
  `CancellationToken`, `tokio::net`) and shipping with
  `zenoh_util::net::get_ipv4_ipaddrs` calls in its bind path.

Everything above the `LinkUnicastTrait`/`LinkMulticastTrait` line is
inherently native: `ListenersUnicastIP` bakes tokio tasks and
`SocketAddr` in; the concrete link managers under `io/zenoh-links/`
call `socket2::Socket::new`, `tokio::net::TcpSocket::bind_device`, and
`libc::setsockopt` for DSCP. But the two link traits themselves are,
after subtracting `Priority` and the `Locator`-shaped metadata, a
byte-oriented `AsyncRead + AsyncWrite`-alike whose shape maps cleanly
to a WIT resource with `send`/`recv`/`close` methods.

The audit (§3 Bucket A "Proposed abstraction") already prescribes
exactly this: "a `zenoh-link` trait consuming `AsyncRead + AsyncWrite`
(or a minimal `send/recv/close` async duplex) whose concrete
constructors are cfg-gated per target family." The trait we design
here is that.

---

## 3. Design decisions

### 3.1 Trait shape

One trait, `Link`, in `zenoh-wasm-link`. Methods mirror upstream's
`LinkUnicastTrait` but stripped of upstream types:

```rust
#[async_trait]
pub trait Link {
    fn mtu(&self) -> u16;
    fn local_addr(&self) -> &str;
    fn remote_addr(&self) -> &str;
    fn is_reliable(&self) -> bool;
    fn is_streamed(&self) -> bool;
    async fn write(&self, buf: &[u8]) -> Result<usize, LinkError>;
    async fn write_all(&self, buf: &[u8]) -> Result<(), LinkError>;
    async fn read(&self, buf: &mut [u8]) -> Result<usize, LinkError>;
    async fn read_exact(&self, buf: &mut [u8]) -> Result<(), LinkError>;
    async fn close(&self) -> Result<(), LinkError>;
}
```

Differences from upstream's `LinkUnicastTrait`, and why:

- **No `priority: Option<Priority>` on `write`/`read`.** Upstream's
  `Priority` enum lives in `zenoh-protocol` and pulling it in would
  violate the "trait stands alone" constraint. Priority multiplexing
  is expressed via mixed-reliability composition at a higher layer (a
  bundle of two `Link`s, one reliable, one best-effort) rather than as
  a per-call parameter. Any wasm-portable link we anticipate is going
  to be one of: a reliable byte stream (WebSocket, TCP), a datagram
  service (WebTransport datagrams, UDP), or a paired-transport mux —
  none of which have per-message priority natively; upstream's
  per-call `priority` was an artifact of QUIC.
- **`local_addr`/`remote_addr` are `&str`, not `Locator`.** For the
  same "no upstream type" reason. Locator strings on wasm may look
  like `ws://example:8080` or `mem://pair-42` or `pipe://port-3` and
  a native adapter that consumes upstream's `Locator` is free to
  stringify at the boundary.
- **`mtu` returns `u16` directly.** Upstream's `BatchSize` is a
  `pub type BatchSize = u16;` in `zenoh_protocol`. Same value, no dep.
- **No `get_interface_names` / `get_auth_id` / `supports_priorities`
  today.** These are ancillary metadata that don't affect wire
  behavior. Adding them later is backward-compatible (default-method
  or new methods on a super-trait). They are absent now because they
  have no meaningful value on any wasm impl we anticipate:
  browser-hosted WebSocket has no interface name, and TLS auth ids are
  either "not applicable" (mem, MessagePort) or "not available to the
  guest" (browser WebSocket terminates TLS in the host).
- **`close` is `async fn close(&self)`, not `close(self)`.** Matches
  upstream. Callers hold `Arc<dyn Link>` and can drop the arc without
  needing exclusive ownership.

### 3.2 Reliability and streamed expressed as metadata

`is_reliable(&self) -> bool` and `is_streamed(&self) -> bool` are
per-instance metadata, not associated types or trait-level generics.
Rationale: a single trait must accommodate reliable-ordered
byte-streams (TCP, WebSocket), unreliable datagrams (UDP, WebTransport
datagrams), and mixed-reliability multiplexes (QUIC-like). Encoding
reliability as an associated type or generic parameter would force
callers to know statically which flavor they have — the transport
layer above the link deliberately does not want that; it wants to
inspect `is_reliable()` and route accordingly. This matches upstream
verbatim.

`is_streamed()` distinguishes TCP-shaped semantics (bytes may split
or merge across `read` calls) from datagram-preserving semantics (one
`write` == one `read`, boundary preserved). Callers implementing
framing on top of a streamed link add their own length prefix;
datagram links deliver whole frames.

The `MemoryLink` reference impl advertises `is_reliable() = true` and
`is_streamed() = true` (byte-stream semantics: consecutive `write`s
can be coalesced into a single `read`, matching what upstream TCP
does). A follow-up `MemoryDatagramLink` for testing UDP-like impls is
noted in §6.

### 3.3 `Send` handling: per-impl via Cargo feature `send`

Native tokio multi-thread executors require `Send + Sync` on both
task futures and any state they close over; the browser
`wasm-bindgen-futures` executor and tokio's `LocalSet` do not. Baking
`Send + Sync` into the trait would preclude the browser wasm impls
outright; omitting it would preclude use in native `tokio::spawn`,
because `async_trait`-produced futures inherit the trait's Send-ness.

Resolution: a Cargo feature `send` on `zenoh-wasm-link`, default on:

```rust
#[cfg_attr(feature = "send", async_trait::async_trait)]
#[cfg_attr(not(feature = "send"), async_trait::async_trait(?Send))]
pub trait Link { /* ... */ }
```

With `--features send` (the default), `async_trait` produces
`Pin<Box<dyn Future + Send + 'async_trait>>` from each method, so
callers can spawn method calls on multi-thread runtimes. With
`--no-default-features`, the produced futures are `!Send` and the
trait is usable in single-threaded browser contexts. The choice is
per-workspace, not per-impl, but it is a *build-time* choice that
does not require touching the trait definition — which is what the
constraint requires: the trait itself makes no unconditional Send
statement, and downstream code that legitimately needs Send bounds
adds them at the concrete `Arc<dyn Link + Send + Sync>` site or picks
the default feature.

We deliberately do *not* add `Send + Sync` as a supertrait bound on
`Link` even under the `send` feature. Reason: forcing supertrait
`Send + Sync` would prevent any browser-side impl from ever
implementing `Link`, even the memory impl that is Send-friendly on
native but has state that isn't `Sync` on wasm. Callers that need
threadable link objects write `Arc<dyn Link + Send + Sync>`
explicitly; the trait imposes no such requirement.

### 3.4 Error type

`LinkError` — a small enum defined in `zenoh-wasm-link`:

```rust
pub enum LinkError {
    Closed,
    Io(String),
    Other(String),
}
```

Rationale for `String` payloads rather than boxing
`dyn std::error::Error + Send + Sync + 'static`: a boxed-error carrier
would force `Send + Sync` bounds that conflict with §3.3's per-impl
Send story on wasm, and — since callers in higher layers (transport,
session) will translate this into their own `ZResult` via a
conversion at the boundary — the extra polymorphism has no downstream
consumer. String payloads are what tokio's `io::Error::to_string()`
already gives us, and what upstream's `zerror!` macro synthesizes
anyway.

`Closed` is a distinct variant because both peers routinely need to
distinguish "peer closed, this is normal end-of-stream" from any
other error. `Io` is for socket-level failures (native adapter
converts `std::io::Error` at the boundary); `Other` is the escape
hatch (memory impl, browser-shim panics, etc.).

`Display` and `Error` are hand-written to avoid a `thiserror`
dependency for three variants.

### 3.5 Naming: `Link`

Considered alternatives:

- `WasmLink` — misleading; the trait is meant to be implemented by
  native adapters too. It is not "the wasm-only trait", it is "the
  trait that removes the assumption that the link is a native socket".
- `ZLink` — adopts upstream's `Z`-prefix convention but the crate is
  already namespaced `zenoh_wasm_link`, so callers write
  `zenoh_wasm_link::Link`; a `Z` prefix on the type adds no
  disambiguation.
- `Link` — clean and unambiguous in the crate. Collides at the
  type-name level with upstream's `Link` metadata struct
  (`zenoh_link_commons::Link`), but the collision is only visible if
  a caller imports both, in which case the caller renames via `use ...
  as ...`. This mirrors how upstream itself uses `LinkUnicast` and
  `Link` side by side in the same crate.

Chosen: `Link`.

---

## 4. Composition with upstream `zenoh-link-commons`

The design must accommodate a future milestone that bridges
`upstream/zenoh/io/zenoh-link-commons/src/unicast.rs::LinkUnicastTrait`
and our `zenoh_wasm_link::Link` so that on native (or wasip2 with
`wasi:sockets`) we can pick up upstream's concrete TCP/UDP/QUIC/WS/TLS
implementations without rewriting them.

Options considered:

- **(a) Blanket-adapter in a separate adapter crate.** A crate
  `zenoh-wasm-link-upstream` depends on both `zenoh_wasm_link` and
  `zenoh_link_commons`, exports `pub struct UpstreamLink(pub
  Arc<dyn LinkUnicastTrait>)`, and provides `impl
  zenoh_wasm_link::Link for UpstreamLink`. Priority-taking methods
  pass `None`. Locators are stringified via `Display`. No upstream
  change; both crates' dep sets stay isolated. Trivial to reverse.
- **(b) A dedicated native adapter crate with domain-specific
  wrapping.** Same as (a) but with additional type wrappers per
  transport (TcpLink, WsLink, etc.). More code for no clear benefit
  now; useful only if the browser side also has protocol-specific
  wrappers that would benefit from symmetry.
- **(c) Upstream PR that relocates `LinkUnicastTrait` into a
  minimal-dependency crate we can share with browser.** Requires
  upstream to accept factoring out the trait from `zenoh-link-commons`
  (which is Zenoh-branded and pulls `zenoh-protocol`), landing a
  patch, and then adding a blanket `impl` on our side. Higher
  coordination cost, moves at Eclipse Zenoh's release cadence, and
  our trait signature deliberately differs (no `Priority`, string
  addrs) so the shared crate would still need adaptation.

**Recommendation: option (a).** It costs a small adapter crate, no
upstream change, no coupling of our trait to upstream's dep graph
(critical for the wasm/browser side), and preserves upstream's
freedom to keep evolving `LinkUnicastTrait` without our sign-off. The
adapter crate is where the semantic bridging lives (default priority,
locator stringification, `MixedReliability` handling by picking one
side and re-emitting metadata via `is_reliable`).

This is not a Milestone 2a deliverable — it belongs to whatever
milestone first tries to use a native TCP link from the outer
workspace. Naming reservation: `crates/zenoh-wasm-link-upstream`, not
yet stubbed.

---

## 5. Anticipated concrete impls

### 5.1 `MemoryLink` (this milestone)

Reference implementation in `crates/zenoh-wasm-link-memory`. Two
paired links created by `MemoryLink::pair() -> (MemoryLink,
MemoryLink)`. Each direction is an `async_channel::unbounded::<Vec<u8>>()`;
one link owns sender-a + receiver-b, the other owns sender-b +
receiver-a. Reads splice successive chunks together (byte-stream
semantics: `is_streamed() == true`), so N `write(bytes)` calls
followed by one large `read` returns however many bytes were queued.
Dropping either link, or calling `close()`, drops that link's sender
and the peer's next `read` returns `LinkError::Closed`.

Reliability: `is_reliable() == true`. There is no path in memory that
loses a chunk.

This impl is the correctness oracle for every future impl: any
`Link` impl must be substitutable for `MemoryLink` in a test.

### 5.2 `wasi:sockets/tcp` (future milestone)

WASI Preview 2 supplies TCP directly. The impl compiles under
`cfg(all(target_family = "wasm", target_os = "wasi"))`, imports
`wasi:sockets/tcp` via `wit-bindgen`, and exposes the
`input-stream`/`output-stream` pair from `wasi:io/streams` as the
`write`/`read` machinery. `is_streamed = true`, `is_reliable = true`,
`local_addr`/`remote_addr` from the socket's own accessors. The
`send` Cargo feature is off in this build; the wasip2 host is
single-threaded from tokio's perspective. Bind and listener are in
the sibling `LinkManager`-equivalent (deferred to a follow-up
milestone: this milestone only defines the `Link` trait, not a
manager trait).

### 5.3 WebSocket via `wasm-bindgen` (future milestone)

Browser target `wasm32-unknown-unknown`. Wraps `web_sys::WebSocket`;
send is straightforward, receive uses an `mpsc` channel filled by an
onmessage handler installed on construction. `is_streamed = false`
(WebSocket delivers whole messages, boundaries preserved). `is_reliable
= true`. `local_addr` is unavailable in browser (returns
`"ws:local"`); `remote_addr` returns the URL passed at construction.

### 5.4 WebTransport (future milestone)

Same target. WebTransport gives both a reliable byte-stream API and a
datagram API; each surfaces as a distinct `Link` impl. The
byte-stream flavor is `is_streamed = true, is_reliable = true`; the
datagram flavor is `is_streamed = false, is_reliable = false`. Both
share the trait unchanged.

### 5.5 `MessagePort` intra-worker fabric (future milestone)

Browser target. `MessagePort` for cross-worker IPC (SharedWorker,
DedicatedWorker). Datagram-preserving, reliable, high-throughput.
Serves as the wasm equivalent of Unix socket pairs for co-located
components. `is_streamed = false`, `is_reliable = true`.

### 5.6 What the trait explicitly does not accommodate

- **Multicast group management.** `LinkMulticastTrait::read` returns
  the sender's locator; our `Link::read` does not. If a multicast
  impl is added later it will be a separate trait (`MulticastLink`)
  in the same crate. This is deferred deliberately: no wasm target we
  care about today has meaningful multicast (browsers have none;
  `wasi:sockets/udp` multicast join is unverified per WASI capability
  map §7 open question 1).
- **Zero-copy buffer handoff.** No `Bytes` type in the signatures; we
  copy through `&[u8]` / `&mut [u8]`. WIT resource semantics do the
  same, so the trait remains WIT-shaped. A future `shared-memory`
  capability would add methods to a super-trait, not change the base.
- **Connection establishment.** No `LinkManager` trait yet. Follow-up
  milestone; this one is only the byte-pipe surface.

---

## 6. Open questions

1. **Manager trait shape.** Upstream's `LinkManagerUnicastTrait`
   returns `LinkUnicast` (which wraps `NewLink::MixedReliability` for
   QUIC). Do we need a manager surface in our first browser milestone
   or can browser callers construct `Link`s directly from URLs?
   Leaning toward "construct directly" for browser (the WebSocket
   constructor takes a URL) and deferring the manager trait until we
   have a use for it.
2. **Should `Link` require `Debug`?** Upstream's `LinkUnicastTrait`
   does not, but `LinkUnicast` provides a hand-written `Debug` via
   `Deref`. Adding `Debug` as a supertrait would help logging; the
   cost is a `Debug` impl on every impl. Not blocking.
3. **What are the memory link's exact backpressure semantics?**
   Currently `async_channel::unbounded` — writes never block. For
   stress tests emulating slow consumers we may want a bounded
   variant behind a constructor parameter. Trivial to add.
4. **Multicast `MulticastLink`.** Deferred, but the eventual shape
   (per-recv sender locator, no `is_streamed`) is already known from
   upstream. Deliberately not stubbed today.
5. **`LinkError` conversion to upstream's `zenoh_result::Error`.**
   The adapter crate (§4) will supply `impl From<LinkError> for
   zenoh_result::Error`. Any caller in the outer workspace that needs
   both error currencies at once will pick up that impl.
6. **Should `write` return `Result<(), LinkError>` (like a datagram)
   or `Result<usize, LinkError>` (like a stream)?** Currently:
   `usize` for `write`, `()` for `write_all`. Mirrors upstream and
   AsyncWrite convention. But WIT's `send(list<u8>) -> result<u32,
   error>` also matches, so no change needed.
