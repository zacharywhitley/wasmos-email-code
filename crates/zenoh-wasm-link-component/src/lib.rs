// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 5 Phase 1 — component-model wrapping of MemoryLink.
// See docs/milestone-5-p1-link-wit-round-trip.md for the design record.

//! WASI 0.2 component that exports `zenoh:runtime@0.1.0/link`, backed by
//! [`zenoh_wasm_link_memory::MemoryLink`].
//!
//! Phase 1's goal is to prove that the WIT surface for the portable `Link`
//! trait round-trips through the component model. The component:
//!
//! 1. Implements the WIT `resource link` methods (`mtu`, `local-address`,
//!    ..., `write`, `read`, `close`) by delegating to the trait methods on
//!    an internally-held `MemoryLink`.
//! 2. Provides the interface-level function `create-pair()` which returns
//!    two paired `link` resources by calling `MemoryLink::pair()`.
//! 3. Stubs out `connect(address)` — memory links have no peer-discovery
//!    story, so this returns `link-error::other`. Real transports (Phase
//!    2's wasi-tcp component, browser ws component) will implement it.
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

// cargo-component generates bindings for the `link-component` world into
// this module. See ../wit/zenoh-runtime.wit and ../Cargo.toml
// [package.metadata.component.target].
#[allow(warnings)]
mod bindings;

use bindings::exports::zenoh::runtime::link::{
    Framing, Guest, GuestLink, Link as LinkResource, LinkError, Reliability,
};

use futures_executor::block_on;
use zenoh_wasm_link::Link as _;
use zenoh_wasm_link_memory::MemoryLink;

/// Zero-sized marker; wit-bindgen's `export!` needs a single type name
/// implementing every `Guest` trait for the world. All state lives on
/// [`MemoryLinkResource`], the type behind the resource handle.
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

impl Guest for Component {
    // Ties the WIT `resource link` to our Rust type. wit-bindgen generates
    // the resource-handle marshalling around this.
    type Link = MemoryLinkResource;

    /// Memory links have no peer-discovery story — pairs come from
    /// `create-pair`. Real transports (Phase 2 wasi-tcp, browser ws) will
    /// implement `connect` properly. Return `other` (not `io`) because
    /// this isn't a transport-level failure, it's an unsupported request.
    fn connect(address: String) -> Result<LinkResource, LinkError> {
        Err(LinkError::Other(format!(
            "memory link component does not support connect(\"{address}\"); \
             use create-pair() to get a bidirectional pair"
        )))
    }

    /// The Phase 1 workhorse: mint a new MemoryLink pair and hand both
    /// endpoints back to the caller as WIT resources.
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
// canonical ABI exports.
bindings::export!(Component with_types_in bindings);
