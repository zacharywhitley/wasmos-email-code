---
milestone: M5-plan
date: 2026-07-30
topic: session
status: design-only
patches:
scripts:
examples:
prerequisite_milestones:
  - M4c-browser-run-follow-up
followup_milestones:
  - M5-p1-link-wit-round-trip
  - M5-p3-open-questions
summary: |
  Component Model packaging plan — the roadmap for promoting the M2
  Rust trait boundary (`Link`, `Runtime`, `Clock`, `Random`) to a WIT
  interface boundary so a single `zenoh.component.wasm` can be composed
  against browser, wasmtime, and WasmOS capability providers via `wac`.
  Frames the phased execution (Phase 1 link round-trip, Phase 2 clocks
  and providers, Phase 3 session component, Phase 4 bundling).
---
# Milestone 5 — Component Model packaging

Status: design plan (no code). Written after M4a/M4b/M4c landed and
`docs/milestone-4b-end-to-end-run.md` §3.3 recorded the audit §5 step-7
runtime witness on `wasm32-wasip2`. Directly follows implementation
handoff §92 ("Component Model packaging: single `zenoh.component.wasm`
artifact that runs in browser, wasmtime, and WasmOS with different
capability providers").

All line numbers refer to the pinned submodule commit
`81c6c933b6e41d72a05f04c4442ef57717ddc72b` (tag `1.9.0`) with patches
0001–0017 applied.

---

## 1. Framing

M2 built the portable Rust traits (`Link`, `Runtime`, `Clock`,
`Random`). M3 taught upstream Zenoh's session-open path to consume an
externally-supplied link. M4 delivered a live-runtime witness on
`wasm32-wasip2` and a compile-clean browser `Link` impl. What all four
milestones share is that *the trait boundary lives in Rust*: every
implementer, every consumer, is a Rust crate in the outer workspace,
and the wasm output is a monolithic `wasm32-wasip2` core module.

That works. It's how M4b runs today. But it is also as far as the
"trait boundary in Rust" pattern can take us. It cannot deliver:

- A single `zenoh.component.wasm` artifact reusable across hosts
  without recompilation. Today, `zenoh-wasm-m4b-demo.wasm` bakes in a
  specific `Link` (`WasiTcpLink`), a specific `Runtime`
  (`TokioRuntime`), and specific capability grants. A browser build
  would need a distinct outer crate that swaps `WasiTcpLink` for
  `BrowserWsLink` and re-links the whole tree.
- A stable capability boundary for non-Rust callers. A JS host,
  a WasmOS component, or a Wasmtime Rust host all want the *same*
  `Link` capability but implement it differently. WIT is how the
  ecosystem expresses that today.
- Composition at deploy time rather than build time. Once we're a
  component, `wac compose` (or an equivalent) is what wires a Zenoh
  session component to a link-provider component to a clock/random
  provider, in whatever combination the host wants.

Milestone 5 is the work of promoting the M2 trait boundary to a WIT
interface boundary, and packaging upstream Zenoh's protocol crate as a
component that imports it. This is *not* a rewrite: the Rust traits
stay, and the M2c/M3-outer adapter crates stay. Instead a new adapter
crate on each side of the WIT boundary translates trait-shaped Rust
into WIT-shaped resources.

The audit's §5 sequence anticipated exactly this shape: step 4 (link
abstraction) and step 6 (Clock / Random traits) are both "WIT
capabilities on the wasm target family". M5 delivers that WIT.
`docs/wasi-capability-map.md` §4b/§4c already sorted our capability
needs into three tiers (direct WASI, WIT-defaulted-to-WASI, bespoke
WIT); the M5 WIT surface is exactly the tier-4b and tier-4c work.

---

## 2. Current architecture

Today, from the outside in, the surfaces we compose against are:

