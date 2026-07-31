// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Reverse adapter module (native only). See ../lib.rs and the decision
// record (docs/milestone-3-outer-reverse-adapter.md) for design rationale.

use std::sync::Arc;

use async_trait::async_trait;
use zenoh_link_commons::{LinkAuthId, LinkUnicastTrait};
use zenoh_protocol::{
    core::{Locator, Priority},
    transport::BatchSize,
};
use zenoh_result::{zerror, ZResult};
use zenoh_wasm_link::{Link, LinkError};

/// Locator scheme prefix used for `Locator`s the adapter constructs.
///
/// Aligns with patch 0007's `EXTERNAL_LOCATOR_PREFIX`: any registered
/// external link ends up on the `ext/...` locator branch of upstream's
/// scheme-dispatch table (see `docs/milestone-3-plan.md` sec 5.1).
/// Deliberately not derived from the wrapped `Link`'s `local_addr`/
/// `remote_addr`: those strings are opaque per the portable trait's
/// contract (`docs/milestone-2-link-abstraction.md` sec 3.1), and the
/// scheme dispatch on the upstream side keys off *this* prefix, not
/// whatever the portable link considers its native scheme.
pub const EXTERNAL_LOCATOR_PREFIX: &str = "ext";

/// Auth id returned by [`PortableLink::get_auth_id`].
///
/// External links have no TLS identity by design (patch 0007's
/// `ExternalLinkRegistry` is a caller-supplied handoff, not a peer
/// authentication surface). `LinkAuthId::Tcp` is the closest neutral
/// variant: it advertises no cert common name via
/// [`LinkAuthId::get_cert_common_name`] and matches upstream's
/// convention for non-TLS reliable byte streams. The value is `static`
/// so the trait method can return `&LinkAuthId` cheaply.
static AUTH_ID: LinkAuthId = LinkAuthId::Tcp;

/// Wraps a portable [`zenoh_wasm_link::Link`] as an upstream
/// [`LinkUnicastTrait`], suitable for registration in patch 0007's
/// `ExternalLinkRegistry`.
///
/// # Design mirror
///
/// This is the reverse of Milestone 2c's
/// [`zenoh_native_link_adapter::UpstreamLink`](https://docs.rs/zenoh-native-link-adapter):
///
/// | Aspect                | M2c (`UpstreamLink`)         | M3 (`PortableLink`)              |
/// | --------------------- | ---------------------------- | -------------------------------- |
/// | Wraps                 | `Arc<dyn LinkUnicastTrait>`  | `Arc<dyn Link + Send + Sync>`    |
/// | Implements            | `Link`                       | `LinkUnicastTrait`               |
/// | Discards on adapt     | `Option<Priority>` (→ None)  | `Option<Priority>` (ignored arg) |
/// | Address handling      | caches `String`s from Locator | constructs `Locator`s from &str  |
/// | Error currency in     | `zenoh_result::Error`        | `LinkError`                      |
/// | Error currency out    | `LinkError`                  | `zenoh_result::Error`            |
/// | Where the state lives | `local_addr`/`remote_addr`   | `src`/`dst`                      |
///
/// # `Send` bound
///
/// `LinkUnicastTrait: Send + Sync` is a supertrait requirement, so the
/// stored `Arc<dyn Link + ...>` must carry explicit `Send + Sync + 'static`
/// bounds. Our portable `Link` trait does *not* have `Send + Sync` as a
/// supertrait (see `docs/milestone-2-link-abstraction.md` sec 3.3) —
/// callers using non-Send impls (browser wasm) simply cannot construct a
/// `PortableLink`, which is the correct behavior: those impls can't be
/// consumed by the multi-threaded upstream transport anyway.
///
/// # Priority
///
/// Upstream's `write`/`read` take an `Option<Priority>`; the portable
/// trait has no priority concept (`docs/milestone-2-link-abstraction.md`
/// sec 3.1). The adapter drops the argument; the wrapped link sees only
/// the byte buffer. This mirrors what M2c does in the opposite
/// direction (M2c always passes `None`).
///
/// # MTU
///
/// Upstream's `BatchSize` is `pub type BatchSize = u16;`; our `Link::mtu`
/// returns `u16` directly. Pass-through — no narrowing or widening.
pub struct PortableLink {
    // Explicit `Send + Sync + 'static` bounds: LinkUnicastTrait requires
    // Send + Sync, and the trait object's own bound has to say so
    // explicitly since Link does not require them as supertraits.
    inner: Arc<dyn Link + Send + Sync + 'static>,
    // src / dst are constructed once at wrap-time from the portable link's
    // string addrs, and cached because get_src/get_dst return `&Locator`.
    // If the underlying link changes address, the wrapper won't observe
    // it (matches M2c's caching pattern; addresses are stable in practice
    // for the transports we care about: memory pair, wasi:sockets/tcp,
    // websocket).
    src: Locator,
    dst: Locator,
}

