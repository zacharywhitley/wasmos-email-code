//! FC-0030 reference CLI adapter — the simplest ContactEndpoint that
//! proves the delivery/response split without external infrastructure.
//!
//! Normative references:
//!
//! * FC-0030 §7.1 — `fc-contact-adapter-cli`. A production CLI
//!   dispatcher writes to a control socket + emits a desktop
//!   notification; the reference impl here captures the sanitized
//!   payload in an in-memory sink so tests can assert:
//!   - the notification carries only §8.1-permitted fields,
//!   - no secret capability or challenge body leaked, and
//!   - the manager stays [`fc_authz_request::RequestState::Waiting`]
//!     across a successful delivery.
//! * FC-0030 §8.1 — notification payload constraints. The
//!   [`CliNotification`] record intentionally does NOT carry a
//!   response capability, the full [`Challenge::prompt`] is optional,
//!   and nothing here signs or authorizes anything on its own.
//! * FC-0030 §2.1 — delivery is not authorization. This adapter's
//!   `Ok(DeliveryReceipt)` means "the notification landed in the
//!   sink", nothing more.

use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use fc_authz_request::RequestId;
use fc_human_contact::{
    Challenge, ChallengeId, ContactEndpoint, DeliveryError, DeliveryFuture, DeliveryReceipt,
};

/// A single sanitized notification captured by [`CliContactEndpoint`].
///
/// Fields are the strict FC-0030 §8.1 permitted set — challenge id,
/// enclosing request id, action class, delivery timestamp, and the
/// endpoint's own label. A test asserting the adapter did not leak
/// secrets can pattern-match this struct exhaustively; adding a new
/// field is a deliberate design decision reviewers will notice.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CliNotification {
    /// Which challenge this notification points at. Used by the
    /// human's CLI to open the FortuneCookie UI at the right
    /// `human-response.get-challenge(id)`.
    pub challenge_id: ChallengeId,
    /// Enclosing durable authorization request id. Rendered as
    /// "Request FC-913" in the human-visible message.
    pub request_id: RequestId,
    /// Short action-class label. Rendered as the top line.
    pub action_class: String,
    /// Endpoint label ("workstation-cli", "MBP", ...). UI hint.
    pub label: String,
    /// POSIX epoch seconds this notification was captured. Delivery
    /// receipt echoes the same value.
    pub delivered_at: i64,
}

/// FC-0030 reference CLI adapter. Captures every delivered
/// notification in a shared in-memory sink.
///
/// The sink is `Arc<Mutex<Vec<_>>>` so a test can hold one clone,
/// register the same endpoint under one or more principals, and
/// inspect every captured message after the flow completes.
pub struct CliContactEndpoint {
    /// Shared sink — tests inspect this.
    sink: Arc<Mutex<Vec<CliNotification>>>,
    /// Endpoint's human-facing label ("workstation-cli").
    endpoint_label: String,
    /// Delivery-timestamp source. Injectable so acceptance tests get
    /// deterministic bytes; defaults to a static value in
    /// [`CliContactEndpoint::new`].
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
}

impl CliContactEndpoint {
    /// Build an adapter with the caller-supplied sink and label.
    /// Uses a static clock (`0`) — tests that care about ordering
    /// use [`Self::with_clock`].
    pub fn new(sink: Arc<Mutex<Vec<CliNotification>>>, endpoint_label: impl Into<String>) -> Self {
        Self {
            sink,
            endpoint_label: endpoint_label.into(),
            now: Arc::new(|| 0),
        }
    }

    /// Same as [`Self::new`] but with a caller-supplied clock. Used
    /// by acceptance tests to stamp deterministic timestamps.
    pub fn with_clock(
        sink: Arc<Mutex<Vec<CliNotification>>>,
        endpoint_label: impl Into<String>,
        now: Arc<dyn Fn() -> i64 + Send + Sync>,
    ) -> Self {
        Self {
            sink,
            endpoint_label: endpoint_label.into(),
            now,
        }
    }
}

impl ContactEndpoint for CliContactEndpoint {
    fn transport_id(&self) -> &str {
        "cli"
    }

    fn label(&self) -> &str {
        &self.endpoint_label
    }

