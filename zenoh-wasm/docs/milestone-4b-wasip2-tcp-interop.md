---
milestone: M4b-wasip2-tcp-interop
date: 2026-07-30
topic: foundation
status: shipped
patches:
  - patches/0012-zenoh-session-drop-wasm-fix.patch
  - patches/0014-zenoh-orchestrator-scouting-bail-refinement.patch
scripts:
examples:
  - crates/zenoh-wasm-m4b-demo
prerequisite_milestones:
  - M4b-spawn-blocking-audit
  - M2d-wasi-tcp-link
followup_milestones:
  - M4c-browser-websocket-link
summary: |
  Wasip2-native TCP interop prototype — `crates/zenoh-wasm-m4b-demo`
  opens a `wasi:sockets/tcp` connection via M2d's `WasiTcpLink`, wraps
  it through M3's `PortableLink` reverse adapter, registers with
  `ExternalLinkRegistry`, and drives `zenoh::open` through the External
  path to close the M2c+M3+M2d loop from the wasip2 side. Design record
  for the first end-to-end wasip2 consumer of upstream Zenoh; also
  landed patch 0012 (`Session::drop` nested-`block_on` fix) and patch
  0014 (scouting-bail refinement so client-mode with explicit
  `connect.endpoints` no longer trips the multicast-scouting stub).
---
# Milestone 4b — wasip2-native TCP interop

Status: prototype landed as `crates/zenoh-wasm-m4b-demo/`. Wasip2-target
binary that opens a `wasi:sockets/tcp` connection via `WasiTcpLink`, wraps
it as `LinkUnicastTrait`, registers with patch 0007's
`ExternalLinkRegistry`, and asks upstream `zenoh::open` to drive the
Init/Open handshake through the External path — the first end-to-end
consumer of the M2c+M3 loop from the wasip2 side.

All line numbers refer to the pinned upstream submodule commit
`81c6c933b6e41d72a05f04c4442ef57717ddc72b` (tag `1.9.0`). Submodule
`describe --tags` printed `1.9.0` on the first attempt after
`git submodule update --init --recursive upstream/zenoh` — no reset
required.

---

## 1. What M4b proves

M4a (running in parallel on the native side) already proves that a native
binary can build a link with upstream's own `LinkManagerUnicastTcp`, wrap
it via `zenoh_wasm_link_external::PortableLink`, register with
`ExternalLinkRegistry`, and open a Zenoh session through
`transport_external` — closing the loop from the native side.

M4b closes it from the wasip2 side. Same shape, but the link is *not* an
upstream one — it is `zenoh_wasm_link_wasi_tcp::WasiTcpLink` (Milestone
2d), a portable `Link` impl over `std::net::TcpStream` (which on wasip2
routes through `wasi:sockets/tcp`). The wrap-register-open flow is
identical:

```
WasiTcpLink::connect(addr)                     // M2d: portable Link
  → PortableLink::new(link)                    // M3 reverse adapter
  → ExternalLinkRegistry::shared().register("ext/zenohd-wasi-tcp", …)
  → zenoh::Config with connect.endpoints = ["ext/zenohd-wasi-tcp"]
  → zenoh::open(config).await
     → runtime.start() → connect_peers
     → LinkManagerUnicastExternal::new_link
     → registry.take("ext/zenohd-wasi-tcp")
     → open_link (Init/Open FSM) over our wasi TCP link
```

The bit that is genuinely new here — and could not be observed by M4a — is
that the byte pipe upstream Zenoh drives its handshake on is *the wasip2
guest's own TCP socket*, addressed by wasmtime through the WASI
capability grants (`-S inherit-network -S tcp`). Nothing in the graph
below `LinkManagerUnicastExternal::new_link` knows or cares that the
socket lives in a wasm sandbox. The M2d sync-in-async bridge (see §3
below) is what makes this transparent.

---

## 2. How to run it

Two-terminal recipe. Both terminals are on the host — the wasip2 guest
is what wasmtime launches.

**Terminal 1** — start a native `zenohd` on TCP loopback, with multicast
scouting disabled so the router does not chatter on the LAN:

```sh
cd upstream/zenoh
cargo run --release -p zenohd -- --no-multicast-scouting -l tcp/127.0.0.1:7447
```

