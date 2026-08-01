//! Synchronous transport for continuity envelopes between two substrate
//! instances.
//!
//! Phase 3 of the WasmOS state continuity substrate. This crate carries an
//! already-sealed [`ContinuityEnvelope`] from a source process to a
//! destination process, waits for the destination's acceptance decision, and
//! returns that decision to the source so the source can decide whether to
//! fence itself. Transport is deliberately independent of the driver: the
//! driver hands the transport an envelope and consumes an ack; the transport
//! does not know or care what a substrate does with either.
//!
//! ## Wire format
//!
//! Every frame is `[4 bytes big-endian length N][N bytes JSON body]`. The
//! JSON body is a tagged union:
//!
//! ```text
//! { "kind": "envelope", "body": { .. ContinuityEnvelope .. } }
//! { "kind": "ack",      "activated_generation": <u64> }
//! { "kind": "nack",     "reason": "<string>" }
//! ```
//!
//! Frames larger than [`StreamChannel::with_max_frame_bytes`] (default
//! 16 MiB) are rejected before allocation to bound the memory a malicious
//! peer can force.
//!
//! ## Channel state machine
//!
//! Both [`EnvelopeChannel::source_handoff`] and
//! [`EnvelopeChannel::destination_handoff`] consume the channel on the first
//! call. A second call on the same channel returns
//! [`TransportError::Protocol`] — Phase 3 is one-handoff-per-channel by
//! design so the "did the destination accept?" signal cannot be muddled by
//! subsequent traffic.
//!
//! ## What this crate does *not* do
//!
//! * It is synchronous and blocking. There is no async runtime, no
//!   concurrency primitive beyond what the underlying stream provides.
//!   Concurrency across many workloads is the caller's problem.
//! * It does not fence the source. It only returns the ack that lets the
//!   caller decide to fence.
//! * It does not retry, buffer, or persist. A failed handoff is failed;
//!   the caller either keeps authority (the ack was `Rejected` or an i/o
//!   error occurred) or retries at a higher level.

#![forbid(unsafe_code)]

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream, ToSocketAddrs};
use std::panic::{self, AssertUnwindSafe};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use wasm_continuity::{ContinuityEnvelope, Generation};

/// Default maximum permitted frame size — 16 MiB.
const DEFAULT_MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;

/// Outcome of a handoff attempt from the source's perspective.
///
/// The source has released authority ONLY when it receives
/// [`HandoffAck::Activated`] — this is the ack the source's fencing code
/// gates on. [`HandoffAck::Rejected`] means the source is still
/// authoritative and must resume normal operation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum HandoffAck {
    /// The destination substrate successfully restored the envelope and
    /// is now authoritative at `activated_generation` (== source
    /// generation + 1). The source's fence path calls `commit_fence` on
    /// receipt of this variant.
    Activated {
        /// The generation the destination now holds authority at. Always
        /// `envelope.source_generation.next()`.
        activated_generation: Generation,
    },
    /// The destination refused the envelope (preflight failure,
    /// generation regression, integrity mismatch, resource unknown to
    /// the destination). The source keeps authority and must resume
    /// normal operation.
    Rejected {
        /// Human-readable diagnostic — typically the destination's
        /// [`DriverError`](../wasm_continuity_driver/enum.DriverError.html)
        /// rendered through `Display`.
        reason: String,
    },
}

/// One direction of a bidirectional envelope-and-ack channel.
///
/// Both source and destination implement this trait against the same
/// underlying byte stream; the difference is that source calls
/// [`source_handoff`](Self::source_handoff), destination calls
/// [`destination_handoff`](Self::destination_handoff). Trying to call in the
/// wrong order — or twice — is a protocol error surfaced as
/// [`TransportError::Protocol`].
pub trait EnvelopeChannel {
    /// Source-side: hand the envelope to the transport and block until the
    /// destination has replied with an ack. This is the one call the
    /// source's freeze path makes.
    fn source_handoff(
        &mut self,
        envelope: &ContinuityEnvelope,
    ) -> Result<HandoffAck, TransportError>;

