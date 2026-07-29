// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// In-memory reference implementation of zenoh-wasm-link::Link.
// See docs/milestone-2-link-abstraction.md sec 5.1 for the design record.

#![deny(missing_docs)]

//! Paired-channel in-memory [`Link`] used as the reference correctness
//! oracle for `zenoh-wasm-link`.
//!
//! Construct two connected endpoints with [`MemoryLink::pair`]:
//!
//! ```
//! use zenoh_wasm_link::Link;
//! use zenoh_wasm_link_memory::MemoryLink;
//!
//! # futures_executor::block_on(async {
//! let (a, b) = MemoryLink::pair();
//! a.write_all(b"hello").await.unwrap();
//! let mut buf = [0u8; 5];
//! b.read_exact(&mut buf).await.unwrap();
//! assert_eq!(&buf, b"hello");
//! # });
//! ```

use std::sync::atomic::{AtomicU64, Ordering};

use async_channel::{Receiver, Sender};
use async_lock::Mutex;
use async_trait::async_trait;
use zenoh_wasm_link::{Link, LinkError};

// Global counter so paired MemoryLinks get distinct human-readable
// addresses. Not a security property; purely a debugging aid.
static PAIR_COUNTER: AtomicU64 = AtomicU64::new(0);

/// One endpoint of a paired in-memory [`Link`].
///
/// See the crate-level docs for construction and the decision record
/// (sec 5.1) for semantics: reliable, streamed, unbounded.
pub struct MemoryLink {
    // Human-readable identifier — {"mem://pair-N/a", "mem://pair-N/b"}.
    // Stored as owned strings so we can hand out `&str` from the trait.
    local: String,
    remote: String,

    // The outbound half. Owned by this link so that dropping the link (or
    // calling `close`) drops the sender, which causes the peer's next
    // `read` to observe the channel as closed once the queue is drained.
    tx: Sender<Vec<u8>>,

    // The inbound half. Guarded by an async lock so that concurrent
    // `read` calls on the same link serialize; upstream's `read` is also
    // `&self`-taking with the same expectation.
    rx: Mutex<ReceiveState>,
}

// Receive-side state — the channel receiver plus any leftover bytes from
// a previous `read` that only partially drained a queued chunk.
struct ReceiveState {
    rx: Receiver<Vec<u8>>,
    // Bytes we've popped from the channel but not yet handed to the
    // caller. `Vec<u8>` with a `consumed` cursor to avoid reallocating on
    // partial drain.
    leftover: Vec<u8>,
    consumed: usize,
}

impl ReceiveState {
    fn leftover_len(&self) -> usize {
        self.leftover.len().saturating_sub(self.consumed)
    }

    fn drain_leftover_into(&mut self, dst: &mut [u8]) -> usize {
        let n = self.leftover_len().min(dst.len());
        dst[..n].copy_from_slice(&self.leftover[self.consumed..self.consumed + n]);
        self.consumed += n;
        if self.consumed >= self.leftover.len() {
            self.leftover.clear();
            self.consumed = 0;
        }
        n
    }
}

/// MTU for the in-memory link. Matches upstream's `BatchSize::MAX` for
/// unicast (u16::MAX) — memory has no meaningful transmission unit, so we
/// advertise the type's own maximum.
const MEMORY_LINK_MTU: u16 = u16::MAX;

impl MemoryLink {
    /// Create a pair of connected endpoints. The returned links form a
    /// bidirectional reliable byte stream: writes on `.0` are readable on
    /// `.1` and vice versa. Ordering is preserved.
    pub fn pair() -> (MemoryLink, MemoryLink) {
        let id = PAIR_COUNTER.fetch_add(1, Ordering::Relaxed);

        // Two independent channels — one per direction.
        let (a_to_b_tx, a_to_b_rx) = async_channel::unbounded();
        let (b_to_a_tx, b_to_a_rx) = async_channel::unbounded();

        let a = MemoryLink {
            local: format!("mem://pair-{id}/a"),
            remote: format!("mem://pair-{id}/b"),
            tx: a_to_b_tx,
            rx: Mutex::new(ReceiveState {
                rx: b_to_a_rx,
                leftover: Vec::new(),
                consumed: 0,
            }),
        };
        let b = MemoryLink {
            local: format!("mem://pair-{id}/b"),
            remote: format!("mem://pair-{id}/a"),
            tx: b_to_a_tx,
            rx: Mutex::new(ReceiveState {
                rx: a_to_b_rx,
                leftover: Vec::new(),
                consumed: 0,
            }),
        };
        (a, b)
    }
}

