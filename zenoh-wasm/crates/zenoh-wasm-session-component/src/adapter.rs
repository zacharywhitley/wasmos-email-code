// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 5 Phase 4 — WIT bindings ↔ WitLinkOps shim.
//
// This is where the crate-local wit-bindgen output type
// (`bindings::zenoh::runtime::link::Link` — the *imported* resource
// handle newtype cargo-component generated) grows an
// `impl WitLinkOps` so the generic `WitLinkAdapter<L>` from the
// standalone `zenoh-wasm-wit-link-adapter` crate can be instantiated
// against it. See the session-component's crate-level doc for the
// Send/Sync story.

use crate::bindings::zenoh::runtime::link::{
    Framing, Link as ImportedLink, LinkError as WitLinkError, Reliability,
};

use zenoh_wasm_link::LinkError as PortableLinkError;
use zenoh_wasm_wit_link_adapter::WitLinkOps;

/// Newtype wrapping the wit-bindgen-generated *imported* link resource.
/// Distinct from the WIT `resource link` handle exported by the session
/// component (there isn't one — the session component only imports the
/// link surface). This is purely the receiving side of the
/// `link-network::connect` call.
///
/// Held by-value inside the `WitLinkAdapter`; single owner. Dropping
/// the newtype drops the underlying wit-bindgen resource handle, which
/// cascades to the host-side backing (a `wasi:sockets/tcp` socket
/// under wasmtime; a `zenoh:host/websocket` under jco).
pub struct SessionLink(pub ImportedLink);

// ---------------------------------------------------------------------------
// Send + Sync SAFETY promise.
//
// The wit-bindgen-generated `bindings::…::link::Link` is `!Send` by
// default because reentrant host calls are complicated. This session
// component's usage pattern makes the promise legitimate:
//
//   * The session component runs on wasm32-wasip2. There are no host
//     threads visible to the guest.
//   * Every WIT export body wraps its async work in
//     `futures_executor::block_on` — a single-thread executor that
//     never suspends across a host boundary while another guest call
//     is in flight on the same resource.
//   * Upstream Zenoh's `LinkUnicastTrait` calls into `PortableLink`
//     which calls into our `WitLinkAdapter::write/read/close` which
//     calls into `SessionLink::wit_write/read/close` which calls into
//     the bindings. All on the same OS thread.
//   * The handle stored inside `ImportedLink` is an integer plus a
//     `PhantomData<*const ()>` (per wit-bindgen convention). Moving
//     the integer between threads (in theory) is safe; the
//     `PhantomData` is only there to discourage callers who don't
//     have this analysis in front of them.
//
// The `unsafe impl` here is documented, scoped to a single component,
// and matches the pattern the `zenoh-wasm-link-external` reverse
// adapter uses on its `PortableLink` (which wraps `Arc<dyn Link +
// Send + Sync>` — the same kind of we-know-what-we're-doing claim).
// ---------------------------------------------------------------------------
unsafe impl Send for SessionLink {}
unsafe impl Sync for SessionLink {}

impl WitLinkOps for SessionLink {
    fn wit_local_address(&self) -> String {
        self.0.local_address()
    }

    fn wit_remote_address(&self) -> String {
        self.0.remote_address()
    }

    fn wit_mtu(&self) -> u16 {
        self.0.mtu()
    }

    fn wit_is_reliable(&self) -> bool {
        matches!(self.0.reliability(), Reliability::Reliable)
    }

    fn wit_is_streamed(&self) -> bool {
        matches!(self.0.framing(), Framing::Streamed)
    }

    fn wit_write(&self, buf: &[u8]) -> Result<u32, PortableLinkError> {
        self.0.write(buf).map_err(map_wit_err)
    }

    fn wit_read(&self, max_bytes: u32) -> Result<Vec<u8>, PortableLinkError> {
        self.0.read(max_bytes).map_err(map_wit_err)
    }

    fn wit_close(&self) -> Result<(), PortableLinkError> {
        self.0.close().map_err(map_wit_err)
    }
}

/// Map a WIT `link-error` (from the imported `zenoh:runtime/link`
/// interface) into our portable `LinkError`. Symmetric with the map
/// the concrete link components use in reverse (portable → WIT).
fn map_wit_err(err: WitLinkError) -> PortableLinkError {
    match err {
        WitLinkError::Closed => PortableLinkError::Closed,
        WitLinkError::Io(msg) => PortableLinkError::Io(msg),
        WitLinkError::Other(msg) => PortableLinkError::Other(msg),
    }
}
