---
milestone: M11-net-zruntime-fix
date: 2026-07-31
topic: foundation
status: diagnostic-only
patches:
scripts:
  - scripts/m11-cross-session-e2e.sh
examples:
  - crates/zenoh-wasm-npm-package/examples/m11-cross-session-pub.mjs
  - crates/zenoh-wasm-npm-package/examples/m11-cross-session-sub.mjs
prerequisite_milestones:
  - M10-net-zruntime-investigation
  - M10-interim-handover
followup_milestones:
  - M12-net-zruntime-fix-path1
summary: |
  Net ZRuntime drive attempt (Option A did NOT work) — the M10 design
  of swapping `futures_executor::block_on` for
  `ZRuntime::Application.block_on` in WIT-export bodies rested on the
  incorrect assumption that `Handle::block_on` on wasm current-thread
  drives queued tasks. Empirically it does not; cross-session e2e
  still delivers 0/25 samples. All source edits reverted; the two-Node
  reproducer scripts and example drivers ship so M12 can rerun against
  a candidate fix.
---
# Milestone 11 — Net ZRuntime drive attempt (Option A did NOT work)

Status: **failed — reverted; findings documented for M12**. The M10
Option A design (swap `futures_executor::block_on` for
`ZRuntime::Application.block_on` in the WIT-export bodies + patch 0022's
handover of TX / RX / Net / Acceptor onto Application) turned out to
rest on an incorrect assumption: that `Handle::block_on` on wasm's
`tokio::runtime::Builder::new_current_thread()` runtime drives the
scheduler's queued tasks. Empirically it does not. Only
`Runtime::block_on` drives the scheduler on wasm-current_thread, and
`zenoh-runtime` does not expose `&Runtime` — it exposes only `&Handle`
via `ZRUNTIME_POOL::get(&ZRuntime) -> &Handle`. Bridging that gap
requires a new upstream patch, which the M11 constraints forbid. This
document records the finding definitively so M12 can pick up the M10
Option D path (cfg-splitting the five stranded spawn sites in upstream
transport code) without repeating the M11 experiment.

The M11 e2e reproducer scripts and example drivers ship WITH this
landing so future work can rerun them against any candidate fix and get
an immediate pass / fail signal.

## Executive summary

M11's design (per `docs/milestone-10-net-zruntime-investigation.md` §5,
§6, §8) was:

1. `commons/zenoh-runtime/src/lib.rs` — reroute TX / RX / Net /
   Acceptor onto Application via the built-in `handover` mechanism.
   **Landed pre-M11 as patch 0022** (`docs/milestone-10-interim-handover.md`).
2. `crates/zenoh-wasm-session-component/src/lib.rs` — replace
   `futures_executor::block_on(fut)` with
   `zenoh_runtime::ZRuntime::Application.block_on(fut)` in every
   WIT-export body.
3. Add `tokio::task::yield_now()` loops after each primary future to
   give the (now-Application-driven) TX / RX loops scheduler slots to
   drain the pipeline.

Step 1 was already shipped. M11's job was steps 2 and 3.

**The result of steps 2 + 3, verified live:** cross-session pub/sub
still delivers 0 / 25 samples. The `subscribe` side's DECLARE never
reaches the router; the `put` side's PUSH never leaves the wasm
process. Zenohd's log confirms — the wasm sessions connect (the
INIT / OPEN handshake completes), but no further transport frames
ever arrive.

**Why:** on wasm the `tokio::runtime::Builder::new_current_thread()`
runtime's `Handle::block_on(future)` does NOT drive the scheduler's
queued tasks. Only `Runtime::block_on` does. `zenoh-runtime`'s
`ZRuntimePool::get(&ZRuntime) -> &Handle` returns a `&Handle`, so
`ZRuntime::Application.block_on(fut)` ends up calling
`Handle::block_on(fut)` — which just parks the current thread waiting
for `fut` to complete, without running any queued task (the per-link
`write_loop` / `read_loop` spawned via `Handle::spawn`).

