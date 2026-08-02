---
milestone: M2d-wasi-tcp-link
date: 2026-07-29
topic: foundation
status: shipped
patches:
scripts:
examples:
prerequisite_milestones:
  - M2-link-abstraction
  - M2b-runtime-abstraction
followup_milestones:
  - M4b-wasip2-tcp-interop
summary: |
  `wasi:sockets/tcp` Link implementation — first non-memory
  implementation of the `Link` trait, landed as
  `crates/zenoh-wasm-link-wasi-tcp` and green under
  `wasmtime run -S inherit-network -S tcp`. Uses sync-inside-async
  on `std::net::TcpStream` (which routes through `wasi:sockets/tcp`)
  with per-direction `async_lock::Mutex` guards, because tokio's
  `net` and `rt-multi-thread` features are `compile_error!`ed on
  every wasm target and no `wasi:io/poll` reactor is yet available.
---
# Milestone 2d — `wasi:sockets/tcp` Link implementation

Status: prototype landed as `crates/zenoh-wasm-link-wasi-tcp`. First
non-memory implementation of the [`Link`] trait from
`docs/milestone-2-link-abstraction.md` §5.2. Six end-to-end tests
run green under `wasmtime run -S inherit-network -S tcp`.

---

## 1. Framing

Milestone 2a landed the portable `Link` trait
(`crates/zenoh-wasm-link`) and its in-memory reference impl
(`crates/zenoh-wasm-link-memory`). The design record for that
milestone (§5.2) already anticipated exactly this next step:

> **`wasi:sockets/tcp` (future milestone)** — WASI Preview 2 supplies
> TCP directly. The impl compiles under
> `cfg(all(target_family = "wasm", target_os = "wasi"))`, imports
> `wasi:sockets/tcp` via `wit-bindgen`, and exposes the
> `input-stream`/`output-stream` pair from `wasi:io/streams` as the
> `write`/`read` machinery.

The wasi-capability-map document (§4b) reinforces the choice:

> **Link (Bucket A, TCP and UDP).** [...] On wasip2, the default
> constructor for `tcp://…` calls into `wasi:sockets/tcp`; on
> `unknown-unknown`, the host must supply an implementation of the
> `zenoh-link` interface.

TCP is the natural first external link because (a) it is the only
non-memory transport that already has a WASI Preview 2 answer today —
WebSocket, WebTransport, and MessagePort are all browser-only and land
under separate milestones — and (b) it lets us shake out the
sync-vs-async bridging question that every future wasip2 link impl
will hit, in a setting where the bit-level correctness bar is
well-understood.

The prototype is a working non-memory implementation of the trait,
not a fully-optimized one. Where trade-offs had to be made in the
service of shipping, they are called out below and reserved for a
follow-up milestone. Nothing here touches `upstream/zenoh/` or the
workspace root `Cargo.toml`; the parent session merges the crate
into `[workspace.members]` at land time.

---

## 2. The sync-vs-async problem, expanded

`wasm32-wasip2`'s `std::net::TcpStream` and `std::net::TcpListener`
route through `wasi:sockets/tcp` under the hood, so at first look
this milestone should be a two-file wrapper. The obstruction is
that std's socket surface is **synchronous** — `read` and `write`
block the calling wasm instance — and our `Link` trait is
**async** (`async fn write`, `async fn read`). Bridging the two on
wasip2 is not straightforward:

- **`tokio::net::TcpStream` is unavailable.** Tokio's own
  `compile_error!` at `tokio/src/lib.rs:479` gates the `net` feature
  off for every wasm target family, wasip1 and wasip2 alike.
- **`spawn_blocking` is unavailable.** Same gate covers
  `rt-multi-thread`. There is no thread to hand a blocking read off
  to.
- **Non-blocking + std's poll surface doesn't help.**
  `std::net::TcpStream::set_nonblocking(true)` works on wasip2
  (the underlying `wasi:sockets/tcp.set-listen-backlog-size` and
  friends do), but `std::net` does not expose the socket's `Pollable`
  handle to the guest, so there is no way to hand a
  `waker`-and-`Pollable` pair to a Rust async runtime. A
  hand-rolled reactor would have to abandon `std::net` and reach
  directly into the `wasi::sockets::tcp` bindings.
