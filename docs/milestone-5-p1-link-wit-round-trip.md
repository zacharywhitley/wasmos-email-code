---
milestone: M5-p1-link-wit-round-trip
date: 2026-07-30
topic: session
status: shipped
patches:
scripts:
examples:
prerequisite_milestones:
  - M5-plan
followup_milestones:
  - M5-p2a-wasi-tcp-component
  - M5-p2a-clock-component
  - M5-p2a-random-component
summary: |
  WIT round-trip for `zenoh:runtime/link` — first component-model proof
  that a `wasm32-wasip2` guest built with `cargo component` can export a
  `resource link` (backed by `MemoryLink`) and be driven end-to-end by a
  native wasmtime host through `write`/`read`/`close`. Resolves the WIT
  resource single-owner vs. Rust `Arc<dyn Link>` question by owning the
  underlying link by value, and pins the toolchain (cargo-component 0.21,
  wit-bindgen 0.44, wasm-tools 1.254) reused by every later Phase 2/3
  component.
---
# Milestone 5 Phase 1 — WIT round-trip for `zenoh:runtime/link`

Status: landed. Follows `docs/milestone-5-plan.md` §6 Phase 1. All line
numbers refer to the pinned submodule commit
`81c6c933b6e41d72a05f04c4442ef57717ddc72b` (tag `1.9.0`) with patches
0001–0017 applied. No upstream patch is added by this phase; upstream is
not touched.

---

## 1. What Phase 1 proves

Two things.

**(a) The component-model round-trip works end-to-end on our current
toolchain.** A guest `.wasm` component built with `cargo component` from
a `wasm32-wasip2` Rust crate that implements the `Guest` traits generated
against `wit/zenoh-runtime.wit` can be instantiated by a native
`wasmtime::component::Component` host, and every method on the exported
`link` resource — including two-way `write` / `read`, address symmetry,
metadata queries, `close`, and post-close end-of-stream detection —
returns exactly what the underlying Rust `MemoryLink` produces. The host
binary at `crates/zenoh-wasm-m5p1-host/src/main.rs` exercises the full
lifecycle and prints `link roundtrip OK` on success.

**(b) The plan-doc §9 open question 1 — WIT resource single-owner
semantics vs. Rust `Arc<dyn Link>` multi-owner semantics — is resolved
for the memory link.** The WIT `resource link` maps to a Rust wrapper
type (`MemoryLinkResource`) that owns the underlying `MemoryLink` by
value, not through an `Arc`. This is the parent brief's path (b) —
"WIT-resource-owns-the-Link". Path (a) — an integer handle indexing a
component-side `Arc` table — remains available for future adapters where
multi-owner semantics need to survive the WIT boundary; see §4.

---

## 2. Toolchain used

Recorded so future phases can pin to these versions or upgrade
deliberately.

| Tool | Version |
|---|---|
| `rustc` | 1.97.1 (2026-07-14, aarch64-apple-darwin stable) |
| `cargo-component` | 0.21.1 |
| `wit-bindgen` (CLI) | 0.60.0 |
| `wasm-tools` | 1.254.0 |
| `wac` | 0.10.1 |
| `wasmtime` (CLI and crate) | 47.0.2 |
| `wasmtime-wasi` (crate) | 47.0.2 |
| `wit-bindgen-rt` (crate, guest side) | 0.44 |

Compile targets: `wasm32-wasip1` for the component (this is what
cargo-component 0.21 lowers to before running `wasm-tools component new`
to promote it to a WASI 0.2 component; the produced artifact still
declares WASI 0.2 imports in its component-level WIT), plus the native
`aarch64-apple-darwin` for the host binary.

Notable surprises listed in §6 (retro).

---

## 3. The landing WIT shape

`wit/zenoh-runtime.wit` at the workspace root declares
`package zenoh:runtime@0.1.0;` and one interface — `link` — plus one
world — `link-component` — that exports it. Two intentional divergences
from `docs/milestone-5-plan.md` §3.1:

### 3.1 Direct `list<u8>` payloads, not `wasi:io/streams`

The plan doc's §3.1 sketch splits byte flow into
`writable: func() -> result<output-stream, link-error>` and
`readable: func() -> result<input-stream, link-error>` because
`wasi:io/streams` is how WASI 0.2 expresses async byte transfer without
hidden host magic. Phase 1's WIT collapses those into direct

