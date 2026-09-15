//! FC-0030 human-contact vocabulary + [`ContactEndpoint`] trait.
//!
//! Normative references:
//!
//! * FC-0030 §2.1 — delivery is not authorization. A
//!   [`DeliveryReceipt`] means the challenge was accepted by a
//!   transport, NOT that the human has responded. The
//!   authorization request stays [`fc_authz_request::RequestState::Waiting`]
//!   until an authenticated response arrives on the FC-0030 §4.2
//!   response channel.
//! * FC-0030 §4.1 — the `human-contact` WIT surface this crate
//!   mirrors in Rust. Every adapter (`fc-contact-adapter-*`) impls
//!   [`ContactEndpoint`]; `fc-delivery-strategy` dispatches over
//!   `dyn ContactEndpoint`.
//! * FC-0030 §8.1 — notification payload constraints. The
//!   [`Challenge`] shape here carries only what the section permits
//!   (request id, action class, expiry, prompt); response
//!   capabilities and secret tokens are deliberately absent. A
//!   delivery adapter that fabricates additional payload fields
//!   violates the security model.
//!
//! # Why the trait is sync-signature-with-boxed-future
//!
//! An `async fn` in a trait requires either an `async_trait` proc
//! macro (extra dep, dyn-compat gymnastics) or Rust's native
//! async-fn-in-trait (stable but not object-safe without
//! `#[async_trait]` polyfills). The Pin/Box return sidesteps both
//! and stays object-safe under `dyn ContactEndpoint`, which is what
//! `fc-delivery-strategy` needs to hold a heterogeneous vec of
//! adapters. Every adapter constructs its future the same way:
//!
//! ```rust,ignore
//! fn deliver<'a>(&'a self, challenge: &'a Challenge)
//!     -> Pin<Box<dyn Future<Output = Result<DeliveryReceipt, DeliveryError>> + Send + 'a>>
//! {
//!     Box::pin(async move { /* actual work */ })
//! }
//! ```

use std::future::Future;
use std::pin::Pin;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use fc_authz_request::RequestId;

/// FC-0030 §4.2 — stable identifier for a challenge. The
/// challenge id ties the response channel (§4.2 `respond(response)`)
/// to the durable authorization request created by
/// [`fc_authz_manager::AuthorizationRequestManager::authorize`].
///
/// String newtype rather than a struct-of-parts so a store can pick
/// its own id scheme (monotonic counter, ULID, UUIDv7). FC-0030
/// intentionally does not pin the format — the id is opaque to the
/// transport.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ChallengeId(pub String);

impl ChallengeId {
    /// Construct from any string-like value.
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    /// The underlying id string.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for ChallengeId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// FC-0030 §8.1 — the sanitized payload a delivery adapter receives.
///
/// The security model forbids embedding secrets or response
/// capabilities in a notification, so this struct carries only what
/// §8.1 permits: a stable challenge id, the enclosing request id (so
/// a delivery adapter can render "Request FC-913" alongside its
/// notification), a short action-class label, an expiry timestamp
/// so the adapter can refuse-or-warn on already-expired challenges,
/// and an optional human-readable prompt string.
///
/// Adapters MUST NOT fabricate additional fields. Adding a bearer
/// token / one-shot cap / signed URL to the notification defeats the
/// design's payoff: a compromised notification transport must not
/// grant authorization authority (FC-0030 §8.3).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Challenge {
    /// Stable challenge id — the caller uses this to
    /// `human-response.get-challenge(id)` and later `respond`.
    pub id: ChallengeId,
    /// The durable authorization request this challenge belongs to.
    /// Present in the notification so a human can correlate multiple
    /// pending challenges without a round-trip to the UI.
    pub request_id: RequestId,
    /// Short action-class label the notification renders as the top
    /// line ("Create external pull request", "Deploy to production",
    /// ...). Free-form to keep the vocabulary open.
    pub action_class: String,
    /// Optional human-readable prompt. UI hint the adapter may
    /// choose to include; nothing in FortuneCookie parses this.
    pub prompt: Option<String>,
    /// POSIX epoch seconds at which the challenge stops accepting
    /// responses. An adapter with an offline delivery queue can use
    /// this to drop stale sends before spamming a human with a
    /// challenge that has already timed out.
    pub expires_at: i64,
}