- **Component-model async (WASI 0.3) is not yet in wasmtime.** The
  `wasi:io/streams`+`wasi:io/poll` surface used here is the
  Preview-2-era pattern; WASI 0.3 replaces it with native `future`
  and `stream` types, but wasmtime's support for that is preview.
  Building against it today would ship a crate that fails on the
  wasmtime release the project standardizes on.

Options considered:

| Option | Approach | Verdict |
|---|---|---|
| **(A) `tokio::net::TcpStream`** | Depend on tokio's async socket. | Ruled out — `tokio/src/lib.rs:479` `compile_error!`s the `net` feature on every wasm target. |
| **(B) `spawn_blocking` bounce** | Do the sync read on a helper thread. | Ruled out — tokio's `rt-multi-thread` is gated off on wasm too, and wasip2 lacks a threadpool substrate. |
| **(C) `std::net` non-blocking + hand-rolled `wasi:io/poll` reactor** | Set the socket non-blocking, catch `WouldBlock`, register the socket's `Pollable` handle with a reactor that yields the current future. | Feasible but requires abandoning `std::net` (which does not expose the underlying `Pollable`) and depending directly on the `wasi` / `wasip2` bindings crate, plus writing a mini-reactor and integrating with the executor. Not a first-milestone deliverable. |
| **(D) WASI 0.3 native async streams** | Use component-model `future<u8>` / `stream<u8>` end-to-end. | Ruled out today — wasmtime's WASI 0.3 support is preview only. |
| **(E) Sync inside async body** | Perform the blocking `std::net` call inside the `async fn` body; the returned future resolves on first poll. | Chosen. Correct for round-trip; the sole loss is concurrency between multiple Links on one task. |

Detail on the surface obstacles we hit that shaped option (E):

- `TcpStream::try_clone` returns `Unsupported` on wasip2. The wasi
  `tcp-socket` resource is single-owner in the component model, so
  duplicating the handle is not exposed. Our first draft split the
  read and write halves into two `Mutex<TcpStream>` guards; the fix
  is to keep one owned `TcpStream` and take `&TcpStream` under two
  separate `Mutex<()>` guards, relying on the `impl Read/Write for
  &TcpStream` blanket in std. `TcpStream: Send + Sync` and
  `&TcpStream: Send` on wasip2, so the `send` feature's Send-future
  requirement is preserved without cloning the handle.
- `TcpStream::shutdown(Shutdown::Both)` works on wasip2 and does
  what the trait needs: the peer's next `read` returns 0 (mapped to
  `LinkError::Closed`) and any in-flight write on this side raises
  a matching error.
- `futures_executor::block_on` panics with `EnterError` on nested
  entry. The tests fix this by making the setup helper `async fn
  make_pair()` and awaiting it from within the outer
  `block_on(async { ... })`, rather than nesting a second
  `block_on` inside a running one.

---

## 3. Chosen approach and rationale

**Sync-inside-async, wrapped in per-direction `async_lock::Mutex`
guards on top of a single owned `TcpStream`.**

Concretely:

```rust
pub struct WasiTcpLink {
    stream: TcpStream,          // one owned handle; no try_clone
    read_lock: Mutex<()>,       // serializes readers
    write_lock: Mutex<()>,      // serializes writers
    closed: AtomicBool,         // close() idempotency
    local: String,              // cached at construction
    remote: String,
}

impl WasiTcpLink {
    pub fn connect(addr: &str) -> Result<Self, LinkError> { ... }
}

pub struct WasiTcpListener { inner: TcpListener, local: String }
impl WasiTcpListener {
    pub fn bind(addr: &str) -> Result<Self, LinkError> { ... }
    pub async fn accept(&self) -> Result<WasiTcpLink, LinkError> { ... }
}
```

Each `Link` method locks the appropriate direction and calls the
blocking `std::io::{Read,Write}` method on `&self.stream`. The
returned `async fn` future resolves on first poll — no
`Pollable` is observed, no waker is registered.

### 3.1 What this correctly delivers

- Round-tripping bytes over real WASI TCP loopback (six tests, six
  passing).
- All of the trait's semantic contracts: `Closed` mapping from EOF
  and from `BrokenPipe`/`ConnectionReset`/`NotConnected`, idempotent
  `close()`, empty-buffer no-ops, `local_addr`/`remote_addr`
  symmetry between the two ends, object-safety of the trait under
  this impl.