    /// Destination-side: block until an envelope arrives, hand it to
    /// `handler` for processing, then reply with the ack `handler` returned.
    ///
    /// `handler` is where the destination runs its `substrate.restore()`;
    /// its return value becomes the ack sent to the source. If `handler`
    /// panics, the transport sends a `Rejected` ack (best-effort — a failure
    /// on that send is swallowed) and then re-raises the panic on the
    /// destination side so the caller sees the original.
    fn destination_handoff<F>(&mut self, handler: F) -> Result<HandoffAck, TransportError>
    where
        F: FnOnce(&ContinuityEnvelope) -> HandoffAck;
}

/// A single length-prefixed JSON handoff over any `Read + Write` stream.
///
/// Instantiated with the default 16 MiB frame cap; override per-channel with
/// [`with_max_frame_bytes`](Self::with_max_frame_bytes).
pub struct StreamChannel<S: Read + Write> {
    stream: S,
    max_frame_bytes: usize,
    used: bool,
}

impl<S: Read + Write> StreamChannel<S> {
    /// Wrap `stream` in a fresh channel with the default 16 MiB frame
    /// cap. Neither side has committed to source or destination yet —
    /// the first call to
    /// [`source_handoff`](Self::source_handoff) or
    /// [`destination_handoff`](Self::destination_handoff) fixes that.
    #[must_use]
    pub fn new(stream: S) -> Self {
        Self {
            stream,
            max_frame_bytes: DEFAULT_MAX_FRAME_BYTES,
            used: false,
        }
    }

    /// Override the maximum accepted frame size (default 16 MiB). Both
    /// sends and receives are checked before allocation — a hostile
    /// peer cannot force allocation beyond `cap` bytes. Setting this
    /// below your largest legitimate envelope will surface
    /// [`TransportError::FrameTooLarge`] at handoff time.
    #[must_use]
    pub fn with_max_frame_bytes(mut self, cap: usize) -> Self {
        self.max_frame_bytes = cap;
        self
    }

    fn write_frame(&mut self, msg: &WireMessage) -> Result<(), TransportError> {
        let bytes = serde_json::to_vec(msg)?;
        if bytes.len() > self.max_frame_bytes {
            return Err(TransportError::FrameTooLarge {
                size: bytes.len(),
                limit: self.max_frame_bytes,
            });
        }
        let len_prefix = u32::try_from(bytes.len())
            .map_err(|_| TransportError::Wire("frame length exceeds u32".into()))?;
        self.stream.write_all(&len_prefix.to_be_bytes())?;
        self.stream.write_all(&bytes)?;
        self.stream.flush()?;
        Ok(())
    }

    fn read_frame(&mut self) -> Result<WireMessage, TransportError> {
        let mut len_buf = [0u8; 4];
        self.stream.read_exact(&mut len_buf)?;
        let len = usize::try_from(u32::from_be_bytes(len_buf))
            .map_err(|_| TransportError::Wire("length header does not fit in usize".into()))?;
        if len > self.max_frame_bytes {
            return Err(TransportError::FrameTooLarge {
                size: len,
                limit: self.max_frame_bytes,
            });
        }
        let mut buf = vec![0u8; len];
        self.stream.read_exact(&mut buf)?;
        let msg: WireMessage = serde_json::from_slice(&buf)?;
        Ok(msg)
    }
}

impl<S: Read + Write> EnvelopeChannel for StreamChannel<S> {
    fn source_handoff(
        &mut self,
        envelope: &ContinuityEnvelope,
    ) -> Result<HandoffAck, TransportError> {
        if self.used {
            return Err(TransportError::Protocol("channel already used".into()));
        }
        self.used = true;

        self.write_frame(&WireMessage::Envelope {
            body: Box::new(envelope.clone()),
        })?;

        match self.read_frame()? {
            WireMessage::Ack {
                activated_generation,
            } => Ok(HandoffAck::Activated {
                activated_generation,
            }),
            WireMessage::Nack { reason } => Ok(HandoffAck::Rejected { reason }),
            WireMessage::Envelope { .. } => Err(TransportError::Protocol(
                "expected ack or nack, received envelope".into(),
            )),
        }
    }

