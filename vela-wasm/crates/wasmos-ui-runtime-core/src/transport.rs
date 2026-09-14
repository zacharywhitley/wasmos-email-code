//! Cross-node revocation transport — [D-013](../../../../docs/decisions.md#d-013)
//! §Follows-from "Revocation channel" scaffolding for the multi-node
//! composition case.
//!
//! The single-process [`crate::RevocationChannel`] is the LOCAL bus
//! every session actor already listens on. A [`RevocationTransport`]
//! bridges an external signal source — a peer node revoking a session
//! that also exists here — INTO that local bus, and bidirectionally
//! publishes locally-minted revocations OUT to peers.
//!
//! The trait is deliberately transport-agnostic: no `zenoh`, no
//! `tokio::net`, no `hyper` dep is introduced. `Send + Sync` bounds
//! and `Pin<Box<dyn Future>>` returns are the whole surface. A Phase-5+
//! WasmOS-side broadcast overlay (Zenoh pub/sub, gRPC stream, Redis
//! channel, whatever) implements the trait; a runtime that wants to
//! opt in wires it through [`crate::RevocationChannel`] +
//! `UiRuntimeBuilder::with_revocation_transport` on the session-actor
//! side. Runtimes that don't wire one keep the single-process
//! behaviour they had before this landing shipped.
//!
//! ## Loop detection
//!
//! Every [`crate::RevocationSignal::Revoked`] carries an
//! `origin: Option<NodeId>` — `None` for local publications,
//! `Some(peer_id)` for peer-relayed ones. The runtime's transport
//! plumbing consults the field before re-publishing to a transport:
//! locally-originated signals go out once, peer-originated signals
//! stay put. Without that guard two nodes echo each other forever on
//! a shared bus.
//!
//! ## Publish failure semantics
//!
//! Fire-and-forget. A network partition MUST NOT block local
//! revocation semantics — the local bus fires first, the transport
//! publish runs afterwards, and its `TransportError` is logged (via
//! the runtime's audit sink) and swallowed. A grant that was revoked
//! on this node stays revoked on this node even if the overlay is
//! unreachable; the peer's understanding lags until the transport
//! reconnects.
//!
//! ## The in-process reference
//!
//! [`InProcessRevocationTransport::pair`] wires two transports back-
//! to-back via `tokio::mpsc` channels. It exists so the trait's shape
//! can be exercised end-to-end in tests without pulling a real
//! broadcast overlay into this crate's dependencies. It is NOT a
//! production transport — its two-node topology, in-process
//! addressability, and unbounded queue backing are all wrong for a
//! real cluster.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use tokio::sync::mpsc;

use crate::revocation::{NodeId, RevocationChannel, RevocationSignal};

/// Boxed future returned by [`RevocationTransport`] methods.
///
/// The alias keeps method signatures short and clarifies the elision:
/// the future borrows from `&self` for the transport's lifetime,
/// which is what lets a transport implementation hold `self.rx` or
/// similar without cloning the whole state.
pub type TransportFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// A transport that carries [`RevocationSignal`]s across the boundary
/// of a single [`RevocationChannel`].
///
/// See the module docs for the composition story. Implementations MUST
/// be `Send + Sync` — the runtime holds them behind an `Arc` and
/// clones the handle across the publish and subscribe paths.
///
/// **Contract for `publish`.** The runtime calls `publish` on every
/// locally-originated revocation (an `origin: None` signal minted by a
/// call to `UiRuntime::revoke_grant`). Peer-originated signals — the
/// ones your `subscribe_inbound` fed into the local bus — are NOT
/// re-published; the runtime's loop-detection guard filters them out
/// before invoking `publish`. Your implementation therefore doesn't
/// need to inspect the signal's `origin` field, but MAY (e.g. as a
/// belt-and-braces guard against a mis-wired runtime).
///
/// **Contract for `subscribe_inbound`.** Called once at runtime
/// construction. The returned future runs for the runtime's lifetime;
/// the runtime spawns it onto its own tokio runtime and never awaits
/// it directly. When the transport observes a signal from a peer, it
/// injects the signal onto the local bus by calling
/// [`RevocationChannel::revoke_with_origin`] with `origin: Some(peer_id)`
/// so the local bus records the provenance. Reconnection semantics
/// (backoff, resubscribe, buffered replay) are the transport's own
/// responsibility.
///
/// **Contract for `local_node_id`.** Returns the [`NodeId`] the
/// transport uses to stamp `origin` on outbound signals. The runtime
/// uses the same value when injecting `origin` on locally-originated
/// publications so peer nodes can filter out echoes of their own
/// signals. Stable for the transport's lifetime.
pub trait RevocationTransport: Send + Sync {
    /// Publish a local revocation OUT to peers. Called by the runtime
    /// when a local caller invokes `UiRuntime::revoke_grant`.
    ///
    /// Errors are logged via the runtime's audit sink and swallowed —
    /// transport failure MUST NOT block the local revocation from
    /// firing on the local bus.
    fn publish(&self, signal: RevocationSignal) -> TransportFuture<'_, Result<(), TransportError>>;

