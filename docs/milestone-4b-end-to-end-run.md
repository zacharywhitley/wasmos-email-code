---
milestone: M4b-end-to-end-run
date: 2026-07-30
topic: foundation
status: shipped
patches:
scripts:
  - scripts/m4b-e2e.sh
examples:
  - crates/zenoh-wasm-m4b-demo
prerequisite_milestones:
  - M4a-native-zenohd-interop
  - M2d-wasi-tcp-link
followup_milestones:
  - M4b-nested-block-on-audit
  - M4b-wasip2-tcp-interop
summary: |
  End-to-end live-run witness for M4b — reproducer script and result
  log for the `wasm32-wasip2` guest opening a Zenoh 1.9.0 session
  against a native `zenohd` under `wasmtime -S inherit-network -S tcp`,
  declaring a subscriber, publishing, and receiving its own echo
  through the router. Records the initial partial-success failure
  inside `RuntimeTransportEventHandler::new_unicast` and, after patches
  0016 and 0017 landed, the SUCCESS/exit-0 close on the 17-patch chain.
  Delivered `scripts/m4b-e2e.sh` as the one-shot reproducer.
---
# Milestone 4b — end-to-end run against real `zenohd`

Companion to `docs/milestone-4b-wasip2-tcp-interop.md` (design record).
This doc records the live-run result against a real native `zenohd`
under `wasmtime`, per wasm portability audit §5 step-7.

Line numbers refer to the pinned upstream submodule commit
`81c6c933b6e41d72a05f04c4442ef57717ddc72b` (tag `1.9.0`), with
`patches/0001-…` through `patches/0014-…` applied.

---

## 1. What was tested

Loopback-only three-tier pipeline: a native `zenohd` router bound to
`tcp/127.0.0.1:7447`, and a `wasm32-wasip2` guest running the M4b
demo under `wasmtime 47.0.2` with `-S inherit-network -S tcp`.

The guest is `crates/zenoh-wasm-m4b-demo` built with
`--no-default-features --features link-memory`. It opens a
`wasi:sockets/tcp` connection via `WasiTcpLink::connect(addr)` (M2d),
wraps it as `LinkUnicastTrait` via `zenoh_wasm_link_external::
PortableLink` (M3), registers the `Arc` in
`ExternalLinkRegistry::shared()` under `ext/zenohd-wasi-tcp` (patch
0007), and calls `zenoh::open(config).await` with client mode and
`connect.endpoints = ["ext/zenohd-wasi-tcp"]` — no scouting.

Same shape as M4a's live-verified run
(`docs/milestone-4a-native-zenohd-interop.md` §6) but with the
client moved into a wasm guest whose only network access is what
wasmtime grants via `-S inherit-network -S tcp`.

---

## 2. Recipe

Prerequisites: submodule normalized to 1.9.0, patches 0001–0014
applied, `wasm32-wasip2` target installed, `wasmtime` on PATH.

**One-shot:** `scripts/m4b-e2e.sh`. Builds `zenohd` (~3 min) and the
wasm demo (~1 min) if missing, boots `zenohd` in the background with
`RUST_LOG=info,zenoh_transport=debug,zenoh_transport::unicast::
establishment=trace`, waits for readiness, runs the demo under
`wasmtime run -S inherit-network -S tcp`, tears `zenohd` down on
exit, prints handshake events grepped from the zenohd log. Logs
preserved in a per-run temp dir; demo exit code is the script's
exit code. Overrides: `ZENOH_ENDPOINT`, `ZENOH_M4B_ADDR`,
`RUST_LOG`, `LOG_DIR`.

**Two-terminal manual:**

```sh
# Terminal 1
RUST_LOG=info,zenoh_transport=debug,zenoh_transport::unicast::establishment=trace \
  upstream/zenoh/target/release/zenohd \
  --no-multicast-scouting -l tcp/127.0.0.1:7447

# Terminal 2
cargo build --manifest-path crates/zenoh-wasm-m4b-demo/Cargo.toml \
  --target wasm32-wasip2 --release --no-default-features --features link-memory
wasmtime run -S inherit-network -S tcp \
  crates/zenoh-wasm-m4b-demo/target/wasm32-wasip2/release/zenoh-wasm-m4b-demo.wasm
```

