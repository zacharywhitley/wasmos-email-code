// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 5 Phase 1 — component-model wrapping of MemoryLink.
// Milestone 5 Phase 2b — retargeted at `link-memory-component` world
// after the WIT split (three interfaces + two worlds). See
// docs/milestone-5-p1-link-wit-round-trip.md for the original design
// record and docs/milestone-5-p2b-wit-split.md for the split rationale.

//! WASI 0.2 component that exports the `zenoh:runtime@0.1.0`
//! `link-memory-component` world, backed by
//! [`zenoh_wasm_link_memory::MemoryLink`].
//!
//! The world combines two interfaces from the same package:
//!
//! * `interface link` — the shared `resource link` type and its methods
//!   (`mtu`, `local-address`, ..., `write`, `read`, `close`). Same
//!   surface every backing link component exports, so a consumer that
//!   speaks "any link" gets one resource type across implementations.
//! * `interface link-memory` — the in-process pair factory. Exports
//!   `create-pair() -> tuple<link, link>`. The `link` type in that
//!   signature is imported from `interface link` via `use link.{link}`,
//!   so at the canonical-ABI level the returned resources are
//!   indistinguishable from any other link the caller might hold.
//!
//! The component does NOT declare or export `interface link-network`.
//! Under the Phase 2b split (see docs/milestone-5-p2b-wit-split.md
//! §2), that's the whole point: memory-transport components have no
//! address grammar, so they belong to `world link-memory-component`
//! and are absent from `world link-network-component` entirely. This
//! deletes the Phase 1 `connect(...) -> link-error::other` stub —
//! which was pure ceremony, since callers now can't ask.
//!
//! ## Async-to-sync bridge
//!
//! `Link::write` / `Link::read` are `async fn` on the Rust side (via
//! `async_trait`), but WIT 0.2 exports are synchronous from the guest's
//! perspective. Since `MemoryLink` only awaits in-process
//! `async_channel` operations — never a host import — we drive its
//! futures to completion with `futures_executor::block_on`. There is no
//! reactor to poll and no host wait to yield on, so a single-thread
//! poller suffices.
//!
//! ## Resource-lifetime decision (§9 open question 1)
//!
//! Landed on path (b) from the parent-agent brief: the WIT `resource link`
//! owns a `Box<MemoryLink>` directly — no `Arc`, no aliasing. `wit-bindgen`
//! stores the boxed value in the component-instance's resource table
//! (which is arguably path (a) mechanically), but from the Rust code's
//! point of view we hand ownership of the `MemoryLink` to the resource
//! and drop it when the resource is dropped. See the design record for
//! why (b) fits Phase 1 and where (a)'s multi-owner semantics would
//! resurface.

// cargo-component generates bindings for the `link-memory-component`
// world into this module. See ../wit/link-memory.wit and the
// [package.metadata.component.target] entry in ../Cargo.toml.
#[allow(warnings)]
mod bindings;

// Two `Guest` traits now — one per exported interface. Aliased at the
// `use` line so the impls below don't have to fully-qualify them.
use bindings::exports::zenoh::runtime::link::{
    Framing, Guest as LinkGuest, GuestLink, Link as LinkResource, LinkError, Reliability,
};
use bindings::exports::zenoh::runtime::link_memory::Guest as LinkMemoryGuest;

use futures_executor::block_on;
use zenoh_wasm_link::Link as _;
use zenoh_wasm_link_memory::MemoryLink;

/// Zero-sized marker; wit-bindgen's `export!` needs a single type name
/// implementing every `Guest` trait for the world. All state lives on
/// [`MemoryLinkResource`], the type behind the resource handle. With
/// the Phase 2b split this type now implements two `Guest` traits
/// (one per exported interface) instead of one; the trait bodies
/// below are separate `impl` blocks — Rust namespaces them by the
/// generated module path so there's no method-name ambiguity.
struct Component;

/// The concrete Rust type wrapped by the WIT `resource link`. Owns exactly
/// one `MemoryLink`; dropping this drops the link, which — per
/// `MemoryLink`'s docs — signals end-of-stream to the peer.
///
/// Fields are private and the struct is deliberately not `Clone`. The WIT
/// resource is single-owner and the Rust type matches that. Multi-owner
/// (Arc) semantics would live *inside* the impl if a future consumer
/// needed them; Phase 1 doesn't.
pub struct MemoryLinkResource {
    inner: MemoryLink,
}

