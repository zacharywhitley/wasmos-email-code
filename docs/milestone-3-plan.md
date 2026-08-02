---
milestone: M3-plan
date: 2026-07-29
topic: foundation
status: design-only
patches:
scripts:
examples:
prerequisite_milestones:
  - M2-link-abstraction
followup_milestones:
  - M3-outer-reverse-adapter
  - M4a-native-zenohd-interop
summary: |
  Session-open plumbing plan — design record for teaching upstream's
  `zenoh::open` path to accept a portable `Link` impl produced by
  the M2 crates, keyed off pinned submodule commit `81c6c93` (tag
  1.9.0). Traces the current call graph through `RuntimeBuilder`,
  `TransportManager`, and `open_transport_unicast`, and recommends
  strategy (a): a new `LinkKind::External` variant plus an
  `ExternalLinkRegistry` in a new `zenoh-link-external` crate,
  later realised by M3-outer and patch 0007.
---
# Milestone 3 — Session-open plumbing for a portable `Link`

Status: design plan (no code). Written after M2a–M2d landed. Directly
addresses `docs/wasm-portability-audit.md` §5 step 7 and §10.5, which
identifies the top-level `zenoh` crate's inability to consume a
non-`zenoh-link-commons`-typed link as the blocker for
`cargo check -p zenoh --no-default-features --features client,link-memory
--target wasm32-wasip2`.

All line numbers refer to the pinned submodule commit
`81c6c933b6e41d72a05f04c4442ef57717ddc72b` (tag `1.9.0`).
Submodule normalization at start of work: `git -C upstream/zenoh
describe --tags` printed `1.9.0` on first attempt — no reset required.

---

## 1. Framing

Audit §5 step 7 asks that the top-level `zenoh` crate compile clean on
`wasm32-wasip2` and `wasm32-unknown-unknown` with `--features
client,link-memory`. Milestones 1a–1c cleared the *runtime* wasm
hostilities via patches 0001–0006 (tokio featureset, filesystem, task
runtime). Milestones 2a–2d built the *portable-link* abstractions in
crates we own (`zenoh-wasm-link`, `-memory`, `-wasi-tcp`, and the
`zenoh-native-link-adapter` bridge). What has not yet happened is any
plumbing: the top-level `zenoh` crate still constructs its links
exclusively through `zenoh-link-commons`-typed factories keyed off
config-supplied endpoint URIs (`tcp/host:port`, `ws/host:port`, …) —
none of which are reachable on wasm. Milestone 3 is the work of
teaching upstream's session-open path to accept a portable `Link` impl
that our own crates supply, so that `zenoh::open(config)` on
`wasm32-wasip2` can succeed against a caller-supplied `MemoryLink` (or,
later, a `wasi:sockets/tcp` link) without ever entering the socket2/
tokio-net code paths that we have already gated out.

---

## 2. Current architecture: the session-open call graph (1.9.0)

Traced end-to-end. Every line reference is verifiable in the pinned
submodule.

1. **Entry point.** `zenoh::open(config)` at
   `upstream/zenoh/zenoh/src/api/session.rs:3530` returns an
   `OpenBuilder<TryIntoConfig>`. Re-exported from
   `upstream/zenoh/zenoh/src/lib.rs:287` as `zenoh::open`.

2. **Builder.** `OpenBuilder` at
   `upstream/zenoh/zenoh/src/api/builders/session.rs:41-101`. Its
   `IntoFuture` impl (`session.rs:104-115`) drives `.wait()`
   (`session.rs:90-101`), which parses the config and calls
   `Session::new(config, shm_clients)`.

3. **`Session::new`** at
   `upstream/zenoh/zenoh/src/api/session.rs:1431-1456`. This is the
   entire funnel:
   - line 1440: `let mut runtime = RuntimeBuilder::new(config);`
   - line 1445: `let mut runtime = runtime.build().await?;`
   - line 1447: `let session = Self::init(runtime.clone().into(), …).await;`
   - line 1453: `runtime.start().await?;`
   - line 1454: `Ok(session)`

4. **`RuntimeBuilder::build`** at
   `upstream/zenoh/zenoh/src/net/runtime/mod.rs:602-727`. Constructs the
   `TransportManager` (line 653) with
   `TransportManager::builder().from_config(&config).await?…build(…)?`.
   No endpoints are dialed here; only listeners registered, plugins
   loaded, SHM initialized. Returns a `Runtime` whose `TransportManager`
   is the sole handle onto every link-establishment path.

5. **`Runtime::start`** at
   `upstream/zenoh/zenoh/src/net/runtime/orchestrator.rs:125-131`
   dispatches on `whatami`:
   `Client → start_client`, `Peer → start_peer`, `Router → start_router`.

6. **`start_client`** at `orchestrator.rs:133-202`. Reads
   `config.connect().endpoints().client()` (line 143-148) to get the
   list of `EndPoint`s. On the happy client path (no scouting, one
   configured peer) it lands at line 200: `self.connect_peers(&peers,
   true).await`.

7. **`connect_peers`** at `orchestrator.rs:333-351` wraps a timeout
   around `connect_peers_impl` (`:353`), which for `single_link=true`
   calls `connect_peers_single_link` (`:361`). That iterates and calls
   `self.peer_connector(endpoint).await` (`:374`).

8. **`peer_connector`** at `orchestrator.rs:424-442` is a one-liner
   wrapper around `self.manager().open_transport_unicast(peer.clone()).
   await`. The `manager()` accessor at `runtime/mod.rs:759-761` returns
   the `TransportManager` built in step 4.

9. **`TransportManager::open_transport_unicast`** at
   `upstream/zenoh/io/zenoh-transport/src/unicast/manager.rs:783-826`.
   Three real operations:
   - line 799: `let manager = self.new_link_manager_unicast(&endpoint).
     await?;` — gets or creates a per-scheme `LinkManagerUnicast`.
   - line 819: `manager.new_link(endpoint.clone()).await` — the actual
     dial.
   - line 820: `super::establishment::open::open_link(endpoint, link,
     self).await` — hands the link into the Init/Open FSM.

10. **`new_link_manager_unicast`** at `unicast/manager.rs:333-354`
    validates the scheme against `self.config.supported_links` (line
    336) and, if not already cached, calls
    `LinkManagerBuilderUnicast::make(self.new_unicast_link_sender.
    clone(), endpoint)` (line 350).

11. **`LinkManagerBuilderUnicast::make`** at
    `upstream/zenoh/io/zenoh-link/src/lib.rs:371-409`. This is the
    scheme dispatch — a `match` on `LinkKind::try_from(endpoint)?` with
    one arm per feature-gated scheme (`Tcp`, `Udp`, `Tls`, `Quic`,
    `QuicDatagram`, `Ws`, `Serial`, `UnixSock`, `UnixPipe`, `Vsock`).
    Each arm returns `Arc::new(LinkManagerUnicast<Scheme>::new(_manager))
    as Arc<dyn LinkManagerUnicastTrait>`.