Capability flags per M4b design: `-S inherit-network -S tcp`. UDP
not requested (demo is TCP-only); no hostname lookup needed
(endpoint is numeric loopback).

---

## 3. Outcome

**SUCCESS as of the 17-patch chain (0001-0017).** The wasip2 guest
opens a Zenoh 1.9.0 session against a native `zenohd`, declares a
subscriber on `demo/m4b/**`, publishes 33 bytes on `demo/m4b/echo`,
receives the echo back through the router, asserts the payload
matches, and exits `0` with `[m4b] demo complete: PASS`. The M2c ↔ M3
↔ M2d wasm portability chain has a live end-to-end witness against a
real Zenoh 1.9.0 router over `wasi:sockets/tcp`.

The path from partial success to full success took two additional
follow-up patches after the initial 0001-0014 chain closed the
Init/Open FSM:

- **Patch 0016** — eliminated the nested-`Handle::block_on` panic
  pattern (see `docs/milestone-4b-nested-block-on-audit.md`).
- **Patch 0017** — cfg-split the two wasm-reachable
  `tokio::task::spawn_blocking` sites (see
  `docs/milestone-4b-spawn-blocking-audit.md`).

The §3.1/§3.2 subsections below record the *initial* partial-success
run for historical reference; the SUCCESS run is in §3.3 and the
current re-test output is preserved in
`docs/milestone-4b-spawn-blocking-audit.md` §4.1.

### 3.1 Client-side output (wasmtime, exit code 134 / wasm abort)

```
[m4b] target zenohd address: 127.0.0.1:7447
[m4b] registry key: ext/zenohd-wasi-tcp
[m4b] wasi:sockets/tcp connected: local=127.0.0.1:<eph> remote=127.0.0.1:7447
[m4b] wrapped as PortableLink; src=ext/127.0.0.1:<eph> dst=ext/127.0.0.1:7447
[m4b] registered under ext/zenohd-wasi-tcp
[m4b] config built: mode=Client connect.endpoints=[ext/zenohd-wasi-tcp]

thread 'main' (1) panicked at .../upstream/zenoh/commons/zenoh-runtime/src/lib.rs:191:14:
Cannot start a runtime from within a runtime.  ...
```

Every diagnostic through config-build printed; the demo's
`zenoh::open succeeded` line was never reached because the panic
aborted the process inside `Session::new` before it could return.

### 3.2 Server-side (`zenohd` trace log)

Redacted sequence, in observed order:

- `Accepted TCP connection on 127.0.0.1:7447: 127.0.0.1:<eph>`
- `Establishment Accept InitSyn`: `version: 9, whatami: Client,
  zid: <hex>, resolution: Resolution(10), batch_size: 65535,
  ext_qos: Some(...), ext_patch: PatchType(1), ...`
- `Establishment Accept InitAck` (router → client)
- `Establishment Accept OpenSyn` (client → router, cookie echoed)
- `Establishment Accept OpenAck` (router → client)
- `New transport opened between <router-zid> and <client-zid>
  — whatami: client, sn resolution: U32, initial sn: <n>, qos:
  true, multilink: false, lowlatency: false`
- `Read error on TCP link ... early eof` (post-abort teardown)

Reading top to bottom: the wasip2 client dialed, sent a
byte-perfect Zenoh 1.9.0 `InitSyn`, correctly echoed the server-
issued cookie in `OpenSyn`, and the server installed a new
`TransportUnicast`. Then the client process aborted and the
router's RX task saw EOF. **From the router's perspective the
wasip2 guest is a fully-conformant Zenoh 1.9.0 client for the
duration of the Init/Open FSM** — the bytes crossing the
`wasi:sockets/tcp` wire are exactly what a native `zenoh-link-tcp`
client would emit.

### 3.3 Client-side output (SUCCESS run, 17-patch chain, exit 0)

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

Server-side handshake events (unchanged from §3.2 through the FSM,
plus a clean teardown "early eof" as the demo drops its Zenoh
session at end of `main`, dropping the TCP link). Full trace kept
in the per-run temp directory printed by `scripts/m4b-e2e.sh`.

---

## 4. Diagnostics captured

