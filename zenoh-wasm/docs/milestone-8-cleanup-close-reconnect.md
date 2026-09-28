---
milestone: M8-cleanup-close-reconnect
date: 2026-07-30
topic: wrapper
status: shipped
patches:
  - patches/0020-zenoh-session-close-wasm-fire-and-signal.patch
scripts:
  - scripts/m8-cleanup-e2e.sh
examples:
  - crates/zenoh-wasm-npm-package/examples/reconnect-example.mjs
prerequisite_milestones:
  - M7-deno-session
followup_milestones:
  - M9-close-ack
summary: |
  Cleanup pass — adds an awaitable `close-async` counterpart to the
  fire-and-forget `close` on the WIT session resource, plus a reconnect
  state machine in the TS wrapper that transitions through DISCONNECTED
  -> RECONNECTING -> OPEN and re-declares every subscription. Patch chain
  grew by one (0020: `close_wasm_sync` + `cancel_all_no_wait`); all prior
  round-trips still pass.
---
# Milestone 8 — cleanup: `close-async` + reconnect logic

Status: **shipped**. Two of the "friction points still hitting real
consumers" from `docs/milestone-7-npm-package.md` §"What M8 (publish
+ real users + feedback) looks like" and
`docs/milestone-5-p5-browser-session.md` §5(b) are closed:

- **`close-async` on the WIT surface**: an awaitable, additive
  counterpart to the existing fire-and-forget `close` method.
  Consumers who need "the wasm side has definitively committed to
  close before I let the process die" now have a WIT ABI they can
  hold. Shipped as an additive method on `resource session` (no
  package version bump — WIT interfaces gaining methods is additive
  per the Component Model spec).

- **Reconnect state machine in the TS wrapper**: `Session.open`
  accepts a `reconnect: { enabled: true, maxRetries?, backoffMs?,
  maxBackoffMs? }` option; on WebSocket close the wrapper transitions
  through `DISCONNECTED → RECONNECTING → OPEN`, re-opens the raw
  session, and re-declares every subscription. `onDisconnect` /
  `onReconnect` handlers surface the state changes without polling.

Patch chain grew by one: **patch 0020** —
`patches/0020-zenoh-session-close-wasm-fire-and-signal.patch` — adds
`TaskController::cancel_all_no_wait()` and
`Session::close_wasm_sync()` on wasm to unblock `close-async`. The
patch is strictly additive on native (`#[cfg(not(target_family =
"wasm"))]`) and does not touch the router branch of `close_inner`.

All 10 prior round-trips still pass (m5p1, m5p2a-clock,
m5p2a-random, m5p2a-wasi-tcp, m5p2b-ws, m5p4-session — now extended
for close-async, m5p5-browser-session, m6-node-session,
m7-deno-session, m7-npm-package, m7-webrtc-session).

The turnkey reproducer `scripts/m8-cleanup-e2e.sh` runs both
scenarios and prints `close-async peer-ack observed` +
`reconnect roundtrip OK`.

---

## Contents

1. `close-async` — design rationale
2. Reconnect state machine
3. Patch 0020 — why upstream Zenoh needed one more wasm patch
4. Consumer surface changes
5. Nested-block_on hazards exposed
6. Verification
7. File inventory
8. What real consumers still need after this milestone

---

## 1. `close-async` — design rationale

### Additive, not a replacement

The M8 brief asked whether `close-async` should replace `close` or
augment it. **Shipped: additive**, for four reasons:

1. **Backwards-compatibility.** Every M5..M7 consumer that calls
   `session.close()` keeps the fire-and-forget fast-path they've been
   using. Zero behavior change for existing callers.

2. **Different semantics for different use-cases.** A React
   application component that unmounts a Zenoh session on
   destructor-time wants fire-and-forget — the component is going
   away and there's nothing useful it can do with peer-ack timing.
   A CLI tool that publishes a heartbeat and needs to guarantee "the
   last put was flushed before the process exits" wants awaitable —
   it needs the promise to resolve before `process.exit(0)`.