    fn destination_handoff<F>(&mut self, handler: F) -> Result<HandoffAck, TransportError>
    where
        F: FnOnce(&ContinuityEnvelope) -> HandoffAck,
    {
        if self.used {
            return Err(TransportError::Protocol("channel already used".into()));
        }
        self.used = true;

        let envelope = match self.read_frame()? {
            WireMessage::Envelope { body } => *body,
            WireMessage::Ack { .. } | WireMessage::Nack { .. } => {
                return Err(TransportError::Protocol(
                    "expected envelope, received ack or nack".into(),
                ));
            }
        };

        if envelope.verify_integrity().is_err() {
            let reject = HandoffAck::Rejected {
                reason: "envelope integrity check failed".into(),
            };
            self.write_frame(&wire_from_ack(&reject))?;
            return Err(TransportError::IntegrityFailure);
        }

        // AssertUnwindSafe: the trait signature does not require
        // `F: UnwindSafe`, so we assert it. Values dropped mid-unwind are
        // dropped by their own Drop impls — we never observe partially
        // moved state after the panic is caught.
        let result = panic::catch_unwind(AssertUnwindSafe(|| handler(&envelope)));
        match result {
            Ok(ack) => {
                self.write_frame(&wire_from_ack(&ack))?;
                Ok(ack)
            }
            Err(payload) => {
                let reject = HandoffAck::Rejected {
                    reason: "destination handler panicked".into(),
                };
                let _ = self.write_frame(&wire_from_ack(&reject));
                panic::resume_unwind(payload);
            }
        }
    }
}

/// Concrete TCP transport helpers so callers don't have to hand-roll
/// [`std::net`] wiring. These are convenience only; a caller with its own
/// stream (a Unix socket wrapper, an in-memory pipe for tests) can build
/// [`StreamChannel`] directly.
#[derive(Debug)]
pub struct TcpTransport;

impl TcpTransport {
    /// Source-side: connect to the destination and return a channel.
    pub fn connect(
        addr: impl ToSocketAddrs,
    ) -> Result<StreamChannel<TcpStream>, TransportError> {
        let stream = TcpStream::connect(addr)?;
        Ok(StreamChannel::new(stream))
    }

    /// Destination-side: bind, wait for exactly one incoming connection,
    /// return a channel around it. The listener is dropped once the
    /// connection is accepted — Phase 3 is one-handoff-per-listener.
    pub fn accept_one(
        addr: impl ToSocketAddrs,
    ) -> Result<StreamChannel<TcpStream>, TransportError> {
        let listener = TcpListener::bind(addr)?;
        let (stream, _peer) = listener.accept()?;
        Ok(StreamChannel::new(stream))
    }
}

/// Private on-wire enum. Kept separate from [`HandoffAck`] so the public
/// enum is not forced to derive `Serialize`/`Deserialize` and so wire
/// evolution can happen without touching the public API.
#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum WireMessage {
    // Boxed so the enum discriminant stays cheap to move; the envelope
    // itself is a hundreds-of-bytes structure and dwarfs the other
    // variants.
    Envelope {
        body: Box<ContinuityEnvelope>,
    },
    Ack {
        activated_generation: Generation,
    },
    Nack {
        reason: String,
    },
}

fn wire_from_ack(ack: &HandoffAck) -> WireMessage {
    match ack {
        HandoffAck::Activated {
            activated_generation,
        } => WireMessage::Ack {
            activated_generation: *activated_generation,
        },
        HandoffAck::Rejected { reason } => WireMessage::Nack {
            reason: reason.clone(),
        },
    }
}

