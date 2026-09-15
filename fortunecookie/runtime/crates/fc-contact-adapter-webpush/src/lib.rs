//! FC-0030 WebPush (RFC 8030) ContactEndpoint adapter.
//!
//! Normative references:
//!
//! * FC-0030 §7.1 — `fc-contact-adapter-webpush`. Application-server
//!   side only; the browser-side subscription (VAPID keypair,
//!   ServiceWorker registration) is out of scope. This crate takes a
//!   caller-supplied [`WebPushSubscription`] (the standard
//!   `endpoint`/`p256dh`/`auth` trio a `PushSubscription.toJSON()`
//!   emits) and delivers a sanitized payload per §8.1.
//! * FC-0030 §8.1 — the emitted [`WebPushDelivery`] carries only
//!   the sanitized field set. No response capability, no bearer
//!   token, no challenge body — a compromised push service must not
//!   be able to grant authorization authority (§8.3).
//! * FC-0030 §2.1 — `Ok(DeliveryReceipt)` means "the push was
//!   handed to the transport". It never means the human has
//!   responded.
//!
//! # Encryption deferred
//!
//! RFC 8030 §4 requires payload encryption (AES128-GCM with the
//! ECDH-derived key over p256dh + auth secret). Doing that properly
//! needs the `ece` or `web-push` crate, both of which pull
//! `openssl`/`ring` into the fortunecookie build graph. The MVP
//! sink-only variant proves the wire shape; a follow-up wraps the
//! [`WebPushTransport::Http`] variant around a real encrypt +
//! HTTP-POST pipeline without changing the trait boundary or the
//! sanitized [`WebPushDelivery`] payload.

use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use fc_authz_request::RequestId;
use fc_human_contact::{
    Challenge, ChallengeId, ContactEndpoint, DeliveryError, DeliveryFuture, DeliveryReceipt,
};

/// RFC 8030 subscription trio a caller obtained from the browser's
/// `PushManager.subscribe()` and forwarded to the application
/// server. FortuneCookie treats these as opaque bytes — the future
/// encryption step will decode `p256dh` as an SEC1-encoded EC point
/// and `auth` as raw 16 bytes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebPushSubscription {
    /// Push service URL the browser reported. RFC 8030 §5.
    pub endpoint: String,
    /// Client's P-256 ECDH public key (base64url in the browser,
    /// raw bytes here).
    pub p256dh: Vec<u8>,
    /// Client's authentication secret (16 bytes, opaque).
    pub auth: Vec<u8>,
}

/// A single sanitized push payload captured by
/// [`WebPushContactEndpoint`].
///
/// Field list is exhaustive so a security review can grep-verify
/// nothing leaked.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebPushDelivery {
    /// Challenge id — the client's ServiceWorker uses this to open
    /// the FortuneCookie response UI.
    pub challenge_id: ChallengeId,
    /// Enclosing request id.
    pub request_id: RequestId,
    /// Short action-class label. Rendered as the push title.
    pub action_class: String,
    /// Push service endpoint URL the delivery targets.
    pub endpoint: String,
    /// Delivery timestamp (POSIX epoch seconds).
    pub delivered_at: i64,
}

/// Where a [`WebPushContactEndpoint`] sends its payload.
///
/// `Sink` is used in tests; `Http` is a marker for the real
/// encrypt + HTTP-POST pipeline that is deferred out of the MVP.
#[derive(Clone)]
pub enum WebPushTransport {
    /// In-memory sink — captures every push for test inspection.
    Sink(Arc<Mutex<Vec<WebPushDelivery>>>),
    /// Marker for a real RFC 8030 push. Carries the caller's push
    /// service base URL (VAPID audience). Attempting to deliver via
    /// this variant returns [`DeliveryError::Unreachable`] in the
    /// MVP, so a caller can spot the config mismatch.
    Http { endpoint_url: String },
}

/// FC-0030 §7.1 WebPush adapter.
pub struct WebPushContactEndpoint {
    subscription: WebPushSubscription,
    transport: WebPushTransport,
    label: String,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
}

impl WebPushContactEndpoint {
    /// Build an adapter for `subscription`. Uses a static clock (0).
    pub fn new(
        subscription: WebPushSubscription,
        transport: WebPushTransport,
        label: impl Into<String>,
    ) -> Self {
        Self {
            subscription,
            transport,
            label: label.into(),
            now: Arc::new(|| 0),
        }
    }

    /// Same as [`Self::new`] with an injectable clock.
    pub fn with_clock(
        subscription: WebPushSubscription,
        transport: WebPushTransport,
        label: impl Into<String>,
        now: Arc<dyn Fn() -> i64 + Send + Sync>,
    ) -> Self {
        Self {
            subscription,
            transport,
            label: label.into(),
            now,
        }
    }
}

impl ContactEndpoint for WebPushContactEndpoint {
    fn transport_id(&self) -> &str {
        "webpush"
    }