12. **Per-scheme `LinkManagerUnicastTrait::new_link`** — for TCP that's
    `LinkManagerUnicastTcp::new_link` in `io/zenoh-links/zenoh-link-tcp/
    src/unicast.rs`. It parses the endpoint, opens a `tokio::net::
    TcpStream` (via `TcpSocket`), builds a `LinkUnicastTcp`, arcs it,
    wraps in `LinkUnicast(NewLink::Single(...))` and returns.

13. **`LinkUnicast`** at `io/zenoh-link-commons/src/unicast.rs:46-55` is
    the transport-facing byte-pipe handle:
    `LinkUnicast(pub NewLink)` where `NewLink::Single(Arc<dyn
    LinkUnicastTrait>)` or `NewLink::MixedReliability { reliable,
    best_effort }`. `LinkUnicastTrait` at `unicast.rs:57-74` is the trait
    M2c's adapter already wraps.

14. **`open_link`** at
    `io/zenoh-transport/src/unicast/establishment/open.rs:620-…` wraps
    `LinkUnicast` in `TransportLinkUnicast`, runs the seven-step Zenoh
    Init/Open handshake FSM against it, and returns a
    `TransportUnicast` which the transport-manager registers, hooks
    into `RuntimeTransportEventHandler` (defined at
    `runtime/mod.rs:884-…`), and hands back to `peer_connector`.

**Key structural finding.** The link-scheme dispatch (steps 10–12) is
the *only* code path that constructs a concrete `LinkUnicast`. It is
already cleanly abstracted behind `LinkManagerUnicastTrait` (a small,
object-safe trait — `unicast.rs:32-38`). Everything above step 13 —
transport establishment, session state, primitives — consumes only
`LinkUnicast(Arc<dyn LinkUnicastTrait>)` and knows nothing about
sockets. That means we do **not** need to touch the transport
establishment or session layers to inject a portable link. The
narrowest possible surgery lives at the scheme-dispatch line.

---

## 3. Injection strategies analyzed

### (a) Per-scheme LinkManager — add `LinkKind::External` (or `Mem`)

Shape: extend the `LinkKind` enum at
`io/zenoh-link/src/lib.rs:85-96` with a new feature-gated variant, add
matching arms to `try_from(&Locator)` (`:136-189`),
`ALL_SUPPORTED_LINKS` (`:199-220`), `LocatorInspector`
(`:222-303`), `LinkConfigurator` (`:304-365`),
`LinkKind::new_supported_links` (`:98-134`), and — critically —
`LinkManagerBuilderUnicast::make` (`:371-409`).

The new arm returns an `Arc<dyn LinkManagerUnicastTrait>` whose
`new_link` consults a process- or manager-scoped registry keyed by
`EndPoint` (or by locator suffix, e.g. `mem/pair-42`). The registry is
populated by the caller before calling `zenoh::open`: the caller
constructs a `MemoryLink` pair, arcs one endpoint through our reverse
adapter (§4b) into an `Arc<dyn LinkUnicastTrait>`, and registers it
under whatever URI they then place in `config.connect.endpoints`.

Reverse-adapter direction: **M2c wraps upstream's `LinkUnicastTrait` as
our `Link`**; M3's reverse adapter wraps our `Link` as upstream's
`LinkUnicastTrait`. The adapter shape mirrors M2c/`adapter.rs`:
per-call `Option<Priority>` is ignored; string-shaped addresses on our
side become synthetic `Locator("mem/pair-N")` via
`Locator::new("mem", …)`; `is_reliable`/`is_streamed` pass through;
`get_auth_id` returns a static default; `get_interface_names` returns
`vec![]`; MTU passes through with the same `u16 → BatchSize` narrowing
M2c's `mtu()` uses.

Patch surface: one new variant + ~9 match arms across ~4 files in
`io/zenoh-link/src/lib.rs`; one new module (or crate)
`zenoh-link-external` under `io/zenoh-links/` that owns the registry
and the `LinkManagerUnicastExternal` impl; feature declarations in
`io/zenoh-link/Cargo.toml`, `io/zenoh-transport/Cargo.toml`, and the
top-level `zenoh/Cargo.toml`. Estimated 250–400 LOC.

Pros: sits at the exact narrow choke-point identified in §2; no
changes to `Session`, `Runtime`, `TransportManager`, `open_link`, or
any establishment code; upstream-shaped so plausibly upstreamable if
we ever want to; scope isolated to `io/zenoh-link*` + Cargo.toml
plumbing.

Cons: the registry is a global-ish thing (or must be threaded through
a factory closure attached to `TransportManagerConfig`); ergonomically
awkward — the caller has to invent a URI, register a link under it,
and put that URI in `config.connect.endpoints` before calling `open`.

### (b) Injectable link factory — `Session::open_with_link(config, link)`

Shape: add a new public entry point beside `zenoh::open` that takes
`config` plus a pre-built `LinkUnicast` (or a factory that produces
one), skips `Runtime::start`'s `connect_peers` traversal, and drives
`open_link` directly.

Concretely: `Session::open_with_link` still needs
`RuntimeBuilder::build()` to run (that's where the `TransportManager`,
`Gateway`, etc. come from), but it bypasses `Runtime::start()` (or
substitutes a new `start_with_link` variant) so the `orchestrator.rs`
code path is untouched at runtime. Inside, it calls
`manager.open_transport_unicast_from_link(link)` (new method — a
minor refactor of `open_transport_unicast`'s body starting at
`unicast/manager.rs:817` that skips lines 799 and 819 and jumps
straight to `open_link`).

Patch surface: new method on `TransportManager` (~40 LOC in
`unicast/manager.rs`), new method or variant of `Session::new`
(~30 LOC in `session.rs`), new builder/entry-point in `builders/
session.rs` and `api/session.rs` (~50 LOC), plus documentation.
Estimated 150–250 LOC across ~4 files. Zero changes to `zenoh-link*`.

Pros: cleanest caller ergonomics — hand `open_with_link` a `Link` and
you get a `Session`, no URI-registry choreography; no new
`LinkKind` variant or scheme-dispatch surgery; naturally single-peer
and thus a great fit for client-mode wasm.

