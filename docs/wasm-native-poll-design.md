# Wasm-native poll surface for sockets (design sketch)

*Status: design sketch.  Ships once the wasip3 async runtime path
proves out on a real host.*

## Problem

`wasi-p3-sockets-cm`'s async surfaces (tcp.connect, tcp.send stream
drainer, tcp.receive stream producer, tcp.listen accept-stream,
udp.send/receive) all currently spin on the same shape:

```rust
loop {
    match host::net_tcp_recv(fd, CHUNK) {
        Ok(bytes) => { … }
        Err(e) if is_would_block(&e) => yield_for_poll().await,
        Err(e) => return Err(map_host_err(e)),
    }
}
```

Where `yield_for_poll` sleeps for `POLL_INTERVAL_NS = 100µs` via
`wasmos:runtime/timers.wait-for-nanos`.  Under any real socket
workload this is:

* **Latency-bad** — a datagram / accept event that arrives 10µs
  after a would-block gets a ~90µs response instead of ~10µs.
* **CPU-wasteful** — a socket with no activity still wakes the guest
  10,000×/sec across every idle handle.
* **Priority-blind** — the executor can't distinguish "socket A
  wants writable" from "socket B wants readable" and can't tell
  the host to wake it when any of a set fires.

The `net-poll` primitive that already exists (`func(sock: u32) ->
result<u32, host-error>`) is a per-socket bitmask snapshot.  It is
useful for the "did anything happen since last time?" question but
does not give us "wake me when something happens on any of these."

## Design axes

The real poll surface has three questions to answer:

1. **Registration** — how does the guest tell the host "wake me on
   events X on socket S"?
2. **Wake** — how does the host resume the specific guest task that
   registered the interest?
3. **Lifetime** — how are registrations torn down when the guest task
   drops mid-wait, when the socket closes, or when the guest itself
   panics?

These map cleanly onto the standard epoll / kqueue / IOCP surface,
with one wrinkle: the wasm-async runtime already owns the
"resume a task" primitive via `future<...>` — the WIT return type.
That gives us a natural way to unify (1) and (2): a `net-wait`
primitive returns a `future<readiness>` that resolves when the
interest fires.

## Proposed primitive

New shape at the wasip2:host/primitives layer:

```wit
/// Register interest in the given readiness events for `sock` and
/// resolve when at least one of them is observed.  Bitmask is the
/// same as `net-poll` returns:
///   bit 0 readable
///   bit 1 writable
///   bit 2 error / hup
///
/// The future is resolved with the actual bitmask (which may be a
/// superset of the requested set — kernels don't always report the
/// exact bit asked for).  Dropping the future without resolving it
/// cancels the registration on the host side.
///
/// Multiple concurrent waits on the same socket are allowed; each
/// gets its own registration.  Dropping any one of them only cancels
/// that registration.
net-wait: func(sock: u32, interest: u32) -> future<result<u32, host-error>>;
```

Semantics-wise this is equivalent to `epoll_wait` with `EPOLLONESHOT`
per registration.  Two design notes:

* **Bitmask, not enum.**  Guests routinely wait for "readable OR
  writable" (an in-flight non-blocking connect that also has queued
  data to send).  A bitmask avoids two waits + a `select!`-shape.
* **Result, not option.**  A returned bitmask of 0 has no meaning;
  the future resolves iff there is something to report OR the
  request fails.  Errors from the underlying epoll/kqueue/IOCP
  channel bubble as host-error.

## Guest usage pattern

The `net_tcp_recv` loop above becomes:

```rust
loop {
    match host::net_tcp_recv(fd, CHUNK) {
        Ok(bytes) if bytes.is_empty() => break, // EOF
        Ok(bytes) => { … }
        Err(e) if is_would_block(&e) => {
            // interest = 1 (readable) | 4 (error)
            let _ready = host::net_wait(fd, 1 | 4).await
                .map_err(map_host_err)?;
        }
        Err(e) => return Err(map_host_err(e)),
    }
}
```

Same shape as today, but the "yield" is now the actual "wake on
socket activity" primitive instead of a timer.  Fully backward-
compatible with existing WIT declarations — `net-wait` is purely
additive.

## Host-side implementation sketches

### Endive (JVM)

Endive already has a shared `java.nio.channels.Selector` for `net-poll`.
Extend it:

* Track pending `net-wait` registrations as `(fd, interest,
  future_ref)` tuples on `JvmHostPrimitives`.
* On each guest task yield, run `selector.select(0)` — same as today,
  but instead of returning a snapshot bitmask, iterate the ready
  set, look up matching registrations, and resolve their futures
  with the observed ready ops.