/// Terminal error a handoff can end with.
///
/// A transport error means the source did NOT release authority — no
/// matter which variant. Callers whose freeze path returned this must
/// treat the workload as still authoritative and either retry
/// (transient i/o), abort the freeze (persistent failure), or escalate.
#[derive(Debug, Error)]
pub enum TransportError {
    /// Underlying `std::io` error on the byte stream (broken pipe,
    /// connection reset, timeout when the OS surfaces one).
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
    /// A length prefix, header, or other on-wire framing detail did not
    /// meet the wire format described at the top of this module.
    #[error("wire error: {0}")]
    Wire(String),
    /// A peer sent a message this endpoint did not expect at this point
    /// in the state machine (e.g. an envelope arrived where an ack was
    /// due, or a channel was reused after its single handoff).
    #[error("protocol error: {0}")]
    Protocol(String),
    /// The received envelope failed [`ContinuityEnvelope::verify_integrity`].
    /// The destination sends a `Rejected` ack to the source and then
    /// returns this error to its own caller.
    #[error("envelope integrity check failed after receive")]
    IntegrityFailure,
    /// JSON serialization of an outbound message failed, or JSON
    /// deserialization of an inbound message failed.
    #[error("serialization error: {0}")]
    Serialization(#[from] serde_json::Error),
    /// A frame's on-wire size exceeded the configured cap. Refused
    /// before allocation on receive; refused before send if the caller
    /// tries to write an oversized envelope.
    #[error("frame exceeds maximum permitted size: {size} bytes (limit {limit})")]
    FrameTooLarge {
        /// The size of the offending frame in bytes.
        size: usize,
        /// The configured cap, in bytes.
        limit: usize,
    },
}

#[cfg(test)]
mod duplex {
    //! In-memory blocking duplex for tests.
    //!
    //! Chosen over `os_pipe`/`UnixStream::pair` because it avoids a new
    //! dependency and stays portable across every host the workspace
    //! targets. Two shared byte queues, each guarded by a `Mutex` and
    //! signalled by a `Condvar`; when an endpoint is dropped its outbound
    //! queue is closed so the peer's next `read` returns EOF instead of
    //! hanging.

    use std::collections::VecDeque;
    use std::io::{self, Read, Write};
    use std::sync::{Arc, Condvar, Mutex};

    struct Inner {
        buf: VecDeque<u8>,
        writer_closed: bool,
    }

    struct Shared {
        inner: Mutex<Inner>,
        cv: Condvar,
    }

    pub struct Endpoint {
        inbound: Arc<Shared>,
        outbound: Arc<Shared>,
    }

    pub fn pair() -> (Endpoint, Endpoint) {
        let a_to_b = Arc::new(Shared {
            inner: Mutex::new(Inner {
                buf: VecDeque::new(),
                writer_closed: false,
            }),
            cv: Condvar::new(),
        });
        let b_to_a = Arc::new(Shared {
            inner: Mutex::new(Inner {
                buf: VecDeque::new(),
                writer_closed: false,
            }),
            cv: Condvar::new(),
        });
        (
            Endpoint {
                inbound: Arc::clone(&b_to_a),
                outbound: Arc::clone(&a_to_b),
            },
            Endpoint {
                inbound: a_to_b,
                outbound: b_to_a,
            },
        )
    }

    impl Drop for Endpoint {
        fn drop(&mut self) {
            // Signal EOF to the peer without discarding any bytes we
            // already wrote — the peer's reader may still have work to do.
            let mut guard = self.outbound.inner.lock().unwrap();
            guard.writer_closed = true;
            self.outbound.cv.notify_all();
        }
    }

    impl Read for Endpoint {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let mut guard = self.inbound.inner.lock().unwrap();
            loop {
                if !guard.buf.is_empty() {
                    let n = std::cmp::min(buf.len(), guard.buf.len());
                    for slot in buf.iter_mut().take(n) {
                        *slot = guard.buf.pop_front().unwrap();
                    }
                    return Ok(n);
                }
                if guard.writer_closed {
                    return Ok(0);
                }
                guard = self.inbound.cv.wait(guard).unwrap();
            }
        }
    }

    impl Write for Endpoint {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            let mut guard = self.outbound.inner.lock().unwrap();
            if guard.writer_closed {
                return Err(io::Error::new(io::ErrorKind::BrokenPipe, "peer closed"));
            }
            guard.buf.extend(buf);
            self.outbound.cv.notify_all();
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use std::panic::AssertUnwindSafe;
    use std::thread;
    use std::time::Duration;

    use wasm_continuity::{
        ComponentDigest, ComponentIdentity, EnvelopeBody, LogicalEncoding, LogicalState,
        WorkloadId,
    };

    use super::*;

    fn sample_envelope() -> ContinuityEnvelope {
        EnvelopeBody::new(
            WorkloadId::new(),
            Generation::new(1),
            ComponentIdentity {
                name: "counter".into(),
                version: "0.1.0".into(),
                digest: ComponentDigest::blake3_of(b"fake-component-bytes"),
            },
            LogicalState::new(LogicalEncoding::Json, b"{\"n\":42}".to_vec()),
        )
        .seal()
        .unwrap()
    }

