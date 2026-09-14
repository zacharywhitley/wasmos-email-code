//! Grant revocation channel — [D-013](../../../../docs/decisions.md#d-013)
//! §Follows-from "Revocation channel" shipped.
//!
//! D-013 shipped the mount-time capability check as a two-party
//! contract: a `CapabilityChecker` issues a `CapabilityGrant`, and the
//! runtime enforces the grant's `expires_at` / `projection_scope` at
//! every subsequent authorised operation. The one dispatch path the
//! decision explicitly left out was **early revocation** — the checker
//! (or an operator, or an auth-side principal expiry, or a policy
//! change) telling the runtime "stop honouring the grant *now*, don't
//! wait for `expires_at`". D-013's Follows-from bullet sketched the
//! shape: "a `tokio::sync::watch` the actor can pop into its `select!`,
//! alongside the existing `fault_notify`." This module is that channel.
//!
//! ## Shape
//!
//! One `RevocationChannel` per `UiRuntime`. Every session actor gets a
//! `RevocationSubscriber` clone at spawn time and races it in the same
//! `select!` that already observes `fault_notify` and inbound commands.
//! A publisher (a checker, an operator handler, an auth-side callback)
//! calls [`RevocationChannel::revoke`] with a [`SessionId`] and a
//! structured [`RevocationReason`]; the actor whose id matches tears
//! down; every other actor sees the signal, fails the id check, and
//! ignores it.
//!
//! ## Why `watch` and not `mpsc`
//!
//! `watch` preserves the LATEST value forever. A subscriber that
//! reconnects after a revocation still learns of it via the stored
//! value on its first `borrow()`. `mpsc` would drop old events on the
//! floor once every consumer read them, which loses the "reconnect
//! sees the outstanding revocation" property. The trade-off is that a
//! second revocation for the same session id overwrites the first in
//! the stored slot — that's fine because the actor's tear-down is
//! idempotent (see [`RevocationChannel::revoke`] docs).
//!
//! ## Broadcast, not multi-cast
//!
//! One channel; every actor subscribes; each actor filters by
//! [`SessionId`]. A per-actor channel would need the publisher to know
//! every actor's inbound handle — the whole point of the broadcast is
//! that the publisher only knows the session-id.
//!
//! ## Cross-node: the seam, not the network
//!
//! `watch` is single-process. Cross-node revocation is a Phase-5+
//! story that composes on top of this via a WasmOS-side broadcast
//! overlay (a distributed sink that fans out into every node's local
//! [`RevocationChannel`]).
//!
//! What DOES live in this crate today is the transport-agnostic seam a
//! future overlay implements — [`crate::transport::RevocationTransport`]
//! plus an in-process reference implementation
//! ([`crate::transport::InProcessRevocationTransport`]) for tests and
//! as a template. No `zenoh`, no `tokio::net`, no `hyper` dep is
//! introduced by the seam; a real broadcast overlay is cross-repo. See
//! that module's docs and D-013 §Follows-from for the wiring.
//!
//! Every [`RevocationSignal::Revoked`] carries an
//! [`origin: Option<NodeId>`](RevocationSignal::Revoked::origin) that
//! records whether the signal was minted locally (`None`) or arrived
//! from a peer via a transport (`Some(peer_node_id)`). That field is
//! the loop-detection guard the runtime uses to avoid re-publishing a
//! peer-originated signal back onto the network — the local bus stays
//! authoritative, and every session actor filters by [`SessionId`]
//! regardless of `origin`.

use std::fmt;
use std::sync::Arc;
use std::time::Instant;

use tokio::sync::watch;

/// Identity of a session actor.
///
/// Under the current runtime the session id IS the `view-id` the guest
/// returns from its `metadata` call. A dedicated newtype is preferred
/// for the revocation surface so callers cannot accidentally pass any
/// old string as an actor identity — and so a future landing that
/// separates session-id from view-id (e.g. multi-view sessions) has
/// somewhere to grow.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SessionId(Arc<str>);

