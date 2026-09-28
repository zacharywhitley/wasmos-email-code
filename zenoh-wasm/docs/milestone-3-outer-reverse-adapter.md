---
milestone: M3-outer-reverse-adapter
date: 2026-07-29
topic: foundation
status: shipped
patches:
  - patches/0007-zenoh-link-external.patch
scripts:
examples:
prerequisite_milestones:
  - M2-link-abstraction
  - M2c-native-link-adapter
  - M3-plan
followup_milestones:
  - M4a-native-zenohd-interop
  - M4c-browser-websocket-link
summary: |
  Outer reverse adapter — ships `crates/zenoh-wasm-link-external`
  with a `PortableLink` wrapper that presents an
  `Arc<dyn zenoh_wasm_link::Link>` as upstream's
  `Arc<dyn LinkUnicastTrait>`, closing the loop with M2c so any
  concrete transport (memory, wasi TCP, browser WS, native TCP) can
  be handed to patch 0007's `ExternalLinkRegistry` on `zenoh::open`.
  Gated on paired Cargo features `send` + `native` with a
  `compile_error!` if only one is on.
---
# Milestone 3 — Outer reverse adapter (`zenoh-wasm-link-external`)

Status: prototype landed as `crates/zenoh-wasm-link-external`.

Companion to `docs/milestone-3-plan.md` sec 4 (recommendation) and sec
5.4 (patches list) — this is the outer-workspace half of Milestone 3.
The upstream half is `patches/0007-zenoh-link-external.patch` (Agent A's
work, in flight); this crate is one atomic piece that consumes it.

All line numbers refer to the pinned upstream submodule commit
`81c6c933b6e41d72a05f04c4442ef57717ddc72b` (tag `1.9.0`). Submodule
`describe --tags` printed `1.9.0` on first attempt — no reset required.

---

## 1. Framing — why this crate closes the loop

Milestone 2c landed `zenoh-native-link-adapter`: a small wrapper that
takes an upstream `Arc<dyn LinkUnicastTrait>` and exposes it as our
portable `zenoh_wasm_link::Link`. That was the *forward* direction — it
lets outer-workspace code (session helpers, tests) consume upstream TCP
/ WS / QUIC without importing upstream's native-only dep set.

Milestone 3's overall goal is to teach upstream's session-open path to
accept a portable link. Strategy (a) in `milestone-3-plan.md` sec 4
does that by adding a `LinkKind::External` variant with a registry:
patch 0007 introduces `ExternalLinkRegistry` in
`upstream/zenoh/io/zenoh-links/zenoh-link-external/`, keyed by an
`Arc<dyn LinkUnicastTrait>` and looked up on `zenoh::open`.

But our own crates only produce `Arc<dyn Link>` — the portable trait.
Something has to bridge the two so callers can hand a `MemoryLink` (or
future `wasi:sockets/tcp` link) to patch 0007's registry. That
something is this crate: the *reverse* of M2c, wrapping our
`Arc<dyn Link + Send + Sync>` as `Arc<dyn LinkUnicastTrait>`.

Together, M2c + M3-reverse form the closed loop the audit needs: any
concrete transport (native TCP, browser WS, wasi TCP, memory) can be
consumed anywhere the other side is expected, because trait-vocabulary
translation is confined to two small adapter crates and neither the
outer nor the inner workspace depends on the other's dep graph.

---

## 2. Shape decisions

### 2.1 Type name: `PortableLink`

