---
milestone: M4b-spawn-blocking-audit
date: 2026-07-30
topic: foundation
status: shipped
patches:
  - patches/0017-zenoh-spawn-blocking-wasm-fix.patch
scripts:
examples:
prerequisite_milestones:
  - M4b-nested-block-on-audit
followup_milestones:
  - M4b-wasip2-tcp-interop
  - M4c-browser-websocket-link
summary: |
  `tokio::task::spawn_blocking` audit and fix (patch 0017) — sweep of
  every `spawn_blocking` callsite reachable from the wasm client demo,
  inlining the two hot-path sites
  (`TransportManager::notify_new_link_unicast` and
  `TransportUnicastUniversal::del_link`) on wasm because tokio's
  `rt-multi-thread` blocking pool cannot allocate OS worker threads on
  wasip2 (`os error 58`). Landing this patch flipped M4b to SUCCESS with
  exit 0 and a full echo round-trip against a native `zenohd`;
  feature-gated `spawn_blocking` callsites (`unstable`,
  `shared-memory`, `transport_unixpipe`) documented as latent hazards
  under their current cfg gates.
---
# Milestone 4b — `spawn_blocking` audit (patch 0017)

Systematic audit-and-fix pass on upstream Zenoh's
`tokio::task::spawn_blocking` sites that panic on wasm targets.
Companion to `docs/milestone-4b-nested-block-on-audit.md` §4.2/§5,
which surfaced the failure mode as the next-step follow-up after
patch 0016 eliminated the nested-`Handle::block_on` panic pattern.

Line numbers refer to `upstream/zenoh` at tag `1.9.0`
(commit `81c6c933b`), with patches `0001-…` through `0016-…` applied.

---

## 1. Framing

Patch 0016 closed out the nested-`Handle::block_on` panic pattern for
the M4b wasm client demo. The demo re-run past that fix cleared
`RuntimeTransportEventHandler::new_unicast` and progressed strictly
further, aborting one call deeper at
`io/zenoh-transport/src/unicast/manager.rs:500`:

```
thread 'main' (1) panicked at
  upstream/zenoh/io/zenoh-transport/src/unicast/manager.rs:500:13:
OS can't spawn worker thread: Not supported (os error 58)
```

The panic originates in `tokio::task::spawn_blocking`, which requires
tokio's **`rt-multi-thread`** blocking-pool feature. That feature is
unavailable on wasm: patch 0001 configures tokio with the `rt` feature
only (current-thread runtime), and wasip2 has no pthreads to allocate
OS worker threads with. Attempting `spawn_blocking` on wasip2 triggers
tokio's inability to spawn a pool worker and aborts with WASI `os error
58` = "operation not supported".

This is a **distinct wasm-hostility class from the nested-block_on
pattern patch 0016 fixed**. It cannot be resolved by cfg-splitting to a
sync-mutex accessor — the callsite is not driven by a mutex acquisition
in the first place. It needs a different fix shape.

The task doc offers two:

- **Shape (a) inline.** When the callback the site spawns is sync and
  `Send + 'static` (so eligible for `spawn_blocking`'s bound), and the
  caller already awaits the returned `JoinHandle`, then invoking the
  callback directly in the caller's async context is semantically
  identical to `spawn_blocking(...).await?` on a single-threaded
  runtime — the caller waited for completion either way.
- **Shape (b) `tokio::spawn`.** When the caller does not await the
  handle and the work must proceed concurrently with the caller's
  continuation, use `tokio::spawn` (available via the `rt` feature) to
  place the work on the current-thread runtime queue instead of on a
  blocking pool. Cooperative scheduling, not preemptive, but does not
  require OS threads.

The audit picks whichever shape matches each site's semantics.

---

## 2. Audit table

Grepped with:

```sh
grep -rn 'spawn_blocking' upstream/zenoh/zenoh/src/ \
    upstream/zenoh/io/zenoh-transport/src/
```

Broader (whole tree, excluding tests/benches/examples) turned up two
additional locations under `commons/zenoh-util/src/timer.rs` and
`io/zenoh-links/zenoh-link-unixpipe/`, both discussed in the
"Non-in-scope" column of the table.

Column keys:
- **kind** — how the call is reached: async fn awaiting the join
  handle (join-and-inline candidate); fire-and-forget spawn (no join);
  test; feature-gated.
- **wasm-reach** — will the wasm client demo actually hit this call?
- **disposition** — what patch 0017 does.

