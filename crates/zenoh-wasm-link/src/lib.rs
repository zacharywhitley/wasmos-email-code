// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Portable link trait for zenoh-wasm.
// See docs/milestone-2-link-abstraction.md for the design decisions and
// docs/wasm-portability-audit.md sec 3 Bucket A for the audit context.

#![deny(missing_docs)]

//! Portable byte-pipe link abstraction for Zenoh on wasm targets.
//!
//! This crate defines the [`Link`] trait and its [`LinkError`]. It has no
//! knowledge of any concrete transport — TCP, WebSocket, WASI sockets, or
//! the in-memory reference impl in `zenoh-wasm-link-memory` are all outside
//! this crate. The trait deliberately does not import any upstream Zenoh
//! type, so it compiles on native, `wasm32-wasip2`, and
//! `wasm32-unknown-unknown` with only `async-trait` as a dependency.
//!
//! # `Send` handling
//!
//! The `send` Cargo feature (default on) toggles whether the
//! [`async_trait`]-produced futures are `Send`. Native multi-thread
//! runtimes need `Send`; the browser wasm executor and tokio's `LocalSet`
//! do not. The trait itself does not declare a `Send + Sync` supertrait
//! bound — see the decision record for why.

use core::fmt;

/// The portable link trait: a bidirectional byte pipe with metadata.
///
/// Semantics mirror upstream Zenoh's `LinkUnicastTrait` after stripping
/// upstream types. See the decision record for what changed and why. In
/// short: byte-oriented `write`/`read` (with the streamed/datagram
/// distinction expressed via [`Link::is_streamed`]), no per-call
/// `Priority`, no `Locator`.
#[cfg_attr(feature = "send", async_trait::async_trait)]
#[cfg_attr(not(feature = "send"), async_trait::async_trait(?Send))]
pub trait Link {
    /// Maximum useful chunk size for a single `write`, matching upstream's
    /// `BatchSize` (a `u16`). Callers that need to send more should split
    /// across multiple calls; the link is not obliged to honor writes
    /// larger than this.
    fn mtu(&self) -> u16;

    /// Local address as an opaque, human-readable string. Format is
    /// impl-defined (`mem://pair-N`, `ws://host:port`, ...) — callers must
    /// not parse it. Present because upstream's `Link::src` is present.
    fn local_addr(&self) -> &str;

    /// Remote address as an opaque, human-readable string. Same contract
    /// as [`Link::local_addr`].
    fn remote_addr(&self) -> &str;

    /// Whether this link delivers every byte written exactly once and in
    /// order (TCP, WebSocket, MessagePort, memory). If `false`, callers
    /// must tolerate loss and reordering (UDP, WebTransport datagrams).
    fn is_reliable(&self) -> bool;

    /// Whether byte boundaries between `write` calls may split or merge
    /// on the receive side (TCP-shaped) vs. being preserved exactly
    /// (datagram-shaped). Callers building a framed protocol on a
    /// streamed link add their own length prefixes.
    fn is_streamed(&self) -> bool;

    /// Write up to `buf.len()` bytes and return how many were accepted.
    /// A short return is legal; callers that need everything sent should
    /// use [`Link::write_all`].
    async fn write(&self, buf: &[u8]) -> Result<usize, LinkError>;

    /// Write every byte in `buf`. Loops over [`Link::write`] internally
    /// unless the impl has a more efficient path.
    async fn write_all(&self, buf: &[u8]) -> Result<(), LinkError>;

    /// Read at least one byte, up to `buf.len()`, and return how many
    /// were placed in `buf`. Returns [`LinkError::Closed`] if the peer
    /// has closed and no data remains.
    async fn read(&self, buf: &mut [u8]) -> Result<usize, LinkError>;

    /// Fill `buf` completely. Errors with [`LinkError::Closed`] if the
    /// peer closes before enough bytes arrive.
    async fn read_exact(&self, buf: &mut [u8]) -> Result<(), LinkError>;

    /// Close the link. Subsequent writes error; the peer's next read
    /// returns [`LinkError::Closed`] once its buffered bytes are drained.
    /// Calling `close` more than once is legal and returns `Ok(())`.
    async fn close(&self) -> Result<(), LinkError>;
}

/// Errors reported by a [`Link`] method.
///
/// String payloads (rather than boxed `dyn Error`) are deliberate — see
/// the decision record sec 3.4.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum LinkError {
    /// Peer closed the link, or this side closed and the peer's read
    /// drained. Distinct from `Io` so callers can treat end-of-stream as
    /// non-fatal.
    Closed,
    /// Socket-level or transport-level I/O failure. The `String` is the
    /// impl's `Display` of its underlying error (native adapters convert
    /// `std::io::Error::to_string()` here).
    Io(String),
    /// Anything else — protocol errors, host-shim failures, memory-impl
    /// invariant violations.
    Other(String),
}

impl fmt::Display for LinkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LinkError::Closed => f.write_str("link closed"),
            LinkError::Io(msg) => write!(f, "link i/o error: {msg}"),
            LinkError::Other(msg) => write!(f, "link error: {msg}"),
        }
    }
}

// Hand-written impl (no `thiserror` dep) — trivial for a three-variant enum.
impl std::error::Error for LinkError {}
