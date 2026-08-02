---
milestone: M2c-native-link-adapter
date: 2026-07-29
topic: foundation
status: shipped
patches:
scripts:
examples:
prerequisite_milestones:
  - M2-link-abstraction
followup_milestones:
  - M3-outer-reverse-adapter
summary: |
  Native `LinkUnicastTrait` to portable `Link` adapter — ships
  `crates/zenoh-native-link-adapter` with an `UpstreamLink` wrapper
  that consumes `Arc<dyn LinkUnicastTrait>` from upstream Zenoh and
  exposes it as `zenoh_wasm_link::Link`, caching stringified locators
  and mapping upstream io-error chains onto `LinkError::Closed`/`Io`.
  Wrapper (not blanket impl) so `local_addr(&self) -> &str` can
  borrow from cached storage the trait would otherwise re-allocate
  on every call.
---
# Milestone 2c — Native `LinkUnicastTrait` → portable `Link` adapter

Status: prototype landed as `crates/zenoh-native-link-adapter`.

Follow-up to Milestone 2a (`docs/milestone-2-link-abstraction.md` sec 4,
option (a)), which reserved a crate slot for exactly the shape landed
here. Renamed on arrival to `zenoh-native-link-adapter` so the *native-
only* scope is unambiguous — the peer wasip2 and browser adapters
should get analogous names, not share an `-upstream` slot.

---

## 1. Framing

Audit `docs/wasm-portability-audit.md` sec 3 Bucket A and sec 9.4
established that upstream `zenoh-link-commons` cannot compile on
`wasm32-*` (its bind/connect/MTU/DSCP paths ride `socket2` and tokio
utilities unconditionally), and that retrofitting it in place would
delete most of what makes it valuable on native. M2a sec 4 chose
option (a) — a small native-only adapter crate — over an upstream PR,
because upstream's `LinkUnicastTrait` and our `Link` deliberately
differ in vocabulary (no `Priority`, string addresses, no
`LinkAuthId`), so any shared crate still needs an adaptation layer.

---

## 2. Adapter shape: blanket impl vs wrapper struct

Rust coherence allows `impl<T: LinkUnicastTrait> Link for T` — `Link`
is local. Rejected in favour of a wrapper struct for one binding
reason: `Link::local_addr(&self) -> &str` returns a borrow, and
upstream only exposes `Locator`, whose `Display` impl is the only path
to a string form. Producing `&str` requires cached storage; a blanket
impl on foreign types cannot carry that state without allocating on
every call.

