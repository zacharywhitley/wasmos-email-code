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

## The ABI wall (first serious finding from a real attempt)

The naive "wrap wasip3 calls in `block_on`" approach **doesn't
work**.  We wrote a live `forward_udp_p3` that uses
`wasip3::sockets::types::UdpSocket::{create, bind, connect, send,
receive}` inside a
`wit_bindgen::rt::async_support::block_on`.  It builds cleanly.
Running it under `wasmtime -S p3 -W component-model-async`
traps with:

```
wasm trap: cannot block a synchronous task before returning

0xa7112 - v86!net_bridge::udp_gateway::forward_udp
0xa6012 - v86!net_bridge::respond
0xab131 - v86!ne2k_pci::write8
...
v86!_start
0x100db9 - <unknown>!wasi:cli/run@0.2.6#run
```

### Why

Our component's top-level export is `wasi:cli/run@0.2.6#run`,
which is **lifted synchronously** — rust std's default main is a
sync function, and the component model records the export as
"this task must return without blocking on any async waitable".
The wasip3 socket ops on the other hand are async (`async func`
in the wit, lowered through `subtask` / `async-lower`), and
driving them requires `waitable-set.wait`, which the canonical
ABI explicitly forbids inside a sync task.

`wit_bindgen::rt::async_support::block_on` is exactly the thing
the canonical ABI forbids here — it polls the waitable-set from
inside whatever task it's called from.  So the moment we try to
`.await` an async import, we hit the trap above.

### What the fix actually looks like

To call async wasip3 imports, the whole component task chain from
the top export downward has to be async-lifted.  That means
**not using rust std's default `main` export**.  Concretely we'd
have to:

1. Define a custom wit world that exports `wasi:cli/run@0.3.*`
   (the async version).  rust std currently only exports
   `wasi:cli/run@0.2.6`, the sync version.
2. Use `wit-bindgen` (at the Rust source level, not just as a
   transitive dep) to generate the async export trait for that
   world and implement it from our own code, replacing rust
   std's default main plumbing.
3. Drop `#[no_mangle] fn main()` in favour of an async entry
   point that `.await`s straight off the top of the stack.
4. Re-wire every other export (panic handlers, `_start`,
   wasi-cli stdio) to work with the new async lifting.

That's a meaningful refactor — probably an afternoon of work
just to get `test` mode booting, plus another day of debugging
async/sync interop around the interpreter main_loop (which is
itself a sync `for cycle in 0..N` loop that we'd need to make
`async` so yield points exist).

Until we want to pay that, **wasip3 imports are decorative on
this branch**: they compile, the component links, wasmtime
`-S p3` instantiates it, but we can't actually *call* any async
import from the synchronous interpreter.

### Workaround still shipped on this branch

`forward_udp` now reads `V86_UDP_BACKEND`:

* unset or any value != `p3` → the proven wasip2 implementation
  (still works, validated on this branch).
* `p3` → `udp_gateway_p3::forward_udp`, which builds and
  imports the wasi 0.3 ops correctly but traps at runtime with
  the sync-task-blocking error above.

So the A/B switch is a reproducer for the ABI wall, not a
working alternative.  Keep `V86_UDP_BACKEND` unset for anything
that needs to actually work.

### Open questions for the next session

* **Is there a "task spawn and poll later" pattern** that
  lets a sync task kick off an async import and later check
  whether it's done without blocking?  `wit-bindgen`'s
  `start_task` / `spawn` look like fire-and-forget — they
  don't give us a handle to wait on from sync code.  Worth
  reading the canonical ABI spec more carefully for something
  we missed.

* **Does the wasi 0.3 RC cli world have a synchronous
  equivalent** of `run`?  If not, Rust std's sync main is the
  *only* way to export a wasi:cli component with the current
  toolchain, and we're stuck until std's wasip3 path ships.

* **Does `wasmtime -W component-model-async-stackful`** change
  this?  There's a separate flag for stackful async lifting
  that *might* allow sync-looking code to implicitly yield.
  Haven't tried it.

## Breaking the ABI wall: async-lifted export wraps sync body

(`148d08c`, `3b25e88`)

Exporting `wasi:cli/run@0.3.0-rc-*#run` via
`wasip3::cli::command::export!` gets us an async-lifted top-level
task.  Wasmtime 43 with `-S p3 -W component-model-async`
**prefers** the async-lifted export when both the sync
`wasi:cli/run@0.2.6#run` (from rust std) and the async `@0.3.*`
one are present in the component.  Proven at runtime — under the
async invocation, rust std's sync main never runs.

The **unexpectedly simple** part: the canonical ABI's "cannot
block a synchronous task" rule is per-*task*, not per-*call-
stack*.  A sync helper called from within an async-lifted task
inherits that task's permission to invoke `waitable-set.wait`,
even deep inside a synchronous port-I/O handler with zero
`.await` points.