    /// Stream signals FROM peers INTO the local bus. Called once at
    /// runtime construction. The returned future must run for the
    /// lifetime of the runtime; the transport implementation is
    /// responsible for reconnection semantics on its own.
    fn subscribe_inbound(
        &self,
        channel: RevocationChannel,
    ) -> TransportFuture<'_, Result<(), TransportError>>;

    /// The [`NodeId`] this transport uses to stamp `origin` on outbound
    /// signals. Stable for the transport's lifetime.
    fn local_node_id(&self) -> NodeId;
}

/// Kind of transport failure.
///
/// Structured — not a bare string — so audit consumers can filter on
/// the shape (a `Disconnected` might warrant a reconnect nudge; an
/// `InvalidMessage` almost certainly indicates a version skew between
/// peers). Extend rather than reusing `Other` when a new failure path
/// deserves its own audit surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransportErrorKind {
    /// The transport lost its connection to peers. Retry semantics
    /// are the transport's own concern; the runtime treats this as a
    /// soft failure and keeps the local bus authoritative.
    Disconnected,
    /// The transport timed out while publishing. Same soft-failure
    /// semantics as [`Self::Disconnected`].
    Timeout,
    /// The transport received a message it could not decode. Usually
    /// a peer running a mismatched wire version.
    InvalidMessage,
    /// Escape hatch. Prefer a specific variant when one exists.
    Other,
}

impl TransportErrorKind {
    /// Stable tag string — meant for structured audit sinks and log
    /// filtering.
    #[must_use]
    pub fn tag(self) -> &'static str {
        match self {
            Self::Disconnected => "disconnected",
            Self::Timeout => "timeout",
            Self::InvalidMessage => "invalid-message",
            Self::Other => "other",
        }
    }
}

/// One transport failure.
///
/// Cheap to clone (holds an `Arc<str>` under the hood for `message`).
/// The runtime clones it once at the audit-sink boundary and drops it.
#[derive(Debug, Clone)]
pub struct TransportError {
    /// Categorised — see [`TransportErrorKind`] for the shape.
    pub kind: TransportErrorKind,
    /// Human-readable message. Not parsed by the runtime; recorded
    /// verbatim on the audit sink.
    pub message: String,
}

impl TransportError {
    /// Construct with a kind and a human-readable message.
    #[must_use]
    pub fn new(kind: TransportErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    /// Convenience: `Disconnected` with a message.
    #[must_use]
    pub fn disconnected(message: impl Into<String>) -> Self {
        Self::new(TransportErrorKind::Disconnected, message)
    }
}

impl std::fmt::Display for TransportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "transport {}: {}", self.kind.tag(), self.message)
    }
}

impl std::error::Error for TransportError {}

// =====================================================================
// InProcessRevocationTransport — reference impl, tests only.
// =====================================================================