    #[test]
    fn roundtrip_over_in_memory_duplex() {
        let (src_ep, dst_ep) = duplex::pair();
        let mut src_ch = StreamChannel::new(src_ep);
        let mut dst_ch = StreamChannel::new(dst_ep);

        let envelope = sample_envelope();
        let expected_workload = envelope.body.workload_id;

        let dst_thread = thread::spawn(move || {
            dst_ch.destination_handoff(|received| {
                assert_eq!(received.body.workload_id, expected_workload);
                HandoffAck::Activated {
                    activated_generation: received.body.source_generation.next().unwrap(),
                }
            })
        });

        let src_ack = src_ch.source_handoff(&envelope).unwrap();
        let dst_ack = dst_thread.join().unwrap().unwrap();

        assert_eq!(
            src_ack,
            HandoffAck::Activated {
                activated_generation: Generation::new(2)
            }
        );
        assert_eq!(src_ack, dst_ack);
    }

    #[test]
    fn roundtrip_over_tcp_loopback() {
        // Kernel-assigned port: bind, capture addr, drop so accept_one can
        // rebind the same port inside the destination thread. Timing
        // between drop and rebind is handled by the source's connect
        // retry loop.
        let temp = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = temp.local_addr().unwrap();
        drop(temp);

        let envelope = sample_envelope();
        let expected_workload = envelope.body.workload_id;

        let dst_thread = thread::spawn(move || {
            let mut ch = TcpTransport::accept_one(addr).unwrap();
            ch.destination_handoff(|received| {
                assert_eq!(received.body.workload_id, expected_workload);
                received
                    .verify_integrity()
                    .expect("integrity checked before handler runs");
                HandoffAck::Activated {
                    activated_generation: received.body.source_generation.next().unwrap(),
                }
            })
        });

        let mut src_ch = loop {
            match TcpTransport::connect(addr) {
                Ok(c) => break c,
                Err(_) => thread::sleep(Duration::from_millis(10)),
            }
        };
        let src_ack = src_ch.source_handoff(&envelope).unwrap();
        let dst_ack = dst_thread.join().unwrap().unwrap();

        assert_eq!(
            src_ack,
            HandoffAck::Activated {
                activated_generation: Generation::new(2)
            }
        );
        assert_eq!(src_ack, dst_ack);
    }

    #[test]
    fn rejected_ack_propagates_to_source() {
        let (src_ep, dst_ep) = duplex::pair();
        let mut src_ch = StreamChannel::new(src_ep);
        let mut dst_ch = StreamChannel::new(dst_ep);

        let envelope = sample_envelope();

        let dst_thread = thread::spawn(move || {
            dst_ch.destination_handoff(|_env| HandoffAck::Rejected {
                reason: "policy: destination declined".into(),
            })
        });

        let src_ack = src_ch.source_handoff(&envelope).unwrap();
        let dst_ack = dst_thread.join().unwrap().unwrap();

        match src_ack {
            HandoffAck::Rejected { reason } => {
                assert_eq!(reason, "policy: destination declined");
            }
            HandoffAck::Activated { .. } => panic!("expected Rejected, got Activated"),
        }
        assert_eq!(
            dst_ack,
            HandoffAck::Rejected {
                reason: "policy: destination declined".into()
            }
        );
    }

    #[test]
    fn tampered_envelope_is_caught_at_destination() {
        let (src_ep, dst_ep) = duplex::pair();
        let mut src_ch = StreamChannel::new(src_ep);
        let mut dst_ch = StreamChannel::new(dst_ep);

        let mut envelope = sample_envelope();
        // Mutate a field after sealing so the integrity digest no longer
        // matches the canonical body bytes.
        envelope.body.logical_state.bytes = b"{\"n\":999}".to_vec();

        let dst_thread = thread::spawn(move || {
            dst_ch
                .destination_handoff(|_env| unreachable!("handler must not run on integrity fail"))
        });

        let src_ack = src_ch.source_handoff(&envelope).unwrap();
        let dst_err = dst_thread.join().unwrap().unwrap_err();

        match src_ack {
            HandoffAck::Rejected { reason } => {
                assert!(reason.contains("integrity"), "unexpected reason: {reason}");
            }
            HandoffAck::Activated { .. } => panic!("expected Rejected, got Activated"),
        }
        assert!(matches!(dst_err, TransportError::IntegrityFailure));
    }