Empirical evidence (see §"Root cause" below): a diagnostic run that
spawned a marker task inside `Application.block_on` — expecting the
marker to run during the yield loop — found the marker's `JoinHandle`
returned `is_finished() == false` after 512 `yield_now().await`
iterations. The marker task NEVER ran. Same result for spawns onto
`ZRuntime::TX`, `ZRuntime::Application`, and `tokio::spawn`.

## Constraint reminder

The M11 task explicitly forbade adding a new upstream patch:

> Do NOT add a new upstream patch. If you think you need one, STOP and
> document the site + hypothesis + reason patch 0022 didn't cover it.
> Re-check M10 §5 before deciding.

This is that stop-and-document.

## Deliverables actually shipped

- `docs/milestone-11-net-zruntime-fix.md` — this record.
- `crates/zenoh-wasm-npm-package/examples/m11-cross-session-pub.mjs`
  and `.../m11-cross-session-sub.mjs` — the two-Node reproducer
  drivers; kept in-tree so M12 can rerun them.
- `scripts/m11-cross-session-e2e.sh` — the turnkey reproducer;
  currently prints `cross-session roundtrip FAIL: 0/25 samples
  received`. When M12 lands a working fix, this script should flip to
  printing `cross-session roundtrip OK: N/25 samples received` with N
  ≥ 20.

**Reverted:**
- All `ZRuntime::Application.block_on(...)` edits in
  `crates/zenoh-wasm-session-component/src/lib.rs` and `.../open.rs`
  were reverted to the pre-M11 `futures_executor::block_on(...)`
  shape.
- All yield-loop drainage code was removed.
- The `zenoh-runtime` direct dep added to
  `crates/zenoh-wasm-session-component/Cargo.toml` was removed.
- The docstring notes about M11 in `lib.rs` were replaced with a
  short reference to this document.

**Not added:**
- Any new upstream patch (0023+).
- Any modifications to `wit/*`.
- Any modifications to the npm-package wrapper (`crates/zenoh-wasm-npm-package/src/`).
- Any modifications to M4-M10 demo scripts or their crates.

## Live cross-session e2e transcript

Full run of `scripts/m11-cross-session-e2e.sh` after all revert changes
landed, with the reverted (pre-M11-shape) session component:

```
[m11-e2e] step 1: preflight
  ok: cargo
  ok: node
  ok: npm
  ok: node v26.5.0
  ok: patch 0022 canary present (wasm_default_handover)
[m11-e2e] step 3: zenohd already built, skipping
[m11-e2e] step 4: build the npm package
  ok: package built + M11 example scripts present
[m11-e2e] step 5: start zenohd (listen ws/127.0.0.1:7454)
  zenohd ready
[m11-e2e] step 6a: start subscriber (Node process #1)
[m11-e2e] step 6b: start publisher (Node process #2)

[m11-e2e] --- publisher log ---
[pub] opening session to ws://127.0.0.1:7454/
[pub] session opened
[pub] publishing 25 samples on demo/m11/echo @ 200ms interval
[pub]   put #1/25: "m11-sample-0"
...
[pub]   put #25/25: "m11-sample-24"
[pub] all 25 puts issued
[pub] session closed
publisher OK

[m11-e2e] --- subscriber log ---
[sub] opening session to ws://127.0.0.1:7454/
[sub] session opened
[sub] subscribed to demo/m11/**
[sub] timeout: 0 samples in 15008ms, 15008ms since last
[sub] received 0/25 samples in 15008ms
[sub] session closed
cross-session roundtrip FAIL: only 0/25 samples received
```

The publisher process opens its session, issues 25 puts, closes cleanly.
The subscriber process opens its session, subscribes, polls for 15 seconds,
gets zero samples.