impl MemoryLinkResource {
    fn new(inner: MemoryLink) -> Self {
        Self { inner }
    }

    fn map_err(err: zenoh_wasm_link::LinkError) -> LinkError {
        // `LinkError` is `#[non_exhaustive]` upstream — future variants
        // funnel to `other` so the WIT surface stays stable across trait
        // additions.
        match err {
            zenoh_wasm_link::LinkError::Closed => LinkError::Closed,
            zenoh_wasm_link::LinkError::Io(msg) => LinkError::Io(msg),
            zenoh_wasm_link::LinkError::Other(msg) => LinkError::Other(msg),
            other => LinkError::Other(other.to_string()),
        }
    }
}

/// Wire up the shared `interface link` — the resource-type binding.
/// The per-endpoint methods live on [`GuestLink`] below.
impl LinkGuest for Component {
    // Ties the WIT `resource link` to our Rust type. wit-bindgen
    // generates the resource-handle marshalling around this. Same
    // marshalling on both interfaces (`link` and `link-memory`)
    // because the `use link.{link}` re-export makes them the same
    // canonical-ABI resource.
    type Link = MemoryLinkResource;
}

/// Wire up `interface link-memory` — the in-process pair factory.
///
/// The Phase 2b split moves `create-pair` from the shared `interface
/// link` into its own `interface link-memory`, so the network
/// component (wasi-tcp) no longer has to trap on it. Nothing about
/// the *implementation* changes here: `MemoryLink::pair()` still
/// returns two connected endpoints, and we still hand both back as
/// WIT resources. Only the trait the method lives on changes.
impl LinkMemoryGuest for Component {
    /// Mint a new MemoryLink pair and hand both endpoints back to the
    /// caller as WIT resources. Same body as Phase 1; only the trait
    /// it lives on changes.
    fn create_pair() -> (LinkResource, LinkResource) {
        let (a, b) = MemoryLink::pair();
        (
            LinkResource::new(MemoryLinkResource::new(a)),
            LinkResource::new(MemoryLinkResource::new(b)),
        )
    }
}

impl GuestLink for MemoryLinkResource {
    fn mtu(&self) -> u16 {
        self.inner.mtu()
    }

    fn local_address(&self) -> String {
        self.inner.local_addr().to_string()
    }

    fn remote_address(&self) -> String {
        self.inner.remote_addr().to_string()
    }

    fn reliability(&self) -> Reliability {
        if self.inner.is_reliable() {
            Reliability::Reliable
        } else {
            Reliability::BestEffort
        }
    }

    fn framing(&self) -> Framing {
        if self.inner.is_streamed() {
            Framing::Streamed
        } else {
            Framing::Preserved
        }
    }

    fn write(&self, payload: Vec<u8>) -> Result<u32, LinkError> {
        // `MemoryLink::write` returns `Result<usize, LinkError>` — cast
        // usize→u32 since WIT can't express usize; the guarded cast
        // matters if a future non-memory impl accepts massive payloads.
        block_on(self.inner.write(&payload))
            .map(|n| u32::try_from(n).unwrap_or(u32::MAX))
            .map_err(MemoryLinkResource::map_err)
    }

    fn read(&self, max_bytes: u32) -> Result<Vec<u8>, LinkError> {
        // Allocate exactly what the caller asked for, read into it, then
        // truncate to what was actually filled. No copy vs. hand a
        // `Vec<u8>` back to the ABI directly — the canonical ABI serializes
        // the whole vec regardless, so we can't avoid one linear-memory
        // pass on the way out.
        let mut buf = vec![0u8; max_bytes as usize];
        match block_on(self.inner.read(&mut buf)) {
            Ok(n) => {
                buf.truncate(n);
                Ok(buf)
            }
            Err(err) => Err(MemoryLinkResource::map_err(err)),
        }
    }

    fn close(&self) -> Result<(), LinkError> {
        block_on(self.inner.close()).map_err(MemoryLinkResource::map_err)
    }
}

// wit-bindgen `export!` wires the traits above into the WIT world's
// canonical ABI exports. The macro discovers both `Guest` impls on
// `Component` — one per interface in the world — from its `with_types_in`
// module scan.
bindings::export!(Component with_types_in bindings);