The minimal migration is therefore:

```rust
impl wasip3::exports::cli::run::Guest for V86AsyncRun {
    async fn run() -> Result<(), ()> {
        run_v86(); // sync body — unchanged from main branch
        Ok(())
    }
}
wasip3::cli::command::export!(V86AsyncRun);
```

and wrapping the `V86AsyncRun` impl behind `#[cfg(target_env =
"p3")]` so the wasip2 binary (same source tree) doesn't pull in
the wasi 0.3 imports.  No interpreter refactor, no task queues,
no yield points.  Eighty-one lines total.

**Validated end-to-end** (`3b25e88`):

```
$ printf 'ifconfig eth0 10.0.0.2 netmask 255.255.255.0\n\
  route add default gw 10.0.0.1\n\
  nslookup example.com 8.8.8.8\nexit\n' \
  | V86_MODE=linux V86_NE2K_BRIDGE=gateway \
    V86_UDP_BACKEND=p3 scripts/run-wasip3.sh

Server:    8.8.8.8:53
Name:      example.com
Address:   104.20.23.154
Name:      example.com
Address:   172.66.147.243
Name:      example.com
Address:   2606:4700:10::6814:179a
Name:      example.com
Address:   2606:4700:10::ac42:93f3
```

Full DNS round-trip through `wasi:sockets/udp@0.3.*` via
`wit_bindgen::rt::async_support::block_on` inside the
synchronous port-I/O handler, while the outer run task is
async-lifted.

## Current state

On this branch:

* **UDP gateway**: two backends, switchable per-run via
  `V86_UDP_BACKEND` (unset / any → wasip2, `p3` → wasip3).
  Both validated live.
* **TCP gateway**: wasip2 backend only.  Still validated to
  work on this branch (running `wget -O - http://example.com/`
  under `scripts/run-wasip3.sh` returns real HTML from
  Cloudflare).
* **Clock**: instruction-counter source from main, unchanged.
  `with_clock_frozen` is kept for parity but is effectively a
  no-op with wasip3 — `block_on` inside the async task freezes
  instruction retirement automatically.

## Why TCP migration is *not* a one-liner like UDP

The wasi 0.3 UDP surface exposes `send(list<u8>, option<addr>)`
and `receive() -> tuple<list<u8>, addr>` — whole-datagram
synchronous-looking signatures.  One datagram ≈ one
`block_on(async { socket.send(bytes).await; socket.receive().await })`.

The wasi 0.3 TCP surface uses **stream-based** data I/O:

```wit
send: func(data: stream<u8>) -> future<result<_, error-code>>;
receive: func() -> tuple<stream<u8>, future<result<_, error-code>>>;
```

To send on a TCP connection you:

1. Create a `wit_stream::new::<u8>() -> (StreamWriter, StreamReader)`
2. Pass the StreamReader to `socket.send(reader)`, which
   returns a `FutureReader<Result>` that only completes when
   the writer side is dropped (= send half-close).
3. Write bytes into the StreamWriter as the guest produces
   them.
4. When the guest closes, drop the writer so the send future
   completes.

The StreamWriter + send-future need to stay alive for the
entire connection lifetime.  You can't `block_on(send(...))`
because send doesn't complete until the stream ends.
Practically the send/receive pair for one connection needs to
be spawned as a separate async task (via
`wit_bindgen::rt::async_support::spawn`) that keeps the
stream plumbing going in the background while the sync
interpreter main loop continues.

## The `spawn` catch

`spawn` has one important constraint: spawned tasks are polled
within the context of the component-model async task that
enclosed the spawn.  They **only make progress when the
enclosing task yields**.  Our outer task is the async
`V86AsyncRun::run()`, which calls sync `run_v86()` — which
never yields for the duration of the interpreter loop.

So for TCP-via-wasip3 to actually stream bytes, the outer task
would need periodic yield points:

```rust
async fn run() -> Result<(), ()> {
    // setup ...
    loop {
        run_v86_batch(1000_cycles);              // sync
        wit_bindgen::rt::async_support::
            yield_async().await;                  // let spawned tasks run
        if reset_requested() { break; }
    }
    Ok(())
}
```

That's no longer a pure "wrap sync in async" — it's an actual
async interpreter outer shell with interleaved yield points.
Moderate refactor, probably half a day, not a full
rewrite.  Deferred to a future session.

## Commit ledger on this branch

1. `2818598` — infrastructure (nightly, build-std, scripts).
2. `a903861` — probe proves wasi 0.2 + 0.3 coexist.
3. `1c533f9` — live `forward_udp_p3` + reproduces ABI wall.
4. `148d08c` — async-lifted `wasi:cli/run@0.3` breaches it.
5. `3b25e88` — async task + sync body = working end-to-end UDP.

## Where this branch leaves the main TODO list

