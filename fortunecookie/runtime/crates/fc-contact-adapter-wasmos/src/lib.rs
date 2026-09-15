//! FC-0030 WasmOS-session ContactEndpoint adapter.
//!
//! Normative references:
//!
//! * FC-0030 §7.1 — `fc-contact-adapter-wasmos`. In a WasmOS
//!   deployment this ships with the WasmOS distribution and pushes
//!   through the WasmOS transport layer to a live user session.
//!   [`WasmosTransport::Sink`] captures notifications in memory for
//!   tests; [`WasmosTransport::Api`] POSTs the same sanitized
//!   payload to a WasmOS session-push HTTP endpoint via `reqwest`.
//! * FC-0030 §8.1 — the emitted [`WasmosPushNotification`] carries
//!   only the sanitized field set. No response capability, no
//!   challenge body — a compromised WasmOS transport must not be
//!   able to grant authorization authority (§8.3).
//! * FC-0030 §2.1 — `Ok(DeliveryReceipt)` here means "the push
//!   landed in the sink" or "the WasmOS session-push endpoint
//!   accepted the push for the target session". It never means the
//!   human has responded.
//!
//! # Transport variants
//!
//! [`WasmosTransport::Sink`] captures every push in an
//! [`Arc<Mutex<Vec<WasmosPushNotification>>>`]. Used by unit tests
//! and by local demos that don't want to hit a real WasmOS runtime.
//!
//! [`WasmosTransport::Api`] POSTs the sanitized JSON push to
//! `{base_url}/sessions/{session_id}/push` using a caller-supplied
//! [`reqwest::Client`], with `Authorization: Bearer …` carrying the
//! WasmOS session-push token. The bearer token stays inside the
//! variant; the rendered [`WasmosPushNotification`] captured for
//! downstream observers still contains no bearer token.
//!
//! The trait method [`ContactEndpoint::deliver`] returns a plain
//! `Pin<Box<dyn Future>>` — the caller picks the runtime. Tests
//! that drive `WasmosTransport::Api` use `#[tokio::test]`; the sink
//! path is runtime-agnostic and works under any executor.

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
#[derive(Clone)]
pub enum WasmosTransport {
    /// In-memory sink — captures every push for test inspection.
    Sink(Arc<Mutex<Vec<WasmosPushNotification>>>),
    /// Real WasmOS session-push HTTP transport. `base_url` is the
    /// endpoint the adapter POSTs to (production: the operator's
    /// WasmOS control-plane URL; tests override to a wiremock server
    /// URL). `token` is a WasmOS session-push bearer token; it is
    /// sent as `Authorization: Bearer …` and never appears in the
    /// [`WasmosPushNotification`] captured for observers.
    ///
    /// Modelled after `SlackTransport::Api` but simpler: no
    /// vendor-specific response envelope. Any 2xx status is
    /// success; anything else surfaces as `DeliveryError`.
    Api {
        /// Reused HTTP client. Sharing avoids the per-call TLS
        /// handshake cost.
        client: reqwest::Client,
        /// Base URL, no trailing slash (e.g.
        /// `https://wasmos.example.com/api/v1`).
        base_url: String,
        /// WasmOS session-push bearer token. Kept in the variant,
        /// never surfaced on the wire body.
        token: String,
    },
}