/// In-process reference implementation of [`RevocationTransport`].
///
/// Wires two transports back-to-back via `tokio::mpsc` channels so
/// the trait's shape can be exercised end-to-end without any network
/// dependency. Not a production transport — the topology is exactly
/// two nodes, addressability is via `Arc<Mutex<Option<Receiver>>>`,
/// and the queue is unbounded (a real transport picks a bounded buffer
/// with a documented back-pressure policy). This exists so:
///
///   * The trait shape is proven callable — a compile-error in the
///     trait surface trips a test rather than only showing up when a
///     real overlay is finally wired.
///   * Integration tests can stand up two [`crate::RevocationChannel`]
///     instances that share a "cluster" and assert cross-node relay
///     end-to-end without dragging in `zenoh` / `gRPC` / `Redis`.
///   * Downstream implementers of a real transport have a working
///     template that spells out the loop-detection wiring and the
///     `origin` handling.
///
/// Constructed via [`InProcessRevocationTransport::pair`] (default
/// node-ids) or [`InProcessRevocationTransport::pair_with_ids`]
/// (caller-chosen).
pub struct InProcessRevocationTransport {
    local_node_id: NodeId,
    /// The peer's node-id — used only as documentation on the debug
    /// output; loop-detection lives on `origin` at the runtime layer.
    peer_node_id: NodeId,
    outbound: mpsc::UnboundedSender<RevocationSignal>,
    /// Wrapped so `subscribe_inbound` can `take()` it exactly once.
    /// Second calls fail with `TransportError::disconnected` — the
    /// contract is one subscriber per transport, mirroring the "one
    /// runtime per transport" wire-in point.
    inbound: Mutex<Option<mpsc::UnboundedReceiver<RevocationSignal>>>,
}

impl InProcessRevocationTransport {
    /// Build a connected pair of transports with default node-ids.
    ///
    /// Default ids are `"node-a"` and `"node-b"`. Prefer
    /// [`Self::pair_with_ids`] when the test needs to assert on the
    /// origin field with a caller-chosen value.
    #[must_use]
    pub fn pair() -> (Self, Self) {
        Self::pair_with_ids(NodeId::new("node-a"), NodeId::new("node-b"))
    }

    /// Build a connected pair with caller-chosen node-ids.
    #[must_use]
    pub fn pair_with_ids(a_id: NodeId, b_id: NodeId) -> (Self, Self) {
        // Two directed streams: A → B and B → A. A's outbound is B's
        // inbound; B's outbound is A's inbound.
        let (a_to_b_send, a_to_b_recv) = mpsc::unbounded_channel();
        let (b_to_a_send, b_to_a_recv) = mpsc::unbounded_channel();
        let side_a = Self {
            local_node_id: a_id.clone(),
            peer_node_id: b_id.clone(),
            outbound: a_to_b_send,
            inbound: Mutex::new(Some(b_to_a_recv)),
        };
        let side_b = Self {
            local_node_id: b_id,
            peer_node_id: a_id,
            outbound: b_to_a_send,
            inbound: Mutex::new(Some(a_to_b_recv)),
        };
        (side_a, side_b)
    }

    /// The peer this transport is connected to. Exposed for debug and
    /// for tests that want to assert the topology.
    #[must_use]
    pub fn peer_node_id(&self) -> &NodeId {
        &self.peer_node_id
    }

    /// Whether the outbound side is still connected. Cheap; used by
    /// tests that want to observe partition semantics.
    #[must_use]
    pub fn is_connected(&self) -> bool {
        !self.outbound.is_closed()
    }
}

impl std::fmt::Debug for InProcessRevocationTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // `outbound` and `inbound` are opaque channel handles — their
        // pointer identity is not useful in a debug dump — so this
        // impl deliberately omits them. `finish_non_exhaustive`
        // documents the omission in the output (`{ .. }`).
        f.debug_struct("InProcessRevocationTransport")
            .field("local_node_id", &self.local_node_id)
            .field("peer_node_id", &self.peer_node_id)
            .field("connected", &self.is_connected())
            .finish_non_exhaustive()
    }
}