```
zenoh-wasm-m4b-demo.wasm  (wasm32-wasip2 core module)
├── zenoh (upstream, patched)
│   └── LinkManagerUnicastExternal → ExternalLinkRegistry (patch 0007)
├── zenoh-wasm-link-external::PortableLink   [reverse adapter, outer]
│   └── implements upstream::LinkUnicastTrait
│       and wraps our Arc<dyn zenoh_wasm_link::Link + Send + Sync>
├── zenoh-wasm-link::Link                    [portable trait, outer]
│   └── implemented by:
│         zenoh-wasm-link-memory::MemoryLink            (any target)
│         zenoh-wasm-link-wasi-tcp::WasiTcpLink         (wasm32-wasip2)
│         zenoh-wasm-link-ws-browser::BrowserWsLink     (wasm32-unknown-unknown)
├── zenoh-wasm-runtime::{Runtime, Clock, Random}
│   └── TokioRuntime on native + wasip2; BrowserRuntime on unknown-unknown
└── std, wasi:sockets, wasi:clocks, wasi:random          [WASI 0.2 imports]
```

The gap is at the top of the file: `zenoh-wasm-m4b-demo.wasm` is a
core module, not a component. It imports WASI 0.2 interfaces via
`wasi-libc` shims but exposes nothing shaped as a WIT world — every
capability is baked in at link time. If a caller wants to swap the
`WasiTcpLink` for a host-supplied WebSocket link, they must rebuild
the whole binary. That is what M5 changes.

Component-model tooling as of 2026 mid-year (`wasm-tools 1.235+`,
`cargo-component 0.29+`, `wac-cli 0.10+`, `wit-bindgen 0.44+`,
`wasmtime 47+`): stable enough to package a Rust component with async
imports/exports via `wasi:io/streams` under WASI 0.2, and to compose
components declaratively with `wac`. WASI 0.3's native-async
`stream<T>` / `future<T>` types are in preview — supported in
`wasm-tools` and `wasmtime` behind flags, still under design flux for
some resource-lifetime edges. Bias for M5: target WASI 0.2 stable
first, keep the WIT versionable, revisit the 0.2 → 0.3 shift in
Phase 4 or M6.

---

## 3. The WIT surface

The WIT interfaces below draw one-for-one from the shipped Rust traits
in `crates/zenoh-wasm-link/src/lib.rs` and
`crates/zenoh-wasm-runtime/src/lib.rs`. Semantics are preserved; only
the currency changes (`&str` becomes `string`, `Duration` becomes
`u64` nanoseconds, async fns become resource methods returning
`stream<u8>` handles or plain `result<...>` under `wasi:io/streams`).

Package: `zenoh:runtime@0.1.0`, four interfaces.

### 3.1 `zenoh:runtime/link`

Direct mirror of `zenoh_wasm_link::Link`. The trait's async byte-pipe
methods split into acquire-a-stream-half + consume-it, because that is
how `wasi:io/streams` expresses async byte flow in WASI 0.2. On WASI
0.3 these collapse into `stream<u8>`.

