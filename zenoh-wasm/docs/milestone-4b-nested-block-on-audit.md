---
milestone: M4b-nested-block-on-audit
date: 2026-07-30
topic: foundation
status: shipped
patches:
  - patches/0016-zenoh-nested-block-on-audit-fixes.patch
scripts:
examples:
prerequisite_milestones:
  - M4b-end-to-end-run
followup_milestones:
  - M4b-spawn-blocking-audit
summary: |
  Nested `block_on` audit and fix (patch 0016) — systematic sweep of
  every `ZRuntime::block_in_place` / `Handle::block_on` /
  `tokio::task::block_in_place` callsite under
  `zenoh/src/net/runtime/` and `io/zenoh-transport/src/`, cfg-splitting
  the six wasm-reachable sync accessors onto the `_blocking()` sibling
  APIs (whose implementations themselves cfg-split from
  `blocking_lock()` to `try_lock()` on wasm). Closes the "Cannot start
  a runtime from within a runtime" panic that halted M4b's post-handshake
  `new_unicast` step; documents the remaining latent hazards
  (adminspace, lowlatency, opt-in close/cancellation) as deferred
  follow-ups.
---
# Milestone 4b — nested `block_on` audit (patch 0016)

Systematic audit-and-fix pass on upstream Zenoh's sync-in-async
`block_in_place`/`.wait()` sites that panic on wasm targets. Companion
to `docs/milestone-4b-end-to-end-run.md` §6.1; consolidates the
"same-shape as patch 0012" fixes for every callsite the demo can reach.

Line numbers refer to `upstream/zenoh` at tag `1.9.0`
(commit `81c6c933b`), with patches `0001-…` through `0015-…` applied.

---

## 1. Framing

`docs/milestone-4b-end-to-end-run.md` reports a partial success: the
wasip2 guest completed the full Zenoh 1.9.0 Init/Open handshake against
a real native `zenohd`, then panicked at
`zenoh/src/net/runtime/mod.rs:911` inside
`RuntimeTransportEventHandler::new_unicast`. The panic is a third
instance of the pattern patch 0012 fixed for `Session::drop`: a sync
callsite invokes `ZRuntime::block_in_place(async_expr)`, which on wasm
(patch 0001) is aliased to `Handle::block_on` because tokio's
`block_in_place` is `rt-multi-thread`-only — and that inner
`Handle::block_on` fires from inside an outer `Handle::block_on` scope
established by `ResolveFuture::wait → ZRuntime::Application.
block_in_place(session_new_future)`, producing "Cannot start a runtime
from within a runtime".

The right response is not another one-shot fix. Every sync method
inside `zenoh/src/net/runtime/mod.rs` that funnels an async accessor
through `block_in_place` has the same shape and the same panic
liability. Patch 0016 audits the surface and applies a uniform wasm
cfg-split to every hit.

The wasm branch does not simply replace `block_in_place(future)` with a
different runtime-driving primitive — that is the panic — but with the
transport manager's existing `_blocking()` accessors, which acquire the
underlying `tokio::sync::Mutex` synchronously. To keep those accessors
themselves runtime-safe on wasm the patch also cfg-splits their
implementations from `blocking_lock()` (panics inside a runtime) to
`try_lock()` (safe on the wasm single-threaded runtime where the writer
has already dropped its guard by the time these readers fire).

---

## 2. Audit table

Every `ZRuntime::…block_in_place(...)`, `block_in_place(...)`,
`Handle::block_on(...)`, and `tokio::task::block_in_place(...)` under
`upstream/zenoh/zenoh/src/` and `upstream/zenoh/io/zenoh-transport/src/`.
Grepped with:

```sh
grep -rn 'ZRuntime::.*block_in_place\|\.block_in_place(' \
    upstream/zenoh/zenoh/src/ upstream/zenoh/io/zenoh-transport/src/
grep -rn 'Handle::block_on\|tokio::task::block_in_place' \
    upstream/zenoh/zenoh/src/ upstream/zenoh/io/zenoh-transport/src/
```

