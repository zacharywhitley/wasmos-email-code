---
milestone: M10-net-zruntime-investigation
date: 2026-07-31
topic: foundation
status: design-only
patches:
scripts:
examples:
prerequisite_milestones:
  - M9-demo-app
  - M9-close-ack
  - M9-patch-0021-peer-mode-wasm
followup_milestones:
  - M10-interim-concurrency-guard
  - M10-interim-handover
  - M11-net-zruntime-fix
summary: |
  Net ZRuntime drive investigation — design-only characterization of
  the "cross-session pub/sub silently drops samples on wasm" bug M9
  surfaced. Nails the failure mode to per-link TX/RX loops enqueued
  onto never-driven `ZRuntime::TX` / `RX` current-thread runtimes,
  tables all five candidate fixes, and recommends Option A (collapse
  variants via `handover` + drive Application from WIT exports) with
  the M11 implementation plan sketch.
---
# Milestone 10 — Net ZRuntime drive investigation

Design-only characterization of the "cross-session pub/sub silently
drops samples on wasm" bug that M9 surfaced from two independent
directions. This document nails the failure mode to precise
file:line spawn sites, tables the entire `ZRuntime` split, explains
why upstream Zenoh separated the runtimes in the first place,
characterizes five candidate fixes, recommends one, and sketches the
M11 implementation plan a coding agent will pick up from here.

No code is modified. No patches are added. All line numbers refer
to the pinned submodule `upstream/zenoh` at
`81c6c933b6e41d72a05f04c4442ef57717ddc72b` (tag `1.9.0`) with
patches `0001..0021` applied.

---

## Contents

1. Executive summary
2. The failure mode traced precisely
3. ZRuntime split — the table
4. Why the split exists at all
5. Options A-E characterized
6. Recommendation
7. Follow-up unknowns
8. Milestone plan sketch for M11

---

## 1. Executive summary

M4-M9 patches to upstream Zenoh individually made specific async
paths work on wasm by **inlining** what would have run on the
various `ZRuntime`s — nested `block_on` sites (patch 0016),
`spawn_blocking` sites (patch 0017), `Handle::block_on` sites in
close (patch 0020), `spawn_with_rt(ZRuntime::Acceptor, ...)` in the
accept path (patch 0021), and the whole `connect_peers_multiply_links`
background-connector loop (patch 0021's `single_link=true`
override). The pattern was: "find every wasm-reachable spawn onto a
ZRuntime, replace with inline `.await` on the caller's stack."

That pattern **cannot scale** to the per-link TX/RX loops, because
they are by definition infinite `loop { select! { pipeline.pull(),
recv_batch() } }` bodies whose whole purpose is to run
concurrently with the rest of the session. You cannot inline an
infinite loop into the caller's `put()` call.

The concrete failure: for every open transport link, the wasm
session queues a `write_loop` task onto `ZRuntime::TX` and a
`read_loop` task onto `ZRuntime::RX`. On wasm both runtimes are
independent `tokio::runtime::Builder::new_current_thread().build()`
instances with no worker thread (see
`commons/zenoh-runtime/src/lib.rs:111-123`); nothing ever calls
`block_on` on them, so both tasks are enqueued and never polled.
The transmission pipeline fills with outbound bytes that never
reach the wire; inbound bytes buffer at the link and are never
decoded.

**Both directions fail simultaneously**, and independently:

* Outbound `put` writes to `TransmissionPipelineProducer::push_network_message`
  (sync, on the caller's stack), which returns Ok. The TX loop
  that should drain it is stranded.
* Inbound sample delivery to a subscriber's FIFO depends on the RX
  loop reading the frame, calling `read_messages` →
  `handle_frame` → `DeMux::handle_message` → `route_data` →
  `subscriber callback`. Every hop past the RX read is
  synchronous — but the RX read itself is what never happens.
* Subscribe declaration propagation goes through the same TX loop
  as a put — so a wasm Session B's `declare_subscriber(k)` never
  reaches the router either, which means Session A's routing table
  never learns that anyone is interested in `k`.

Local-echo (put + subscribe on the same session) works because
`resolve_put` in `zenoh/src/api/session.rs:2532-2629` calls
`SubscriberCallbacks::call` **synchronously on the caller's
stack** at line 2618, bypassing the transport entirely. That
single fact is what made M4-M9's "roundtrip OK" tests pass while
leaving the actual distributed-messaging feature broken.

The M9 finding is real and load-bearing: the wrapper today is a
"single-session in-page state manager", not a "distributed messaging
library". M10-implementation-work must fix this before any polish
matters.

**Recommendation** (§6): **Option A** — collapse all `ZRuntime`
variants to a single runtime on wasm via the existing `handover`
mechanism (`commons/zenoh-runtime/src/lib.rs:52,262`), then drive
that single runtime from the session component by replacing
`futures_executor::block_on` in each WIT export with
`ZRuntime::Application.block_on(...)`. Estimated cost: ~80-150 LOC
in `commons/zenoh-runtime` + the session-component's WIT-export
bodies. Native semantics are byte-for-byte preserved (both changes
are `#[cfg(target_family = "wasm")]`-gated). Runner-up is Option D
(cfg-split each spawn site) but its LOC and drift are worse.

---

## 2. The failure mode traced precisely

Setup: Session A (wasm) publishes on key `k`; Session B (any peer,
possibly another wasm session or a native `zenohd` router) has
declared a subscriber for `k`. The two sessions share a transport
peer — either directly (peer mode) or via a router (client mode).

### 2.1 Local-echo path (why it works on wasm)

Same session A puts `k`, same session A has a subscriber for `k`.
Everything is on the caller's stack. No ZRuntime spawn is hit.

* **Hop 1** — `PublicationBuilder::into_future`
  (`zenoh/src/api/builders/publisher.rs:274-281`) returns
  `std::future::Ready(self.wait())`. The `.await` is a no-op — the
  work happens synchronously inside `.wait()`.
* **Hop 2** — `PublicationBuilder::wait` calls
  `WeakSession::resolve_put(...)`.
* **Hop 3** — `WeakSession::resolve_put`
  (`zenoh/src/api/session.rs:2532-2629`). At lines 2551-2555 it
  collects `state.subscriber_callbacks(local=true, ...)`; at line
  2589 (if destination allows) it *also* calls
  `primitives.send_push_consume(...)` (this is FLOW A below); at
  lines 2598-2619 it calls `callbacks.call(consume, ...)`.
* **Hop 4** — `SubscriberCallbacks::call`
  (`zenoh/src/api/session.rs:549-582`) invokes
  `cb.call_with_message(...)` on each match. For the default FIFO
  handler this is `flume::Sender::send`, a synchronous in-memory
  enqueue.
* **Hop 5** — the WIT `next-sample` export polls the same FIFO via
  `try_recv` (`crates/zenoh-wasm-session-component/src/lib.rs:468`).
  Sample surfaces.

All steps are synchronous function calls. `futures_executor::
block_on` at the WIT boundary drives the outer future to `Ready`
in one poll. No tokio runtime context is required.

### 2.2 FLOW A — cross-session put (SEND side)

* **Hop 1** — `PublicationBuilder::into_future` — caller stack.
* **Hop 2** — `PublicationBuilder::wait` — caller stack.
* **Hop 3** — `WeakSession::resolve_put`
  (`zenoh/src/api/session.rs:2532-2629`) — caller stack. If
  `destination != Locality::SessionLocal`, at line 2589 calls
  `primitives.send_push_consume(&mut push, reliability,
  !has_local_callbacks)`. `primitives` is the session's local
  `Face` (installed at `session.rs:944` via
  `runtime.new_primitives(...)`).
* **Hop 4** — `Face::send_push_consume`
  (`zenoh/src/net/routing/dispatcher/face.rs:666-678`) — caller
  stack. Calls `route_data(&self.tables, &self.state, msg,
  reliability, consume)`.
* **Hop 5** — `route_data`
  (`zenoh/src/net/routing/dispatcher/pubsub.rs:232-349`) — caller
  stack. Reads `tables`, resolves prefix, computes `Route` via
  `get_data_route`, iterates each destination `Direction`, calls
  `dst_face.primitives.send_push(msg, reliability)`. For the
  cross-session case `dst_face.primitives` is a `Mux` installed by
  `Gateway::new_transport_unicast`.
* **Hop 6** — `Mux::send_push`
  (`zenoh/src/net/primitives/mux.rs:178-184`) — caller stack.
  Runs egress interceptors, calls `self.handler.schedule(msg)`
  where `self.handler` is `TransportUnicast`.
* **Hop 7** — `TransportUnicastUniversal::schedule`
  (`io/zenoh-transport/src/unicast/universal/transport.rs:442`) —
  caller stack. Calls `self.internal_schedule(msg)`.
* **Hop 8** — `TransportUnicastUniversal::internal_schedule`
  (`io/zenoh-transport/src/unicast/universal/tx.rs:110-204`) —
  caller stack. Picks the best-reliability link, at tx.rs:196
  calls `pipeline.push_network_message(msg)` — sync.
* **Hop 9** — `TransmissionPipelineProducer::push_network_message`
  (`io/zenoh-transport/src/common/pipeline.rs:882-937`) — caller
  stack. Grabs `stage_in[idx]` mutex, appends bytes to the current
  batch, notifies `n_out_w` waiters. Returns Ok. **The `put`'s
  `.wait()` returns from here with Ok.**
* **Hop 10 (stranded)** — `write_loop`
  (`io/zenoh-transport/src/unicast/universal/link.rs:293-378`) is
  supposed to be awaiting `pipeline.pull()` inside a
  `tokio::select!`. `pull()` in `common/pipeline.rs:979-1015`
  awaits the notifier that hop 9 flagged. **BUT** this future
  belongs to a task spawned by
  `TransportLinkUnicastUniversal::start_tx` at
  `io/zenoh-transport/src/unicast/universal/link.rs:184`:

    ```rust
    self.task_controller
        .spawn_with_rt(zenoh_runtime::ZRuntime::TX, task);
    ```

  On wasm, `ZRuntime::TX` is a `new_current_thread` runtime with
  no worker thread and no `block_on` ever called on it (see
  `commons/zenoh-runtime/src/lib.rs:111-123`). The task is queued
  in the runtime's `LocalSet`-equivalent and never polled.
  **Result: bytes sit in the pipeline forever;
  `link.send_batch(...)` is never called.**

If the link is priority-capable (TCP/QUIC do, ext/webrtc doesn't),
`tx_task` at link.rs:263 fan-outs per-priority `write_loop`s onto
the same stranded `ZRuntime::TX` — but those nested spawns only
execute if the outer `tx_task` runs, so they're downstream of the
primary stall.

### 2.3 FLOW B — cross-session RX + dispatch

* **Hop 1 (stranded)** — `rx_task` / `read_loop`
  (`io/zenoh-transport/src/unicast/universal/link.rs:380-479`).
  Awaits `link.recv_batch(...)` inside a `tokio::select!`. The
  task was spawned by
  `TransportLinkUnicastUniversal::start_rx` at
  `io/zenoh-transport/src/unicast/universal/link.rs:233`:

    ```rust
    self.task_controller
        .spawn_with_rt(zenoh_runtime::ZRuntime::RX, task);
    ```

  On wasm, `ZRuntime::RX` is a separate `new_current_thread`
  runtime, also never `block_on`'d. **Bytes arriving on the wire
  (WebSocket `onmessage`, WebRTC DataChannel `onmessage` — into an
  mpsc buffer in the WIT-imported link component) are never
  read.**

Once past hop 1, everything else is synchronous on the RX task's
stack:

* **Hop 2** — `transport.read_messages(batch, ...)`
  (`io/zenoh-transport/src/unicast/universal/rx.rs:237`).
* **Hop 3** — `handle_frame` (rx.rs:84) →
  `trigger_callback(callback, msg)` (rx.rs:41).
* **Hop 4** — `RuntimeSession::handle_message`
  (`zenoh/src/net/runtime/mod.rs:1232`) delegates to
  `Arc<DeMux>::handle_message`.
* **Hop 5** — `DeMux::handle_message`
  (`zenoh/src/net/primitives/demux.rs:119-225`). For
  `NetworkBodyMut::Push(m)` at demux.rs:181, calls
  `self.face.send_push(m, reliability)`.
* **Hop 6** — `Face::send_push_consume` →
  `route_data` (pubsub.rs:232). This time src_face is the
  transport-backed face; `route_data` finds the session-local
  subscriber's face, calls its `primitives.send_push`.
* **Hop 7** — `WeakSession::send_push_consume` (session.rs:3282)
  → `SubscriberCallbacks::call` → the subscriber's FIFO
  (`flume::Sender::send`).
* **Hop 8** — the WIT `next-sample` polls the FIFO.

**All of hops 2-8 run on the RX task's stack. Since the RX task
itself is stranded at hop 1, hops 2-8 never execute.**

### 2.4 Subscribe declaration propagation

Session B declares a subscriber for `k`:

* **B-1** — `declare_subscriber_inner`
  (`zenoh/src/api/session.rs:1807-1837`) — caller stack. At
  session.rs:1823 calls `primitives.send_declare(&mut Declare {
  body: DeclareSubscriber { id, wire_expr }, ... })`.
* **B-2** — `Face::send_declare`
  (`face.rs:554-663`) — caller stack. Matches on
  `DeclareBody::DeclareSubscriber` at face.rs:563; calls
  `Face::declare_subscriber` (pubsub.rs:49-82), which registers
  locally AND accumulates propagation entries into `declares`.
  Back at face.rs:573-575 the loop calls `p.send_declare(m)` for
  each entry.
* **B-3** — For the transport-out face, `p` is a `Mux`;
  `Mux::send_declare` (mux.rs:164) calls `self.handler.schedule(msg)`
  — same TX path as hop 6-9 of FLOW A. Enqueues the Declare into
  the same transmission pipeline.
* **B-4 (stranded — SAME AS FLOW A hop 10)** — pipeline drains
  never happens; DeclareSubscriber never reaches the wire.

Session A / router receives (would-work-if-driven):

* **A-1 (stranded — SAME AS FLOW B hop 1)** — the DeclareSubscriber
  batch arrives on the RX link, but the RX loop is not polled.
* **A-2..A-6** — mirror of FLOW B hops 2-6. `DeMux::handle_message`
  at demux.rs:182 dispatches `NetworkBodyMut::Declare(m)` to
  `self.face.send_declare(m)`. On the router this registers the
  subscriber into the HAT's remote-subscriber map and propagates.

**The consequence** is subtle and important: even if we drove TX
on Session A alone, Session A's `route_data` at pubsub.rs:283
checks `if !route.is_empty()`. Session A's routing table has zero
entries for `k` until it has RECEIVED Session B's Declare. So even
"TX-only" doesn't unblock cross-session pub/sub. **We must drive
both TX and RX simultaneously.**

### 2.5 Summary of the five stranded spawn sites

For cross-session pub/sub between a wasm session and any other
Zenoh peer (native router or another wasm session), these five
spawn sites are the entire wasm sample-drop budget:

| # | File:line | Runtime | Task |
|---|---|---|---|
| 1 | `io/zenoh-transport/src/unicast/universal/link.rs:184` | TX | `tx_task` / `write_loop` |
| 2 | `io/zenoh-transport/src/unicast/universal/link.rs:263` | TX | per-priority `write_loop` (priority-only, e.g. TCP/QUIC) |
| 3 | `io/zenoh-transport/src/unicast/universal/link.rs:233` | RX | `rx_task` / `read_loop` |
| 4 | `io/zenoh-transport/src/unicast/universal/link.rs:407` | RX | per-priority `read_loop` (priority-only) |
| 5 | `io/zenoh-transport/src/manager.rs:557` | Net | `new_unicast_link_receiver` accept-fanout loop |

Sites 2 and 4 nest inside the parents (1) and (3) — they only
matter if we drive TX/RX and the link is priority-capable. Site 5
is worked around for wasm accept by patch 0021's
`accept_external_endpoints` (inline call to `accept_link` at
manager.rs:1050-1116) and is not on the client-mode initiator hot
path.

**Sites 1 and 3 are the entire budget.** Fixing exactly these
two spawn sites — either by driving `ZRuntime::TX` and
`ZRuntime::RX`, or by rerouting the spawns to a runtime that is
driven — unblocks cross-session pub/sub end-to-end.

---

## 3. ZRuntime split — the table

`commons/zenoh-runtime/src/lib.rs:141-168` declares:

```rust
pub enum ZRuntime {
    Application,  // renamed "app"; default worker_threads=1
    Acceptor,     // renamed "acc"; default worker_threads=1
    TX,           // renamed "tx";  default worker_threads=1
    RX,           // renamed "rx";  default worker_threads=2
    Net,          // renamed "net"; default worker_threads=1
}
```

On native, each variant is a full `tokio::runtime::Builder::new_multi_thread()`
with its own worker pool, its own IO driver, and its own time
driver (`commons/zenoh-runtime/src/lib.rs:66-82`).

On wasm-wasip2, each variant is
`tokio::runtime::Builder::new_current_thread().enable_time().build()`
— **still a separate runtime per variant**, but each has no
worker thread and no I/O driver (only time). Nothing calls
`block_on` on any of them from wasm code paths.

On wasm-unknown (browser), same as wasip2 minus `enable_time()`.

### 3.1 Task categories per ZRuntime

| ZRuntime | Task categories | Long-running loops? | Native driver | Wasm driver today |
|---|---|---|---|---|
| **Application** | `ResolveFuture::wait()`'s `block_in_place` (`commons/zenoh-core/src/lib.rs:173`); `SyncGroup::wait` (`zenoh/src/api/cancellation.rs:76`); native SHM provider bootstrap (`io/zenoh-transport/src/shm.rs:88`); zenoh-ext `PublicationCache` loop (`zenoh-ext/src/publication_cache.rs:252`) | Only `PublicationCache` (extension only) | Multi-thread pool | `block_in_place` == `block_on` (patch 0001). Never `spawn`'d to on the base pub/sub hot path. |
| **Acceptor** | Every native link listener's per-protocol `accept()` loop (`io/zenoh-link-commons/src/listener.rs:86`, `io/zenoh-links/{tcp,tls,quic,ws,unixpipe,unixsock,vsock,serial}/src/unicast.rs:*`); native accept-link handshake spawn (`io/zenoh-transport/src/unicast/manager.rs:985`); native scouting UDP receive loop (`zenoh/src/api/scouting.rs:181`) | Yes — listener loops | Multi-thread pool | **Bypassed** — patch 0021 inlines `accept_link` via `accept_external_endpoints` at manager.rs:1050. Native listener protocols aren't compiled on wasm. |
| **TX** | Per-link `tx_task` / `write_loop` (`link.rs:184`, `:263`); lowlatency keepalive (`lowlatency/link.rs:144`); multicast TX (`multicast/link.rs:330`); lowlatency inline `send()` (`lowlatency/link.rs:99`) | **Yes — per-link write loop.** Site 1 & 2 of §2.5. | Multi-thread pool | **NOT driven.** Task queued, never polled. |
| **RX** | Per-link `rx_task` / `read_loop` (`link.rs:233`, `:407`); lowlatency RX (`lowlatency/link.rs:199`); multicast RX (`multicast/link.rs:365`); error-path `del_link` fire-and-forget from RX task; over-pressure `close_transport` (`tx.rs:86`) | **Yes — per-link read loop.** Site 3 & 4 of §2.5. | Multi-thread pool (default 2 workers) | **NOT driven.** Task queued, never polled. |
| **Net** | Manager's central `new_unicast_link_receiver` accept-fanout loop (`manager.rs:557`); `Runtime::spawn` (default target — see `runtime/mod.rs:475-482`); router `TreesComputationWorker` (`hat/router/mod.rs:77`); query-timeout `tokio::time::sleep`s (`session.rs:2736,:2872`); interest-cleanup timeouts (`dispatcher/interests.rs:157`); router-face query cleanup (`dispatcher/queries.rs:457`); TX task error `del_link` (`link.rs:179`); RX handle-close `del_link` (`rx.rs:73`); background close (`builders/close.rs:169`); admin-space plugins loop (`adminspace.rs:237`); liveliness history callback replay (`session.rs:2116`); matching-status change callbacks (`session.rs:2288`) | Yes — manager listener + tree-worker (router only) | Multi-thread pool | **NOT driven** for the listener loop and for `Runtime::spawn`-based work. Router-only work isn't on wasm. Timeouts don't fire — but wasm cross-session pub/sub doesn't require them. |

### 3.2 Which runtime does the local-echo path use?

None. Local-echo is fully synchronous — see §2.1. No ZRuntime
spawn is hit.

### 3.3 Which runtime hosts "real" declaration/routing loops?

The router's tree-computation loop (`hat/router/mod.rs:77`) is on
`ZRuntime::Net` — but that's router-only and wasm cannot be a
router (patch 0011 forces `start_router` to bail).

For **client and peer mode**, declaration propagation goes through
the **same TX/RX per-link loops** as sample data (see §2.4). There
is no separate "declaration runtime" — declarations ARE data on
the same pipeline.

Query timeouts (`session.rs:2736`, `:2872`) and interest cleanup
(`dispatcher/interests.rs:157`) spawn on `ZRuntime::Net`; those
never fire on wasm today (the runtime isn't driven), but the base
get/reply path works because replies flow through the caller-driven
callback on the querier's FIFO (which is drained by the WIT
`next-reply` export).

### 3.4 Which runtime hosts transport TX/RX per link?

Precisely: `ZRuntime::TX` and `ZRuntime::RX`, one task per link
per direction, spawned via
`task_controller.spawn_with_rt(ZRuntime::TX, task)` at link.rs:184
and `task_controller.spawn_with_rt(ZRuntime::RX, task)` at
link.rs:233 (with per-priority nested variants at :263 and :407).

The task_controller here belongs to the
`TransportLinkUnicastUniversal` instance — one per open link.

---

## 4. Why the split exists at all

Historical context: upstream Zenoh PR
[#893 "Improve `ZRuntime`"](https://github.com/eclipse-zenoh/zenoh/pull/893)
merged as commit `0283aaae4` introduced the "one worker per
ZRuntime by default" configuration. The commit body confirms the
split was NOT introduced for parallelism (each variant defaults to
`worker_threads = 1`) but for **isolation** and **deadlock
avoidance**. The RX runtime defaults to 2 workers, everyone else
to 1 — the extra worker on RX absorbs occasional receive-side
bursts without blocking control-plane work.

Concrete evidence of the deadlock rationale, embedded in the
codebase itself:

* `io/zenoh-transport/src/unicast/universal/link.rs:213-215`:
    ```rust
    // WARN: Must be spawned on RX
    ```
* `io/zenoh-transport/src/unicast/universal/link.rs:223-225`:
    ```rust
    // // WARN: This ZRuntime blocks
    // zenoh_runtime::ZRuntime::Net
    //     .spawn(async move { transport.del_link((&rx.link).into()).await });
    ```
* `io/zenoh-transport/src/unicast/universal/link.rs:231`:
    ```rust
    // WARN: If this is on ZRuntime::TX, a deadlock would occur.
    self.task_controller
        .spawn_with_rt(zenoh_runtime::ZRuntime::RX, task);
    ```

The specific deadlock: TX write_loop `.await`s
`link.send_batch(...)` (a wire-level socket write). If the link
peer's TCP receive window is full, `send_batch` blocks the task
mid-send. On a single-worker runtime that also hosts the RX loop,
the RX task cannot drain the peer's ACK-window opening, so
`send_batch` never completes. Splitting TX and RX onto separate
runtimes with independent workers breaks the deadlock — the RX
loop continues to drain wire bytes even while TX is blocked in
its own socket write.

The `del_link` spawn's `WARN: This ZRuntime blocks` comment on
Net refers to a subtly different concern: `del_link` internally
awaits transport-wide teardown, which itself joins on both the TX
and RX tasks. Doing that from within one of those tasks (or from
Net, if Net contends with the transport mutex) would self-deadlock.
Both the TX-error and RX-error branches spawn `del_link` on the
**opposite** runtime from the one they're running on
(TX-error → Net, RX-error → RX itself but with `del_link` awaiting
completion — the comment at link.rs:213-215 emphasises this must
stay on RX to preserve the ordering invariant).

**Application** vs. **Net** vs. **Acceptor** — why three
control-plane runtimes? PR #893 was about tokio-porting, not
about a semantic redesign. Reading the assignment history:

* **Application** is where the public API's `.wait()` blocks
  (`commons/zenoh-core/src/lib.rs:173`). Isolating it means a slow
  routing callback cannot starve API back-pressure signaling.
* **Net** is `Runtime::spawn`'s default target (`runtime/mod.rs:475`)
  — the "system-level" runtime for background work owned by the
  session (query timeouts, plugin loops, orchestrator loops, admin
  space).
* **Acceptor** is for per-listener `accept()` loops. Isolating it
  from Net means a torrent of new incoming connections cannot
  starve query-timeout handlers or admin RPCs.

The environment variable `ZENOH_RUNTIME` (parsed at startup) lets
users **hand over** any ZRuntime to any other; `commons/zenoh-runtime/src/lib.rs:132-138`
gives an example: `ZENOH_RUNTIME='(rx: (handover: app), acc:
(handover: app), app: (worker_threads: 2), tx: (max_blocking_threads:
1))'`. This is a documented, supported deployment configuration —
using it doesn't fork zenoh. Handover works by having
`ZRuntimePool::get` (line 258-275) look up the requested variant's
`RuntimeParam.handover` field and return the pointed-to runtime's
handle instead of the requested one's.

### 4.1 What breaks if you merge them naïvely on native

**TX+RX on the same single-worker runtime**: exactly the deadlock
the WARN comments guard against. If the runtime has ≥ 2 workers,
the deadlock class evaporates because RX can run on worker 2 while
TX blocks on worker 1's socket write. On multi-worker runtimes,
splitting is a performance optimization (avoid worker cache
thrash between long TX and long RX tasks) rather than a
correctness constraint. This is why upstream ships a
1-worker-per-runtime default AND allows env-var handover — the
split is soft on native.

**Application + Net merge**: two `.wait()`s could block each
other. Mitigated by workers ≥ 2. Same story.

**Acceptor + Net merge**: on native, a router accepting a large
burst of incoming links could starve the periodic tree-computation
task. Real concern only for router deployments; wasm-hosted
routers don't exist.

### 4.2 On wasm, is the deadlock class still a concern?

**No, and the reasoning is the crux of Option A.**

The upstream deadlock class assumes preemption between tasks —
i.e., that TX can be blocked mid-socket-write while RX makes
progress on a *separate thread*. On wasm all ZRuntimes are
single-threaded (`new_current_thread`). There is no preemption
between tasks. Whichever task the runtime is currently polling
runs until it hits an `await` that returns `Pending`. If TX awaits
`send_batch` which is `Pending`, the runtime moves on to the next
ready task — including RX — and comes back to TX when TX's future
wakes up. On a single-threaded runtime, splitting into two
separate single-threaded runtimes does not add any preemption
benefit that a single runtime doesn't already have.

The catch: it only helps if there is **one runtime driving both
loops**. Two separate `new_current_thread` runtimes, each never
`block_on`'d, help nobody.

The `ZENOH_RUNTIME='(tx: (handover: app), rx: (handover: app),
net: (handover: app), acc: (handover: app))'` config would
consolidate all four onto Application. **This is precisely the
built-in escape hatch that Option A leverages** — no upstream
semantic change required, just a wasm-side cfg default.

---

## 5. Options A-E characterized

### Option A — Merge all ZRuntimes into one on wasm; drive it from WIT exports

**Approach.** Two changes:

1. In `commons/zenoh-runtime/src/lib.rs`, add a
   `#[cfg(target_family = "wasm")]` initialization path that
   installs `handover: Some(Application)` for every non-Application
   variant. Reuses the existing `handover` mechanism at
   `commons/zenoh-runtime/src/lib.rs:52, 262`.
2. In `crates/zenoh-wasm-session-component/src/lib.rs`, replace
   every `futures_executor::block_on(fut)` in a WIT export with
   `zenoh_runtime::ZRuntime::Application.block_on(fut)`. There are
   6 such call sites today (put, subscribe, declare_queryable,
   get, close, reply). On a `current_thread` tokio runtime,
   `Handle::block_on(fut)` polls `fut` **and all queued tasks on
   the runtime** until `fut` returns `Ready`. Since all TX/RX/Net
   tasks now handover to Application, they get poll time whenever
   any WIT export is running.

**LOC estimate.** Small (~80-150). ZRuntime cfg-split ~20 LOC.
Session-component `block_on` replacement ~30 LOC. Plus a wasm
integration test (~50-100 LOC). No changes to link/transport/routing
code.

**Native performance impact.** Zero. Both changes are
`#[cfg(target_family = "wasm")]`-gated.

**Native semantic risk.** None. Both changes are compile-time
gated to wasm. The `handover` mechanism itself is upstream-supported
public API (documented in ZRuntime's rustdoc at lines 126-140).

**Wasm correctness properties.**

* Fixes cross-session put + subscribe: yes. When a WIT export
  calls `put`, `Application.block_on(put_future)` polls put (which
  resolves in one hop — see §2.2) then continues polling because
  the outer future is a synthetic wrapper that yields several
  times to drain queued tasks (see below). Or, alternatively,
  the outer future is exactly `put_future` and returns Ready
  immediately; the TX drain then happens on the *next* WIT
  export call. Both variants converge to correct end-state.
* Fixes wasm-peer ↔ wasm-peer: yes. Both peers drive their own
  Application runtime on every WIT export call. Sample and
  declaration propagation flow through the shared runtime
  between drains.
* Fixes queryable/get across sessions: yes, same mechanism.

**The one gotcha: draining after the primary future completes.**
For put/declare, the primary future is `Ready` in one poll — so
`Application.block_on(ready)` might not give TX any yield time.
Two possible mitigations:
* **Explicit drain**: wrap each WIT export's inner future in
  `async { let out = fut.await; for _ in 0..N { tokio::task::
  yield_now().await; } out }` to force the runtime to poll queued
  tasks. `N=16` or similar; tuned empirically.
* **Combined pump future**: `async {
  tokio::pin!(fut, drain_forever); tokio::select! { biased; r = fut
  => r, _ = drain_forever => unreachable!() } }` where
  `drain_forever` is `loop { yield_now().await }`. Runs
  concurrently, yields between polls.

For subscription-poll (`next-sample`) the drain is even more
natural: `next-sample` is called repeatedly by the caller, so each
call polls TX/RX task queue plus the FIFO. The pattern is a
poll-loop driven from the application layer.

**Upstream drift.** Minimal. The `handover` change lives in the
existing wasm-cfg branch of `commons/zenoh-runtime`. The
session-component change lives entirely in the tegmentum crate
(not in upstream). Zero upstream API surface changes. Any future
upstream ZRuntime redesign (adding/removing variants) needs the
wasm cfg branch to handle the new variant — a small tax.

**Failure modes.**
* If a spawned task on Application never awaits anything Pending
  (busy loop), `block_on(put_future)` polls `put_future` once
  (Ready), returns immediately, and the busy-looping task never
  gets time. Not observed in Zenoh — every task's inner loop
  awaits an mpsc, channel, socket read, or timer.
* If the inner future does `Handle::block_on(fut)` again on the
  same Application runtime, panic: "Cannot start a runtime from
  within a runtime". Patch 0016 has largely eliminated these on
  the wasm-reachable paths, but this must be re-audited when
  Option A lands (see §7 unknown 3).

### Option B — Pump Net from every WIT export body

**Approach.** Keep the ZRuntime enum unchanged (still 5
independent runtimes on wasm). Before each WIT export returns,
add a wasm-only hook that enters each of `ZRuntime::TX`,
`ZRuntime::RX`, `ZRuntime::Net`, `ZRuntime::Acceptor` and does a
`block_on(async { yield_now().await })` on each. Every WIT call
becomes an implicit "pump all runtimes."

**LOC estimate.** Small (~50-100). All in the session-component,
plus a helper.

**Native performance impact.** Zero (wasm-only hook).

**Native semantic risk.** None (wasm-only).

**Wasm correctness properties.**
* Fixes cross-session pub/sub, wasm-peer ↔ wasm-peer, query/reply.
* The pump is bounded — one yield per runtime per WIT call. A
  large batch of pending samples might need multiple WIT calls
  to fully drain.

**Upstream drift.** Zero.

**Failure modes vs. Option A.**
* Each `block_on(yield_now())` enters and leaves the runtime.
  Entering costs several thread-local writes. Doing this on every
  WIT call, on every runtime, is small but non-zero overhead.
* The four `block_on` calls are sequential — TX pump can't
  overlap with RX pump. Not a correctness issue.
* Because the ZRuntimes remain independent, each still holds its
  own scheduler state, its own mpsc queues, etc. Option A shares
  those; Option B leaves the sharding.
* **Same nested-block_on hazard** as Option A: if the inner
  future does `Handle::block_on` on TX / RX / Net while the
  outer `block_on` is polling it, panic.

Fundamentally, Option B is Option A minus the handover — same
mechanics, more code, worse ergonomics.

### Option C — WIT-imported timer to drive Net from host

**Approach.** Add a WIT interface `zenoh:host/scheduler` with a
`tick()` function. The host schedules `tick()` calls
(`setInterval(_, 10)` in browsers; `setTimeout` recursion in
Node/Deno; `wasi:clocks/monotonic-clock` + `wasi:io/poll` in
wasip2 hosts). Each `tick()` enters `ZRuntime::TX` and
`ZRuntime::RX` (and Net if not handed over) with a
`block_on(yield_now())` pump.

**LOC estimate.** Medium (200-400). New WIT interface, session
component `tick` export, host-side wiring in
`crates/zenoh-wasm-npm-package/` (browser + Node + Deno), Cargo
config, etc.

**Native performance impact.** Zero.

**Native semantic risk.** None.

**Wasm correctness properties.**
* Fixes cross-session pub/sub and wasm-peer ↔ wasm-peer.
* Also drives progress when the application code is idle (not
  actively calling WIT exports). This is a real advantage over
  Options A and B — a wasm subscriber with no active `next-sample`
  loop can still receive samples in the background because
  `tick()` runs continuously.
* However, the wasm session already has a subscription-poll
  pattern (`next-sample`) at the app layer, so background progress
  is only useful if `next-sample` isn't being called. In
  practice, apps DO poll `next-sample` regularly (that's how they
  get samples), so Options A and B cover the same use cases.
* Timer resolution: `setInterval` in browsers is clamped to 4ms
  minimum, longer under background-tab throttling. Sub-4ms
  latency requirements would need a more aggressive strategy.

**Upstream drift.** Zero (only guest changes; but a substantial
guest-side change).

**Failure modes.**
* Adds a lifetime concern: `tick()` and a WIT put/subscribe call
  race on the same tokio runtime. Tokio's `block_on` is
  reentrant-hostile — if `tick()` is in `block_on` when the JS
  event loop is preempted to another WIT-export call, we hit a
  runtime-already-active panic. Would need atomic reentrancy
  guards in the guest.
* More surface, more integration complexity, more places for
  drift between browser / Node / Deno hosts.
* Also has the nested-block_on hazard as Options A and B.

### Option D — Spawn declaration/routing loops on Application ZRuntime for wasm

**Approach.** Cfg-split the five stranded spawn sites (§2.5) to
target `ZRuntime::Application` on wasm and their current runtime
on native. Application is aliased by patch 0001 to a
`new_current_thread` runtime on wasm — same shape as TX/RX/Net.
Now driving Application from the WIT export (e.g. by using
`Application.block_on` in place of `futures_executor::block_on`)
drives the loops.

**LOC estimate.** Medium (~200-300). Five spawn sites, each cfg-
split with 5-10 lines of rationale. Plus the same WIT-export
`block_on` change as Option A.

**Native performance impact.** Zero (all changes cfg-gated to wasm).

**Native semantic risk.** None (cfg-gated) — but Option D has a
larger surface than Option A, so the patch-drift-with-upstream
risk is higher on future Zenoh releases. Every upstream change to
link.rs or manager.rs's spawn machinery needs the wasm cfg branch
re-audited.

**Wasm correctness properties.** Identical to Option A. Fixes
cross-session pub/sub, wasm-peer ↔ wasm-peer, query/reply.

**Upstream drift.** Higher than Option A. Five spawn sites in
core transport code become carrying-patched. Zenoh 1.10.x
refactors of transport internals are more likely to conflict.

**Comparison with Option A.** Option A achieves the same end-
state (all long-running tasks share one runtime) using a built-in
mechanism (`handover`) instead of five cfg-splits. **Option A is
strictly less invasive than Option D**, unless we discover a
concrete reason to keep some spawn onto TX/RX (for example,
some hypothetical future where wasm supports multi-thread and
we want native-like isolation — very speculative).

### Option E — WASI Preview 3 / JSPI native-async

**Approach.** Two sub-flavors:

**E.1 — wasi:io/poll from the runtime driver.** wasip2's
`wasi:io/poll` interface provides `Pollable` handles and
`poll(list<pollable>) -> list<u32>` — a `select`-like primitive
for waiting on multiple pending WIT-imported operations. The
tokio wasm runtime doesn't currently integrate with this; a
custom wasi-poll-based executor could replace tokio entirely on
wasm and drive all queued tasks continuously without needing
per-WIT-call pumping.

**E.2 — WASI Preview 3 / WIT 0.3 native async.** WIT 0.3
introduces `future<T>` and `stream<T>` as first-class types with
canonical ABI async support. `wasm-tools component wit` on the
tegmentum crate would grow `stream<sample>` / `future<sample>`
types in place of the poll-based `next-sample: func() ->
option<sample>`. The runtime driver becomes an implicit part of
the ABI; no WIT-export block_on wrapping needed. Requires
cargo-component / wit-bindgen to support async exports (partially
landed as of late 2025, still evolving).

**LOC estimate.** Large (>500). E.1 needs a new wasm-only tokio
runtime shim or a full tokio-alternative. E.2 needs Preview 3
adoption across the whole zenoh-wasm stack + a rewrite of every
WIT export + host-side (jco / node) support upgrade.

**Native performance impact.** Zero (wasm-only change).

**Native semantic risk.** None (wasm-only), BUT dependency risk:
Preview 3 adoption timeline is 2026+; wasi-poll executor pattern
would fork from mainline tokio on wasm.

**Wasm correctness properties.** Fixes everything, more
elegantly, and unlocks additional patterns (streams, cancellation,
concurrent WIT exports).

**Upstream drift.** Depends on how the executor shim is layered.
If it replaces tokio for zenoh-runtime on wasm, drift with any
future Zenoh upgrade is high (Zenoh code is written against tokio).

**Failure modes vs. A/D.**
* Preview 3 timeline is uncertain. cargo-component's async story
  is still stabilizing. Placing M11 on the E.2 path is a bet on
  external timelines outside the project's control.
* E.1's wasi-poll executor would need to reproduce enough of
  tokio's API surface that Zenoh code compiles unchanged. That
  is substantial engineering — hundreds of API points.

E is the "right long-term architecture" once WASI Preview 3 lands
and cargo-component's async story matures. It is **the wrong 
short-term choice** for M11 because the cost/timeline dwarfs the
value delivered.

### 5.1 Options summary table

| Option | LOC | Native perf | Native risk | Fixes X-session? | Fixes P2P? | Upstream drift |
|---|---|---|---|---|---|---|
| A (merge + WIT-export drive) | 80-150 | 0 | 0 | Yes | Yes | Minimal |
| B (pump Net from WIT exports) | 50-100 | 0 | 0 | Yes | Yes | Zero |
| C (WIT-timer drives Net) | 200-400 | 0 | 0 | Yes | Yes | Zero (guest-only) |
| D (cfg-split spawns to App) | 200-300 | 0 | 0 | Yes | Yes | Medium |
| E (WASI P3 / JSPI native async) | >500 | 0 | 0 | Yes+ | Yes+ | High or fork |

---

## 6. Recommendation

**Option A** — merge all ZRuntimes on wasm to Application via
built-in `handover`, then drive Application from WIT-export
bodies by swapping `futures_executor::block_on` for
`Application.block_on`.

### 6.1 Rationale

* **Smallest LOC surface** of any fix that works. Two cfg-gated
  changes: ~20 LOC in `commons/zenoh-runtime`, ~30 LOC in the
  session component, plus tests.
* **Zero native impact.** Both changes are wasm-cfg-only. The
  `handover` mechanism is upstream-supported public API — using
  it doesn't fork Zenoh.
* **Fixes the entire failure class in one shot.** Both TX and
  RX loops get driven by the same mechanism. Declaration
  propagation works because it goes through the same TX/RX loops.
  Query timeouts still don't fire (Net-scheduled sleep tasks)
  but the base query/reply path works because replies flow via
  the FIFO which is drained by the WIT `next-reply` poll.
* **Leverages existing patch discipline.** Patches 0001, 0016,
  0017, 0018, 0020 have already been building the wasm-cfg-split
  vocabulary in `commons/zenoh-runtime` and elsewhere. Option A
  extends that same pattern one hop.
* **Minimal upstream drift.** Only touches
  `commons/zenoh-runtime/src/lib.rs` (already a
  substantially-patched file) and the tegmentum session
  component (not upstream at all). Future Zenoh 1.10+ refactors
  of transport internals don't affect Option A's surface.

### 6.2 Comparison with runner-up (Option D)

Option D achieves an identical wasm end-state (all long-running
tasks share one runtime) but does so by cfg-splitting five spawn
sites in upstream transport code. Every one of those five
splits is code that must be re-audited on every Zenoh version
bump. Option A does one cfg-split on the ZRuntime pool init;
all downstream code paths are unchanged. **A is strictly less
invasive than D for the same functional outcome.**

The only scenario where D would beat A is a hypothetical future
where wasm gains multi-thread support (via `wasi-threads` or
similar) and we want to preserve upstream's per-loop worker
isolation. That scenario is speculative; if it materializes, D
can be adopted then, and A's changes can be undone by removing
the `handover` cfg-gate. A does not close the door on D — it's
strictly a smaller step in the same direction.

### 6.3 Comparison with Option E (WASI Preview 3)

E is the correct long-term architecture. Once Preview 3 and
cargo-component async are stable, migrating from Option A to E.2
is a well-defined path: replace WIT `option<sample>` polling
with WIT `stream<sample>`, drop the `Application.block_on`
wrapper in favor of the ABI's own driver. E can absorb A's
work when it happens. A is the "get it working today" step; E
is the "get it elegant tomorrow" step. Both are compatible.

### 6.4 Comparison with Option C (WIT-timer drive)

C is more code, more integration complexity, more host surfaces,
for the same functional outcome as A. Its one real advantage —
driving progress when no WIT export is active — matters only for
apps that don't poll for samples. In practice all apps that
consume samples poll `next-sample`; C's advantage is theoretical.
Not worth 3-4x LOC.

---

## 7. Follow-up unknowns

These questions the investigation could not close without either
prototype code or upstream conversation:

1. **How many `yield_now().await`s to drive TX+RX per WIT call?**
   `Application.block_on(put_future)` polls put's future (Ready
   in one poll — see §2.2) and returns immediately unless the
   future explicitly yields to the runtime. To give the TX
   task's `write_loop` a chance to drain the pipeline, we need
   to add N `yield_now().await`s after the primary future
   resolves. What's the right N? Empirically determinable but
   this is a per-WIT-call latency vs. throughput trade-off that
   needs measurement. Might be zero for `next-sample` (called
   repeatedly by the app) and higher for `put` / `subscribe` /
   `close`. **Blocked on prototype.**

2. **Does `Application.block_on(fut)` from a WIT export re-enter
   any Zenoh internal `Handle::block_on`?** Patches 0016/0020
   eliminated the known nested-block_on hazards on wasm-reachable
   paths. But Option A changes the outer executor from
   `futures_executor::block_on` (no tokio context) to
   `Handle::block_on` (establishes tokio context) — this changes
   the surface. Every upstream code path that awaits `.wait()`
   or `.block_in_place(...)` needs re-audit under the new outer
   executor. Concrete audit target: grep every
   `block_in_place`, `block_on`, `spawn_blocking`, and
   `spawn_with_rt` on wasm-reachable paths, verify none of them
   re-enter the same runtime. **Blocked on audit.**

3. **Does the `ZRuntime.enter()` guard used by patch 0020 for
   `close-async` still work with Option A?** Patch 0020 enters
   Application to satisfy `tokio::time::timeout`'s Handle
   requirement. Under Option A that guard becomes redundant
   (Application IS the outer runtime). Simplification, but
   verify.

4. **Do priority-capable links (TCP/QUIC) work correctly under
   Option A?** The per-priority per-link write_loop / read_loop
   fanout at link.rs:263 and :407 nests spawns inside the parent
   `tx_task` / `rx_task`. With all ZRuntimes handed over to
   Application, the nested spawns go to Application too — but
   they nest inside an already-polling task. On tokio's
   current_thread runtime, `spawn` inside a task is fine
   (goes on the runtime's task queue), but `join_all(...)` on
   nested spawns may interact oddly with the outer WIT export's
   `block_on`. The `ext/webrtc` link used by browser sessions
   does not support priorities, so this only matters for
   TCP/QUIC over wasi-preview2 (which is a real target — the
   wasip2 build in `crates/zenoh-wasm-session-component/`
   supports it). **Needs prototype verification on a
   priority-capable link.**

5. **What about `Runtime::spawn`'s callers?** `runtime/mod.rs:475`
   makes `ZRuntime::Net` the default spawn target. If some
   callsite spawns work and then awaits its `JoinHandle`, and
   the awaited task itself performs work that must complete
   before the caller returns, Option A handles it (Application
   is driven). But if a callsite fires-and-forgets a
   long-running task and returns to the WIT boundary
   immediately, the fire-and-forgotten task only runs during
   subsequent WIT calls. This might be user-visible for query
   timeouts (session.rs:2736) — a session.get() with a 5s
   timeout would only fire the timeout on the next WIT call
   after the 5s elapsed. Not a correctness break (the timeout
   still fires eventually) but a UX quirk to document.

6. **`ZRuntime::Application`'s default 1 worker on native vs. 1
   thread on wasm — merging TX/RX onto Application on native
   would create the exact deadlock class §4 describes.** But
   Option A only handovers on wasm. This means the wasm cfg
   branch of `commons/zenoh-runtime/src/lib.rs` needs a wasm-only
   `RuntimeParam::handover` default overrides for TX/RX/Net/
   Acceptor → Application. The env var `ZENOH_RUNTIME` should
   still be honored (someone might want to override). Careful
   layering — precedence: env var > wasm default > native
   default. **Design detail, resolvable at implementation.**

7. **Does the current `PublicationCache` extension (zenoh-ext)
   work correctly under Option A?** publication_cache.rs:252
   spawns a `TerminatableTask` onto `ZRuntime::Application`
   directly. With handover, TX/RX also land there. The cache
   loop is `async { loop { … } }` — it needs the runtime to be
   driven, which Option A provides. But interaction with the
   nested-block_on gate (question 2) needs verification if a
   wasm session ever declares an `AdvancedPublisher`. Not on
   the base pub/sub path. Low priority, but flag.

8. **Cost of `block_on` per WIT call.** `futures_executor::
   block_on` is a minimal executor — one poll of the outer
   future plus a park loop. `Handle::block_on` on tokio
   current_thread does more work — sets up thread-local state,
   drives the time driver, drives queued tasks. Per-call
   overhead is measurable but likely negligible for real
   workloads. **Wants a microbenchmark to establish the
   baseline.**

9. **`ZRUNTIME_INDEX` on wasm.** `commons/zenoh-runtime/src/lib.rs:232`
   maintains a per-variant counter for thread naming. On wasm
   with all handovers, four of the five entries would be dead.
   Cosmetic, but the wasm cfg branch should probably skip
   `ZRUNTIME_INDEX` allocation for handed-over variants. Very
   low-priority polish.

10. **Timing tests.** Right now zero e2e tests exercise
    cross-session pub/sub. M9 documented this. M11 must ship
    such tests alongside the fix (see §8). Enumerate specific
    tests to write: `native-pub → wasm-sub`, `wasm-pub →
    native-sub`, `wasm-pub → wasm-sub (via router)`, `wasm-pub
    → wasm-sub (P2P via WebRTC)`, all four with `session.get`
    variants too.

---

## 8. Milestone plan sketch for M11 (implementation of Option A)

The M11 implementation-agent inherits this document and delivers
a wasm-cross-session-pub/sub-working state end-to-end. Suggested
patch numbering: `0022-zenoh-runtime-wasm-handover.patch`,
`0023-…`.

### 8.1 Prerequisites (before writing any code)

1. Read this document end-to-end.
2. Read `patches/0001-zenoh-runtime-wasm-featureset.patch` and
   `commons/zenoh-runtime/src/lib.rs` current state — understand
   the existing wasm cfg-split.
3. Read `crates/zenoh-wasm-session-component/src/lib.rs`
   header block (`// # Nested Handle::block_on avoidance`) and
   session.rs's `close-async` implementation for the historical
   rationale of `futures_executor::block_on`.
4. Confirm submodule + patches state:
   ```sh
   git submodule update --init --recursive upstream/zenoh
   git -C upstream/zenoh describe --tags   # 1.9.0
   for p in patches/00*.patch; do
       git -C upstream/zenoh apply --check "$p" 2>/dev/null \
           && git -C upstream/zenoh apply "$p"
   done
   ```

### 8.2 Deliverables

**Patch 0022 — zenoh-runtime wasm-handover default.**

Add wasm-only defaults so `ZRUNTIME_POOL::get` for TX / RX / Net /
Acceptor resolves to Application unless the env var overrides.
Cleanest implementation: in `RuntimeParam::Default` cfg-splits on
wasm, set `handover: Some(ZRuntime::Application)` on the four
non-Application variants. Even cleaner: implement wasm-cfg via
the derived `RegisterParam` macro's per-variant `#[param(...)]`
attribute (see enum declaration at
`commons/zenoh-runtime/src/lib.rs:141-168`) — but that requires
the macro to accept cfg-conditional attribute values. If the
macro doesn't support it, implement handover in the
`ZRuntimePool::get` method's wasm branch: hard-code the return
of Application's Handle for TX/RX/Net/Acceptor on wasm, unless
the requested variant's `RuntimeParam.handover` is `Some(_)` (env
var precedence). ~20-40 LOC.

Verify:
* `cargo check --manifest-path upstream/zenoh/Cargo.toml
  --target wasm32-wasip2 -p zenoh --no-default-features --features
  link-memory`.
* Native `cargo check --workspace` remains green (this change
  should be a no-op on native).

**Patch (or session-component change) — swap block_on.**

In `crates/zenoh-wasm-session-component/src/lib.rs`, replace
`use futures_executor::block_on;` and each use site with either:

* Direct: `zenoh_runtime::ZRuntime::Application.block_on(fut)`.
* Wrapper helper `fn drive<F: Future>(f: F) -> F::Output { ... }`
  that also does N post-yields — the yields are inside the
  `block_on`'d async block, not outside. Encapsulates the drain
  policy in one place.

Add the drain policy: wrap the primary future in
```rust
Application.block_on(async {
    let out = fut.await;
    for _ in 0..YIELDS { tokio::task::yield_now().await; }
    out
})
```
where `YIELDS` is a compile-time constant. Start at 32; tune
empirically against a working cross-session test.

For `next-sample` / `next-query` / `next-reply` (the poll
methods), the yield pattern may be excessive — the caller polls
these repeatedly so background drain time compounds. Two
sub-options: (a) skip the yield loop entirely for poll methods,
(b) shorter yield loop (8 or fewer). Investigate.

Update the module-level doc comment in
`crates/zenoh-wasm-session-component/src/lib.rs` to reflect the
new invariant. Preserve the historical `futures_executor::block_on`
rationale comment as a "what changed and why" record.

**Cross-session e2e tests.**

Add tests (in an appropriate `scripts/` bash reproducer +
supporting harness code):

* `scripts/m11-cross-session-pub-sub-e2e.sh`: launches native
  zenohd, then two wasm sessions in the same wasip2 host (or
  two Node processes if that's cheaper); Session A puts,
  Session B subscribes; assert Session B receives Session A's
  puts.
* Extend `scripts/m9-webrtc-session-e2e.sh` with a
  `?assert=roundtrip` mode (already partially wired per patch
  0021 doc §3) so wasm-peer ↔ wasm-peer roundtrip is asserted.

**Documentation.**

* `docs/milestone-11-net-zruntime-drive.md` documenting the
  implementation, referencing this design record.
* Update `docs/milestone-9-demo-app.md` §"Retrospective" to note
  friction #1 is resolved by M11.

### 8.3 Non-goals

* Query timeouts firing on wasm. (`session.rs:2736` and `:2872`
  spawn `tokio::time::sleep` onto Net; on wasm-unknown that
  panics anyway, on wasip2 it might work if the sleep task is
  polled during a subsequent WIT call. Not on the base pub/sub
  path. Handle in a follow-up if user demand appears.)
* Router-mode wasm. (`start_router` is bail'd by patch 0011;
  wasm-hosted routers are out of scope.)
* Multi-thread wasm. (`wasi-threads` is not in the current
  target set.)
* Priority-capable links being correct without an audit. Verify
  with a wasip2 TCP link test; if broken, cfg-gate the
  per-priority fanouts to no-op on wasm as a follow-up.

### 8.4 Risk register

* **Nested block_on hazard resurgence.** Patches 0016 etc.
  eliminated known hazards under `futures_executor::block_on`.
  Under `Application.block_on`, new hazards may surface — a WIT
  export enters Application, an inner code path enters
  Application again (via `.wait()` or `block_in_place`). See
  §7 question 2.
* **Priority-capable link stalls under nested spawns.** §7
  question 4.
* **Runtime already active panics.** If two WIT export calls
  overlap on the same session (concurrent JSPI-suspended calls
  from the same JS event loop), both would try to enter
  Application. Not a new problem — the M9 demo doc friction #3
  already documents this as a wasm limitation. Doc improvement,
  not code.
* **Fire-and-forget task starvation.** §7 question 5.

### 8.5 Success criteria

M11 lands with:
1. `scripts/m11-cross-session-pub-sub-e2e.sh` passing: native
   pub → wasm sub, wasm pub → native sub, wasm ↔ wasm through
   router, wasm ↔ wasm P2P WebRTC.
2. Every M4-M10 prior e2e script still passing.
3. Native `cargo check --workspace` green with no new warnings.
4. Wasm bundle size (`runtime/wasm/session.core3.wasm`)
   growth ≤ 1% (Option A adds ~50-100 LOC of wasm-only cfg).
5. This design record (this file) referenced from the M11
   implementation doc so future readers understand the
   "why we picked A" audit trail.

---

## Related documents

* `docs/milestone-9-demo-app.md` §"THE BIG FINDING" — the
  friction record that made cross-session pub/sub the M10 priority.
* `docs/milestone-9-patch-0021-peer-mode-wasm.md` §6 — the
  wasm-task-driver open-question that this doc resolves.
* `patches/0001-zenoh-runtime-wasm-featureset.patch` — the
  cfg-split of `RuntimeParam::build` for wasm that this doc
  builds on.
* `patches/0016-zenoh-nested-block-on-audit-fixes.patch` — the
  audit whose completeness Option A depends on (§7 question 2).
* `patches/0017-zenoh-spawn-blocking-wasm-fix.patch` — the
  pattern of "inline what can't be spawned" that Option A
  reverses (into "drive what was spawned" instead).
* `patches/0020-zenoh-session-close-wasm-fire-and-signal.patch`
  — precedent for using `ZRuntime::Application.enter()`-style
  guards in wasm session paths.
* `patches/0021-zenoh-orchestrator-peer-mode-wasm.patch` §6 —
  the follow-up sketch that names the "single runtime for
  everything" mode as one option; Option A of this doc is
  precisely that mode via the built-in `handover` mechanism.