impl PortableLink {
    /// Wrap an already-`Arc`d portable link.
    ///
    /// Returns `Err` if the wrapped link's `local_addr` or `remote_addr`
    /// cannot be encoded into a `Locator` under the `ext` scheme.
    /// `Locator::new` rejects addresses containing `?` or `#` (upstream's
    /// metadata / config separators). Every `Link` impl we ship today
    /// (`MemoryLink` → `mem://pair-N/{a,b}`) produces valid addresses;
    /// custom impls that don't must sanitise before wrapping.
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

    /// Wrap a concrete `Link` implementation, arc-ing it for us.
    pub fn new<L>(inner: L) -> ZResult<Self>
    where
        L: Link + Send + Sync + 'static,
    {
        Self::from_arc(Arc::new(inner))
    }

    /// Borrow the wrapped portable link (escape hatch for callers holding
    /// the outer wrapper but needing the inner methods).
    pub fn inner(&self) -> &Arc<dyn Link + Send + Sync + 'static> {
        &self.inner
    }
}

impl From<Arc<dyn Link + Send + Sync + 'static>> for PortableLink {
    /// Convenience conversion. Panics if the wrapped link's addresses
    /// cannot be encoded (see [`PortableLink::from_arc`]). Prefer
    /// [`PortableLink::from_arc`] for fallible construction.
    fn from(inner: Arc<dyn Link + Send + Sync + 'static>) -> Self {
        Self::from_arc(inner).expect("PortableLink: invalid link addresses")
    }
}

// ---------------------------------------------------------------------------
// Error mapping (LinkError → zenoh_result::Error).
//
// Mirror of `zenoh_native_link_adapter::map_upstream_err` (which does the
// reverse). Design goal: an M2c-adapted round trip
//   Link -> UpstreamLink -> map_upstream_err  ==  identity on error class
//   Link -> PortableLink -> map_link_err      ==  identity on error class
// so that a `LinkError::Closed` here becomes an io::ErrorKind that M2c's
// classify_io will map back to `LinkError::Closed`. We use BrokenPipe as
// the round-trip carrier because it is in M2c's Closed set and is the
// most semantically accurate for "peer went away on this reliable link".
// ---------------------------------------------------------------------------

/// Translate a portable [`LinkError`] into a `zenoh_result::Error` in the
/// shape upstream's link layer expects.
///
/// Exposed as `pub` so callers that pipe portable-link errors through
/// paths outside this crate can get the same mapping.
pub fn map_link_err(err: LinkError) -> zenoh_result::Error {
    match err {
        LinkError::Closed => {
            // Wrap an io::Error(BrokenPipe) as the source so upstream code
            // that walks the source chain (M2c's classify_io does exactly
            // this) recognises it as a peer-close signal rather than a
            // generic failure.
            let io = std::io::Error::new(std::io::ErrorKind::BrokenPipe, "link closed");
            zerror!(io => "portable link closed").into()
        }
        LinkError::Io(msg) => {
            // Preserve io semantics through a synthesized io::Error. The
            // portable trait only carries a String here (see
            // docs/milestone-2-link-abstraction.md sec 3.4), so we cannot
            // reconstruct the original ErrorKind — fall back to `Other`.
            let io = std::io::Error::new(std::io::ErrorKind::Other, msg.clone());
            zerror!(io => "portable link i/o error: {}", msg).into()
        }
        LinkError::Other(msg) => {
            // No io flavor at all — a protocol / shim / invariant violation.
            zerror!("portable link error: {}", msg).into()
        }
        // `LinkError` is `#[non_exhaustive]` (see
        // docs/milestone-2-link-abstraction.md sec 3.4 — the enum reserves
        // room for future variants). Anything unknown falls into the same
        // Io-flavored bucket via its Display; refine if a new variant
        // needs distinct handling.
        other => {
            let msg = other.to_string();
            zerror!("portable link error: {}", msg).into()
        }
    }
}