* Cancelling a future cancels the registration.

Cost: modest — a `Map<Integer, List<PendingWait>>` on top of the
existing selector.

### wasmtime (native)

wasmtime's async surface builds on tokio.  Bind each socket fd to a
`tokio::io::unix::AsyncFd` (or the mio-equivalent) and drive
readiness registrations through `AsyncFd::readable` /
`AsyncFd::writable`.

The `future<result<u32, host-error>>` return maps directly to
tokio's `poll` — wit-bindgen's wasmtime host emits the future as a
handle that resolves when the host-side future does.

Cost: one AsyncFd per open socket handle; tokio handles the wake
integration.

### WAMR / browser

WAMR bare doesn't have a native async runtime; the current
`yield-via-timer` shape stays valid as a fallback, so `net-wait`
lowers to today's poll-loop when the backend doesn't opt in.
Browser hosts route through WHATWG streams / fetch, which have
their own back-pressure primitives; a WHATWG-shaped `net-wait`
lowers to a Promise that resolves on readystate change.

## Rollout

1. **Land the WIT + codegen extension.**  `future<result<u32,
   host-error>>` is a new codegen shape — it splits into
   `_start(sock, interest) -> i32 handle` + `_poll(handle) ->
   i64 encoded_result` on the scalar-only wire, similar to how
   `option<u32>` was handled.  wit-bindgen's canonical ABI already
   supports future returns.
2. **Wire host adapters.**  Endive gets the selector-registrations
   patch; wasmtime host binding adds the tokio AsyncFd wire.
3. **Switch wasi-p3-sockets-cm.**  Replace `yield_for_poll()` calls
   with `net_wait(fd, interest).await`.  Drop the timers dep from
   world.wit.
4. **Deprecate the timer-yield fallback path** once every backend
   ships `net-wait`.

## Non-goals

* **A general `wasi:io/poll`-style pollable resource.** That's the
  wasi-p3 spec's own abstraction; a wasip2:host/primitives poll
  surface stays scoped to sockets.  Filesystem, timers, and streams
  have their own natural async paths that don't need to bounce
  through `net-wait`.
* **Prioritization / fairness knobs.**  Kernels do their own
  fairness; adding wasm-side knobs would just diverge behavior
  across backends.
* **Non-fd resources** (queues, pipes, timers-as-fd).  Those get
  distinct primitives when they arrive; overloading `net-wait` for
  everything ends up looking like GDB's every-event-as-a-signal
  mess.

## Effort estimate

Rough (single engineer):

* Codegen `future<result<u32, host-error>>` shape: **1 day**
* WIT + extern-C wire: **half a day**
* Endive selector-registration wire: **1 day**
* wasmtime host tokio-AsyncFd wire: **2 days**
* Switch `wasi-p3-sockets-cm` + regression tests: **half a day**
* End-to-end soak on real workload: **1 day**

Total: ~1 week of focused work.  Blocking factor: wit-bindgen's
`future<T>` return shape must be usable on the wasm32-unknown-unknown
target with the `wit_bindgen::rt::async_support` runtime as it
stands in 0.60.  If not, either wait for a wit-bindgen release or
add the split-fn shape to the codegen tool first (adds ~1 day).

---

## Update — landed context (2026-07-30)

Between the initial sketch and now, the wasmos side of this arc
grew a full native impl of `wasip2:host/primitives` (see
`wasmos/src/wasip2_host.rs`). That changes the concrete migration
path enough to be worth noting here.

### What's already landed

- Every non-`net-wait` net-* primitive is real on wasmtime via
  `socket2::Socket` configured non-blocking. TCP + UDP.
- `net-poll` is a real single-fd readiness snapshot via
  `libc::poll` on Unix (`timeout=0`, `POLLIN → bit 0`, `POLLOUT →
  bit 1`, `POLLERR|POLLHUP → bit 2`). Non-Unix falls back to the
  naive constant.
- `wasi-p3-sockets-cm` continues to yield via
  `wasmos:runtime/timers.wait-for-nanos(100µs)` between poll
  checks. The busy-loop cost is now down to timer granularity
  rather than "every syscall retry", so the primary motivation for
  `net-wait` is no longer CPU-in-tight-loop — it's:

  1. **Latency**: 100µs wake vs sub-µs wake for the actual event.
  2. **Priority-blind**: the guest can't tell the host to wake it
     when any of N sockets fires. Every socket needs its own poll
     call in the loop.
  3. **Fairness across concurrent socket tasks**: the timer-yield
     ties the executor to a global heartbeat rather than
     per-socket event fairness.