    #[test]
    fn frame_cap_is_enforced_on_send() {
        let (src_ep, _dst_ep) = duplex::pair();
        let mut src_ch = StreamChannel::new(src_ep).with_max_frame_bytes(128);
        let envelope = sample_envelope();

        let err = src_ch.source_handoff(&envelope).unwrap_err();
        match err {
            TransportError::FrameTooLarge { size, limit } => {
                assert!(size > limit);
                assert_eq!(limit, 128);
            }
            other => panic!("expected FrameTooLarge, got {other:?}"),
        }
    }

    #[test]
    fn frame_cap_is_enforced_on_receive() {
        let (src_ep, dst_ep) = duplex::pair();
        // Source has generous cap; destination has tiny cap and refuses to
        // allocate on read.
        let mut src_ch = StreamChannel::new(src_ep);
        let mut dst_ch = StreamChannel::new(dst_ep).with_max_frame_bytes(128);
        let envelope = sample_envelope();

        let dst_thread = thread::spawn(move || {
            dst_ch.destination_handoff(|_env| unreachable!("cap should trip first"))
        });

        // Source may fail on write (broken pipe once dst closes) or succeed
        // and never receive an ack. Either way the destination sees
        // FrameTooLarge.
        let _ = src_ch.source_handoff(&envelope);
        let dst_err = dst_thread.join().unwrap().unwrap_err();
        assert!(matches!(dst_err, TransportError::FrameTooLarge { .. }));
    }

    #[test]
    fn second_source_call_is_protocol_error() {
        let (src_ep, dst_ep) = duplex::pair();
        let mut src_ch = StreamChannel::new(src_ep);
        let mut dst_ch = StreamChannel::new(dst_ep);
        let envelope = sample_envelope();

        let dst_thread = thread::spawn(move || {
            dst_ch
                .destination_handoff(|_env| HandoffAck::Activated {
                    activated_generation: Generation::new(2),
                })
                .unwrap()
        });

        src_ch.source_handoff(&envelope).unwrap();
        dst_thread.join().unwrap();

        let err = src_ch.source_handoff(&envelope).unwrap_err();
        match err {
            TransportError::Protocol(msg) => assert!(msg.contains("already used")),
            other => panic!("expected Protocol, got {other:?}"),
        }
    }

    #[test]
    fn second_destination_call_is_protocol_error() {
        let (src_ep, dst_ep) = duplex::pair();
        let mut src_ch = StreamChannel::new(src_ep);
        let mut dst_ch = StreamChannel::new(dst_ep);
        let envelope = sample_envelope();

        let src_thread = thread::spawn(move || src_ch.source_handoff(&envelope).unwrap());

        dst_ch
            .destination_handoff(|_env| HandoffAck::Activated {
                activated_generation: Generation::new(2),
            })
            .unwrap();
        src_thread.join().unwrap();

        let err = dst_ch
            .destination_handoff(|_env| unreachable!("channel is spent"))
            .unwrap_err();
        match err {
            TransportError::Protocol(msg) => assert!(msg.contains("already used")),
            other => panic!("expected Protocol, got {other:?}"),
        }
    }

    #[test]
    fn handler_panic_sends_rejected_and_reraises_on_destination() {
        let (src_ep, dst_ep) = duplex::pair();
        let mut src_ch = StreamChannel::new(src_ep);
        let mut dst_ch = StreamChannel::new(dst_ep);
        let envelope = sample_envelope();

        let dst_thread = thread::spawn(move || {
            // Catch inside the thread so we can observe the re-raised panic
            // AND still return control to the test cleanly.
            panic::catch_unwind(AssertUnwindSafe(|| {
                dst_ch.destination_handoff(|_env| panic!("simulated handler failure"))
            }))
        });

        let src_ack = src_ch.source_handoff(&envelope).unwrap();
        let dst_result = dst_thread.join().unwrap();

        match src_ack {
            HandoffAck::Rejected { reason } => {
                assert!(reason.contains("panic"), "unexpected reason: {reason}");
            }
            HandoffAck::Activated { .. } => panic!("expected Rejected, got Activated"),
        }
        assert!(
            dst_result.is_err(),
            "destination side should observe the re-raised panic"
        );
    }
}
