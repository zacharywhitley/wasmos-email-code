---
milestone: M4a-native-zenohd-interop
date: 2026-07-30
topic: foundation
status: shipped
patches:
  - patches/0013-zenoh-link-external-canonical-key.patch
scripts:
examples:
  - crates/zenoh-wasm-m4a-demo
prerequisite_milestones:
  - M3-plan
  - M3-outer-reverse-adapter
  - M2c-native-link-adapter
followup_milestones:
  - M4b-end-to-end-run
summary: |
  Native `zenohd` interop via `transport_external` — first M3-loop
  consumer, a native binary that opens an upstream
  `LinkManagerUnicastTcp` link, wraps and registers it in
  `ExternalLinkRegistry`, and drives `zenoh::open` through the External
  dispatch path to talk to a real `zenohd`. Proves patch 0007's
  injection surgery is fidelity-preserving for arbitrary
  `LinkUnicastTrait` implementers and unblocks the portable
  wasip2/browser consumers. Landed as `crates/zenoh-wasm-m4a-demo/`;
  patch 0013 added `register_endpoint`/`canonical_key` ergonomics to
  close a lookup-key gap discovered during landing.
---
# Milestone 4a — Native `zenohd` interop through `transport_external`

Status: landed as `crates/zenoh-wasm-m4a-demo/`.

Companion to `docs/milestone-3-plan.md` §8 (which names M4a as the
first M3 consumer) and `docs/milestone-3-outer-reverse-adapter.md`
(the reverse-adapter crate M4a would use if the registered link were
portable). All line numbers refer to the pinned upstream submodule
commit `81c6c933b6e41d72a05f04c4442ef57717ddc72b` (tag `1.9.0`).
Submodule normalization at start of work: `git -C upstream/zenoh
describe --tags` printed `1.9.0` after a fresh
`git submodule update --init --recursive` — no reset required.

---

## 1. Framing — what M4a proves

`docs/milestone-3-plan.md` §8 defines M4a as: *"the registered
`Arc<dyn LinkUnicastTrait>` is produced by opening a real upstream TCP
link (via `LinkManagerUnicastTcp::new_link`) and not going through our
portable `Link` at all. Proves the M2c ↔ M3 loop end-to-end: a native
binary uses upstream's TCP link factory to talk to a `zenohd`, but the
session is opened through the `transport_external` path so the same
code compiles on wasm too. Sanity check that our injection point
doesn't lose fidelity for real transports."*

The demo is deliberately *not* a portable-link demo: no `MemoryLink`,
no `zenoh-wasm-link-external::PortableLink`, no `zenoh-wasm-link`
consumer at all. The registered link is upstream-native TCP end-to-end.
That isolates the M3 injection surgery (patch 0007's `LinkKind::External`
+ `ExternalLinkRegistry`) as the variable under test — if the demo
works, the surgery is fidelity-preserving for arbitrary
`LinkUnicastTrait` implementers. Anything portable that layers on top
(memory pair, `wasi:sockets/tcp`, browser `WebSocket`) then only needs
its own `LinkUnicastTrait` impl (that is exactly what `PortableLink`
supplies), because the injection point has already been shown to work.

Concretely M4a rules out three failure classes upfront:

1. **Locator/config parser rejects `ext/…` schemes.**
   `EndPoint::from_str("ext/zenohd-tcp")` and
   `config.insert_json5("connect/endpoints", "[\"ext/zenohd-tcp\"]")`
   both succeed today. The scheme is admitted at the EndPoint level
   because the parser is scheme-agnostic (`commons/zenoh-protocol/src/
   core/endpoint.rs:600-660`); it is admitted at the transport-manager
   level because patch 0007 registers `LinkKind::External` in
   `ALL_SUPPORTED_LINKS`.

2. **`LinkManagerUnicastExternal::new_link` cannot deliver an
   arbitrary link cleanly.** The registered `Arc` is taken (consumed)
   and wrapped in `LinkUnicast(NewLink::Single(...))` — the exact
   shape the transport layer expects from every other scheme
   (`io/zenoh-links/zenoh-link-tcp/src/unicast.rs:266-268` for the
   reference case).

3. **The Zenoh Init/Open FSM cares that its link was born inside the
   transport manager.** The FSM (`io/zenoh-transport/src/unicast/
   establishment/open.rs`) consumes only the abstract
   `TransportLinkUnicast`, which is built from a `LinkUnicast`. Origin
   is opaque; the demo confirms this.