// ---------------------------------------------------------------------------
// The LinkUnicastTrait impl.
// ---------------------------------------------------------------------------

#[async_trait]
impl LinkUnicastTrait for PortableLink {
    fn get_mtu(&self) -> BatchSize {
        // `BatchSize = u16` and `Link::mtu` returns u16. Direct assignment.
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
        // External links have no OS-level interface name. Matches how
        // upstream's WebSocket link, Vsock link, and UnixPipe link
        // typically behave — the interface concept is IP-specific.
        vec![]
    }

    fn get_auth_id(&self) -> &LinkAuthId {
        &AUTH_ID
    }

    async fn write(&self, buffer: &[u8], _priority: Option<Priority>) -> ZResult<usize> {
        // Priority is discarded — the portable trait has no priority
        // concept (M2a sec 3.1). Same handling as M2c's adapter, in
        // reverse: M2c passes `None` upstream; we drop `_priority`
        // heading downstream.
        self.inner.write(buffer).await.map_err(map_link_err)
    }

    async fn write_all(&self, buffer: &[u8], _priority: Option<Priority>) -> ZResult<()> {
        self.inner.write_all(buffer).await.map_err(map_link_err)
    }

    async fn read(&self, buffer: &mut [u8], _priority: Option<Priority>) -> ZResult<usize> {
        // Note the asymmetry with M2c's Ok(0) → Closed reinterpretation.
        // Our portable Link's contract already gives Closed as its own
        // variant (`docs/milestone-2-link-abstraction.md` sec 3.4), and
        // its read never returns Ok(0) for non-empty buffers. We map
        // Closed → BrokenPipe io::Error via map_link_err; upstream
        // callers that want streamed-EOF semantics get an error rather
        // than Ok(0). This matches how upstream's Ws/UnixPipe/Vsock
        // impls surface peer-close today.
        //
        // M15 wake-injection loop (wasm only): the WIT-based ws-browser
        // link surfaces would-block conditions as
        // `LinkError::Other("would-block")` — that is EXACTLY what a
        // JS-side wake sentinel triggers (resolves the pending recv
        // promise with `undefined`; guest sees `None`; the ws-browser-
        // component then reports would-block). Rather than propagate
        // that as an error which upstream would treat as fatal (killing
        // the link), we absorb it: yield to give tokio's current-thread
        // scheduler a poll cycle (during which the timer wheel fires
        // any overdue entries — the whole point of the wake), then
        // re-attempt the read. When real data lands the inner read
        // returns `Ok(n)` and we forward it upstream unchanged.
        //
        // See docs/milestone-15-verify-wake.md for the empirical
        // motivation and docs/milestone-15-verify-h8.md for the H8
        // mechanism the wake+yield combo works around. Cfg-gated to
        // wasm because on native the would-block signal cannot arise
        // (no JSPI, no wake injection); the plain map_link_err path
        // handles native traffic byte-for-byte as before.
        #[cfg(target_family = "wasm")]
        {
            loop {
                match self.inner.read(buffer).await {
                    Ok(n) => return Ok(n),
                    Err(LinkError::Other(ref msg)) if msg == "would-block" => {
                        tokio::task::yield_now().await;
                        continue;
                    }
                    Err(e) => return Err(map_link_err(e)),
                }
            }
        }
        #[cfg(not(target_family = "wasm"))]
        {
            self.inner.read(buffer).await.map_err(map_link_err)
        }
    }