**Ready to merge** if we want wasip3 UDP alongside the proven
wasip2 paths.  The branch doesn't break anything — all existing
modes work on both binaries, all 30 host unit tests pass.  The
only real cost is that the wasip3 binary requires nightly rust
+ `-Z build-std` + a symlinked `wasi-libc`.

**Follow-up sessions**:

1. TCP migration (see "Why TCP is not a one-liner" above) —
   needs async interpreter outer shell and the
   `spawn`-per-connection pattern.
2. Drop smoltcp entirely from the TCP path.  With wasip3 +
   spawned tasks per connection, smoltcp's in-component TCP
   state machine might become redundant for the proxy use
   case.  Worth revisiting.
3. Remove `with_clock_frozen` once wasip3 is the only backend
   — the insn counter clock naturally freezes during async
   waits.

## Epilogue: what actually shipped

Written after several follow-up sessions landed the TCP story.

### TCP did NOT use spawn-plus-yield

The "Why TCP is not a one-liner" section above assumed the path
forward was either (a) async-lift the interpreter main loop so
spawned tasks could be polled between cycles, or (b) live with
the ABI wall.  Neither was right.

What actually works: **a phased state machine that runs the wasi
stream reader/writer across many short `block_on` calls**, each
scoped to one chunk (4-8 KiB) of work.  The wasi 0.3 stream
reader/writer are Rust wrappers around wasi handles with
`'static` vtable references, so a fresh `block_on` on a later
tick can call `.read()` / `.write_all()` on the same handle and
pick up where the previous tick left off — the stream's seek
state lives in the wasi host, not in our Rust wrapper.

Concretely (see `crates/v86-devices/src/net_bridge/tcp_gateway_p3.rs`):

  * `open_streaming(ip, port)` returns a `StreamHandle` holding
    Arc<Mutex<VecDeque<u8>>> send/recv queues and an inner
    state struct with the wasi socket, writer, future, reader.
  * `start_send` does one short `block_on`: create + bind +
    connect the wasi TCP socket, stash the writer/future/reader.
  * `progress_send_chunk` runs once per gateway tick: short
    `block_on` that drains up to SEND_CHUNK_BYTES from the
    gateway's send queue into the stashed writer via
    `writer.write_all(chunk).await`.
  * `progress_recv_chunk` similarly: short `block_on` that
    reads up to RECV_CHUNK_BYTES via `reader.read(buf).await`.
  * `signal_guest_closed` drops the writer + awaits the send
    future when the guest half-closes, giving a clean FIN.

No `spawn`, no `yield_async`, no async-lifted interpreter loop.
The interpreter stays synchronous and each `block_on` freezes
it only for the time one chunk takes to cross the wire.

### smoltcp stayed

The "drop smoltcp" idea was tempting but would have meant
reimplementing the TCP state machine that smoltcp already has:
seq/ack tracking, retransmission, window handling, FIN/RST
state transitions, all the corner cases.  Cheaper to keep
smoltcp as the guest-facing TCP endpoint and just NAT the
byte stream to wasi at the socket level.  The streaming proxy
is a ~600-line layer on top of smoltcp + a wasip3 stream reader,
not a TCP stack.

### `with_clock_frozen` was removed (`88010ff`)

It was already a no-op under the instruction-counter clock —
virtual time doesn't advance when no instructions retire, which
is what the function was trying to simulate.

### Non-obvious bugs found along the way

* **The canonical-ABI "cannot block a sync task" rule is
  per-task, not per-call-stack.**  A sync helper called from
  within an async-lifted task inherits that task's permission
  to invoke `waitable-set.wait`, even deep inside a
  synchronous port-I/O handler with zero `.await` points.
  That's why the phased state machine works: each
  `block_on` happens inside a sync port-I/O handler that's
  transitively inside `V86AsyncRun::run().await`, so the
  canonical ABI permits the wait.

* **`ne2k_pci::push_rx` added a phantom +4 FCS** to every RX
  frame's length field, causing Linux's ne2k-pci driver to
  read 4 bytes of garbage past every frame.  Harmless for
  small ACKs (the garbage was usually zero), silently dropped
  medium PSH+ACK segments.  Burned ~2 sessions tracing
  "why does the guest stop ACKing after a large POST" through
  PIC/DMA/smoltcp before finding the one-line fix in commit
  `b4d5d76`.  Pre-dated the wasip3 work by a long time but
  only surfaced under large TCP responses.

* **`ensure_listener` silently blocked parallel connections
  to the same port** — it skipped creating a new listener if
  *any* slot had `state.port() == Some(port)`, including
  actively-streaming slots on that port.  Fix (`bb47184`):
  only consider `SlotState::Listening(p)` as already-covered.

### Validated

8 concurrent 649 KiB HTTP GETs through the 8-slot pool, all
delivering matching MD5s.  100 KiB POST uploads round-trip with
md5 match.  The phased streaming proxy is the live default
under `V86_TCP_BACKEND=p3`.