---

## 2. What the demo does, step by step

Source: `crates/zenoh-wasm-m4a-demo/src/main.rs`.

1. **Init log.** `zenoh::init_log_from_env_or("info")` — same
   log-bootstrap the upstream examples use (`upstream/zenoh/examples/
   examples/z_put.rs:21`).

2. **Build a real upstream TCP link.**
   ```rust
   let (dummy_sender, _dummy_receiver) = flume::bounded(0);
   let tcp_manager = LinkManagerUnicastTcp::new(dummy_sender);
   let ep: EndPoint = "tcp/127.0.0.1:7447".parse()?;
   let link_unicast: LinkUnicast = tcp_manager.new_link(ep).await?;
   let link_arc: Arc<dyn LinkUnicastTrait> = (*link_unicast).clone();
   ```
   `LinkManagerUnicastTcp::new_link` opens a real
   `tokio::net::TcpStream` via `TcpSocketConfig::new_link` and returns
   `LinkUnicast(NewLink::Single(Arc<LinkUnicastTcp>))`.

3. **Register with the shared registry.**
   ```rust
   ExternalLinkRegistry::shared().register("ext/zenohd-tcp", link_arc);
   ```
   The key must match exactly what will appear in
   `config.connect.endpoints`; patch 0007's
   `LinkManagerUnicastExternal::new_link` calls
   `endpoint.to_locator().to_string()` and looks that up verbatim.

4. **Build a client-mode config.**
   ```rust
   let mut config = Config::default();
   config.insert_json5("mode", "\"client\"")?;
   config.insert_json5("connect/endpoints", "[\"ext/zenohd-tcp\"]")?;
   config.insert_json5("scouting/multicast/enabled", "false")?;
   config.insert_json5("scouting/gossip/enabled", "false")?;
   ```

5. **Open the session.** `zenoh::open(config).await?`. The path
   through the transport manager is:
   `Runtime::start_client → connect_peers → peer_connector →
   TransportManager::open_transport_unicast →
   new_link_manager_unicast (dispatches by scheme to
   LinkManagerUnicastExternal) → new_link (registry lookup) →
   open_link (Init/Open FSM)`. Exactly the call graph
   `docs/milestone-3-plan.md` §2 documented, with `External` in the
   dispatch arm instead of `Tcp` — even though the *underlying* link
   is TCP.

6. **Subscribe, put, echo.** Declare a subscriber on `demo/m4a/**`,
   sleep 200ms so zenohd installs the interest, put `"hello from M4a"`
   on `demo/m4a/echo`, then wait 5s for `subscriber.recv_async()` to
   return. Assert payload matches.

7. **Close.** `session.close().await` for symmetry — errors here are
   cosmetic.

---

## 3. How to run it manually

**Terminal A — start `zenohd`.** From the repo root:

```sh
# One-time build.
cargo build --release --manifest-path upstream/zenoh/zenohd/Cargo.toml

# Run zenohd bound to loopback, no multicast scouting so the demo's
# `no-scouting` client config doesn't cross-talk.
upstream/zenoh/target/release/zenohd --no-multicast-scouting -l tcp/127.0.0.1:7447
```

You should see something like:
```
INFO … Using ZID: <hex>
INFO … Zenoh can be reached at: tcp/127.0.0.1:7447
```

**Terminal B — run the demo.** From the repo root:

```sh
cargo run --manifest-path crates/zenoh-wasm-m4a-demo/Cargo.toml
```

Expected output (elided for the ZID and TCP source port):