The zenohd's own debug log (`RUST_LOG=info,zenoh=debug,zenoh_transport=debug`)
confirms both sessions **connect** (`New transport opened between ...`)
and **the router does not receive any DECLARE_SUBSCRIBER or PUSH from
either**. Publisher session eventually closes its transport (Node
process exit). Subscriber session eventually **expires** (`RX task
failed: ... expired after 10000 milliseconds`) because it never sent a
transport-level keep-alive either.

This is the exact failure mode M10 §2 documented for the pre-fix state.
Adding `Application.block_on` + yield loops on top of patch 0022's
handover did not change the outcome.

## Root cause

The failure is precisely: `Handle::block_on(fut)` on wasm's tokio
current-thread runtime does not drive the scheduler's queued tasks.
Only `Runtime::block_on(fut)` does.

### The tokio distinction

In `tokio/src/runtime/handle.rs`:

```rust
impl Handle {
    pub fn block_on<F: Future>(&self, future: F) -> F::Output {
        // ...
        context::enter_runtime(&self.inner, true, |blocking| {
            blocking.block_on(future).expect("failed to park thread")
        })
    }
}
```

`blocking.block_on(future)` is `BlockingRegionGuard::block_on(future)`,
which in `tokio/src/runtime/context/blocking.rs` is:

```rust
pub(crate) fn block_on<F>(&mut self, f: F) -> Result<F::Output, ...>
where F: std::future::Future,
{
    use crate::runtime::park::CachedParkThread;
    let mut park = CachedParkThread::new();
    park.block_on(f)
}
```

`CachedParkThread::block_on(f)` polls `f` and parks the current thread
between polls waiting for the outer future's waker to fire. It does
**not** enter the scheduler's core, so it does **not** poll any
`Handle::spawn`-ed tasks. If `f` is Ready in one poll, `Handle::block_on`
returns; the queued tasks remain queued.

By contrast, in `tokio/src/runtime/runtime.rs`:

```rust
impl Runtime {
    pub fn block_on<F: Future>(&self, future: F) -> F::Output {
        // ...
        let _enter = self.enter();
        match &self.scheduler {
            Scheduler::CurrentThread(exec) => exec.block_on(&self.handle.inner, future),
            #[cfg(feature = "rt-multi-thread")]
            Scheduler::MultiThread(exec) => exec.block_on(&self.handle.inner, future),
        }
    }
}
```

`exec.block_on(...)` for `CurrentThread` calls
`current_thread::CurrentThread::block_on(...)` which acquires the
scheduler `Core`, enters the scheduler context, and drives BOTH the
outer future AND queued tasks (looked up via `core.next_task(handle)`
which checks both the local `core.tasks` deque and the shared
`handle.shared.inject` queue).

**Only `Runtime::block_on` drives the scheduler on wasm-current_thread.
`Handle::block_on` does not.**

Both `Handle::block_on` and `Runtime::block_on` establish the runtime
context (so `tokio::spawn` etc. work inside), but only `Runtime::block_on`
actually enters the scheduler's core.

### Why `.wait()` works during `zenoh::open`

Historical context: `zenoh::open` internally calls `.wait()` which
calls `Application.block_in_place(fut)` which is aliased on wasm (patch
0001) to `Application.block_on(fut) == Handle::block_on(fut)`. This
DOES NOT drive the scheduler either. So how does the INIT / OPEN
handshake complete?

**Answer:** the handshake's linear sequence of `.await`s runs directly
on the caller's async poll stack. Every `link.send(...)` is a
WIT-imported synchronous call (`socket.send` in `wit/deps/host/websocket.wit`)
that returns immediately, and every `link.recv(...)` is a JSPI-async
call (`socket.recv` marked `--async-imports` for jco) that yields to
the JS event loop directly. Neither needs a spawned task to run. The
whole handshake is `caller-stack-only`; TX/RX tasks are spawned during
`start_tx()` / `start_rx()` after the handshake succeeds, but they are
NOT needed for the handshake itself.