impl SessionId {
    /// Construct from any string-like source. Interned into an
    /// `Arc<str>` so clones (which happen every time the id is stamped
    /// onto a `RevocationSignal` or an audit event) are cheap.
    #[must_use]
    pub fn new(id: impl Into<Arc<str>>) -> Self {
        Self(id.into())
    }

    /// Borrow as a `&str` — for logging, audit records, and equality
    /// against string-shaped ids that haven't been converted yet.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for SessionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<String> for SessionId {
    fn from(s: String) -> Self {
        Self(Arc::from(s))
    }
}

impl From<&str> for SessionId {
    fn from(s: &str) -> Self {
        Self(Arc::from(s))
    }
}

impl AsRef<str> for SessionId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

/// Identity of a node participating in a cross-node revocation
/// overlay.
///
/// Interned into an `Arc<str>` for the same reason [`SessionId`] is:
/// clones are cheap, and the value is stamped onto every
/// peer-originated [`RevocationSignal::Revoked`] to power the loop-
/// detection guard described in the module docs.
///
/// The value is otherwise opaque — the runtime treats it as an equality
/// token, not a routable address. A production transport picks a
/// stable per-node identifier (hostname, k8s pod name, a random UUID
/// minted at process start) and hands it to the runtime through
/// [`crate::transport::RevocationTransport::local_node_id`].
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct NodeId(Arc<str>);

impl NodeId {
    /// Construct from any string-like source.
    #[must_use]
    pub fn new(id: impl Into<Arc<str>>) -> Self {
        Self(id.into())
    }

    /// Borrow as a `&str`.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for NodeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<String> for NodeId {
    fn from(s: String) -> Self {
        Self(Arc::from(s))
    }
}

impl From<&str> for NodeId {
    fn from(s: &str) -> Self {
        Self(Arc::from(s))
    }
}

impl AsRef<str> for NodeId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

/// Why a grant is being revoked.
///
/// Structured — not a bare string — so audit consumers can categorise
/// without pattern-matching on human text. Every variant maps to a
/// stable tag string via [`RevocationReason::tag`]. The `Display` impl
/// yields the caller-facing message the runtime wraps into the
/// synthetic rejected-command result and the `RevocationExecuted`
/// audit event.
///
/// Extend rather than reusing `Other(...)` when a new refusal path
/// deserves its own audit surface.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RevocationReason {
    /// The `CapabilityChecker` itself asked for the grant to be revoked
    /// (e.g. a background token-refresh check that saw the caller lost
    /// authority).
    CheckerRequested,
    /// An out-of-band operator action (support console, admin CLI)
    /// requested the revocation.
    OperatorRequested,
    /// The auth-side principal was invalidated (logout, session expiry
    /// on the identity provider side, hardware key revocation).
    PrincipalRevoked,
    /// The policy under which the grant was originally issued no
    /// longer permits it (policy edit, feature-flag flip).
    PolicyChanged,
    /// Escape hatch. Prefer a specific variant when one exists —
    /// audit consumers cannot filter this beyond string-matching.
    Other(String),
}

impl RevocationReason {
    /// Stable tag string. Meant for structured audit sinks that want
    /// to filter on a short identifier without matching every arm.
    #[must_use]
    pub fn tag(&self) -> &'static str {
        match self {
            Self::CheckerRequested => "checker-requested",
            Self::OperatorRequested => "operator-requested",
            Self::PrincipalRevoked => "principal-revoked",
            Self::PolicyChanged => "policy-changed",
            Self::Other(_) => "other",
        }
    }

    /// Render as the human-readable message the runtime hands to any
    /// in-flight command's synthetic `Rejected` result and the
    /// caller-visible detach reason.
    #[must_use]
    pub fn to_denial(&self) -> String {
        format!("authority revoked: {self}")
    }
}

impl fmt::Display for RevocationReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::CheckerRequested => f.write_str("checker requested revocation"),
            Self::OperatorRequested => f.write_str("operator requested revocation"),
            Self::PrincipalRevoked => f.write_str("principal revoked"),
            Self::PolicyChanged => f.write_str("policy changed"),
            Self::Other(msg) => write!(f, "{msg}"),
        }
    }
}