```wit
write: func(payload: list<u8>) -> result<u32, link-error>;
read:  func(max-bytes: u32)     -> result<list<u8>, link-error>;
```

methods on the resource. Rationale:

- Phase 1's job is to close the resource-lifetime question and prove the
  binding-generation / round-trip pipeline. Wiring up `wasi:io/streams`
  would add ~200 LOC of stream-shim code to the memory-link component
  (state to remember which endpoint's stream is which, plus a manual
  pollable to bridge async-channel → output-stream) that would need
  rewriting for the real wasi-tcp component anyway.
- List-based transfer forces a full copy per call through the canonical
  ABI's linear-memory serialization. That's exactly the cost the stream
  shape exists to avoid. Phase 2 or 3 will add stream halves once a
  perf-sensitive consumer exists.
- Every `Link` semantic the plan-doc §3.1 methods advertise — MTU,
  short-writes, post-close end-of-stream — carries through the list
  shape unchanged.

### 3.2 New interface-level `create-pair` function

`MemoryLink::pair()` is the only sensible constructor for a memory link;
neither endpoint has an "address" the peer can connect to independently.
The plan-doc `connect(address) -> result<link, link-error>` shape assumes
a name-lookup transport (TCP, WebSocket) and doesn't fit. Phase 1 keeps
the `connect` signature — it will exist in every real transport's
export — but the memory component's implementation returns
`link-error::other` with a diagnostic. A new interface function

```wit
create-pair: func() -> tuple<link, link>;
```

returns two paired endpoints in one call. This is memory-link-specific;
real transports won't expose it (they'll expose `connect` and, in a
later phase, a `listen` companion).

### 3.3 Everything else matches the plan-doc §3.1 shape

`link-error` variants (`closed` / `io(string)` / `other(string)`) map
one-for-one to `zenoh_wasm_link::LinkError`. `reliability` and `framing`
are two-variant enums that mirror `Link::is_reliable` and
`Link::is_streamed`. `mtu` is `u16`. `local-address` / `remote-address`
are opaque `string`. `close` is idempotent and returns
`result<_, link-error>`.

---

## 4. Resource-lifetime decision (§9 open question 1)

**Landed on path (b): the WIT `resource link` owns the underlying
`MemoryLink` by value.**

Concretely:

```rust
pub struct MemoryLinkResource {
    inner: MemoryLink,
}

impl Guest for Component {
    type Link = MemoryLinkResource;   // wit-bindgen ties resource to Rust type
    fn create_pair() -> (LinkResource, LinkResource) {
        let (a, b) = MemoryLink::pair();
        (
            LinkResource::new(MemoryLinkResource::new(a)),
            LinkResource::new(MemoryLinkResource::new(b)),
        )
    }
}
```

- No `Arc`, no `Mutex<Option<...>>` around the `MemoryLink`.
- Dropping the WIT resource drops `MemoryLinkResource` which drops the
  contained `MemoryLink` which drops its `async_channel` sender, which
  signals end-of-stream to the peer — the exact semantic
  `zenoh_wasm_link::Link::close` promises.
- The `impl GuestLink for MemoryLinkResource` methods take `&self`, which
  is what `MemoryLink`'s trait impl already requires (its receive-side
  state lives behind an internal `async_lock::Mutex`, so `&self` is
  sufficient even for concurrent reads).

### Why (b), not (a)

The parent-agent brief flagged that our Rust `Arc<dyn Link>` shape
suggests path (a) — an integer handle on the WIT side, an `Arc` in a
component-owned table. That shape is real and correct, but has no
consumer yet:

- The M3 registry (`ExternalLinkRegistry::register` holding one `Arc`,
  the transport manager holding another) lives *inside* the upcoming
  `zenoh-session` component (Phase 3). It's not exposed across the WIT
  boundary; when the session component imports `zenoh:runtime/link`, it
  imports single-owner link resources and can internally wrap each in an
  `Arc` if it wants multi-owner semantics on its Rust side.
- Phase 1's component is a link *provider*, not a consumer. It hands out
  fresh resources from `create-pair`; nothing else in the Phase 1 world
  holds an aliasing reference. Path (a) would add a table and a lookup
  step with no observable benefit.