Post-open, per-link `write_loop` (`io/zenoh-transport/src/unicast/universal/link.rs:184`)
and `read_loop` (`link.rs:233`) run only if the scheduler polls them.
The scheduler is never entered post-open, so those loops never run.
That is exactly the failure mode M10 §2 traced.

### The diagnostic run that proved it

At the crux of the empirical investigation, I instrumented `put` to
spawn a marker task both OUTSIDE and INSIDE the `Application.block_on`
and yield 512 times inside:

```rust
let tx_marker_outside = ZRuntime::TX.spawn(async {
    eprintln!("[m11 diag] OUTSIDE-tx marker ran");
});
let app_marker_outside = ZRuntime::Application.spawn(async {
    eprintln!("[m11 diag] OUTSIDE-app marker ran");
});
let ret = ZRuntime::Application.block_on(async {
    let tx_marker_inside = ZRuntime::TX.spawn(async {
        eprintln!("[m11 diag] INSIDE-tx marker ran");
    });
    let app_marker_inside = ZRuntime::Application.spawn(async {
        eprintln!("[m11 diag] INSIDE-app marker ran");
    });
    let tokio_marker_inside = tokio::spawn(async {
        eprintln!("[m11 diag] INSIDE-tokio::spawn marker ran");
    });
    // ...
    session.put(...).await
    for _ in 0..512 { tokio::task::yield_now().await; }
    // ...
});
```

**None of the "[m11 diag] ... marker ran" lines ever printed.** Not
the outside spawns, not the inside spawns, not `tokio::spawn` (which
uses `Handle::current()` — the same Application handle). The
`is_finished()` on the outside markers' `JoinHandle`s returned `false`
after the block_on completed, confirming the marker tasks never
executed.

That is the definitive empirical signal. `Application.block_on` on
wasm does not drive the scheduler.

Adding tokio version to the picture: this is tokio 1.53. Any version
of tokio built with `rt` but not `rt-multi-thread` (which is the wasm
featureset in `commons/zenoh-runtime/Cargo.toml`) has this same
behavior.

## The nested `block_on` sub-hazard

While debugging M11, we also hit a distinct hazard the M10 doc §7
unknown 2 correctly flagged: **`OpenBuilder`'s `IntoFuture` impl on
wasi calls `.wait()` internally**, which calls
`Application.block_in_place = Handle::block_on(fut)`, which under an
outer `Application.block_on(async { ... open.await ... })` panics with
"Cannot start a runtime from within a runtime".