/// One value published on the revocation channel.
///
/// `Idle` is the initial value stored in a fresh channel and is what
/// an actor observes if it subscribes before any revocation has ever
/// been published. Actors MUST NOT tear down on `Idle`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RevocationSignal {
    /// No outstanding revocation. Stored as the initial value; a
    /// subscriber that has never seen a revocation event sees this on
    /// its first `borrow()`.
    Idle,
    /// A revocation of a specific session id. Every actor observes
    /// the same event; only the actor whose `session_id()` matches
    /// tears down.
    Revoked {
        /// The session actor being revoked.
        session_id: SessionId,
        /// Why. Categorised so audit sinks can bucket.
        reason: RevocationReason,
        /// Wall-clock instant the publisher stamped when calling
        /// [`RevocationChannel::revoke`]. The actor records this in
        /// the eventual `RevocationExecuted` audit event so the
        /// publish → observe latency is inspectable after the fact.
        at: Instant,
        /// Where the signal came from — `None` when the signal was
        /// minted locally (a call to
        /// [`RevocationChannel::revoke`]/[`crate::RevocationChannel::revoke`]);
        /// `Some(peer_node_id)` when it arrived from a peer via a
        /// [`crate::transport::RevocationTransport`]. The runtime's
        /// transport plumbing consults this field to decide whether
        /// to re-publish the signal to peers — a peer-originated
        /// signal is NOT re-published, otherwise two nodes would echo
        /// each other forever on a shared bus. See the module docs.
        origin: Option<NodeId>,
    },
}

/// Broadcast channel that observes revocations of active grants.
///
/// Cheap to clone (holds an `Arc<Sender>`). A `UiRuntime` typically
/// keeps one instance internally and hands out clones to callers that
/// need to publish revocations.
#[derive(Clone)]
pub struct RevocationChannel {
    tx: Arc<watch::Sender<RevocationSignal>>,
}

/// Subscriber handle a session actor pops into its `select!`.
///
/// Thin newtype around `watch::Receiver<RevocationSignal>` — the
/// wrapper exists so the type name reads sensibly in the actor's
/// signature and so a future landing that adds behaviour (e.g. a
/// helper that awaits only `Revoked` values) can grow on it without
/// churning the public surface.
#[derive(Debug)]
pub struct RevocationSubscriber(watch::Receiver<RevocationSignal>);

impl RevocationSubscriber {
    /// Await the next `changed()` notification. Returns `Err` when
    /// every `RevocationChannel` clone has been dropped — the actor
    /// treats that as "no more revocations will ever fire" and falls
    /// back to its other `select!` arms.
    pub async fn changed(&mut self) -> Result<(), watch::error::RecvError> {
        self.0.changed().await
    }

    /// Snapshot the current stored signal. Cheap — cloned out of the
    /// watch's read guard, which the enum's `Clone` impl makes trivial.
    #[must_use]
    pub fn borrow_current(&self) -> RevocationSignal {
        self.0.borrow().clone()
    }

    /// Escape hatch for consumers that want the raw `watch::Receiver`
    /// (e.g. to pass into a helper that expects the tokio type
    /// directly). Prefer the wrapper's methods when they suffice.
    #[must_use]
    pub fn into_inner(self) -> watch::Receiver<RevocationSignal> {
        self.0
    }
}

impl RevocationChannel {
    /// Construct a fresh channel + its first subscriber.
    ///
    /// The channel starts in [`RevocationSignal::Idle`]. Additional
    /// subscribers come from [`RevocationChannel::subscribe`].
    #[must_use]
    pub fn new() -> (Self, RevocationSubscriber) {
        let (tx, rx) = watch::channel(RevocationSignal::Idle);
        (Self { tx: Arc::new(tx) }, RevocationSubscriber(rx))
    }

    /// Fan out an additional subscriber. Every subscriber observes
    /// every `changed()` notification — the actor is expected to filter
    /// by [`SessionId`] and no-op on values that don't concern it.
    #[must_use]
    pub fn subscribe(&self) -> RevocationSubscriber {
        RevocationSubscriber(self.tx.subscribe())
    }