The correctness argument for shipping `net-wait` has weakened; the
performance / architectural argument stayed intact.

### Wasmos-side concrete plumbing

When `net-wait` lands, the host adapter code becomes:

- **wasmtime host** (`wasmos/src/wasip2_host.rs`):
  - Add a `net_wait_registrations: SlotMap<WaitId, PendingWait>` to
    `Wasip2FsCtx` (or a sibling ctx). `PendingWait` carries the raw
    fd, the requested `interest: u32`, and a `Waker` for the
    associated future.
  - `net-wait(sock, interest)` allocates a `WaitId`, registers the
    fd with a shared `tokio::io::unix::AsyncFd` (or equivalent) at
    the requested interest, and returns a `future<result<u32,
    host-error>>` that polls the AsyncFd's readiness on each poll
    of the future.
  - Cancellation is the future being dropped — its `Drop` unregisters
    the WaitId.
  - The existing `net-poll` stays as-is; `net-wait` complements it
    (poll = snapshot, wait = subscribe).

- **wit-bindgen host generation**: needs the async import shape
  wired the same way `wasmos:runtime/timers.wait-for-nanos` is —
  via the `imports: { "wasip2:host/primitives@0.1.0": async }`
  bindgen attribute in the world (currently sync).

### Wasi-p3-sockets-cm-side migration

Concrete call sites to switch (all in `crates/wasi-p3-sockets-cm/
src/lib.rs`):

- `yield_for_poll().await` — this is the wrapper that today calls
  `wasmos:runtime/timers.wait-for-nanos(100_000)`. Replace with
  `host::net_wait(fd, interest).await?` inside each retry loop,
  passing the specific `interest` bits the loop cares about:

  - `tcp_connect` connect-finish loop: `interest = 0b010`
    (writable — connect completes when writable).
  - `tcp_recv` producer loop: `interest = 0b001` (readable).
  - `tcp_send` drainer loop: `interest = 0b010` (writable).
  - `tcp_accept` listen-stream: `interest = 0b001` (readable —
    listener flips readable when a connect is pending).
  - `udp_send*`: `interest = 0b010`.
  - `udp_recv*`: `interest = 0b001`.

The pattern change per loop is small:

```rust
// Before:
loop {
    match host::net_tcp_recv(fd, CHUNK) {
        Ok(bytes) => { … }
        Err(e) if is_would_block(&e) => yield_for_poll().await,
        Err(e) => return Err(map_host_err(e)),
    }
}

// After:
loop {
    match host::net_tcp_recv(fd, CHUNK) {
        Ok(bytes) => { … }
        Err(e) if is_would_block(&e) => {
            host::net_wait(fd, 0b001 | 0b100).await
                .map_err(map_host_err)?;
        }
        Err(e) => return Err(map_host_err(e)),
    }
}
```

The `net-poll` primitive stays in the WIT as a snapshot API — it
gains value as a "did I miss anything since the last wait?" check
in edge cases and for backends that don't opt into `net-wait`.

### Backwards compatibility

`net-wait` is purely additive. Backends that don't ship a
non-fallback impl surface `HostError::Internal` (or similar) and
the guest's would-block-then-timer-yield loop stays available as
a compile-time fallback path. Concretely: keep a
`cfg_if!`-style branch in `wasi-p3-sockets-cm` that picks
`net-wait` when the import is present and `yield_for_poll`
otherwise — same shape the `wasi:http/handler` async fallback uses.

### Rollout order (updated)

1. Grow wit-bindgen the `future<result<T, E>>` import shape (or
   confirm 0.60 already handles it — worth a small probe crate
   before scoping the rest).
2. Wire `net-wait` in `wasmos/src/wasip2_host.rs` using
   `tokio::io::unix::AsyncFd`. Add a direct-Host-trait test that
   proves interest bits actually gate the wake.
3. Switch `wasi-p3-sockets-cm`'s six yield sites (see above list)
   behind a compile-time feature flag so the fallback path stays
   available for backends without `net-wait`.
4. Regression: the existing 12 `wasip2_host_net.rs` tests plus a
   new perf-comparison test measuring wake latency
   (`net-wait`-driven vs timer-driven) to establish the SLO
   improvement is real.
5. Endive follow-on: mirror the tokio AsyncFd wire with the
   Java `Selector` registration model already sketched in the
   original design.

Total unchanged: ~1 week of focused work, but now with all six
call sites and their interest bitmasks pre-cataloged.