    fn deliver<'a>(&'a self, challenge: &'a Challenge) -> DeliveryFuture<'a> {
        let sink = Arc::clone(&self.sink);
        let now = Arc::clone(&self.now);
        let endpoint_label = self.endpoint_label.clone();
        let challenge = challenge.clone();
        Box::pin(async move {
            let delivered_at = (now)();
            // Guard: never accept a challenge whose expiry has
            // already passed. FC-0030 §4.1 asks adapters to refuse
            // stale deliveries so a human is not spammed with an
            // already-timed-out prompt. Report as `Malformed` (the
            // caller made an already-invalid request) rather than
            // `Unreachable` (no retry escalation on stale bytes).
            if challenge.expires_at > 0 && delivered_at > challenge.expires_at {
                return Err(DeliveryError::Malformed(format!(
                    "challenge {} expired at {} (now {})",
                    challenge.id, challenge.expires_at, delivered_at
                )));
            }
            let notification = CliNotification {
                challenge_id: challenge.id.clone(),
                request_id: challenge.request_id.clone(),
                action_class: challenge.action_class.clone(),
                label: endpoint_label,
                delivered_at,
            };
            let delivery_id = format!("cli-{}-{}", challenge.id, delivered_at);
            sink.lock()
                .expect("CliContactEndpoint sink mutex poisoned")
                .push(notification);
            Ok(DeliveryReceipt {
                delivery_id,
                delivered_at,
            })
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
            prompt: Some("SECRET-PROMPT-SHOULD-NOT-LEAK".into()),
            expires_at: 100,
        }
    }

    fn ticking_clock() -> Arc<dyn Fn() -> i64 + Send + Sync> {
        let c = Arc::new(AtomicI64::new(10));
        Arc::new(move || c.fetch_add(1, Ordering::SeqCst))
    }

    #[test]
    fn deliver_captures_sanitized_notification() {
        let sink = Arc::new(Mutex::new(Vec::new()));
        let endpoint = CliContactEndpoint::with_clock(
            Arc::clone(&sink),
            "workstation-cli",
            ticking_clock(),
        );
        let receipt = block_on(endpoint.deliver(&sample_challenge())).expect("delivery ok");
        assert!(receipt.delivery_id.starts_with("cli-HC-1-"));
        let captured = sink.lock().unwrap();
        assert_eq!(captured.len(), 1);
        let n = &captured[0];
        assert_eq!(n.challenge_id, ChallengeId::new("HC-1"));
        assert_eq!(n.request_id, RequestId::new("FC-1"));
        assert_eq!(n.action_class, "test.confirm");
        assert_eq!(n.label, "workstation-cli");
    }

    #[test]
    fn notification_does_not_carry_prompt_body_or_secrets() {
        // FC-0030 §8.1 — a notification MUST NOT carry a bearer
        // token, response capability, or the full challenge body.
        // The struct's exhaustive field list (asserted below) makes
        // this an at-review-time check.
        let sink = Arc::new(Mutex::new(Vec::new()));
        let endpoint = CliContactEndpoint::new(Arc::clone(&sink), "cli-1");
        block_on(endpoint.deliver(&sample_challenge())).unwrap();
        let captured = sink.lock().unwrap();
        // Serialize the notification and grep for the prompt body —
        // a regression that includes the prompt would fail here.
        let json = serde_json::to_string(&captured[0]).unwrap();
        assert!(
            !json.contains("SECRET-PROMPT-SHOULD-NOT-LEAK"),
            "prompt body leaked into notification: {json}"
        );
        // And nothing that looks like a capability / token.
        assert!(!json.to_lowercase().contains("capability"));
        assert!(!json.to_lowercase().contains("token"));
    }

    #[test]
    fn expired_challenge_is_refused_as_malformed() {
        let sink = Arc::new(Mutex::new(Vec::new()));
        let clock = Arc::new(AtomicI64::new(1000));
        let now: Arc<dyn Fn() -> i64 + Send + Sync> =
            Arc::new(move || clock.load(Ordering::SeqCst));
        let endpoint = CliContactEndpoint::with_clock(Arc::clone(&sink), "cli", now);
        let mut expired = sample_challenge();
        expired.expires_at = 100;
        let err = block_on(endpoint.deliver(&expired)).unwrap_err();
        assert!(matches!(err, DeliveryError::Malformed(_)));
        assert_eq!(sink.lock().unwrap().len(), 0);
    }
}
