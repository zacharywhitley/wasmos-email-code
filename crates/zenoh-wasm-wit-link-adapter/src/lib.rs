// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 5 Phase 4 — WIT resource → portable Link adapter.
// See docs/milestone-5-p4-session-component.md for the design record
// and docs/milestone-5-p3-session-component-design.md §C for the
// original P3 sketch this crate implements.

#![deny(missing_docs)]

//! Bridges the WIT-imported `zenoh:runtime@0.1.0/link` resource surface
//! into our portable [`zenoh_wasm_link::Link`] trait.
//!
//! # Direction of adaptation
//!
//! Three adapters exist in the codebase; this crate is the WIT-side one:
//!
//! | Crate                              | Wraps                            | Implements                       |
//! |-----------------------------------|----------------------------------|----------------------------------|
//! | `zenoh-native-link-adapter` (M2c)  | `Arc<dyn LinkUnicastTrait>`      | `Link`                           |
//! | `zenoh-wasm-link-external` (M3)    | `Arc<dyn Link + Send + Sync>`    | `LinkUnicastTrait`               |
//! | **this crate** (M5 P4)             | WIT `resource link` handle       | `Link`                           |
//!
//! A component that IMPORTS a WIT `link` (session component, Phase 4)
//! uses this crate to lift the imported handle into the portable trait,
//! then uses M3's `PortableLink` to lift the portable trait into
//! upstream Zenoh's `LinkUnicastTrait`. The two lifts compose: the
//! session's ext-registry lookup path receives an
//! `Arc<dyn LinkUnicastTrait>` that in fact terminates at a WIT
//! resource on the host side.
//!
//! # Why generic over `L: WitLinkOps`?
//!
//! The wit-bindgen output type for an imported `resource link` is
//! generated per-component-instance — cargo-component emits a fresh
//! `bindings` module inside every crate that targets a world importing
//! `link`. The crate cannot hard-code any concrete `bindings::…::Link`.
//! Instead, the consumer implements [`WitLinkOps`] against its own
//! bindings type, and this crate's [`WitLinkAdapter`] is generic over
//! that impl.
//!
//! The trait is small — six sync methods mirroring the six sync methods
//! on the imported resource — and consumers typically implement it in
//! ~30 lines of tsc-friendly forwarding code.
//!
//! # `Send` bound
//!
//! Consumers wanting to feed the adapter's output through M3's
//! `PortableLink` (which requires `Arc<dyn Link + Send + Sync>`) must
//! enable this crate's `send` feature. See the crate manifest header
//! for the discussion of what the consumer is promising when it opts
//! in — briefly: single-threaded async executor, no cross-thread
//! hand-off of the bindings' Link resource handle.

use zenoh_wasm_link::{Link, LinkError};

/// The synchronous WIT-side operations the adapter forwards to. A
/// consumer's `impl WitLinkOps for MyBindingsLink` is typically 30-50
/// lines of trivial pass-through against the wit-bindgen-generated
/// methods on `bindings::zenoh::runtime::link::Link`.
///
/// Semantics mirror upstream `zenoh_wasm_link::Link` after stripping
/// the async wrapper: the trait's async methods forward to these sync
/// ones via `futures::future::ready(...)` because the WIT call itself
/// is synchronous from the guest's perspective — any host-side wait
/// lives inside the host implementation, not this adapter.
pub trait WitLinkOps {
    /// Returned by `local-address`. Mirrors the WIT method.
    fn wit_local_address(&self) -> String;
    /// Returned by `remote-address`.
    fn wit_remote_address(&self) -> String;
    /// Returned by `mtu`.
    fn wit_mtu(&self) -> u16;
    /// `true` iff the WIT `reliability` was `Reliable`.
    fn wit_is_reliable(&self) -> bool;
    /// `true` iff the WIT `framing` was `Streamed`.
    fn wit_is_streamed(&self) -> bool;
    /// Forwards to WIT `write(payload)`. Returns bytes accepted.
    fn wit_write(&self, buf: &[u8]) -> Result<u32, LinkError>;
    /// Forwards to WIT `read(max-bytes)`. Returns whatever landed.
    fn wit_read(&self, max_bytes: u32) -> Result<Vec<u8>, LinkError>;
    /// Forwards to WIT `close()`. Idempotent.
    fn wit_close(&self) -> Result<(), LinkError>;
}

/// Wraps a `L: WitLinkOps` (a wit-bindgen resource-handle newtype
/// implementing the small trait above) as an impl of the portable
/// [`Link`] trait. Metadata (addresses / MTU / reliability / framing)
/// is captured once at construction time so `Link`'s `&str`-returning
/// getters don't have to round-trip through the WIT boundary on every
/// call.
///
/// # Panics on construction
///
/// None: [`Self::from_wit`] never panics; every method result is
/// stored verbatim.
pub struct WitLinkAdapter<L: WitLinkOps> {
    /// The WIT resource handle. Held by-value — WIT resource ownership
    /// is single-owner (Phase 1 §4 landing), so this struct is the sole
    /// holder. Dropping this struct drops the handle, which cascades to
    /// the host's resource-table entry, which in turn drops the host-
    /// side backing (e.g. a TCP stream or a WebSocket).
    inner: L,
    /// Cached local address so [`Link::local_addr`] can return `&str`
    /// without re-crossing the WIT boundary. Addresses are stable in
    /// practice for the transports we target (wasi-tcp, browser-ws).
    local: String,
    /// Cached remote address (same rationale).
    remote: String,
    /// Cached MTU (u16; matches upstream `BatchSize`).
    mtu: u16,
    /// Cached reliability advertisement.
    reliable: bool,
    /// Cached framing advertisement (streamed vs preserved).
    streamed: bool,
}

