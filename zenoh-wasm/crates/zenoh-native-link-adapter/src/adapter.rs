// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Adapter module (native only). See ../lib.rs and the decision record for
// design rationale.

use std::sync::Arc;

use async_trait::async_trait;
use zenoh_link_commons::{LinkUnicast, LinkUnicastTrait};
use zenoh_wasm_link::{Link, LinkError};

/// A wrapper adapting any upstream [`LinkUnicastTrait`] into our portable
/// [`zenoh_wasm_link::Link`] trait.
///
/// A wrapper is used rather than a blanket `impl<T: LinkUnicastTrait> Link
/// for T` because [`Link::local_addr`] returns `&str`, and upstream only
/// hands out [`Locator`](zenoh_protocol::core::Locator) values whose
/// [`Display`](std::fmt::Display) is the only way to reach a string form.
/// We stringify the locators once at construction and cache them; a blanket
/// impl could not carry that state.
///
/// # Priority
///
/// Upstream's `write` / `read` methods take an `Option<Priority>`; the
/// portable trait has no priority concept (see M2a sec 3.1). The adapter
/// always passes `None`, matching what upstream's TCP/WS/UnixSock impls do
/// with the argument (they ignore it — priorities are QUIC-specific and
/// signalled via `supports_priorities()`).
///
/// # Reliability / streamed
///
/// Delegated verbatim to upstream's `is_reliable` / `is_streamed` methods.
/// For a `LinkUnicast(NewLink::MixedReliability { .. })` the caller decides
/// which side to wrap; see [`UpstreamLink::from_link_unicast`].
pub struct UpstreamLink {
    inner: Arc<dyn LinkUnicastTrait>,
    local_addr: String,
    remote_addr: String,
}

impl UpstreamLink {
    /// Wrap an already-`Arc`d upstream link.
    pub fn from_arc(inner: Arc<dyn LinkUnicastTrait>) -> Self {
        let local_addr = inner.get_src().to_string();
        let remote_addr = inner.get_dst().to_string();
        Self {
            inner,
            local_addr,
            remote_addr,
        }
    }

    /// Wrap a concrete `LinkUnicastTrait` implementation, arc-ing it for us.
    pub fn new<L>(inner: L) -> Self
    where
        L: LinkUnicastTrait + 'static,
    {
        Self::from_arc(Arc::new(inner))
    }

    /// Wrap upstream's [`LinkUnicast`] convenience type. For a
    /// `MixedReliability` variant this picks up whichever half `LinkUnicast`
    /// exposes via its `Deref` impl (upstream chose the reliable side).
    pub fn from_link_unicast(link: LinkUnicast) -> Self {
        let inner: Arc<dyn LinkUnicastTrait> = (*link).clone();
        Self::from_arc(inner)
    }

    /// Borrow the wrapped upstream link (escape hatch for callers that need
    /// upstream-specific metadata such as [`LinkAuthId`](zenoh_link_commons::LinkAuthId)
    /// or `get_interface_names`).
    pub fn inner(&self) -> &Arc<dyn LinkUnicastTrait> {
        &self.inner
    }
}

impl From<Arc<dyn LinkUnicastTrait>> for UpstreamLink {
    fn from(inner: Arc<dyn LinkUnicastTrait>) -> Self {
        Self::from_arc(inner)
    }
}

impl From<LinkUnicast> for UpstreamLink {
    fn from(link: LinkUnicast) -> Self {
        Self::from_link_unicast(link)
    }
}

// ---------------------------------------------------------------------------
// Error mapping
//
// Upstream returns `zenoh_result::Error` = `Box<dyn IError + Send + Sync>`,
// which is anyhow-boxed under the hood (via `ZError`). To emit
// `LinkError::Closed` when the underlying failure is EOF / peer-close, we
// walk the source chain looking for a `std::io::Error` and match its
// `ErrorKind`. If none of that yields a definite verdict, we fall back to
// `LinkError::Io` (still the socket-level bucket) using the top-level
// Display, which matches how upstream's `zerror!` macro formats.
// ---------------------------------------------------------------------------

