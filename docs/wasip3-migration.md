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

## Still-useful parts of the branch

Even without the forward_udp migration, the branch already gives
us:

* A working `scripts/build-wasip3.sh` and `scripts/run-wasip3.sh`
  pipeline, including the nightly-toolchain / `-Z build-std` /
  borrowed-libc setup.
* Proof that `wasi:sockets/types@0.3.0-rc-*` imports coexist
  with `wasi:sockets/udp@0.2.9` in a single component.
* A well-placed `cfg`'d module `udp_gateway_p3` that's ready to
  become a real implementation once the sync-task-blocking
  issue is resolved.
* A documented trap reproduction that will save the next round
  of experimentation a few hours of "huh, why doesn't this
  work".
