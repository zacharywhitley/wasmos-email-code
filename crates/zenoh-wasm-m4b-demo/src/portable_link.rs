// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Wasip2-callable reverse adapter: wraps a portable `zenoh_wasm_link::Link`
// as an upstream `zenoh_link_commons::LinkUnicastTrait`, suitable for
// registration in `zenoh_link_external::ExternalLinkRegistry`.
//
// This is a near-verbatim copy of `zenoh_wasm_link_external::PortableLink`
// (Milestone 3 outer adapter). The M3 crate cannot be used directly on
// wasip2 today because its `lib.rs` fires a `compile_error!` for
// `all(feature = "native", target_family = "wasm")` — a guard written
// before patches 0007–0009 taught upstream to compile on `wasm32-wasip2`.
// Once that guard is relaxed the local file becomes redundant; see
// `docs/milestone-4b-wasip2-tcp-interop.md` §3 for the coordination note.
//
// Design decisions (locator scheme, error mapping, ignored priority,
// static `LinkAuthId::Tcp`) match M3-outer's exactly so a follow-up that
// switches back to the shared crate observes no behavioural change.

use std::sync::Arc;

use async_trait::async_trait;
use zenoh_link_commons::{LinkAuthId, LinkUnicastTrait};
use zenoh_protocol::{
    core::{Locator, Priority},
    transport::BatchSize,
};
use zenoh_result::{zerror, ZResult};
use zenoh_wasm_link::{Link, LinkError};

/// Locator scheme prefix for external links. Matches
/// `zenoh_link_external::EXTERNAL_LOCATOR_PREFIX` verbatim — the scheme
/// dispatch in patched upstream `io/zenoh-link/src/lib.rs:190` routes
/// `ext/…` locators through `LinkManagerUnicastExternal`, which then does
/// the registry lookup keyed on the locator string.
pub const EXTERNAL_LOCATOR_PREFIX: &str = "ext";

// LinkAuthId returned by `PortableLink::get_auth_id`. External links have
// no TLS identity; `Tcp` is the neutral non-authenticating variant, matching
// how M3-outer's `AUTH_ID` is set.
static AUTH_ID: LinkAuthId = LinkAuthId::Tcp;

/// Reverse adapter: presents a portable [`Link`] as an upstream
/// [`LinkUnicastTrait`]. See the module header for provenance.
pub struct PortableLink {
    inner: Arc<dyn Link + Send + Sync + 'static>,
    src: Locator,
    dst: Locator,
}

impl PortableLink {
    /// Wrap an already-`Arc`d portable link, minting `ext/…` locators from
    /// the underlying link's `local_addr` / `remote_addr` strings.
    ///
    /// Fails if `Locator::new` rejects either address (upstream rejects
    /// `?` or `#` — the metadata / config separators). Every `Link` impl
    /// we ship (`MemoryLink`, `WasiTcpLink`) produces addresses that
    /// pass; custom impls that don't must sanitise before wrapping.
    pub fn from_arc(inner: Arc<dyn Link + Send + Sync + 'static>) -> ZResult<Self> {
        let src = Locator::new(EXTERNAL_LOCATOR_PREFIX, inner.local_addr(), "").map_err(|e| {
            zerror!(
                "PortableLink: failed to build src Locator from local_addr={:?}: {}",
                inner.local_addr(),
                e
            )
        })?;
        let dst = Locator::new(EXTERNAL_LOCATOR_PREFIX, inner.remote_addr(), "").map_err(|e| {
            zerror!(
                "PortableLink: failed to build dst Locator from remote_addr={:?}: {}",
                inner.remote_addr(),
                e
            )
        })?;
        Ok(Self { inner, src, dst })
    }

    /// Wrap a concrete `Link` impl, arc-ing it for the caller.
    pub fn new<L>(inner: L) -> ZResult<Self>
    where
        L: Link + Send + Sync + 'static,
    {
        Self::from_arc(Arc::new(inner))
    }
}

/// Translate a portable [`LinkError`] into a `zenoh_result::Error` in the
/// shape upstream's link layer expects. Mirror of M3-outer's `map_link_err`.
pub fn map_link_err(err: LinkError) -> zenoh_result::Error {
    match err {
        LinkError::Closed => {
            let io = std::io::Error::new(std::io::ErrorKind::BrokenPipe, "link closed");
            zerror!(io => "portable link closed").into()
        }
        LinkError::Io(msg) => {
            let io = std::io::Error::new(std::io::ErrorKind::Other, msg.clone());
            zerror!(io => "portable link i/o error: {}", msg).into()
        }
        LinkError::Other(msg) => zerror!("portable link error: {}", msg).into(),
        // `LinkError` is `#[non_exhaustive]`. Fall back to a plain
        // error-string carrier for any future variant that lands.
        other => {
            let msg = other.to_string();
            zerror!("portable link error: {}", msg).into()
        }
    }
}

#[async_trait]
impl LinkUnicastTrait for PortableLink {
    fn get_mtu(&self) -> BatchSize {
        // `BatchSize` is `pub type BatchSize = u16`. Direct pass-through.
        self.inner.mtu()
    }

    fn get_src(&self) -> &Locator {
        &self.src
    }

    fn get_dst(&self) -> &Locator {
        &self.dst
    }

    fn is_reliable(&self) -> bool {
        self.inner.is_reliable()
    }

    fn is_streamed(&self) -> bool {
        self.inner.is_streamed()
    }

    fn get_interface_names(&self) -> Vec<String> {
        // External links have no OS-level interface concept. Matches how
        // upstream's WebSocket / Vsock / UnixPipe links behave.
        vec![]
    }

    fn get_auth_id(&self) -> &LinkAuthId {
        &AUTH_ID
    }

    async fn write(&self, buffer: &[u8], _priority: Option<Priority>) -> ZResult<usize> {
        // Priority is discarded — the portable trait has no priority
        // concept (M2a §3.1); upstream tolerates None-priority write
        // paths on every non-QoS transport it ships.
        self.inner.write(buffer).await.map_err(map_link_err)
    }

    async fn write_all(&self, buffer: &[u8], _priority: Option<Priority>) -> ZResult<()> {
        self.inner.write_all(buffer).await.map_err(map_link_err)
    }

    async fn read(&self, buffer: &mut [u8], _priority: Option<Priority>) -> ZResult<usize> {
        self.inner.read(buffer).await.map_err(map_link_err)
    }

    async fn read_exact(&self, buffer: &mut [u8], _priority: Option<Priority>) -> ZResult<()> {
        self.inner.read_exact(buffer).await.map_err(map_link_err)
    }

    async fn close(&self) -> ZResult<()> {
        self.inner.close().await.map_err(map_link_err)
    }
}