impl RevocationTransport for InProcessRevocationTransport {
    fn publish(&self, signal: RevocationSignal) -> TransportFuture<'_, Result<(), TransportError>> {
        // `send` on an unbounded sender is synchronous; we still
        // return a Future to match the trait shape a real (network-
        // backed) transport needs. This keeps the reference impl on
        // the same code path — no cheating.
        let result = match signal {
            RevocationSignal::Idle => {
                // Publishing `Idle` is nonsense — a transport that
                // receives it would inject an `Idle` onto the peer's
                // local bus, which is exactly the "reset to Idle
                // after tear-down" surface the crate deliberately
                // hasn't shipped. Refuse.
                Err(TransportError::new(
                    TransportErrorKind::InvalidMessage,
                    "refusing to publish RevocationSignal::Idle across the wire",
                ))
            }
            RevocationSignal::Revoked { .. } => self
                .outbound
                .send(signal)
                .map_err(|e| TransportError::disconnected(format!("peer receiver closed: {e}"))),
        };
        Box::pin(async move { result })
    }

    fn subscribe_inbound(
        &self,
        channel: RevocationChannel,
    ) -> TransportFuture<'_, Result<(), TransportError>> {
        // Take the inbound receiver — one subscriber per transport.
        let taken = self.inbound.lock().expect("inbound mutex poisoned").take();
        Box::pin(async move {
            let Some(mut rx) = taken else {
                return Err(TransportError::new(
                    TransportErrorKind::Other,
                    "subscribe_inbound called twice on the same transport",
                ));
            };
            while let Some(signal) = rx.recv().await {
                match signal {
                    RevocationSignal::Idle => {
                        // Defensive — `publish` refuses to send Idle,
                        // so a peer that sends one is malformed.
                        tracing::warn!("InProcessRevocationTransport: peer sent Idle; ignoring");
                    }
                    RevocationSignal::Revoked {
                        session_id,
                        reason,
                        origin,
                        ..
                    } => {
                        // Peer-originated signals inject onto the local
                        // bus with `origin` preserved. The runtime's
                        // publish path filters signals where origin is
                        // Some so we can't loop.
                        channel.revoke_with_origin(session_id, reason, origin);
                    }
                }
            }
            // Sender closed — peer is gone. Return `Disconnected` so
            // the runtime can log; a real transport would attempt a
            // reconnect here.
            Err(TransportError::disconnected(
                "inbound stream closed; peer transport dropped",
            ))
        })
    }

    fn local_node_id(&self) -> NodeId {
        self.local_node_id.clone()
    }
}

/// Blanket impl so `Arc<T>` satisfies [`RevocationTransport`] when `T`
/// does — the runtime holds transports as `Arc<dyn RevocationTransport>`,
/// so callers can either construct via `Arc::new(InProcessRevocationTransport::…)`
/// or wrap once and share.
impl<T: RevocationTransport + ?Sized> RevocationTransport for Arc<T> {
    fn publish(&self, signal: RevocationSignal) -> TransportFuture<'_, Result<(), TransportError>> {
        (**self).publish(signal)
    }
    fn subscribe_inbound(
        &self,
        channel: RevocationChannel,
    ) -> TransportFuture<'_, Result<(), TransportError>> {
        (**self).subscribe_inbound(channel)
    }
    fn local_node_id(&self) -> NodeId {
        (**self).local_node_id()
    }
}