Column keys:
- **kind** — how the call is exposed: sync trait method reachable from
  user code, sync inner fn on the demo hot path, sync fn in
  native-only code path, async fn (`.await`-only, never nested), or
  test.
- **wasm-reach** — will the wasm client demo actually hit this call?
- **disposition** — what patch 0016 does.

| # | file:line | fn / callsite | kind | wasm-reach | disposition |
|---|-----------|---------------|------|------------|-------------|
| 1 | `zenoh/src/net/runtime/mod.rs:236` | `IRuntime::get_zids` (sync trait method) | sync trait method | user-API via `session.info().routers_zid()` / `.peers_zid()` | **fix** — cfg-split, wasm uses `get_transports_unicast_blocking()` |
| 2 | `zenoh/src/net/runtime/mod.rs:253` | `IRuntime::get_transports` (unicast half) | sync trait method | user-API via `session.info().transports()` (`unstable`), admin | **fix** — cfg-split, wasm uses `_blocking` variants |
| 3 | `zenoh/src/net/runtime/mod.rs:259` | `IRuntime::get_transports` (multicast half) | sync trait method | same as row 2 | **fix** — same shape |
| 4 | `zenoh/src/net/runtime/mod.rs:461` | `RuntimeState::get_transports_unicast_peers` | sync inner fn (called by `get_links_all` → `IRuntime::get_links`) | user-API via `session.info().links()` | **fix** — cfg-split, wasm uses `_blocking` variants |
| 5 | `zenoh/src/net/runtime/mod.rs:469` | `RuntimeState::get_transports_multicast_peers` | sync inner fn | same as row 4 | **fix** — same shape |
| 6 | `zenoh/src/net/runtime/mod.rs:920` | `RuntimeTransportEventHandler::new_unicast::north_bound_transport_peer_count` | sync inner fn on Init/Open hot path | **CONFIRMED LIVE** (M4b e2e panic) | **fix** — cfg-split, wasm uses `manager().get_transports_unicast_blocking()` |
| 7 | `zenoh/src/net/runtime/orchestrator.rs:803` | `bind_mcast_port` inner | sync inner fn | native-only (`#[cfg(not(target_family="wasm"))]` on the enclosing fn) | **skip** (already gated) |
| 8 | `zenoh/src/net/runtime/orchestrator.rs:840` | `bind_ucast_port` inner | sync inner fn | native-only (same enclosing gate) | **skip** (already gated) |
| 9 | `zenoh/src/net/protocol/gossip.rs:412` | `Network::link_states` inner | sync fn | peer / router hat only (never runs on client-mode wasm) | **skip** (unreachable) |
| 10 | `zenoh/src/net/runtime/adminspace.rs:636` | `local_data` (admin query handler) | sync fn behind an async query | reachable only if `adminspace.enabled=true` (M4b demo has default off) | **skip for 0016** — latent hazard; document as follow-up if adminspace is ever enabled on wasm |
| 11 | `zenoh/src/net/routing/hat/peer/interests.rs:283` | `interests::compute_local_source_face_id`-adjacent | sync fn on peer hat | peer hat only (client-mode uses `hat::client`, not `hat::peer`) | **skip** (unreachable) |
| 12 | `zenoh/src/api/cancellation.rs:76` | `SyncGroup::wait` | sync fn | opt-in from `.undeclare().wait_callbacks(true).wait()` (never reached in default subscriber/publisher drop) | **skip for 0016** — latent hazard for opt-in callback-sync semantics; document as follow-up |
| 13 | `zenoh/src/api/builders/close.rs:85,89,102,156,202` | `CloseBuilder::wait` and unstable `BackgroundCloseBuilder` | sync trait method | patch 0012 handles the Drop path (spawn-forget on wasm); explicit `session.close().wait()` inside a runtime still panics | **skip for 0016** — patch 0012's fire-and-forget already covers the M4b path; explicit close-inside-runtime is a latent hazard |
| 14 | `io/zenoh-transport/src/manager.rs:592,593` | `TransportManager::get_locators` | sync fn | called by `Runtime::print_locators` (native listener path only), gossip peer/router, and admin (unstable) | **skip** (unreachable on wasm client demo) |
| 15 | `io/zenoh-transport/src/unicast/lowlatency/link.rs:99` | `TransportUnicastLowlatency::send` | sync fn | only reached when `is_lowlatency=true` in transport config (M4b demo uses default universal) | **skip for 0016** — latent hazard if lowlatency ever enabled on wasm |
| 16 | `io/zenoh-transport/src/unicast/lowlatency/transport.rs:195,220` | `get_links`, `get_auth_ids` on lowlatency transport | sync trait method | already cfg-split by patch 0005 (wasm stub returns empty) | **skip** (already fixed by patch 0005) |
| 17 | `zenoh/src/api/session.rs:787` | `Session::drop` calling `close().wait()` | sync fn | already cfg-split by patch 0012 | **skip** (already fixed) |

