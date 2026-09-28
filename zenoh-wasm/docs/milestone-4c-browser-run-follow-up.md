---
milestone: M4c-browser-run-follow-up
date: 2026-07-30
topic: foundation
status: shipped
patches:
  - patches/0018-zenoh-wasm-unknown-time-fix.patch
scripts:
examples:
prerequisite_milestones:
  - M4c-browser-websocket-run
followup_milestones:
  - M5-plan
summary: |
  Patch 0018 landing narrative — the `wasm32-unknown-unknown`
  time-hostility fix that closed out M4c on browser wasm. Records the
  four-attempt iteration (drop `.enable_time()`, cfg-gate
  `tokio::time::*` callsites, swap `std::time::Instant` for
  `web_time::Instant` in patched crates, and cfg-split
  `OpenBuilder::into_future` to return the real inner async future),
  the trade-offs (no keep-alive/lease-timeout, no open timeout, boxed
  future on browser, `web-time`-vs-`std::time::Instant` type
  divergence), and the SUCCESS re-run under `bash scripts/m4c-e2e.sh`
  against a native `zenohd` WebSocket router. Also folded in the
  ancillary `scripts/m4c-e2e.sh` runner-discovery fix.
---
# Milestone 4c — follow-up: patch 0018 landing narrative

Companion to `docs/milestone-4c-browser-websocket-run.md`. Records
the design iteration, landing fix, trade-offs, and follow-ups for
`patches/0018-zenoh-wasm-unknown-time-fix.patch` — the patch that
closes out M4c on `wasm32-unknown-unknown` and brings the browser
target to live-run parity with M4a (native) and M4b (wasip2).

Line numbers refer to the pinned upstream submodule commit
`81c6c933b6e41d72a05f04c4442ef57717ddc72b` (tag `1.9.0`), with
patches 0001–0018 applied.

---

## 1. What was tried

Iteration order followed `docs/milestone-4c-browser-websocket-run.md`
§6.1's option list, smallest-first per the task guidance.

### Attempt 1 — drop `.enable_time()` on wasm-unknown (option 4)

Edited `commons/zenoh-runtime/src/lib.rs::RuntimeParam::build`'s
wasm branch to construct `tokio::runtime::Builder::new_current_
thread().build()` instead of `.enable_time().build()`. Rationale:
the observed panic was in `tokio::runtime::driver::Driver::new`
→ `TimeSource::new(clock)` → `Clock::now()` →
`Instant::from_std(std::time::Instant::now())`; without
`.enable_time()` `create_time_driver` returns
`TimeDriver::Disabled(io_stack)` and never calls `TimeSource::new`.
The wasip2 branch keeps `.enable_time()` because
`std::time::Instant::now()` is implemented via
`wasi:clocks/monotonic-clock` there.

**Outcome:** cleared the `ZRuntime::init` panic; the demo advanced
into `TransportManager::open_transport_unicast` and hit the *next*
panic — `tokio::time::Instant::now()` inside `tokio::time::timeout
(self.config.unicast.open_timeout, ...)`. Confirmed the trace agent's
prediction: dropping the time driver just moves the failure downstream
to any `tokio::time::*` callsite.

### Attempt 2 — cfg-gate `tokio::time::*` callsites on the client path

Identified the four `tokio::time::*` sites reachable from the
browser client-mode session-open / subscribe / put path:

- `io/zenoh-transport/src/unicast/manager.rs:844` — `tokio::time::
  timeout(open_timeout, open_link(...))` — the session-open FSM
  timeout.
- `io/zenoh-transport/src/unicast/universal/link.rs:331` —
  `tokio::time::timeout(keep_alive_tracker.timeout(), ...)` — per-
  batch drain deadline on shutdown.
- `io/zenoh-transport/src/unicast/universal/link.rs:479` —
  `tokio::time::sleep_until((latest_reset + timeout).into())` —
  keep-alive / lease tracker background loop, spawned by
  `TimeoutTracker::new`.