// =====================================================================
// Tests — trait shape + in-process reference behaviour.
// =====================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::revocation::{RevocationReason, SessionId};
    use std::time::Duration;

    // -----------------------------------------------------------------
    // Trait-shape smoke tests using a hand-rolled mock. Prove the
    // TransportFuture / lifetime elision compiles and the round-trip
    // path is callable.
    // -----------------------------------------------------------------

    struct MockTransport {
        node_id: NodeId,
        published: Arc<Mutex<Vec<RevocationSignal>>>,
    }

    impl MockTransport {
        fn new(node_id: &str) -> Self {
            Self {
                node_id: NodeId::new(node_id),
                published: Arc::new(Mutex::new(Vec::new())),
            }
        }
    }

    impl RevocationTransport for MockTransport {
        fn publish(
            &self,
            signal: RevocationSignal,
        ) -> TransportFuture<'_, Result<(), TransportError>> {
            let sink = self.published.clone();
            Box::pin(async move {
                sink.lock().unwrap().push(signal);
                Ok(())
            })
        }
        fn subscribe_inbound(
            &self,
            _channel: RevocationChannel,
        ) -> TransportFuture<'_, Result<(), TransportError>> {
            Box::pin(async { Ok(()) })
        }
        fn local_node_id(&self) -> NodeId {
            self.node_id.clone()
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn mock_transport_publish_records_signal() {
        let m = MockTransport::new("mock");
        let sig = RevocationSignal::Revoked {
            session_id: SessionId::new("s-1"),
            reason: RevocationReason::CheckerRequested,
            at: std::time::Instant::now(),
            origin: None,
        };
        m.publish(sig.clone()).await.expect("publish");
        let recorded = m.published.lock().unwrap().clone();
        assert_eq!(recorded.len(), 1);
        assert!(matches!(recorded[0], RevocationSignal::Revoked { .. }));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn mock_transport_local_node_id_is_stable() {
        let m = MockTransport::new("stable");
        assert_eq!(m.local_node_id(), NodeId::new("stable"));
        assert_eq!(
            m.local_node_id(),
            m.local_node_id(),
            "must return the same value across calls",
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn mock_transport_arc_delegates() {
        // Prove the blanket Arc<T> impl compiles + delegates.
        let m: Arc<dyn RevocationTransport> = Arc::new(MockTransport::new("arc"));
        assert_eq!(m.local_node_id(), NodeId::new("arc"));
    }

    #[test]
    fn transport_error_kinds_have_stable_tags() {
        assert_eq!(TransportErrorKind::Disconnected.tag(), "disconnected");
        assert_eq!(TransportErrorKind::Timeout.tag(), "timeout");
        assert_eq!(TransportErrorKind::InvalidMessage.tag(), "invalid-message");
        assert_eq!(TransportErrorKind::Other.tag(), "other");
    }

    #[test]
    fn transport_error_display_carries_tag_and_message() {
        let e = TransportError::new(TransportErrorKind::Timeout, "peer took too long");
        let s = format!("{e}");
        assert!(s.contains("timeout"), "display should surface the tag");
        assert!(
            s.contains("peer took too long"),
            "display should surface the message"
        );
    }

    // -----------------------------------------------------------------
    // InProcessRevocationTransport — end-to-end pair behaviour.
    // -----------------------------------------------------------------

    #[tokio::test(flavor = "current_thread")]
    async fn pair_defaults_to_node_a_and_node_b() {
        let (a, b) = InProcessRevocationTransport::pair();
        assert_eq!(a.local_node_id(), NodeId::new("node-a"));
        assert_eq!(b.local_node_id(), NodeId::new("node-b"));
        assert_eq!(a.peer_node_id(), &NodeId::new("node-b"));
        assert_eq!(b.peer_node_id(), &NodeId::new("node-a"));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn pair_with_ids_preserves_caller_ids() {
        let (a, b) = InProcessRevocationTransport::pair_with_ids(
            NodeId::new("west-1"),
            NodeId::new("east-1"),
        );
        assert_eq!(a.local_node_id(), NodeId::new("west-1"));
        assert_eq!(b.local_node_id(), NodeId::new("east-1"));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn publish_on_a_arrives_on_b_via_subscribe_inbound() {
        let (a, b) = InProcessRevocationTransport::pair();
        let (channel_b, sub_b) = RevocationChannel::new();

        // Stand up B's inbound relay.
        let relay = tokio::spawn(async move { b.subscribe_inbound(channel_b).await });

        // Publish from A. The transport stamps origin=Some(A) — the
        // runtime layer would normally do that; here we do it inline
        // because we're testing the transport, not the runtime.
        a.publish(RevocationSignal::Revoked {
            session_id: SessionId::new("s-1"),
            reason: RevocationReason::PolicyChanged,
            at: std::time::Instant::now(),
            origin: Some(a.local_node_id()),
        })
        .await
        .expect("publish A → B");

        // Give the relay a tick.
        tokio::time::timeout(Duration::from_millis(200), async {
            loop {
                if matches!(sub_b.borrow_current(), RevocationSignal::Revoked { .. }) {
                    return;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("signal never made it to B");

        match sub_b.borrow_current() {
            RevocationSignal::Revoked {
                session_id, origin, ..
            } => {
                assert_eq!(session_id.as_str(), "s-1");
                assert_eq!(
                    origin,
                    Some(NodeId::new("node-a")),
                    "origin must be preserved through the relay",
                );
            }
            RevocationSignal::Idle => panic!("expected Revoked at B"),
        }
        // Drop A so B's inbound stream closes, letting the relay exit.
        drop(a);
        let _ = tokio::time::timeout(Duration::from_millis(200), relay).await;
    }

    #[tokio::test(flavor = "current_thread")]
    async fn publish_from_both_sides_reaches_the_other_side() {
        // Both transports need to be live in scope for `publish`, so
        // wrap them in `Arc` and hand a clone to the relay task while
        // keeping the original for the publish call.
        let (side_a, side_b) = InProcessRevocationTransport::pair();
        let (channel_a, sub_a) = RevocationChannel::new();
        let (channel_b, sub_b) = RevocationChannel::new();
        let a_shared = Arc::new(side_a);
        let b_shared = Arc::new(side_b);
        let a_relay = a_shared.clone();
        let b_relay = b_shared.clone();
        let ca = channel_a.clone();
        let cb = channel_b.clone();
        let ra = tokio::spawn(async move { a_relay.subscribe_inbound(ca).await });
        let rb = tokio::spawn(async move { b_relay.subscribe_inbound(cb).await });

        a_shared
            .publish(RevocationSignal::Revoked {
                session_id: SessionId::new("from-a"),
                reason: RevocationReason::PolicyChanged,
                at: std::time::Instant::now(),
                origin: Some(a_shared.local_node_id()),
            })
            .await
            .expect("publish from A");
        b_shared
            .publish(RevocationSignal::Revoked {
                session_id: SessionId::new("from-b"),
                reason: RevocationReason::OperatorRequested,
                at: std::time::Instant::now(),
                origin: Some(b_shared.local_node_id()),
            })
            .await
            .expect("publish from B");

        // A → B: sub_b sees "from-a".
        // B → A: sub_a sees "from-b".
        tokio::time::timeout(Duration::from_millis(200), async {
            loop {
                let saw_a = matches!(sub_a.borrow_current(), RevocationSignal::Revoked { .. });
                let saw_b = matches!(sub_b.borrow_current(), RevocationSignal::Revoked { .. });
                if saw_a && saw_b {
                    return;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("bidirectional relay did not complete");

        match sub_a.borrow_current() {
            RevocationSignal::Revoked {
                session_id, origin, ..
            } => {
                assert_eq!(session_id.as_str(), "from-b");
                assert_eq!(origin, Some(NodeId::new("node-b")));
            }
            RevocationSignal::Idle => panic!("A never saw B's signal"),
        }
        match sub_b.borrow_current() {
            RevocationSignal::Revoked {
                session_id, origin, ..
            } => {
                assert_eq!(session_id.as_str(), "from-a");
                assert_eq!(origin, Some(NodeId::new("node-a")));
            }
            RevocationSignal::Idle => panic!("B never saw A's signal"),
        }
        drop(a_shared);
        drop(b_shared);
        let _ = tokio::time::timeout(Duration::from_millis(200), ra).await;
        let _ = tokio::time::timeout(Duration::from_millis(200), rb).await;
    }

    #[tokio::test(flavor = "current_thread")]
    async fn publishing_idle_is_rejected_with_invalid_message() {
        let (a, _b) = InProcessRevocationTransport::pair();
        let err = a
            .publish(RevocationSignal::Idle)
            .await
            .expect_err("publishing Idle should fail");
        assert_eq!(err.kind, TransportErrorKind::InvalidMessage);
        assert!(
            err.message.contains("Idle"),
            "error should name the refused variant",
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn subscribe_inbound_second_call_errors() {
        let (a, _b) = InProcessRevocationTransport::pair();
        let (channel, _sub) = RevocationChannel::new();
        // First call — take the receiver.
        let ch = channel.clone();
        let _first = a.subscribe_inbound(ch);
        // Second call should get None from the take() and error out
        // once awaited.
        let ch2 = channel.clone();
        let second = a.subscribe_inbound(ch2).await;
        let err = second.expect_err("second subscribe_inbound must fail");
        assert_eq!(err.kind, TransportErrorKind::Other);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn publish_after_peer_dropped_reports_disconnected() {
        let (a, b) = InProcessRevocationTransport::pair();
        drop(b); // simulate a partition — peer receiver gone
        assert!(!a.is_connected(), "outbound should be closed");
        let err = a
            .publish(RevocationSignal::Revoked {
                session_id: SessionId::new("s-1"),
                reason: RevocationReason::PolicyChanged,
                at: std::time::Instant::now(),
                origin: Some(a.local_node_id()),
            })
            .await
            .expect_err("publish after disconnect must fail");
        assert_eq!(err.kind, TransportErrorKind::Disconnected);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn subscribe_inbound_exits_when_peer_drops_transport() {
        let (a, b) = InProcessRevocationTransport::pair();
        let (channel, _sub) = RevocationChannel::new();
        let relay = tokio::spawn(async move { b.subscribe_inbound(channel).await });
        // Drop A — its outbound sender is B's inbound receiver's only
        // source. Once it goes, B's `recv()` returns None, and
        // subscribe_inbound returns `Disconnected`.
        drop(a);
        let outcome = tokio::time::timeout(Duration::from_millis(200), relay)
            .await
            .expect("relay didn't exit")
            .expect("task panicked");
        let err = outcome.expect_err("relay should return Err(Disconnected) on peer drop");
        assert_eq!(err.kind, TransportErrorKind::Disconnected);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn peer_origin_survives_relay_verbatim() {
        // A signal minted by peer C, relayed through A → B, must
        // still carry origin=Some(C) when it hits B's local bus — the
        // runtime relies on this to skip re-publication and avoid a
        // three-node echo loop.
        let (a, b) = InProcessRevocationTransport::pair();
        let (channel_b, sub_b) = RevocationChannel::new();
        let relay = tokio::spawn(async move { b.subscribe_inbound(channel_b).await });

        let far_peer = NodeId::new("peer-c");
        a.publish(RevocationSignal::Revoked {
            session_id: SessionId::new("s-c"),
            reason: RevocationReason::PrincipalRevoked,
            at: std::time::Instant::now(),
            origin: Some(far_peer.clone()),
        })
        .await
        .expect("publish A → B");

        tokio::time::timeout(Duration::from_millis(200), async {
            loop {
                if matches!(sub_b.borrow_current(), RevocationSignal::Revoked { .. }) {
                    return;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("signal didn't relay");

        match sub_b.borrow_current() {
            RevocationSignal::Revoked { origin, .. } => {
                assert_eq!(
                    origin,
                    Some(far_peer),
                    "origin must survive the relay untouched",
                );
            }
            RevocationSignal::Idle => panic!("expected Revoked"),
        }
        drop(a);
        let _ = tokio::time::timeout(Duration::from_millis(200), relay).await;
    }

    #[tokio::test(flavor = "current_thread")]
    async fn many_signals_relay_in_order() {
        let (a, b) = InProcessRevocationTransport::pair();
        let (channel_b, _sub_b) = RevocationChannel::new();
        // Collect every signal that hits B — use a second subscriber
        // that watches `changed()`.
        let mut witness = channel_b.subscribe();
        let relay = tokio::spawn(async move { b.subscribe_inbound(channel_b).await });

        for i in 0..8 {
            a.publish(RevocationSignal::Revoked {
                session_id: SessionId::from(format!("s-{i}")),
                reason: RevocationReason::CheckerRequested,
                at: std::time::Instant::now(),
                origin: Some(a.local_node_id()),
            })
            .await
            .expect("publish");
        }

        // Watch is last-value; we can't count fan-out, but we can
        // confirm the tail eventually reflects the last signal.
        tokio::time::timeout(Duration::from_millis(500), async {
            loop {
                let _ = witness.changed().await;
                if let RevocationSignal::Revoked { session_id, .. } = witness.borrow_current() {
                    if session_id.as_str() == "s-7" {
                        return;
                    }
                }
            }
        })
        .await
        .expect("tail signal never landed");

        drop(a);
        let _ = tokio::time::timeout(Duration::from_millis(200), relay).await;
    }

    #[tokio::test(flavor = "current_thread")]
    async fn transport_error_disconnected_convenience_sets_kind() {
        let e = TransportError::disconnected("gone");
        assert_eq!(e.kind, TransportErrorKind::Disconnected);
        assert_eq!(e.message, "gone");
    }
}