```wit
package zenoh:runtime@0.1.0;

interface link {
    use wasi:io/streams@0.2.7.{input-stream, output-stream};

    /// Errors reported by a link operation. Mirrors
    /// `zenoh_wasm_link::LinkError` in structure and semantics.
    variant link-error {
        /// Peer closed the link, or this side closed and the peer's
        /// buffered bytes drained. Distinct from `io` so callers can
        /// treat end-of-stream as non-fatal.
        closed,
        /// Socket-level or transport-level I/O failure. String payload
        /// mirrors the Rust trait's `LinkError::Io(String)` — a
        /// human-readable description, not an actionable code.
        io(string),
        /// Anything else: protocol-shim errors, memory-impl invariant
        /// violations. Mirrors `LinkError::Other(String)`.
        other(string),
    }

    /// Reliability advertisement (mirrors `Link::is_reliable`).
    enum reliability {
        reliable,
        best-effort,
    }

    /// Framing advertisement (mirrors `Link::is_streamed`, inverted for
    /// clarity: `streamed = true` means byte boundaries MAY split or
    /// merge; `preserved` means they are 1:1 with the peer's writes).
    enum framing {
        streamed,
        preserved,
    }

    /// A bidirectional byte-pipe link between two Zenoh endpoints.
    /// One resource represents one direction-agnostic link handle;
    /// callers acquire streams for read / write and drop this resource
    /// to close.
    resource link {
        /// Maximum useful chunk size for a single write, matching
        /// upstream's `BatchSize` (a `u16`). Larger writes should be
        /// split across multiple calls; the link is not obliged to
        /// honour writes larger than this.
        mtu: func() -> u16;

        /// Opaque, impl-defined local address. Format is impl-defined
        /// (`mem://pair-N`, `ext/host:port`, `ws-browser://local`, ...);
        /// callers must not parse it. Mirrors `Link::local_addr`.
        local-address: func() -> string;

        /// Opaque, impl-defined remote address. Mirrors
        /// `Link::remote_addr`.
        remote-address: func() -> string;

        /// Reliability advertisement.
        reliability: func() -> reliability;

        /// Framing advertisement.
        framing: func() -> framing;

        /// Take the writable half of this link. Returns an
        /// `output-stream` whose lifetime is bounded by this resource.
        /// May only be called once per link; subsequent calls trap.
        writable: func() -> result<output-stream, link-error>;

        /// Take the readable half of this link. Symmetric to
        /// `writable`. On stream error (`closed`), the underlying link
        /// is also closed.
        readable: func() -> result<input-stream, link-error>;

        /// Explicit close. Idempotent. Dropping the resource without
        /// calling `close` still closes; `close` is here for callers
        /// that want to observe close-time errors without waiting for
        /// the drop.
        close: func() -> result<_, link-error>;
    }

    /// Open a link to a caller-supplied address string. The address
    /// grammar is impl-defined; hosts document what they accept.
    /// Mirrors the shape of `Link::connect(addr)` on each impl
    /// (`WasiTcpLink::connect`, `BrowserWsLink::connect`).
    connect: func(address: string) -> result<link, link-error>;
}
```

Design notes:

- **Two-step stream acquisition rather than direct `write(list<u8>)`
  methods.** The Rust trait has `write(&[u8])` and
  `read(&mut [u8])` as separate async methods. Modelling those as
  direct WIT `write(list<u8>)` / `read(u32) -> list<u8>` under WASI 0.2
  is possible but blocks in the host implementation, because WIT 0.2
  functions are synchronous — they cannot suspend on the underlying
  socket without hidden host magic. Splitting into stream-acquisition
  matches how `wasi:sockets/tcp` and `wasi:sockets/udp` already
  expose their byte transports and lets the async wait live in the
  standard `wasi:io/poll` reactor.
- **MTU is `u16` (matches upstream `BatchSize`), not a WIT variant.**
  Same shape as the Rust trait; a future extension can add
  `mtu-hint: func() -> option<u16>` if hosts want to signal "unknown".
- **Both endpoint addresses are `string` and opaque.** Callers do not
  parse them. That's what the Rust trait promises; the WIT preserves
  it.
- **`connect` is a package-level function, not a resource static.**
  Aligns with how `wasi:sockets/tcp-create-socket` is packaged.
- **Listener side is omitted for M5.** Client-mode Zenoh only opens
  outbound links; the listener half is not on the M4b critical path
  and is deferred to a later milestone (§8).

### 3.2 `zenoh:runtime/clock`

Mirror of `zenoh_wasm_runtime::Clock`.

```wit
interface clock {
    /// Monotonic nanosecond timestamp. Zero point is impl-defined;
    /// only differences between values are meaningful. Mirrors
    /// `Clock::monotonic_now() -> Duration`.
    monotonic-now: func() -> u64;

    /// Sleep for at least `duration-ns` nanoseconds. May sleep longer.
    /// Under WASI 0.2 this maps to `wasi:clocks/monotonic-clock.
    /// subscribe-duration` followed by `wasi:io/poll.poll(...)`.
    /// Mirrors `Clock::sleep`.
    sleep: func(duration-ns: u64);
}
```

`u64`-ns rather than a WIT record for `Duration`: the Rust
`std::time::Duration` maps trivially, `wasi:clocks/monotonic-clock`
already uses this representation, and it's small on the wire.

### 3.3 `zenoh:runtime/random`

Mirror of `zenoh_wasm_runtime::Random`.

```wit
interface random {
    /// Error reported by `random.fill`. Mirrors
    /// `zenoh_wasm_runtime::RandomError`.
    variant random-error {
        /// No entropy source available.
        unavailable(string),
        /// Other error.
        other(string),
    }