- `io/zenoh-transport/src/common/pipeline.rs:983` —
  `tokio::time::timeout(Duration::from_micros(b as u64), self.n_
  out_r().wait_async())` — pipeline pull backoff.

Each site cfg-gated under `#[cfg(all(target_family = "wasm", not
(target_os = "wasi")))]`:
- Manager: drop the wrapper, call `open_link(...)` directly.
- Link drain: drop the wrapper, call `send_batch(...)` directly.
- `TimeoutTracker`: rewrite as a stub that never times out — no
  `tokio::spawn`, no `Instant::now()`; `reset()` is a no-op,
  `wait_if()` stays `Pending` forever. Drop guard checks for a
  `None` task before aborting.
- Pipeline pull: drop the timeout wrapper on wasm; simply await
  the notifier (`self.n_out_r().wait_async().await`).

**Outcome:** cleared the `tokio::time::*` panics; the demo advanced
further into the pipeline. Next failure surfaced immediately:
`std::time::Instant::now()` inside `pipeline.rs::LOCAL_EPOCH`
(`lazy_static::lazy_static! { static ref LOCAL_EPOCH: Instant =
Instant::now(); }` at line 101), forced on first pipeline use.

### Attempt 3 — swap `std::time::Instant` for `web_time::Instant` in patched files

Added `web-time = "1.1.0"` as a workspace dependency and wired it
in as a wasm-unknown-only `[target.'cfg(all(target_family =
"wasm", not(target_os = "wasi")))'.dependencies]` entry on
`io/zenoh-transport/Cargo.toml` and `commons/zenoh-sync/Cargo.
toml`. Then swapped `std::time::Instant` for `web_time::Instant`
via a cfg-imported alias at the top of `pipeline.rs`,
`unicast/universal/link.rs`, and `commons/zenoh-sync/src/event.
rs` (the latter required because `Waiter::wait_deadline` takes an
`Instant` argument that the pipeline now passes as `web_time::
Instant`; the two types are distinct even though `web-time` re-
exports `std::time::Instant` on native).

`web-time` was chosen over `instant` because it's actively
maintained (`instant` is in maintenance-only mode), and over a
hand-rolled `wasm_time` module because we want a zero-diff
`std::time::Instant` alias on every non-browser target and
`web-time` already gives us exactly that shape.

**Outcome:** cleared every `std::time::Instant::now()` panic in
patched files. Demo now compiled clean on all three targets
(native / wasip2 / wasm-unknown) with `-D warnings`. Rebuild
succeeded and the demo advanced to a new failure mode — see
attempt 4.

### Attempt 4 — return the real inner async future from `OpenBuilder::into_future`

Live-run against zenohd surfaced a *very* different panic:
`<std::sys::sync::condvar::no_threads::Condvar>::wait` at
`<tokio::runtime::park::CachedParkThread>::park`, followed by
`assertion 'left == right' failed: cannot recursively acquire
mutex` at `tokio::runtime::park::wake`. The trace showed
`enter_runtime → block_on_inner → <Session::new>::{closure#0}`
inside `<OpenBuilder as IntoFuture>::into_future`.

Root cause: `OpenBuilder::into_future` in
`zenoh/src/api/builders/session.rs:112-114` returns `std::future::
ready(self.wait())`. `self.wait()` calls `ResolveFuture::wait`
which does `ZRuntime::Application.block_in_place(fut)`. Patch
0001 aliases `block_in_place` to `Handle::block_on` on wasm. On
`wasm32-unknown-unknown` `Handle::block_on` cannot park the
calling thread (no threads exist — the browser is single-
threaded, event-loop driven) and cannot drive a Pending future
to completion (the browser cannot re-enter the JS event loop
from inside a synchronous block).