### 4.1 Wasm backtrace at the panic point

Outer → inner:

1. **Outer scope** — `ResolveFuture::wait`
   (`commons/zenoh-core/src/lib.rs:173`) called `ZRuntime::
   Application.block_in_place(session_new_future)`; patch 0001 maps
   `block_in_place` to `Handle::block_on` on wasm → `Session::new`
   runs inside that `Handle::block_on`.
2. `runtime.start()` → `Runtime::peer_connector` →
   `TransportManager::open_transport_unicast` (with a
   `tokio::time::timeout` 10s wrapper) → `open_link` — FSM completed
   and is handing the fresh transport back.
3. `TransportManager::notify_new_transport_unicast`
   (`io/zenoh-transport/src/unicast/manager.rs:509`, sync method).
4. `RuntimeTransportEventHandler::new_unicast`
   (`zenoh/src/net/runtime/mod.rs:886`, sync trait method).
5. **Inner scope, panics** — `north_bound_transport_peer_count`
   (`zenoh/src/net/runtime/mod.rs:911`) calls
   `ZRuntime::Application.block_in_place(async { ... })`, which per
   patch 0001 is a nested `Handle::block_on`.

Panic message: `Cannot start a runtime from within a runtime. …
attempted to block the current thread while the thread is being used
to drive asynchronous tasks.` — verbatim identical to what patch
0012 documented for `Session::drop` before its own fix.

### 4.2 Server-side trace log

Full trace kept in the per-run temp directory. Handshake events
extracted by the reproducer script:

- `Accepted TCP connection on 127.0.0.1:7447: 127.0.0.1:<eph>`
- `Establishment Accept InitSyn`  (client → router)
- `Establishment Accept InitAck`  (router → client)
- `Establishment Accept OpenSyn`  (client → router, cookie echoed)
- `Establishment Accept OpenAck`  (router → client)
- `New transport opened between <router-zid> and <client-zid>
  — whatami: client, sn resolution: U32, qos: true, multilink:
  false, lowlatency: false`
- `RX task failed: … early eof …`  (post-abort teardown)

---

## 5. What this proves and doesn't

Proves:

- The **M2c ↔ M3 ↔ M2d wire is fidelity-preserving over
  wasi:sockets/tcp for the entirety of the Zenoh 1.9.0 Init/Open
  FSM.** Router accepted a valid InitSyn, exchanged cookies, and
  logged `New transport opened` — every FSM state reached with the
  wasm guest as the client. Audit §5 step-7 story closed at the
  transport layer.
- All 14 patches (`0001-…-0014-…`) are individually necessary and
  jointly sufficient for the establishment phase. Patch 0011's
  scouting stub does not fire (0014's refinement correctly routes
  the client through explicit `connect.endpoints`); patch 0012's
  `Session::drop` fix remains necessary for the error paths that
  fire after `zenoh::open` succeeds, though the current run aborts
  before drop.
- **`WasiTcpLink`'s sync-in-async bridge** (M2d §3.2) is
  compatible with upstream's request-response FSM: no deadlock,
  the FSM reaches `notify_new_transport_unicast`.
- **`PortableLink`'s locator scheme, error mapping, and static
  `LinkAuthId`** survive being wrapped in `LinkUnicast` and driven
  by the FSM. Addresses `ext/127.0.0.1:<eph>` / `ext/127.0.0.1:7447`
  parse and round-trip.
- **`ExternalLinkRegistry` key lookup** works verbatim — no
  canonical-key drift (patch 0013 holds).

Does not prove:

- **Subscribe/put/echo has never been exercised live** — the
  panic aborts before `zenoh::open` returns on the client.
  Whether M2d's single-link-per-task ceiling causes problems for
  post-open traffic (declare/interest routing, multi-fragment
  payloads, keep-alive) is untested.
- **Timeout behavior under blocking read** is only exercised for
  the happy path — the read completed before `tokio::time::timeout`
  fired, so the M4b §3.2 failure mode was not observed.
- **No fix has been produced yet.** This doc records the failure
  precisely so §6.1's follow-up patch can be verified against the
  same reproducer.

---

## 6. Open questions and next actions