    /// Fill a buffer of `len` bytes with cryptographic-quality
    /// randomness. On WASI 0.2 this delegates to
    /// `wasi:random/random.get-random-bytes`; on browser this delegates
    /// to `crypto.getRandomValues`. Mirrors `Random::fill`.
    ///
    /// Returned list length equals `len` on success.
    fill: func(len: u32) -> result<list<u8>, random-error>;
}
```

The Rust trait's `fill(&mut buf)` is out-parameter-shaped; WIT has no
out parameters, so the WIT surface is `fill(len) -> list<u8>`. Zero
extra copies on wasip2 (the host writes directly into the guest's
canonical ABI return buffer).

### 3.4 `zenoh:runtime/session`

The *exported* interface of the final `zenoh.component.wasm`. Not a
mirror of any single Rust trait — mirrors the top-level `zenoh::open`
+ `Session::declare_subscriber` / `session.put(...)` / etc. shape.

```wit
interface session {
    /// A Zenoh session handle. Corresponds to `zenoh::Session`.
    resource session {
        /// Constructor equivalent to `zenoh::open(config)`.
        ///
        /// `config-json5` is the caller's JSON5 config (matches
        /// upstream `Config::insert_json5` semantics); hosts that
        /// prefer a typed shape can grow a bespoke `zenoh:runtime/
        /// config` interface in a follow-up.
        open: static func(config-json5: string) -> result<session, string>;

        /// Publish `payload` on `key-expr`. Mirrors
        /// `session.put(key_expr, payload).wait()?`.
        put: func(key-expr: string, payload: list<u8>) -> result<_, string>;

        /// Declare a subscriber; returns a subscriber resource whose
        /// stream yields inbound samples.
        subscribe: func(key-expr: string) -> result<subscriber, string>;

        /// Explicit close. Mirrors `session.close().await`.
        close: func() -> result<_, string>;
    }

    /// A live subscription. Corresponds to `zenoh::Subscriber`.
    resource subscriber {
        /// Poll for the next sample. On WASI 0.2 this is a
        /// blocking-if-called call; hosts implement the wait via
        /// `wasi:io/poll`. On WASI 0.3 this becomes a `stream<sample>`
        /// on the resource.
        next: func() -> result<option<sample>, string>;
    }

    record sample {
        key-expr: string,
        payload: list<u8>,
    }
}
```

The M5 exported world:

```wit
world zenoh-session {
    import link;
    import clock;
    import random;
    import wasi:io/streams@0.2.7;
    import wasi:io/poll@0.2.7;
    // wasi:clocks and wasi:random are used by our clock/random default
    // impls (§4) but are not imported by the session component itself.

    export session;
}
```

Design notes on §3.4:

- **Session config is a JSON5 string.** Simplest surface today — the
  outer demo binaries already build config through
  `config.insert_json5(...)`. A typed `record` mapping would be more
  discoverable; punt to the milestone that first has a caller who
  benefits.
- **Errors are stringly-typed at the session boundary.** Upstream
  Zenoh's own `zenoh_result::Error = Box<dyn IError + Send + Sync>` is
  stringly-typed too. Growing a WIT variant later is backward-
  compatible.
- **Subscriber-yield is `option<sample>` behind a polling call, not a
  `stream<sample>`.** WASI 0.2 has no first-class `stream<T>` for
  values; that lands in 0.3. Under 0.2 the caller polls; under 0.3 the
  shape upgrades cleanly.

---

## 4. Component composition

Four physical `.wasm` component artifacts, plus one composition recipe.

```
zenoh-link-wasi-tcp.wasm      exports: zenoh:runtime/link
                              imports: wasi:sockets/tcp, wasi:io/streams,
                                       wasi:io/poll
                              provides: WasiTcpLink-shaped connect()

zenoh-link-ws-browser.wasm    exports: zenoh:runtime/link
                              imports: browser-supplied `zenoh:host/websocket`
                                       (bespoke — no WASI equivalent)
                              provides: BrowserWsLink-shaped connect()

zenoh-runtime-wasip2.wasm     exports: zenoh:runtime/{clock, random}
                              imports: wasi:clocks/monotonic-clock,
                                       wasi:random/random
                              provides: Direct-WASI defaults per
                                       docs/wasi-capability-map.md §4a
                                       (tier: direct WASI use).

zenoh-session.wasm            exports: zenoh:runtime/session
                              imports: zenoh:runtime/{link, clock, random}
                              contains: upstream/zenoh (patched) +
                                       zenoh-wasm-link-external +
                                       a WIT→Rust binding shim that
                                       adapts the imported `link` resource
                                       into an `Arc<dyn LinkUnicastTrait>`
                                       via `PortableLink`.