Cons: deeper into public API — `Session`, `TransportManager`, and the
builder module all change; puts us on the hook to keep a parallel
non-orchestrator path working across upstream changes (`Runtime::
start`'s peer-connector, retry, and reconnect logic is real code); and
if we ever want more than one peer per session we've built the wrong
shape.

### (c) Feature-gated stub `link-memory`

Shape: add `link-memory` to `zenoh`, `zenoh-transport`, and `zenoh-link`
that, when active, cfg-out-ifies the normal `LinkManagerBuilderUnicast::
make` dispatch and substitutes a fixed-memory-link factory. The
top-level `zenoh` crate's `Session::new` grows a `#[cfg(feature =
"link-memory")]` branch that pre-populates the config with a magic
endpoint and pre-registers a memory link at that endpoint.

Patch surface: comparable to (a) but the cfg-gates are load-bearing
for correct compilation, not just link availability. The feature would
have to be present or absent in specific combinations for the crate to
compile at all.

Pros: smallest total LOC when only the memory case matters.

Cons: `link-memory` becomes a compilation gate rather than an *added*
capability, which is what the `transport_*` features are today. That's
a departure from the upstream feature convention and would make
future `link-wasi-tcp` or `link-browser-ws` additions require another
feature-family redesign. Also: hides the design in cfg-gates rather
than expressing it as data (a new `LinkKind`), which will make
diagnostic errors on wasm harder to reason about.

---

## 4. Recommendation

**Adopt strategy (a).** Add `LinkKind::External` behind a new
`transport_external` feature in `zenoh-link` and `zenoh-transport`; add
a top-level `link-memory` feature in the `zenoh` crate that turns on
`transport_external` and wires a `MemoryLink::pair()` at session-open
time.

Rationale, ordered by weight:

1. **Smallest surgery at the correct architectural layer.** The scheme
   dispatch at `io/zenoh-link/src/lib.rs:371-409` is a self-describing
   registration table — extending it is what upstream already does for
   every new transport (see the `transport_ws`, `transport_serial`,
   `transport_vsock` history in `git log`). Our extension is
   isomorphic. `Session`, `TransportManager`, and `open_link` remain
   untouched.

2. **Matches M2c's shape.** M2c already established the "small
   translation adapter" pattern in the outer workspace (§4 option (a)
   of `docs/milestone-2-link-abstraction.md`). M3 reverses the
   direction. Symmetry keeps the mental model simple: adapter crates
   are where trait-vocabulary translation happens; upstream stays
   uninformed of our trait.

3. **Composes with a future WASI/browser link.** When M4 (§8 below)
   wants to plug in a `wasi:sockets/tcp`-backed link or a WebSocket
   browser link, the same `transport_external` feature + registry
   mechanism accepts it. `link-memory` is one recipe; `link-wasi-tcp`
   and `link-browser-ws` are other recipes.

4. **Preserves upstream-native paths.** `--no-default-features
   --features transport_tcp` still works exactly as today on native.
   The `External` variant is only reachable when its feature is
   requested.

5. **Ergonomic warts are isolated.** The URI-registry choreography — the
   only real cost — lives in `zenoh-link-external`'s public API. We
   own the ergonomics by wrapping registration behind a helper API in
   our own workspace (e.g. `zenoh_wasm_session::open_with_memory_pair()`
   from a follow-up milestone).

Strategy (b) is rejected as "too much public API for too specific a
use case" — it prescribes single-peer sessions and requires a
parallel session-open path we'd have to keep in sync with upstream.
Strategy (c) is rejected as feature-hostile — it makes `link-memory`
load-bearing for compilation rather than for capability.

---

## 5. Feature design

### 5.1 The `transport_external` feature (upstream-added, not user-facing)

- **`io/zenoh-link/Cargo.toml`.** Add `transport_external =
  ["zenoh-link-external"]` alongside the other `transport_*` entries at
  line 31-42. Add a matching optional dep `zenoh-link-external = {
  workspace = true, optional = true }` in the `[dependencies]` block.
- **`io/zenoh-links/zenoh-link-external/`** — new crate. Provides
  `pub const EXTERNAL_LOCATOR_PREFIX: &str = "ext";`,
  `pub struct ExternalLocatorInspector;` (mirrors sibling
  `TcpLocatorInspector`, always returns `is_reliable=true`,
  `is_multicast=false` for the demo — real reliability comes from the
  registered link), `pub struct LinkManagerUnicastExternal { registry:
  ExternalLinkRegistry, sender: NewLinkChannelSender }` implementing
  `LinkManagerUnicastTrait`. Its `new_link(endpoint)` looks up the
  endpoint (by full string) in `registry`, atomically takes the link,
  wraps as `LinkUnicast(NewLink::Single(link))`, returns. Missing entry
  → `bail!("no external link registered for {endpoint}")`.
- **`ExternalLinkRegistry`** shape: `Arc<Mutex<HashMap<String,
  Arc<dyn LinkUnicastTrait>>>>` — a `Mutex` (not `AsyncMutex`) because
  registration is a one-shot synchronous operation before `open`.
  Exposed as `pub fn register(endpoint: &str, link: Arc<dyn
  LinkUnicastTrait>)` and `pub fn shared() -> ExternalLinkRegistry`
  (a `LazyLock`-backed process-wide default) — plus a
  `ExternalLinkRegistry::new()` for callers wanting isolation.
- **`canonical_key` helper (patch 0013).** The registry lookup inside
  `LinkManagerUnicastExternal::new_link` is a byte-exact `HashMap`
  probe — no stripping, no normalisation. Patch 0007's original API
  forced the caller to hand-code the lookup formula
  (`endpoint.to_locator().to_string()`) at registration time and pray
  it never drifted from upstream's internal computation. Patch 0013
  closes that gap by adding:
  - `pub fn canonical_key(endpoint: &EndPoint) -> String` —
    single source of truth. `new_link` calls it on lookup, so any
    caller that also routes through `canonical_key` at registration is
    guaranteed to hit.
  - `pub fn canonical_key_from_locator(locator: &Locator) -> String` —
    same, starting from a `Locator`.
  - `ExternalLinkRegistry::register_endpoint(&EndPoint, Arc<...>)` and
    `::register_locator(&Locator, Arc<...>)` — convenience wrappers
    that compute the key internally. Prefer these when the caller
    already owns a typed `EndPoint` / `Locator`; fall back to raw
    `.register(&str, ...)` only when the caller genuinely starts from
    a `&str` (e.g. an unparsed config-file entry).

  In concrete terms, `canonical_key` strips the `#…` config tail (the
  `From<EndPoint> for Locator` chain truncates at `CONFIG_SEPARATOR`)
  but preserves protocol, address, and `?key=value;…` metadata. So a
  caller registering under `"ext/pair-42"` and dispatching through
  `"ext/pair-42#reliability=reliable"` now lands correctly. The M4a
  demo (`crates/zenoh-wasm-m4a-demo/`) and M4b's forthcoming
  `wasi:sockets/tcp` variant both benefit — they parse endpoints via
  `EndPoint::from_str` or `Config`, so `register_endpoint` gives them
  hit-first-time semantics without hand-copying the formula.
- **`io/zenoh-link/src/lib.rs`.** New variant `LinkKind::External` at
  `:85-96` (cfg-gated on `transport_external`); new match arm in
  `new_supported_links` at `:98-134`; new arm in `TryFrom<&Locator>`
  at `:136-189` matching `EXTERNAL_LOCATOR_PREFIX`; new entry in
  `ALL_SUPPORTED_LINKS` at `:199-220`; new field + methods in
  `LocatorInspector` at `:222-303`; new arm in
  `LinkManagerBuilderUnicast::make` at `:371-409` that constructs the
  `LinkManagerUnicastExternal` from `ExternalLinkRegistry::shared()`.
- **`io/zenoh-transport/Cargo.toml`.** Add `transport_external =
  ["zenoh-link/transport_external"]` at line 27-53.
- **`zenoh/Cargo.toml`.** Add `transport_external =
  ["zenoh-transport/transport_external"]` to the `[features]` block
  at line 31-84.