Fix: cfg-split `IntoFuture for OpenBuilder`. Native / wasip2
preserve the original `Ready<>(self.wait())` shape byte-for-byte.
Browser wasm returns `Pin<Box<dyn Future<Output = ...> + Send>>`
constructed via `Box::pin(async move { … Session::new(config,
…).await })` — the actual inner async future. Now `.await` on
`zenoh::open(config)` yields to the browser microtask queue on
every inner suspension, letting the JS event loop drive our own
`BrowserWsLink::onmessage` callbacks.

**Outcome:** SUCCESS. Demo prints the full step-by-step
`[m4c] …` narrative through `[m4c] echo received on demo/m4c/
echo: 41 bytes, payload matches` / `[m4c] demo complete: PASS`.
Router log shows the full Init/Open FSM (`InitSyn/InitAck/
OpenSyn/OpenAck` and `New transport opened between …`).

### Ancillary — `scripts/m4c-e2e.sh` runner discovery fix

While iterating, discovered that the M4c script was calling
`cargo test --manifest-path crates/…/Cargo.toml …` from the repo
root. Cargo config discovery walks upward from CWD, not from the
manifest directory, so the crate-local
`crates/zenoh-wasm-m4c-demo/.cargo/config.toml`'s
`runner = "wasm-bindgen-test-runner"` was never picked up. Cargo
then `exec`'d the lib-test's `.wasm` binary directly, which the
shell rejected with "cannot execute binary file" (exit 126). Fix:
the script now forces
`CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUNNER=wasm-bindgen-test-
runner` in the environment and passes `--test browser_e2e`
explicitly so we skip the empty lib-test entirely. This is a
latent bug that predates patch 0018 — the recipe in `docs/
milestone-4c-browser-websocket-run.md` §2 has always required a
`cd` into the crate dir, which the script omitted.

---

## 2. The landing fix

`patches/0018-zenoh-wasm-unknown-time-fix.patch`, 9 files, 534
patch-file lines. Every source edit is under
`#[cfg(all(target_family = "wasm", not(target_os = "wasi")))]`;
native and wasip2 paths are byte-for-byte unchanged.

Files touched (all under `upstream/zenoh`):

1. `Cargo.toml` — add `web-time = "1.1.0"` workspace dep.
2. `commons/zenoh-runtime/src/lib.rs` — split `RuntimeParam::
   build` wasm arm into wasip2 (keeps `.enable_time()`) and
   wasm-unknown (drops it).
3. `commons/zenoh-sync/Cargo.toml` — add `web-time` as wasm-
   unknown-only target dep.
4. `commons/zenoh-sync/src/event.rs` — cfg-import `Instant`
   from `web-time` on wasm-unknown.
5. `io/zenoh-transport/Cargo.toml` — add `web-time` as wasm-
   unknown-only target dep.
6. `io/zenoh-transport/src/common/pipeline.rs` — cfg-import
   `Instant` from `web-time` on wasm-unknown; drop pipeline
   pull backoff `tokio::time::timeout` wrapper on wasm-unknown.
7. `io/zenoh-transport/src/unicast/manager.rs` — drop
   `open_transport_unicast`'s outer `tokio::time::timeout`
   wrapper on wasm-unknown.
8. `io/zenoh-transport/src/unicast/universal/link.rs` — cfg-
   import `Instant` from `web-time` on wasm-unknown; rewrite
   `TimeoutTracker` on wasm-unknown as a never-fires stub;
   drop drain-time `tokio::time::timeout` wrapper on wasm-
   unknown; guard `Drop` against the unspawned background task.
9. `zenoh/src/api/builders/session.rs` — cfg-split `IntoFuture
   for OpenBuilder` so browser wasm returns the real inner
   async future.

Also under `scripts/`:

10. `scripts/m4c-e2e.sh` — force
    `CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUNNER` and pass
    `--test browser_e2e`. (Not part of the upstream patch;
    lives in the outer workspace.)

---

## 3. Trade-offs

