# wasip3 migration plan

Experimental branch exploring a move from WASIp2 sync APIs to WASIp3
async APIs.  The motivation is that our current TCP/UDP gateway code
goes through elaborate sync-poll gymnastics (`poll_wasi_connect`,
`with_clock_frozen`, `subscribe_duration(1ms)`) that a native async
world makes unnecessary.

## What we found

### 1. The Rust target `wasm32-wasip3` exists but isn't what we want

`rustc --print target-list` includes `wasm32-wasip3`.  rustup does
**not** ship a `rust-std-wasm32-wasip3` component, so we need nightly
plus `-Z build-std=std,panic_abort`.  We also need to borrow
wasip2's `wasi-libc` objects:

```
ln -sf ../../wasm32-wasip2/lib/self-contained \
    ~/.rustup/toolchains/nightly-aarch64-apple-darwin/lib/rustlib/\
    wasm32-wasip3/lib/self-contained
```

That all works — `scripts/build-wasip3.sh` successfully produces a
`target/wasm32-wasip3/release/v86.wasm`.

**But** the resulting component still imports `wasi:io/poll@0.2.9`,
`wasi:sockets/tcp@0.2.9`, `wasi:clocks/monotonic-clock@0.2.9`, etc.
Same wasi 0.2 namespace as wasip2.  The target triple is
forward-looking, but today it's basically a re-labeled wasip2 ABI
as far as the Rust standard library is concerned.

So: **renaming the target triple alone buys us nothing**.  For real
async wasi we need to replace our own bindings, not swap the target.

### 2. Real wasi 0.3 bindings live in the `wasip3` crate

```
wasip3 = "0.5.0+wasi-0.3.0-rc-2026-03-15"
```

This crate exposes bindings to the WASIp3 draft (wasi 0.3 RC) and
uses `wit-bindgen` with the `async-spawn` feature to produce async
Rust functions.  It's what we'd import instead of `wasip2` for the
actual protocol calls.

Related adopters: `spin-wasip3-http`, `nats-wasip3`, `wasi-fetch`.

### 3. wasmtime 43 has a wasip3 host flag

```
wasmtime -S p3
```

Enables WASIp3 APIs on the host.  The flag exists and is documented
in `wasmtime -S help`.  Exact feature coverage in wasmtime 43 needs
to be verified against the wasi 0.3 spec.

## What's hard

### The `main_loop` is synchronous

`v86-component/src/main.rs` runs a hand-rolled interpreter
dispatch loop:

```rust
for cycle in 0..max_main_loop_cycles() {
    v86cpu::main_loop();          // executes guest insns
    v86_devices::uart::tick();
    v86_devices::net_bridge::tick();
    poll_stdin();
    // ...
}
```

There's no `.await` point.  Every call into wasi-sockets happens
from this sync context.

For async wasi to actually help, the main_loop has to become
async — at least *compatible* with an async runtime that can drive
background wasi work between cycles.  Three sketches:

**(a) wrap each wasi call in `block_on`**

Same pattern we use today with wstd.  This gives us async-looking
code without restructuring main_loop, but every `.await` is
blocking from the interpreter's point of view — so we still need
the 1-ms-deadline dance to keep the main_loop responsive.  **Not
much better than where we are now.**

**(b) make main_loop itself async**

Convert `fn main() -> ExitCode` to `async fn main()` via
`#[wstd::main]` or similar, and wrap the for-loop body in a future
that yields between cycles.  Background wasi tasks (TCP recv,
UDP recv) progress between yields.  Biggest benefit but biggest
change: every function up the call stack from main_loop becomes
async-aware.

**(c) spawn wasi work on a separate task, communicate via channels**

Only works if the runtime has a task scheduler.  Wasm components
don't have threads; a cooperative scheduler built on futures would
need the interpreter to yield periodically (same problem as (b)).

(b) is the cleanest but costs a big refactor.  (a) is trivial but
defeats the purpose.  The right answer is probably "start with (a)
to get things compiling, then incrementally move toward (b)".

### The interpreter's instruction clock

Our new clock (`crates/v86-devices/src/clock.rs`) advances virtual
time proportional to retired x86 instructions.  That played well
with sync poll — during a wasi block, no instructions ran, no time
passed.