    /// Publish a revocation. Returns immediately — the actor observes
    /// the value on its own tick. Subscribers see the value on their
    /// next `changed()`; a subscriber that hasn't awaited `changed()`
    /// yet sees the value on its first `borrow_current()`.
    ///
    /// Idempotence: this always stamps the latest revocation into the
    /// watch slot. If the target actor has already torn down its
    /// subscription is gone; the send is a no-op. If the target is
    /// still alive, the actor's tear-down guards against double
    /// tear-down via its own `break` from the loop — a second
    /// revocation for the same id lands in a dead channel and fires
    /// nothing.
    ///
    /// The call is non-blocking; if synchronous "await the actor's
    /// tear-down" semantics are needed a future landing can add a
    /// `revoke_and_await()` variant, but no consumer needs that today.
    pub fn revoke(&self, session_id: SessionId, reason: RevocationReason) {
        self.revoke_with_origin(session_id, reason, None);
    }

    /// Publish a revocation with an explicit `origin`.
    ///
    /// Used by [`crate::transport::RevocationTransport`] implementations
    /// to inject a peer-originated signal onto the local bus while
    /// preserving the peer's [`NodeId`] as the origin — the runtime's
    /// transport plumbing then consults `origin` to decide whether to
    /// re-publish the signal (peer-originated: never; locally-originated:
    /// once, to every configured transport).
    ///
    /// Callers that publish LOCAL revocations should prefer
    /// [`Self::revoke`] (which stamps `origin: None`); this method is
    /// the seam for transports to reach into the local bus with a
    /// preserved provenance tag.
    pub fn revoke_with_origin(
        &self,
        session_id: SessionId,
        reason: RevocationReason,
        origin: Option<NodeId>,
    ) {
        let signal = RevocationSignal::Revoked {
            session_id,
            reason,
            at: Instant::now(),
            origin,
        };
        // `send_replace` always stores the latest value, regardless of
        // whether any subscriber is alive right now. That preserves
        // the "a subscriber that reconnects sees the outstanding
        // revocation" property spelled out in D-013's Follows-from
        // sketch — a fresh actor spawned after the publish still sees
        // the value on its first `borrow_current()` and filters by
        // session-id from there. The prior value is dropped on the
        // floor (audit sinks pull off the actor-side tear-down, not
        // this publish path).
        let _prev = self.tx.send_replace(signal);
    }

    /// Snapshot the currently-stored signal. Handy for tests and for
    /// operators that want to know "is there an outstanding
    /// revocation on this runtime". Not meant for actors — those use
    /// [`RevocationSubscriber::changed`] to be woken.
    #[must_use]
    pub fn current(&self) -> RevocationSignal {
        self.tx.borrow().clone()
    }
}

impl Default for RevocationChannel {
    /// A default-constructed channel loses its first subscriber. Use
    /// [`RevocationChannel::new`] when you also need the subscriber;
    /// this is here so `Default` composes with builders that want an
    /// optional-with-a-fallback shape.
    fn default() -> Self {
        Self::new().0
    }
}

impl fmt::Debug for RevocationChannel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RevocationChannel")
            .field("current", &self.current())
            .finish()
    }
}