### 5.2 The `link-memory` feature (user-facing convenience)

- **`zenoh/Cargo.toml`.** Add `link-memory = ["transport_external"]`.
  No new deps — the actual memory-link plumbing lives in our own
  outer workspace, not upstream.
- **Consumer contract.** With `--features client,link-memory` the user
  writes:
  ```
  // in our outer workspace
  let (a, b) = MemoryLink::pair();
  let upstream_a: Arc<dyn LinkUnicastTrait> =
      Arc::new(zenoh_wasm_native_link_adapter_reverse::from_portable(a));
  let endpoint: EndPoint = "ext/pair-42".parse()?;
  // register_endpoint (patch 0013) canonicalises for us — the key here
  // matches whatever endpoint.to_locator().to_string() would produce
  // inside LinkManagerUnicastExternal::new_link on the lookup side.
  zenoh_link_external::ExternalLinkRegistry::shared()
      .register_endpoint(&endpoint, upstream_a);
  let mut config = zenoh::Config::default();
  config.connect.endpoints.set(vec![endpoint]);
  config.set_mode(WhatAmI::Client);
  let session = zenoh::open(config).await?;
  // `b` is now the peer-side; hand to a mock router or a test peer.
  ```
  (The wrapping helper `zenoh_wasm_native_link_adapter_reverse` — name
  TBD; the crate is unrelated to `zenoh-native-link-adapter` which
  wraps in the opposite direction — is Milestone 3 outer-workspace
  work; see §7.)

### 5.3 The `client` feature (aspirational, currently absent)

Upstream has no `client` feature today. `WhatAmI::Client` is a runtime
value read from `config.mode()` (`orchestrator.rs:127`), and the
router/peer paths are unconditionally compiled. Introducing a compile-
time `client` feature that gates out `start_peer`/`start_router` and
the multicast scouting path would be a big cfg diff for small benefit,
because those functions do compile once patches 0001–0006 are applied
and only *fail to reach anything* on wasm (they'd never be called
under `WhatAmI::Client`).

**Recommendation:** add `client` in `zenoh/Cargo.toml` as a documented
*marker* feature that expands to `[]` today, and treat it as a
placeholder for "the profile that will compile on wasm." That keeps
the audit's `--features client,link-memory` invocation working today
and lets us cfg-narrow later once we know which files are actually
hostile.

Composition summary:
- `client` alone: no-op today (deliberately). May grow cfg-gates
  later.
- `link-memory` alone: enables `transport_external`, no memory-link
  code compiled unless we add a compile-out helper.
- `client, link-memory` on `wasm32-wasip2`: the audit's exit
  invocation. Requires §6 to succeed.

### 5.4 What patches this milestone must land

M3 requires *two* patches to `upstream/zenoh/` alongside the outer-
workspace work:

- **`patches/0007-zenoh-link-external.patch` — LANDED.** The scheme
  addition described in §5.1. 542 lines across 7 files: new crate
  `io/zenoh-links/zenoh-link-external/` (`Cargo.toml` + `src/lib.rs`
  hosting `EXTERNAL_LOCATOR_PREFIX = "ext"`, `ExternalLocatorInspector`,
  `ExternalLinkRegistry` with `new`/`shared`/`register`/`take`, and
  `LinkManagerUnicastExternal` implementing `LinkManagerUnicastTrait` +
  `ConstructibleLinkManagerUnicast<()>`); the ~9 match arms across
  `io/zenoh-link/src/lib.rs` (new `LinkKind::External` variant + arms in
  `new_supported_links`, `TryFrom<&Locator>`, `ALL_SUPPORTED_LINKS`,
  `LocatorInspector` struct field + `is_reliable` + `is_multicast`, and
  `LinkManagerBuilderUnicast::make`); feature plumbing in
  `io/zenoh-link/Cargo.toml` (`transport_external = ["zenoh-link-external"]`
  and matching optional dep), `io/zenoh-transport/Cargo.toml`
  (`transport_external = ["zenoh-link/transport_external"]`),
  `zenoh/Cargo.toml` (adds `transport_external` and user-facing
  `link-memory = ["transport_external"]`), and workspace-root
  `Cargo.toml` (new member + `[workspace.dependencies]` entry).
  Verifications (0001-0011 chain applied, plus 0007 chain-inserted): `cargo
  check -p zenoh-link-external` clean on both `aarch64-apple-darwin` and
  `wasm32-wasip2`; `cargo check -p zenoh --no-default-features --features
  transport_external --target aarch64-apple-darwin` clean; `cargo check
  -p zenoh --no-default-features --features link-memory --target
  wasm32-wasip2` clean (warnings only, no errors — the audit's §5 step 7
  exit criterion for `client,link-memory` is now met on wasip2 modulo the
  `client` marker feature the plan defers). Independently useful;
  upstreamable.

- **`patches/0008-socket2-wasm-cfg.patch` — LANDED (regenerated).**
  Cargo.toml gating of `socket2` in `io/zenoh-link-commons` and
  top-level `zenoh`, plus cfg-gating of `set_dscp` and its ancillary
  imports in `io/zenoh-link-commons/src/dscp.rs`, plus cfg-gating of
  `pub mod tcp` in `io/zenoh-link-commons/src/lib.rs`. 105 lines
  across 4 files (regenerated as a proper delta against the 0001-0006
  base commit — the first version was inadvertently a cumulative diff
  from pristine 1.9.0). `zenoh-link-commons` cargo-check clean on
  `wasm32-wasip2` with `--no-default-features`; native build unchanged.