- `Send`-ness of the async futures under the `send` feature.
  `TcpStream: Send + Sync` on wasip2, so `&TcpStream: Send`, so
  the futures produced by `#[async_trait]` are `Send`.
- Non-wasip2 targets (native, `wasm32-unknown-unknown`) parse to an
  empty crate. `cargo check --workspace` on native will keep
  working once the parent adds this crate to `[workspace.members]`.

### 3.2 What this deliberately gives up

- **Concurrency between multiple links on a single task.** A
  blocking `read` on link A holds the wasm executor and prevents
  link B from making progress until link A's `read` returns. This
  is acceptable for a first cut because (a) the wasip2 executor is
  single-threaded from tokio's perspective anyway, (b) the primary
  consumer today is one-link-per-task, (c) upstream Zenoh's own
  transport-layer session drives each link from its own task, so
  the outermost async runtime multiplexing is still available.
- **A read blocking indefinitely blocks the whole guest.** No
  timeout, no cancellation, no `select!` interaction. Callers
  wanting a timeout must set `set_read_timeout` on the underlying
  `TcpStream` — which is possible today via a `raw_socket_mut()`
  accessor, not yet added, but trivial to expose.
- **`WasiTcpLink::connect` and `WasiTcpListener::bind` are not
  `async`.** They cannot be — returning `Self` from an async body
  requires a runtime, and the trait deliberately does not carry
  one. Callers wanting non-blocking connect will need whatever
  their outer runtime exposes.

### 3.3 Follow-up milestones this shape enables

- **A real `wasi:io/poll`-driven reactor.** Fetches the `Pollable`
  from `wasi:sockets/tcp.subscribe` (or via
  `input-stream.subscribe`/`output-stream.subscribe`), registers it
  with a wasip2-native mini-executor that yields when the pending
  set is not ready. Would need to abandon `std::net` and depend
  directly on the `wasi` / `wasip2` bindings crate. Concurrency
  restored; single-guest-thread invariant preserved.
- **A WASI 0.3 async-stream port.** Reissues the same trait using
  component-model native `stream<u8>` and `future<u8>`, once
  wasmtime's 0.3 support stabilizes.
- **Listener/manager surface parity with upstream.** Upstream
  Zenoh's `LinkManagerUnicastTrait` has richer semantics
  (`del_listener`, `get_listeners`, `get_locators`). We ship the
  minimum here — `bind` + `accept` — and let a future manager trait
  wrap this.

---

## 4. Crate shape

```
crates/zenoh-wasm-link-wasi-tcp/
├── .cargo/config.toml    # wasip2 test runner: wasmtime + tcp+network
├── Cargo.toml
└── src/
    ├── lib.rs            # crate-level doc + cfg-gated re-export
    └── wasi_impl.rs      # everything else, behind cfg(wasip2)
```

- `Cargo.toml` — path-dep on `zenoh-wasm-link`. `async-trait` and
  `async-lock` are `target.'cfg(all(target_family = "wasm", target_os
  = "wasi"))'.dependencies` so non-wasip2 targets do not pull them
  into the graph. Same for `futures-executor` as a dev-dep.
- `src/lib.rs` — public surface, `#![deny(missing_docs)]`,
  crate-level docs including the sync-vs-async note. Re-exports
  `wasi_impl::*` under the wasip2 cfg and is empty otherwise.
- `src/wasi_impl.rs` — the whole implementation and the tests. All
  under one crate-level cfg (`cfg(all(target_family = "wasm",
  target_os = "wasi"))`) via the `mod wasi_impl` gate in `lib.rs`.
- `.cargo/config.toml` — sets the wasm32-wasip2 test runner to
  `wasmtime run -S inherit-network -S tcp --`. Opt-in per target so
  native `cargo test` inside this crate stays a no-op.

Empty-on-native rather than crate-wide `#[cfg]` because the parent
workspace's `cargo check --workspace` on native must not break once
the crate is added to `[workspace.members]`. An empty native lib is
the cheapest way to satisfy that without imposing conditional
membership on the workspace root.

---

## 5. End-to-end test approach

The tests execute as a wasip2 binary under wasmtime with two
capability grants:

- `-S inherit-network` — allows `wasi:sockets` to see the host's
  network namespace; without this, `bind`/`connect` fail with
  `AccessDenied`.
- `-S tcp` — enables `wasi:sockets/tcp` specifically. Off by default
  in strict wasmtime runs.