impl<L: WitLinkOps> WitLinkAdapter<L> {
    /// Build the adapter from a WIT resource handle. Captures the
    /// metadata by making one WIT call per field; from then on the
    /// getters don't cross the boundary.
    pub fn from_wit(inner: L) -> Self {
        let local = inner.wit_local_address();
        let remote = inner.wit_remote_address();
        let mtu = inner.wit_mtu();
        let reliable = inner.wit_is_reliable();
        let streamed = inner.wit_is_streamed();
        Self {
            inner,
            local,
            remote,
            mtu,
            reliable,
            streamed,
        }
    }

    /// Consume the adapter and hand back the underlying WIT resource
    /// (escape hatch for callers that want to close the resource
    /// explicitly via the WIT `close` method rather than via drop).
    pub fn into_inner(self) -> L {
        self.inner
    }
}

// ---------------------------------------------------------------------------
// The Link impl.
//
// `Link` is `#[async_trait]`; per M2's contract each async method has
// the shape `async fn foo(&self, ...) -> Result<..., LinkError>`. The
// WIT calls behind these are synchronous — so the futures resolve on
// first poll and no waker is registered. Same shape the concrete link
// components (memory, wasi-tcp, ws-browser) already use for their WIT
// resource method bodies.
// ---------------------------------------------------------------------------

#[cfg_attr(feature = "send", async_trait::async_trait)]
#[cfg_attr(not(feature = "send"), async_trait::async_trait(?Send))]
impl<L: WitLinkOps> Link for WitLinkAdapter<L>
where
    // With the `send` feature: `L` must be `Send + Sync` so the
    // `Send`-flavored `async_trait` future body is `Send`. Without the
    // feature: `L` need not be `Send`.
    L: SendBound,
{
    fn mtu(&self) -> u16 {
        self.mtu
    }

    fn local_addr(&self) -> &str {
        &self.local
    }

    fn remote_addr(&self) -> &str {
        &self.remote
    }

    fn is_reliable(&self) -> bool {
        self.reliable
    }

    fn is_streamed(&self) -> bool {
        self.streamed
    }

    async fn write(&self, buf: &[u8]) -> Result<usize, LinkError> {
        self.inner.wit_write(buf).map(|n| n as usize)
    }

    async fn write_all(&self, buf: &[u8]) -> Result<(), LinkError> {
        // Loop until every byte is accepted or an error surfaces.
        // Mirrors the default fallback in `MemoryLink` and the concrete
        // wasi-tcp / ws-browser link crates.
        let mut written = 0usize;
        while written < buf.len() {
            let n = self.inner.wit_write(&buf[written..])? as usize;
            if n == 0 {
                return Err(LinkError::Io("write returned 0 bytes".into()));
            }
            written += n;
        }
        Ok(())
    }

    async fn read(&self, buf: &mut [u8]) -> Result<usize, LinkError> {
        let out = self.inner.wit_read(buf.len() as u32)?;
        let n = out.len();
        if n > buf.len() {
            return Err(LinkError::Io(format!(
                "wit_read returned {n} bytes into a {}-byte buffer",
                buf.len()
            )));
        }
        buf[..n].copy_from_slice(&out);
        Ok(n)
    }

    async fn read_exact(&self, buf: &mut [u8]) -> Result<(), LinkError> {
        let mut read = 0usize;
        while read < buf.len() {
            let n = self.read(&mut buf[read..]).await?;
            if n == 0 {
                return Err(LinkError::Closed);
            }
            read += n;
        }
        Ok(())
    }

    async fn close(&self) -> Result<(), LinkError> {
        self.inner.wit_close()
    }
}

// -----------------------------------------------------------------------------
// SendBound: cfg-gated marker so the `impl Link for WitLinkAdapter<L>`
// picks up `L: Send + Sync` only when the `send` feature is on.
// -----------------------------------------------------------------------------

/// Marker trait: `Send + Sync` when the `send` feature is on, empty
/// otherwise. Lets the `Link` impl compile on both wasm32-unknown-
/// unknown (where wit-bindgen resource handles are `!Send`) and wasm32-
/// wasip2 + native (where the consumer promises `Send + Sync` via an
/// `unsafe impl` on the bindings type).
#[cfg(feature = "send")]
pub trait SendBound: Send + Sync {}
#[cfg(feature = "send")]
impl<T: Send + Sync> SendBound for T {}