You should see the log line
`INFO zenoh::net::runtime::orchestrator: Zenoh can be reached at: tcp/127.0.0.1:7447`.
Leave it running.

**Terminal 2** — build and run the wasip2 demo:

```sh
# Build the wasm component (release build; wasip2 target).
cargo build \
    --manifest-path crates/zenoh-wasm-m4b-demo/Cargo.toml \
    --target wasm32-wasip2 --release

# Run under wasmtime, granting the network capability.
wasmtime run -S inherit-network -S tcp -- \
    crates/zenoh-wasm-m4b-demo/target/wasm32-wasip2/release/zenoh-wasm-m4b-demo.wasm
```

The crate-local `.cargo/config.toml` also wires the same wasmtime
command up as the wasip2 `runner`, so `cargo run --manifest-path
crates/zenoh-wasm-m4b-demo/Cargo.toml --target wasm32-wasip2 --release`
does the wasmtime launch step for you.

Override the target address via `ZENOH_M4B_ADDR=host:port` before
launching wasmtime.

---

## 3. Design decisions specific to M4b

**3.1 `PortableLink` sourced from the shared M3-outer crate.**
*(Cleanup landed — the local re-derivation is gone.)*

Originally, M3-outer's `zenoh_wasm_link_external::PortableLink` was
exactly the reverse adapter this milestone needed, but its `src/lib.rs`
fired a `compile_error!` for `all(feature = "native", target_family =
"wasm")` — a guard written before patches 0007–0009 taught upstream
`zenoh-link-commons` / `zenoh-transport` to compile on `wasm32-wasip2`.
Post-patch, that guard was over-restrictive: on wasip2 we *do* want
`PortableLink` compiled in, and the upstream deps it needs now build
cleanly there. Milestone 4b was originally instructed not to modify
existing crates, so `src/portable_link.rs` re-derived the adapter
locally (~150 LOC, same locator scheme `ext/…`, same error mapping
`Closed → BrokenPipe io::Error`, same static `LinkAuthId::Tcp` — a
line-for-line mirror kept intentionally so the collapse would be
behaviour-preserving).

The compile-error guard has since been relaxed in the M4-fu batch that
preceded this cleanup (see `crates/zenoh-wasm-link-external/src/lib.rs`
around the historical-note comment; only the `native + !send` guard
remains). This crate now imports `PortableLink` directly from
`zenoh-wasm-link-external` under `default-features = false,
features = ["native", "send"]`, and `src/portable_link.rs` has been
deleted. The `optional = true` + `wasip2`-feature-gate pattern is
preserved on the new dep so the Cargo 1.97.1 workspace-inheritance bug
(§3.4) does not re-fire. No behavioural change (locator scheme, error
mapping, auth id, and priority-drop semantics are identical because
the local file was a verbatim mirror).

**3.2 M2d sync-in-async bridge, meet zenoh-transport.**
`docs/milestone-2d-wasi-tcp-link.md` §2/§3 chose "perform the blocking
`std::net` call inside the `async fn` body" (option E) because wasip2
lacks tokio-net, `spawn_blocking`, and a native `wasi:io/poll` reactor.
The future produced by each `Link` method resolves on first poll — no
waker registration, no `Pollable` observation, no concurrency between
links on one task.

