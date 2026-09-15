//! FC-0030 WasmOS-session ContactEndpoint adapter.
//!
//! Normative references:
//!
//! * FC-0030 §7.1 — `fc-contact-adapter-wasmos`. In a WasmOS
//!   deployment this ships with the WasmOS distribution and pushes
//!   through the WasmOS transport layer to a live user session. In
//!   this MVP the transport is stubbed with an in-memory sink so
//!   the FC-0030 acceptance flow can be validated in-tree without
//!   dragging the WasmOS session/transport plumbing into the
//!   FortuneCookie build graph.
//! * FC-0030 §8.1 — the emitted [`WasmosPushNotification`] carries
//!   only the sanitized field set. No response capability, no
//!   challenge body — a compromised WasmOS transport must not be
//!   able to grant authorization authority (§8.3).
//! * FC-0030 §2.1 — `Ok(DeliveryReceipt)` here means "the push
//!   landed in the sink" (or, in production, "the WasmOS transport
//!   accepted the push for the target session"). It never means the
//!   human has responded.
//!
//! # Production shape
//!
//! A production adapter replaces [`WasmosTransport::Sink`] with a
//! `Session { push_client: WasmosPushClient }` variant that wraps
//! the WasmOS SDK's session-push RPC. The trait boundary and payload
//! shape stay identical, so the swap is local to this crate.

use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use fc_authz_request::RequestId;
use fc_human_contact::{
    Challenge, ChallengeId, ContactEndpoint, DeliveryError, DeliveryFuture, DeliveryReceipt,
};

/// A single sanitized push captured by [`WasmosContactEndpoint`].
///
/// Field list is exhaustive so a security review can grep-verify no
/// secret snuck in via a struct-update.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WasmosPushNotification {
    /// Challenge id — used by the WasmOS client to open the
    /// FortuneCookie response UI at the right challenge.
    pub challenge_id: ChallengeId,
    /// Enclosing request id — lets a client render a queue view
    /// without a round-trip.
    pub request_id: RequestId,
    /// Short action-class label. Rendered as the push title.
    pub action_class: String,
    /// Delivery timestamp (POSIX epoch seconds).
    pub delivered_at: i64,
    /// WasmOS session id the push targets. Opaque to FortuneCookie.
    pub session_id: String,
}

/// Where a [`WasmosContactEndpoint`] sends its payload.
///
/// `Sink` is used in tests; `Session` is a marker for a future
/// integration that wraps the real WasmOS push API without pulling
/// the SDK into this build graph.
#[derive(Clone)]
pub enum WasmosTransport {
    /// In-memory sink — captures every push for test inspection.
    Sink(Arc<Mutex<Vec<WasmosPushNotification>>>),
    /// Marker for a real WasmOS session push. Carries the session
    /// URL/handle a production adapter would dial. The MVP does not
    /// dial anything — attempting to deliver via this variant
    /// returns [`DeliveryError::Unreachable`] with an explanatory
    /// message so a caller can spot the config mismatch.
    Session { session_url: String },
}

/// FC-0030 §7.1 WasmOS adapter. Delivers a sanitized push per §8.1.
pub struct WasmosContactEndpoint {
    session_id: String,
    transport: WasmosTransport,
    label: String,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
}

impl WasmosContactEndpoint {
    /// Build an adapter targeting `session_id` with the given
    /// transport and caller-facing label. Uses a static clock (0);
    /// tests that care about ordering use [`Self::with_clock`].
    pub fn new(
        session_id: impl Into<String>,
        transport: WasmosTransport,
        label: impl Into<String>,
    ) -> Self {
        Self {
            session_id: session_id.into(),
            transport,
            label: label.into(),
            now: Arc::new(|| 0),
        }
    }

    /// Same as [`Self::new`] with an injectable clock.
    pub fn with_clock(
        session_id: impl Into<String>,
        transport: WasmosTransport,
        label: impl Into<String>,
        now: Arc<dyn Fn() -> i64 + Send + Sync>,
    ) -> Self {
        Self {
            session_id: session_id.into(),
            transport,
            label: label.into(),
            now,
        }
    }
}

impl ContactEndpoint for WasmosContactEndpoint {
    fn transport_id(&self) -> &str {
        "wasmos"
    }

    fn label(&self) -> &str {
        &self.label
    }