- **`patches/0009-zenoh-sync-wasm-event-listener.patch` — LANDED.**
  `event-listener` 5.4.1 cfg-gates its sync `wait`, `wait_deadline`,
  `wait_timeout` methods behind
  `#[cfg(all(feature = "std", not(target_family = "wasm")))]`, so
  `commons/zenoh-sync/src/event.rs` can't compile on wasm as-is.
  Design decision: keep the sync methods on wasm as **stubs** that
  return the "no notifier / deadline reached / timeout" error
  immediately, rather than refactor every sync caller in zenoh-
  transport to async. `Waiter::wait` returns `Err(WaitError)`;
  `Waiter::wait_deadline` returns `Err(WaitDeadlineError::Deadline)`;
  `Waiter::wait_timeout` returns `Err(WaitTimeoutError::Timeout)`.
  Callers on wasm get error paths (typically "drop the message") which
  is the correct semantics for a runtime that can't provide blocking
  waits at all. Runtime-reachable wasm paths (`Session::open` client
  mode) don't drive the zenoh-transport pipeline that uses these
  methods, so this stubbing is dead-code-only.

  Also cfg-gates `zenoh-transport`'s `TransportUnicastLowlatency::
  get_links` and `get_auth_ids` (both use
  `tokio::task::block_in_place` from a sync context, which is a
  `rt-multi-thread` tokio feature unavailable on wasm). Wasm variants
  return empty. 139 lines across 2 files. `zenoh-link-commons`,
  `zenoh-sync`, and `zenoh-transport` all cargo-check clean on
  `wasm32-wasip2` with `--no-default-features` after 0001-0009 apply.

- **`patches/0010-zenoh-orchestrator-scouting-wasm.patch` — NEW,
  deferred from patch 0008.** The source-level cfg-gating of
  `orchestrator.rs`'s scouting/multicast/listener-binding path,
  originally the second half of what patch 0008 was going to cover.
  Split out because (i) patch 0008's Cargo.toml + link-commons work
  is independently valuable and reviewable, and (ii) the scouting
  refactor is entangled with the `start_client`/`start_peer`/`start_
  router` dispatch and deserves its own design pass. Not blocking
  patch 0007 (link-external) — 0007 does not depend on any code path
  in `orchestrator.rs` beyond the `open_transport_unicast` funnel
  already documented in §2.

M3 also requires the outer-workspace `zenoh-wasm-link-external`
adapter crate (name TBD) that wraps our `Arc<dyn Link>` as an
`Arc<dyn LinkUnicastTrait>`. Mirror `zenoh-native-link-adapter`'s
structure (see `crates/zenoh-native-link-adapter/src/adapter.rs` for
the shape); ~200 LOC.

---

### 5.5 M4-followup patches (landed post-M4)

- **`patches/0012-zenoh-session-drop-wasm-fix.patch` — LANDED.** Cfg-
  splits `impl Drop for Session` in
  `zenoh/src/api/session.rs`. Native impl unchanged. Wasm impl
  detects an active tokio runtime with
  `tokio::runtime::Handle::try_current()`; on `Ok(handle)` it extracts
  the close future via `CloseBuilder::into_future()` and spawns it
  fire-and-forget on the current handle; on `Err(_)` it logs a
  warning and skips. Motivation: the native `close().wait()` path
  funnels through `ZRuntime::block_in_place`, which patch 0001
  redirects to `Handle::block_on` on wasm because tokio's
  `block_in_place` lives behind `rt-multi-thread`. When
  `Session::new`'s `runtime.start().await?` fails inside a
  `Handle::block_on` scope (established by
  `ResolveFuture::wait → ZRuntime::Application.block_in_place`), the
  intermediate `session` local drops while still inside that scope,
  and `Session::drop`'s inner `Handle::block_on` panics with "Cannot
  start a runtime from within a runtime". Discovered live during M4b
  bring-up (see `docs/milestone-4b-wasip2-tcp-interop.md` §5 open
  question 1, now marked Resolved). 74 lines, single file. Verifies
  clean on `cargo check -p zenoh --target aarch64-apple-darwin`,
  `cargo check -p zenoh --no-default-features --target
  wasm32-wasip2`, and `cargo check -p zenoh --no-default-features
  --features link-memory --target wasm32-wasip2`. M4b demo against a
  `nc -l 7447` peer now exits `1` via the demo's own
  `std::process::exit` (surfacing patch 0011's scouting `bail!` as
  the underlying diagnostic) instead of trapping. Caveat:
  fire-and-forget on wasm means callers who want a clean-close
  guarantee on wasm must invoke `session.close().await` explicitly
  before the last strong reference drops.

- **`patches/0014-zenoh-orchestrator-scouting-bail-refinement.patch`
  — LANDED.** Refines patch 0011's wasm `start_client` to mirror
  native's else-branch semantics more closely. Patch 0011 was
  over-eager: it bailed on `scouting == true` before checking whether
  the caller had supplied explicit `connect.endpoints`, so the
  default `scouting.multicast.enabled = true` in `Config::default()`
  killed every wasm session even when the caller had done everything
  right (registered an External link, set `connect.endpoints =
  ["ext/…"]`, mode Client). Patch 0014 reorders the branches:
  peers-non-empty is the primary path (`connect_peers(&peers, true)`,
  with a `tracing::warn!` when scouting was also enabled — surfacing
  the config-vs-target mismatch without failing); peers-empty +
  scouting-enabled bails with a clearer message naming
  `connect.endpoints`; peers-empty + scouting-disabled reuses
  native's exact wording ("No peer specified and multicast scouting
  deactivated!"). One file (`zenoh/src/net/runtime/orchestrator.rs`),
  ~20 net LOC. Discovered live during M4b bring-up after patch 0012
  removed the `Session::drop` panic and exposed the underlying
  scouting bail. Verified: `cargo check -p zenoh --target
  aarch64-apple-darwin` clean, native semantics unchanged (the
  patch touches only the `#[cfg(target_family = "wasm")]`
  variant); `cargo check -p zenoh --no-default-features --features
  link-memory --target wasm32-wasip2` clean; full 14-patch chain
  applies clean to pristine `1.9.0`. M4b demo path: with an
  explicit `ext/zenohd-wasi-tcp` endpoint the wasm `start_client`
  now flows into `connect_peers → peer_connector →
  open_transport_unicast → LinkManagerUnicastExternal::new_link`
  instead of tripping the scouting bail, moving the failure surface
  (against `nc -l 7447`) into the Init/Open handshake as expected.

- **`patches/0015-zenoh-wasm-dead-code-cleanup.patch` — LANDED.**
  Warnings-only cleanup: eliminates the ~20 `dead_code` /
  `unused_imports` warnings that showed up on `cargo check -p zenoh
  --no-default-features --features link-memory --target
  wasm32-wasip2` after patches 0011/0012/0014 cfg-gated scouting,
  socket-binding, and the native `Session::Drop` to native-only.
  Cfg-gates on `not(target_family = "wasm")`:
  – in `zenoh/src/net/runtime/orchestrator.rs`: the `net::{IpAddr,
    Ipv6Addr, SocketAddr}` import, the `tokio::sync::futures::Notified`
    import, the whole `zenoh_buffers::{reader, writer}` and
    `zenoh_codec::{RCodec, WCodec, Zenoh080}` imports, the
    `WhatAmIMatcher` and `scouting::{HelloProto, Scout, ScoutingBody,
    ScoutingMessage}` imports, the `common::AutoConnect` import, the
    four scouting-tuning constants (`RCV_BUF_SIZE`,
    `SCOUT_INITIAL_PERIOD`, `SCOUT_MAX_PERIOD`,
    `SCOUT_PERIOD_INCREASE_FACTOR`), the `pub enum Loop`,
    `StartConditions::notified`, and `Runtime::get_interfaces`;
  – in `zenoh/src/net/common.rs`: `AutoConnect::multicast` and
    `AutoConnect::matcher` (gossip variant stays live for the
    non-scouting hat routing);
  – in `zenoh/src/net/runtime/mod.rs`: both `spawn_abortable` methods
    (`RuntimeState` + `Runtime`) — the only callers are in the
    native-only scouting/responder paths;
  – in `zenoh/src/net/routing/dispatcher/{interests,queries}.rs`: the
    `async_trait` import (only consumed by the cfg-gated
    `impl Timed for {CurrentInterestCleanup,QueryCleanup}`);
  – in `zenoh/src/api/session.rs`: the `zenoh_core::Wait` import
    (only used by the native `impl Drop for Session`);
  – in `commons/zenoh-sync/src/event.rs`: the `event_listener::Listener`
    trait import (only used by the native `Waiter::wait{,_deadline,_timeout}`
    variants; wasm stubs error immediately).
  One item resists cfg-gating and takes `#[cfg_attr(target_family =
  "wasm", allow(dead_code))]` instead:
  `PluginsManager::loader: Option<LibLoader>` in
  `plugins/zenoh-plugin-trait/src/manager.rs`. The field is *written*
  by both `dynamic()` and `static_plugins_only()` on wasm (both
  constructors are portable), but every *reader*
  (`declare_dynamic_plugin_by_name` and friends) is cfg-gated to
  native. Cfg-gating the field would force splitting the struct
  layout by target and cfg-gating each constructor's initialisation
  arm — churn out of proportion to the warning. `#[allow(dead_code)]`
  is the surgical fix for a field that is genuinely used on one
  target and dead-write-only on the other. Eight files, ~99 net LOC.
  Verified: `cargo check -p zenoh --no-default-features --features
  link-memory --target wasm32-wasip2 --manifest-path
  upstream/zenoh/Cargo.toml` drops from 20 warnings to 0; `cargo
  check -p zenoh --target aarch64-apple-darwin --manifest-path
  upstream/zenoh/Cargo.toml` remains clean, no native regressions;
  full 15-patch chain (0001–0015) applies clean to pristine `1.9.0`.
  Zero behaviour change — every gated item was unreachable on wasm
  before the patch and remains unreachable after.