#[cfg_attr(feature = "send", async_trait)]
#[cfg_attr(not(feature = "send"), async_trait(?Send))]
impl Link for MemoryLink {
    fn mtu(&self) -> u16 {
        MEMORY_LINK_MTU
    }

    fn local_addr(&self) -> &str {
        &self.local
    }

    fn remote_addr(&self) -> &str {
        &self.remote
    }

    fn is_reliable(&self) -> bool {
        true
    }

    fn is_streamed(&self) -> bool {
        true
    }

    async fn write(&self, buf: &[u8]) -> Result<usize, LinkError> {
        if buf.is_empty() {
            return Ok(0);
        }
        // Send the whole slice as one chunk. Peer's `read` may split it
        // across multiple calls (byte-stream semantics).
        self.tx
            .send(buf.to_vec())
            .await
            .map_err(|_| LinkError::Closed)?;
        Ok(buf.len())
    }

    async fn write_all(&self, buf: &[u8]) -> Result<(), LinkError> {
        // Unbounded channel + single-chunk send == whole buffer accepted
        // in one go. No loop needed.
        if buf.is_empty() {
            return Ok(());
        }
        self.tx
            .send(buf.to_vec())
            .await
            .map_err(|_| LinkError::Closed)?;
        Ok(())
    }

    async fn read(&self, buf: &mut [u8]) -> Result<usize, LinkError> {
        if buf.is_empty() {
            return Ok(0);
        }

        let mut state = self.rx.lock().await;

        // Fast path: still have leftover bytes from a previous recv.
        if state.leftover_len() > 0 {
            return Ok(state.drain_leftover_into(buf));
        }

        // Slow path: await a fresh chunk. If the peer's sender is gone
        // and the queue is empty, the channel returns an error which we
        // treat as clean end-of-stream.
        let chunk = state.rx.recv().await.map_err(|_| LinkError::Closed)?;
        state.leftover = chunk;
        state.consumed = 0;
        Ok(state.drain_leftover_into(buf))
    }

    async fn read_exact(&self, buf: &mut [u8]) -> Result<(), LinkError> {
        // Loop on `read` until buf is full. Manual rather than
        // `AsyncReadExt::read_exact` because we don't want the
        // futures-util dep just for this.
        let mut filled = 0;
        while filled < buf.len() {
            let n = self.read(&mut buf[filled..]).await?;
            // `read` returning 0 with non-empty buf would indicate a bug
            // (we only return 0 when buf is empty on entry); still, guard
            // against it to avoid an infinite loop on a hypothetical
            // future impl change.
            if n == 0 {
                return Err(LinkError::Closed);
            }
            filled += n;
        }
        Ok(())
    }