    fn label(&self) -> &str {
        &self.label
    }

    fn deliver<'a>(&'a self, challenge: &'a Challenge) -> DeliveryFuture<'a> {
        let transport = self.transport.clone();
        let subscription = self.subscription.clone();
        let now = Arc::clone(&self.now);
        let challenge = challenge.clone();
        Box::pin(async move {
            let delivered_at = (now)();
            // §4.1: refuse challenges whose expiry has already passed.
            if challenge.expires_at > 0 && delivered_at > challenge.expires_at {
                return Err(DeliveryError::Rejected(format!(
                    "challenge {} expired at {} (now {})",
                    challenge.id, challenge.expires_at, delivered_at
                )));
            }
            // Basic subscription validation — a malformed shape is a
            // caller bug so surface as `Malformed` (no retry).
            if subscription.endpoint.is_empty() {
                return Err(DeliveryError::Malformed(
                    "webpush subscription endpoint is empty".into(),
                ));
            }
            if subscription.p256dh.is_empty() || subscription.auth.is_empty() {
                return Err(DeliveryError::Malformed(
                    "webpush subscription missing p256dh or auth secret".into(),
                ));
            }
            let delivery = WebPushDelivery {
                challenge_id: challenge.id.clone(),
                request_id: challenge.request_id.clone(),
                action_class: challenge.action_class.clone(),
                endpoint: subscription.endpoint.clone(),
                delivered_at,
            };
            match transport {
                WebPushTransport::Sink(sink) => {
                    sink.lock()
                        .expect("WebPushContactEndpoint sink poisoned")
                        .push(delivery);
                    Ok(DeliveryReceipt {
                        delivery_id: format!("webpush-{}-{}", challenge.id, delivered_at),
                        delivered_at,
                    })
                }
                WebPushTransport::Http { endpoint_url } => {
                    Err(DeliveryError::Unreachable(format!(
                        "webpush http post not wired in this build (base: {endpoint_url})"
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

    fn valid_subscription() -> WebPushSubscription {
        WebPushSubscription {
            endpoint: "https://fcm.googleapis.com/fcm/send/abcdef".into(),
            p256dh: vec![4; 65],
            auth: vec![1; 16],
        }
    }

    fn sample_challenge() -> Challenge {
        Challenge {
            id: ChallengeId::new("HC-9"),
            request_id: RequestId::new("FC-9"),
            action_class: "deploy.confirm".into(),
            prompt: Some("SECRET-PROMPT-DO-NOT-LEAK".into()),
            expires_at: 500,
        }
    }

    #[test]
    fn deliver_captures_sanitized_push_in_sink() {
        let sink = Arc::new(Mutex::new(Vec::new()));
        let endpoint = WebPushContactEndpoint::new(
            valid_subscription(),
            WebPushTransport::Sink(Arc::clone(&sink)),
            "phone",
        );
        let receipt = block_on(endpoint.deliver(&sample_challenge())).expect("push ok");
        assert!(receipt.delivery_id.starts_with("webpush-HC-9-"));
        let captured = sink.lock().unwrap();
        assert_eq!(captured.len(), 1);
        let d = &captured[0];
        assert_eq!(d.challenge_id, ChallengeId::new("HC-9"));
        assert_eq!(d.action_class, "deploy.confirm");
        assert!(d.endpoint.contains("fcm.googleapis.com"));
        // §8.1 sanity: no prompt leak.
        let json = serde_json::to_string(d).unwrap();
        assert!(!json.contains("SECRET-PROMPT-DO-NOT-LEAK"));
    }

    #[test]
    fn empty_endpoint_is_malformed() {
        let sink = Arc::new(Mutex::new(Vec::new()));
        let mut sub = valid_subscription();
        sub.endpoint = String::new();
        let endpoint =
            WebPushContactEndpoint::new(sub, WebPushTransport::Sink(sink), "phone");
        let err = block_on(endpoint.deliver(&sample_challenge())).unwrap_err();
        assert!(matches!(err, DeliveryError::Malformed(_)));
    }

    #[test]
    fn missing_p256dh_is_malformed() {
        let sink = Arc::new(Mutex::new(Vec::new()));
        let mut sub = valid_subscription();
        sub.p256dh = Vec::new();
        let endpoint =
            WebPushContactEndpoint::new(sub, WebPushTransport::Sink(sink), "phone");
        let err = block_on(endpoint.deliver(&sample_challenge())).unwrap_err();
        assert!(matches!(err, DeliveryError::Malformed(_)));
    }

    #[test]
    fn http_variant_is_marker_only_in_mvp() {
        let endpoint = WebPushContactEndpoint::new(
            valid_subscription(),
            WebPushTransport::Http {
                endpoint_url: "https://push.example.com".into(),
            },
            "phone",
        );
        let err = block_on(endpoint.deliver(&sample_challenge())).unwrap_err();
        assert!(matches!(err, DeliveryError::Unreachable(_)));
    }
}