- **`patches/0016-zenoh-nested-block-on-audit-fixes.patch` — LANDED.**
  Systematic audit-and-fix pass on upstream Zenoh's sync-in-async
  `ZRuntime::…block_in_place(async_expr)` sites reachable from the M4b
  wasm client demo path, closing out the nested-`Handle::block_on`
  panic pattern (see `docs/milestone-4b-nested-block-on-audit.md`).
  Six callsites in `zenoh/src/net/runtime/mod.rs` fixed under
  `#[cfg(target_family = "wasm")]`: `IRuntime::get_zids` (l.234),
  `IRuntime::get_transports` (l.252, both unicast/multicast halves),
  `RuntimeState::get_transports_unicast_peers` (l.460),
  `RuntimeState::get_transports_multicast_peers` (l.468), and — the
  live-hit M4b e2e panic point — the inner sync fn
  `north_bound_transport_peer_count` in
  `RuntimeTransportEventHandler::new_unicast` (l.916). Native halves
  unchanged; wasm halves route through
  `TransportManager::get_transports_{unicast,multicast}_blocking`.
  Those `_blocking` accessors are in turn cfg-split in
  `io/zenoh-transport/src/{unicast,multicast}/manager.rs` from
  `tokio::sync::Mutex::blocking_lock()` (panics inside a runtime
  context) to `try_lock()` with an empty-on-contention fallback (safe
  on wasm's single-threaded runtime, where every reader-callsite fires
  after the writer already dropped its guard — see the audit doc §3.1
  for the correctness argument). Three files, 337 patch-file lines
  (~230 net LOC in the tree). Verified: `cargo check -p zenoh --target
  aarch64-apple-darwin` clean (native semantics unchanged, every fix is
  wasm-gated); `cargo check -p zenoh --no-default-features --features
  link-memory --target wasm32-wasip2` clean (0 warnings preserved);
  full 16-patch chain (0001–0016) applies clean to pristine `1.9.0`.
  M4b live re-test: the nested-`block_on` panic is gone — the demo
  clears `RuntimeTransportEventHandler::new_unicast` and progresses
  strictly further down the pipeline. It now hits a **genuinely
  different** wasm-hostility class in
  `TransportManager::notify_new_link_unicast`:
  `tokio::task::spawn_blocking` at
  `io/zenoh-transport/src/unicast/manager.rs:500` requires the
  `rt-multi-thread` blocking pool that wasm lacks and panics with
  "OS can't spawn worker thread: Not supported (os error 58)". Per
  scope discipline this is documented in
  `docs/milestone-4b-nested-block-on-audit.md` §4.2/5 and left to a
  proposed follow-up patch 0017.

