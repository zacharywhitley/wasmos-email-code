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

## What's next

**No code changes yet** — this branch is infrastructure-only:

- `rust-toolchain.toml` pinned to nightly
- `.cargo/config.toml` documents the wasip3 build workflow
- `scripts/build-wasip3.sh` invokes cargo with `-Z build-std`
- `docs/wasip3-migration.md` (this file) captures findings

**Next experiments** (in suggested order):

1. **Swap `wasip2` → `wasip3` crate in one gateway path** (e.g.
   `udp_gateway::forward_udp`) to see what the API shape looks
   like and whether our sync call site can use it via block_on.
2. **Measure whether `wasmtime -S p3` changes the shipped wasi
   versions** — maybe it enables `wasi:sockets@0.3` host-side.
3. **Prototype (a)**: wrap `tcp_gateway::post_poll` in
   `wstd::runtime::block_on` or similar and see if the async API
   feels cleaner at all.
4. **Decide whether (b) is worth the refactor**: compute rough
   LOC for an async main_loop migration, weigh against what (a)
   actually delivers.

Until we get past step 2 we don't really know whether wasip3
changes the runtime story enough to justify the work.  The
current TCP gateway on `main` works — this branch is a
"better future" experiment, not a bug fix.