```

Composition (WASI 0.2 shape, `wac` syntax):

```
// zenoh.wac — composes the four .wasm above into a single artifact.
package zenoh:composed@0.1.0;

let link  = new zenoh:link-wasi-tcp { ... };
let sys   = new zenoh:runtime-wasip2 { ... };
let sess  = new zenoh:session {
    link:   link.link,
    clock:  sys.clock,
    random: sys.random,
    ...
};

export sess.session;
```

`wac plug zenoh-session.wasm --plug zenoh-link-wasi-tcp.wasm --plug
zenoh-runtime-wasip2.wasm -o zenoh.component.wasm` gives the same
result imperatively. The composed `zenoh.component.wasm` exports only
`zenoh:runtime/session` and imports only WASI 0.2 interfaces —
Wasmtime, Jco, or any other WASI 0.2 host can instantiate it.

The browser variant swaps the link component:

```
wac plug zenoh-session.wasm \
    --plug zenoh-link-ws-browser.wasm \
    --plug zenoh-runtime-wasip2.wasm \
    -o zenoh.browser.wasm
```

…and now `zenoh.browser.wasm` imports the bespoke
`zenoh:host/websocket` capability (browser-supplied) plus WASI 0.2
clocks and random (Jco or a wasi-polyfill supplies these).

Design intent: **the session component is the same wasm bytes across
targets**; only the capability providers change.

---

## 5. Injection strategy — how upstream `zenoh` accepts a WIT `Link`

Two layered options; recommendation at the bottom.

### 5a. Keep the ExternalLinkRegistry, layer WIT on top

The M3 `LinkManagerUnicastExternal` already accepts any `Arc<dyn
LinkUnicastTrait>` on the Rust side. On the outer boundary of
`zenoh-session.wasm` we write a small `WitLinkAdapter` struct:

```rust
struct WitLinkAdapter {
    inner: crate::bindings::zenoh::runtime::link::Link,
    // (opaque WIT resource handle produced by wit-bindgen)
    local_addr: String,
    remote_addr: String,
}

impl zenoh_wasm_link::Link for WitLinkAdapter {
    fn mtu(&self) -> u16 { self.inner.mtu() }
    async fn write(&self, buf: &[u8]) -> Result<usize, LinkError> {
        // acquire output-stream lazily, then write to it
        ...
    }
    ...
}
```

Then in `Session::open`'s WIT-side implementation we do:

```rust
let wit_link = zenoh::runtime::link::connect(&addr)?;
let portable: Arc<dyn Link + Send + Sync> = Arc::new(WitLinkAdapter::wrap(wit_link, ...));
let upstream_link: Arc<dyn LinkUnicastTrait> =
    Arc::new(PortableLink::new(portable)?);