- **`patches/0018-zenoh-wasm-unknown-time-fix.patch` — LANDED.**
  Closes the browser-only (`wasm32-unknown-unknown`) closeout of the
  M4c end-to-end demo — the symmetric target-family partner of M4b's
  wasip2 SUCCESS. Delivers a layered fix for the interlocking failure
  chain that `docs/milestone-4c-browser-websocket-run.md` §6.1
  catalogued: (a) `std::time::Instant::now()` panics on
  `wasm32-unknown-unknown` with "time not implemented on this
  platform" (libstd's no-backend shim), (b) tokio's `Driver::new`
  transitively calls `Instant::now()` via `TimeSource::new(clock)`
  whenever `.enable_time()` is set on the builder, (c) even with the
  time driver disabled every `tokio::time::{sleep,timeout,
  sleep_until,Instant}` callsite panics at first poll because the
  time handle is `None`, (d) `ResolveFuture::wait` funnels through
  `ZRuntime::Application.block_in_place` which patch 0001 aliases to
  `Handle::block_on` — on the browser this cannot park the single
  no-threads shim thread, so `.await` on the outer `OpenBuilder`
  panics inside `CachedParkThread::park` with "unreachable executed"
  (std condvar) and "cannot recursively acquire mutex" (tokio
  park/unpark). Five source edits under
  `#[cfg(all(target_family = "wasm", not(target_os = "wasi")))]`:
  (1) `commons/zenoh-runtime/src/lib.rs::RuntimeParam::build` drops
  `.enable_time()` on wasm-unknown; wasip2 keeps the time driver;
  (2) `io/zenoh-transport/src/unicast/manager.rs::
  open_transport_unicast` drops the outer `tokio::time::timeout`
  wrapper (test-runner deadline / browser tab lifetime already
  bound it); (3) `io/zenoh-transport/src/common/pipeline.rs` swaps
  `std::time::Instant` for `web_time::Instant` (drop-in, backed by
  `performance.now()` on the browser and re-exported from
  `std::time` verbatim on every other target) and drops the
  backoff-wheel `tokio::time::timeout` around the tx notifier;
  (4) `io/zenoh-transport/src/unicast/universal/link.rs` mirrors
  the `web-time::Instant` swap and stubs `TimeoutTracker::new /
  reset / Drop` on browser wasm so the background keep-alive /
  lease task (which uses `tokio::time::sleep_until`) is never
  spawned — the M4c demo lifetime is bounded by the tab and by
  the test-runner deadline, both tighter than any keep-alive;
  (5) `zenoh/src/api/builders/session.rs::IntoFuture for
  OpenBuilder` returns the real inner async future
  (`Pin<Box<dyn Future>>`) on browser wasm instead of
  `Ready(self.wait())`, so `.await` on `zenoh::open(config)`
  yields to the browser microtask queue on every inner suspension.
  Native / wasip2 paths preserve the `Ready(self.wait())`
  behaviour byte-for-byte. Also adds `web-time = "1.1.0"` as a
  workspace dep and wires it in as a wasm-unknown-only
  `[target.'cfg(...)'.dependencies]` entry on `zenoh-transport`
  and `zenoh-sync`. Nine files, 534 patch-file lines. Companion
  script fix: `scripts/m4c-e2e.sh` now forces
  `CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUNNER=wasm-bindgen-test-
  runner` and passes `--test browser_e2e` explicitly, because
  cargo config discovery walks upward from CWD (repo root here),
  not from the manifest directory — so the crate-local
  `.cargo/config.toml` at `crates/zenoh-wasm-m4c-demo/.cargo/
  config.toml` was silently missed and the lib-test's `.wasm`
  binary was `exec`'d directly (exit 126). Verified: `cargo
  check --target aarch64-apple-darwin` clean (native semantics
  unchanged); `RUSTFLAGS='-D warnings' cargo check --target
  wasm32-wasip2 -p zenoh-wasm-m4b-demo --no-default-features
  --features link-memory` clean; `RUSTFLAGS='-D warnings' cargo
  check --target wasm32-unknown-unknown --manifest-path
  crates/zenoh-wasm-m4c-demo/Cargo.toml` clean; full 18-patch
  chain (0001-0018) applies clean to pristine `1.9.0`;
  `scripts/m4b-e2e.sh` still SUCCEEDs (no wasip2 regression).
  **M4c live re-test now SUCCESS**: demo exits 0, prints
  `[m4c] zenoh::open succeeded; session ready` through `[m4c]
  echo received on demo/m4c/echo: 41 bytes, payload matches` /
  `[m4c] demo complete: PASS`, and the router logs the full
  Init/Open FSM (`Establishment Accept InitSyn/InitAck/OpenSyn/
  OpenAck` and `New transport opened between <router-zid> and
  <client-zid>` at `zenoh_transport::unicast::manager`). See
  `docs/milestone-4c-browser-run-follow-up.md` for the full
  bring-up narrative, trade-offs, and follow-up candidates.
  Milestone 4c closed end-to-end — browser wasm target reaches
  live-run parity with native (M4a) and wasip2 (M4b).

- **`patches/0017-zenoh-spawn-blocking-wasm-fix.patch` — LANDED.**
  Cfg-splits the two `tokio::task::spawn_blocking(move || callback.
  <method>(link)).await?` sites reachable from the M4b wasm client
  demo path — `TransportManager::notify_new_link_unicast` (`io/zenoh-
  transport/src/unicast/manager.rs:500`, the confirmed-live panic
  point) and `TransportUnicastUniversal::del_link` (`io/zenoh-
  transport/src/unicast/universal/transport.rs:167`, same shape,
  reached on link teardown). Native halves unchanged; wasm halves
  inline the callback directly (fix shape (a) from the audit doc).
  Rationale: `TransportPeerEventHandler::{new_link,del_link}` are
  declared sync at `io/zenoh-transport/src/lib.rs:120-121`, the trait
  requires `Send + Sync`, and the native code already awaits the
  `JoinHandle` immediately — so on wasm's single-threaded `rt`
  runtime, inlining is semantically identical to `spawn_blocking(...
  ).await?` (there is no *other* thread to offload the callback onto
  anyway; the callback would eventually run on the one and only
  thread before the awaiter resumes). Two files, 81 patch-file lines.
  See `docs/milestone-4b-spawn-blocking-audit.md` for the full audit
  table (rows 3-12 documented as latent hazards behind their
  respective feature/test gates — none reachable from the M4b demo).
  Verified: `cargo check -p zenoh --target aarch64-apple-darwin`
  clean (native semantics unchanged, every fix is wasm-gated);
  `cargo check -p zenoh --no-default-features --features link-memory
  --target wasm32-wasip2` clean (0 warnings preserved); full 17-patch
  chain (0001-0017) applies clean to pristine `1.9.0`. **M4b live
  re-test now SUCCESS**: demo exits 0, prints `[m4b] echo received
  … payload matches` / `[m4b] demo complete: PASS`, and the router
  logs the full Init/Open FSM plus clean teardown. Milestone 4b
  closed end-to-end — see `docs/milestone-4b-end-to-end-run.md`
  §Outcome and `docs/milestone-4b-wasip2-tcp-interop.md` §5 for the
  final verified status.

---

## 6. Wasm/native compatibility strategy

The whole point of strategy (a) is to move the wasm/native decision out
of the trait interior and into the *choice of link registered*. That
means:

- **Native builds** (`aarch64-apple-darwin` + full default features)
  continue to construct `LinkManagerUnicastTcp` / `Udp` / `Tls` etc. via
  the existing arms of `LinkManagerBuilderUnicast::make`. The new
  `External` arm is present but only reachable if the user opts into
  `transport_external`. Zero behavioral change.
- **Native tests** can use `transport_external` + `MemoryLink` for
  in-process peer testing without opening real sockets — a small but
  real ergonomic win.
- **`wasm32-wasip2` client build**: `--no-default-features --features
  client,link-memory` disables every `transport_*` except `external`;
  the top-level `zenoh` compiles only the `External` arm; the
  MemoryLink is registered pre-open; `Session::new` → `runtime.start()`
  → `start_client()` → `connect_peers()` → `peer_connector` →
  `open_transport_unicast` → `LinkManagerUnicastExternal::new_link()` →
  registry lookup → success. The tcp/udp/tls/quic/ws arms are
  cfg-compiled-out, so no socket2 or tokio-net enters the graph.
- **`wasm32-unknown-unknown`** falls out of the same cfg-set; the
  additional getrandom + `_send`-off + wasm-bindgen executor wiring
  (audit §5 step 6, out of scope for M3) becomes M4-plus work.

**No cfg-branch explosion.** The only cfg-gates we add outside of
Cargo.toml feature declarations are (i) the `#[cfg(feature =
"transport_external")]` gates in `io/zenoh-link/src/lib.rs` (one per
match arm — mechanically identical to what's there for
`transport_tcp` today), and (ii) the `#[cfg(not(target_family =
"wasm"))]` gates on socket2 and its call sites in
`orchestrator.rs`. There is no `#[cfg(target_family = "wasm")]` for
the External path — it works identically on native and wasm.

---

## 7. Cost estimate

Recommended (strategy a) totals:

| Component | Files | LOC | Complexity |
|---|---|---|---|
| Patch 0007: LinkKind + dispatch arms | `io/zenoh-link/src/lib.rs`, `io/zenoh-link/Cargo.toml`, `io/zenoh-transport/Cargo.toml`, `zenoh/Cargo.toml` | 60–90 | Small — mechanical |
| Patch 0007: new crate `zenoh-link-external` | new dir, ~4 files | 200–300 | Small–medium — mirrors `zenoh-link-tcp` |
| Patch 0008: socket2 + scouting wasm cfg | `io/zenoh-link-commons/Cargo.toml`, `zenoh/Cargo.toml`, `zenoh/src/net/runtime/orchestrator.rs`, `zenoh/src/api/scouting.rs` | 60–120 | Small — same shape as patches 0001–0006 |
| Outer crate: `zenoh-wasm-link-external` (name TBD) reverse adapter | `crates/zenoh-wasm-link-external/` | ~200 | Small — mirrors `zenoh-native-link-adapter` |
| Outer crate: `zenoh-wasm-session` helper (optional) | `crates/zenoh-wasm-session/` | ~120 | Small |
| **Total** | ~10 files, 1 new upstream crate, 1–2 new outer crates | **~700–850** | **Medium overall, but partitioned into small pieces** |