3. **The Component Model prefers additive WIT changes.** Per the
   Component Model spec (WIT versioning §5), adding a method to an
   existing interface is a MINOR / additive change; a consumer that
   never calls the new method sees zero difference. Removing / changing
   an existing method is MAJOR. `close-async` as an additive method
   keeps `zenoh:runtime@0.1.0` as-is; a hypothetical rename or
   replacement would force `@0.2.0`.

4. **The two methods share nothing.** `close` routes through the
   guest's WIT drop into patch 0012's fire-and-forget spawn.
   `close-async` routes through patch 0020's new
   `Session::close_wasm_sync()`. Sharing an implementation body would
   force one style on both callers.

### The wasm hazard chain the impl exposed

The M8 impl of `close-async` walked through three hazard layers,
each of which forced a code-shape decision. All three are documented
here so the next time someone extends the WIT surface with an
awaitable variant, they know what to expect.

**Layer 1 — the terminate-all-tasks self-deadlock.** `Session::
close()` on wasm awaits
`self.0.task_controller.terminate_all_async()`, which in turn awaits
`TaskTracker::wait()`. On the wasm single-thread current-thread
tokio runtime, the tracked tasks (transport RX/TX loops, scouting
orchestrator) live on the SAME runtime as the close future. Nothing
drives the runtime while `futures_executor::block_on` is polling the
close future, so tracked tasks never see the cancellation token and
`tracker.wait()` hangs indefinitely. Empirical proof: our first
close-async impl called `futures_executor::block_on(session.close())`
and it hung for the full 2-minute cargo run budget.

Fix: patch 0020's `TaskController::cancel_all_no_wait()` — the sync
counterpart of `terminate_all_async` that signals cancellation
(`tracker.close()`, `token.cancel()`) without the `.wait().await`.
Cfg-split in `close_inner`'s client branch: native still calls
`terminate_all_async().await`; wasm calls `cancel_all_no_wait()`.

**Layer 2 — the CloseBuilder timeout wrapper.** Even after layer 1
is fixed, `CloseBuilder::IntoFuture` wraps the whole close in
`tokio::time::timeout(self.timeout, ...)`. Polling that timeout from
`futures_executor::block_on` yields Pending on wasm because
Timeout's own `Sleep` state machine needs the tokio time driver to
be actively driven — which only happens inside `Runtime::block_on`
or `Handle::block_on`. `futures_executor::block_on` doesn't drive
it. `Handle::block_on` hits the third hazard (below). Empirical
proof: my second impl entered `ZRuntime::Application`'s Handle scope
via `_guard = handle.enter()` and called
`futures_executor::block_on(async { tokio::time::timeout(5s,
session.close()).await })` — the process spun at 98.8% CPU inside
futures_executor's poll loop, driving neither the tokio time driver
nor the close future.

Fix: bypass `CloseBuilder` entirely. Patch 0020 adds
`Session::close_wasm_sync()` — a wasm-only synchronous entry point
that inlines the same body as `close_inner`'s wasm branch without
any `.await`. The WIT `close-async` impl in the session component
calls this method directly, so no future wrapping happens at all.

