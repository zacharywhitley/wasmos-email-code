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