/// See the `send`-featured variant of this trait above.
#[cfg(not(feature = "send"))]
pub trait SendBound {}
#[cfg(not(feature = "send"))]
impl<T> SendBound for T {}

// ===========================================================================
// Tests: a plain-Rust `WitLinkOps` fake exercises every forwarding path
// without pulling in wit-bindgen. Real end-to-end coverage lives in the
// session component's e2e script (scripts/m5p4-session-e2e.sh) — see
// docs/milestone-5-p4-session-component.md.
// ===========================================================================
#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;

    /// A minimal fake — models a link where writes accumulate into a
    /// shared vec and reads drain from another. Enough surface to
    /// verify the sync-in-async bridge, the metadata caching, and the
    /// read/write/close semantics.
    struct FakeWitLink {
        writes: Mutex<Vec<u8>>,
        reads: Mutex<Vec<u8>>,
        close_count: AtomicUsize,
    }

    impl FakeWitLink {
        fn new(read_seed: &[u8]) -> Self {
            Self {
                writes: Mutex::new(Vec::new()),
                reads: Mutex::new(read_seed.to_vec()),
                close_count: AtomicUsize::new(0),
            }
        }
    }

    impl WitLinkOps for FakeWitLink {
        fn wit_local_address(&self) -> String {
            "fake://local".into()
        }
        fn wit_remote_address(&self) -> String {
            "fake://remote".into()
        }
        fn wit_mtu(&self) -> u16 {
            1234
        }
        fn wit_is_reliable(&self) -> bool {
            true
        }
        fn wit_is_streamed(&self) -> bool {
            false
        }
        fn wit_write(&self, buf: &[u8]) -> Result<u32, LinkError> {
            self.writes.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len() as u32)
        }
        fn wit_read(&self, max_bytes: u32) -> Result<Vec<u8>, LinkError> {
            let mut buf = self.reads.lock().unwrap();
            let take = (max_bytes as usize).min(buf.len());
            let out = buf.drain(..take).collect();
            Ok(out)
        }
        fn wit_close(&self) -> Result<(), LinkError> {
            self.close_count.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    #[test]
    fn metadata_cached_on_from_wit() {
        let fake = FakeWitLink::new(b"");
        let adapter = WitLinkAdapter::from_wit(fake);
        assert_eq!(adapter.mtu(), 1234);
        assert_eq!(adapter.local_addr(), "fake://local");
        assert_eq!(adapter.remote_addr(), "fake://remote");
        assert!(adapter.is_reliable());
        assert!(!adapter.is_streamed());
    }

    #[test]
    fn write_forwards() {
        let fake = FakeWitLink::new(b"");
        let adapter = WitLinkAdapter::from_wit(fake);
        let n = futures_executor::block_on(adapter.write(b"hello")).unwrap();
        assert_eq!(n, 5);
        assert_eq!(
            adapter.inner.writes.lock().unwrap().as_slice(),
            b"hello"
        );
    }

    #[test]
    fn read_forwards() {
        let fake = FakeWitLink::new(b"hello");
        let adapter = WitLinkAdapter::from_wit(fake);
        let mut buf = [0u8; 3];
        let n = futures_executor::block_on(adapter.read(&mut buf)).unwrap();
        assert_eq!(n, 3);
        assert_eq!(&buf, b"hel");
    }

    #[test]
    fn write_all_loops_on_short_writes() {
        struct ShortWriter {
            buf: Mutex<Vec<u8>>,
        }
        impl WitLinkOps for ShortWriter {
            fn wit_local_address(&self) -> String {
                "".into()
            }
            fn wit_remote_address(&self) -> String {
                "".into()
            }
            fn wit_mtu(&self) -> u16 {
                4
            }
            fn wit_is_reliable(&self) -> bool {
                true
            }
            fn wit_is_streamed(&self) -> bool {
                true
            }
            fn wit_write(&self, buf: &[u8]) -> Result<u32, LinkError> {
                // Always accept only 2 bytes at a time.
                let take = buf.len().min(2);
                self.buf.lock().unwrap().extend_from_slice(&buf[..take]);
                Ok(take as u32)
            }
            fn wit_read(&self, _max_bytes: u32) -> Result<Vec<u8>, LinkError> {
                Ok(Vec::new())
            }
            fn wit_close(&self) -> Result<(), LinkError> {
                Ok(())
            }
        }
        let adapter = WitLinkAdapter::from_wit(ShortWriter {
            buf: Mutex::new(Vec::new()),
        });
        futures_executor::block_on(adapter.write_all(b"hello")).unwrap();
        assert_eq!(adapter.inner.buf.lock().unwrap().as_slice(), b"hello");
    }

    #[test]
    fn close_forwards_and_is_idempotent() {
        let fake = FakeWitLink::new(b"");
        let adapter = WitLinkAdapter::from_wit(fake);
        futures_executor::block_on(adapter.close()).unwrap();
        futures_executor::block_on(adapter.close()).unwrap();
        assert_eq!(adapter.inner.close_count.load(Ordering::SeqCst), 2);
    }
}