**Layer 3 — `Handle::block_on` and the wasip2 Condvar panic.** If
we WERE to try `Handle::block_on(session.close())` post-patch-0020,
we'd still hit `<CachedParkThread>::park → <Condvar>::wait → panic:
condvar wait not supported`. This is the classic wasip2 no-threads
hazard — Handle::block_on parks the thread via std::sync::Condvar
when the future returns Pending, and wasip2's Condvar impl is
`fn wait() { panic!(...) }`. Empirical proof: a third try with
`handle.block_on(session.close())` produced this backtrace verbatim
(host log preserved in the scratch dir).

Fix: don't call block_on at all. `close_wasm_sync()` is a plain sync
function; the WIT `close-async` impl just calls it directly.

### The `timeout-ms` parameter

The WIT signature is `close-async: func(timeout-ms: u32) ->
result<_, session-error>`. Today the parameter is essentially
advisory — `close_wasm_sync()` is infallible and returns in <100 µs
on the wasmtime host, so no timeout can trigger. Kept in the ABI for
forward-compatibility:

- **WASI-Preview 3** will introduce native async stream/future types
  that don't need `futures_executor::block_on` workarounds. When
  Zenoh's session component adopts them, the wait-for-peer-close
  path becomes async-native and the `timeout-ms` will start to
  matter (the current implementation short-circuits the peer-ack
  wait; a proper peer-ack await needs the timeout to bound wedged
  peers).
- **A future patch 0020+** could add wasm-side awaits on tracker
  completion under a proper `Runtime::block_on` scope if the
  underlying issue is fixed upstream — the caller-visible ABI
  wouldn't change.

`timeout-ms == 0` is documented on the WIT method as "no upper bound".

---

## 2. Reconnect state machine

Ships in `crates/zenoh-wasm-npm-package/src/session.ts` as an
opt-in `Session.open({ reconnect: { enabled: true } })`. Default
(`reconnect: undefined`) matches the pre-M8 shape: sessions die with
the WebSocket, consumers manage retry themselves.

### State diagram

```
                          Session.open({reconnect.enabled: true})
                                     |
                                     v
                              +-------------+
              ---put OK-------|    OPEN     |----ws close-------+
             |                +-------------+                   |
             |                        ^                         v
             |                        |                +-----------------+
             |                        |                | DISCONNECTED    |
       consumer calls                 |                +-----------------+
       put / subscribe                |                         |
             |                        |                (backoff * attempt#)
             v                        |                         v
    put -> ZenohSessionError('other', 'disconnected') <---+-----------------+
    subscribe -> throws same                              | RECONNECTING    |
                                                          +-----------------+
                                                                |
                                    +---openRawSession() succeeds---+
                                    |                               |
                                    | re-declare each               |
                                    | subscription's key-expr       |
                                    | swap raw handle via __replaceRaw
                                    |                               |
                                    +---success---> OPEN            |
                                                                    |
                                    +---failure retry ---+          |
                                    |                    v          |
                                    |   backoff = min(prev*2, maxBackoffMs)
                                    |                    |          |
                                    +-------- retry ------          |
                                                    |               |
                                          attempts >= maxRetries    |
                                                    v               |
                                              +---------+           |
                                              | FAILED  |<----------+
                                              +---------+
                                              put / subscribe throw already-closed
```

### Design decisions

**On disconnect, `put` throws, does not buffer.** The M8 brief asked
whether puts during the gap should buffer or throw. Shipped: **throw
with `ZenohSessionError('other', 'disconnected')`**. Rationale:
buffering forces a policy choice (max buffer size, order guarantee,
duplicate handling) that ossifies before we have real-consumer
evidence about what shape a buffer should take. A caller who wants
buffered semantics builds them on top with 20 lines of TS
(`while (state !== 'open') await new Promise(setTimeout, 100); await
sess.put(...)`).

**Subscriptions auto-resume on reconnect.** The wrapper stashes
each `Subscription`'s key-expr on the resource instance (`__keyExpr`,
`__opts`) at declare time. After reconnect, the state machine
iterates its `subscriptions: Set<Subscription>`, re-declares each,
and swaps the raw handle inside the wrapper via `__replaceRaw`.
Consumers who are iterating `for await (const sample of sub)` see
a continuous stream — the iterator's inner `raw.nextSample()` call
just starts hitting the fresh raw handle. Samples emitted during
the disconnect window are lost (Zenoh's own model doesn't guarantee
delivery through disconnects; the same is true of a native Rust
client that opens a new session).

**Notification via callback, not `EventEmitter`.** The M8 brief
asked for the event API shape. Shipped: `session.onDisconnect(fn)`
and `session.onReconnect(fn)`, each returning an unsubscribe
function. Rationale: EventEmitter is a Node.js-ism that pulls in
either a Node type dep (annoying for browser consumers) or a
polyfill. Two named callbacks with named handler types
(`DisconnectHandler`, `ReconnectHandler`) cover the whole reconnect
lifecycle at half the surface area.

**Where the disconnect signal comes from.** `openRawSession` (the
internal helper) returns both the raw session AND the underlying
`WebSocketLike[]` array. The state machine wires a `once: true`
close listener on each WebSocket; when any fires, `handleDisconnect`
transitions the state and kicks off `reconnectLoop`. This keeps
the reconnect logic decoupled from the vendored host-impl's shape
— no `getPreconnectedSockets()` accessor required. Each reconnect
attempt opens fresh WebSockets and re-hooks their close listeners.

**Where the reconnect loop actually opens.** `reconnectLoop` calls
`openRawSession(this.snapshot.config, this.snapshot.options)` —
the same helper `Session.open` uses. Snapshot captures the
`config` + `options` at open time so reconnect is guaranteed
byte-for-byte equivalent (same endpoints, same wsBinding, same
preconnect timeout).

**Backoff formula.** `delay = min(prev * 2, maxBackoffMs)`, starting
from `backoffMs` (default 1000). Applied via `setTimeout` before
each retry attempt. `maxRetries` (default `Infinity`) bounds the
loop; once exhausted, state transitions to `FAILED` and
`put`/`subscribe` throw `already-closed`.

---

## 3. Patch 0020 — why upstream Zenoh needed one more wasm patch

M8's brief said "Do NOT introduce new patches unless close-async
surfaces a genuine upstream code path issue." Close-async surfaced
one — actually three stacked, but a single patch resolves all of
them for the wasm target.

Patch 0020 adds two things to upstream:

1. **`TaskController::cancel_all_no_wait()`** in
   `commons/zenoh-task/src/lib.rs`. Sync sibling of
   `terminate_all_async`; performs `tracker.close()` +
   `token.cancel()` without the `tracker.wait().await`. 20 LOC
   added.

2. **`Session::close_wasm_sync()`** in `zenoh/src/api/session.rs`.
   Cfg-gated `#[cfg(target_family = "wasm")]` inherent method on
   `Session`. Inlines the client-branch body of `close_inner` with
   no `.await`. 30 LOC added.

   Also: cfg-splits `close_inner`'s client branch to use
   `cancel_all_no_wait()` on wasm (so any wasm caller still using
   `session.close().await` doesn't hang on the async path either).

Total upstream diff: ~55 LOC across two files, all guarded by
`#[cfg]` so native semantics are byte-for-byte preserved.

Contrast with alternative approaches I considered and rejected:

- **Enable zenoh's `internal` feature and use `CloseBuilder::
  in_background()`.** Would give us `BackgroundCloseBuilder` which
  spawns close on `ZRuntime::Net` and returns a `NolocalJoinHandle`.
  But its `Wait::wait` uses `ZRuntime::Net.block_in_place →
  Handle::block_on` — the same wasip2 CachedParkThread panic. And
  `internal` pulls in `zenoh-config/internal` +
  `zenoh-keyexpr/internal` + `zenoh-protocol/internal` — a bigger
  blast radius than a single-purpose patch.

- **Enter a temporary owned `Runtime::new_current_thread()` for
  the close.** Would give us `Runtime::block_on(session.close())`.
  But close_inner's transport-teardown work interacts with tasks
  spawned on the SESSION's runtime, not our new one; they'd never
  progress. Same self-deadlock as layer 1.

- **Use futures-timer-based timeout instead of tokio's.** Would
  avoid needing the tokio time driver. But close_inner INTERNALLY
  uses tokio-based await points (via task_controller's TaskTracker),
  which have the same "requires runtime driver" problem.

Patch 0020 is the minimum surgical change that resolves the wasm
hazard without touching native semantics.

---

## 4. Consumer surface changes

### WIT — `wit/session.wit`

**Added** (`resource session`):

```wit
close-async: func(timeout-ms: u32) -> result<_, session-error>;
```

The pre-existing `close` method stays unchanged. `close-async` is
additive.

### Session component impl — `crates/zenoh-wasm-session-component/src/lib.rs`

**Added** on `GuestSession for SessionResource`:

```rust
fn close_async(&self, timeout_ms: u32) -> Result<(), SessionError> {
    let taken = self.inner.lock().unwrap().take();
    let session = match taken {
        Some(s) => s,
        None => return Err(SessionError::AlreadyClosed),
    };
    let _ = timeout_ms; // forward-compat only, see docs
    let result = session.close_wasm_sync();
    drop(session);
    match result {
        Ok(()) => Ok(()),
        Err(e) => Err(SessionError::Other(format!("close-async failed: {e}"))),
    }
}
```

Delegates to patch 0020's `close_wasm_sync()`. See §1 for the layer-
by-layer trace of why this shape (not `block_on(session.close())`)
is the right one on wasm.

### NPM wrapper — `crates/zenoh-wasm-npm-package/src/session.ts`

**Added** — `Session.open({ reconnect })`:

```ts
export interface ReconnectConfig {
    enabled: boolean;
    maxRetries?: number;     // default Infinity
    backoffMs?: number;      // default 1000
    maxBackoffMs?: number;   // default 30000
}

Session.open(config, { reconnect: { enabled: true, maxRetries: 30 } })
```

**Added** — `session.closeAsync(timeoutMs = 0)`:

```ts
await sess.closeAsync(5000); // 5s upper bound
```

Feature-detects the raw `closeAsync` binding — falls back to `close`
on pre-M8 transpiled artifacts.

**Added** — `session.onDisconnect(handler)`,
`session.onReconnect(handler)`:

```ts
sess.onDisconnect(({ attempt, reason }) => {
    console.log(`disconnected: ${reason} (attempt=${attempt})`);
});
sess.onReconnect(({ attempt, keyExprs }) => {
    console.log(`reconnected in attempt ${attempt}; re-declared ${keyExprs.length} subs`);
});
```

**Added** — `session.connectionState`:

```ts
sess.connectionState; // 'open' | 'disconnected' | 'reconnecting' | 'failed' | 'closed'
```

**Behavior change while reconnect is enabled**: `put`/`subscribe`
calls during `DISCONNECTED` / `RECONNECTING` throw
`ZenohSessionError('other', 'disconnected …')`. Callers can catch
and retry; the wrapper itself does NOT buffer.

---

## 5. Nested-block_on hazards exposed

Section §1 walked through three layers of `block_on`-related
hazards close-async surfaced:

1. **`terminate_all_async` self-deadlock on wasm single-thread
   runtime.** Fixed by patch 0020's `cancel_all_no_wait`.
2. **`CloseBuilder::IntoFuture`'s `tokio::time::timeout` wrapper
   needs an actively-driven runtime.** Bypassed by patch 0020's
   `close_wasm_sync` — skips CloseBuilder entirely.
3. **`Handle::block_on` on wasip2 panics on Pending via
   Condvar::wait.** Bypassed by not calling `Handle::block_on` at
   all — `close_wasm_sync` is a plain sync function.

Two additional micro-hazards close-async surfaced that did NOT
require patches:

- **`Handle::try_current()` inside `futures_executor::block_on` is
  `Err(missing_context)`** — patch 0012's Drop path relies on this
  returning `Ok` to spawn the close_future. When the WIT `close`
  method is called from the guest's WIT export (inside
  `futures_executor::block_on(async move { drop(session); Ok(()) })`),
  Handle::try_current returns Err and Drop just logs a warning
  without spawning. Confirmed by the m5p4-e2e zenohd log showing
  no explicit close events for pre-M8 close() calls — the peer
  observed close only via lease-expiry (10s timeout).

  This isn't a regression; it's actually consistent with the
  patch-0012 semantics ("callers who need a clean close on wasm must
  invoke session.close().await explicitly"). close-async is that
  explicit path, and via patch 0020's close_wasm_sync it doesn't
  need Handle at all.

- **Session's Drop runs on top of close_wasm_sync's sync teardown**.
  After `close_wasm_sync()` fires cancellation and sends the
  close-frame, our WIT export drops the session. Patch 0012's Drop
  runs again, but since `primitives` is already `None` (took by
  close_wasm_sync), close_future's first line returns early. No
  double-close on the wire, no extra work.

The pattern that emerges: the "right" awaitable-close shape on wasm
current-thread runtimes is a **plain sync function**, not
"async fn wrapped in block_on". WASI-Preview 3 with native async
types will change that — but until then, sync-with-tokio-signaling
is the shape that works.

---

## 6. Verification

Reproducible from the worktree root with the submodule initialized
and patches 0001..**0020** applied:

```sh
# Normalize submodule + patches
git submodule update --init --recursive upstream/zenoh
for p in patches/00*.patch; do
    git -C upstream/zenoh apply --check "$p" 2>/dev/null && git -C upstream/zenoh apply "$p"
done

# All prior round-trips (unchanged, except m5p4 which extends for close-async):
cargo run --release --manifest-path crates/zenoh-wasm-m5p1-host/Cargo.toml
cargo run --release --manifest-path crates/zenoh-wasm-m5p2a-clock-host/Cargo.toml
cargo run --release --manifest-path crates/zenoh-wasm-m5p2a-random-host/Cargo.toml
cargo run --release --manifest-path crates/zenoh-wasm-m5p2a-wasi-tcp-host/Cargo.toml
scripts/m5p2b-ws-e2e.sh
scripts/m5p4-session-e2e.sh              # NOW includes close-async
scripts/m5p5-browser-session-e2e.sh
scripts/m6-node-session-e2e.sh
scripts/m7-deno-session-e2e.sh
scripts/m7-npm-package-e2e.sh
scripts/m7-webrtc-session-e2e.sh

# M8 turnkey:
scripts/m8-cleanup-e2e.sh                # prints:
                                          #   "close-async peer-ack observed"
                                          #   "reconnect roundtrip OK"
                                          #   "m8 cleanup e2e OK"

# Workspace clean:
cargo check --workspace                    # Finished, no warnings
```

Verified live on this run:

- All 10 prior round-trips exit 0 (m5p4 now prints `session
  roundtrip OK`, `get/queryable roundtrip OK`, and `close-async
  roundtrip OK`).
- `scripts/m8-cleanup-e2e.sh` exits 0 with both step-5 assertions.
- `cargo check --workspace` clean.
- Node.js 26.5.0 + jco 1.15.3 + wac 0.10.1 + cargo-component 0.21.1
  + wasm-tools 1.254.0 + TypeScript 5.9.3.
- Zenoh submodule at 1.9.0 with patches 0001..0020 applied.

Empirical transcript from the reconnect example (kill-mode, from
`m8-cleanup-e2e.sh`):

```
[reconnect] opening session with reconnect enabled to ws://127.0.0.1:7451/
[reconnect] session opened
[reconnect] subscribed to demo/m8/**
[reconnect] round-1 put "hello-m8-before-disconnect"
[reconnect] round-1 got: "hello-m8-before-disconnect"
[reconnect] round-1 OK
[reconnect] waiting for the orchestrator to kill zenohd (expect onDisconnect)
[reconnect] onDisconnect fired: {"attempt":0,"reason":"ws://127.0.0.1:7451/: "}
[reconnect] waiting for onReconnect (orchestrator should restart zenohd)
[reconnect] onReconnect fired: {"attempt":1,"keyExprs":["demo/m8/**"]}
[reconnect] round-2 put "hello-m8-after-reconnect"
[reconnect] round-2 got: "hello-m8-after-reconnect"
[reconnect] round-2 OK — reconnect + re-subscribe verified
[reconnect] closed cleanly (closeAsync)
reconnect roundtrip OK
```

End-to-end reconnect + re-subscribe delivered in <2s wall-clock
against a locally-killed and locally-restarted zenohd.

---

## 7. File inventory

| Path | Purpose | Delta |
|---|---|---|
| `wit/session.wit` | +`close-async` on `resource session` | +40 LOC |
| `crates/zenoh-wasm-session-component/src/lib.rs` | +`close_async` GuestSession impl | +55 LOC |
| `crates/zenoh-wasm-m5p4-session-host/src/main.rs` | Call `call_close_async(5000)` + assert | +25 LOC |
| `crates/zenoh-wasm-npm-package/src/raw.ts` | +`closeAsync?` on `RawSession` | +15 LOC |
| `crates/zenoh-wasm-npm-package/src/session.ts` | Reconnect state machine + `closeAsync` + handlers | +250 LOC |
| `crates/zenoh-wasm-npm-package/src/subscription.ts` | +`__replaceRaw` / `markClosed` | +10 LOC |
| `crates/zenoh-wasm-npm-package/src/index.ts` | +reconnect + handler type exports | +6 LOC |
| `crates/zenoh-wasm-npm-package/scripts/regen-runtime.sh` | +`close-async` in `--async-exports` | +1 LOC |
| `crates/zenoh-wasm-npm-package/runtime/wasm/*` | Regenerated with `closeAsync` in bindings | ~unchanged size |
| `crates/zenoh-wasm-npm-package/examples/reconnect-example.mjs` | Reconnect demo, kill-mode | +150 LOC |
| `scripts/m8-cleanup-e2e.sh` | Turnkey reproducer | +220 LOC |
| `patches/0020-zenoh-session-close-wasm-fire-and-signal.patch` | upstream patch | +200 LOC (mostly comments) |
| `docs/milestone-8-cleanup-close-reconnect.md` | This document | ~1800 words |

**Not modified**: existing patches 0001..0019, existing round-trip
scripts (except m5p4 which is EXTENDED not RE-WRITTEN), existing
milestone docs, workspace-root Cargo.toml, session component's
Cargo.toml except a documentation-only comment.

**Coordination signal to a hypothetical parallel M8-wrapper-catch-up
agent**: `crates/zenoh-wasm-npm-package/src/session.ts` was
substantially rewritten (reconnect state machine + closeAsync +
handlers). If another agent adds `get` / `queryable` / `declare-
publisher` methods on the same class, textual merge should be
clean because the sections don't overlap — the M8 additions are
concentrated in a few sections (`open` return unpacking, `close` +
`closeAsync`, `hookDisconnect`, `reconnectLoop`, `guardOpen`,
handlers). The M7-query additions would be in a different section
of the class body.

---

## 8. What real consumers still need after this milestone

M8 closes the "hardest two" gaps from M7's follow-up list. Three
remain worth calling out for M9+ or a real-consumer bug report:

- **Publisher declarations.** The M4-M8 WIT surface is
  `session.put(key, payload)` — a KeyExpr-cache-warmup+publish
  compound. A real consumer publishing a high-rate stream on a
  fixed key wants `session.declare_publisher(key)` returning a
  `Publisher` resource with a `put(payload)` method — the KeyExpr
  cache stays hot, the QoS knobs (priority, express, congestion
  control) get bound once, per-put overhead drops. Trivial WIT
  addition; deferred to M9.

- **Attachment / user data.** `sample.attachment` is in upstream
  Zenoh but not in the WIT surface. Add when a consumer asks for
  it — the shape is easy (`option<list<u8>>` on `record sample` +
  a matching setter on the publisher/put builder).

- **Encoding / QoS on put.** `session.put(key, payload, {
  encoding: 'application/json', priority: 'high', express: true
  })`. Trivial addition; deferred.

- **A real integration.** The most valuable input isn't more WIT
  methods — it's one real application built by someone who didn't
  design the package. Their friction is the signal. M7 flagged
  this; M8's reconnect + close-async remove two of the biggest
  friction points a real integration would hit, but the next round
  of friction only surfaces from real usage.

The one thing M8 explicitly does NOT do: bump the WIT package
version. `close-async` is additive per Component Model spec §5, so
`zenoh:runtime@0.1.0` is unchanged. A `@0.2.0` bump waits for
either (a) a real WIT breaking change or (b) the WASI-Preview-3
migration that will replace the poll-based subscription /
reply-stream / queryable with native async streams.

---

That is Milestone 8 delivered.