If main_loop becomes async and yields to wait for wasi, the
*instruction* counter still doesn't advance (we're not executing
guest insns), but wall-clock does.  The HALT-fallback arm kicks in.
That's fine for PIT-tick-style wakeups but may need tuning if the
async story changes the shape of idle time.

## First live experiment: the probe

`crates/v86-devices/src/net_bridge/udp_gateway_p3.rs` calls
`wasip3::sockets::types::UdpSocket::create(Ipv4)` and `bind(any)`,
then drops the socket.  It's unconditionally gated behind the
`V86_WASIP3_PROBE=1` environment variable so normal runs don't
touch the codepath.

### Confirmed working

```
$ scripts/build-wasip3.sh
$ V86_WASIP3_PROBE=1 wasmtime run -S p3 -S inherit-network \
    -S http --dir=.::/ \
    target/wasm32-wasip3/release/v86.wasm
udp-gw-p3: socket bound and dropped (probe)
v86 wasip2: V86_MODE=test
...
v86 wasip2: run completed without panic
```

### Key observations from the component's imports

`wasm-tools print --skeleton target/wasm32-wasip3/release/v86.wasm`
shows the resulting component imports **both** versions of
`wasi:sockets` side-by-side:

```
(import "wasi:sockets/udp@0.2.9"        ...)   # wasip2 gateway
(import "wasi:sockets/tcp@0.2.9"        ...)   # wasip2 gateway
(import "wasi:sockets/types@0.3.0-rc-*" ...)   # wasip3 probe
```

The wasi 0.2 / 0.3 namespaces don't collide because they're
different IDL packages (not different versions of the same
package).  This means the migration can proceed **per-gateway**
instead of as a big bang — each gateway can flip from wasip2 to
wasip3 independently, and the old and new gateways coexist at
runtime.

### wasmtime -S p3 is the runtime knob

`wasmtime 43.0.0` ships `-S p3` and the knob is doing real work:
the wasip3 `UdpSocket::create` and `bind` both return `Ok(())`
from inside the guest and the component drops cleanly.  No host
setup beyond the flag is needed.

## What's next

### The actual `forward_udp` migration

Write a real wasip3-based `forward_udp_p3` that sends a datagram
and receives a reply.  Shape of the work:

* wasip3's `UdpSocket::send(stream: StreamReader<u8>)` expects a
  `wit-bindgen` StreamReader, not `&[u8]`.  We'd create a stream
  via `wasip3::wit_stream::new::<u8>()`, write the payload to the
  writer, drop the writer to close the stream, and pass the
  reader to `send(...)`.  The returned `FutureReader<Result<>>`
  is `.await`-ed inside a `wit_bindgen::rt::async_support::
  block_on` call to get the result back into sync code.
* Receive returns `(StreamReader<u8>, FutureReader<Result<>>)`.
  Read the stream with a `.read(...)` loop, bounded by a timer
  pollable, until the future resolves.
* Replace the existing `udp_gateway::forward_udp` call in
  `respond_ipv4` (gateway mode) with the new variant behind a
  cargo feature flag or env var so we can A/B them.

### Assumptions to revisit after the migration

1. **Does the instruction-counter clock still suffice?** With
   wasip3's `block_on` the main_loop is still sync from the
   interpreter's point of view — during an outbound call no
   instructions retire, so the insn clock stands still.  The
   HALT fallback wall-clock arm might behave differently
   because the wall-clock time spent in `block_on` can be
   noticeably longer than in the wasip2 polling loop.
2. **Can we drop `with_clock_frozen` entirely?**  It was there
   to paper over wall-clock leakage from the old
   `TIME_SCALE = 10_000` clock.  The insn-counter clock makes
   it close to a no-op; wasip3 makes it redundant.  Probably
   keep as intent-documentation then remove in a later pass.
3. **Does the TCP gateway migration want smoltcp at all?**  If
   wasip3's `TcpSocket::{listen, send, receive}` expose
   connection acceptance as an async stream, we could drop
   smoltcp entirely and let wasmtime do the TCP state machine.
   Would roughly halve the LOC in `tcp_gateway.rs`.  But the
   wasip3 `listen()` API returns a `StreamReader<TcpSocket>`
   of new connections — it's meant for server-side accept, not
   NAT-style hijacking, and doesn't obviously compose with the
   "rewrite the original-dst IP into the src field" trick we
   use today.  Needs an experiment.