Reinforcing reasons: (a) the blanket impl would eat downstream design
space (a foreign `T` couldn't have its own `Link` impl); (b) upstream's
`LinkUnicast(NewLink::MixedReliability { .. })` hides two byte-pipes
behind one handle, and a constructor makes the reliable-vs-best-effort
choice explicit where a blanket impl would obscure it.

The wrapper is `pub struct UpstreamLink { inner: Arc<dyn
LinkUnicastTrait>, local_addr: String, remote_addr: String }` with
`from_arc`, `new<L: LinkUnicastTrait + 'static>`, `from_link_unicast`,
plus `From` impls for `Arc<dyn ...>` and `LinkUnicast`. An `inner()`
accessor is the escape hatch for upstream-only metadata
(`LinkAuthId`, `get_interface_names`, real `Locator`) not surfaced on
`Link`.

---

## 3. Error mapping

Upstream returns `zenoh_result::Error = Box<dyn IError + Send + Sync>`.
`LinkError` has three variants: `Closed`, `Io(String)`, `Other(String)`.
The mapping (`map_upstream_err`, `pub`):

| Upstream signal | `LinkError` | Rationale |
| --- | --- | --- |
| `Ok(0)` from `read` with non-empty buffer | `Closed` | Streamed EOF is `Ok(0)` upstream. |
| `std::io::Error` (direct or in `.source()` chain) with `ErrorKind` in `UnexpectedEof \| BrokenPipe \| ConnectionReset \| ConnectionAborted \| NotConnected` | `Closed` | Peer-close / half-shutdown; `ZError` wraps io::Error in `.source()`. |
| Any other `std::io::Error` | `Io(display)` | Socket-level failure. |
| No io::Error in the chain | `Io(display)` | Conservative default. |

`Other` is unused by the adapter — upstream has no non-io error class
of its own; the variant exists in `LinkError` for browser/memory impls.
`close` is made idempotent: an upstream close that would map to
`Closed` is reinterpreted as `Ok(())`, because upstream's TCP impl
errors "not connected" on second `shutdown` and our trait promises
close-many is legal. Rejected: string-matching on `Display` for a
"closed" substring — too fragile across upstream refactors.

---

## 4. Upstream capabilities not exposed

The adapter surfaces none of M2a sec 5.6's deferred axes: `Priority`
(always passes `None` — TCP/WS/UnixSock impls upstream ignore it
anyway), `LinkAuthId`, `get_interface_names`, `supports_priorities`,
and the structured form of `Locator`. All are reachable via
`inner().get_*` for the rare caller who needs them.

---

## 5. Consumption pattern

Not yet wired into anything in the outer workspace; sits alongside
`zenoh-wasm-link-memory` as the two currently landed `Link` impls
(memory-portable, native-upstream). The natural first consumer is a
future Milestone-3-shaped session/transport crate that takes
`Arc<dyn Link>` and does framing on top:

```rust
use std::sync::Arc;
use zenoh_link_commons::LinkUnicastTrait;
use zenoh_native_link_adapter::UpstreamLink;
use zenoh_wasm_link::Link;

fn wrap(tcp: Arc<dyn LinkUnicastTrait>) -> Arc<dyn Link + Send + Sync> {
    Arc::new(UpstreamLink::from_arc(tcp))
}
```

The outer workspace can then keep using upstream's
`LinkManagerUnicastTrait` for native connection establishment (native)
while using our portable `Link` for byte transport (portable), moving
the target-family split from the trait boundary down to a
construction-time factory boundary.

---

## 6. Open questions

1. **Cargo target-cfg + workspace inheritance interaction — already
   known upstream as rust-lang/cargo#14645.** The natural spelling
   `[target.'cfg(not(target_family = "wasm"))'.dependencies] zenoh-
   link-commons = { path = "..." }` fails on cargo 1.97.1 to resolve
   upstream's `{ workspace = true }` inheritance, reporting
   `workspace.package.version was not defined` (or `.edition`, etc.)
   and misdirecting to our own workspace instead of upstream's.

   Post-M2 investigation (see audit sec 11) confirmed this is
   [rust-lang/cargo#14645][14645] "Workspace inheritance reads from
   wrong workspace when one is nested inside of another." Maintainer
   @epage diagnosed in 2024-10 as *"our caching of parsed workspaces
   isn't taking into account all of the workspace load rules"*; the
   issue is OPEN and still reproduces on Cargo 1.97.1 (stable). The
   original bug filing was against `[workspace.lints]`; our scenario
   is fresh evidence that the same bug fires against
   `[workspace.package]` too.

   In-situ repro (temporarily edit `crates/zenoh-native-link-adapter/
   Cargo.toml` to use the natural target-cfg spelling instead of the
   optional-feature workaround) produces the exact error described in
   the issue thread.

   Workaround shipped: `optional = true` deps + a `native` feature
   (default on); wasm consumers write `default-features = false,
   features = ["send"]` — standard cargo hygiene, but worth naming.
   The workaround can be removed once #14645 is fixed.

   [14645]: https://github.com/rust-lang/cargo/issues/14645

2. **wasm-with-defaults fails ugly.** With that workaround,
   `cargo check --target wasm32-wasip2` (defaults on) fails deep in
   `home`/`tokio` before reaching our `compile_error!` for the
   `native + wasm` combination. The `compile_error!` still helps in
   IDE overlays; it just doesn't fire before the dep tree breaks.
   Resolution depends on question 1.

3. **`MixedReliability` handling.** `from_link_unicast` follows
   upstream's `LinkUnicast::deref` (reliable side); a QUIC link loses
   its best-effort half. A future
   `pair_from_link_unicast(LinkUnicast) -> (UpstreamLink,
   Option<UpstreamLink>)` returning `(reliable, best_effort)` fixes
   that. Not needed until the first consumer wants QUIC.

4. **Manager surface.** No `LinkManager` trait yet on our side (M2a
   sec 6 q 1). A peer `UpstreamLinkManager` wrapping
   `LinkManagerUnicastTrait` lands whenever that trait first exists.

5. **Submodule pin drift.** Verification landed on upstream commit
   `09ba4058ab` (main tip, audit sec 9.5) rather than the recorded 1.9.0
   pin `81c6c933b`. `LinkUnicastTrait`'s shape is stable between the
   two, so the adapter compiled unmodified. Recording it here so a
   future agent doesn't reproduce the hazard.