ExternalLinkRegistry::shared().register_endpoint(&endpoint, upstream_link);
```

Zero upstream changes beyond patches 0001–0017. Zero new registry
mechanism. All the M3 injection surgery keeps paying rent. The
WitLinkAdapter is ~150 LOC and mirrors `PortableLink` in structure.

### 5b. Add a dedicated `SessionBuilder::with_wit_link` upstream

Alternative: patch 0018 adds a public constructor variant that takes
an already-wrapped WIT link and skips the registry step entirely.
Cleaner API for a component consumer but touches upstream's public
`Session` surface — the same "too much public API for too specific a
use case" objection the M3 plan raised against strategy (b).

### Recommendation: 5a

The M3 plan §4 already argued that the registry-based approach is the
right long-term shape. That argument extends unchanged here: keeping
the registry means M4a's demo, M4b's demo, and the M5 component all
compose against the same upstream code path. If we introduce 5b later
we can drop the registry-side wiring; nothing about 5a forecloses 5b.

The one non-trivial mechanical piece is stream-shape translation.
Upstream's `LinkUnicastTrait::write(buf: &[u8]) -> ZResult<usize>` is
an async fn; the WIT resource exposes streams for read/write. Between
them the WitLinkAdapter must (i) call `link.writable()` once on first
use to obtain the `output-stream`, (ii) call `output-stream.write` (or
`blocking-write-and-flush` for the initial handshake) inside its
`impl Link::write`, (iii) handle the `stream-error` variant → `LinkError`
mapping. Same shape symmetry-partner for read. That's fiddly but
routine; the shape M2d already carries for `WasiTcpLink` over
`std::net::TcpStream` is the template.

---

## 6. Recommended sequencing

Smallest surface first, largest scope-shift last.

### Phase 1 — publish `zenoh:runtime/link` as an interface-only WIT

Deliverables:

- `wit/` directory at the workspace root with the `zenoh:runtime`
  package (§3.1–§3.3 interfaces).
- `crates/zenoh-wasm-link-wit/` — a new crate that generates
  Rust bindings via `wit-bindgen` and provides two round-trip
  adapters:
  - `WitLinkFromPortable`: takes an `Arc<dyn zenoh_wasm_link::Link
    + Send + Sync>` and *exports* it as the WIT `link` resource.
  - `PortableLinkFromWit`: takes an imported WIT `link` resource and
    implements `zenoh_wasm_link::Link` for it.
- Build target: `wasm32-wasip2` component. Use `cargo component build`
  (or `cargo build --target wasm32-wasip2 && wasm-tools component new`).
- Unit tests: pair a `MemoryLink` behind `WitLinkFromPortable`, wrap
  the exported resource with `PortableLinkFromWit`, run the round-trip
  through `wasmtime` in-process (`wasmtime::component::Component`).

Cost: ~500-800 LOC, mostly boilerplate that `wit-bindgen` generates.
No upstream Zenoh dep at all — this phase is a self-contained proof
that the WIT surface expresses `Link` semantics faithfully.

### Phase 2 — publish `zenoh:runtime/{clock, random}` and package the wasip2 providers

Deliverables:

- `crates/zenoh-wasm-runtime-wit/` — WIT bindings for `clock` and
  `random`.
- `zenoh-runtime-wasip2.wasm` component: imports
  `wasi:clocks/monotonic-clock` + `wasi:random/random`, exports
  `zenoh:runtime/{clock, random}`. Ten-line component per interface.
- `zenoh-link-wasi-tcp.wasm` component: wraps `WasiTcpLink` behind the
  §3.1 export.
- `zenoh-link-ws-browser.wasm` component: wraps `BrowserWsLink`.
  Requires the bespoke `zenoh:host/websocket` WIT (browser-supplied);
  reference implementation in a `jco`-shaped JS shim.

Cost: ~400-600 LOC total, plus the JS shim (~200 LOC of glue).

### Phase 3 — Zenoh session as a component consuming those capabilities

Deliverables:

- `zenoh-session.wasm` component: exports `zenoh:runtime/session`,
  imports `zenoh:runtime/{link, clock, random}`. Internally: upstream
  `zenoh` (patched, `--features link-memory` currently) + our M3
  reverse adapter + a Phase-1-shaped `PortableLinkFromWit`.
- `wac` composition recipe (`compose/zenoh-wasip2.wac`,
  `compose/zenoh-browser.wac`).
- Turnkey reproducer script `scripts/m5-e2e.sh` analogous to
  `scripts/m4b-e2e.sh` — starts `zenohd`, composes
  `zenoh.component.wasm`, runs under `wasmtime run --wasi
  preview2=y ...`, asserts subscribe / put / echo.

Cost: hard to estimate without doing Phase 1 first. Order-of-magnitude
guess: ~800-1200 LOC of new adapter code, ~300 LOC of composition
recipes, plus whatever new patches the upstream `zenoh` needs to
build cleanly as a component (there may be `wasi_snapshot_preview1`
polyfill collisions worth documenting). Likely one or two additional
upstream patches to clean up remaining wasm-hostility not surfaced by
the core-module M4b demo.

### Phase 4 — publish `zenoh.component.wasm` as a bundled artifact

Deliverables:

- CI job that builds all four components on push to `main`, runs
  `wac plug ...`, and publishes the composed
  `zenoh.component.wasm` (wasip2-flavour and browser-flavour) as
  release artifacts.
- Consumer README examples: (i) wasmtime host in Rust, (ii) Node.js
  host via `jco` transpile, (iii) browser host via
  [`wasi-polyfill`][wasi-polyfill] or a bespoke browser runtime.
- WASI 0.3 preview branch: same components rebuilt with the WIT
  interfaces using `stream<u8>` and `future<T>` directly, tracked
  separately until wasmtime's 0.3 support is on-by-default.

[wasi-polyfill]: https://github.com/bytecodealliance/wasi-polyfill

Cost: mostly infrastructure. The interesting per-artifact size
question (how big is `zenoh.component.wasm`?) becomes measurable at
this point. M4b's binary is ~6.9 MiB unstripped release wasip2; the
composed component is likely comparable + WIT-adapter overhead.

---

## 7. Cost estimate

| Phase | LOC (new) | Files | Time-in-agent-days | Complexity |
|---|---|---|---|---|
| P1: `link` WIT + Rust ↔ WIT round-trip | 500-800 | ~6 (WIT, bindings crate, adapter, tests) | 3-5 | Small — largely `wit-bindgen`-generated |
| P2: `clock` + `random` + wasip2 providers + link providers | 400-600 | ~10 | 4-6 | Small — mostly wiring |
| P3: session component + `wac` compose + M5-e2e reproducer | 800-1200 (Rust) + 300 (WIT / WAC) + probable 1-2 upstream patches | ~15 files + upstream patches | 8-14 | Medium — session-side WIT resource lifetimes, potential upstream patches, e2e debugging |
| P4: bundled artifact + CI + consumer docs | infra + docs | ~15 files | 4-6 | Small — infrastructure |
| **Total** | **~2000-3000 LOC + WIT + composition + docs** | | **~20-30 agent-days** | **Medium (comparable to M3's own cost estimate)** |

Comparison to M3: M3 was ~700-850 LOC (§7 of that plan), one new
crate, two patches, four milestone doc-records, and delivered a
runtime witness in M4a. M5 is roughly 3× larger in LOC, but the shape
is more uniform: four Phase-shaped chunks with clean interfaces
between them, each independently useful.

The dominant risk is Phase 3's upstream-patch fallout. Everything
patch 0001–0017 addressed was found by attempting to build and run
`zenoh` on wasip2 as a core module; there are latent wasm-hostility
sites still under features (§2 rows 3-15 in
`docs/milestone-4b-spawn-blocking-audit.md` and equivalent in
`-nested-block-on-audit.md`) that turning on component packaging may
force us to touch. Not because component packaging is more hostile,
but because it changes which code paths compile and get exercised
during test runs.

---

## 8. Follow-up milestones

Once M5 lands, the natural M6 workspace:

- **M6a — Cloudflare Durable Object as a Zenoh router.** Wasmtime hosts
  a Zenoh router component (i.e. `Peer` or `Router` `whatami`, not
  `Client`) inside a Cloudflare Durable Object. Requires (i) turning
  `whatami=Peer` / `Router` back on for wasip2 (patches 0011/0014 gate
  scouting to native-only, but explicit `connect.endpoints` should
  still let a wasip2 peer route), (ii) a `zenoh:host/durable-storage`
  WIT for state persistence across restarts, (iii) careful thought
  about session lifetimes vs. DO alarm-driven wake-ups. Big and
  interesting; probably the *first* real deployment story.
- **M6b — MessagePort transport in browser.** Bespoke
  `zenoh:runtime/link` provider backed by browser `MessagePort` for
  intra-page / cross-Worker Zenoh sessions. Referenced in the M2a
  design record §5.5 and the WASI capability map §4c as a browser-only
  need with no WASI analog. Small — the browser Link crate template
  already exists (M4c).
- **M6c — `wasi:sockets/udp` link when the capability lands.** WASI
  0.2's UDP surface is present but its multicast join is unverified
  (capability map §7 open question 1). When UDP multicast lands cleanly,
  add a UDP `zenoh:runtime/link` variant and let wasip2 Zenoh
  participate in scouting.
- **M6d — WebTransport transport in browser.** Second bespoke
  browser-side `Link`. Datagram-flavour surfaces `is_streamed = false`,
  `is_reliable = false`; stream-flavour is the same shape as WebSocket
  but with better multiplexing. See capability map §4c.
- **M6e — Shared-memory buffer handoff via `SharedArrayBuffer` /
  cross-origin isolation.** Audit §3 bucket J and capability map §4c.
  Zero-copy payload handoff between co-located components; the
  Component Model has no first-class support today, so this is
  bespoke WIT + host resource.

---

## 9. Open questions

1. **WIT `resource` semantics vs. `Arc<dyn Trait>` semantics.** Rust
   trait objects are freely `Arc`-cloneable; the caller decides
   sharing. WIT resources have single-owner semantics unless the WIT
   author declares them shareable. `Link` is `Arc<dyn ...>` on our
   Rust side; the WIT `resource link` is single-owner. Impedance
   mismatch at the WitLinkAdapter boundary: we need to `Clone` the
   WIT resource (via `wit-bindgen`'s `.own_handle()`) or accept that
   the session component owns the link outright and any registry
   ergonomics move Rust-side. Leaning toward the second (registry
   ownership moves inside the session component; caller-facing
   handle is single-owner), because it matches how the WASI world
   already treats sockets.

2. **Component Model async status in WASI 0.2 vs 0.3.** WASI 0.2's
   canonical shape for async byte flow is `wasi:io/streams` +
   `wasi:io/poll`, which is what §3.1 uses. WASI 0.3 replaces this
   with native `stream<u8>` and `future<T>`. As of my cutoff, 0.3 is
   supported in `wasm-tools` and `wasmtime` behind an unstable
   flag; the semantics of resource lifetimes across a stream boundary
   are still under discussion. Recommendation: build against 0.2,
   version the package `zenoh:runtime@0.1.0`, and cut a
   `zenoh:runtime@0.2.0` that uses native async when 0.3 goes stable.

3. **Does upstream Zenoh's async-fn signature translate cleanly to
   WIT?** Trickier surface: `Session::open`,
   `Session::declare_subscriber`, and the whole `IntoFuture` shape.
   Under WASI 0.2 these become synchronous WIT functions that internally
   drive an async runtime; a caller invocation is a blocking-until-
   done call from the host's perspective. That's fine for wasmtime
   (which drives a runtime under the hood) but may be surprising for
   a browser JS host. Alternative: expose `open` as returning a
   `future<result<session, string>>` under 0.3, or offer a `poll`-based
   completion under 0.2. Prefer the latter (matches how
   `wasi:sockets/tcp.start-connect` returns immediately, then
   `finish-connect` is polled).

4. **Multi-session per component?** Our current shape (M4a, M4b) is
   one session per binary. WIT resources naturally support many, but
   `ExternalLinkRegistry::shared()` is a process-wide singleton.
   Making the registry per-session inside the WIT-adapter is a small
   Rust-side change (`ExternalLinkRegistry::new()` already exists;
   thread it through `TransportManagerBuilder`) but worth being
   deliberate about before Phase 3.

5. **Composition tool choice.** `wac` (Bytecode Alliance) is the
   composition tool the ecosystem has consolidated on. `wasm-tools
   compose` (older shape) still exists but is legacy. `wasmcm` is not
   a canonical tool — the handoff §92 mention is probably a
   placeholder for whatever the current tool is; treat it as an alias
   for `wac`. Fabric-side, `jco` transpiles a composed component into
   a JS module for browsers / Node hosts; this is what a browser
   demo would use.

6. **Rust ↔ WIT `.wasm` size and startup overhead.** M4b's monolith
   is ~6.9 MiB unstripped. A componentised session (upstream Zenoh +
   binding shims + `wasi:io` stream glue) will grow somewhat; the
   Bytecode Alliance's own components typically add 100-500 KiB of
   `wit-bindgen` overhead per interface. Not a blocker; worth
   measuring at end of Phase 3 to catch surprises early.

7. **Do we need a `zenoh:runtime/runtime` interface for spawning
   tasks?** M2b defines a Rust `Runtime` trait with `spawn`, but on
   the component-model side, spawning is the host's responsibility
   — a component doesn't spawn cooperative tasks; it awaits imported
   futures. `Runtime` in the Rust sense collapses to "which executor
   drives this component's exports", which is a host concern.
   Recommendation: don't expose a `runtime` interface in WIT. Keep
   the Rust `Runtime` trait for outer-workspace consumers; the
   session component uses whatever runtime the host provides
   implicitly.

8. **Where does `zenohd`-flavour routing fit?** M5 defines a
   `session` interface analogous to `zenoh::open` on the client. A
   router-mode component (`whatami=Router`) has a very different
   shape — it exposes accept-side link resources and requires the
   patches 0011/0014 currently gate. Deferring to M6a.