```
[m4a-demo] Dialing `tcp/127.0.0.1:7447` via upstream LinkManagerUnicastTcp
[m4a-demo] TCP link up: src=tcp/127.0.0.1:52584 dst=tcp/127.0.0.1:7447 mtu=65328 reliable=true streamed=true
[m4a-demo] Registered link under key `ext/zenohd-tcp` in shared registry
[m4a-demo] Opening zenoh session via transport_external path (client mode)...
INFO … Using ZID: <hex>
[m4a-demo] Session open. zid=<hex>
[m4a-demo] Subscriber declared on `demo/m4a/**`
[m4a-demo] Put `demo/m4a/echo` = `hello from M4a`
[m4a-demo] Waiting up to 5s for echo through zenohd...
[m4a-demo] SUCCESS: subscriber received `hello from M4a` on key `demo/m4a/echo`
INFO … close session zid=<hex>
[m4a-demo] done
```

Exit code 0 on success, 1 on any failure, 2 if built without the
default `native` feature. See §6 for common failure modes.

**Dry-run mode**: `cargo run --manifest-path
crates/zenoh-wasm-m4a-demo/Cargo.toml -- --dry-run` skips the TCP
dial and `zenoh::open`, exercising only construction. Useful when
`zenohd` isn't reachable (e.g. inside a sandbox) but you still want
to prove the code compiles and the types line up.

---

## 4. The `ExternalLinkRegistry` API path

Patch 0007 (`patches/0007-zenoh-link-external.patch`) introduces the
crate `upstream/zenoh/io/zenoh-links/zenoh-link-external/`. The
surface the demo touches:

- `zenoh_link_external::ExternalLinkRegistry::shared() -> ExternalLinkRegistry`
  — process-wide `OnceLock`-backed singleton. All clones observe the
  same underlying `Arc<Mutex<HashMap<String, Arc<dyn LinkUnicastTrait>>>>`.
- `.register(&self, endpoint: &str, link: Arc<dyn LinkUnicastTrait>)`
  — inserts into the map. Overwrites any existing entry silently
  (documented behavior; callers wanting warn-on-collision must check
  first).
- `.register_endpoint(&self, endpoint: &EndPoint, link: Arc<...>)`
  (added by patch 0013) — the ergonomic path for callers who already
  own a typed `EndPoint`. Internally computes the canonical key via
  `canonical_key(endpoint)` before inserting, so the lookup performed
  by `LinkManagerUnicastExternal::new_link` (also `canonical_key`-
  based) is guaranteed to hit. Also `.register_locator(&Locator, ...)`
  for symmetry. Motivated by an ergonomic gap discovered while landing
  M4a: the original `.register(&str, ...)` required a caller to
  hand-copy the internal lookup formula
  (`endpoint.to_locator().to_string()`) — see §7 open question #2.
- `.take(&self, endpoint: &str) -> Option<Arc<dyn LinkUnicastTrait>>`
  — `pub(crate)`, used only by `LinkManagerUnicastExternal::new_link`.
  Consuming semantics: opening the same endpoint twice with only one
  registration is an error.
- `canonical_key(&EndPoint) -> String` /
  `canonical_key_from_locator(&Locator) -> String` (patch 0013) — free
  functions exposing the *exact* formula the internal lookup uses. Use
  these when the ergonomic `register_endpoint` /
  `register_locator` don't fit (e.g. debugging a lookup miss, or
  keying an outer-workspace side-table).

Callers wanting isolation across sessions construct their own
`ExternalLinkRegistry::new()` and thread it through
`LinkManagerUnicastExternal::with_registry`. The demo uses `shared()`
because it opens exactly one session.

The registry key is the *full* locator string (`ext/zenohd-tcp`),
matching what `LinkKind::try_from(&EndPoint)` will produce and what
`endpoint.to_locator().to_string()` returns inside `new_link`.

---

## 5. Error semantics

- **TCP dial fails** (`zenohd` not running, wrong address, firewall):
  `LinkManagerUnicastTcp::new_link` returns a
  `zenoh_result::Error` with a formatted `"Can not create a new TCP
  link bound to ..."`. The demo wraps this with a "is `zenohd`
  running?" hint and exits 1.
- **Missing registry entry**: never reached in the demo because we
  register before `zenoh::open`. If a caller registered the wrong key,
  `LinkManagerUnicastExternal::new_link` bails with
  `"no external link registered for ext/..."`.
- **Session-open handshake fails** (protocol mismatch, wrong zid,
  auth rejected): the FSM in `io/zenoh-transport/src/unicast/
  establishment/open.rs` produces its own diagnostic; the demo surfaces
  it as `"zenoh::open failed: {e}"`.
- **Echo timeout** (5s): the demo bails with a rich message naming
  the three likely root causes (unreachable zenohd, rejected session,
  no return route). In practice the first two would have failed
  earlier — the timeout arm is for the "wrong routing" case.

---

## 6. Verification

All from the repo root.

- `cargo check --manifest-path crates/zenoh-wasm-m4a-demo/Cargo.toml
  --target aarch64-apple-darwin` — clean, no warnings from our code.
- `cargo build --manifest-path crates/zenoh-wasm-m4a-demo/Cargo.toml
  --target aarch64-apple-darwin` — produces
  `crates/zenoh-wasm-m4a-demo/target/aarch64-apple-darwin/debug/m4a-demo`.
- Dry-run: `./target/aarch64-apple-darwin/debug/m4a-demo --dry-run`
  exits 0 with four `[m4a-demo] --dry-run:` lines.
- Live end-to-end: with `zenohd --no-multicast-scouting -l
  tcp/127.0.0.1:7447` running in another terminal, the demo prints
  the success trace in §3 and exits 0. Verified in the agent sandbox
  during landing: TCP link came up at `src=tcp/127.0.0.1:52584`
  `dst=tcp/127.0.0.1:7447`, session opened via `transport_external`,
  echo received in under 200ms.

The crate is a standalone workspace and is added to the outer
workspace's `workspace.exclude`. It is deliberately not a member for
the same Cargo 1.97.1 reason as `zenoh-native-link-adapter` and
`zenoh-wasm-link-external` — see
`docs/wasm-portability-audit.md` §12.

---

## 7. Open questions

1. **`NewLinkChannelSender` puzzle.** `LinkManagerUnicastTcp::new`
   requires a `NewLinkChannelSender = flume::Sender<LinkUnicast>`.
   Reading `io/zenoh-links/zenoh-link-tcp/src/unicast.rs`: on the
   *outbound* `new_link` path (lines 247-285) the sender is never
   touched — it is only used in `new_listener`'s spawned
   `accept_task` (line 310) to deliver freshly-accepted links back to
   the transport manager. Since M4a only opens outbound links, we
   synthesise the channel with `flume::bounded(0)` and drop the
   receiver immediately. The manager keeps the sender alive; nothing
   ever tries to send into a closed channel because we never call
   `new_listener`. Result: fully correct behavior, zero coupling to
   the transport manager. A follow-up milestone that wants to *listen*
   on an external-shell link would need to actually thread the
   receiver somewhere — e.g. spawn a task draining it into the
   registry or into a per-session dispatch queue. That is unnecessary
   for M4a but worth noting for M4b/M4c planning.

2. **Registry key vs endpoint address.** The registered key is the
   full locator string, so callers cannot "reserve a namespace" like
   `ext/pair-*` unless they also spell out the full key at
   registration time. Fine for M4a's one-endpoint case; if a future
   consumer wanted glob-based lookup it would need to either
   post-process the map on lookup or split the endpoint at the last
   `/` and use the tail as the key. Deferred — no shipping consumer
   needs it.

   **Ergonomic follow-up (patch 0013, landed).** A related sub-issue —
   the fact that key matching is byte-exact, so a caller who registers
   under `"ext/pair-42"` but ends up dispatching a config-decorated
   form (`"ext/pair-42#reliability=reliable"`) silently misses — was
   closed by patch 0013's `canonical_key` helper and the
   `ExternalLinkRegistry::register_endpoint` /
   `::register_locator` convenience methods. Callers that route
   through these can no longer diverge from the internal lookup
   formula. The glob/namespace piece above remains deferred.

3. **`session.close()` diagnostic noise.** On success the demo's
   `session.close().await` returns Ok, but the surrounding zenoh log
   emits `close session zid=…`. That is upstream default behavior; if
   the demo output gets noisier we may want to bump the default log
   level from `info` to `warn` and only surface INFO for the demo's
   own `[m4a-demo]` prefix. Not blocking.

4. **Feature gate for `test`.** The demo has no `#[cfg(test)]` unit
   tests — it *is* the test. If a follow-up wants unit coverage (e.g.
   confirm the dummy channel really is drop-safe), the `test` feature
   would need to be added to the standalone workspace's Cargo.toml.
   Straightforward.

5. **Follow-ups: M4b and M4c.** Same wiring, different link. M4b
   registers an `Arc<dyn LinkUnicastTrait>` built from a portable
   `wasi:sockets/tcp` link via `PortableLink::new`. M4c does the same
   for `web-sys::WebSocket`. Both are covered by
   `docs/milestone-3-plan.md` §8; M4a is the "canary" that made those
   downstream milestones tractable by confirming the injection point
   is fidelity-preserving before more variables are introduced.