/// FC-0030 §4.2 — an authenticated response the human submits back
/// through `fc-human-response::HumanResponseService::respond`.
///
/// The response carries a nonce so replays are visible at the
/// persistence layer (FC-0030 §8.5). MVP's `MemoryAuthorizationStore`
/// already single-shots requirement satisfaction (per FC-0029 §46);
/// the nonce is retained here so a future Continuity-backed store can
/// keep the invariant across restart without adding a new field.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Response {
    /// Which challenge this response satisfies.
    pub challenge_id: ChallengeId,
    /// Per-response nonce (opaque bytes). The response endpoint uses
    /// this in combination with `challenge_id` to detect replays; the
    /// value shape is a caller detail (random 128-bit is the norm).
    pub nonce: Vec<u8>,
    /// The typed values the human supplied. MVP restricts this to
    /// [`SatisfiedValue`](fc_authz_request::SatisfiedValue) shapes so
    /// the manager can hand them straight to
    /// [`fc_authz_manager::AuthorizationRequestManager::submit_fact`]
    /// without a bespoke conversion. Future phases will layer a
    /// typed-field schema (FC-0029 §19) on top; the wire shape stays
    /// additive.
    pub values: Vec<ResponseField>,
}

/// A single `(key, value)` pair inside a [`Response`]. The `key`
/// matches the requirement's `attribute` field the challenge asked
/// about (e.g. `human.confirmed`); the `value` is a
/// [`SatisfiedValue`](fc_authz_request::SatisfiedValue) that
/// resolver plumbing lifts into the request's requirement slot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResponseField {
    /// Requirement attribute name.
    pub key: String,
    /// Value the human supplied.
    pub value: fc_authz_request::SatisfiedValue,
}

/// FC-0030 §4.1 — receipt returned to the delivery caller on a
/// successful hand-off to a transport.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeliveryReceipt {
    /// Transport-assigned identifier for correlation (opaque to
    /// FortuneCookie). WebPush uses its RFC 8030 subscription id,
    /// Slack uses the API's message ts, CLI adapters can generate a
    /// nonce.
    pub delivery_id: String,
    /// POSIX epoch seconds the transport reports as the moment the
    /// notification was accepted for delivery. May be earlier than
    /// the moment the human actually sees it.
    pub delivered_at: i64,
}

/// FC-0030 §4.1 — the failure taxonomy every adapter surfaces.
///
/// Kept as an enum rather than a boxed `dyn Error` so the delivery
/// strategy can pattern-match on the variant when deciding
/// escalation (unreachable → try next endpoint; rejected → do not
/// retry against the same endpoint; malformed → bug in the caller).
#[derive(Clone, Debug, Error, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "detail", rename_all = "kebab-case")]
pub enum DeliveryError {
    /// Endpoint could not be reached (network partition, offline
    /// device, transport-service outage). Retryable — the strategy
    /// may escalate to the next endpoint in the principal's list.
    #[error("endpoint unreachable: {0}")]
    Unreachable(String),
    /// Endpoint refused the delivery for policy reasons
    /// (rate-limited, user-blocked, quiet-hours). Not retryable
    /// against the same endpoint without operator intervention.
    #[error("endpoint rejected delivery: {0}")]
    Rejected(String),
    /// Endpoint refused the payload (unsupported challenge class,
    /// oversized prompt). Bug in the caller — the strategy MUST NOT
    /// retry, since the same payload will fail identically.
    #[error("malformed delivery payload: {0}")]
    Malformed(String),
}

/// Convenience alias for the boxed future adapters return.
///
/// Every impl produces a `Pin<Box<dyn Future<Output = ...> + Send + 'a>>`;
/// the alias keeps the impl signatures readable without a `where`
/// clause on every method.
pub type DeliveryFuture<'a> =
    Pin<Box<dyn Future<Output = Result<DeliveryReceipt, DeliveryError>> + Send + 'a>>;