    async fn read_exact(&self, buffer: &mut [u8], _priority: Option<Priority>) -> ZResult<()> {
        // M15 wake-injection loop (wasm only): mirror the read() variant.
        // read_exact composes multiple reads until the buffer is filled;
        // each underlying read may see a wake-sentinel would-block, and
        // we must absorb those just as read() does. Delegating to
        // self.inner.read_exact would bypass the yield_now — the
        // inner adapter's read_exact loops on read() and returns the
        // first would-block error verbatim. So we hand-roll the loop
        // here to intercept.
        #[cfg(target_family = "wasm")]
        {
            let mut read = 0usize;
            while read < buffer.len() {
                match self.inner.read(&mut buffer[read..]).await {
                    Ok(0) => {
                        return Err(map_link_err(LinkError::Closed));
                    }
                    Ok(n) => {
                        read += n;
                    }
                    Err(LinkError::Other(ref msg)) if msg == "would-block" => {
                        tokio::task::yield_now().await;
                        continue;
                    }
                    Err(e) => return Err(map_link_err(e)),
                }
            }
            Ok(())
        }
        #[cfg(not(target_family = "wasm"))]
        {
            self.inner.read_exact(buffer).await.map_err(map_link_err)
        }
    }

    async fn close(&self) -> ZResult<()> {
        // Idempotent per the portable Link contract (M2a sec 3.1); a
        // subsequent close is Ok(()). No special reinterpretation
        // needed on this side.
        self.inner.close().await.map_err(map_link_err)
    }
}

// ===========================================================================
// Tests
//
// A pair of `MemoryLink`s from `zenoh-wasm-link-memory` supplies the
// concrete portable link under test:
//   - side `a` is wrapped as `PortableLink` and exercised through the
//     upstream `LinkUnicastTrait` surface,
//   - side `b` stays raw (portable `Link`) so we can observe what our
//     upstream-flavored writes look like from the other end and inject
//     conditions (drop) that force the wrapped side's read/write to
//     produce mapped errors.
// ===========================================================================
#[cfg(test)]
mod tests {
    use super::*;

    use zenoh_wasm_link_memory::MemoryLink;

    // ---------------------------------------------------------------
    // Compile-time Send + Sync assertion. Must compile — if it stops,
    // some inner type became !Send/!Sync and the wrapper can no longer
    // satisfy LinkUnicastTrait's Send + Sync supertrait bound.
    // ---------------------------------------------------------------
    fn _assert_send_sync<T: Send + Sync>() {}
    // Instantiated inside a test so unused-fn lints are silent.
    #[allow(dead_code)]
    fn _static_assertions() {
        _assert_send_sync::<PortableLink>();
        _assert_send_sync::<Arc<PortableLink>>();
        _assert_send_sync::<Arc<dyn LinkUnicastTrait>>();
    }

    // ---------------------------------------------------------------
    // Metadata pass-through: mtu, src, dst, is_streamed, is_reliable
    // all match the wrapped MemoryLink's advertised values, modulo the
    // src/dst rewrap under the `ext` scheme.
    // ---------------------------------------------------------------
    #[tokio::test]
    async fn metadata_passes_through() {
        let (a, _b) = MemoryLink::pair();
        let a_mtu = a.mtu();
        let a_local = a.local_addr().to_owned();
        let a_remote = a.remote_addr().to_owned();
        let a_reliable = a.is_reliable();
        let a_streamed = a.is_streamed();

        let wrapped = PortableLink::new(a).expect("Locator build should succeed");

        assert_eq!(wrapped.get_mtu(), a_mtu);
        assert_eq!(wrapped.is_reliable(), a_reliable);
        assert_eq!(wrapped.is_streamed(), a_streamed);

        // Locator format is "<proto>/<addr>". We inject the `ext`
        // prefix; the address is the portable link's local_addr verbatim.
        let src = wrapped.get_src().to_string();
        let dst = wrapped.get_dst().to_string();
        assert!(src.starts_with("ext/"), "src = {src}");
        assert!(dst.starts_with("ext/"), "dst = {dst}");
        assert!(
            src.contains(&a_local),
            "src {src:?} should contain local_addr {a_local:?}"
        );
        assert!(
            dst.contains(&a_remote),
            "dst {dst:?} should contain remote_addr {a_remote:?}"
        );

        // Interface names are empty by design.
        assert!(wrapped.get_interface_names().is_empty());
        // Auth id is the neutral Tcp variant (no cert common name).
        assert!(wrapped.get_auth_id().get_cert_common_name().is_none());
        // Priority support default is `false`; adapter inherits it.
        assert!(!wrapped.supports_priorities());
    }