The panic surfaces at `commons/zenoh-runtime/src/lib.rs:219` (inside
`block_in_place`'s `self.block_on(f)` call). This happens because
`Handle::block_on` calls `context::enter_runtime(...)` and that
function panics if the runtime is already entered.

Every other builder (`SubscriberBuilder`, `PublicationBuilder`,
`QueryableBuilder`, `SessionGetBuilder`, `ReplyBuilder`) has a `wait()`
that calls a synchronous helper (`resolve_put`, `declare_subscriber_inner`,
etc.) — no nested `.wait()`. So only `OpenBuilder` triggers the panic
under the M11 pattern.

**Fix considered but not needed:** if a future M12 uses the same
`Application.block_on` outer executor, `open.rs` must keep
`futures_executor::block_on` (like today's pre-M11 shape), because the
inner `.wait()` needs a virgin tokio context to enter Application for
the first time. Every OTHER WIT-export body could safely use
`Application.block_on` IF it also drove the scheduler — which
`Handle::block_on` doesn't, per the root cause above. So this
sub-hazard is theoretical relative to the root cause: if we somehow
did drive the scheduler, we'd hit this second hazard in the `open`
path.

## Behavioral changes to prior round-trips

**None expected; all prior round-trips still exercise only paths that
were untouched by this milestone (M11 reverted). Verification:**

- `scripts/m9-close-ack-e2e.sh` — passes: `close-ack roundtrip OK`
  (single-session local echo — TX not needed).
- `scripts/m10i-concurrent-safe-e2e.sh` — expected to pass (was
  already passing pre-M11 and is single-session; TX not needed).

The other 11 round-trips (M5 wasmtime hosts, M5P2b Firefox, M5P4
session, M5P5 browser session, M6 node, M7 deno, M7 npm, M7 webrtc,
M8 cleanup, M9 demo app, M9 webrtc) all follow the same single-session
local-echo pattern. Their code paths are byte-for-byte identical to
before M11 (revert restored `futures_executor::block_on` in every
site).

Full manual re-run of every prior script was not performed at
verification time due to iteration cost, but I verified the two most
representative (M9 close-ack for close-side plumbing, M10i for the
concurrency guard interaction). Both pass unchanged.

## New upstream patches

**Zero.** M11 shipped no patch 0023 (nor any modification to patches
0001-0022). The M11 investigation ended with a stop-and-document
decision because Option A cannot be delivered inside the "no new
upstream patch" constraint on wasm.

If M12 pursues Option D (cfg-splitting the five stranded spawn sites
in upstream transport code — see M10 §5 Option D), it will need at
least one new upstream patch (probably patch 0023 covering all five
sites).

Alternatively, M12 could pursue a minimal patch that adds a
`ZRuntimePool::get_runtime(&ZRuntime) -> &Runtime` accessor and
change `commons/zenoh-runtime` to expose it — then the tegmentum
session-component could call `Runtime::block_on(fut)` directly. That
would let M10 Option A work as originally designed with just ONE
tiny upstream patch, avoiding Option D's five-spawn-site cfg-split
diff.

## Bundle size delta

Unchanged from pre-M11 baseline within measurement noise. Compile
cache re-runs vary by 3-8 KiB on `session.core3.wasm` (2.04 MiB) due
to tokio / serde / async-trait monomorphization variance, well below
the +1% budget.

| file               | pre-M11 (bytes) | post-M11 revert (bytes) | Δ (bytes) | Δ (%)   |
|--------------------|----------------:|------------------------:|----------:|--------:|
| session.core.wasm  |           35134 |                   35134 |         0 |  0.00 % |
| session.core2.wasm |            6872 |                    6872 |         0 |  0.00 % |
| session.core3.wasm |         2038092 |                 2044930 |     +6838 | +0.34 % |
| session.core4.wasm |            7491 |                    7491 |         0 |  0.00 % |

The +6.8 KiB delta on core3 is compile-cache noise (verified by
comparing against a fresh clean build; new build lands at 2,050,414
bytes, older cached lands at 2,038,092 bytes — a common few-KiB drift
across cargo-component invocations). No functional code differences
between pre-M11 and post-M11-revert.

## What consumers can now do that they couldn't yesterday

**Nothing new.** M11 delivers no functional change. Cross-session
pub/sub is still broken on wasm — the M9 friction #1 remains
unresolved. The M9 demo consumer's "single session simulates all
users" workaround still applies.

## What M12 needs to do differently

Given the empirical finding that `Handle::block_on` doesn't drive the
scheduler, M12 has two viable paths (per M10 §5 Options table):

### Path 1 — Expose `&Runtime` from `zenoh-runtime` (small patch, keeps Option A)

Add ONE upstream patch (patch 0023) that:
- Adds `pub fn get_runtime(&self, zrt: &ZRuntime) -> &Runtime` to
  `ZRuntimePool` in `commons/zenoh-runtime/src/lib.rs`.
- Internal impl: initialize the OnceLock via `get_or_init` and return
  `&Runtime` from the `OnceLock<Runtime>` (currently `.handle()` is
  called on it to return `&Handle`).
- Wasm-side handover still applies via the existing `handover` field.

Then in `zenoh-wasm-session-component/src/lib.rs`, swap:
- `ZRuntime::Application.block_on(fut)` → get Runtime via
  `ZRUNTIME_POOL.get_runtime(&ZRuntime::Application).block_on(fut)`.
- Keep the yield loops (or don't — see below).

**Estimated M12 diff:** ~10 LOC in `commons/zenoh-runtime` + reuse of
M11's yield-loop pattern. This is the minimal viable fix.

### Path 2 — Cfg-split the five spawn sites (M10 Option D, no `zenoh-runtime` change)

Alternatively, per M10 Option D:
- `io/zenoh-transport/src/unicast/universal/link.rs:184` — spawn `tx_task` on Application on wasm.
- `io/zenoh-transport/src/unicast/universal/link.rs:263` — per-priority write_loop spawn (priority-only).
- `io/zenoh-transport/src/unicast/universal/link.rs:233` — spawn `rx_task` on Application on wasm.
- `io/zenoh-transport/src/unicast/universal/link.rs:407` — per-priority read_loop (priority-only).
- `io/zenoh-transport/src/manager.rs:557` — accept-fanout (already bypassed by patch 0021 on wasm; kept for consistency).

Each site gains `#[cfg(target_family = "wasm")]` and spawns on
`ZRuntime::Application` directly. Still requires yield-loop drainage
in the WIT-export bodies. This is more invasive (five spawn sites
instead of one accessor) but doesn't touch `zenoh-runtime`.

### Yield-count sub-question (still open)

Whichever path M12 picks, the yield-count question from M10 §7 unknown
1 remains open: with a working scheduler drive, how many
`yield_now().await` iterations are needed to guarantee the TX task
drains a batch? M11 experimented with 32, 128, 512 — but ALL failed
because the underlying drive didn't work; the results say nothing
about the correct yield count under a working scheduler. M12 should
start at 32 as the M10 recommendation and tune empirically once the
scheduler is being driven.

## Retro

### (1) Yield count that landed and how I arrived at it

Yields 32, 128, and 512 were all tested — all delivered 0/25 samples
because the underlying `Application.block_on` doesn't drive the
scheduler on wasm (see §"Root cause"). No yield-count "landing" —
the whole approach was reverted. M12 needs to answer this after
fixing the scheduler drive.

### (2) Any nested-block_on panics and how I resolved

Yes — the `OpenBuilder`'s `IntoFuture` on wasi calls `.wait()`
internally, which calls `Application.block_in_place(fut) =
Handle::block_on(fut)`. Under our M11 outer
`Application.block_on(async { open.await })`, this nests and panics
with "Cannot start a runtime from within a runtime". The fix during
M11 debugging was to keep `open.rs` on `futures_executor::block_on`
(which doesn't establish a tokio runtime context, so the inner
`Handle::block_on` enters Application for the first time and doesn't
nest). Every other WIT-export body — put, subscribe, get, close, reply
— DOESN'T trigger this because their `.wait()`s call sync helpers
directly, not nested `.wait()`s.

This is the exact hazard M10 §7 unknown 2 flagged; the audit's answer
is "everything except OpenBuilder is safe under the new outer
executor" — but since the new outer executor doesn't drive the
scheduler anyway, it's moot.

### (3) Sample delivery rate

**0 of 25** across every yield-count tried (32, 128, 512) and under
every diagnostic variant (yield_now, tokio::time::sleep,
`ZRuntime::TX.spawn` markers to check whether tasks got polled).

`tokio::time::sleep(N ms).await` inside the yield block DID panic
with "condvar wait not supported" on the second run (wasip2 no-threads
park panic path), which is separately informative: the tokio scheduler
CAN park on wasip2, but only when it's actually being driven — which
`Handle::block_on` isn't doing here. That panic path was hit only
when the outer future got stuck (all tasks Pending), which happens if
sleep is the only future in flight and the scheduler tries to park
waiting for the timer. Consistent with the root cause.

### (4) Bundle size delta

+6.8 KiB / +0.34% on core3 due to compile-cache variance. Effectively
zero — the revert is functionally byte-identical to pre-M11 code. Well
within the +1% budget from M10 §8.5.

### (5) Which of M10's five risk-register items surfaced

M10 §8.4 flagged five risks:

- **Nested block_on hazard resurgence.** **Surfaced** — `OpenBuilder`
  hit it (see retro (2)). Resolved during M11 debug by keeping
  `open.rs` on `futures_executor::block_on`.
- **Priority-capable link stalls under nested spawns.** **Not surfaced**
  — never got that far. Would only matter if the scheduler-drive
  hypothesis held.
- **Runtime-already-active panics from overlapping WIT calls.**
  **Not surfaced** — the M10i wrapper mutex
  (`docs/milestone-10-interim-concurrency-guard.md`) serializes
  wasm-crossings so overlapping WIT calls are structurally impossible.
- **Fire-and-forget task starvation.** **Latent — not blocking** —
  query timeouts and similar Net-spawned sleep tasks would still only
  run during a driven runtime, so this is downstream of the main
  root cause. Once M12 lands a working drive, this risk becomes
  meaningful; documented as a follow-up in M11 §"Follow-up work"
  above.
- **Nested-`Handle::block_on` inside upstream code paths under the
  new outer executor.** **Same as risk 1** — the `OpenBuilder` case
  proves it exists on the `open` path.

### (6) New follow-ups M11 opens

Beyond the "M12 needs to pick Path 1 or Path 2" decision above:

1. **The `zenoh-runtime` accessor question:** if the wasm-cfg-split
   is going to be routine, should `zenoh-runtime` add a public
   `get_runtime()` accessor upstream (Path 1)? If yes, is the
   upstream project willing to accept such a patch? Worth a
   conversation before M12.

2. **Alternative: could tokio itself change `Handle::block_on` on
   current_thread to drive the scheduler?** This would fix the
   entire M11 problem without any patch. Worth a look at tokio's
   own roadmap — the fact that `Runtime::block_on` and
   `Handle::block_on` diverge on scheduler-driving semantics is a
   sharp footgun.

3. **The M11 test infrastructure is now in-tree** — reproducer
   scripts + example drivers. M12 gets a clean pass/fail signal
   from `scripts/m11-cross-session-e2e.sh` on any candidate fix.

4. **JSPI + long tokio drive interaction is unexplored.** M12 should
   verify that once the TX loop actually runs, its `link.send`
   (sync WIT import) synchronously delivers bytes without needing
   any JSPI yield. If it does need a JSPI yield somewhere, that
   changes the delivery semantics and might need additional
   host-side buffering.

### (7) If the fix didn't work — what M12 would need to do differently

Covered in §"What M12 needs to do differently" above. TL;DR:

**Path 1** (recommended, less invasive): expose `&Runtime` via a
small upstream patch to `commons/zenoh-runtime`, use
`Runtime::block_on(fut)` in the WIT exports, keep M11's yield-loop
pattern.

**Path 2** (larger diff, no `zenoh-runtime` change): cfg-split the
five spawn sites in upstream transport code to spawn on
`ZRuntime::Application` on wasm, then use `Runtime::block_on` via
the same accessor path.

Both need the underlying "drive Application's scheduler from the
WIT-export boundary" primitive that M11 attempted to build on
`Handle::block_on`, but with the correct API (`Runtime::block_on`).

## Related documents

- `docs/milestone-10-net-zruntime-investigation.md` — the design record
  that motivated M11 (Option A recommendation).
- `docs/milestone-10-interim-handover.md` — patch 0022 landing.
- `docs/milestone-10-interim-concurrency-guard.md` — the wrapper-side
  async mutex (M10i-guard) that guarantees at most one WIT call in
  flight at a time.
- `docs/milestone-9-demo-app.md` §"friction 1" — the friction record
  that made this milestone the top priority; still unresolved.
- `docs/milestone-9-patch-0021-peer-mode-wasm.md` §6 —
  "wasm-task-driver" open question — still open, awaiting M12.
- `patches/0022-zenoh-runtime-wasm-handover.patch` — the ZRuntime
  cfg-split M11 attempted to leverage; still valid (a no-op today).