The crate-local `.cargo/config.toml` wires this up as the
`runner` for `cargo test --target wasm32-wasip2`:

```toml
[target.wasm32-wasip2]
runner = ["wasmtime", "run", "-S", "inherit-network", "-S", "tcp", "--"]
```

Test topology: bind a `TcpListener` on `127.0.0.1:0`, connect to
the ephemeral port, accept the incoming connection. `make_pair()`
is `async fn` and returns `(WasiTcpLink, WasiTcpLink)`; awaited
from within a single `futures_executor::block_on` per test. The
six tests mirror the memory impl's test list where the behavior
translates, and add close-idempotency (which memory doesn't have
because `async_channel::close()` is inherently idempotent):

- `round_trip_both_directions` — client→server ping, server→client
  pong.
- `metadata_advertised_reliable_streamed` — `is_reliable`,
  `is_streamed`, `mtu`, and the local/remote address symmetry.
- `close_causes_peer_read_to_signal_closed` — enqueued bytes are
  drainable, then peer's next read returns `LinkError::Closed`.
- `close_is_idempotent` — three back-to-back close calls succeed.
- `empty_buffers_are_no_op` — zero-length writes/reads return
  immediately.
- `link_is_object_safe` — `&dyn Link` coerces cleanly.

Test run (from this crate's directory, `.cargo/config.toml` picked
up):

```
test wasi_impl::tests::close_causes_peer_read_to_signal_closed ... ok
test wasi_impl::tests::close_is_idempotent ... ok
test wasi_impl::tests::empty_buffers_are_no_op ... ok
test wasi_impl::tests::link_is_object_safe ... ok
test wasi_impl::tests::metadata_advertised_reliable_streamed ... ok
test wasi_impl::tests::round_trip_both_directions ... ok

test result: ok. 6 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out
```

CI has not been wired for this yet — a follow-up ticket needs to
install wasmtime in the CI image and set `wasm32-wasip2` as an
additional test target on the crate. The `.cargo/config.toml` inside
the crate makes this straightforward: only the runner binary needs
to be on `PATH` and the target needs to be installed.

---

## 6. Open questions and follow-up milestones

1. **Genuine async concurrency.** Option (C) above — hand-rolled
   `wasi:io/poll` reactor over the raw `wasi::sockets::tcp`
   bindings — is the natural follow-up. It restores multiplexing
   without waiting for WASI 0.3 or upstream tokio changes. Scope:
   its own milestone; needs a design record covering the reactor,
   the waker plumbing, and how it composes with upstream Zenoh's
   session-layer task graph.
2. **Read/write timeouts.** `std::net::TcpStream::set_read_timeout`
   compiles on wasip2 (unverified whether wasmtime honors it) —
   expose it as an accessor on `WasiTcpLink` for callers that need
   a bound. Small follow-up; not blocking.
3. **UDP counterpart.** `wasi:sockets/udp` also exists on Preview 2
   but `is_streamed = false, is_reliable = false` and the trait
   would need a matching `WasiUdpLink`. Multicast is out per
   `docs/wasi-capability-map.md` §7 open question 1 (WASI Preview
   2 UDP multicast join is unverified). Deferred as a separate
   milestone.
4. **Listener close.** No `close()` on `WasiTcpListener` today —
   the socket is released on `Drop`. Upstream's
   `LinkManagerUnicastTrait::del_listener` implies a lookup +
   removal flow; wiring that in belongs to whichever milestone
   introduces our manager trait.
5. **Address parsing.** `WasiTcpLink::connect` accepts a `&str`
   and forwards to `TcpStream::connect(&str)`, which does a full
   `ToSocketAddrs` resolution. For non-numeric addresses this
   invokes `wasi:sockets/ip-name-lookup`, requiring the
   `-S allow-ip-name-lookup` grant. Not exercised by tests today
   (all bind to numeric loopback). Follow-up: document the required
   grant, and add a test with `-S allow-ip-name-lookup` if we care
   about DNS resolution from the guest.
6. **Composition with `zenoh-wasm-link-upstream`.** Milestone 2a
   §4 reserved the name `crates/zenoh-wasm-link-upstream` for the
   native-adapter crate. When that lands, it will provide
   `impl Link for UpstreamLink` on native; on wasip2 our own
   `WasiTcpLink` is the answer. Naming remains
   compatible; both crates can coexist under the trait.