    // ---------------------------------------------------------------
    // Write via the wrapped `LinkUnicastTrait` side, read via the raw
    // portable `Link` side. Proves the adapter forwards bytes verbatim.
    // ---------------------------------------------------------------
    #[tokio::test]
    async fn wrapped_write_reaches_raw_read() {
        let (a, b) = MemoryLink::pair();
        let wrapped = PortableLink::new(a).expect("wrap side a");

        let payload = b"hello, upstream";
        let n = wrapped
            .write(payload, None)
            .await
            .expect("wrapped write should succeed");
        assert_eq!(n, payload.len());

        // Read from the raw side. MemoryLink is byte-streamed so we may
        // need to loop, but the whole chunk arrives in one send() so a
        // single read is enough for this payload size.
        let mut buf = vec![0u8; payload.len()];
        b.read_exact(&mut buf).await.expect("raw read_exact");
        assert_eq!(&buf, payload);
    }

    // ---------------------------------------------------------------
    // Reverse direction: raw write, wrapped read. Also exercises
    // read_exact through the adapter surface.
    // ---------------------------------------------------------------
    #[tokio::test]
    async fn raw_write_reaches_wrapped_read() {
        let (a, b) = MemoryLink::pair();
        let wrapped = PortableLink::new(a).expect("wrap side a");

        b.write_all(b"ping").await.expect("raw write_all");

        let mut buf = [0u8; 4];
        wrapped
            .read_exact(&mut buf, None)
            .await
            .expect("wrapped read_exact");
        assert_eq!(&buf, b"ping");
    }