**Sibling `_blocking()` accessors** — the wasm halves of rows 1-6 all
call `TransportManager::get_transports_unicast_blocking` and
`get_transports_multicast_blocking`, which in upstream 1.9.0 use
`tokio::sync::Mutex::blocking_lock()`. That method panics with
"Cannot block the current thread from within a runtime" when invoked
from any runtime context — and every row 1-6 callsite fires from
inside `Handle::block_on`. Patch 0016 therefore also cfg-splits
these two methods themselves:

| # | file:line | fn | disposition |
|---|-----------|----|-------------|
| A | `io/zenoh-transport/src/unicast/manager.rs:841` | `TransportManager::get_transports_unicast_blocking` | **fix** — cfg-split, wasm uses `try_lock()`; empty-on-contention with `tracing::warn!` |
| B | `io/zenoh-transport/src/multicast/manager.rs:273` | `TransportManager::get_transports_multicast_blocking` | **fix** — same shape as A |

The pattern of `.wait()` methods on Resolvable/Wait builder types under
`zenoh/src/api/` is universal but almost every one is either a pure
`std::future::ready(self.wait())` (async trait shim, no block_on), a
`.wait()` that delegates back to the same sync trait we're already
handling in rows 1-14 (transitive coverage), or a `.wait()` guarded by
another patched entry point (session drop via patch 0012). The audit
did not turn up any additional distinct hot-path `.wait()` callers
outside the rows above.

---

## 3. Fix pattern variants

The template patch 0012 applies is `Handle::try_current()` + spawn
fire-and-forget. That works when the return type is unit or the caller
can tolerate not knowing the result (session drop). Patch 0016's
callsites all return values that the caller *reads*, so
fire-and-forget is wrong — the surrounding logic needs a real answer.
Two variants used:

### 3.1 Sync-mutex substitution (rows 1-6, and rows A, B)

The confirmed-live callsite `north_bound_transport_peer_count`
enumerates transports and counts north-bound peers. On native the
enumeration is `manager.get_transports_unicast().await`, so the sync
wrapper uses `block_in_place`. On wasm the target future is `async` only
because it awaits the tokio `Mutex::lock()`; the same map is trivially
readable synchronously through `blocking_lock()` (or `try_lock()`,
which is what we need on wasm to avoid panicking inside a runtime).

Rows 1-6 all follow this shape: keep the native impl unchanged, and on
wasm call the `_blocking` accessor already present on
`TransportManager` (`get_transports_unicast_blocking`,
`get_transports_multicast_blocking`). Rows A/B in turn make those
`_blocking` accessors themselves runtime-safe on wasm by swapping
`blocking_lock()` for `try_lock()`.

Correctness — safety of `try_lock()` on the wasm hot path:
- The transports mutex is held under short, non-yielding critical
  sections: insert in `init_new_transport_unicast` (guard passed in as
  parameter, dropped at line 677 *before* the sync callback fires),
  remove in `del_transport_unicast` (similarly bounded).