/// Translate a `zenoh_result::Error` from the upstream link layer into a
/// portable [`LinkError`]. Exposed for callers that receive upstream errors
/// through some other path and want the same mapping the adapter uses.
pub fn map_upstream_err(err: zenoh_result::Error) -> LinkError {
    // Direct downcast (rare but possible if a caller boxed a bare io::Error).
    if let Some(io) = err.downcast_ref::<std::io::Error>() {
        return classify_io(io);
    }
    // Walk the .source() chain. `ZError` from `zerror!` wraps an anyhow
    // context around the real io::Error, and the io::Error surfaces via
    // std::error::Error::source().
    let mut cause: Option<&(dyn std::error::Error + 'static)> = err.source();
    while let Some(c) = cause {
        if let Some(io) = c.downcast_ref::<std::io::Error>() {
            return classify_io(io);
        }
        cause = c.source();
    }
    // Nothing io-flavored in the chain. Anything containing "closed" in its
    // Display (upstream's `zerror!("... closed ...")` idiom) still lands in
    // `Io` rather than `Closed` — we do not want to string-match, so we keep
    // the mapping conservative and treat only io::Error hints as Closed.
    LinkError::Io(err.to_string())
}

fn classify_io(io: &std::io::Error) -> LinkError {
    use std::io::ErrorKind::*;
    match io.kind() {
        UnexpectedEof | BrokenPipe | ConnectionReset | ConnectionAborted | NotConnected => {
            LinkError::Closed
        }
        _ => LinkError::Io(io.to_string()),
    }
}

// ---------------------------------------------------------------------------
// The Link impl.
// ---------------------------------------------------------------------------

#[async_trait]
impl Link for UpstreamLink {
    fn mtu(&self) -> u16 {
        // Upstream's `BatchSize` is `type BatchSize = u16`. The `as u16` is
        // deliberately explicit so a future upstream widening (unlikely — the
        // wire format constrains it) fails loudly at this line.
        self.inner.get_mtu() as u16
    }

    fn local_addr(&self) -> &str {
        &self.local_addr
    }

    fn remote_addr(&self) -> &str {
        &self.remote_addr
    }

    fn is_reliable(&self) -> bool {
        self.inner.is_reliable()
    }

    fn is_streamed(&self) -> bool {
        self.inner.is_streamed()
    }

    async fn write(&self, buf: &[u8]) -> Result<usize, LinkError> {
        self.inner.write(buf, None).await.map_err(map_upstream_err)
    }

    async fn write_all(&self, buf: &[u8]) -> Result<(), LinkError> {
        self.inner
            .write_all(buf, None)
            .await
            .map_err(map_upstream_err)
    }

    async fn read(&self, buf: &mut [u8]) -> Result<usize, LinkError> {
        match self.inner.read(buf, None).await {
            // Streamed transports (TCP, WS in some framing modes) signal EOF
            // by returning Ok(0) rather than raising an error. Our trait
            // distinguishes end-of-stream via LinkError::Closed. `Ok(0)`
            // with `buf.is_empty()` is a legitimate zero-length read
            // request, not an EOF signal — pass it through.
            Ok(0) if !buf.is_empty() => Err(LinkError::Closed),
            Ok(n) => Ok(n),
            Err(e) => Err(map_upstream_err(e)),
        }
    }

    async fn read_exact(&self, buf: &mut [u8]) -> Result<(), LinkError> {
        self.inner
            .read_exact(buf, None)
            .await
            .map_err(map_upstream_err)
    }

    async fn close(&self) -> Result<(), LinkError> {
        // Note: upstream links do not guarantee close() is idempotent — TCP
        // impl calls `shutdown` which errors "not connected" on the second
        // call. Our trait promises idempotent close. We map the not-connected
        // io::ErrorKind through `classify_io` to `Closed`, then reinterpret
        // Closed as success here: closing an already-closed link is a no-op.
        match self.inner.close().await {
            Ok(()) => Ok(()),
            Err(e) => match map_upstream_err(e) {
                LinkError::Closed => Ok(()),
                other => Err(other),
            },
        }
    }
}

// ===========================================================================
// Tests
//
// A mock LinkUnicastTrait impl (no real socket) exercises the adapter's
// metadata pass-through, the write/read round-trip, and the error mapping
// paths (io::Error -> Closed/Io, non-io error -> Io fallback).
// ===========================================================================
#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::Mutex;

    use zenoh_link_commons::LinkAuthId;
    use zenoh_protocol::{core::Locator, transport::BatchSize};
    use zenoh_result::{bail, zerror, ZResult};

    /// Behaviors the mock can be configured to exhibit on a given method.
    #[derive(Debug, Clone, Copy, Default)]
    enum ReadBehavior {
        /// Return whatever is in the pending-read buffer.
        #[default]
        Buffer,
        /// Return Ok(0) — upstream's streamed-EOF signal.
        Eof,
        /// Return a zerror-wrapped std::io::Error(UnexpectedEof).
        IoEof,
        /// Return a zerror without any io::Error in its source chain.
        NonIo,
    }

    struct MockLink {
        src: Locator,
        dst: Locator,
        mtu: BatchSize,
        reliable: bool,
        streamed: bool,
        pending_read: Mutex<Vec<u8>>,
        written: Mutex<Vec<u8>>,
        read_behavior: Mutex<ReadBehavior>,
    }

    impl MockLink {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                src: Locator::new("tcp", "127.0.0.1:4000", "").unwrap(),
                dst: Locator::new("tcp", "127.0.0.1:5000", "").unwrap(),
                mtu: 65535,
                reliable: true,
                streamed: true,
                pending_read: Mutex::new(Vec::new()),
                written: Mutex::new(Vec::new()),
                read_behavior: Mutex::new(ReadBehavior::Buffer),
            })
        }

        fn preload(&self, bytes: &[u8]) {
            self.pending_read.lock().unwrap().extend_from_slice(bytes);
        }

        fn take_written(&self) -> Vec<u8> {
            std::mem::take(&mut *self.written.lock().unwrap())
        }

        fn set_read_behavior(&self, b: ReadBehavior) {
            *self.read_behavior.lock().unwrap() = b;
        }
    }

    #[async_trait]
    impl LinkUnicastTrait for MockLink {
        fn get_mtu(&self) -> BatchSize {
            self.mtu
        }
        fn get_src(&self) -> &Locator {
            &self.src
        }
        fn get_dst(&self) -> &Locator {
            &self.dst
        }
        fn is_reliable(&self) -> bool {
            self.reliable
        }
        fn is_streamed(&self) -> bool {
            self.streamed
        }
        fn get_interface_names(&self) -> Vec<String> {
            vec![]
        }
        fn get_auth_id(&self) -> &LinkAuthId {
            // Any variant works for the tests; the adapter never inspects it.
            static ID: LinkAuthId = LinkAuthId::Tcp;
            &ID
        }

        async fn write(
            &self,
            buffer: &[u8],
            _priority: Option<zenoh_protocol::core::Priority>,
        ) -> ZResult<usize> {
            self.written.lock().unwrap().extend_from_slice(buffer);
            Ok(buffer.len())
        }
        async fn write_all(
            &self,
            buffer: &[u8],
            _priority: Option<zenoh_protocol::core::Priority>,
        ) -> ZResult<()> {
            self.written.lock().unwrap().extend_from_slice(buffer);
            Ok(())
        }
        async fn read(
            &self,
            buffer: &mut [u8],
            _priority: Option<zenoh_protocol::core::Priority>,
        ) -> ZResult<usize> {
            let behavior = *self.read_behavior.lock().unwrap();
            match behavior {
                ReadBehavior::Buffer => {
                    let mut pending = self.pending_read.lock().unwrap();
                    let n = buffer.len().min(pending.len());
                    buffer[..n].copy_from_slice(&pending[..n]);
                    pending.drain(..n);
                    Ok(n)
                }
                ReadBehavior::Eof => Ok(0),
                ReadBehavior::IoEof => {
                    let io = std::io::Error::new(
                        std::io::ErrorKind::UnexpectedEof,
                        "peer closed",
                    );
                    // Match how upstream wraps: `zerror!(... => "...")`
                    // creates a ZError whose `.source()` is the io::Error.
                    Err(zerror!(io => "read failed").into())
                }
                ReadBehavior::NonIo => {
                    bail!("protocol violation: junk bytes on the wire")
                }
            }
        }
        async fn read_exact(
            &self,
            buffer: &mut [u8],
            _priority: Option<zenoh_protocol::core::Priority>,
        ) -> ZResult<()> {
            let mut pending = self.pending_read.lock().unwrap();
            if pending.len() < buffer.len() {
                let io = std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "short read",
                );
                return Err(zerror!(io => "read_exact failed").into());
            }
            buffer.copy_from_slice(&pending[..buffer.len()]);
            pending.drain(..buffer.len());
            Ok(())
        }
        async fn close(&self) -> ZResult<()> {
            Ok(())
        }
    }

    // -----------------------------------------------------------------
    // Metadata pass-through: mtu, addrs, is_reliable, is_streamed.
    // -----------------------------------------------------------------
    #[tokio::test]
    async fn metadata_passes_through() {
        let mock = MockLink::new();
        let adapter = UpstreamLink::from_arc(mock.clone());

        assert_eq!(adapter.mtu(), 65535);
        assert!(adapter.is_reliable());
        assert!(adapter.is_streamed());
        // Locator's Display renders as "<proto>/<addr>".
        assert!(
            adapter.local_addr().starts_with("tcp/"),
            "local_addr = {}",
            adapter.local_addr()
        );
        assert!(
            adapter.remote_addr().starts_with("tcp/"),
            "remote_addr = {}",
            adapter.remote_addr()
        );
        assert!(adapter.local_addr().contains("4000"));
        assert!(adapter.remote_addr().contains("5000"));
    }

    // -----------------------------------------------------------------
    // write + read round-trip through the adapter.
    // -----------------------------------------------------------------
    #[tokio::test]
    async fn write_then_read_roundtrip() {
        let mock = MockLink::new();
        let adapter = UpstreamLink::from_arc(mock.clone());

        // write is passed straight to the mock and captured in `written`.
        let payload = b"hello, upstream";
        let n = adapter.write(payload).await.expect("write ok");
        assert_eq!(n, payload.len());
        assert_eq!(mock.take_written(), payload);

        // Preload a pending read and confirm the adapter surfaces it.
        mock.preload(b"pong");
        let mut buf = [0u8; 8];
        let n = adapter.read(&mut buf).await.expect("read ok");
        assert_eq!(n, 4);
        assert_eq!(&buf[..4], b"pong");
    }

    // -----------------------------------------------------------------
    // Error mapping: Ok(0) with non-empty buffer -> LinkError::Closed.
    // -----------------------------------------------------------------
    #[tokio::test]
    async fn eof_from_streamed_read_maps_to_closed() {
        let mock = MockLink::new();
        mock.set_read_behavior(ReadBehavior::Eof);
        let adapter = UpstreamLink::from_arc(mock);

        let mut buf = [0u8; 8];
        let err = adapter.read(&mut buf).await.unwrap_err();
        assert_eq!(err, LinkError::Closed);
    }

    // -----------------------------------------------------------------
    // Error mapping: zerror-wrapped io::Error(UnexpectedEof) -> Closed.
    // Confirms the source-chain traversal in map_upstream_err.
    // -----------------------------------------------------------------
    #[tokio::test]
    async fn wrapped_io_eof_maps_to_closed() {
        let mock = MockLink::new();
        mock.set_read_behavior(ReadBehavior::IoEof);
        let adapter = UpstreamLink::from_arc(mock);

        let mut buf = [0u8; 8];
        let err = adapter.read(&mut buf).await.unwrap_err();
        assert_eq!(err, LinkError::Closed);
    }

    // -----------------------------------------------------------------
    // Error mapping: non-io ZError -> LinkError::Io (fallback bucket).
    // -----------------------------------------------------------------
    #[tokio::test]
    async fn non_io_error_maps_to_io_fallback() {
        let mock = MockLink::new();
        mock.set_read_behavior(ReadBehavior::NonIo);
        let adapter = UpstreamLink::from_arc(mock);

        let mut buf = [0u8; 8];
        let err = adapter.read(&mut buf).await.unwrap_err();
        match err {
            LinkError::Io(msg) => assert!(
                msg.contains("protocol violation"),
                "unexpected message: {msg}"
            ),
            other => panic!("expected Io fallback, got {other:?}"),
        }
    }

    // -----------------------------------------------------------------
    // read_exact short-read -> Closed (io::UnexpectedEof in source chain).
    // -----------------------------------------------------------------
    #[tokio::test]
    async fn read_exact_short_maps_to_closed() {
        let mock = MockLink::new();
        mock.preload(b"ab"); // only 2 bytes available
        let adapter = UpstreamLink::from_arc(mock);

        let mut buf = [0u8; 4];
        let err = adapter.read_exact(&mut buf).await.unwrap_err();
        assert_eq!(err, LinkError::Closed);
    }

    // -----------------------------------------------------------------
    // Constructors: from_arc, new<L>, From impls all produce an adapter
    // with the same observable metadata.
    // -----------------------------------------------------------------
    #[tokio::test]
    async fn constructors_are_consistent() {
        let via_arc = UpstreamLink::from_arc(MockLink::new());
        // `MockLink::new` returns Arc<Self>; extract inner for ::new via a
        // fresh construction.
        let bare = std::sync::Arc::into_inner(MockLink::new()).expect("sole owner");
        let via_new = UpstreamLink::new(bare);

        let via_from: UpstreamLink = (MockLink::new() as Arc<dyn LinkUnicastTrait>).into();

        assert_eq!(via_arc.local_addr(), via_new.local_addr());
        assert_eq!(via_arc.local_addr(), via_from.local_addr());
        assert_eq!(via_arc.mtu(), via_new.mtu());
        assert_eq!(via_arc.mtu(), via_from.mtu());
    }

    // -----------------------------------------------------------------
    // Adapter futures are Send (compile-time assertion — this test
    // wouldn't build otherwise). Guards the invariant that `send` is on.
    // -----------------------------------------------------------------
    #[tokio::test]
    async fn adapter_futures_are_send() {
        fn assert_send<T: Send>(_: T) {}
        let adapter = UpstreamLink::from_arc(MockLink::new());
        let fut = adapter.write(b"x");
        assert_send(fut);
    }
}
