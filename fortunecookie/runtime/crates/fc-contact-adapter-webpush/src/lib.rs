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
//! # Real HTTP transport
//!
//! [`WebPushTransport::Http`] wraps the `web-push` crate for RFC
//! 8291 payload encryption (ECDH over P-256 + AES-128-GCM) and
//! VAPID JWT signing, then POSTs the resulting message through the
//! workspace `reqwest` client on rustls. The bundled `isahc`/
//! `hyper-tls` clients that `web-push` ships are disabled at the
//! workspace level (`default-features = false`) so no OpenSSL /
//! curl are pulled into the tree.
//!
//! Payload sanitization: the encrypted body carries only the
//! [`WebPushDelivery`] projection (challenge id, request id,
//! action class, endpoint metadata, delivery timestamp). The
//! challenge's prompt text, any capability material, and any
//! bearer/response token stay out of the wire path — the browser
//! ServiceWorker uses the challenge id to fetch the details from
//! an authenticated response endpoint under the caller's control.
//!
//! [`WebPushTransport::Sink`] remains for tests + dry-run tooling
//! and captures the same [`WebPushDelivery`] projection without
//! any HTTP traffic.

use std::sync::{Arc, Mutex};

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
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

/// VAPID (Voluntary Application Server Identification) configuration
/// for the real `Http` transport. Every push service the modern
/// Web accepts requires the app server to prove its identity with
/// a per-request VAPID JWT signed by an EC P-256 key; `Sink`
/// transports do not need this.
#[derive(Clone)]
pub struct VapidConfig {
    /// EC private key in either PKCS#8 PEM (`-----BEGIN PRIVATE KEY-----`)
    /// or SEC1 PEM (`-----BEGIN EC PRIVATE KEY-----`) form. Held as
    /// raw bytes so the key can rotate without touching this crate's
    /// dependency graph.
    pub private_pem: Vec<u8>,
    /// `mailto:` URL identifying the application server operator.
    /// Push services (FCM, Mozilla, WebPushd) log this on failure so
    /// the operator can be contacted; RFC 8292 §2.1 mandates a
    /// `sub` claim.
    pub subject: String,
}

/// Where a [`WebPushContactEndpoint`] sends its payload.
///
/// `Sink` captures every push in memory for tests and dry-run
/// tooling. `Http` performs an actual RFC 8291 delivery: the
/// [`WebPushDelivery`] projection is JSON-serialised, encrypted
/// per RFC 8291 with the subscription's public key + auth secret,
/// signed with the caller's VAPID key, and POSTed to the
/// subscription's push service through the workspace `reqwest`
/// client on rustls.
#[derive(Clone)]
pub enum WebPushTransport {
    /// In-memory sink — captures every push for test inspection.
    Sink(Arc<Mutex<Vec<WebPushDelivery>>>),
    /// Real RFC 8030 push transport. `client` is a pre-built
    /// `reqwest::Client` (typically shared across all endpoints);
    /// `vapid` is the caller's identification config; `ttl_seconds`
    /// is the push service's TTL header (how long the message may
    /// be held while the recipient is offline).
    Http {
        /// Shared HTTP client. Wrapping in `Arc` keeps `Clone` cheap
        /// so the transport can be moved into the delivery future
        /// without a fresh connection pool per endpoint.
        client: Arc<reqwest::Client>,
        /// VAPID identification. `Arc` shared so the parsed PEM
        /// isn't re-parsed on every deliver call.
        vapid: Arc<VapidConfig>,
        /// TTL header (seconds). Push services drop messages older
        /// than this if the recipient is offline. A short window
        /// (60–300s) matches FortuneCookie's freshness expectations.
        ttl_seconds: u32,
    },
}

impl WebPushTransport {
    /// Convenience constructor for [`WebPushTransport::Http`] using
    /// a default `reqwest::Client` on rustls (workspace pin).
    pub fn http(vapid: VapidConfig, ttl_seconds: u32) -> Result<Self, DeliveryError> {
        let client = reqwest::Client::builder()
            .build()
            .map_err(|e| DeliveryError::Malformed(format!("reqwest build failed: {e}")))?;
        Ok(Self::Http {
            client: Arc::new(client),
            vapid: Arc::new(vapid),
            ttl_seconds,
        })
    }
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
                WebPushTransport::Http {
                    client,
                    vapid,
                    ttl_seconds,
                } => http_deliver(&client, &vapid, ttl_seconds, &subscription, delivery).await,
            }
        })
    }
}