/// FC-0030 §4.1 — the trait every delivery adapter implements.
///
/// The `deliver` return is a boxed future rather than an `async fn`
/// so the trait stays object-safe under `dyn ContactEndpoint`. See
/// the crate-level docs for the rationale.
pub trait ContactEndpoint: Send + Sync {
    /// Stable transport identifier the registry keys on ("wasmos",
    /// "webpush", "cli", "email", "slack"). Used by the delivery
    /// strategy to pick an escalation order and by observability to
    /// tag delivery attempts.
    fn transport_id(&self) -> &str;

    /// Optional caller-facing label ("MBP", "phone"). Defaults to the
    /// transport id; adapters override when a principal has multiple
    /// endpoints on the same transport.
    fn label(&self) -> &str {
        self.transport_id()
    }

    /// Deliver `challenge`. Returns a receipt on successful
    /// hand-off, a [`DeliveryError`] otherwise. `Ok` explicitly does
    /// NOT mean the human has seen or responded to the challenge —
    /// see FC-0030 §2.1.
    fn deliver<'a>(&'a self, challenge: &'a Challenge) -> DeliveryFuture<'a>;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    struct StubEndpoint {
        sink: Arc<Mutex<Vec<Challenge>>>,
    }

    impl ContactEndpoint for StubEndpoint {
        fn transport_id(&self) -> &str {
            "stub"
        }
        fn deliver<'a>(&'a self, challenge: &'a Challenge) -> DeliveryFuture<'a> {
            let sink = Arc::clone(&self.sink);
            let challenge = challenge.clone();
            Box::pin(async move {
                sink.lock().unwrap().push(challenge);
                Ok(DeliveryReceipt {
                    delivery_id: "stub-1".into(),
                    delivered_at: 100,
                })
            })
        }
    }

    fn sample_challenge() -> Challenge {
        Challenge {
            id: ChallengeId::new("HC-1"),
            request_id: RequestId::new("FC-1"),
            action_class: "test.confirm".into(),
            prompt: Some("please confirm".into()),
            expires_at: 200,
        }
    }

    fn block_on<F: Future>(f: F) -> F::Output {
        // Minimal single-thread executor — the trait is executor-
        // agnostic, so tests are too. Avoids pulling tokio into a
        // vocabulary crate.
        use std::sync::Arc;
        use std::task::{Context, Poll, Wake, Waker};
        struct Noop;
        impl Wake for Noop {
            fn wake(self: Arc<Self>) {}
        }
        let waker = Waker::from(Arc::new(Noop));
        let mut cx = Context::from_waker(&waker);
        let mut f = Box::pin(f);
        loop {
            if let Poll::Ready(v) = f.as_mut().poll(&mut cx) {
                return v;
            }
        }
    }

    #[test]
    fn deliver_hands_off_and_returns_receipt() {
        let sink = Arc::new(Mutex::new(Vec::new()));
        let endpoint = StubEndpoint {
            sink: Arc::clone(&sink),
        };
        let challenge = sample_challenge();
        let receipt = block_on(endpoint.deliver(&challenge)).expect("delivery ok");
        assert_eq!(receipt.delivery_id, "stub-1");
        assert_eq!(sink.lock().unwrap().len(), 1);
    }

    #[test]
    fn delivery_error_round_trips_through_json() {
        // Serde tag stability — every variant should round-trip so a
        // future audit-sink can persist the error verbatim.
        for e in [
            DeliveryError::Unreachable("timeout".into()),
            DeliveryError::Rejected("quiet hours".into()),
            DeliveryError::Malformed("oversize".into()),
        ] {
            let bytes = serde_json::to_vec(&e).unwrap();
            let back: DeliveryError = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(e, back);
        }
    }

    #[test]
    fn challenge_and_response_round_trip_through_json() {
        let c = sample_challenge();
        let bytes = serde_json::to_vec(&c).unwrap();
        let back: Challenge = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(c, back);

        let r = Response {
            challenge_id: ChallengeId::new("HC-1"),
            nonce: vec![0xab, 0xcd],
            values: vec![ResponseField {
                key: "human.confirmed".into(),
                value: fc_authz_request::SatisfiedValue::Boolean(true),
            }],
        };
        let bytes = serde_json::to_vec(&r).unwrap();
        let back: Response = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(r, back);
    }
}