    // ---------------------------------------------------------------
    // Error mapping: drop the peer side, then a write on the wrapped
    // side should surface as a zenoh_result::Error whose source chain
    // contains an io::Error of a "peer closed" ErrorKind. This is the
    // condition that lets upstream (or M2c on the reverse trip)
    // classify the failure as end-of-stream.
    // ---------------------------------------------------------------
    #[tokio::test]
    async fn write_after_peer_drop_maps_to_closed_flavored_error() {
        let (a, b) = MemoryLink::pair();
        let wrapped = PortableLink::new(a).expect("wrap side a");
        drop(b);

        // MemoryLink returns LinkError::Closed for the write; the adapter
        // should map that to an Error whose source chain includes an
        // io::Error with a "closed" ErrorKind.
        let err = wrapped
            .write(b"lost", None)
            .await
            .expect_err("write after peer drop should error");

        // Walk the source chain looking for an io::Error. Mirror of what
        // M2c's classify_io does; asserting the shape is the whole point.
        let mut found = None;
        let top: &(dyn std::error::Error + 'static) = err.as_ref();
        // Check the top-level first — Box<dyn Error> derefs to the wrapped
        // ZError, whose Display carries "portable link closed".
        assert!(
            top.to_string().contains("closed"),
            "top-level display should mention 'closed', got: {top}"
        );
        let mut cause: Option<&(dyn std::error::Error + 'static)> = top.source();
        while let Some(c) = cause {
            if let Some(io) = c.downcast_ref::<std::io::Error>() {
                found = Some(io.kind());
                break;
            }
            cause = c.source();
        }
        let kind = found.expect("io::Error should be present in source chain");
        // Any of the "peer closed" flavors is acceptable; we synthesise
        // BrokenPipe, but leave room for future refinement.
        use std::io::ErrorKind::*;
        assert!(
            matches!(
                kind,
                BrokenPipe | UnexpectedEof | ConnectionReset | ConnectionAborted | NotConnected
            ),
            "unexpected io::ErrorKind: {kind:?}"
        );
    }

    // ---------------------------------------------------------------
    // A read after peer drop maps the same way — this exercises the
    // read → map_link_err path (as opposed to write above).
    // ---------------------------------------------------------------
    #[tokio::test]
    async fn read_after_peer_drop_maps_to_closed_flavored_error() {
        let (a, b) = MemoryLink::pair();
        let wrapped = PortableLink::new(a).expect("wrap side a");
        drop(b);

        let mut buf = [0u8; 4];
        let err = wrapped
            .read(&mut buf, None)
            .await
            .expect_err("read after peer drop should error");
        let mut cause: Option<&(dyn std::error::Error + 'static)> = err.source();
        let mut had_io = false;
        while let Some(c) = cause {
            if c.downcast_ref::<std::io::Error>().is_some() {
                had_io = true;
                break;
            }
            cause = c.source();
        }
        assert!(had_io, "io::Error should be present in source chain");
    }

    // ---------------------------------------------------------------
    // map_link_err classifies the three LinkError variants distinctly:
    // Closed → carries an io::Error; Io → carries an io::Error with the
    // preserved message; Other → no io::Error, just a Display containing
    // the message.
    // ---------------------------------------------------------------
    #[tokio::test]
    async fn map_link_err_classifies_variants() {
        // Closed
        let e = map_link_err(LinkError::Closed);
        let mut cause: Option<&(dyn std::error::Error + 'static)> = e.source();
        let mut had_io = false;
        while let Some(c) = cause {
            if c.downcast_ref::<std::io::Error>().is_some() {
                had_io = true;
                break;
            }
            cause = c.source();
        }
        assert!(had_io, "Closed should carry an io::Error source");

        // Io
        let e = map_link_err(LinkError::Io("boom".into()));
        assert!(e.to_string().contains("boom"), "Io payload should surface");

        // Other — no io::Error in the chain, but the message survives.
        let e = map_link_err(LinkError::Other("protocol junk".into()));
        assert!(e.to_string().contains("protocol junk"));
        let mut cause: Option<&(dyn std::error::Error + 'static)> = e.source();
        let mut had_io = false;
        while let Some(c) = cause {
            if c.downcast_ref::<std::io::Error>().is_some() {
                had_io = true;
                break;
            }
            cause = c.source();
        }
        assert!(!had_io, "Other should NOT carry an io::Error");
    }

    // ---------------------------------------------------------------
    // Close is a no-op-friendly operation on both sides. This mirrors
    // the portable trait's idempotent-close contract (M2a sec 3.1).
    // ---------------------------------------------------------------
    #[tokio::test]
    async fn close_is_idempotent() {
        let (a, _b) = MemoryLink::pair();
        let wrapped = PortableLink::new(a).expect("wrap side a");

        wrapped.close().await.expect("first close ok");
        wrapped.close().await.expect("second close ok too");
    }

    // ---------------------------------------------------------------
    // Object-safety: this compiles iff PortableLink can live behind
    // `Arc<dyn LinkUnicastTrait>`. That is the whole point of the
    // crate (patch 0007's registry stores `Arc<dyn LinkUnicastTrait>`).
    // ---------------------------------------------------------------
    #[tokio::test]
    async fn wrapped_is_dyn_link_unicast_trait() {
        let (a, _b) = MemoryLink::pair();
        let wrapped = PortableLink::new(a).expect("wrap");
        let dyn_link: Arc<dyn LinkUnicastTrait> = Arc::new(wrapped);
        // Exercise a method through the trait object to confirm the vtable.
        assert!(dyn_link.get_src().to_string().starts_with("ext/"));
    }
}