    fn deliver<'a>(&'a self, challenge: &'a Challenge) -> DeliveryFuture<'a> {
        let transport = self.transport.clone();
        let session_id = self.session_id.clone();
        let now = Arc::clone(&self.now);
        let challenge = challenge.clone();
        Box::pin(async move {
            let delivered_at = (now)();
            // §4.1: refuse challenges whose expiry has already
            // passed — surface as `Rejected` (transport-side policy
            // decision, not a caller bug) so escalation stops.
            if challenge.expires_at > 0 && delivered_at > challenge.expires_at {
                return Err(DeliveryError::Rejected(format!(
                    "challenge {} expired at {} (now {})",
                    challenge.id, challenge.expires_at, delivered_at
                )));
            }
            let notification = WasmosPushNotification {
                challenge_id: challenge.id.clone(),
                request_id: challenge.request_id.clone(),
                action_class: challenge.action_class.clone(),
                delivered_at,
                session_id: session_id.clone(),
            };
            match transport {
                WasmosTransport::Sink(sink) => {
                    sink.lock()
                        .expect("WasmosContactEndpoint sink poisoned")
                        .push(notification);
                    Ok(DeliveryReceipt {
                        delivery_id: format!("wasmos-{}-{}", challenge.id, delivered_at),
                        delivered_at,
                    })
                }
                WasmosTransport::Session { session_url } => {
                    Err(DeliveryError::Unreachable(format!(
                        "wasmos session push not wired in this build (target: {session_url})"
                    )))
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::Future;
    use std::pin::Pin;
    use std::sync::atomic::{AtomicI64, Ordering};

    fn block_on<F: Future>(f: F) -> F::Output {
        use std::sync::Arc;
        use std::task::{Context, Poll, Wake, Waker};
        struct Noop;
        impl Wake for Noop {
            fn wake(self: Arc<Self>) {}
        }
        let waker = Waker::from(Arc::new(Noop));
        let mut cx = Context::from_waker(&waker);
        let mut f = Pin::from(Box::new(f));
        loop {
            if let Poll::Ready(v) = f.as_mut().poll(&mut cx) {
                return v;
            }
        }
    }

    fn sample_challenge() -> Challenge {
        Challenge {
            id: ChallengeId::new("HC-1"),
            request_id: RequestId::new("FC-1"),
            action_class: "test.confirm".into(),
            prompt: Some("SECRET-PROMPT-DO-NOT-LEAK".into()),
            expires_at: 100,
        }
    }

    #[test]
    fn deliver_pushes_sanitized_notification_to_sink() {
        let sink = Arc::new(Mutex::new(Vec::new()));
        let endpoint = WasmosContactEndpoint::new(
            "sess-42",
            WasmosTransport::Sink(Arc::clone(&sink)),
            "MBP",
        );
        let receipt = block_on(endpoint.deliver(&sample_challenge())).expect("push ok");
        assert!(receipt.delivery_id.starts_with("wasmos-HC-1-"));
        let captured = sink.lock().unwrap();
        assert_eq!(captured.len(), 1);
        let n = &captured[0];
        assert_eq!(n.challenge_id, ChallengeId::new("HC-1"));
        assert_eq!(n.request_id, RequestId::new("FC-1"));
        assert_eq!(n.session_id, "sess-42");
        // §8.1 sanity: no prompt leak in the serialized push.
        let json = serde_json::to_string(n).unwrap();
        assert!(!json.contains("SECRET-PROMPT-DO-NOT-LEAK"));
    }

    #[test]
    fn expired_challenge_rejected() {
        let sink = Arc::new(Mutex::new(Vec::new()));
        let clock = Arc::new(AtomicI64::new(1_000));
        let now: Arc<dyn Fn() -> i64 + Send + Sync> =
            Arc::new(move || clock.load(Ordering::SeqCst));
        let endpoint = WasmosContactEndpoint::with_clock(
            "sess",
            WasmosTransport::Sink(Arc::clone(&sink)),
            "MBP",
            now,
        );
        let mut expired = sample_challenge();
        expired.expires_at = 100;
        let err = block_on(endpoint.deliver(&expired)).unwrap_err();
        assert!(matches!(err, DeliveryError::Rejected(_)));
        assert_eq!(sink.lock().unwrap().len(), 0);
    }

    #[test]
    fn session_variant_is_marker_only_in_mvp() {
        let endpoint = WasmosContactEndpoint::new(
            "sess",
            WasmosTransport::Session {
                session_url: "wasmos://example/session/42".into(),
            },
            "MBP",
        );
        let err = block_on(endpoint.deliver(&sample_challenge())).unwrap_err();
        match err {
            DeliveryError::Unreachable(msg) => {
                assert!(msg.contains("wasmos://example/session/42"));
            }
            other => panic!("expected Unreachable, got {other:?}"),
        }
    }
}