| # | file:line | context | kind | wasm-reach | disposition |
|---|-----------|---------|------|------------|-------------|
| 1 | `io/zenoh-transport/src/unicast/manager.rs:500` | `TransportManager::notify_new_link_unicast` — async fn wrapping the sync `TransportPeerEventHandler::new_link(&self, src: Link)` callback in `spawn_blocking` and `.await?`ing its `JoinHandle` | async fn awaits join | **CONFIRMED LIVE** (M4b e2e panic, see `docs/milestone-4b-nested-block-on-audit.md` §4.2) — reached on every successful Init/Open completion | **fix — shape (a) inline** |
| 2 | `io/zenoh-transport/src/unicast/universal/transport.rs:167` | `TransportUnicastUniversal::del_link` — async fn wrapping the sync `TransportPeerEventHandler::del_link(&self, link: Link)` callback pair (primary + associated link) in `spawn_blocking` and `.await?`ing | async fn awaits join | reachable on link teardown (post-open TCP close, or client-side disconnect); not necessarily reached in the M4b happy-path demo but demonstrably reachable in the same shape as row 1 | **fix — shape (a) inline** |
| 3 | `io/zenoh-transport/src/unicast/universal/tx.rs:175` | fire-and-forget `ZRuntime::Net.spawn_blocking` on `pipeline.push_network_message(...)` under `#[cfg(feature = "unstable")]` + `CongestionControl::BlockFirst` | feature-gated | **not reachable** — the M4b demo does not enable `unstable`, and even with `unstable` the default congestion control is `Block`, not `BlockFirst` | **skip** (latent hazard if `unstable` + `BlockFirst` is ever exercised on wasm) |
| 4 | `io/zenoh-transport/src/shm.rs:88` | `ZRuntime::Application.spawn_blocking` on GC of the shared-memory watchdog under `#[cfg(feature = "shared-memory")]` (module gated at `zenoh-transport/src/lib.rs:26`) | feature-gated | **not reachable** — M4b uses `link-memory` only, `shared-memory` is off | **skip** (latent hazard if `shared-memory` is ever enabled on wasm) |
| 5-10 | `io/zenoh-transport/src/common/pipeline.rs:1297,1361,1366,1391,1411,1442` | six `spawn_blocking` inside `#[tokio::test(flavor = "multi_thread", worker_threads = 4)]` test functions | test | **not reachable** — never compiled into the M4b binary; test-only | **skip** |
| 11 | `commons/zenoh-util/src/timer.rs:219,249` | `Timer::new(spawn_blocking: bool)` / `Timer::start(...)` — the `spawn_blocking` branches are runtime-guarded by the caller-supplied bool | conditional | **not reachable** — every non-test caller passes `false` (`zenoh-ext/src/advanced_subscriber.rs:748` uses `Timer::new(false)`; `Timer::default()` in `commons/zenoh-util/src/timer.rs:300` is defined as `Self::new(false)`; the only `Timer::default()` non-test use is `plugins/zenoh-plugin-storage-manager/...` which is not compiled for wasm) | **skip** (no wasm-reachable callsite ever passes `true`) |
| 12 | `io/zenoh-links/zenoh-link-unixpipe/src/unix/unicast.rs:308` | unixpipe transport `spawn_blocking` on blocking pipe I/O under `#[cfg(feature = "transport_unixpipe")]` | feature-gated | **not reachable** — unix-only crate; the wasm target does not compile `zenoh-link-unixpipe` | **skip** |

**Rows 1 and 2 are the only in-scope fixes for patch 0017.**

---

## 3. Fix rationale per site

### 3.1 Row 1 — `notify_new_link_unicast` (shape (a) inline)

```rust
async fn notify_new_link_unicast(
    transport: &Arc<dyn TransportUnicastTrait>,
    link: Link,
) -> ZResult<()> {
    if let Some(callback) = transport.get_callback() {
        tokio::task::spawn_blocking(move || {
            callback.new_link(link);
        })
        .await?;
    }
    Ok(())
}
```

Wasm patch:

```rust
#[cfg(not(target_family = "wasm"))]
tokio::task::spawn_blocking(move || {
    callback.new_link(link);
})
.await?;

#[cfg(target_family = "wasm")]
callback.new_link(link);
```

Semantics preserved:

- **Sync callback.** `TransportPeerEventHandler::new_link(&self, src:
  Link)` at `io/zenoh-transport/src/lib.rs:120` is a sync method (no
  `async`/`.await`), and the trait requires `Send + Sync`. The
  `spawn_blocking` wrapping on native isn't there to change what runs
  — it's there to keep the worker thread from being stalled by a
  possibly-slow user implementation.
- **Await-completion.** The native code awaits the `JoinHandle`
  immediately, meaning the caller waited for the callback to finish
  before continuing. Inlining preserves that: the caller still waits
  for the callback to finish before continuing.
- **Single-threaded runtime is honest here.** On wasm's `rt`
  current-thread runtime there is no *other* thread to offload the
  callback onto anyway. Even if `spawn_blocking` could be made to
  work, the callback would eventually run on the one and only thread
  before the caller's `.await?` resumes. Inlining just removes the
  intermediate hop.