Zenoh-transport's `open_link` FSM (`io/zenoh-transport/src/unicast/
establishment/open.rs`) is a strict request-response ping-pong on a
single link at a time, driven from one task per session. On native this
runs across tokio's I/O reactor; on our wasip2 shape it runs across
`WasiTcpLink`'s blocking read/write. The write is fine (immediate) and
the read blocks the whole guest until the peer replies. For a single
handshake sequence with a live peer that is exactly what upstream's FSM
expects — the read merely stalls the executor until data arrives,
returning the bytes upstream immediately. **No deadlock in the happy
path.** The single-task-per-link invariant §3.2 of the M2d doc calls out
is *already* how upstream drives establishment.

Where it hurts is when upstream tries to *time out* a read (via
`tokio::time::timeout` around a link op): the blocking read holds the
executor and the timer wheel cannot fire. In practice this makes the
transport's own connect-timeout knob unenforceable at the granularity of
a single read syscall. Documented, not fixed — the follow-up
`wasi:io/poll`-driven reactor called out in M2d §6.1 addresses it.

**3.3 `futures_executor::block_on` for the top-level.** Not tokio. On
wasm, `zenoh_runtime::ZRuntime::block_in_place` delegates to
`Handle::block_on` on one of its own tokio runtimes
(`upstream/zenoh/commons/zenoh-runtime/src/lib.rs:183-192`). Wrapping our
top-level future in `tokio::Runtime::block_on` would put us inside a
tokio runtime, and the nested `Handle::block_on` from `block_in_place`
would panic with "Cannot start a runtime from within a runtime".
`futures_executor::block_on` doesn't establish a tokio runtime context,
so zenoh's own runtimes are free to enter theirs.

**3.4 Cargo 1.97.1 workspace-inheritance bug.** Same shape M2c / M3-outer
land on: standalone workspace, optional path deps into `upstream/zenoh`
under a plain `[dependencies]` block, gated behind a default `wasip2`
feature. See `docs/wasm-portability-audit.md` §12 for the bug analysis.

---

## 4. Verification

- `cargo check --manifest-path crates/zenoh-wasm-m4b-demo/Cargo.toml
  --target wasm32-wasip2 --no-default-features --features link-memory`
  — clean (19 warnings, all pre-existing dead-code warnings from
  upstream `zenoh/src/net/runtime/orchestrator.rs`).
- `cargo build --manifest-path crates/zenoh-wasm-m4b-demo/Cargo.toml
  --target wasm32-wasip2 --release` — produces
  `target/wasm32-wasip2/release/zenoh-wasm-m4b-demo.wasm` (~6.9 MiB).
- **Connect-fail path** — running the binary under
  `wasmtime run -S inherit-network -S tcp` with no listener on
  `127.0.0.1:7447` prints the `[m4b] error: wasi:sockets/tcp connect to
  … failed: link i/o error: Connection refused` diagnostic, its three
  hint lines, and exits `1`. Verified.
- **Dial + wrap + register + config-build path** — with a listener on
  `127.0.0.1:7447` (both `nc -l 7447` and a real `zenohd`), the binary
  successfully prints the connected / wrapped / registered / config
  diagnostics, then invokes `zenoh::open(config).await`. Verified
  end-to-end up to that call.
- **`zenoh::open` completion** — the demo does not reach the
  subscriber-declare step against either `nc` (as expected: no handshake
  peer) or `zenohd v1.9.0` (unexpected: see §5 open question 1). With
  patch 0012 applied (see §5.1) the `Session::drop` nested-block_on
  panic is gone — the demo now exits cleanly with the underlying
  `bail!` from patch 0011's scouting stub surfacing as the diagnostic
  ("Multicast scouting is not available on wasm targets"). That
  scouting-stub error is itself a wasm portability follow-up: on wasm
  we cannot participate in the multicast SCOUT/HELLO exchange, but
  `runtime.start()` currently reaches the scouting path even in
  Client mode with explicit connect endpoints. Follow-up: gate the
  scouting call on the current runtime configuration so pure-client
  wasm configurations bypass it. The `Session::drop` panic itself is
  resolved. *(Follow-up: addressed by patch 0014 — see below.)*
- **`zenoh::open` past scouting** — with `patches/0014-zenoh-
  orchestrator-scouting-bail-refinement.patch` applied on top of
  0011+0012, the wasm `start_client` no longer bails on the default
  `scouting.multicast.enabled = true` when the caller has already
  supplied explicit `connect.endpoints`. It mirrors native's
  else-branch semantics: peers-non-empty is the primary path (scouting
  is only a fallback that isn't available on wasm), so an explicit
  `ext/zenohd-wasi-tcp` endpoint now flows into `connect_peers →
  peer_connector → open_transport_unicast →
  LinkManagerUnicastExternal::new_link` without ever tripping the
  scouting bail. Against `nc -l 7447` the failure surface moves
  deeper into the Zenoh Init/Open FSM (expected — `nc` will never
  reply with a valid `Init` frame); against a real `zenohd` the
  handshake proceeds. Only the peers-empty + scouting-enabled
  configuration still bails (with a clearer diagnostic naming
  `connect.endpoints`), and the peers-empty + scouting-disabled path
  reuses native's exact wording ("No peer specified and multicast
  scouting deactivated!").

---

## 5. Open questions

1. **`Session::drop`'s nested `block_on`.** *(Resolved — landed as
   patch 0012.)* The demo demonstrated every step through `zenoh::open`
   but bumped into an upstream-side wasm bug in the error path:
   `Session::drop` unconditionally called `self.close().wait()`, which
   on wasm delegates to `Handle::block_on` (patch 0001 taught
   `ZRuntime::block_in_place` — the funnel `CloseBuilder::wait` sits
   on top of — to fall back to `block_on` because tokio's
   `block_in_place` is `rt-multi-thread`-only). If the session drop
   happened inside another `Handle::block_on` scope (which it does when
   `Session::new`'s inner `runtime.start().await?` fails), the nested
   block_on panicked with "Cannot start a runtime from within a
   runtime". Fix in `patches/0012-zenoh-session-drop-wasm-fix.patch`:
   cfg-split `impl Drop for Session` — native impl is unchanged; wasm
   impl checks `tokio::runtime::Handle::try_current()` and, on `Ok`,
   spawns the close future as fire-and-forget on the current handle
   (the outer `block_on` keeps the runtime alive long enough for the
   task to make progress; the `ZRuntimePool` keeps the task
   addressable afterwards). On `Err`, log a warning and skip — callers
   who need a clean close on wasm must invoke `session.close().await`
   explicitly before the last strong reference is dropped. Verified
   with `nc -l 7447` as the "handshake never completes" peer: the
   demo now surfaces the real underlying error (patch 0011's scouting
   stub `bail!` propagates cleanly) and exits `1` via
   `std::process::exit`, instead of trapping in
   `Session::drop`. Chose option (a) from the design menu; option (b)
   was not needed because `CloseBuilder` already implements
   `IntoFuture`, so the future can be extracted without any upstream
   refactor.

2. **Compile-error relaxation on `zenoh-wasm-link-external`.** With
   patches 0007–0009 landed, upstream `zenoh-link-commons` compiles
   cleanly on wasip2. M3-outer's `all(feature = "native",
   target_family = "wasm")` compile_error should be relaxed to
   `all(feature = "native", target_family = "wasm",
   not(target_os = "wasi"))` — or removed entirely with a runtime
   caveat in the doc. Once relaxed, `src/portable_link.rs` in this
   crate becomes redundant.

3. **Real end-to-end proof.** *(Resolved — M4b is verified fully
   end-to-end as of patch 0017.)* With the full 17-patch chain
   (0001-0017) applied and `scripts/m4b-e2e.sh` re-run:

   - Client (`wasmtime run -S inherit-network -S tcp`) exits `0` and
     prints, in order, `[m4b] wasi:sockets/tcp connected …`,
     `[m4b] zenoh::open succeeded; session ready`, `[m4b] subscriber
     declared on demo/m4b/echo`, `[m4b] put 33 bytes on
     demo/m4b/echo`, `[m4b] echo received on demo/m4b/echo: 33 bytes,
     payload matches`, `[m4b] demo complete: PASS`.
   - Server (`zenohd` 1.9.0 with the same patch chain) traces the
     full Init/Open FSM (`InitSyn / InitAck / OpenSyn / OpenAck /
     New transport opened between …`) and then logs a clean
     "early eof" as the client tears the TCP link down at end of
     `main`.

   The two follow-ups that resolved this were:

   - **Patch 0016** (see `docs/milestone-4b-nested-block-on-audit.md`)
     — eliminated the nested-`Handle::block_on` panic pattern in
     `zenoh/src/net/runtime/mod.rs`, letting the client progress
     past `RuntimeTransportEventHandler::new_unicast` after a
     successful handshake.
   - **Patch 0017** (see `docs/milestone-4b-spawn-blocking-audit.md`)
     — cfg-split `tokio::task::spawn_blocking` sites reachable from
     the wasm client demo path (`TransportManager::notify_new_
     link_unicast` at `io/zenoh-transport/src/unicast/manager.rs:500`
     and `TransportUnicastUniversal::del_link` at `io/zenoh-transport/
     src/unicast/universal/transport.rs:167`) so the wasm halves
     inline the sync `TransportPeerEventHandler` callbacks directly
     instead of hitting tokio's `rt-multi-thread`-only blocking pool
     (which does not exist on wasip2).

   Milestone 4b is closed: the M2c ↔ M3 ↔ M2d wasm portability chain
   has a live end-to-end witness against a real Zenoh 1.9.0 router
   over `wasi:sockets/tcp`.