// -----------------------------------------------------------------
// Unit tests — primitive behaviour only. Integration with the session
// actor lives in `crates/wasmos-ui-runtime/tests/revocation.rs`.
// -----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(flavor = "current_thread")]
    async fn fresh_channel_starts_idle() {
        let (_ch, sub) = RevocationChannel::new();
        assert_eq!(sub.borrow_current(), RevocationSignal::Idle);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn subscribe_sees_current_value() {
        let (ch, _sub) = RevocationChannel::new();
        ch.revoke(SessionId::new("s-1"), RevocationReason::CheckerRequested);
        // A subscriber joining AFTER the revoke sees the latest value.
        let sub2 = ch.subscribe();
        match sub2.borrow_current() {
            RevocationSignal::Revoked {
                session_id,
                reason,
                origin,
                ..
            } => {
                assert_eq!(session_id.as_str(), "s-1");
                assert!(matches!(reason, RevocationReason::CheckerRequested));
                assert!(
                    origin.is_none(),
                    "revoke() stamps origin=None for local publications",
                );
            }
            RevocationSignal::Idle => panic!("expected Revoked, got Idle"),
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn multiple_subscribers_all_notified() {
        let (ch, mut sub1) = RevocationChannel::new();
        let mut sub2 = ch.subscribe();
        let mut sub3 = ch.subscribe();

        ch.revoke(
            SessionId::from("session-abc"),
            RevocationReason::PrincipalRevoked,
        );

        for sub in [&mut sub1, &mut sub2, &mut sub3] {
            sub.changed().await.expect("changed");
            match sub.borrow_current() {
                RevocationSignal::Revoked {
                    session_id, reason, ..
                } => {
                    assert_eq!(session_id.as_str(), "session-abc");
                    assert!(matches!(reason, RevocationReason::PrincipalRevoked));
                }
                RevocationSignal::Idle => panic!("expected Revoked, got Idle"),
            }
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn revoke_on_channel_without_subscribers_is_silent() {
        // Drop the initial subscriber; only the channel-half survives.
        let (ch, sub) = RevocationChannel::new();
        drop(sub);
        // No panic, no error return — trace-log-only.
        ch.revoke(SessionId::new("s-x"), RevocationReason::PolicyChanged);
        // The value is still stored; a fresh subscribe sees it.
        let sub2 = ch.subscribe();
        assert!(matches!(
            sub2.borrow_current(),
            RevocationSignal::Revoked { .. }
        ));
    }

    #[test]
    fn reason_tags_are_stable() {
        assert_eq!(
            RevocationReason::CheckerRequested.tag(),
            "checker-requested"
        );
        assert_eq!(
            RevocationReason::OperatorRequested.tag(),
            "operator-requested"
        );
        assert_eq!(
            RevocationReason::PrincipalRevoked.tag(),
            "principal-revoked"
        );
        assert_eq!(RevocationReason::PolicyChanged.tag(), "policy-changed");
        assert_eq!(RevocationReason::Other("x".into()).tag(), "other");
    }

    #[test]
    fn reason_to_denial_wraps_display() {
        let r = RevocationReason::OperatorRequested;
        let d = r.to_denial();
        assert!(d.starts_with("authority revoked: "));
        assert!(d.contains("operator"));
    }

    #[test]
    fn session_id_roundtrips_str_and_string() {
        let a = SessionId::new("v-1");
        let b = SessionId::from("v-1".to_string());
        let c: SessionId = "v-1".into();
        assert_eq!(a, b);
        assert_eq!(b, c);
        assert_eq!(a.as_str(), "v-1");
        assert_eq!(format!("{a}"), "v-1");
    }

    #[test]
    fn node_id_roundtrips_str_and_string() {
        let a = NodeId::new("node-a");
        let b = NodeId::from("node-a".to_string());
        let c: NodeId = "node-a".into();
        assert_eq!(a, b);
        assert_eq!(b, c);
        assert_eq!(a.as_str(), "node-a");
        assert_eq!(format!("{a}"), "node-a");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn revoke_stamps_origin_none_for_local_publications() {
        let (ch, sub) = RevocationChannel::new();
        ch.revoke(
            SessionId::new("s-local"),
            RevocationReason::CheckerRequested,
        );
        match sub.borrow_current() {
            RevocationSignal::Revoked { origin, .. } => {
                assert!(
                    origin.is_none(),
                    "the convenience wrapper must record LOCAL as None",
                );
            }
            RevocationSignal::Idle => panic!("expected Revoked"),
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn revoke_with_origin_preserves_peer_node_id() {
        let (ch, sub) = RevocationChannel::new();
        let peer = NodeId::new("peer-42");
        ch.revoke_with_origin(
            SessionId::new("s-peer"),
            RevocationReason::PolicyChanged,
            Some(peer.clone()),
        );
        match sub.borrow_current() {
            RevocationSignal::Revoked {
                session_id, origin, ..
            } => {
                assert_eq!(session_id.as_str(), "s-peer");
                assert_eq!(
                    origin,
                    Some(peer),
                    "peer node-id must survive the round-trip verbatim",
                );
            }
            RevocationSignal::Idle => panic!("expected Revoked"),
        }
    }
}