Comparison against rejected alternatives:

- **Strategy (b)** would replace patch 0007 with a `Session`/
  `TransportManager` refactor. LOC in isolation is smaller (150–250)
  but touches the public API surface of two crates; upstreaming or
  maintaining the diff long-term is harder. Not worth the deep
  intrusion for a specific one-peer client use case.
- **Strategy (c)** replaces patch 0007 with a compile-time replacement
  of `LinkManagerBuilderUnicast::make`. Roughly the same LOC as (a)
  but the diff is `#[cfg]`-heavy in a way that makes reading the
  scheme-dispatch table harder for future maintainers.

**Risks** for strategy (a):

1. **Global registry ergonomics.** A process-wide `LazyLock`
   registry works for tests and single-session wasm guests but fails
   under multi-session native tests running in parallel. Mitigation:
   the `ExternalLinkRegistry::new()` constructor supports per-session
   registries; wire it through `TransportManagerBuilder::link_configs`
   or an equivalent, or accept a callback pattern in the config.
2. **`LinkKind::External` and the `internal_config` feature.** Upstream
   is picky about what leaks into the public config schema. We should
   keep `EXTERNAL_LOCATOR_PREFIX` behind `#[cfg(feature = "internal_
   config")]` or an equivalent so `ext/…` doesn't appear in the public
   config validation.
3. **socket2 gating still needs sign-off.** Patch 0008 is a
   straightforward extension of patches 0001–0006; the risk is that
   some cfg site is missed and the build fails deeper. Mitigation:
   iterate the same way M1c did — patch, `cargo check`, gate next
   error, repeat until green.
4. **Cargo #14645 might bite again.** M2c's workspace-inheritance
   workaround was `optional = true` deps + a `native` feature. The
   outer reverse-adapter crate will have the same shape (upstream dep
   only on native), so the same workaround applies. Naming reservation
   to keep the pattern consistent: give the outer reverse-adapter a
   `native` feature (default on) and standalone-workspace it if 14645
   still bites. Well-trodden ground now.

---

## 8. Follow-up milestones

Once M3 lands, three parallel M4 tracks become feasible:

- **M4a — Interop with a native `zenohd` over M2c's native adapter.**
  Same M3 registry, but the registered `Arc<dyn LinkUnicastTrait>` is
  produced by opening a real upstream TCP link (via
  `LinkManagerUnicastTcp::new_link`) and *not* going through our
  portable `Link` at all. Proves the M2c ↔ M3 loop end-to-end: a
  native binary uses upstream's TCP link factory to talk to a
  `zenohd`, but the session is opened through the `transport_external`
  path so the same code compiles on wasm too. Sanity check that our
  injection point doesn't lose fidelity for real transports.

- **M4b — wasip2 native TCP via M2d.** Register M2d's `Arc<dyn Link>`
  built on `wasi:sockets/tcp` through the same M3 reverse adapter.
  This is the first M3 consumer that actually reaches network on wasm
  — the memory link is only a bootstrap. Requires the wasip2 sync-
  in-async ergonomics called out in `docs/milestone-2d-wasi-tcp-link.
  md` to be usable in the tokio-current-thread context that
  `zenoh-runtime` runs on wasm.

- **M4c — Browser WebSocket link.** Same shape, but the `Link` impl
  comes from `web-sys::WebSocket` on `wasm32-unknown-unknown`. Requires
  the audit §5 step 6 work (Clock/Random traits + wasm-bindgen
  executor + getrandom feature) that M2b deferred. Almost certainly
  the largest of the three; M4b is a better second milestone.

Recommend sequencing: M4a first (proves the loop with the least new
surface area), then M4b, then M4c.

---

## 9. Open questions and risks

1. **Where should `ExternalLinkRegistry` live?** Free function on the
   crate root vs. attached to `TransportManagerBuilder` vs. hung off
   `Config`. The `TransportManagerBuilder` option is cleanest but
   requires threading a builder-setter method from
   `RuntimeBuilder::build` at `runtime/mod.rs:653`. Leaning toward a
   process-wide `LazyLock` for M3 (simpler, matches the
   single-session-per-guest wasm shape) with an escape-hatch
   `TransportManagerBuilder::external_registry(registry)` setter that
   overrides the default when set. Confirm with a native test.
2. **Should `LinkKind::External` be one variant or many?** One
   `External` variant with a caller-owned discriminator (registry key)
   keeps the enum small. Alternative: distinct `Mem`, `WasiTcp`, `Ws`
   variants each with their own scheme prefix. First is smaller now
   but might conflate independent transports. Recommend one `External`
   until the second wasm-side link demands otherwise; scheme prefix
   `ext` disambiguates within the registry.
3. **Does the `client` feature deserve real cfg-gates today?** Rather
   than a marker, it could gate out `orchestrator.rs`'s
   `start_peer`/`start_router` and the scouting path. Argues for
   yes: simpler wasm build. Argues for no: those code paths already
   compile once patches 0001–0006 + 0008 land, and we can always
   *not* call them (dispatch happens at runtime). Deferring the
   decision — start with `client = []` and cfg-narrow only if we see
   a concrete wasm compilation failure downstream.
4. **`MixedReliability` propagation.** Our `Link` trait is single-flavor;
   upstream's `LinkUnicast` can be `NewLink::MixedReliability`. Our
   reverse adapter will always produce `NewLink::Single`, so a
   registered External link can't multiplex reliable+best-effort
   behind one handle. Fine for MemoryLink (reliable-only) and
   `wasi:sockets/tcp` (streamed-reliable), but a future WebTransport
   link that offers both would need two registrations under two
   endpoints. Documenting the limitation is enough for M3.
5. **`config.connect.endpoints` schema validation.** `EndPoint::from_
   str("ext/pair-42")` needs to parse under a wasm-portable config
   validator. `zenoh-config`'s `internal_config` feature is already
   in the audit's crosshairs; confirm the parser accepts the `ext`
   scheme without a real port. If it doesn't, add a minimal EndPoint
   registration on the `zenoh-config` side.
6. **`ConfigurableLinkManagerUnicast` future.** Upstream also has a
   `ConfigurableLinkManagerUnicast` trait (per-scheme config parsing).
   External links won't participate — the registry has already given
   us the fully-configured link. That means a couple of ancillary
   config-parsing paths in `unicast/manager.rs` need cfg-gating too;
   check this during patch-0007 iteration.
7. **Is `open_link`'s handshake wasm-compatible?** The Init/Open FSM at
   `establishment/open.rs:620-…` uses `tokio::time::timeout` and
   `tokio::spawn` under the covers. Both are in the tokio wasm
   featureset per patches 0001; expected to compile. Verify at first
   `cargo check` iteration after patch 0007 lands.