    async fn close(&self) -> Result<(), LinkError> {
        // Closing the sender causes the peer's next `read` to see
        // end-of-stream once its queue is drained. `async_channel::close`
        // is idempotent — calling it more than once is fine.
        self.tx.close();
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use futures_executor::block_on;
    use zenoh_wasm_link::{Link, LinkError};

    use super::*;

    #[test]
    fn round_trip_both_directions() {
        block_on(async {
            let (a, b) = MemoryLink::pair();

            a.write_all(b"ping").await.unwrap();
            let mut buf = [0u8; 4];
            b.read_exact(&mut buf).await.unwrap();
            assert_eq!(&buf, b"ping");

            b.write_all(b"pong").await.unwrap();
            let mut buf = [0u8; 4];
            a.read_exact(&mut buf).await.unwrap();
            assert_eq!(&buf, b"pong");
        });
    }

    #[test]
    fn metadata_advertised_reliable_streamed() {
        let (a, b) = MemoryLink::pair();
        assert!(a.is_reliable());
        assert!(a.is_streamed());
        assert!(b.is_reliable());
        assert!(b.is_streamed());
        assert_eq!(a.mtu(), u16::MAX);
        assert_ne!(a.local_addr(), a.remote_addr());
        assert_eq!(a.local_addr(), b.remote_addr());
        assert_eq!(a.remote_addr(), b.local_addr());
    }

    #[test]
    fn ordering_preserved_across_writes() {
        block_on(async {
            let (a, b) = MemoryLink::pair();
            for i in 0u8..32 {
                a.write_all(&[i]).await.unwrap();
            }
            // Consume in the same order.
            for i in 0u8..32 {
                let mut buf = [0u8; 1];
                b.read_exact(&mut buf).await.unwrap();
                assert_eq!(buf[0], i, "byte {i} out of order");
            }
        });
    }

    #[test]
    fn stream_semantics_allow_coalesced_reads() {
        // Two writes, one read spanning both — this is what
        // is_streamed() == true means. Native TCP does the same.
        block_on(async {
            let (a, b) = MemoryLink::pair();
            a.write_all(b"ab").await.unwrap();
            a.write_all(b"cd").await.unwrap();
            // Give the receiver enough room for both chunks; it should
            // return whatever it has (>= 1 byte) up to buf.len().
            let mut buf = [0u8; 4];
            let mut got = 0;
            while got < 4 {
                got += b.read(&mut buf[got..]).await.unwrap();
            }
            assert_eq!(&buf, b"abcd");
        });
    }

    #[test]
    fn close_causes_peer_read_to_signal_closed() {
        block_on(async {
            let (a, b) = MemoryLink::pair();
            // Queue some bytes, then close.
            a.write_all(b"tail").await.unwrap();
            a.close().await.unwrap();

            // Peer should still be able to drain the queued bytes.
            let mut buf = [0u8; 4];
            b.read_exact(&mut buf).await.unwrap();
            assert_eq!(&buf, b"tail");

            // Now the queue is empty and the sender is closed — the next
            // read must observe end-of-stream, not hang.
            let mut buf = [0u8; 1];
            let err = b.read(&mut buf).await.unwrap_err();
            assert_eq!(err, LinkError::Closed);
        });
    }

    #[test]
    fn drop_causes_peer_read_to_signal_closed() {
        // Same as above but via Drop rather than explicit close — dropping
        // the link drops its sender, so the peer eventually sees Closed.
        block_on(async {
            let (a, b) = MemoryLink::pair();
            drop(a);
            let mut buf = [0u8; 1];
            let err = b.read(&mut buf).await.unwrap_err();
            assert_eq!(err, LinkError::Closed);
        });
    }

    #[test]
    fn write_after_peer_drop_reports_closed() {
        block_on(async {
            let (a, b) = MemoryLink::pair();
            drop(b);
            let err = a.write(b"lost").await.unwrap_err();
            assert_eq!(err, LinkError::Closed);
        });
    }

    #[test]
    fn empty_buffers_are_no_op() {
        block_on(async {
            let (a, b) = MemoryLink::pair();
            assert_eq!(a.write(&[]).await.unwrap(), 0);
            a.write_all(&[]).await.unwrap();
            let mut buf: [u8; 0] = [];
            assert_eq!(b.read(&mut buf).await.unwrap(), 0);
        });
    }

    // Object-safety: this compiles iff the trait is dyn-safe. If a future
    // change to the trait breaks object safety, the compiler catches it
    // here rather than at a distant call site.
    #[test]
    fn link_is_object_safe() {
        let (a, _b) = MemoryLink::pair();
        let _dyn_link: &dyn Link = &a;
    }
}