The forward adapter wraps something native and calls it `UpstreamLink`
(from the outer workspace's viewpoint — "the link is from upstream").
The reverse adapter wraps something portable, and from patch 0007's
viewpoint it *is* the portable link surface. `PortableLink` reads
naturally at both construction sites (`PortableLink::new(memlink)`) and
consumption sites (registry map values are conceptually
`Arc<PortableLink>`).

Rejected names: `WasmLinkAsUpstream` (accurate but wordy),
`ExternalLink` (collides with the `zenoh-link-external` crate name and
misleadingly implies it's the registry's own type). The prefix
constant `EXTERNAL_LOCATOR_PREFIX = "ext"` is exported instead so
callers who need the string can spell it once.

### 2.2 Wrapper struct vs blanket impl

Same choice M2c made, same reason: `get_src` / `get_dst` return
`&Locator`. Even if `Link::local_addr` returned an owned `String`, we'd
still need to convert to `Locator` (an `EndPoint`-shaped type) once
per wrap and cache the result. A blanket impl on foreign `L: Link`
can't carry that cache without re-allocating on every call. Reinforcing
reason: the future generalisation where a single portable link
multiplexes reliability tiers (mirror of upstream's
`NewLink::MixedReliability`) needs a place to state the choice
explicitly — a wrapper is where that state lives.

### 2.3 `Send + Sync` bound handling

Upstream's `LinkUnicastTrait: Send + Sync` is unconditional. Our
`Link` trait deliberately does NOT declare `Send + Sync` as a
supertrait (see `milestone-2-link-abstraction.md` sec 3.3): forcing
it would preclude browser wasm impls that own non-Sync state. That
tension is exactly what M2c's Cargo hygiene surfaces: the `send`
feature toggles whether `async_trait`-produced futures are `Send`.

Resolution here mirrors M2c:

1. Two Cargo features: `send` (default on, forwards to
   `zenoh-wasm-link/send`) and `native` (default on, gates the upstream
   deps).
2. A `compile_error!` in `lib.rs` if `native` is on without `send` —
   the failure would otherwise land as an inscrutable "method signature
   does not match" error deep in the trait impl.
3. A second `compile_error!` used to sit here that rejected
   `native + target_family = "wasm"` outright. It was removed after
   patches 0003 (`zenoh-link-commons` wasm featureset), 0007
   (`zenoh-link-external`) and 0008 (`socket2` wasm cfg) made the
   upstream dep set actually compile on `wasm32-wasip2` /
   `wasm32-unknown-unknown`. The `native` feature now composes with
   both wasm targets cleanly. Consumers that specifically want the
   empty-doc-only shape can still write `default-features = false,
   features = ["send"]`, but there is no compile-time reason to. See
   `docs/milestone-4b-wasip2-tcp-interop.md` §5 open question 2, which
   filed the removal follow-up; the in-tree copy of `PortableLink`
   inside `zenoh-wasm-m4b-demo/src/portable_link.rs` can now collapse
   back onto `zenoh_wasm_link_external::PortableLink` in a future
   cleanup pass.

The stored trait object is
`Arc<dyn Link + Send + Sync + 'static>` — explicit bounds because our
`Link` doesn't have them as supertraits. That means a browser-side
`!Send` `Link` impl cannot construct a `PortableLink`, which is
semantically correct: patch 0007's upstream registry stores
`Arc<dyn LinkUnicastTrait>` and upstream's transport spawns tasks that
require Send.

### 2.4 Error mapping (`LinkError` → `zenoh_result::Error`)

Design goal: pair symmetrically with M2c's `map_upstream_err` so that
a round trip through both adapters is class-preserving on errors.

| `LinkError` (in) | Carrier synthesised (out)                | Rationale                                                |
| ---------------- | ---------------------------------------- | -------------------------------------------------------- |
| `Closed`         | `zerror!(io::Error(BrokenPipe) => "..")` | `BrokenPipe` is in M2c's Closed set (`classify_io`), so a reverse trip preserves the "peer closed" classification. |
| `Io(msg)`        | `zerror!(io::Error(Other, msg) => "..")` | Preserves io flavor. Original `ErrorKind` was already lost when the portable trait stringified it (M2a sec 3.4). |
| `Other(msg)`     | `zerror!("portable link error: {msg}")`  | No io in the source chain — a protocol / shim violation. M2c would map this to `Io` on the reverse trip; that's an acceptable one-way asymmetry given the trait's deliberate lack of a "protocol" carrier upstream. |
| unknown variant  | Io-flavored bucket via `Display`         | `LinkError` is `#[non_exhaustive]`; the wildcard arm keeps the crate compiling if future variants are added. |

The `zerror!(io => "...")` macro form places the `io::Error` on the
`ZError::source` chain, which is what M2c's `classify_io` walks. Not
wrapping with `zerror!` (i.e. boxing the raw io::Error) would work too,
but the wrapped form matches upstream's own idiom throughout
`zenoh-link-commons`.

### 2.5 Locator scheme choice

`Locator::new("ext", local_addr, "")` gives us `ext/<opaque>` locators
consistent with `EXTERNAL_LOCATOR_PREFIX` in patch 0007. The prefix is
exported (`pub const EXTERNAL_LOCATOR_PREFIX: &str = "ext"`) so callers
don't repeat the string.

The wrapped `Link`'s `local_addr` / `remote_addr` strings are opaque
per the portable trait's contract (M2a sec 3.1). `Locator::new`
rejects any address containing `?` or `#` (metadata / config
separators); `from_arc` returns `ZResult<Self>` and surfaces that
failure early. Every `Link` impl shipping today (`MemoryLink` →
`mem://pair-N/{a,b}`) passes without issue.

Alternatives considered:

- Rewrite the address into a monotonic counter (`ext/pair-0`,
  `ext/pair-1`, ...): loses the ability to debug which underlying link
  is which, and requires a global counter with the same
  concurrent-tests hazard as the memory link's own numbering.
- URL-encode `?` / `#` before insertion: adds a dep on
  `percent-encoding` for a case that no shipping impl produces. Deferred
  until it bites.

---

## 3. Comparison to M2c

Structurally identical: same standalone-workspace shape, same
optional-dep + `native` feature workaround for cargo #14645, same
compile-error rail on `native` + `!send`, same inline `#[cfg(test)]`
test suite. The `native` + wasm compile_error M2c still carries has
been removed here (see §2.3 above); M2c can follow suit whenever its
own upstream deps (`zenoh-transport`) are similarly wasm-safe, but
that's a separate audit and out of scope for the M3 crate.

Differences, and why:

| Aspect                | M2c (`UpstreamLink`)          | M3 (`PortableLink`)                |
| --------------------- | ----------------------------- | ---------------------------------- |
| Wraps                 | `Arc<dyn LinkUnicastTrait>`   | `Arc<dyn Link + Send + Sync>`      |
| Implements            | `Link`                        | `LinkUnicastTrait`                 |
| Send bound on inner   | supertrait (implicit)         | explicit — `Link` doesn't imply it |
| Discards on adapt     | `Option<Priority>` → `None`   | `Option<Priority>` ignored arg     |
| Cached state          | `String` local/remote addrs   | `Locator` src/dst                  |
| Error currency in→out | `zenoh_result::Error` → `LinkError` | `LinkError` → `zenoh_result::Error` |
| Ok(0) handling        | reinterpreted as Closed       | not needed (portable trait has its own Closed variant) |
| Ancillary methods     | none (Link is smaller)        | `get_interface_names` → `vec![]`, `get_auth_id` → static `Tcp` |
| Tests use             | hand-written `MockLink`       | `MemoryLink::pair()` from `zenoh-wasm-link-memory` |

The "test uses" difference is worth calling out: M2c had to hand-roll a
mock because upstream doesn't ship a pure-in-memory
`LinkUnicastTrait` impl. We *do* ship a pure-in-memory `Link` impl, so
we use it directly as both the driver and the sink — better test
fidelity for less code.

---

## 4. Test approach

Six behavioural tests + one static-assertion test + one object-safety
test (8 total). All use `MemoryLink::pair()` as the concrete portable
link; side `a` is wrapped as `PortableLink`, side `b` stays raw so tests
can drive the other end.

- `metadata_passes_through` — every metadata method (`get_mtu`,
  `is_reliable`, `is_streamed`, `get_src`, `get_dst`,
  `get_interface_names`, `get_auth_id`, `supports_priorities`) matches
  the underlying `MemoryLink`'s values, modulo the `ext/` locator
  prefix injection.
- `wrapped_write_reaches_raw_read` — `LinkUnicastTrait::write` on the
  wrapped side; raw `Link::read_exact` on the other side. Verifies the
  adapter forwards bytes verbatim.
- `raw_write_reaches_wrapped_read` — the reverse direction.
- `write_after_peer_drop_maps_to_closed_flavored_error` — drops the
  peer, then a wrapped-side write; walks the returned Error's source
  chain and asserts an io::Error of a "peer closed" ErrorKind is
  present. This is the exact shape M2c's `classify_io` would need to
  map back to `LinkError::Closed`, so this test guarantees the M2c ↔
  M3 round-trip is class-preserving.
- `read_after_peer_drop_maps_to_closed_flavored_error` — same, on the
  read path.
- `map_link_err_classifies_variants` — direct unit test on the
  standalone `map_link_err` function, covering all three enum variants.
- `close_is_idempotent` — asserts our reverse adapter preserves the
  portable trait's close-many-is-legal contract.
- `wrapped_is_dyn_link_unicast_trait` — constructs
  `Arc<dyn LinkUnicastTrait>` from a wrapped `PortableLink` and
  exercises a method through the vtable, catching regressions to
  object-safety.
- `_assert_send_sync` (compile-time) — instantiates a helper
  `fn assert<T: Send + Sync>()` on `PortableLink`,
  `Arc<PortableLink>`, and `Arc<dyn LinkUnicastTrait>`. If any becomes
  `!Send`/`!Sync`, the crate stops building.

What isn't tested here:

- `write_all` / `read_exact` beyond what one round-trip needs. Both
  delegate to the wrapped link with `map_link_err`, same shape as
  `write` / `read` and covered by inspection of the trivial impl.
- Interaction with a real `ExternalLinkRegistry`. That's an integration
  concern belonging to whichever crate first wires the two together
  (`zenoh-wasm-session` or similar, per `milestone-3-plan.md` sec 7).
  Deferring keeps this crate atomic.

---

## 5. Consumption pattern

The library crate has no dependency on `zenoh-link-external`; patch
0007's registry does the wiring. The full end-to-end shape a session-
open helper would build looks like:

```rust
use std::sync::Arc;
use zenoh_link_commons::LinkUnicastTrait;
use zenoh_wasm_link_external::PortableLink;
use zenoh_wasm_link_memory::MemoryLink;

let (a, b) = MemoryLink::pair();

// Wrap side `a` as an upstream link.
let wrapped: Arc<dyn LinkUnicastTrait> =
    Arc::new(PortableLink::new(a).expect("valid locator addresses"));

// Register under an `ext/...` locator key. Patch 0007 supplies
// `ExternalLinkRegistry`.
zenoh_link_external::ExternalLinkRegistry::shared()
    .register("ext/pair-42", wrapped);

// Now `zenoh::open(config)` with `config.connect.endpoints =
// ["ext/pair-42"]` reaches `LinkManagerUnicastExternal::new_link`,
// looks up "ext/pair-42" in the registry, and drives the Init/Open FSM
// against our wrapped MemoryLink. Side `b` stays with the caller (or
// gets handed to a test peer / mock router).
```

The registry is a caller concern; this crate's payload is purely the
`LinkUnicastTrait` impl on `PortableLink`. That keeps the crate
buildable and testable *before* patch 0007 lands — which is exactly
the situation the outer-workspace half needs to accommodate.

---

## 6. Open questions

1. **`get_auth_id` variant choice.** `LinkAuthId::Tcp` is the closest
   neutral variant (unit variant, no cert). Upstream might add
   `LinkAuthId::External` in a follow-up; if so, switch here. Not
   blocking: no upstream caller inspects auth id for non-TLS transports.
2. **Address encoding for exotic `Link` impls.** The current
   `Locator::new("ext", addr, "")` accepts most strings but rejects
   `?` and `#`. No shipping impl produces those characters; if a
   future one does (a query-stringy `url` form?) either add
   percent-encoding here or make impls normalise their `local_addr`.
3. **`MixedReliability` handling.** Our `Link` trait is single-flavour;
   we always produce `NewLink::Single` on the caller side. Same
   limitation `milestone-3-plan.md` sec 9 open question 4 documents;
   nothing new to say here.
4. **Registry-in-tests vs registry-in-integration-crate.** M3's plan
   mentions an optional `demo::run_with_registry` helper behind a
   feature flag. We deliberately omitted it: the caller ergonomics
   belong in `zenoh-wasm-session` (a Milestone-3-adjacent crate) or in
   whatever binary crate first wires patch 0007's registry to a real
   `zenoh::open`. Adding it here would (a) make the crate's build
   dependent on patch 0007 landing and (b) duplicate work that a
   session-helper crate is going to do anyway.
5. **Whether the wrapper should own the peer side.** The current
   `PortableLink` wraps one side; the caller keeps the other. A
   `PortableLink::pair() -> (PortableLink, PortableLink)` shortcut
   could exist for the very common "wrap both sides of a memory pair
   for a self-loop test" case, but that couples this crate to
   `zenoh-wasm-link-memory` (currently only a dev-dep) and offers no
   generality — it works for memory but not for wasi/tcp or browser
   ws. Deferred to the session-helper crate.