The browser wasm target now runs Zenoh 1.9.0 end-to-end, but
some upstream behaviour is deliberately degraded on wasm-unknown:

- **No time-driven keep-alives or lease-timeouts on client links.**
  `TimeoutTracker` never fires on browser wasm — no keep-alive
  frames are sent, and expired-lease bail-outs never trip. Safe
  for short-lived demos (bounded by the browser tab lifetime and
  the wasm-bindgen-test-runner per-test deadline). Not safe for
  long-running production sessions: a peer that stops responding
  will not be detected via the standard Zenoh lease mechanism —
  the browser's own WebSocket close handling is the only
  liveness signal.

- **No session-open timeout on browser wasm.** If a peer accepts
  a WebSocket connection but never completes the Init/Open FSM,
  the browser `.await` will hang until the outer executor's
  deadline (test-runner: per-test timeout; production: tab
  lifetime). Native / wasip2 still enforce `config.unicast.
  open_timeout`.

- **No pipeline backoff-wheel throttling on browser wasm.** The
  pipeline tx loop still yields to the executor on every wakeup
  (`tokio::task::yield_now().await` at line 978) and consumes
  notifications as they arrive, but the per-wakeup backoff-window
  optimisation (`tokio::time::timeout(Duration::from_micros(b),
  wait_async())`) is skipped. For the M4c demo (single put +
  single subscriber echo) this has zero observable effect; for
  large-fanout streaming publishers it may result in higher CPU
  usage on the browser than on native.

- **`OpenBuilder::into_future` boxes on browser wasm.** The
  Ready<>-based fast path (native/wasip2) has no allocation
  overhead; the boxed future adds one heap allocation per
  `zenoh::open()`. Immaterial for M4c-style demos.

- **`web-time`-vs-`std::time::Instant` type divergence.** On
  wasm-unknown, `web_time::Instant` and `std::time::Instant` are
  distinct types even though they have the same API. The patch
  touches every crate whose API surface passes an `Instant`
  across a wasm-touching boundary (`zenoh-transport`,
  `zenoh-sync`). Any future patch that plumbs an `Instant`
  through wasm-touching code will need the same swap.

Everything above is documented inline as multi-paragraph
comments at every cfg-gate, so a future reader hitting one of
these callsites has the rationale on-screen.

---

## 4. Live re-test outcome

**SUCCESS.** Reproducer: `bash scripts/m4c-e2e.sh`.

```text
[m4c-e2e] repo root:       /Users/…/zenoh-wasm/…/agent-a264c9429de1f05ea
[m4c-e2e] zenohd listen:   ws/127.0.0.1:7448
[m4c-e2e] browser target:  ws://127.0.0.1:7448
[m4c-e2e] driver:          /opt/homebrew/bin/geckodriver
[m4c-e2e] running browser demo under wasm-bindgen-test-runner...
[m4c-e2e] demo exit=0 …

running 1 test
Invoking test: end_to_end_roundtrip
[m4c] target zenohd URL: ws://127.0.0.1:7448
[m4c] registry endpoint: ext/zenohd-browser-ws
[m4c] WebSocket connected: local=ws-browser://local remote=ws://127.0.0.1:7448
[m4c] wrapped as PortableLink; src=ext/ws-browser://local dst=ext/ws://127.0.0.1:7448
[m4c] registered under ext/zenohd-browser-ws
[m4c] config built: mode=Client connect.endpoints=[ext/zenohd-browser-ws]
[m4c] zenoh::open succeeded; session ready
[m4c] subscriber declared on demo/m4c/echo
[m4c] put 41 bytes on demo/m4c/echo
[m4c] echo received on demo/m4c/echo: 41 bytes, payload matches
[m4c] demo complete: PASS
test end_to_end_roundtrip ... ok

test result: ok. 1 passed; 0 failed; 0 ignored; 0 filtered out; finished in 0.00s
```

Router-side (excerpted):