/// RFC 8291 delivery: encrypt the sanitized [`WebPushDelivery`]
/// projection to the subscription's key, sign with VAPID, POST to
/// the push service. Split out so the test suite can exercise the
/// wire path without going through the trait object.
async fn http_deliver(
    client: &reqwest::Client,
    vapid: &VapidConfig,
    ttl_seconds: u32,
    subscription: &WebPushSubscription,
    delivery: WebPushDelivery,
) -> Result<DeliveryReceipt, DeliveryError> {
    use web_push::{
        ContentEncoding, SubscriptionInfo, VapidSignatureBuilder, WebPushMessageBuilder,
    };
    let delivered_at = delivery.delivered_at;
    let delivery_id = format!("webpush-{}-{}", delivery.challenge_id, delivered_at);
    // Serialise the sanitized projection — never the challenge
    // prompt / capability / token — as the encrypted payload.
    let payload = serde_json::to_vec(&delivery)
        .map_err(|e| DeliveryError::Malformed(format!("delivery encode: {e}")))?;
    // web-push expects base64url (no padding) strings for
    // subscription keys; the crate's own tests use raw PushSubscription
    // JSON, which is the same encoding.
    let p256dh_b64 = URL_SAFE_NO_PAD.encode(&subscription.p256dh);
    let auth_b64 = URL_SAFE_NO_PAD.encode(&subscription.auth);
    let sub_info = SubscriptionInfo::new(&subscription.endpoint, &p256dh_b64, &auth_b64);

    let mut sig_builder = VapidSignatureBuilder::from_pem(&*vapid.private_pem, &sub_info)
        .map_err(|e| DeliveryError::Malformed(format!("vapid pem: {e}")))?;
    sig_builder.add_claim("sub", vapid.subject.as_str());
    let signature = sig_builder
        .build()
        .map_err(|e| DeliveryError::Malformed(format!("vapid sign: {e}")))?;

    let mut msg_builder = WebPushMessageBuilder::new(&sub_info);
    msg_builder.set_ttl(ttl_seconds);
    msg_builder.set_vapid_signature(signature);
    msg_builder.set_payload(ContentEncoding::Aes128Gcm, &payload);
    let message = msg_builder
        .build()
        .map_err(|e| DeliveryError::Malformed(format!("webpush build: {e}")))?;

    // web-push's `WebPushMessage` holds the endpoint, TTL, and
    // encrypted payload. We reissue through reqwest so the
    // rustls-tls-native-roots build stays authoritative.
    let endpoint = message.endpoint.to_string();
    let mut req = client
        .post(&endpoint)
        .header("TTL", ttl_seconds.to_string());
    if let Some(payload) = message.payload {
        for (name, value) in &payload.crypto_headers {
            req = req.header(*name, value);
        }
        req = req
            .header("Content-Encoding", payload.content_encoding.to_str())
            .header("Content-Length", payload.content.len().to_string())
            .body(payload.content);
    }
    // Any transport-level failure (DNS, TCP, TLS, timeout) reads
    // as `Unreachable` — the strategy layer may retry. A push
    // service that answered with an HTTP status maps below.
    let response = req
        .send()
        .await
        .map_err(|e| DeliveryError::Unreachable(format!("webpush transport: {e}")))?;
    let status = response.status();
    if status.is_success() {
        Ok(DeliveryReceipt {
            delivery_id,
            delivered_at,
        })
    } else if status == reqwest::StatusCode::GONE {
        // 410 Gone — the subscription is permanently invalid;
        // the caller MUST rotate keys, no retry.
        Err(DeliveryError::Rejected(format!(
            "webpush subscription gone ({status})"
        )))
    } else if status.is_client_error() {
        Err(DeliveryError::Rejected(format!(
            "webpush client error {status}"
        )))
    } else {
        // 5xx from the push service is transient — surface as
        // `Unreachable` so the strategy layer can retry.
        Err(DeliveryError::Unreachable(format!(
            "webpush server error {status}"
        )))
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

    // Known-good test VAPID EC private key (matches the one shipped
    // in web-push's own resources/vapid_test_key.pem). Suitable only
    // for local test signing.
    const TEST_VAPID_PEM: &[u8] = b"-----BEGIN EC PRIVATE KEY-----\n\
MHcCAQEEIMwug/U2ds75hkEIeou9s0kj1ziCJETswt5S9ztJ2L5SoAoGCCqGSM49\n\
AwEHoUQDQgAEyjUeooXqyQxljKSu17126pjAEPTyYNApO6dGQl0PexMn0T7LI3qw\n\
mU9ZOko2Gn7LYp5LqgA0cX6rfDftsKVvtQ==\n\
-----END EC PRIVATE KEY-----\n";

    // Real base64url-encoded subscription keys from web-push's own
    // test corpus. Decoded here so the caller-facing API (raw
    // Vec<u8>) stays honest.
    fn real_subscription(endpoint: String) -> WebPushSubscription {
        let p256dh = URL_SAFE_NO_PAD
            .decode("BH1HTeKM7-NwaLGHEqxeu2IamQaVVLkcsFHPIHmsCnqxcBHPQBprF41bEMOr3O1hUQ2jU1opNEm1F_lZV_sxMP8")
            .unwrap();
        let auth = URL_SAFE_NO_PAD.decode("sBXU5_tIYz-5w7G2B25BEw").unwrap();
        WebPushSubscription {
            endpoint,
            p256dh,
            auth,
        }
    }

    #[tokio::test]
    async fn http_transport_posts_encrypted_body_with_vapid_header() {
        use wiremock::matchers::{header_exists, method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/push/abc"))
            .and(header_exists("authorization"))
            .and(header_exists("content-encoding"))
            .and(header_exists("ttl"))
            .respond_with(ResponseTemplate::new(201))
            .mount(&server)
            .await;

        let transport = WebPushTransport::http(
            VapidConfig {
                private_pem: TEST_VAPID_PEM.to_vec(),
                subject: "mailto:ops@example.com".into(),
            },
            60,
        )
        .expect("http transport");
        let endpoint = WebPushContactEndpoint::new(
            real_subscription(format!("{}/push/abc", server.uri())),
            transport,
            "phone",
        );
        let receipt = endpoint
            .deliver(&sample_challenge())
            .await
            .expect("push delivered");
        assert!(receipt.delivery_id.starts_with("webpush-HC-9-"));

        // §8.1 sanity: the encrypted body is opaque (proof of
        // aes128gcm encoding). The plaintext prompt cannot appear
        // in an encrypted payload by construction — but we also
        // grep the raw bytes to be paranoid.
        let requests = server.received_requests().await.expect("requests");
        assert_eq!(requests.len(), 1);
        let req = &requests[0];
        assert_eq!(req.method, wiremock::http::Method::POST);
        let auth = req
            .headers
            .get("authorization")
            .expect("vapid authorization")
            .to_str()
            .unwrap();
        assert!(auth.starts_with("vapid"), "not a VAPID header: {auth}");
        let ce = req
            .headers
            .get("content-encoding")
            .expect("content-encoding")
            .to_str()
            .unwrap();
        assert_eq!(ce, "aes128gcm");
        assert!(!req.body.is_empty(), "encrypted body must be non-empty");
        assert!(!req.body.windows(b"SECRET-PROMPT-DO-NOT-LEAK".len())
            .any(|w| w == b"SECRET-PROMPT-DO-NOT-LEAK"),
            "sanitized push must not leak prompt in wire body");
    }

    #[tokio::test]
    async fn http_transport_maps_410_gone_to_rejected() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/push/dead"))
            .respond_with(ResponseTemplate::new(410))
            .mount(&server)
            .await;

        let transport = WebPushTransport::http(
            VapidConfig {
                private_pem: TEST_VAPID_PEM.to_vec(),
                subject: "mailto:ops@example.com".into(),
            },
            60,
        )
        .expect("http transport");
        let endpoint = WebPushContactEndpoint::new(
            real_subscription(format!("{}/push/dead", server.uri())),
            transport,
            "phone",
        );
        let err = endpoint
            .deliver(&sample_challenge())
            .await
            .expect_err("410 is Rejected");
        assert!(matches!(err, DeliveryError::Rejected(_)), "got: {err:?}");
    }
}