impl WasmosTransport {
    /// Convenience constructor for the real WasmOS session-push API
    /// with a fresh [`reqwest::Client`]. Use this when you don't
    /// already have a client to share.
    pub fn wasmos_api(base_url: impl Into<String>, token: impl Into<String>) -> Self {
        Self::Api {
            client: reqwest::Client::new(),
            base_url: base_url.into(),
            token: token.into(),
        }
    }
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
            if session_id.trim().is_empty() {
                return Err(DeliveryError::Malformed(
                    "wasmos adapter session_id is empty".into(),
                ));
            }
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
                WasmosTransport::Api {
                    client,
                    base_url,
                    token,
                } => {
                    // Push endpoint follows WasmOS's session-push
                    // convention: `{base_url}/sessions/{id}/push`.
                    // The session_id is URL-safe (opaque to FC per
                    // §7.1) so a plain interpolation is safe.
                    let url = format!(
                        "{}/sessions/{}/push",
                        base_url.trim_end_matches('/'),
                        notification.session_id
                    );
                    // Only the sanitized §8.1 fields travel. No
                    // prompt, no capability material, no bearer
                    // token in the body.
                    let body = serde_json::json!({
                        "challenge_id": notification.challenge_id,
                        "request_id": notification.request_id,
                        "action_class": notification.action_class,
                        "delivered_at": notification.delivered_at,
                    });
                    let resp = client
                        .post(&url)
                        .bearer_auth(&token)
                        .json(&body)
                        .send()
                        .await
                        .map_err(|e| {
                            DeliveryError::Unreachable(format!("wasmos push POST: {e}"))
                        })?;
                    let status = resp.status();
                    if status.is_success() {
                        Ok(DeliveryReceipt {
                            delivery_id: format!(
                                "wasmos-{}-{}",
                                challenge.id, delivered_at
                            ),
                            delivered_at,
                        })
                    } else if status.is_client_error() {
                        // 4xx from the WasmOS control plane means
                        // the target session refused the push
                        // (unknown session, quiet-hours, etc.).
                        // Not retryable against this endpoint.
                        let detail = resp.text().await.unwrap_or_default();
                        Err(DeliveryError::Rejected(format!(
                            "wasmos session-push returned HTTP {status}: {detail}"
                        )))
                    } else {
                        // 5xx / other — transport-level failure.
                        Err(DeliveryError::Unreachable(format!(
                            "wasmos session-push returned HTTP {status}"
                        )))
                    }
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
    fn empty_session_id_is_malformed() {
        let sink = Arc::new(Mutex::new(Vec::new()));
        let endpoint = WasmosContactEndpoint::new(
            "   ",
            WasmosTransport::Sink(sink),
            "MBP",
        );
        let err = block_on(endpoint.deliver(&sample_challenge())).unwrap_err();
        assert!(matches!(err, DeliveryError::Malformed(_)));
    }

    /// Wire-level test for the real WasmOS session-push transport:
    /// intercept the POST with wiremock and verify
    /// (a) endpoint path (`/sessions/{id}/push`),
    /// (b) bearer header presence + shape,
    /// (c) body carries only the sanitized §8.1 fields, and
    /// CRITICALLY (d) neither the challenge prompt nor the bearer
    /// token nor a capability fragment leaves the process in the
    /// body.
    #[tokio::test]
    async fn api_transport_posts_sanitized_session_push() {
        use wiremock::matchers::{header, method, path};
        use wiremock::{Mock, MockServer, Request, ResponseTemplate};

        let server = MockServer::start().await;

        let bodies: Arc<Mutex<Vec<Vec<u8>>>> = Arc::new(Mutex::new(Vec::new()));
        let bodies_capture = Arc::clone(&bodies);

        Mock::given(method("POST"))
            .and(path("/sessions/sess-42/push"))
            .and(header("authorization", "Bearer wasmos-session-token"))
            .and(header("content-type", "application/json"))
            .respond_with(move |req: &Request| {
                bodies_capture
                    .lock()
                    .expect("bodies mutex")
                    .push(req.body.clone());
                ResponseTemplate::new(202)
            })
            .mount(&server)
            .await;

        let transport = WasmosTransport::Api {
            client: reqwest::Client::new(),
            base_url: server.uri(),
            token: "wasmos-session-token".into(),
        };
        let endpoint = WasmosContactEndpoint::new("sess-42", transport, "MBP");
        let receipt = endpoint
            .deliver(&sample_challenge())
            .await
            .expect("wasmos session push accepted");
        assert!(receipt.delivery_id.starts_with("wasmos-HC-1-"));

        let bodies = bodies.lock().unwrap();
        assert_eq!(bodies.len(), 1, "exactly one POST to session-push");
        let body_str =
            std::str::from_utf8(&bodies[0]).expect("wasmos POST body is valid utf-8 json");
        let body_json: serde_json::Value =
            serde_json::from_str(body_str).expect("wasmos POST body parses as json");

        // Structural claims.
        assert_eq!(
            body_json.get("challenge_id"),
            Some(&serde_json::json!("HC-1"))
        );
        assert_eq!(
            body_json.get("request_id"),
            Some(&serde_json::json!("FC-1"))
        );
        assert_eq!(
            body_json.get("action_class"),
            Some(&serde_json::json!("test.confirm"))
        );

        // §8.1 sanitization: prompt body MUST NOT leave the process.
        assert!(
            !body_str.contains("SECRET-PROMPT-DO-NOT-LEAK"),
            "challenge prompt leaked into WasmOS push payload"
        );
        // §8.1 sanitization: bearer token MUST NOT appear in the
        // body — it is a request-header credential only.
        assert!(
            !body_str.contains("wasmos-session-token"),
            "bearer token leaked into WasmOS push payload body"
        );
        // §8.1 sanitization: no capability-shaped token in the body.
        assert!(
            !body_str.contains("cap:"),
            "capability token leaked into WasmOS push payload body"
        );
    }

    /// A 4xx from the WasmOS control plane means the target session
    /// refused the push — surface as `Rejected` (not retryable
    /// against this endpoint), the same shape as the Slack adapter
    /// returns for a Slack `ok:false` envelope.
    #[tokio::test]
    async fn api_transport_reports_4xx_as_rejected() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/sessions/sess-missing/push"))
            .respond_with(ResponseTemplate::new(404).set_body_string("session not found"))
            .mount(&server)
            .await;

        let transport = WasmosTransport::Api {
            client: reqwest::Client::new(),
            base_url: server.uri(),
            token: "wasmos-session-token".into(),
        };
        let endpoint = WasmosContactEndpoint::new("sess-missing", transport, "MBP");
        let err = endpoint.deliver(&sample_challenge()).await.unwrap_err();
        match err {
            DeliveryError::Rejected(msg) => {
                assert!(
                    msg.contains("404") || msg.contains("session not found"),
                    "propagates WasmOS 4xx detail: {msg}"
                );
            }
            other => panic!("expected Rejected, got {other:?}"),
        }
    }

    /// A 5xx (or transport-level unreachability) must surface as
    /// `Unreachable` so the delivery strategy retries against the
    /// next endpoint in the principal's list.
    #[tokio::test]
    async fn api_transport_reports_5xx_as_unreachable() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/sessions/sess-42/push"))
            .respond_with(ResponseTemplate::new(503))
            .mount(&server)
            .await;

        let transport = WasmosTransport::Api {
            client: reqwest::Client::new(),
            base_url: server.uri(),
            token: "wasmos-session-token".into(),
        };
        let endpoint = WasmosContactEndpoint::new("sess-42", transport, "MBP");
        let err = endpoint.deliver(&sample_challenge()).await.unwrap_err();
        assert!(matches!(err, DeliveryError::Unreachable(_)));
    }
}