- `notify_new_transport_unicast → new_unicast →
  north_bound_transport_peer_count` — the confirmed panic path —
  reaches its sync callsite *after* the writer already dropped the
  transports lock, so `try_lock()` succeeds immediately.
- User-API paths (`session.info().routers_zid()` etc.) run
  interleaved with transport open/close only over long timescales,
  so `try_lock()` will also succeed except under pathological races,
  in which case we log and return empty (accurate best-effort answer
  for introspection; benign for the north-bound count invariant since
  the smaller count only softens the check).

Correctness — semantic equivalence of the returned enumeration:
- `get_transports_unicast().await` (native) and
  `get_transports_unicast_blocking()` (used on wasm) read the same
  `HashMap<ZenohIdProto, Arc<dyn TransportUnicastTrait>>` and produce
  identical `Vec<TransportUnicast>` snapshots when the map is
  quiescent. The wasm client-mode session opens at most one transport
  (invariant enforced by the very check the patch preserves), so the
  map is quiescent by construction after Init/Open completes.

### 3.2 Fire-and-forget spawn (patch 0012 template, not needed in 0016)

Only appropriate when the return type is unit or a status the caller
can safely discard. Every 0016 site returns meaningful data, so this
variant is not used. Documented here for continuity with future
patches: rows 12, 13, 15 (SyncGroup::wait, CloseBuilder::wait,
Lowlatency::send) all return `()` or `ZResult<()>` and are candidates
if we ever need to close them.

### 3.3 Short-circuit to default (design doc §6.1 option b)

The design doc suggested short-circuiting `north_bound_transport_peer_count`
to `0` on wasm and deferring the invariant to callers. Patch 0016 does
not use this option because 3.1 (sync-mutex substitution) preserves the
invariant identically for zero net LOC beyond the cfg-split — no reason
to weaken it.

---

## 4. Live re-test result

Rebuilt the M4b demo (`crates/zenoh-wasm-m4b-demo/`, wasm32-wasip2
release, `--no-default-features --features link-memory`) with patches
0001-0016 applied and re-ran `scripts/m4b-e2e.sh`.

### 4.1 Nested-`block_on` panic is gone

The demo no longer aborts at `zenoh-runtime/src/lib.rs:191` with "Cannot
start a runtime from within a runtime." Server-side, the Init/Open FSM
still completes end-to-end (`InitSyn / InitAck / OpenSyn / OpenAck /
New transport opened`, identical to the pre-0016 run). Client-side,
execution proceeds past `RuntimeTransportEventHandler::new_unicast` —
i.e. past the entire nested-`block_on` pattern the audit set out to
eliminate.

### 4.2 New failure mode — `tokio::task::spawn_blocking` on wasm

The demo now aborts one step further down:

```
thread 'main' (1) panicked at
  upstream/zenoh/io/zenoh-transport/src/unicast/manager.rs:500:13:
OS can't spawn worker thread: Not supported (os error 58)
```

Backtrace (outer → inner):

1. `Runtime::peer_connector → TransportManager::open_transport_unicast`
   (10s `tokio::time::timeout` wrapper) — unchanged.
2. `open_link` (Zenoh 1.9 Init/Open FSM) — completes.
3. `TransportManager::notify_new_link_unicast`
   (`io/zenoh-transport/src/unicast/manager.rs:495-507`, async fn).
4. **`tokio::task::spawn_blocking(move || callback.new_link(link))`
   at line 500** — panics.