Path (a) is not foreclosed. If a future consumer needs to *export* the
same link twice (e.g., a browser-side link registry that keeps a
long-lived cache of `MessagePort`-backed links), it wraps its Rust side
in `Arc<...>` and hands out a *new* WIT resource for each export.
wit-bindgen's `Resource<T>::new` accepts any `T: 'static + Send + Sync`,
so `T = Arc<InnerLinkState>` works exactly like the plain-`MemoryLink`
form the Phase 1 component uses. In other words: path (a) is available
per-provider, not a WIT-level design decision.

### Trade-off documented

The one thing path (b) closes off: sharing a *single* resource handle
across multiple guest components without composition machinery. If two
sibling guest components both want to hold a live reference to the same
link, the current pattern requires one of them to `create-pair` its own
fresh link and proxy between them. That's inefficient but rare, and
Phase 3's session/link separation already treats each link as
single-consumer.

---

## 5. Round-trip demo

The host binary `crates/zenoh-wasm-m5p1-host/src/main.rs`:

1. Constructs a `wasmtime::Engine` with `wasm_component_model(true)`.
2. Loads
   `crates/zenoh-wasm-link-component/target/wasm32-wasip1/release/zenoh_wasm_link_component.wasm`
   as a `Component`. (The `wasm32-wasip1` directory naming is a
   cargo-component quirk — see §6 — the artifact is a WASI-0.2
   component.)
3. Registers `wasmtime_wasi::p2::add_to_linker_sync` on the linker so
   the component's incidental `wasi:cli/*` / `wasi:io/*` /
   `wasi:filesystem/*` imports (pulled in by Rust `std`) resolve.
4. Instantiates the world via `LinkComponent::instantiate` (generated
   by `wasmtime::component::bindgen!`).
5. Calls the exported `create-pair` — receives two `ResourceAny`
   handles.
6. Probes metadata via the generated resource-method entry points:
   `local_address`, `remote_address`, `mtu`, `reliability`, `framing`.
   Asserts:
     - address symmetry (`a.local == b.remote` and vice versa);
     - `a.local != a.remote`;
     - `mtu == u16::MAX`;
     - reliability = `Reliable`;
     - framing = `Streamed`.
7. Round-trips `b"ping-from-a"` from a→b and `b"pong-from-b"` from b→a
   through `call_write` / `call_read`. Asserts full-length transfer both
   ways.
8. Writes `b"last-word"` on `a`, calls `close` on `a`, confirms `b` can
   still drain the pending bytes, then confirms `b`'s next `read`
   returns `LinkError::Closed`.
9. Drops both resources via `ResourceAny::resource_drop`.
10. Calls `connect("mem://bogus")` and confirms it returns
    `LinkError::Other(<diagnostic>)` — the memory component's declared
    limitation.

Actual output:

```
[host] create-pair -> two link resources minted
[host] address symmetry OK (mem://pair-0/a <-> mem://pair-0/b)
[host] metadata OK (mtu=u16::MAX, reliable, streamed)
[host] a -> b round-trip OK ("ping-from-a")
[host] b -> a round-trip OK ("pong-from-b")
[host] close semantics OK — peer read returned link-error::closed
[host] connect() correctly refused: memory link component does not support connect("mem://bogus"); use create-pair() to get a bidirectional pair
link roundtrip OK
```

Every assertion in the `Link` trait's Rust-side test suite
(`crates/zenoh-wasm-link-memory/src/lib.rs` `#[cfg(test)]` block) has a
matching probe in the host binary. If a future refactor to the WIT
adapter breaks a semantic — say, forgetting to signal end-of-stream on
drop — the host binary catches it, not a distant integration test.

---

## 6. What's ready for Phase 2

Phase 2 in the plan doc adds `clock`, `random`, and packages the wasip2
providers plus link providers. Of those:

**Mechanical extensions** (bind, ship, don't rethink):

- **`interface clock`** exactly as sketched in plan-doc §3.2. The
  wasip2 provider component is: `import wasi:clocks/monotonic-clock`,
  `export zenoh:runtime/clock`, delegate `monotonic-now` to
  `subscribe-instant`-shaped host code, delegate `sleep` to
  `subscribe-duration + wasi:io/poll.poll`. Follows the Phase 1 template
  one-for-one; no new design decisions.
- **`interface random`** exactly as sketched in §3.3. Same shape:
  import `wasi:random/random`, export `zenoh:runtime/random`,
  delegate `fill`.
- **`zenoh-link-wasi-tcp.wasm` component**. Same crate template as
  `zenoh-wasm-link-component`, but the exported `Link` methods delegate
  to `crates/zenoh-wasm-link-wasi-tcp/src/lib.rs`'s `WasiTcpLink`
  instead of `MemoryLink`. Adds `wasi:sockets/tcp` and
  `wasi:sockets/instance-network` to the component's imports.
  `connect(addr)` becomes non-trivial (needs a `wasi:sockets/tcp` client
  loop), but that loop already exists in the M2d crate.

**Needs per-interface design first** (not blocked by Phase 1 but not
mechanical):

- **`zenoh-link-ws-browser.wasm`**. The plan-doc §4 sketch imports a
  bespoke `zenoh:host/websocket` from the browser side. Neither the
  imported-WIT shape nor the JS-side reference implementation exists
  yet; both need drafting. Suggest keeping this after `zenoh-link-wasi-tcp`
  so the second component reuses the WIT shape the first one settled on.
- **Whether to promote `read` / `write` to `wasi:io/streams` before
  Phase 3 uses them.** The list-based Phase 1 shape works for a memory
  link with sub-MTU payloads. Zenoh's real link traffic includes 64 KiB
  batches; a per-batch full copy through the canonical ABI is
  measurable. Phase 2 should decide whether to (a) keep list-based and
  eat the copy, (b) upgrade the WIT to `wasi:io/streams` before
  packaging the wasi-tcp component, or (c) ship (a) in Phase 2 and
  benchmark before choosing (b). Recommendation: (c) — a benchmark on
  the wasi-tcp component tells us more than a Phase-1-shaped guess.

---

## 7. Open questions deferred to Phase 3+

None of the below block Phase 2. All are structural questions Phase 3
integration will surface.

1. **`connect` in the WIT surface.** The Phase 1 memory component
   returns `link-error::other` for `connect(...)`. Real transports
   (wasi-tcp, browser-ws) do implement `connect`, but the current
   signature packs "which endpoint on which port to reach" into a
   single opaque `string`. The plan-doc §3.1 comment says the address
   grammar is impl-defined; that's fine, but the imported side (Phase 3
   session component) needs to decide whether it *builds* those
   addresses or passes them through unchanged from the caller. Fine to
   pass through for now; revisit if Zenoh's own endpoint URLs
   (`tcp/host:port`) turn out to need dialect translation per transport.

2. **Should `create-pair` survive Phase 3?** It's memory-link-specific
   and only exists because Phase 1 needed a way to mint pairs without a
   discovery protocol. Real transports export `connect` and, in a
   later phase, a `listen` companion. Options: (a) keep `create-pair`
   in the shared interface, memory-only, other transports return
   `link-error::other`; (b) split into two WIT interfaces —
   `zenoh:runtime/link` (transport-neutral method set + `connect`) and
   `zenoh:runtime/link-memory` (adds `create-pair`); (c) drop
   `create-pair` in Phase 2 once wasi-tcp exists and rewrite Phase 1's
   round-trip host to use loopback TCP. Lean toward (b) — WIT
   interfaces are cheap and the split keeps each transport's contract
   honest.

3. **Async-in-guest still block-on-a-poller.** Phase 1's component
   drives `MemoryLink`'s async futures with `futures_executor::block_on`
   because they only await in-process `async_channel` state. A real
   transport (Phase 2 wasi-tcp) awaits `wasi:io/poll`, which under WASI
   0.2 is polled synchronously from the guest's perspective anyway —
   but the WIT method itself remains synchronous. Phase 3's session
   component wraps async Rust in that same synchronous WIT envelope;
   the plan-doc §9 open question 3 (async-fn translation) will need
   more thought there. Nothing Phase 1 or 2 needs to change.

4. **Resource-lifetime edge case: what if a caller `close`s then calls
   `write`?** The Phase 1 impl returns `link-error::closed` from
   `write` on a closed link (via the underlying `MemoryLink` returning
   `LinkError::Closed` on the send). That's tested indirectly (the
   drop-then-read path exercises the same close signal) but not
   directly. Phase 2 should add a post-close-write probe to the host
   binary and make it part of the standing conformance test suite once
   there are multiple `Link` providers.

5. **Component size.** The unstripped release-mode component is 105 KiB.
   That's small — a Rust `std`-linked wasip2 cdylib is typically ~1 MiB
   unstripped, so `wit-bindgen`'s adapter overhead adds a fraction of
   the baseline. Worth re-measuring at end of Phase 3 when upstream
   `zenoh` gets packaged; if that lands anywhere near M4b's 6.9 MiB
   baseline the size is dominated by upstream code, not by the WIT
   adapter.