### 6.1 Follow-up patch (proposed 0016; 0015 is Agent C's dead-code cleanup) — fix nested `block_in_place` in `RuntimeTransportEventHandler::new_unicast`

**Status: ADDRESSED by patch 0016.** See
`docs/milestone-4b-nested-block-on-audit.md` for the full audit and
fix rationale. Summary of the resolution:

- Every `ZRuntime::…block_in_place(async_expr)` callsite in
  `zenoh/src/net/runtime/mod.rs` reachable from the wasm client demo
  path is cfg-split. Native halves unchanged; wasm halves route
  through `TransportManager::get_transports_{unicast,multicast}_
  blocking`.
- Those `_blocking` accessors are themselves cfg-split from
  `tokio::sync::Mutex::blocking_lock()` (panics inside a runtime) to
  `try_lock()`-with-empty-fallback, safe on wasm's single-threaded
  runtime by the argument that the writer's guard is always dropped
  before these readers fire.
- The confirmed live panic point
  `north_bound_transport_peer_count` uses variant §3.1 of the audit
  ("sync-mutex substitution"), not the design doc's original option
  (b) short-circuit-to-0 — 0016 preserves the "one north-bound
  transport" invariant identically instead of weakening it.

Historical context (retained for reference):

Same shape patch 0012 addressed for `Session::drop`: a sync callsite
inside a runtime-driven task called `block_in_place(async { … })`,
which on wasm becomes a nested `Handle::block_on` and panicked.

Callsite: `zenoh/src/net/runtime/mod.rs:907-961`, sync inner fn
`north_bound_transport_peer_count`. Its result feeds exactly one
predicate: `whatami == Client && count > 0 → bail("Client runtimes
only accept one north-bound transport")`.

Option (a) as originally proposed — cfg-split the inner fn, replace
`block_in_place(...)` with a synchronous mirror — is what patch 0016
implements. Option (b) short-circuit-to-0 was not needed. Option (c)
`Handle::try_current` + fire-and-forget was inapplicable here (caller
is sync and must return the callback `Arc` synchronously).

**Downstream consequence.** After patch 0016 the demo clears
`RuntimeTransportEventHandler::new_unicast` and progresses strictly
further, then hits a distinct wasm-hostility class in
`TransportManager::notify_new_link_unicast`:
`tokio::task::spawn_blocking` at
`io/zenoh-transport/src/unicast/manager.rs:500` requires the
`rt-multi-thread` blocking pool that wasm lacks and panics with "OS
can't spawn worker thread: Not supported (os error 58)". Not
nested-block_on; a different pattern requiring a different fix. **Now
also RESOLVED, by patch 0017** — see
`docs/milestone-4b-spawn-blocking-audit.md` for the full audit and
fix rationale. Summary: both wasm-reachable `spawn_blocking` sites
(`notify_new_link_unicast` at manager.rs:500 and
`TransportUnicastUniversal::del_link` at
`unicast/universal/transport.rs:167`) are cfg-split so the wasm
branch inlines the sync `TransportPeerEventHandler` callback
directly. Native semantics unchanged; wasm semantics preserved
because `new_link` / `del_link` are sync methods and the native code
already awaited the `JoinHandle` (fix shape (a), "inline").

### 6.2 After the fix lands, re-run to verify subscribe/put/echo

**Status: PASSED.** With patches 0001-0017 applied, the demo
completes end-to-end and prints exactly the expected sequence:

- `[m4b] zenoh::open succeeded; session ready`
- `[m4b] subscriber declared on demo/m4b/echo`
- `[m4b] put 33 bytes on demo/m4b/echo`
- `[m4b] echo received on demo/m4b/echo: 33 bytes, payload matches`
- `[m4b] demo complete: PASS`, exit `0`.

M4b is closed at SUCCESS. `docs/milestone-4b-wasip2-tcp-interop.md`
§5 open question 3 is marked Resolved. Audit §5 step-7 has its
happy-path witness.

### 6.3 Post-open concerns to test once §6.2 works

- Publisher fragmentation over `WasiTcpLink::write` (short-writes
  on large buffers).
- Keep-alive handling with the router's default 10s lease.
- Concurrent subscribe + put on the same session — M2d §3.2's
  single-link-per-task assumption holds for establishment but is
  untested for post-open dispatch.