Risk: if a wasm-side callback implementation blocks, it stalls the
current-thread runtime. That is a pre-existing property of *every*
sync callback on wasm's single-threaded runtime — the M4b demo's
callback is upstream's own `Runtime` router, which does not block.

### 3.2 Row 2 — `TransportUnicastUniversal::del_link` (shape (a) inline)

Same shape as row 1: sync `TransportPeerEventHandler::del_link(&self,
link: Link)` (`lib.rs:121`) is wrapped in `spawn_blocking` and
`.await?`ed inside an async fn. The wasm branch inlines the callback
pair (primary link + optional associated link). Native impl unchanged.

Why the same rationale applies: the callback is sync, awaited by the
caller, no separate thread available on wasm to offload onto, and the
callback's shape (`Send + Sync`) satisfies the same trait bound the
`spawn_blocking` closure required.

### 3.3 Why shape (b) (`tokio::spawn`) is not used

`tokio::spawn` would be right if the caller did *not* await the
handle — pushing the work onto the queue and continuing. Both sites
here await the handle. Rewriting them to `tokio::spawn(async { ...
}).await??` would be strictly more machinery (two error-propagation
sites instead of one, plus wrapping the sync callback in an `async`
block) with no semantic benefit over the direct inline call. Inline
wins.

---

## 4. Live re-test result

Rebuilt the M4b demo (`crates/zenoh-wasm-m4b-demo/`, wasm32-wasip2
release, `--no-default-features --features link-memory`) with patches
0001-0017 applied and re-ran `scripts/m4b-e2e.sh`.

### 4.1 M4b end-to-end is now SUCCESS

Client-side (`wasmtime run -S inherit-network -S tcp`, exit `0`):

```
[m4b] target zenohd address: 127.0.0.1:7447
[m4b] registry key: ext/zenohd-wasi-tcp
[m4b] wasi:sockets/tcp connected: local=127.0.0.1:58722 remote=127.0.0.1:7447
[m4b] wrapped as PortableLink; src=ext/127.0.0.1:58722 dst=ext/127.0.0.1:7447
[m4b] registered under ext/zenohd-wasi-tcp
[m4b] config built: mode=Client connect.endpoints=[ext/zenohd-wasi-tcp]
[m4b] zenoh::open succeeded; session ready
[m4b] subscriber declared on demo/m4b/echo
[m4b] put 33 bytes on demo/m4b/echo
[m4b] echo received on demo/m4b/echo: 33 bytes, payload matches
[m4b] demo complete: PASS
```

Server-side (`zenohd` 1.9.0 with patches 0001-0017), full Init/Open
FSM completes and a transport is opened, identical to the pre-0017
run through the handshake, plus the client cleanly closes at end of
`main` (RX task logs "early eof" on teardown, as expected):

```
Establishment Accept InitSyn: tcp/127.0.0.1:7447 => tcp/127.0.0.1:58722 …
Establishment Accept InitAck: tcp/127.0.0.1:7447 => tcp/127.0.0.1:58722 …
Establishment Accept OpenSyn: tcp/127.0.0.1:7447 => tcp/127.0.0.1:58722 …
Establishment Accept OpenAck: tcp/127.0.0.1:7447 => tcp/127.0.0.1:58722 …
New transport opened between 6500732ff07c4225b3e379dbb1d074b1 and a78e0ac5dfdcbe7ed75dc33ed0eddc48 — whatami: client, sn resolution: U32, initial sn: 229772427, qos: true, multilink: false, lowlatency: false
RX task failed: Read error on TCP link 127.0.0.1:7447 => 127.0.0.1:58722: early eof …
```

M4b is now verified fully end-to-end: the wasip2 guest opens a Zenoh
session against a native `zenohd`, declares a subscriber, publishes,
receives its own echo through the router, and asserts the payload
matches — with exit code 0.

### 4.2 Build sanity

- `cargo check -p zenoh --target aarch64-apple-darwin` — clean, 0
  warnings.
- `cargo check -p zenoh --no-default-features --features link-memory
  --target wasm32-wasip2` — clean, 0 warnings.
- Full 17-patch chain (0001-0017) applies clean to pristine `1.9.0`
  (verified by reset + re-apply).

---

## 5. Next follow-up

None from patch 0017. M4b is closed at SUCCESS.

The latent hazards documented in §2 (rows 3, 4, 5-10, 11, 12) are
correctness-preserving under their current cfg gates — the wasm client
demo cannot reach them. They would need re-visiting if any of the
enabling features (`unstable`, `shared-memory`, `transport_unixpipe`)
is ever turned on for a wasm target, but that is a scope shift outside
M4b and belongs to the milestone that lights each feature up.

The open questions retained by patch 0016's audit (adminspace admin
queries, `SyncGroup::wait` opt-in callback sync, explicit
`session.close().wait()` inside a runtime, lowlatency transport send)
are unaffected by patch 0017 and remain deferred until a demo actually
exercises them.