This is a **genuinely different failure mode**, not another instance
of nested-`block_on`. `spawn_blocking` requires tokio's
`rt-multi-thread` blocking pool, which is not available on wasm's
current-thread runtime (patch 0001 selects `new_current_thread` on
wasm). The panic is not from `Handle::block_on` re-entry but from
`spawn_blocking`'s attempt to allocate an OS worker thread on a target
that does not support them (WASI's `os error 58` = "operation not
supported").

Per the task's scope discipline ("If the audit turns up a genuinely
different failure mode after 0016 lands, don't try to fix that too —
document it precisely and leave it as a follow-up"), patch 0016 stops
here. `notify_new_link_unicast`'s use of `spawn_blocking` is a
distinct wasm-hostility class — it needs a different fix pattern (a
sync-in-async wrapper that does not require a threadpool, likely
`tokio::task::spawn_local` on the current-thread runtime, or a direct
inline call given the callback is already `Send`) — and is the
subject of a proposed follow-up patch 0017.

### 4.3 Outcome summary

- Nested-`block_on` panic pattern eliminated across the audit surface
  reachable from the M4b client-mode demo.
- Zenoh 1.9.0 Init/Open FSM still completes end-to-end, server logs
  `New transport opened between …` (regression check).
- Client aborts strictly further down the pipeline than before, on a
  different (documented) wasm-hostility class. M4b remains **not** at
  SUCCESS + exit 0, but the reason is now `spawn_blocking`-not-
  available, not the nested-`block_on` panic patch 0016 targets.
- Both `cargo check -p zenoh --target aarch64-apple-darwin` and
  `cargo check -p zenoh --no-default-features --features link-memory
  --target wasm32-wasip2` remain 0-warning clean.
- Full 16-patch chain (0001-0016) applies clean to pristine `1.9.0`.

---

## 5. Open questions

- **`notify_new_link_unicast`'s `spawn_blocking` (row a of §4.2).**
  The follow-up patch (proposed 0017) needs a wasm-friendly
  alternative. The callback is `Send + 'static` (bound of
  `TransportPeerEventHandler`), and `new_link` is itself sync
  (`fn new_link(&self, link: Link)` in `TransportPeerEventHandler`),
  so the simplest fix is probably: on wasm, inline the call
  (`callback.new_link(link)` directly, no threadpool needed). The
  reason upstream uses `spawn_blocking` on native is to keep the
  callback off the async worker (it could `.wait()` or block); on
  wasm's single-threaded runtime, there is no *other* thread to
  offload to, and inlining is the honest choice. Risk: if the
  callback blocks, it will hang the entire runtime — but that risk
  already exists for every other sync callback on wasm's current-
  thread runtime.

- **`adminspace.rs:636` `local_data`.** Row 10 in the audit. Latent
  hazard once `adminspace.enabled=true` on wasm. The fix is
  identical to rows 1-6 (use `get_transports_unicast_blocking`);
  the reason to defer is that admin queries are not on the wasm
  client hot path and the risk of unintended behaviour change under
  admin is not worth carrying without a live test to verify.

- **`api/cancellation.rs:76` `SyncGroup::wait`.** Row 12. Only
  reached via opt-in `.undeclare().wait_callbacks(true).wait()`.
  A wasm fix likely needs the fire-and-forget shape (patch 0012
  template), since the caller explicitly asked to *wait* for
  callbacks to finish and the fire-and-forget semantics change the
  contract. Defer until a demo actually exercises the shape.

- **`api/builders/close.rs` explicit `session.close().wait()` inside
  a runtime.** Row 13. Patch 0012's spawn-and-forget handles the
  Drop path; explicit close inside a runtime remains a latent panic
  on wasm. Same defer rationale as row 12: the current M4b path does
  not exercise it (session drops naturally at end of `main`,
  patch 0012 handles), and any wasm-specific short-circuit changes
  the contract semantically. Revisit if a demo needs synchronous
  close-inside-runtime on wasm.

- **`io/zenoh-transport/src/unicast/lowlatency/link.rs:99`
  `TransportUnicastLowlatency::send`.** Row 15. Latent hazard behind
  the `is_lowlatency=true` config gate, which the M4b demo does not
  set. Would need row-1-style substitution: on wasm, since the
  underlying transport's async lock is already held under a bounded
  critical section, replace `block_in_place(self.send_async(msg))`
  with an inline `try_lock`-driven synchronous send, or restructure
  to make `TransportUnicastLowlatency::send` async. Not in scope
  until the lowlatency variant is exercised on wasm.