```text
Establishment Accept InitSyn: ws/127.0.0.1:7448 => ws/127.0.0.1:60466
Establishment Accept InitAck: ws/127.0.0.1:7448 => ws/127.0.0.1:60466
Establishment Accept OpenSyn: ws/127.0.0.1:7448 => ws/127.0.0.1:60466
Establishment Accept OpenAck: ws/127.0.0.1:7448 => ws/127.0.0.1:60466
New transport opened between 634d827d9e5bfa56b4259711ec44666d and d277f7bfda52e3778008d1984a7e8504
  - whatami: client, sn resolution: U32, initial sn: 171109397, qos: true, multilink: false, lowlatency: false
```

Regression check: `scripts/m4b-e2e.sh` still SUCCEEDs — the
wasip2 target is unaffected by patch 0018 (every source edit is
cfg-gated to `not(target_os = "wasi")` on the wasm branch, so
wasip2 stays on the `.enable_time()`-enabled tokio path).

Static verification:

```text
$ cargo check --manifest-path upstream/zenoh/Cargo.toml -p zenoh \
      --target aarch64-apple-darwin
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 33.68s
    (0 warnings, native unchanged)

$ RUSTFLAGS='-D warnings' cargo check \
      --manifest-path crates/zenoh-wasm-m4b-demo/Cargo.toml \
      --target wasm32-wasip2 --no-default-features --features link-memory
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 21.31s

$ RUSTFLAGS='-D warnings' cargo check \
      --manifest-path crates/zenoh-wasm-m4c-demo/Cargo.toml \
      --target wasm32-unknown-unknown
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 21.55s
```

Full 18-patch chain (0001-0018) applies clean to pristine
`upstream/zenoh` at tag `1.9.0`.

---

## 5. Follow-ups

Now-viable next steps unlocked by M4c closing:

- **Restore keep-alive / lease-tracker on browser wasm via
  `gloo_timers` or `wasm_bindgen_futures::spawn_local` +
  `web_time::Instant`-based scheduler.** The current stub-
  `TimeoutTracker` is fine for demos but a proper long-running
  browser client should send periodic keep-alive frames. This is
  a *smaller* patch than 0018 (the plumbing sites are already
  cfg-gated) but genuinely orthogonal — deferred to a follow-up
  M4c+1 milestone where we can measure the impact against a
  real long-running session.
- **WSS (TLS-over-WS) from browser wasm.** The demo speaks
  `ws://` loopback only. A production browser client will need
  `wss://` support; whether we get it for free via the router's
  existing WS listener or need a new `BrowserWssLink` is TBD.
- **Cross-origin browser page with strict CSP.** The demo runs
  under `wasm-bindgen-test-runner`, which serves the artifact
  from a temporary same-origin `localhost` port. A production
  browser client embedded in a real page will hit CSP
  `connect-src` restrictions on the target `wss://…` URL.
- **`OpenBuilder::into_future` boxed-future overhead.** If
  measurement shows the `Box::pin` in the browser wasm path is
  a hot allocation, we could unblock the API further via a
  named opaque type — but only if the profiler flags it.
- **General audit: are there other `Ready<>(self.wait())`
  `IntoFuture` sites in Zenoh that need the same treatment?**
  `zenoh/src/api/builders/*.rs` has many `Wait` and `IntoFuture`
  impls; the ones exercised on the M4c demo path (subscriber
  declaration, put) work correctly because they don't go through
  a `block_on`-based `wait()`. But new APIs that add a
  `wait()`-based `into_future` will break on browser wasm the
  same way `OpenBuilder` did.
- **Upstream contribution.** Every fix in patch 0018 is
  cfg-gated to a target family upstream Zenoh officially doesn't
  support. Some (the `web-time::Instant` swap, the
  `TimeoutTracker` stub) are portable and might be accepted;
  others (the `OpenBuilder::into_future` cfg-split) require a
  design conversation with the upstream team before we open a
  PR. Not a milestone-scoped blocker but worth tracking.
